//! Account security with the user home (`docs/protocol/account_root_zh.md`):
//! the login Principals bound to the account, the sensitive-execution
//! policy, the recovery delay and disputes of a pending recovery. Every
//! change is an account mutation an administrator device signs once a
//! person approves it in the approval center; a dispute any active device
//! may sign.
//!
//! Binding another login takes three steps: the new login asks with a
//! one-time nonce, an administrator device approves `BindAuth { principal,
//! nonce }`, and the new login accepts with the same nonce within ten
//! minutes (`accept_auth_binding`). On one device the daemon holds both
//! logins: a login started for binding hands its identity to the approval,
//! which accepts as soon as the administrator's change commits. Across
//! devices the request travels as a token.

use crate::account::AccountState;
use crate::approval::{Action, HIGH_RISK_TTL_MS};
use crate::client::{Client, LoginUnlock, Status};
use crate::codec::{b64, canonical, decode, principal_input, unb64};
use crate::hold::{Hold, Unlocked};
use crate::ic::Ic;
use crate::now_ms;
use candid::Principal;
use dmsg_protocol::validate_content_recovery_mode;
use dmsg_types::{
    AccountId, DAY, Error, Hash, Result, ensure, ensure_valid,
    user::{AccountCommand, ContentRecoveryMode, PendingRecovery, SensitivePolicy},
};
use ic_agent::Identity;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use std::sync::Arc;

/// Format of a binding request token.
pub const AUTH_REQUEST: &str = "dmsg-auth-request/1";
/// A binding request is valid this long.
const REQUEST_MS: u64 = 300_000;
/// An approved binding waits this long for its login.
const ACCEPT_MS: u64 = 600_000;
/// The binding request of a login, in its workspace's metadata.
const BINDING: &str = "binding:";

#[derive(Serialize, Deserialize)]
pub(super) struct AuthPacket {
    pub(super) format: String,
    pub(super) home: Principal,
    pub(super) account: AccountId,
    pub(super) principal: Principal,
    pub(super) nonce: Hash,
    pub(super) expires_at: u64,
}

/// A binding request another login produced, after its checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BindingRequest {
    /// The login asking to be bound.
    pub principal: Principal,
    /// Its one-time nonce.
    pub nonce: Hash,
    /// Deadline of the original request.
    pub expires_at: u64,
}

/// A login waiting on this device for its binding: the identity that
/// accepts once the administrator's approval commits.
#[derive(Clone)]
pub(crate) struct PendingBinding {
    principal: Principal,
    nonce: Hash,
    ic: Ic,
    expires_at: u64,
    accept_until: u64,
    passkey: Option<(crate::login::KeptLogin, crate::passkey::DeviceLogin)>,
}

/// A pending recovery for display.
pub(crate) fn recovery_view(pending: &PendingRecovery, device: &Hash) -> Json {
    json!({
        "op_id": hex::encode(*pending.request.op_id),
        "digest": hex::encode(*dmsg_protocol::digest("dmsg/pending-recovery/v1", pending)),
        "new_auth": pending.request.new_auth.to_text(),
        "device_id": hex::encode(*pending.request.device.device_id),
        "this_device": pending.request.device.device_id == *device,
        "execute_after": pending.execute_after,
        "expires_at": pending.request.expires_at,
    })
}

/// A change of account security, as an approval request carries it. Login
/// Principals are text: approval records are internally tagged, and their
/// encoding does not keep a Principal's bytes.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum AccountChange {
    /// Bind another login; it accepts with `nonce`.
    BindLogin {
        /// The login Principal.
        principal: String,
        /// Its one-time nonce.
        nonce: Hash,
    },
    /// Remove a bound login.
    RemoveLogin {
        /// The login Principal.
        principal: String,
    },
    /// Replace the sensitive-execution policy.
    Policy {
        /// The new policy.
        policy: SensitivePolicy,
        /// The policy it replaces, as read when asked, so the review shows
        /// what changes.
        previous: Option<SensitivePolicy>,
    },
    /// Set the recovery delay.
    RecoveryDelay {
        /// Milliseconds, one to seven days.
        delay_ms: u64,
    },
    /// Change on-chain recovery. A mode change also rotates the content root.
    RecoveryPolicy {
        /// Whether login-authorized recovery is allowed.
        enabled: bool,
        /// Waiting period in milliseconds, one to seven days.
        delay_ms: u64,
    },
    /// Change post-quantum recovery policy (`takeover_enabled`, `delay_ms`,
    /// `content_recovery`, and one-way `pq_lock`). Rotates the root if needed.
    PqRecoveryPolicy {
        /// Whether login-authorized delayed takeover is allowed.
        takeover_enabled: bool,
        /// Waiting period in milliseconds, one to seven days.
        delay_ms: u64,
        /// Content recovery mode (`None`, `VetKdClassic`, or `OfflinePqKit`).
        content_recovery: ContentRecoveryMode,
        /// One-way lock preventing future classical root / vetKD downgrades.
        pq_lock: bool,
        /// Previous `pq_lock` observed when creating the approval request.
        #[serde(default)]
        previous_pq_lock: bool,
    },
    /// Cancel a pending recovery.
    DisputeRecovery {
        /// Its operation ID.
        op_id: Hash,
    },
}

