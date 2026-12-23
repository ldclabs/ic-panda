//! Recovery after every device is lost (`docs/protocol/account_root_zh.md`,
//! "全设备丢失恢复"). A new device, logged in with a login bound to the
//! account, asks for a delayed takeover; during the account's delay any
//! active device can dispute it (`crate::security`). Afterwards the new
//! device completes the takeover, which replaces every device and login,
//! derives the committed root's vetKD key once to open the bundle's
//! recovery envelope, and rotates to a root only it holds.
//!
//! The request is sealed in the workspace before it is sent and resent
//! unchanged after a lost reply. The derivation's approval and transport
//! key are journaled the same way, and a lost result is read back by its
//! execution ID; a new approval is signed only once the old one ended without
//! a key or provably can no longer start.

use crate::client::{Client, LoginUnlock, Status};
use crate::codec::{b64, unb64};
use crate::crypto::sign;
use crate::now_ms;
use crate::pqc::PqRecoveryKit;
use crate::root::{open_offline_recovered, open_recovered, parse_any_bundle, recovery_identity};
use candid::Principal;
use dmsg_protocol::{
    DERIVE_APPROVAL_DOMAIN, approval_message, derive_approval_command, execution_request_id,
    recovery_device_message,
};
use dmsg_types::{
    AccountId, Approval, DAY, Ed25519Signature, Error, Hash, MINUTE, Result,
    cose::{DeriveRootRequest, ExecutionOutcome, ExecutionResult},
    ensure,
    user::{ControllerRole, PendingRecovery, RecoveryRequest},
};
use ic_vetkeys::{DerivedPublicKey, EncryptedVetKey, TransportSecretKey};
use serde::{Deserialize, Serialize};
use serde_bytes::{ByteArray, ByteBuf};
use serde_json::{Value as Json, json};

/// The recovery request of this device, sealed in its workspace.
const REQUEST: &str = "recovery-request";
/// The derivation journal of one committed root.
const DERIVE: &str = "recover-root:";
/// The cycles one derivation may cost at most; never raised automatically.
pub const DERIVE_MAX_CYCLES: u128 = 70_000_000_000;

pub(crate) fn can_reset_root(
    security: &crate::account::Security,
    info: Option<&dmsg_types::user::AccountPqInfo>,
    device: &Hash,
) -> bool {
    // Takeover replaces all devices. Its replacement is the only device in
    // the new roster without an enrolling administrator.
    security.active(device).is_ok_and(|d| d.added_by.is_none())
        && info.and_then(|p| p.post_recovery_reset_generation)
            == Some(security.snapshot.content_root_generation)
}

#[derive(Serialize, Deserialize)]
struct DeriveJob {
    /// Seed of the vetKD transport key.
    seed: ByteArray<32>,
    /// The signed request, once approved.
    request: Option<DeriveRootRequest>,
}

impl Client {
    /// The account recovery is about: the bound one, or the login's
    /// account this new device waits to join.
    fn recovery_target(&self) -> Result<(Principal, AccountId)> {
        match &self.workspace.meta.account {
            Some(account) => Ok((account.home, account.id)),
            None => self.located.ok_or(Error::NotFound),
        }
    }

    /// The pending recovery, checked against the certified leaf.
    async fn pending_recovery(
        &mut self,
        kit_digest: Option<Hash>,
    ) -> Result<Option<PendingRecovery>> {
        let (home, account) = self.recovery_target()?;
        let ic = self.session()?.ic.clone();
        let pending: Result<Option<PendingRecovery>> =
            ic.query(home, "get_recovery_request", (account,)).await?;
        let pending = pending?;
        let security = self.refresh_security(home, &account).await?;
        if let Some(digest) = kit_digest {
            ensure(
                security.pq.as_ref().and_then(|p| p.offline_recovery_digest) == Some(digest),
                Error::IntegrityFailed,
            )?;
        }
        ensure(
            security.snapshot.recovery_enabled.unwrap_or(true),
            Error::Forbidden,
        )?;
        ensure(
            security.snapshot.pending_recovery_digest
                == pending
                    .as_ref()
                    .map(|p| dmsg_protocol::digest("dmsg/pending-recovery/v1", p)),
            Error::PolicyStale,
        )?;
        Ok(pending)
    }

