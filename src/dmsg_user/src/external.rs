//! Exact third-party approvals, separate from document billing and vault access.
use crate::{
    account::{self, VerifiedApproval},
    state::AccountState,
    store,
};
use candid::Principal;
use dmsg_protocol::{
    application_purpose, authenticated, bounded_digest, canonical, integration::*,
};
use dmsg_runtime::admin;
use dmsg_runtime::cert_map::leaf_hash;
use dmsg_runtime::storage::{MapExt, Stored};
use dmsg_types::{integration::*, user::*, *};
use ic_stable_structures::{DefaultMemoryImpl, StableBTreeMap, memory_manager::VirtualMemory};
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, collections::BTreeMap};

type Memory = VirtualMemory<DefaultMemoryImpl>;
const AUTH_DOMAIN: &str = "dmsg/authentication/approve/v1";
const APPLICATION_DOMAIN: &str = "dmsg/application/approve/v1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum ExternalBody {
    Authentication(AuthenticationResult),
    Application(ApplicationApproval),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ApprovedExternal {
    fingerprint: Hash,
    device_id: Hash,
    security_epoch: u64,
    expires_at_ms: u64,
    body: ExternalBody,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct ExternalState {
    hour: u64,
    used: u32,
    operations: BTreeMap<Hash, ApprovedExternal>,
}

thread_local! {
    static EXTERNAL: RefCell<StableBTreeMap<Vec<u8>, Stored<ExternalState>, Memory>> =
        RefCell::new(StableBTreeMap::init(store::memory(7)));
}

fn load(id: &AccountId) -> ExternalState {
    EXTERNAL
        .with_borrow(|t| t.load(id.as_slice()))
        .unwrap_or_default()
}

/// Multisig wallet approvals need their own capability, so a device may sign
/// documents without moving team funds and the reverse.
fn purpose_capability(purpose: &ApprovalPurpose) -> Capability {
    match purpose {
        ApprovalPurpose::WalletCreate
        | ApprovalPurpose::WalletProposal
        | ApprovalPurpose::WalletJoin => Capability::WalletApprove,
        ApprovalPurpose::CashCheckout | ApprovalPurpose::PandaSubscription => {
            Capability::FormalApprove
        }
    }
}

/// What an approval of an application `purpose` needs: the device's
/// capability and the hardware purpose it falls under.
fn application_needs(purpose: &ApprovalPurpose) -> (Capability, Option<HardwarePurpose>) {
    (purpose_capability(purpose), application_purpose(purpose))
}

/// What a third-party authentication needs.
const AUTHENTICATION_NEEDS: (Capability, Option<HardwarePurpose>) = (
    Capability::FormalApprove,
    Some(HardwarePurpose::Attestation),
);

fn capability(body: &ExternalBody) -> Capability {
    match body {
        ExternalBody::Application(a) => purpose_capability(&a.purpose),
        ExternalBody::Authentication(_) => Capability::FormalApprove,
    }
}

fn current_device(
    account: &AccountState,
    device_id: Hash,
    epoch: u64,
    capability: &Capability,
) -> Result<()> {
    ensure(!account.sensitive_policy.frozen, Error::Locked)?;
    ensure(account.security_epoch == epoch, Error::PolicyStale)?;
    let device = account
        .devices
        .get(&device_id)
        .ok_or(Error::DeviceNotApproved)?;
    ensure(
        device.revoked_at.is_none() && device.input.capabilities.contains(capability),
        Error::DeviceNotApproved,
    )
}

#[allow(clippy::too_many_arguments)]
fn precheck<T: Serialize>(
    account: &AccountState,
    caller: Principal,
    approval: &Approval,
    domain: &str,
    command: &T,
    needs: (Capability, Option<HardwarePurpose>),
    at: u64,
    cached: Option<&VerifiedApproval>,
) -> Result<VerifiedApproval> {
    let (capability, purpose) = needs;
    current_device(
        account,
        approval.device_id,
        approval.security_epoch,
        &capability,
    )?;
    let (_, verified) = account::check_device_cached(
        account,
        caller,
        approval,
        domain,
        command,
        (Some(capability), false, purpose),
        at,
        cached,
    )?;
    Ok(verified)
}

fn existing(
    state: &ExternalState,
    account: &AccountState,
    caller: Principal,
    id: Hash,
    fingerprint: Hash,
    at: u64,
) -> Result<Option<ExternalBody>> {
    ensure(account.auth_bindings.contains(&caller), Error::AuthRequired)?;
    let Some(record) = state.operations.get(&id) else {
        return Ok(None);
    };
    ensure(
        record.fingerprint == fingerprint,
        Error::IdempotencyConflict,
    )?;
    current_device(
        account,
        record.device_id,
        record.security_epoch,
        &capability(&record.body),
    )?;
    ensure(at < record.expires_at_ms, Error::Expired)?;
    Ok(Some(record.body.clone()))
}

/// Check capacity before remote work, and again at the local commit point.
/// Returns the approvals already used in the hour of `at`.
fn check_quota(state: &ExternalState, at: u64) -> Result<u32> {
    let count = state
        .operations
        .values()
        .filter(|r| at < r.expires_at_ms)
        .count();
    ensure(count < MAX_ACCOUNT_OPERATIONS, Error::QuotaExceeded)?;
    let used = if state.hour == at / (60 * MINUTE) {
        state.used
    } else {
        0
    };
    ensure(used < MAX_HOURLY_APPROVALS, Error::QuotaExceeded)?;
    Ok(used)
}

/// All validation precedes mutation; failed approvals consume neither quota nor sequences.
fn commit(
    state: &mut ExternalState,
    account: &mut AccountState,
    approval: &Approval,
    fingerprint: Hash,
    body: ExternalBody,
    at: u64,
) -> Result<()> {
    let used = check_quota(state, at)?;
    let expires_at_ms = match &body {
        ExternalBody::Authentication(result) => result.expires_at_ms,
        ExternalBody::Application(application) => {
            application.expires_at_ms.min(approval.expires_at)
        }
    };
    state.operations.retain(|_, r| at < r.expires_at_ms);
    state.hour = at / (60 * MINUTE);
    state.used = used + 1;
    state.operations.insert(
        approval.request_id,
        ApprovedExternal {
            fingerprint,
            device_id: approval.device_id,
            security_epoch: account.security_epoch,
            expires_at_ms,
            body,
        },
    );
    account::finish(account, approval, fingerprint);
    Ok(())
}

/// Records never change after commit, so only added and pruned leaves touch the tree.
/// When `next` has no live operations and its rate-limit hour has passed, drop the row
/// instead of retaining empty state forever. Returns whether the cert tree changed.
fn save_without_publish(
    id: &AccountId,
    old: &ExternalState,
    next: &ExternalState,
    current_hour: u64,
) -> bool {
    if next.operations.is_empty() && next.hour < current_hour {
        EXTERNAL.with_borrow_mut(|t| t.delete(id.as_slice()));
    } else {
        EXTERNAL.with_borrow_mut(|t| t.put(id.as_slice(), next));
    }
    store::CERT.with_borrow_mut(|c| {
        let mut cert_dirty = false;
        for (op, record) in &old.operations {
            if matches!(record.body, ExternalBody::Authentication(_))
                && !next.operations.contains_key(op)
            {
                cert_dirty |= c.delete(&authentication_key(id, op));
            }
        }
        for (op, record) in &next.operations {
            if let ExternalBody::Authentication(result) = &record.body
                && !old.operations.contains_key(op)
            {
                cert_dirty |= c.set(authentication_key(id, op), leaf_hash(&canonical(result)));
            }
        }
        cert_dirty
    })
}

#[cfg(test)]
fn save(id: &AccountId, old: &ExternalState, next: &ExternalState) {
    if save_without_publish(id, old, next, next.hour) {
        store::CERT.with_borrow(|c| c.publish());
    }
}

async fn configuration(
    app: String,
    product: Option<String>,
) -> Result<(AppRegistration, Option<ProductRegistration>)> {
    let commerce = store::with_config(|cfg| cfg.init.commerce_canister);
    let result: Result<(AppRegistration, Option<ProductRegistration>)> =
        dmsg_runtime::call(commerce, "read_integration_configuration", (app, product)).await?;
    result
}

/// Registrations are shared by every user home of the deployment; the
/// commerce service already admits only listed homes.
fn home_binding(app: &AppRegistration, account: &AccountState) -> Result<()> {
    ensure(
        store::with_config(|cfg| app.environment == cfg.init.environment)
            && account.home_user == ic_cdk::api::canister_self(),
        Error::Forbidden,
    )
}

#[ic_cdk::update]
async fn approve_authentication(
    account_id: AccountId,
    request: AuthenticationRequest,
    approval: Approval,
) -> Result<AuthenticationResult> {
    let caller = ic_cdk::api::msg_caller();
    let at = nanos_to_millis(ic_cdk::api::time());
    let account = store::load(&account_id)?;
    ensure(account.auth_bindings.contains(&caller), Error::AuthRequired)?;
    let fingerprint = bounded_digest(AUTH_DOMAIN, &(&request, &approval), MAX_PAYLOAD)?;
    ensure(
        request.operation_id == approval.request_id,
        Error::IntegrityFailed,
    )?;
    let state = load(&account_id);
    if let Some(body) = existing(
        &state,
        &account,
        caller,
        approval.request_id,
        fingerprint,
        at,
    )? {
        return match body {
            ExternalBody::Authentication(result) => Ok(result),
            _ => Err(Error::IdempotencyConflict),
        };
    }
    let verified = precheck(
        &account,
        caller,
        &approval,
        AUTH_DOMAIN,
        &request,
        AUTHENTICATION_NEEDS,
        at,
        None,
    )?;
    check_quota(&state, at)?;
    drop(state);
    store::admit_call(&account_id, at)?;
    let (app, _) = configuration(request.app_id.clone(), None).await?;
    // Time, epoch, sequence and operation state are reread after the external call.
    let at = nanos_to_millis(ic_cdk::api::time());
    let mut account = store::load(&account_id)?;
    let old = load(&account_id);
    if let Some(body) = existing(&old, &account, caller, approval.request_id, fingerprint, at)? {
        return match body {
            ExternalBody::Authentication(result) => Ok(result),
            _ => Err(Error::IdempotencyConflict),
        };
    }
    precheck(
        &account,
        caller,
        &approval,
        AUTH_DOMAIN,
        &request,
        AUTHENTICATION_NEEDS,
        at,
        Some(&verified),
    )?;
    validate_authentication(&request, &app, at)?;
    home_binding(&app, &account)?;
    let result = AuthenticationResult {
        version: INTEGRATION_VERSION,
        expires_at_ms: request.expires_at_ms.min(approval.expires_at),
        request,
        account_id,
        home_user: account.home_user,
        security_epoch: account.security_epoch,
        device_id: approval.device_id,
        approved_at_ms: at,
    };
    let mut next = old.clone();
    commit(
        &mut next,
        &mut account,
        &approval,
        fingerprint,
        ExternalBody::Authentication(result.clone()),
        at,
    )?;
    let cert_dirty = save_without_publish(&account_id, &old, &next, at / (60 * MINUTE));
    store::save_with_cert(&account, cert_dirty, None);
    Ok(result)
}

#[ic_cdk::query]
fn authentication_certificate(account_id: AccountId, operation_id: Hash) -> Result<CertifiedBatch> {
    let caller = ic_cdk::api::msg_caller();
    let at = nanos_to_millis(ic_cdk::api::time());
    let account = store::load(&account_id)?;
    ensure(account.auth_bindings.contains(&caller), Error::AuthRequired)?;
    let state = load(&account_id);
    let record = state.operations.get(&operation_id).ok_or(Error::NotFound)?;
    let ExternalBody::Authentication(result) = &record.body else {
        return Err(Error::Forbidden);
    };
    current_device(
        &account,
        record.device_id,
        record.security_epoch,
        &Capability::FormalApprove,
    )?;
    ensure(at < record.expires_at_ms, Error::Expired)?;
    store::CERT.with_borrow(|c| {
        c.batch(
            ic_cdk::api::canister_self(),
            vec![authentication_key(&account_id, &operation_id)],
            |_| Some(canonical(result)),
        )
    })
}

/// The service allowed to consume an approval. A device approves a wallet
/// decision for the exact wallet it names, which is also the beneficiary
/// subject; wallet creation is fixed to the product's adapter, the hub.
fn service_for(
    application: &ApplicationApproval,
    product: Option<&ProductRegistration>,
) -> Result<Principal> {
    let (commerce_canister, membership_canister) =
        store::with_config(|cfg| (cfg.init.commerce_canister, cfg.init.membership_canister));
    Ok(match application.purpose {
        ApprovalPurpose::CashCheckout => commerce_canister,
        ApprovalPurpose::PandaSubscription => membership_canister,
        ApprovalPurpose::WalletCreate
        | ApprovalPurpose::WalletProposal
        | ApprovalPurpose::WalletJoin => {
            ensure(
                application.beneficiary.subject_bytes.as_ref() == application.service.as_slice(),
                Error::Forbidden,
            )?;
            match (&application.purpose, product) {
                (ApprovalPurpose::WalletCreate, Some(p)) => p.adapter,
                (ApprovalPurpose::WalletCreate, None) => return Err(Error::NotFound),
                _ => application.service,
            }
        }
    })
}

#[ic_cdk::update]
async fn approve_application(application: ApplicationApproval, approval: Approval) -> Result<Hash> {
    let caller = ic_cdk::api::msg_caller();
    let at = nanos_to_millis(ic_cdk::api::time());
    let id = application.approving_account;
    let account = store::load(&id)?;
    ensure(account.auth_bindings.contains(&caller), Error::AuthRequired)?;
    let fingerprint = bounded_digest(APPLICATION_DOMAIN, &(&application, &approval), MAX_PAYLOAD)?;
    let state = load(&id);
    if existing(
        &state,
        &account,
        caller,
        approval.request_id,
        fingerprint,
        at,
    )?
    .is_some()
    {
        return Ok(approval.request_id);
    }
    let verified = precheck(
        &account,
        caller,
        &approval,
        APPLICATION_DOMAIN,
        &application,
        application_needs(&application.purpose),
        at,
        None,
    )?;
    check_quota(&state, at)?;
    drop(state);
    store::admit_call(&id, at)?;
    let (app, product) = configuration(
        application.app_id.clone(),
        Some(application.beneficiary.product_id.clone()),
    )
    .await?;
    let at = nanos_to_millis(ic_cdk::api::time());
    let mut account = store::load(&id)?;
    let old = load(&id);
    if existing(&old, &account, caller, approval.request_id, fingerprint, at)?.is_some() {
        return Ok(approval.request_id);
    }
    precheck(
        &account,
        caller,
        &approval,
        APPLICATION_DOMAIN,
        &application,
        application_needs(&application.purpose),
        at,
        Some(&verified),
    )?;
    let product = product.ok_or(Error::NotFound)?;
    validate_application_approval(
        &application,
        &app,
        &product,
        service_for(&application, Some(&product))?,
        at,
    )?;
    home_binding(&app, &account)?;
    let mut next = old.clone();
    commit(
        &mut next,
        &mut account,
        &approval,
        fingerprint,
        ExternalBody::Application(application),
        at,
    )?;
    let cert_dirty = save_without_publish(&id, &old, &next, at / (60 * MINUTE));
    store::save_with_cert(&account, cert_dirty, None);
    Ok(approval.request_id)
}

/// Read-only revalidation by the fixed consumer. It creates no product order or claim.
#[ic_cdk::update]
async fn verify_application_authorization(
    approval_id: Hash,
    expected: ApplicationApproval,
) -> Result<ApplicationAuthorization> {
    verify_application(ic_cdk::api::msg_caller(), approval_id, expected).await
}

fn check_stored_application(
    account: &AccountState,
    approval_id: Hash,
    expected: &ApplicationApproval,
    at: u64,
) -> Result<u64> {
    let state = load(&account.account_id);
    let record = state.operations.get(&approval_id).ok_or(Error::NotFound)?;
    ensure(
        matches!(&record.body, ExternalBody::Application(approved) if *approved == *expected),
        Error::IdempotencyConflict,
    )?;
    current_device(
        account,
        record.device_id,
        record.security_epoch,
        &capability(&record.body),
    )?;
    ensure(at < record.expires_at_ms, Error::Expired)?;
    Ok(record.expires_at_ms)
}

async fn verify_application(
    caller: Principal,
    approval_id: Hash,
    expected: ApplicationApproval,
) -> Result<ApplicationAuthorization> {
    authenticated(caller)?;
    ensure(caller == expected.service, Error::Forbidden)?;
    // Wallet creation names the hub, which only the registration knows.
    if expected.purpose != ApprovalPurpose::WalletCreate {
        ensure(caller == service_for(&expected, None)?, Error::Forbidden)?;
    } else {
        ensure(
            expected.beneficiary.subject_bytes.as_ref() == expected.service.as_slice(),
            Error::Forbidden,
        )?;
    }
    validate_identifier(&expected.app_id)?;
    validate_identifier(&expected.beneficiary.product_id)?;
    // Require a matching, live stored approval before spending cycles on commerce,
    // blocking cross-canister callers that bypass canister_inspect_message.
    let at = nanos_to_millis(ic_cdk::api::time());
    let account = store::load(&expected.approving_account)?;
    check_stored_application(&account, approval_id, &expected, at)?;
    let (app, product) = configuration(
        expected.app_id.clone(),
        Some(expected.beneficiary.product_id.clone()),
    )
    .await?;
    let at = nanos_to_millis(ic_cdk::api::time());
    let account = store::load(&expected.approving_account)?;
    home_binding(&app, &account)?;
    let product = product.ok_or(Error::NotFound)?;
    let service = service_for(&expected, Some(&product))?;
    ensure(
        caller == service && caller == expected.service,
        Error::Forbidden,
    )?;
    validate_application_approval(&expected, &app, &product, service, at)?;
    let valid_until_ms = check_stored_application(&account, approval_id, &expected, at)?;
    Ok(ApplicationAuthorization {
        approval_id,
        approval_hash: application_approval_hash(&expected),
        security_epoch: account.security_epoch,
        verified_at_ms: at,
        valid_until_ms,
    })
}

/// Bounded maintenance cleanup removes expired authentication/approval records
/// and drops empty rows once their rate-limit hour has elapsed.
#[ic_cdk::update]
fn prune_external_approvals(after: serde_bytes::ByteBuf) -> Option<serde_bytes::ByteBuf> {
    let governance = store::with_config(|cfg| cfg.init.governance);
    if admin::check_admin(ic_cdk::api::msg_caller(), governance).is_err() {
        return None;
    }
    let at = nanos_to_millis(ic_cdk::api::time());
    prune_external_approvals_at(after.into_vec(), at).map(Into::into)
}

fn prune_external_approvals_at(after: Vec<u8>, at: u64) -> Option<Vec<u8>> {
    use std::ops::Bound::{Excluded, Unbounded};
    let current_hour = at / (60 * MINUTE);
    let keys: Vec<Vec<u8>> = EXTERNAL.with_borrow(|t| {
        t.keys_range((Excluded(after), Unbounded))
            .take(64)
            .collect()
    });
    let mut cursor = None;
    let mut cert_dirty = false;
    for key in keys {
        if cursor.is_some() && store::prune_budget_exceeded() {
            break;
        }
        let Ok(raw) = <[u8; 12]>::try_from(key.as_slice()) else {
            cursor = Some(key);
            continue;
        };
        let id = AccountId(raw);
        let Some(old) = EXTERNAL.with_borrow(|t| t.load(&key)) else {
            cursor = Some(key);
            continue;
        };
        let mut next = old.clone();
        next.operations.retain(|_, r| at < r.expires_at_ms);
        let drop_empty = next.operations.is_empty() && next.hour < current_hour;
        if drop_empty || next.operations.len() != old.operations.len() {
            cert_dirty |= save_without_publish(&id, &old, &next, current_hour);
        }
        cursor = Some(key);
    }
    if cert_dirty {
        store::CERT.with_borrow(|c| c.publish());
    }
    cursor
}

/// Confirm an exact product preparation before the local execution commit.
/// Remote permission changes after this check are also enforced by product commit.
/// Each outbound cross-canister call is counted individually against the hourly limit.
pub(crate) async fn authorize_action(
    id: &AccountId,
    action: &dmsg_types::app_action::AppAction,
    at: u64,
) -> Result<()> {
    dmsg_protocol::app_action::validate_app_action(action)?;
    ensure(action.signing_account == *id, Error::Forbidden)?;
    store::admit_call(id, at)?;
    let (app, _) = configuration(action.app_id.clone(), None).await?;
    let at = nanos_to_millis(ic_cdk::api::time());
    dmsg_protocol::app_action::validate_action_admission(action, &app, at)?;
    // Account homes are immutable, so this binding check needs no reread.
    home_binding(&app, &store::load(id)?)?;
    store::admit_call(id, at)?;
    let approved: Result<()> = dmsg_runtime::call(
        app.action_authority,
        "verify_dmsg_action",
        (*id, action.clone()),
    )
    .await?;
    approved?;
    // A governance change during the authority call invalidates the admission.
    let at = nanos_to_millis(ic_cdk::api::time());
    store::admit_call(id, at)?;
    let (current, _) = configuration(action.app_id.clone(), None).await?;
    let at = nanos_to_millis(ic_cdk::api::time());
    ensure(current == app, Error::PolicyStale)?;
    dmsg_protocol::app_action::validate_action_admission(action, &current, at)
}

/// Personal-account product consent. Project products use their own registered authority.
#[ic_cdk::update]
async fn authorize_product_billing(
    request: dmsg_types::integration_billing::ProductAuthorizationRequest,
) -> Result<dmsg_types::integration_billing::ProductAuthorization> {
    use dmsg_protocol::commerce_v2::*;
    use dmsg_types::integration_billing::ProductAuthorization;
    let caller = ic_cdk::api::msg_caller();
    let method = match request.account_approval.purpose {
        ApprovalPurpose::CashCheckout => SettlementMethod::Cash,
        ApprovalPurpose::PandaSubscription => SettlementMethod::Panda,
        _ => return Err(Error::Forbidden),
    };
    let home = ic_cdk::api::canister_self();
    let b = &request.offer.beneficiary;
    ensure(
        request.user_home == home
            && b.authority_canister == home
            && b.subject_schema == "dmsg-account-v1"
            && b.subject_bytes.as_ref() == request.account_approval.approving_account.as_slice(),
        Error::Forbidden,
    )?;
    let at = nanos_to_millis(ic_cdk::api::time());
    validate_product_request(&request, caller, method.clone(), at)?;
    let checked = verify_application(
        caller,
        request.approval_id,
        request.account_approval.clone(),
    )
    .await?;
    let at = nanos_to_millis(ic_cdk::api::time());
    validate_product_request(&request, caller, method, at)?;
    Ok(ProductAuthorization {
        request_hash: product_authorization_hash(&request),
        operator: request.account_approval.actor,
        verified_at_ms: at,
        valid_until_ms: checked.valid_until_ms.min(at.saturating_add(MINUTE)),
    })
}

/// A registered product may check whether its own account beneficiary still exists.
#[ic_cdk::update]
async fn verify_product_account(
    app_id: String,
    beneficiary: dmsg_types::membership::Beneficiary,
) -> Result<()> {
    let caller = ic_cdk::api::msg_caller();
    authenticated(caller)?;
    let home = ic_cdk::api::canister_self();
    validate_identifier(&app_id)?;
    validate_identifier(&beneficiary.product_id)?;
    ensure(
        beneficiary.authority_canister == home && beneficiary.subject_schema == "dmsg-account-v1",
        Error::Forbidden,
    )?;
    let id = AccountId(
        beneficiary
            .subject_bytes
            .as_ref()
            .try_into()
            .map_err(|_| Error::IntegrityFailed)?,
    );
    ensure(!store::load(&id)?.sensitive_policy.frozen, Error::Locked)?;
    let (app, product) = configuration(app_id, Some(beneficiary.product_id.clone())).await?;
    let product = product.ok_or(Error::NotFound)?;
    validate_subject(&beneficiary, &product)?;
    ensure(
        caller == product.adapter
            && store::with_config(|cfg| app.environment == cfg.init.environment),
        Error::Forbidden,
    )?;
    let account = store::load(&id)?;
    ensure(!account.sensitive_policy.frozen, Error::Locked)
}

#[cfg(test)]
#[path = "external_tests.rs"]
mod tests;