impl AccountChange {
    pub(crate) fn reviewed_command(&self, state: &AccountState) -> Result<AccountCommand> {
        match self {
            Self::PqRecoveryPolicy {
                previous_pq_lock, ..
            } => ensure(
                *previous_pq_lock == state.security.pq.as_ref().is_some_and(|p| p.pq_lock),
                Error::PolicyStale,
            )?,
            Self::Policy {
                previous: Some(policy),
                ..
            } => {
                ensure(*policy == state.info.sensitive_policy, Error::PolicyStale)?;
            }
            _ => {}
        }
        self.command()
    }

    /// The account mutation that makes the change.
    ///
    /// # Errors
    /// Returns `Error::InvalidInput` for a malformed Principal.
    pub fn command(&self) -> Result<AccountCommand> {
        Ok(match self {
            AccountChange::BindLogin {
                principal: p,
                nonce,
            } => AccountCommand::BindAuth {
                principal: principal_input(p)?,
                nonce: *nonce,
            },
            AccountChange::RemoveLogin { principal: p } => AccountCommand::RemoveAuth {
                principal: principal_input(p)?,
            },
            AccountChange::Policy { policy, .. } => AccountCommand::SetPolicy {
                policy: policy.clone(),
            },
            AccountChange::RecoveryDelay { delay_ms } => AccountCommand::SetRecoveryDelay {
                delay_ms: *delay_ms,
            },
            AccountChange::RecoveryPolicy { enabled, delay_ms } => {
                AccountCommand::SetRecoveryPolicy {
                    enabled: *enabled,
                    delay_ms: *delay_ms,
                }
            }
            AccountChange::PqRecoveryPolicy {
                takeover_enabled,
                delay_ms,
                content_recovery,
                pq_lock,
                ..
            } => AccountCommand::SetPqRecoveryPolicy {
                takeover_enabled: *takeover_enabled,
                delay_ms: *delay_ms,
                content_recovery: content_recovery.clone(),
                pq_lock: *pq_lock,
            },
            AccountChange::DisputeRecovery { op_id } => {
                AccountCommand::DisputeRecovery { op_id: *op_id }
            }
        })
    }

    /// The change for display.
    pub fn view(&self) -> Json {
        match self {
            AccountChange::BindLogin { principal, nonce } => json!({
                "change": "bind_login",
                "principal": principal,
                "nonce": hex::encode(**nonce),
            }),
            AccountChange::RemoveLogin { principal } => json!({
                "change": "remove_login",
                "principal": principal,
            }),
            AccountChange::Policy { policy, previous } => {
                let purposes = |p: &SensitivePolicy| {
                    p.allowed_purposes
                        .iter()
                        .map(|p| format!("{p:?}"))
                        .collect::<Vec<_>>()
                };
                json!({
                    "change": "policy",
                    "frozen": policy.frozen,
                    "allowed_purposes": purposes(policy),
                    "daily_executions": policy.daily_executions,
                    "previous": previous.as_ref().map(|p| json!({
                        "frozen": p.frozen,
                        "allowed_purposes": purposes(p),
                        "daily_executions": p.daily_executions,
                    })),
                })
            }
            AccountChange::RecoveryDelay { delay_ms } => json!({
                "change": "recovery_delay",
                "delay_ms": delay_ms,
            }),
            AccountChange::RecoveryPolicy { enabled, delay_ms } => json!({
                "change": "recovery_policy", "enabled": enabled, "delay_ms": delay_ms,
            }),
            AccountChange::PqRecoveryPolicy {
                takeover_enabled,
                delay_ms,
                content_recovery,
                pq_lock,
                previous_pq_lock,
            } => {
                let (mode, kit_id) = match content_recovery {
                    ContentRecoveryMode::None => ("none", None),
                    ContentRecoveryMode::VetKdClassic => ("vetkd_classic", None),
                    ContentRecoveryMode::OfflinePqKit { kit_id, .. } => {
                        ("offline_pq_kit", Some(hex::encode(kit_id.as_slice())))
                    }
                };
                json!({
                    "change": "pq_recovery_policy",
                    "takeover_enabled": takeover_enabled,
                    "delay_ms": delay_ms,
                    "content_recovery": mode,
                    "offline_kit_id": kit_id,
                    "pq_lock": pq_lock,
                    "previous_pq_lock": previous_pq_lock,
                    "takeover_authority_warning": *takeover_enabled,
                    "pq_unlock_history_exposure_warning": *previous_pq_lock && !*pq_lock,
                })
            }
            AccountChange::DisputeRecovery { op_id } => json!({
                "change": "dispute_recovery",
                "op_id": hex::encode(**op_id),
            }),
        }
    }
}