    /// Where recovery of the account stands: the pending request, if any,
    /// whether it belongs to this device and when it can complete.
    ///
    /// # Errors
    /// Returns `Error::AuthRequired` without a login and `Error::NotFound`
    /// when the login has no account.
    pub async fn recovery_status(&mut self) -> Result<Json> {
        status(&self.hold()).await
    }

    /// Ask to take the login's account over with this new device after the
    /// account's recovery delay. The login is the authority; the device
    /// only proves possession of its keys.
    ///
    /// # Errors
    /// Returns `Error::Forbidden` on a device that already belongs to an
    /// account and `Error::Pending` while another recovery is pending.
    pub async fn recovery_request(&mut self) -> Result<Json> {
        ensure(self.workspace.provisional(), Error::Forbidden)?;
        let (home, account) = self.located.ok_or(Error::NotFound)?;
        let caller = self.session()?.principal;
        let device = self.workspace.meta.device_id;
        let security = self.refresh_security(home, &account).await?;
        ensure(
            security.snapshot.recovery_enabled.unwrap_or(true),
            Error::Forbidden,
        )?;
        ensure(
            security.device(&device).is_none(),
            Error::IdempotencyConflict,
        )?;
        let delay = security.snapshot.recovery_delay_ms;
        let now = now_ms();
        let saved: Option<RecoveryRequest> = self.workspace.private(self.keys()?, REQUEST)?;
        // A lost reply is retried with the same request, which never starts
        // a new delay; a request too close to its deadline is replaced.
        let request = match saved {
            Some(r) if r.new_auth == caller && r.expires_at > now + delay + DAY => r,
            _ => RecoveryRequest {
                op_id: Hash::new(crate::crypto::random_id()),
                new_auth: caller,
                device: self.workspace.device_input(ControllerRole::Administrator),
                // At most 14 days past the home's clock; leave a skew margin.
                expires_at: now + delay + 7 * DAY - 10 * MINUTE,
            },
        };
        self.workspace
            .put_private(self.keys()?, REQUEST, &request)?;
        let proof = sign(
            &self.keys()?.signing,
            recovery_device_message(home, &account, &request).as_slice(),
        );
        let ic = self.session()?.ic.clone();
        let requested: Result<()> = ic
            .update(
                home,
                "request_recovery",
                (account, &request, ByteBuf::from(proof.to_vec())),
            )
            .await?;
        requested?;
        self.recovery_status().await
    }

    /// Complete this device's recovery once the delay has passed: take the
    /// account over, derive and open the committed root, and rotate to a
    /// new root only this device holds. Run again, it resumes where an
    /// interruption left it.
    ///
    /// # Errors
    /// Returns `Error::Pending` before the delay ends and `Error::NotFound`
    /// without this device's recovery.
    pub async fn recovery_complete(&mut self) -> Result<Status> {
        if let Some(prepared) = self.prepare_recovery_complete().await? {
            let key = prepared.open();
            self.complete_login_unlock(prepared, key).await?;
        }
        let account = self.account()?.clone();
        let _ = self.ensure_device_pq_keys_best_effort().await;
        if self.root.is_none() {
            let state = self.refresh(account.home, &account.id).await?;
            let device = self.workspace.meta.device_id;
            let can_derive_vetkd = state
                .info
                .recovered_device
                .is_some_and(|(d, _)| d == device);
            if !can_derive_vetkd {
                // Takeover succeeded on a `ContentRecoveryMode::None` or
                // `OfflinePqKit` account where vetKD root derivation is disabled:
                // return cleanly with `state == "root_required"` so the user can
                // supply a PQ Recovery Kit card or explicitly run ResetContentRoot.
                return self.status();
            }
            self.recover_root().await?;
        }
        let state = self.refresh(account.home, &account.id).await?;
        // The recovered root is known to the replaced devices.
        if state.info.recovered_device.is_some() {
            crate::sync::require_full(self)?;
            self.rotate_root().await?;
        }
        // The outcome is recorded in the status; it never fails recovery.
        let _ = self.sync().await;
        self.status()
    }

