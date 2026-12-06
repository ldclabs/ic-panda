//! Agent Delegation principal of an account: self-held controllers and
//! publication to the directory.
//!
//! This home is the linearization point for controller changes: a retired key
//! is published as retired and the delegation service re-evaluates its
//! credentials. Registration proves possession of the controller's private
//! key; events are signed by the client and never pass through this home.
use crate::{
    account::{self, Authorized},
    state::*,
    store,
};
use candid::Principal;
use dmsg_protocol::{agent, verify};
use dmsg_runtime::storage::{CompactStored, MapExt};
use dmsg_types::{agent::*, user::*, *};
use ic_stable_structures::{DefaultMemoryImpl, StableBTreeMap, memory_manager::VirtualMemory};
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, collections::BTreeSet};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub(crate) struct AgentPrincipal {
    pub(crate) state: PrincipalState,
    pub(crate) published_version: u64,
}

type Memory = VirtualMemory<DefaultMemoryImpl>;
thread_local! {
    static PRINCIPALS: RefCell<StableBTreeMap<Vec<u8>, CompactStored<AgentPrincipal>, Memory>> =
        RefCell::new(StableBTreeMap::init(store::memory(8)));
    // In-flight directory publications, preventing duplicate concurrent calls.
    static PUBLISHING: RefCell<BTreeSet<AccountId>> = const { RefCell::new(BTreeSet::new()) };
}

struct PublishGuard(AccountId);

impl PublishGuard {
    fn acquire(id: AccountId) -> Result<Self> {
        ensure(
            PUBLISHING.with_borrow_mut(|set| set.insert(id)),
            Error::Pending,
        )?;
        Ok(Self(id))
    }
}

impl Drop for PublishGuard {
    fn drop(&mut self) {
        PUBLISHING.with_borrow_mut(|set| {
            set.remove(&self.0);
        });
    }
}

pub(crate) fn is_publishing(id: &AccountId) -> bool {
    PUBLISHING.with_borrow(|set| set.contains(id))
}

pub(crate) fn needs_publish(id: &AccountId) -> bool {
    !is_publishing(id) && load(id).is_some_and(|p| p.published_version < p.state.version)
}

pub(crate) fn load(id: &AccountId) -> Option<AgentPrincipal> {
    PRINCIPALS.with_borrow(|t| t.load(id.as_slice()))
}

pub(crate) fn save(id: &AccountId, p: &AgentPrincipal) {
    PRINCIPALS.with_borrow_mut(|t| t.put(id.as_slice(), p));
}

pub(crate) fn is_command(command: &AccountCommand) -> bool {
    matches!(
        command,
        AccountCommand::EnablePrincipal { .. }
            | AccountCommand::UpdatePrincipal { .. }
            | AccountCommand::RegisterController { .. }
            | AccountCommand::RetireController { .. }
            | AccountCommand::MarkControllerCompromised { .. }
            | AccountCommand::RenameController { .. }
    )
}

fn controller(p: &mut AgentPrincipal, generation: u32) -> Result<&mut HostedController> {
    p.state
        .controllers
        .iter_mut()
        .find(|c| c.generation == generation)
        .ok_or(Error::NotFound)
}

/// Apply one principal command after the shared account-mutation checks.
/// On error neither record changes.
pub(crate) fn apply(
    s: &mut AccountState,
    principal: &mut Option<AgentPrincipal>,
    caller: Principal,
    m: &AccountMutation,
    now: u64,
) -> Result<OperationReceipt> {
    let fp = match account::authorize_mutation_with_context(
        s,
        caller,
        m,
        now,
        None,
        principal.is_none(),
        None,
    )? {
        Authorized::Replay(r) => return Ok(r),
        Authorized::Fresh(fp, _) => fp,
    };
    let next = prepare(s, principal.clone(), m, now)?;
    // All fallible checks finished; no account clone is needed for atomicity.
    s.principal_updated_at = Some(next.state.updated_at);
    let receipt = account::finish(s, &m.approval, fp);
    *principal = Some(next);
    Ok(receipt)
}