impl Client {
    /// The view [`account_security`] returns of `state`.
    fn security_view(
        &self,
        state: &AccountState,
        pq_info: Option<&dmsg_types::user::AccountPqInfo>,
    ) -> Result<Json> {
        let info = &state.info;
        let principal = self.session()?.principal;
        let recovery_enabled = info.recovery_enabled.unwrap_or(true);
        let mut vault_devices = 0usize;
        let mut devices_without_pq = 0usize;
        for (id, device) in &info.devices {
            if device.revoked_at.is_none()
                && device
                    .input
                    .capabilities
                    .contains(&dmsg_types::user::Capability::VaultUnlock)
            {
                vault_devices += 1;
                if !state
                    .security
                    .pq_commitments
                    .get(id)
                    .is_some_and(|c| c.kem_suite == crate::pqc::XWING_SUITE)
                {
                    devices_without_pq += 1;
                }
            }
        }
        let own_pq = state
            .security
            .pq_commitments
            .get(&self.workspace.meta.device_id);
        let (content_recovery, offline_kit_id, offline_rk_pub) =
            match pq_info.map(|p| &p.content_recovery) {
                Some(ContentRecoveryMode::None) => ("none", None, None),
                Some(ContentRecoveryMode::VetKdClassic) => ("vetkd_classic", None, None),
                Some(ContentRecoveryMode::OfflinePqKit { kit_id, rk_pub, .. }) => (
                    "offline_pq_kit",
                    Some(hex::encode(kit_id.as_slice())),
                    Some(b64(rk_pub.as_slice())),
                ),
                None => {
                    if state
                        .security
                        .pq
                        .as_ref()
                        .is_some_and(|p| p.offline_recovery_digest.is_some())
                    {
                        ("offline_pq_kit", None, None)
                    } else if recovery_enabled {
                        ("vetkd_classic", None, None)
                    } else {
                        ("none", None, None)
                    }
                }
            };
        let offline_digest = state
            .security
            .pq
            .as_ref()
            .and_then(|pq| pq.offline_recovery_digest);
        let expected_root_vetkd = content_recovery == "vetkd_classic";
        let vetkd_mismatch = info
            .current_root
            .as_ref()
            .is_some_and(|root| root.recovery_enabled.unwrap_or(true) != expected_root_vetkd);
        let offline_root_pending = offline_digest.is_some()
            && info
                .current_root
                .as_ref()
                .is_none_or(|root| root.suite != crate::pqc::ROOT_SUITE_V4);
        let recovery_updating = vetkd_mismatch
            || offline_root_pending
            || info.vault_write_state == dmsg_types::user::VaultWriteState::RekeyRequired;
        let pq_view = json!({
            "leaf_present": state.security.pq.is_some(),
            "pq_lock": state.security.pq.as_ref().is_some_and(|pq| pq.pq_lock),
            "pq_root_strict": state.security.pq.as_ref().is_some_and(|pq| pq.pq_root_strict),
            "pq_since_generation": state.security.pq.as_ref().and_then(|pq| pq.pq_since_generation),
            "content_recovery": content_recovery,
            "offline_kit_id": offline_kit_id,
            "offline_rk_pub": offline_rk_pub,
            "offline_recovery_digest": offline_digest.map(|h| hex::encode(*h)),
            // Only report offline recovery as ready once both the policy
            // commitment and the rotated RootBundle v4 have committed.
            "offline_recovery_ready": offline_digest.is_some() && !recovery_updating,
            "content_root_reset_generation": state.security.pq.as_ref().and_then(|pq| pq.content_root_reset_generation),
            "root_suite": info.current_root.as_ref().map(|r| r.suite.as_str()),
            "all_vault_devices_pq": vault_devices > 0 && devices_without_pq == 0,
            "devices_without_pq": devices_without_pq,
            "this_device_pq_kem": own_pq.is_some_and(|c| c.kem_suite == crate::pqc::XWING_SUITE),
            "this_device_pq_signing": own_pq.is_some_and(|c| c.sig_suite.as_deref() == Some(crate::pqc::MLDSA65_SUITE) && c.sig_digest.is_some()),
        });
        Ok(json!({
            "logins": info.auth_bindings.iter().map(|p| json!({
                "principal": p.to_text(),
                "current": *p == principal,
            })).collect::<Vec<_>>(),
            "policy": {
                "frozen": info.sensitive_policy.frozen,
                "allowed_purposes": info.sensitive_policy.allowed_purposes.iter().map(|p| format!("{p:?}")).collect::<Vec<_>>(),
                "daily_executions": info.sensitive_policy.daily_executions,
            },
            "recovery_delay_ms": info.recovery_delay_ms,
            "recovery_enabled": recovery_enabled,
            "recovery_updating": recovery_updating,
            "pq": pq_view,
            "pending_recovery": info.pending_recovery.as_ref().map(|p| recovery_view(p, &self.workspace.meta.device_id)),
            "notification": state.security.snapshot.pending_recovery_digest.map(|hash| json!({
                "id": crate::notifications::item_id(&info.account_id.to_string(), &crate::notifications::Target::Recovery(hex::encode(*hash))),
                "version": state.security.snapshot.account_version.to_string(),
            })),
            "recovered_device": info.recovered_device.map(|(d, g)| json!({"device_id": hex::encode(*d), "generation": g})),
        }))
    }