    /// Complete this device's recovery using an offline `PQ Recovery Kit` paper
    /// card (`DMSG-PQK1-...`): finish delayed takeover if still provisional,
    /// open the committed RootBundle v4 and its entire `previous` history chain
    /// (including pre-PQ v3/v2 generations), register this device's PQ key, and
    /// rotate to a fresh root holding only this device.
    ///
    /// # Errors
    /// Returns `Error::Pending` before the delay ends, `Error::Forbidden` if no
    /// offline recovery envelope exists, and `Error::IntegrityFailed` if the
    /// paper card does not match the committed root.
    pub async fn recovery_complete_with_pq_kit(&mut self, kit: &PqRecoveryKit) -> Result<Status> {
        if let Some(prepared) = self
            .prepare_recovery_with_kit_digest(Some(kit.public_digest()))
            .await?
        {
            let key = prepared.open();
            self.complete_login_unlock(prepared, key).await?;
        }
        if self.root.is_none() {
            let account = self.account()?.clone();
            let state = self.refresh(account.home, &account.id).await?;
            let current = state
                .info
                .current_root
                .clone()
                .ok_or(Error::RecoveryIncomplete)?;
            let generation = current.generation;
            let (bundles, upload_id) =
                crate::root::root_bundles(&self.hold(), generation, false).await?;
            let environment = crate::config::environment_name(&self.config.environment);
            let (root, history) = open_offline_recovered(
                &bundles,
                &current.bundle_digest,
                (&account.id.to_string(), environment, generation),
                kit,
            )?;
            crate::sync::require_full(self)?;
            self.keep_root(
                generation,
                current.bundle_digest,
                &bundles[0],
                upload_id,
                root,
                history,
            )?;
        }
        self.ensure_device_pq_key().await?;
        let _ = self.ensure_device_pq_signing_key_best_effort().await;
        let account = self.account()?.clone();
        let state = self.refresh(account.home, &account.id).await?;
        if state.info.vault_write_state == dmsg_types::user::VaultWriteState::RekeyRequired
            || state.info.recovered_device.is_some()
        {
            crate::sync::require_full(self)?;
            self.rotate_root().await?;
        }
        let _ = self.sync().await;
        self.status()
    }

    /// Complete delayed takeover and explicitly abandon unreachable historical
    /// content by committing a fresh root with `previous = None` via
    /// `AccountCommand::ResetContentRoot`.
    ///
    /// # Errors
    /// Returns `Error::Pending` before the delay ends and `Error::Forbidden` if
    /// the account did not authorize a post-recovery content-root reset.
    pub async fn recovery_reset_content_root(&mut self) -> Result<Status> {
        if let Some(prepared) = self.prepare_recovery_complete().await? {
            let key = prepared.open();
            self.complete_login_unlock(prepared, key).await?;
        }
        self.ensure_device_pq_key().await?;
        let _ = self.ensure_device_pq_signing_key_best_effort().await;
        crate::sync::require_full(self)?;
        self.reset_content_root_after_recovery().await?;
        let _ = self.sync().await;
        self.status()
    }

    /// Complete the account takeover and prepare its local hardware binding.
    /// Hosts run the returned prompt outside the client, then call
    /// [`Self::recovery_complete`] to derive and rotate the content root.
    ///
    /// # Errors
    /// As [`Self::recovery_complete`].
    pub async fn prepare_recovery_complete(&mut self) -> Result<Option<LoginUnlock>> {
        self.prepare_recovery_with_kit_digest(None).await
    }

    /// When a paper card was supplied, check its public commitment before
    /// the takeover replaces any device or clears its hardware policy.
    ///
    /// # Errors
    /// Returns `Error::IntegrityFailed` for a different card. Other errors
    /// follow [`Self::prepare_recovery_complete`].
    pub async fn prepare_recovery_with_kit_digest(
        &mut self,
        kit_digest: Option<Hash>,
    ) -> Result<Option<LoginUnlock>> {
        if self.workspace.provisional() {
            let (home, account) = self.located.ok_or(Error::NotFound)?;
            let device = self.workspace.meta.device_id;
            let pending = self.pending_recovery(kit_digest).await?;
            match pending {
                Some(p) if p.request.device.device_id == device => {
                    ensure(
                        p.request.new_auth == self.session()?.principal,
                        Error::AuthRequired,
                    )?;
                    ensure(now_ms() >= p.execute_after, Error::Pending)?;
                    let ic = self.session()?.ic.clone();
                    let completed: Result<()> = ic
                        .update(home, "complete_recovery", (account, p.request.op_id))
                        .await?;
                    completed?;
                }
                // Completed before a lost reply: the device is already in.
                _ => {
                    let security = self.refresh_security(home, &account).await?;
                    security.active(&device).map_err(|_| Error::NotFound)?;
                }
            }
            let (_, prepared) = self
                .prepare_join(home, account, crate::account::AccountRead::AfterRecovery)
                .await?;
            self.workspace.delete_private(REQUEST)?;
            return Ok(prepared);
        }
        Ok(None)
    }