/// Build a validated principal candidate without changing the account.
pub(crate) fn prepare(
    s: &AccountState,
    principal: Option<AgentPrincipal>,
    m: &AccountMutation,
    now: u64,
) -> Result<AgentPrincipal> {
    // Every change advances updated_at, so each new valid_from/retired_at is
    // later than all earlier ones and the document never moves backwards.
    let at = principal
        .as_ref()
        .map_or(now, |p| now.max(p.state.updated_at.saturating_add(1)));
    let mut next = match (&m.command, principal) {
        (AccountCommand::EnablePrincipal { principal_type }, None) => AgentPrincipal {
            state: PrincipalState {
                metadata: b"{}".to_vec().into(),
                principal_type: principal_type.clone(),
                controllers: vec![],
                version: 0,
                updated_at: at,
            },
            published_version: 0,
        },
        (AccountCommand::EnablePrincipal { .. }, Some(_)) => return Err(Error::VersionConflict),
        (AccountCommand::UpdatePrincipal { .. }, None) => AgentPrincipal {
            state: PrincipalState {
                metadata: b"{}".to_vec().into(),
                principal_type: PrincipalType::Person,
                controllers: vec![],
                version: 0,
                updated_at: 0,
            },
            published_version: 0,
        },
        (_, None) => return Err(Error::NotFound),
        (_, Some(p)) => p,
    };
    match &m.command {
        AccountCommand::EnablePrincipal { .. } => {}
        AccountCommand::UpdatePrincipal { document } => {
            ensure(
                document.len() <= agent::MAX_PRINCIPAL_DOCUMENT_BYTES,
                Error::QuotaExceeded,
            )?;
            let document: agent_protocols::delegation::PrincipalDocument =
                serde_json::from_slice(document).map_err(|e| invalid(&e.to_string()))?;
            let origin = store::with_config(|cfg| cfg.init.principal_origin.clone());
            ensure_valid(
                document.id == agent::principal_id(&origin, &s.account_id),
                "principal id",
            )?;
            ensure_valid(
                document.protocol == AGENT_DELEGATION_PROTOCOL,
                "principal protocol",
            )?;
            ensure(
                document.updated_at >= 0 && document.updated_at as u64 == next.state.updated_at,
                Error::VersionConflict,
            )?;
            next.state.principal_type = match document.kind.as_deref() {
                Some("person") | None => PrincipalType::Person,
                Some("organization") => PrincipalType::Organization,
                Some("team") => PrincipalType::Team,
                Some("project") => PrincipalType::Project,
                Some("other") => PrincipalType::Other,
                _ => return Err(invalid("principal type")),
            };
            next.state.metadata = agent::principal_metadata(&document)?.into();
        }
        AccountCommand::RegisterController {
            generation,
            public_key,
            name,
            delegation,
            proof,
        } => {
            let expected = next
                .state
                .controllers
                .last()
                .map_or(Some(1), |c| c.generation.checked_add(1))
                .ok_or(Error::QuotaExceeded)?;
            ensure(*generation == expected, Error::VersionConflict)?;
            verify(
                public_key,
                dmsg_protocol::controller_pop_message(
                    s.home_user,
                    &s.account_id,
                    *generation,
                    delegation,
                    m.approval.request_id,
                )
                .as_slice(),
                proof.as_slice(),
            )?;
            next.state.controllers.push(HostedController {
                generation: *generation,
                public_key: *public_key,
                name: name.clone(),
                valid_from: at,
                delegation: delegation.clone(),
                retired_at: None,
                invalid_from: None,
            });
        }
        AccountCommand::RetireController { generation } => {
            let c = controller(&mut next, *generation)?;
            ensure(c.retired_at.is_none(), Error::VersionConflict)?;
            c.retired_at = Some(at);
        }
        AccountCommand::MarkControllerCompromised {
            generation,
            invalid_from,
        } => {
            let c = controller(&mut next, *generation)?;
            let retired_at = *c.retired_at.get_or_insert(at);
            ensure_valid(
                c.valid_from <= *invalid_from
                    && *invalid_from <= retired_at
                    && c.invalid_from.is_none_or(|old| *invalid_from <= old),
                "invalid_from may only be added or moved earlier within the binding",
            )?;
            c.invalid_from = Some(*invalid_from);
        }
        AccountCommand::RenameController { generation, name } => {
            controller(&mut next, *generation)?.name = name.clone();
        }
        _ => return Err(invalid("not a principal command")),
    }
    next.state.version = next
        .state
        .version
        .checked_add(1)
        .ok_or(Error::QuotaExceeded)?;
    next.state.updated_at = at;
    agent::validate_principal_state(&next.state)?;
    // A principal change does not bump the security epoch: the delegation
    // service rechecks the published controller, so device approvals stay valid.
    Ok(next)
}

/// Push the current state to the directory. Idempotent and safe to call
/// concurrently or out of order: the directory accepts only increasing
/// versions, and `published_version` only moves forward.
pub(crate) async fn publish(account_id: AccountId) -> Result<u64> {
    let p = load(&account_id).ok_or(Error::NotFound)?;
    if p.published_version >= p.state.version {
        return Ok(p.published_version);
    }
    let _guard = PublishGuard::acquire(account_id)?;
    let directory = store::with_config(|cfg| cfg.init.directory_canister);
    let result: Result<Publication> =
        dmsg_runtime::call(directory, "publish", (account_id, p.state)).await?;
    let published = result?.version;
    // Reread after the call: another publication or a newer change may have committed.
    let mut p = load(&account_id).ok_or(Error::NotFound)?;
    ensure(published <= p.state.version, Error::IntegrityFailed)?;
    if published > p.published_version {
        p.published_version = published;
        save(&account_id, &p);
    }
    Ok(p.published_version)
}

pub(crate) fn info(account_id: &AccountId, p: AgentPrincipal) -> PrincipalInfo {
    let origin = store::with_config(|cfg| cfg.init.principal_origin.clone());
    PrincipalInfo {
        principal_id: agent::principal_id(&origin, account_id),
        state: p.state,
        published_version: p.published_version,
    }
}