    /// Ask an administrator device of `account` to bind this login, which
    /// has no account yet: a token to hand over. The nonce stays in this
    /// login's workspace until it accepts.
    ///
    /// # Errors
    /// Returns `Error::IdempotencyConflict` when the login already has an
    /// account and `Error::NotFound` when no user home knows `account`.
    pub async fn bind_request(&mut self, account: &AccountId) -> Result<String> {
        let principal = self.session()?.principal;
        ensure(self.locate().await?.is_none(), Error::IdempotencyConflict)?;
        let home = self.peer_security(account).await?.snapshot.home_user;
        let packet = AuthPacket {
            format: AUTH_REQUEST.into(),
            home,
            account: *account,
            principal,
            nonce: self.binding_nonce(home, account)?,
            expires_at: now_ms() + REQUEST_MS,
        };
        Ok(b64(&canonical(&packet)))
    }

    /// Check a binding token for this administrator's account.
    ///
    /// # Errors
    /// A token for another home or account, or an expired one, is refused.
    pub fn inspect_binding(&self, token: &str) -> Result<BindingRequest> {
        self.inspect_binding_at(token, now_ms())
    }

    pub(crate) fn inspect_binding_at(&self, token: &str, now: u64) -> Result<BindingRequest> {
        ensure(token.len() <= 1024, Error::QuotaExceeded)?;
        let packet: AuthPacket = decode(&unb64(token)?, 1024)?;
        let account = self.account()?;
        ensure(
            packet.format == AUTH_REQUEST
                && packet.home == account.home
                && packet.account == account.id,
            Error::IntegrityFailed,
        )?;
        ensure(
            packet.expires_at > now && packet.expires_at <= now + REQUEST_MS,
            Error::Expired,
        )?;
        dmsg_protocol::authenticated(packet.principal)?;
        Ok(BindingRequest {
            principal: packet.principal,
            nonce: packet.nonce,
            expires_at: packet.expires_at,
        })
    }