    /// Derive the committed root's vetKD key for this recovered device and
    /// open the bundle's recovery envelope.
    async fn recover_root(&mut self) -> Result<()> {
        let account = self.account()?.clone();
        let device = self.workspace.meta.device_id;
        let state = self.refresh(account.home, &account.id).await?;
        let current = state
            .info
            .current_root
            .clone()
            .ok_or(Error::RecoveryIncomplete)?;
        let generation = current.generation;
        ensure(
            state.info.recovered_device == Some((device, generation)),
            Error::DeviceNotApproved,
        )?;
        let (bundles, upload_id) =
            crate::root::root_bundles(&self.hold(), generation, false).await?;
        let bundle = parse_any_bundle(&bundles[0])?;
        let recovery = self
            .recovery_key(&account.id, generation, state.info.home_cose)
            .await?;
        ensure(
            Some(&recovery) == bundle.recovery_key(),
            Error::IntegrityFailed,
        )?;
        let key = format!("{DERIVE}{}", hex::encode(*current.bundle_digest));
        let mut job = match self.workspace.private::<DeriveJob>(self.keys()?, &key)? {
            Some(job) => job,
            None => DeriveJob {
                seed: ByteArray::new(crate::crypto::random_key()),
                request: None,
            },
        };
        self.workspace.put_private(self.keys()?, &key, &job)?;
        let transport =
            TransportSecretKey::from_seed(job.seed.to_vec()).map_err(|_| Error::IntegrityFailed)?;
        if job.request.is_none() {
            job.request = Some(self.derive_request(generation, &transport).await?);
            self.workspace.put_private(self.keys()?, &key, &job)?;
        }
        let result = self.derivation(&mut job, &transport, &key).await?;
        let ExecutionOutcome::Completed(output) = result.outcome else {
            return Err(match result.outcome {
                ExecutionOutcome::Failed(error) => error,
                ExecutionOutcome::ResultExpired => Error::ResultExpired,
                _ => Error::ExecutionUnknown,
            });
        };
        ensure(
            output.key.home_cose.to_text() == recovery.home_cose
                && output.key.master_key_name == recovery.key_name
                && b64(&output.key.public_key) == recovery.public_key
                && output.key.key_generation == generation
                && output.key.account_id == account.id,
            Error::IntegrityFailed,
        )?;
        let public = DerivedPublicKey::deserialize(&unb64(&recovery.public_key)?)
            .map_err(|_| Error::IntegrityFailed)?;
        let vetkey = EncryptedVetKey::deserialize(&output.encrypted_key)
            .and_then(|k| {
                k.decrypt_and_verify(
                    &transport,
                    &public,
                    &recovery_identity(&account.id, generation),
                )
            })
            .map_err(|_| Error::IntegrityFailed)?;
        let environment = crate::config::environment_name(&self.config.environment);
        let (root, history) = open_recovered(
            &bundles,
            &current.bundle_digest,
            (&account.id.to_string(), environment, generation),
            &vetkey,
        )?;
        crate::sync::require_full(self)?;
        self.keep_root(
            generation,
            current.bundle_digest,
            &bundles[0],
            upload_id,
            root,
            history,
        )?;
        self.workspace.delete_private(&key)
    }

    /// A derivation request for `generation`, approved by this device.
    async fn derive_request(
        &mut self,
        generation: u64,
        transport: &TransportSecretKey,
    ) -> Result<DeriveRootRequest> {
        let account = self.account()?.clone();
        let device_id = self.workspace.meta.device_id;
        let state = self.refresh(account.home, &account.id).await?;
        let device = state.active(&device_id)?;
        let mut request = DeriveRootRequest {
            account_id: account.id,
            generation,
            transport_public_key: ByteArray::new(
                transport
                    .public_key()
                    .try_into()
                    .map_err(|_| Error::IntegrityFailed)?,
            ),
            max_cycles: DERIVE_MAX_CYCLES,
            approval: Approval {
                device_id,
                security_epoch: state.info.security_epoch,
                sequence: device.next_sequence,
                request_id: execution_request_id(
                    &account.id,
                    state.info.security_epoch,
                    device_id,
                    device.next_sequence,
                ),
                expires_at: now_ms() + crate::account::APPROVAL_MS,
                signature: Ed25519Signature::new([0; 64]),
                hardware: None,
            },
        };
        let message = approval_message(
            account.home,
            &account.id,
            DERIVE_APPROVAL_DOMAIN,
            &derive_approval_command(&request),
            &request.approval,
        );
        request.approval.signature =
            Ed25519Signature::new(sign(&self.keys()?.signing, message.as_slice()));
        Ok(request)
    }

