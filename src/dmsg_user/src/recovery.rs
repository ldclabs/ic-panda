//! Delayed recovery authorized by a bound login Principal. An active device
//! cancels it by dispute; otherwise the replacement device takes over after
//! the account's delay and may derive the current root through vetKD until it
//! commits a new one.
use crate::pqc::PqContext;
use crate::state::*;
use candid::Principal;
use dmsg_protocol::*;
use dmsg_types::{user::*, *};

use crate::account::{changed, root_administrator};

#[cfg(test)]
pub(crate) fn begin_recovery(
    s: &mut AccountState,
    caller: Principal,
    request: &RecoveryRequest,
    device_proof: &[u8],
    now: u64,
) -> Result<()> {
    begin_recovery_with_pq(s, &PqContext::default(), caller, request, device_proof, now)
}

pub(crate) fn begin_recovery_with_pq(
    s: &mut AccountState,
    pq_ctx: &PqContext,
    caller: Principal,
    request: &RecoveryRequest,
    device_proof: &[u8],
    now: u64,
) -> Result<()> {
    authenticated(caller)?;
    ensure(s.recovery_enabled.unwrap_or(true), Error::Forbidden)?;
    let pq = pq_ctx.effective(s);
    match &pq.content_recovery {
        ContentRecoveryMode::VetKdClassic => {
            ensure(
                s.current_root
                    .as_ref()
                    .is_none_or(|root| root.recovery_enabled.unwrap_or(true)),
                Error::RekeyRequired,
            )?;
        }
        ContentRecoveryMode::OfflinePqKit { .. } => {
            ensure(
                s.current_root.is_none()
                    || pq.offline_recovery_committed_digest == pq.offline_recovery_digest(),
                Error::RekeyRequired,
            )?;
        }
        ContentRecoveryMode::None => {}
    }
    ensure(
        caller == request.new_auth && s.auth_bindings.contains(&caller),
        Error::AuthRequired,
    )?;
    request.device.validate()?;
    nonzero(request.op_id.as_slice())?;
    ensure_valid(
        root_administrator(&request.device),
        "recovery administrator",
    )?;
    verify(
        &request.device.signing_pub,
        recovery_device_message(s.home_user, &s.account_id, request).as_slice(),
        device_proof,
    )?;
    if let Some(r) = &s.pending_recovery {
        if r.request == *request {
            // A retry does not start a new delay.
            ensure(now < r.request.expires_at, Error::Expired)?;
            return Ok(());
        }
        ensure(now >= r.request.expires_at, Error::Pending)?;
    }
    ensure(
        s.completed_recovery
            .as_ref()
            .is_none_or(|r| r.request_id != request.op_id),
        Error::IdempotencyConflict,
    )?;
    let execute_after = now.saturating_add(s.recovery_delay_ms);
    ensure(
        request.expires_at > execute_after && request.expires_at - now <= 14 * DAY,
        Error::Expired,
    )?;
    s.pending_recovery = Some(PendingRecovery {
        request: request.clone(),
        execute_after,
    });
    Ok(())
}

/// Returns the login bindings replaced by the recovered principal so the caller
/// can drop their authentication routes; None is an exact completion retry.
#[cfg(test)]
pub(crate) fn complete_recovery(
    s: &mut AccountState,
    caller: Principal,
    request_id: OpId,
    now: u64,
) -> Result<Option<Vec<Principal>>> {
    let mut pq_ctx = PqContext::default();
    complete_recovery_with_pq(s, &mut pq_ctx, caller, request_id, now)
}

/// Returns the login bindings replaced by the recovered principal so the caller
/// can drop their authentication routes; None is an exact completion retry.
pub(crate) fn complete_recovery_with_pq(
    s: &mut AccountState,
    pq_ctx: &mut PqContext,
    caller: Principal,
    request_id: OpId,
    now: u64,
) -> Result<Option<Vec<Principal>>> {
    ensure(s.recovery_enabled.unwrap_or(true), Error::Forbidden)?;
    if let Some(r) = &s.completed_recovery
        && r.request_id == request_id
    {
        ensure(caller == r.new_auth, Error::AuthRequired)?;
        return Ok(None);
    }
    let mut r = s.pending_recovery.clone().ok_or(Error::NotFound)?;
    ensure(r.request.op_id == request_id, Error::IdempotencyConflict)?;
    ensure(caller == r.request.new_auth, Error::AuthRequired)?;
    ensure(
        now >= r.execute_after && now < r.request.expires_at,
        Error::Expired,
    )?;
    let mut pq = pq_ctx.effective(s);
    let allow_vetkd = matches!(pq.content_recovery, ContentRecoveryMode::VetKdClassic);
    let current_gen = s.current_root.as_ref().map(|root| root.generation);
    s.devices.clear();
    pq_ctx.clear_all_devices();
    // A request accepted before the upgrade may contain a retired permission.
    r.request
        .device
        .capabilities
        .retain(Capability::is_grantable);
    let device_id = r.request.device.device_id;
    s.devices.insert(
        device_id,
        Device {
            input: r.request.device,
            added_at: now,
            added_by: None,
            revoked_at: None,
            next_sequence: 0,
        },
    );
    let removed = std::mem::replace(&mut s.auth_bindings, vec![r.request.new_auth]);
    s.pending_recovery = None;
    s.completed_recovery = Some(RecoveryReceipt {
        request_id,
        new_auth: caller,
        device_id,
        root_generation: allow_vetkd.then_some(current_gen).flatten(),
        completed_at: Some(now),
        derivations: 0,
    });
    if pq_ctx.state.is_some() || !allow_vetkd {
        pq.post_recovery_reset_generation = current_gen;
        pq_ctx.state = Some(pq);
    }
    s.account_version = s.account_version.checked_add(1).expect("version exhausted");
    s.sensitive_policy.frozen = false;
    // The replaced devices' approval keys go with them, and so do their
    // policy and any succession: the recovered device registers a key and
    // enables it again.
    s.approval_keys.clear();
    s.hardware_policy.clear();
    s.successions.clear();
    // Every replaced device may hold the root, so the recovered device rekeys
    // even if it reuses a device ID.
    changed(s, &[]);
    Ok(Some(removed))
}

pub(crate) fn recovery_request(
    s: &AccountState,
    caller: Principal,
) -> Result<Option<PendingRecovery>> {
    authenticated(caller)?;
    ensure(
        s.auth_bindings.contains(&caller)
            || s.pending_recovery
                .as_ref()
                .is_some_and(|r| r.request.new_auth == caller),
        Error::AuthRequired,
    )?;
    Ok(s.pending_recovery.clone())
}