    /// Accept the binding an administrator approved for this login's
    /// request, then continue in the account's workspace: unlocked when this
    /// device already belongs to it, otherwise waiting to pair or recover.
    ///
    /// # Errors
    /// Returns `Error::NotFound` without this login's request or until an
    /// administrator approved it.
    pub async fn bind_accept(&mut self, account: &AccountId) -> Result<Status> {
        match self.prepare_bind_accept(account).await? {
            Some(prepared) => {
                let key = prepared.open();
                self.complete_login_unlock(prepared, key).await
            }
            None => self.status(),
        }
    }

    /// The nonce this login's requests to join `account` carry. They share
    /// one until it is accepted: an administrator may approve any of them.
    pub(crate) fn binding_nonce(&self, home: Principal, account: &AccountId) -> Result<Hash> {
        if let Some(nonce) = self.pending_binding_nonce(account)? {
            return Ok(nonce);
        }
        let nonce = Hash::new(crate::crypto::random_id());
        self.workspace
            .store
            .set_meta(&format!("{BINDING}{account}"), &(home, nonce))?;
        Ok(nonce)
    }

    /// The nonce of this login's requests to join `account`, if it made any.
    pub(crate) fn pending_binding_nonce(&self, account: &AccountId) -> Result<Option<Hash>> {
        Ok(self
            .workspace
            .store
            .meta::<(Principal, Hash)>(&format!("{BINDING}{account}"))?
            .map(|(_, nonce)| nonce))
    }

    pub(crate) fn forget_binding_nonce(&self, account: &AccountId) -> Result<()> {
        self.workspace
            .store
            .delete_meta(&format!("{BINDING}{account}"))
    }

    /// Accept the login binding without waiting for a bound workspace's
    /// hardware on the client executor.
    ///
    /// # Errors
    /// As [`Self::bind_accept`].
    pub async fn prepare_bind_accept(
        &mut self,
        account: &AccountId,
    ) -> Result<Option<LoginUnlock>> {
        let key = format!("{BINDING}{account}");
        let (home, nonce): (Principal, Hash) =
            self.workspace.store.meta(&key)?.ok_or(Error::NotFound)?;
        let ic = self.session()?.ic.clone();
        let accepted: Result<()> = ic
            .update(home, "accept_auth_binding", (account, nonce))
            .await?;
        accepted?;
        self.forget_binding_nonce(account)?;
        self.prepare_enter().await
    }

    /// The same-device binding: `identity` is a second login, completed for
    /// this account. It waits here while a person approves binding it; the
    /// approval then accepts with it. Returns the approval request.
    ///
    /// # Errors
    /// Returns `Error::IdempotencyConflict` for a login that already has an
    /// account or is the current one.
    pub async fn bind_login(
        &mut self,
        source: &str,
        identity: Arc<dyn Identity>,
        expires_at: u64,
    ) -> Result<Json> {
        self.keys()?;
        let current = self.session()?.principal;
        let account = self.account()?.clone();
        let ic = Ic::connect(&self.config, identity).await?;
        let principal = ic.principal()?;
        dmsg_protocol::authenticated(principal)?;
        ensure(principal != current, Error::IdempotencyConflict)?;
        let homes = self.homes().await?;
        ensure(
            crate::account::find_account(&ic, &homes).await?.is_none(),
            Error::IdempotencyConflict,
        )?;
        let state = self.refresh(account.home, &account.id).await?;
        ensure(
            !state.info.auth_bindings.contains(&principal),
            Error::IdempotencyConflict,
        )?;
        let nonce = Hash::new(crate::crypto::random_id());
        let now = now_ms();
        ensure(expires_at > now, Error::Expired)?;
        self.binding = Some(PendingBinding {
            principal,
            nonce,
            ic,
            expires_at,
            accept_until: expires_at.min(now + ACCEPT_MS),
            passkey: None,
        });
        self.account_request(
            source,
            AccountChange::BindLogin {
                principal: principal.to_text(),
                nonce,
            },
        )
        .await
    }

    /// Bind a callback's identity, retaining a first-party credential until the
    /// administrator approves it. Only that approval makes it the primary login.
    /// # Errors
    /// As bind_login; persistent Passkey login also requires device binding.
    pub async fn bind_delegated_login(
        &mut self,
        source: &str,
        login: crate::login::Delegated,
    ) -> Result<Json> {
        if login.passkey.is_some() {
            ensure(self.workspace.bound()?, Error::Forbidden)?;
        }
        let renewable = login.passkey.map(|key| (login.kept, key));
        let view = self
            .bind_login(source, login.identity, login.expires_at)
            .await?;
        self.binding.as_mut().ok_or(Error::IntegrityFailed)?.passkey = renewable;
        Ok(view)
    }