    /// The derivation's result: read back by its execution ID, submitted
    /// once, or approved again only when the old approval is over. An attempt
    /// that ended without a key is over too: the home allows several per
    /// recovery, and replaying the ended one would answer the same forever.
    async fn derivation(
        &mut self,
        job: &mut DeriveJob,
        transport: &TransportSecretKey,
        key: &str,
    ) -> Result<ExecutionResult> {
        let account = self.account()?.clone();
        let ic = self.session()?.ic.clone();
        let mut request = job.request.clone().ok_or(Error::IntegrityFailed)?;
        let found: Result<ExecutionResult> = ic
            .query(
                account.home,
                "get_execution",
                (account.id, request.approval.request_id),
            )
            .await?;
        let certified_at = if matches!(found, Err(Error::ResultExpired))
            && request.approval.expires_at <= now_ms()
        {
            let state = self.refresh(account.home, &account.id).await?;
            Some(state.security.certified_at)
        } else {
            None
        };
        let result = match progress(&found, &request.approval, certified_at)? {
            Progress::Answered => found?,
            step => {
                if step == Progress::Renew {
                    request = self.derive_request(request.generation, transport).await?;
                    job.request = Some(request.clone());
                    self.workspace.put_private(self.keys()?, key, &*job)?;
                }
                let derived: Result<ExecutionResult> =
                    ic.update(account.home, "derive_root", (&request,)).await?;
                derived?
            }
        };
        if result.is_terminal() {
            return Ok(result);
        }
        let reconciled: Result<ExecutionResult> = ic
            .update(
                account.home,
                "reconcile_execution",
                (account.id, request.approval.request_id),
            )
            .await?;
        reconciled
    }
}

/// What a journaled derivation needs next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Progress {
    /// The home has its result, or is still working on it.
    Answered,
    /// The home does not know it yet: send the same request.
    Submit,
    /// It is over without a key: approve another.
    Renew,
}

/// Decide from what the home answered for `approval`. `certified_at` is the
/// time of a certified account state read after the approval's deadline.
///
/// # Errors
/// The home's own error, and `Error::PolicyStale` while no certificate shows
/// that a request the home does not know can no longer start.
fn progress(
    found: &Result<ExecutionResult>,
    approval: &Approval,
    certified_at: Option<u64>,
) -> Result<Progress> {
    match found {
        Ok(result) => Ok(match result.outcome {
            ExecutionOutcome::Failed(_) | ExecutionOutcome::ResultExpired => Progress::Renew,
            _ => Progress::Answered,
        }),
        // Never started, or finished so long ago that its record is gone.
        // Past the deadline by certified time, both are over.
        Err(Error::ResultExpired) => match certified_at {
            None => Ok(Progress::Submit),
            Some(at) if at >= approval.expires_at => Ok(Progress::Renew),
            Some(_) => Err(Error::PolicyStale),
        },
        Err(error) => Err(error.clone()),
    }
}