    /// [`account_request`], for callers that hold the client throughout.
    ///
    /// # Errors
    /// As [`account_request`].
    pub async fn account_request(&mut self, source: &str, change: AccountChange) -> Result<Json> {
        account_request(&self.hold(), source, change).await
    }

    /// [`account_request`] with the account's state read.
    fn account_change_request(
        &mut self,
        source: &str,
        change: AccountChange,
        command: &AccountCommand,
        state: &AccountState,
    ) -> Result<Json> {
        let principal = self.session()?.principal;
        let own = state.active(&self.workspace.meta.device_id)?;
        let admin = own.input.role == dmsg_types::user::ControllerRole::Administrator
            && own
                .input
                .capabilities
                .contains(&dmsg_types::user::Capability::RootManage);
        let info = &state.info;
        match command {
            AccountCommand::BindAuth { principal, .. } => {
                dmsg_protocol::authenticated(*principal)?;
                ensure(admin, Error::Forbidden)?;
                ensure(
                    !info.auth_bindings.contains(principal),
                    Error::IdempotencyConflict,
                )?;
            }
            AccountCommand::RemoveAuth { principal: removed } => {
                ensure(admin, Error::Forbidden)?;
                ensure_valid(
                    info.auth_bindings.contains(removed) && info.auth_bindings.len() > 1,
                    "login",
                )?;
                // The login in use stays; log in with another one to remove it.
                ensure(*removed != principal, Error::Forbidden)?;
            }
            AccountCommand::SetPolicy { policy } => {
                ensure(admin, Error::Forbidden)?;
                check_policy(policy)?;
            }
            AccountCommand::SetRecoveryDelay { delay_ms } => {
                ensure(admin, Error::Forbidden)?;
                ensure_valid((DAY..=7 * DAY).contains(delay_ms), "recovery delay")?;
                ensure(info.pending_recovery.is_none(), Error::Pending)?;
            }
            AccountCommand::SetRecoveryPolicy { enabled, delay_ms } => {
                ensure(
                    admin
                        && own
                            .input
                            .capabilities
                            .contains(&dmsg_types::user::Capability::VaultUnlock),
                    Error::Forbidden,
                )?;
                self.roots()?;
                ensure_valid((DAY..=7 * DAY).contains(delay_ms), "recovery delay")?;
                ensure(!*enabled || info.pending_recovery.is_none(), Error::Pending)?;
                if *enabled && state.security.pq.as_ref().is_some_and(|p| p.pq_lock) {
                    return Err(Error::Forbidden);
                }
            }
            AccountCommand::SetPqRecoveryPolicy {
                takeover_enabled,
                delay_ms,
                content_recovery,
                pq_lock,
            } => {
                ensure(
                    admin
                        && own
                            .input
                            .capabilities
                            .contains(&dmsg_types::user::Capability::VaultUnlock),
                    Error::Forbidden,
                )?;
                self.roots()?;
                ensure_valid((DAY..=7 * DAY).contains(delay_ms), "recovery delay")?;
                validate_content_recovery_mode(content_recovery)?;
                if matches!(content_recovery, ContentRecoveryMode::VetKdClassic) {
                    ensure(*takeover_enabled && !*pq_lock, Error::Forbidden)?;
                }
                // Older vault devices cannot carry an offline kit, and with
                // takeover but no vetKD they would wrap a vetKD envelope anyway.
                let pq_only = *pq_lock
                    || match content_recovery {
                        ContentRecoveryMode::OfflinePqKit { .. } => true,
                        ContentRecoveryMode::None => *takeover_enabled,
                        ContentRecoveryMode::VetKdClassic => false,
                    };
                if pq_only {
                    ensure(state.security.all_vault_devices_pq(), Error::Forbidden)?;
                }
            }
            AccountCommand::DisputeRecovery { op_id } => ensure(
                info.pending_recovery
                    .as_ref()
                    .is_some_and(|p| p.request.op_id == *op_id),
                Error::NotFound,
            )?,
            _ => return Err(Error::Forbidden),
        }
        let request = self.approval_create(
            source,
            Action::Account { change },
            now_ms() + HIGH_RISK_TTL_MS,
        )?;
        self.approval_view(&request)
    }

    /// Run an approved security change; a binding approved on this device
    /// is accepted right after it commits.
    pub(crate) async fn account_execute(&mut self, change: &AccountChange) -> Result<()> {
        ensure(self.pending()?.is_none(), Error::Pending)?;
        let account = self.account()?.clone();
        let state = self.refresh(account.home, &account.id).await?;
        let command = change.reviewed_command(&state)?;
        self.mutate_with_state(&state, command.clone(), None)
            .await?;
        let finished = self.finish_account_change(&command).await;
        match command {
            // The policy has committed and writes wait for its root: leave the
            // request unknown so reconciliation retries the rotation, never
            // waiting as if nothing ran.
            AccountCommand::SetRecoveryPolicy { .. }
            | AccountCommand::SetPqRecoveryPolicy { .. } => {
                finished.map_err(|_| Error::ExecutionUnknown)
            }
            _ => finished,
        }
    }

    /// Settle an approved security change whose outcome is unknown.
    pub(crate) async fn account_reconcile(&mut self, change: &AccountChange) -> Result<()> {
        self.resume().await?;
        self.finish_account_change(&change.command()?).await
    }

    pub(crate) async fn finish_account_change(&mut self, command: &AccountCommand) -> Result<()> {
        match command {
            AccountCommand::SetRecoveryPolicy { enabled, delay_ms } => {
                let account = self.account()?.clone();
                let state = self.refresh(account.home, &account.id).await?;
                ensure(
                    state.info.recovery_enabled == Some(*enabled)
                        && state.info.recovery_delay_ms == *delay_ms,
                    Error::PolicyStale,
                )?;
                if state.info.vault_write_state == dmsg_types::user::VaultWriteState::RekeyRequired
                {
                    self.load_root().await?;
                    self.rotate_root().await?;
                }
            }
            AccountCommand::SetPqRecoveryPolicy {
                takeover_enabled,
                delay_ms,
                content_recovery,
                pq_lock,
            } => {
                let account = self.account()?.clone();
                let state = self.refresh(account.home, &account.id).await?;
                let current =
                    crate::account::fetch_account_pq(&self.session()?.ic, &state.security).await?;
                ensure(
                    current.is_some_and(|policy| {
                        policy.takeover_enabled == *takeover_enabled
                            && policy.recovery_delay_ms == *delay_ms
                            && policy.pq_lock == *pq_lock
                            && policy.content_recovery == *content_recovery
                    }),
                    Error::PolicyStale,
                )?;
                if state.info.vault_write_state == dmsg_types::user::VaultWriteState::RekeyRequired
                {
                    self.load_root().await?;
                    self.rotate_root().await?;
                }
            }
            _ => {}
        }
        self.accept_pending(command).await
    }

    /// Accept with the waiting login the binding this device just approved.
    async fn accept_pending(&mut self, command: &AccountCommand) -> Result<()> {
        if let AccountCommand::RemoveAuth { principal } = command {
            self.bound_logins.remove(principal);
            return Ok(());
        }
        let AccountCommand::BindAuth { principal, nonce } = command else {
            return Ok(());
        };
        let Some(binding) = self
            .binding
            .as_ref()
            .filter(|b| b.principal == *principal && b.nonce == *nonce)
            .cloned()
        else {
            return Ok(());
        };
        ensure(binding.accept_until > now_ms(), Error::Expired)?;
        let account = self.account()?.clone();
        let accepted: Result<()> = binding
            .ic
            .update(account.home, "accept_auth_binding", (account.id, *nonce))
            .await?;
        accepted?;
        self.binding = None;
        let now = now_ms();
        self.bound_logins.retain(|_, (_, expires)| *expires > now);
        if binding.expires_at > now {
            self.bound_logins
                .insert(binding.principal, (binding.ic.clone(), binding.expires_at));
            if let Some((kept, key)) = binding.passkey {
                self.passkey = Some(key);
                self.login = Some(crate::client::Login {
                    ic: binding.ic,
                    principal: binding.principal,
                    expires_at: binding.expires_at,
                    kept,
                });
                self.keep_login()?;
            }
        }
        Ok(())
    }
}