/// Read the recovery overview without holding the client over its network waits.
/// The certified digest is checked again; this projection never completes recovery.
pub async fn status<H: crate::hold::Hold>(h: &H) -> Result<Json> {
    h.ensure_login().await?;
    let (home, account, device, generation, principal, ic) = h
        .with(|c| {
            let (home, account) = c.recovery_target()?;
            Ok((
                home,
                account,
                c.workspace.meta.device_id,
                c.session_generation,
                c.session()?.principal,
                c.session()?.ic.clone(),
            ))
        })
        .await?;
    let pending: Result<Option<PendingRecovery>> =
        ic.query(home, "get_recovery_request", (account,)).await?;
    let pending = pending?;
    let security = crate::account::fetch_security(&ic, home, &account).await?;
    let pq_info = crate::account::fetch_account_pq(&ic, &security).await?;
    h.with(|c| {
        let now = now_ms();
        ensure(c.recovery_target()? == (home, account)
            && c.workspace.meta.device_id == device
            && c.session_generation == generation
            && c.session()?.principal == principal, Error::Locked)?;
        c.observe(&account, &security)?;
        ensure(security.snapshot.pending_recovery_digest == pending.as_ref().map(|p| dmsg_protocol::digest("dmsg/pending-recovery/v1", p)), Error::PolicyStale)?;
        let enabled = security.snapshot.recovery_enabled.unwrap_or(true);
        let (content_recovery, offline_kit_id) = match pq_info.as_ref().map(|p| &p.content_recovery) {
            Some(dmsg_types::user::ContentRecoveryMode::None) => ("none", None),
            Some(dmsg_types::user::ContentRecoveryMode::VetKdClassic) => ("vetkd_classic", None),
            Some(dmsg_types::user::ContentRecoveryMode::OfflinePqKit { kit_id, .. }) => (
                "offline_pq_kit",
                Some(hex::encode(kit_id.as_slice())),
            ),
            None => {
                if security.pq.as_ref().is_some_and(|p| p.offline_recovery_digest.is_some()) {
                    ("offline_pq_kit", None)
                } else if enabled {
                    ("vetkd_classic", None)
                } else {
                    ("none", None)
                }
            }
        };
        let member = security.active(&device).is_ok();
        let can_reset_content_root = can_reset_root(&security, pq_info.as_ref(), &device);
        Ok(json!({
            "account": account.to_string(),
            "recovery_delay_ms": security.snapshot.recovery_delay_ms,
            "enabled": enabled,
            "content_recovery": content_recovery,
            "offline_kit_id": offline_kit_id,
            "offline_recovery_enabled": content_recovery == "offline_pq_kit"
                || security.pq.as_ref().is_some_and(|p| p.offline_recovery_digest.is_some()),
            "pq_lock": security.pq.as_ref().is_some_and(|p| p.pq_lock),
            "can_reset_content_root": can_reset_content_root,
            "member": member,
            "pending": pending.as_ref().map(|p| crate::security::recovery_view(p, &device)),
            "ready": pending.as_ref().is_some_and(|p| p.request.device.device_id == device && now >= p.execute_after),
        }))
    }).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approval() -> Approval {
        Approval {
            device_id: Hash::new([1; 32]),
            security_epoch: 3,
            sequence: 5,
            request_id: Hash::new([2; 32]),
            expires_at: 1_000,
            signature: Ed25519Signature::new([0; 64]),
            hardware: None,
        }
    }

    fn answered(outcome: ExecutionOutcome) -> Result<ExecutionResult> {
        Ok(ExecutionResult {
            request_id: approval().request_id,
            outcome,
            cycles_cost_upper_bound: 0,
            cycles_charged: 0,
        })
    }

    #[test]
    fn an_attempt_that_ended_without_a_key_is_approved_again() {
        for outcome in [
            ExecutionOutcome::Failed(Error::Expired),
            ExecutionOutcome::Failed(Error::Unavailable("vetkd".into())),
            ExecutionOutcome::ResultExpired,
        ] {
            assert_eq!(
                progress(&answered(outcome), &approval(), None),
                Ok(Progress::Renew)
            );
        }
        // One that may still finish is waited for, never doubled.
        for outcome in [
            ExecutionOutcome::Authorized,
            ExecutionOutcome::Executing,
            ExecutionOutcome::Unknown(Error::ExecutionUnknown),
        ] {
            assert_eq!(
                progress(&answered(outcome), &approval(), None),
                Ok(Progress::Answered)
            );
        }
    }

    #[test]
    fn an_unknown_attempt_is_replaced_only_past_its_certified_deadline() {
        let unknown = Err(Error::ResultExpired);
        // Within the deadline the same request goes again.
        assert_eq!(progress(&unknown, &approval(), None), Ok(Progress::Submit));
        // A certificate older than the deadline proves nothing.
        assert_eq!(
            progress(&unknown, &approval(), Some(999)),
            Err(Error::PolicyStale)
        );
        assert_eq!(
            progress(&unknown, &approval(), Some(1_000)),
            Ok(Progress::Renew)
        );
        assert_eq!(
            progress(&Err(Error::AuthRequired), &approval(), Some(1_000)),
            Err(Error::AuthRequired)
        );
    }
}