/// The policy rules the home enforces.
fn check_policy(policy: &SensitivePolicy) -> Result<()> {
    ensure(
        policy.daily_executions <= 64
            && policy.allowed_purposes.len() <= 3
            && policy
                .allowed_purposes
                .iter()
                .enumerate()
                .all(|(i, p)| !policy.allowed_purposes[..i].contains(p)),
        Error::QuotaExceeded,
    )
}

/// The account's security as the login reads it: bound logins, the
/// sensitive-execution policy, the recovery delay and any pending recovery.
/// The user home is waited on without the client.
///
/// # Errors
/// Returns `Error::Locked` without an open account and `Error::AuthRequired`
/// without a login.
pub async fn account_security<H: Hold>(h: &H) -> Result<Json> {
    let h = Unlocked::new(h).await?;
    let state = crate::account::refreshed(&h).await?;
    let ic = h.with(|c| Ok(c.session()?.ic.clone())).await?;
    let pq_info = crate::account::fetch_account_pq(&ic, &state.security).await?;
    h.with(|c| c.security_view(&state, pq_info.as_ref())).await
}

/// Prepare a unified post-quantum recovery policy change from a fresh account
/// read so the approval ticket accurately captures `previous_pq_lock`.
///
/// # Errors
/// As [`account_request`].
pub async fn pq_recovery_policy_request<H: Hold>(
    h: &H,
    source: &str,
    takeover_enabled: bool,
    delay_ms: u64,
    content_recovery: ContentRecoveryMode,
    pq_lock: impl Into<Option<bool>>,
) -> Result<Json> {
    let h = Unlocked::new(h).await?;
    let state = crate::account::refreshed(&h).await?;
    let previous_pq_lock = state.security.pq.as_ref().is_some_and(|p| p.pq_lock);
    let pq_lock = pq_lock.into().unwrap_or(previous_pq_lock);
    let pq_supported = state.security.supports_pq();
    let change = if !pq_supported {
        let legacy_compatible = !pq_lock
            && ((takeover_enabled
                && matches!(content_recovery, ContentRecoveryMode::VetKdClassic))
                || (!takeover_enabled && matches!(content_recovery, ContentRecoveryMode::None)));
        ensure(legacy_compatible, Error::UnsupportedProtocol)?;
        AccountChange::RecoveryPolicy {
            enabled: takeover_enabled,
            delay_ms,
        }
    } else {
        AccountChange::PqRecoveryPolicy {
            takeover_enabled,
            delay_ms,
            content_recovery,
            pq_lock,
            previous_pq_lock,
        }
    };
    let command = change.command()?;
    h.with(|c| c.account_change_request(source, change, &command, &state))
        .await
}

/// Prepare a policy edit from one fresh account read, retaining its previous
/// policy for the approval-time conflict check.
/// # Errors
/// As [`account_request`].
pub async fn policy_request<H: Hold>(
    h: &H,
    source: &str,
    frozen: Option<bool>,
    daily: Option<u32>,
    purposes: Option<Vec<dmsg_types::KeyPurpose>>,
) -> Result<Json> {
    let h = Unlocked::new(h).await?;
    let state = crate::account::refreshed(&h).await?;
    h.with(|c| {
        let previous = state.info.sensitive_policy.clone();
        let mut policy = previous.clone();
        if let Some(value) = frozen {
            policy.frozen = value;
        }
        if let Some(value) = daily {
            policy.daily_executions = value;
        }
        if let Some(value) = purposes {
            policy.allowed_purposes = value;
        }
        let change = AccountChange::Policy {
            policy,
            previous: Some(previous),
        };
        c.account_change_request(source, change.clone(), &change.command()?, &state)
    })
    .await
}

/// Ask to change the account's security: bind or remove a login, set the
/// sensitive-execution policy or the recovery delay, or dispute a pending
/// recovery. A person approves it in the approval center. The user home is
/// waited on without the client.
///
/// # Errors
/// Returns `Error::Forbidden` for a change this device cannot sign and
/// `Error::InvalidInput` for one the home would refuse.
pub async fn account_request<H: Hold>(h: &H, source: &str, change: AccountChange) -> Result<Json> {
    let command = change.command()?;
    let h = Unlocked::new(h).await?;
    let state = crate::account::refreshed(&h).await?;
    h.with(|c| c.account_change_request(source, change, &command, &state))
        .await
}

#[cfg(test)]
#[path = "security_tests.rs"]
mod tests;
