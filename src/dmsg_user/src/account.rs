use crate::pqc::{AccountPqState, PqContext};
use crate::state::*;
use candid::Principal;
use dmsg_protocol::*;
use dmsg_runtime::*;
use dmsg_types::{
    billing::PlanId,
    handle::{HANDLE_AUTHORIZATION_MS, HandleAction, TRANSFER_AUTHORIZATION_MS},
    user::*,
    *,
};
use std::collections::BTreeMap;

/// The approval domain of account commands.
const ACCOUNT_DOMAIN: &str = "dmsg/account/v2";

pub(crate) fn create(
    id: Principal,
    cose: Principal,
    account_id: AccountId,
    caller: Principal,
    input: &CreateAccount,
    now: u64,
) -> Result<AccountState> {
    authenticated(caller)?;
    input.device.validate()?;
    nonzero(input.op_id.as_slice())?;
    expiry(now, input.expires_at, 5 * MINUTE)?;
    ensure_valid(
        root_administrator(&input.device),
        "initial root administrator",
    )?;
    verify(
        &input.device.signing_pub,
        digest(
            "dmsg/create-account/v1",
            &(id, caller, &input.device, input.op_id, input.expires_at),
        )
        .as_slice(),
        input.proof.as_slice(),
    )?;
    let (root_slot, next_root_generation) = match input.root_op_id {
        Some(root_op_id) => {
            nonzero(root_op_id.as_slice())?;
            (
                Some(RootReservation {
                    op_id: root_op_id,
                    expected_generation: 0,
                    generation: 1,
                    security_epoch: 0,
                    expires_at: now.saturating_add(15 * MINUTE),
                }),
                2,
            )
        }
        None => (None, 1),
    };
    Ok(AccountState {
        created_at_ms: now,
        account_id,
        home_user: id,
        home_cose: cose,
        auth_bindings: vec![caller],
        pending_bindings: vec![],
        account_version: 0,
        security_epoch: 0,
        devices: BTreeMap::from([(
            input.device.device_id,
            Device {
                input: input.device.clone(),
                added_at: now,
                added_by: None,
                revoked_at: None,
                next_sequence: 0,
            },
        )]),
        recovery_delay_ms: DEFAULT_RECOVERY_DELAY_MS,
        recovery_enabled: Some(false),
        pending_recovery: None,
        completed_recovery: None,
        current_root: None,
        root_slot,
        next_root_generation,
        vault_write_state: VaultWriteState::Uninitialized,
        sensitive_policy: SensitivePolicy::default(),
        budget: Budget::default(),
        next_execution_sequence: 1,
        operations: vec![],
        handle_authorizations: BTreeMap::new(),
        execution_expirations: BTreeMap::new(),
        principal_updated_at: None,
        approval_keys: BTreeMap::new(),
        hardware_policy: vec![],
        successions: BTreeMap::new(),
    })
}

/// With an admission key configured, account creation needs a ticket the key
/// signed for this home, this caller and a deadline at most ten minutes ahead.
pub(crate) fn check_admission(
    key: Option<&Hash>,
    home: Principal,
    caller: Principal,
    ticket: Option<&AdmissionTicket>,
    now: u64,
) -> Result<()> {
    let Some(key) = key else {
        return Ok(());
    };
    let ticket = ticket.ok_or(Error::Forbidden)?;
    expiry(now, ticket.expires_at, MAX_ADMISSION_TTL_MS)?;
    verify(
        key,
        account_admission_message(home, caller, ticket.expires_at).as_slice(),
        ticket.signature.as_slice(),
    )
}

/// Verified cryptographic material from an earlier `check_device` call within
/// the same async update, allowing post-await rechecks to validate all mutable
/// account state without repeating identical Ed25519 / P-256 math.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VerifiedApproval {
    signing_pub: Hash,
    security_epoch: u64,
    hardware_key: Option<(Hash, Vec<u8>)>,
}

/// The single check of a device approval: the caller's binding, the
/// device's state and rights, the epoch, sequence and deadline, its Ed25519
/// signature, and the approval-key proof the account requires for
/// `required.2` or that comes with it anyway.
pub(crate) fn check_device<'a, T: serde::Serialize>(
    s: &'a AccountState,
    caller: Principal,
    approval: &Approval,
    domain: &str,
    payload: &T,
    required: (Option<Capability>, bool, Option<HardwarePurpose>),
    now: u64,
) -> Result<&'a Device> {
    check_device_cached(s, caller, approval, domain, payload, required, now, None).map(|(d, _)| d)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn check_device_cached<'a, T: serde::Serialize>(
    s: &'a AccountState,
    caller: Principal,
    approval: &Approval,
    domain: &str,
    payload: &T,
    required: (Option<Capability>, bool, Option<HardwarePurpose>),
    now: u64,
    cached: Option<&VerifiedApproval>,
) -> Result<(&'a Device, VerifiedApproval)> {
    let (capability, admin, purpose) = required;
    authenticated(caller)?;
    ensure(s.auth_bindings.contains(&caller), Error::AuthRequired)?;
    let device = s
        .devices
        .get(&approval.device_id)
        .ok_or(Error::DeviceNotApproved)?;
    ensure(device.revoked_at.is_none(), Error::DeviceNotApproved)?;
    // A device handing over to its successor approves account commands
    // only, which `authorize_mutation` narrows to the handover.
    ensure(
        domain == ACCOUNT_DOMAIN || !s.successions.contains_key(&approval.device_id),
        Error::Forbidden,
    )?;
    ensure(
        capability
            .as_ref()
            .is_none_or(|c| device.input.capabilities.contains(c))
            && (!admin || device.input.role == ControllerRole::Administrator),
        Error::Forbidden,
    )?;
    ensure(
        approval.security_epoch == s.security_epoch,
        Error::PolicyStale,
    )?;
    check_sequence(device.next_sequence, approval.sequence)?;
    expiry(now, approval.expires_at, 5 * MINUTE)?;
    nonzero(approval.request_id.as_slice())?;
    let sig_cached = cached.is_some_and(|v| {
        v.signing_pub == device.input.signing_pub && v.security_epoch == approval.security_epoch
    });
    let mut message = None;
    if !sig_cached {
        let msg = approval_message(s.home_user, &s.account_id, domain, payload, approval);
        verify(
            &device.input.signing_pub,
            msg.as_slice(),
            approval.signature.as_slice(),
        )?;
        message = Some(msg);
    }
    let hardware_key = match &approval.hardware {
        Some(proof) => {
            let key = s
                .approval_keys
                .get(&approval.device_id)
                .ok_or(Error::Forbidden)?;
            let hw_cached = sig_cached
                && cached
                    .and_then(|v| v.hardware_key.as_ref())
                    .is_some_and(|(id, pk)| {
                        *id == key.key_id && pk.as_slice() == key.public_key.as_slice()
                    });
            if !hw_cached {
                let msg = message.unwrap_or_else(|| {
                    approval_message(s.home_user, &s.account_id, domain, payload, approval)
                });
                verify_hardware(key, msg, proof)?;
            } else {
                ensure(proof.key_id == key.key_id, Error::Forbidden)?;
            }
            Some((key.key_id, key.public_key.to_vec()))
        }
        // Only the account's policy decides; a request cannot opt out.
        None => {
            ensure(
                purpose.is_none_or(|p| !s.hardware_policy.contains(&p)),
                Error::Forbidden,
            )?;
            None
        }
    };
    Ok((
        device,
        VerifiedApproval {
            signing_pub: device.input.signing_pub,
            security_epoch: approval.security_epoch,
            hardware_key,
        },
    ))
}

/// An administrator that can manage and hold the content root: the initial
/// device of an account and the replacement device of a recovery.
pub(crate) fn root_administrator(device: &DeviceInput) -> bool {
    device.role == ControllerRole::Administrator
        && device.capabilities.contains(&Capability::RootManage)
        && device.capabilities.contains(&Capability::VaultUnlock)
}

fn invalidate_approvals(s: &mut AccountState) {
    s.security_epoch = s
        .security_epoch
        .checked_add(1)
        .expect("security epoch exhausted");
    s.root_slot = None;
    s.pending_bindings.clear();
}

/// Invalidate approvals after a device or login change. When the root
/// recipients now differ from `before`, a committed root must be replaced
/// before vault writes resume; other changes leave it in use.
pub(crate) fn changed(s: &mut AccountState, before: &[Hash]) {
    invalidate_approvals(s);
    if s.current_root.is_some() && s.root_recipients() != before {
        s.vault_write_state = VaultWriteState::RekeyRequired;
    }
}

pub(crate) fn finish(s: &mut AccountState, a: &Approval, fingerprint: Hash) -> OperationReceipt {
    s.devices
        .get_mut(&a.device_id)
        .expect("authorized device")
        .next_sequence += 1;
    s.account_version = s.account_version.checked_add(1).expect("version exhausted");
    let receipt = OperationReceipt {
        id: a.request_id,
        digest: fingerprint,
        account_version: s.account_version,
    };
    s.operations.push(receipt.clone());
    if s.operations.len() > MAX_OPERATION_RECEIPTS {
        s.operations.remove(0);
    }
    receipt
}

/// Bind `caller` under the approval an administrator recorded for it: the
/// login's own call is its consent, and the nonce ties it to its request.
pub(crate) fn accept_binding(
    s: &mut AccountState,
    caller: Principal,
    nonce: Hash,
    now: u64,
) -> Result<()> {
    let at = s
        .pending_bindings
        .iter()
        .position(|b| b.principal == caller && b.nonce == nonce && now < b.expires_at)
        .ok_or(Error::NotFound)?;
    ensure(
        s.auth_bindings.len() < MAX_AUTH_BINDINGS,
        Error::QuotaExceeded,
    )?;
    s.pending_bindings.remove(at);
    s.auth_bindings.push(caller);
    s.account_version = s.account_version.checked_add(1).expect("version exhausted");
    // Logins never receive root envelopes; only approvals are invalidated.
    invalidate_approvals(s);
    Ok(())
}

/// Outcome of the shared account-mutation checks.
pub(crate) enum Authorized {
    /// A committed operation with this request ID and digest; return it unchanged.
    Replay(OperationReceipt),
    /// A new operation with its fingerprint and verified approval, authorized to apply.
    Fresh(Hash, VerifiedApproval),
}

/// Hardware approval purpose required for `m` given the current PQ keys and
/// whether an Agent principal record already exists.
///
/// Self first-time PQ key enrollment stays exempt for silent rollout; setting
/// another device's PQ key or rotating an existing one requires `DeviceControl`.
/// Implicitly enabling a principal via the first `UpdatePrincipal` requires
/// `PrincipalControl`, matching `EnablePrincipal`.
fn required_command_purpose(
    m: &AccountMutation,
    pq_ctx: Option<&PqContext>,
    principal_missing: bool,
) -> Option<HardwarePurpose> {
    match &m.command {
        AccountCommand::SetDevicePqKey { device_id, .. } => {
            let rotating = pq_ctx.is_some_and(|p| p.has_device_key(device_id));
            (*device_id != m.approval.device_id || rotating)
                .then_some(HardwarePurpose::DeviceControl)
        }
        AccountCommand::SetDevicePqSigningKey { device_id, .. } => {
            let rotating = pq_ctx.is_some_and(|p| p.has_sig_key(device_id));
            (*device_id != m.approval.device_id || rotating)
                .then_some(HardwarePurpose::DeviceControl)
        }
        AccountCommand::UpdatePrincipal { .. } => {
            principal_missing.then_some(HardwarePurpose::PrincipalControl)
        }
        command => command_purpose(command),
    }
}

/// Caller binding, idempotent replay, device approval and version checks
/// shared by every account mutation. Nothing is written.
pub(crate) fn authorize_mutation(
    s: &AccountState,
    caller: Principal,
    m: &AccountMutation,
    now: u64,
) -> Result<Authorized> {
    authorize_mutation_with_context(s, caller, m, now, None, false, None)
}

pub(crate) fn authorize_mutation_with_context(
    s: &AccountState,
    caller: Principal,
    m: &AccountMutation,
    now: u64,
    pq_ctx: Option<&PqContext>,
    principal_missing: bool,
    cached: Option<&VerifiedApproval>,
) -> Result<Authorized> {
    ensure(
        s.account_id == m.account_id && s.auth_bindings.contains(&caller),
        Error::AuthRequired,
    )?;
    if let Some(r) = s.operations.iter().find(|r| r.id == m.approval.request_id) {
        let fp = digest("dmsg/account-operation/v2", m);
        ensure(r.digest == fp, Error::IdempotencyConflict)?;
        return Ok(Authorized::Replay(r.clone()));
    }
    // A device handing over approves its successor's approval key, root
    // rotations, recovery disputes and revoking either of the two.
    if let Some(successor) = s.successions.get(&m.approval.device_id) {
        ensure(
            match &m.command {
                AccountCommand::SetApprovalKey { device_id, .. } => device_id == successor,
                AccountCommand::SetDevicePqKey { device_id, .. }
                | AccountCommand::SetDevicePqSigningKey { device_id, .. } => {
                    *device_id == m.approval.device_id || device_id == successor
                }
                AccountCommand::RevokeDevice { device_id } => {
                    device_id == successor || *device_id == m.approval.device_id
                }
                AccountCommand::ReserveRoot { .. }
                | AccountCommand::CommitRoot { .. }
                | AccountCommand::DisputeRecovery { .. } => true,
                _ => false,
            },
            Error::Forbidden,
        )?;
    }
    let payload = (&m.expected_version, &m.command);
    // Any active device disputes a recovery and sets its own approval or PQ key.
    let anyone = match &m.command {
        AccountCommand::DisputeRecovery { .. } => true,
        AccountCommand::SetApprovalKey { device_id, .. }
        | AccountCommand::SetDevicePqKey { device_id, .. }
        | AccountCommand::SetDevicePqSigningKey { device_id, .. } => {
            *device_id == m.approval.device_id
        }
        _ => false,
    };
    let (capability, admin) = match anyone {
        true => (None, false),
        false => (Some(Capability::RootManage), true),
    };
    let (_, verified) = check_device_cached(
        s,
        caller,
        &m.approval,
        ACCOUNT_DOMAIN,
        &payload,
        (
            capability,
            admin,
            required_command_purpose(m, pq_ctx, principal_missing),
        ),
        now,
        cached,
    )?;
    ensure(
        m.expected_version == s.account_version,
        Error::VersionConflict,
    )?;
    let fp = digest("dmsg/account-operation/v2", m);
    Ok(Authorized::Fresh(fp, verified))
}

/// Add `device`, enrolled by device `by`. A full table drops its earliest
/// revoked device, so sixteen lifetime enrollments never become a permanent
/// account limit; old approvals still fail on the increasing security epoch.
fn enroll(
    next: &mut AccountState,
    pq: &mut PqContext,
    device: &DeviceInput,
    public_key: Option<&serde_bytes::ByteBuf>,
    by: Hash,
    now: u64,
) -> Result<()> {
    if let Some(key) = public_key {
        validate_pq_kem_public(XWING_SUITE, key)?;
        pq.set_entry(
            device.device_id,
            DevicePqKeyEntry {
                device_id: device.device_id,
                kem_suite: XWING_SUITE.into(),
                kem_digest: pq_kem_key_digest(XWING_SUITE, key),
                kem_pub: key.clone(),
                registered_at: now,
                registered_by: by,
                sig_suite: None,
                sig_pub: None,
                sig_digest: None,
            },
        );
        pq.state
            .get_or_insert_with(|| AccountPqState::default_for(next));
    } else if device.capabilities.contains(&Capability::VaultUnlock) {
        ensure(
            !pq.state
                .as_ref()
                .is_some_and(|p| p.requires_pq_device(next.recovery_enabled.unwrap_or(true))),
            Error::Forbidden,
        )?;
    }
    if next.devices.len() >= MAX_DEVICES {
        let retired = next
            .devices
            .iter()
            .filter_map(|(id, d)| d.revoked_at.map(|at| (*id, at)))
            .min_by_key(|(_, at)| *at);
        if let Some((id, _)) = retired {
            next.devices.remove(&id);
        }
    }
    ensure(
        next.devices.len() < MAX_DEVICES && !next.devices.contains_key(&device.device_id),
        Error::QuotaExceeded,
    )?;
    next.devices.insert(
        device.device_id,
        Device {
            input: device.clone(),
            added_at: now,
            added_by: Some(by),
            revoked_at: None,
            next_sequence: 0,
        },
    );
    Ok(())
}

/// Whether `device_id` may still fetch its unlock secret: not once it is
/// revoked, nor when its successor joined `SUCCESSION_UNLOCK_MS` ago.
pub(crate) fn unlockable(s: &AccountState, device_id: &Hash, now: u64) -> Result<()> {
    let device = s.devices.get(device_id).ok_or(Error::DeviceNotApproved)?;
    ensure(device.revoked_at.is_none(), Error::DeviceNotApproved)?;
    let joined = s
        .successions
        .get(device_id)
        .and_then(|successor| s.devices.get(successor))
        .map(|d| d.added_at);
    ensure(
        joined.is_none_or(|at| now < at.saturating_add(SUCCESSION_UNLOCK_MS)),
        Error::DeviceNotApproved,
    )
}

fn has_administrator(s: &AccountState) -> bool {
    s.devices.values().any(|d| {
        d.revoked_at.is_none()
            && d.input.role == ControllerRole::Administrator
            && d.input.capabilities.contains(&Capability::RootManage)
    })
}

fn validate_root_commit(
    s: &AccountState,
    pq_ctx: &PqContext,
    pq: &AccountPqState,
    approving_device_id: &Hash,
    root: &ContentRootRef,
) -> Result<bool> {
    let recipients = s.root_recipients();
    ensure(
        recipients.contains(approving_device_id),
        Error::IntegrityFailed,
    )?;
    nonzero(root.body_digest.as_slice())?;
    ensure(
        root.bundle_digest == root_bundle_digest(root.recipients_digest, root.body_digest),
        Error::IntegrityFailed,
    )?;

    let has_vetkd = matches!(pq.content_recovery, ContentRecoveryMode::VetKdClassic);
    let offline_digest = pq.offline_recovery_digest();

    match root.suite.as_str() {
        "dmsg-root-v2" => {
            ensure(!pq.pq_lock, Error::Forbidden)?;
            ensure(
                root.recovery_enabled.is_none()
                    && has_vetkd
                    && offline_digest.is_none()
                    && root.recipients_digest
                        == root_recipients_digest(&recipients, root.generation),
                Error::IntegrityFailed,
            )?;
            Ok(false)
        }
        "dmsg-root-v3" => {
            ensure(!pq.pq_lock, Error::Forbidden)?;
            ensure(
                offline_digest.is_none()
                    && root.recovery_enabled == Some(has_vetkd)
                    && root.recipients_digest
                        == root_recipients_digest_v2(&recipients, root.generation, has_vetkd),
                Error::IntegrityFailed,
            )?;
            Ok(false)
        }
        ROOT_SUITE_V4 => {
            ensure(
                root.recovery_enabled == Some(has_vetkd),
                Error::IntegrityFailed,
            )?;
            let mut entries = Vec::with_capacity(recipients.len());
            let mut all_pq = true;
            for device_id in &recipients {
                if let Some((kem_suite, kem_digest)) = pq_ctx.kem_commitment(device_id) {
                    entries.push((*device_id, kem_suite, kem_digest));
                } else {
                    ensure(!pq.pq_lock, Error::Forbidden)?;
                    let device = s.devices.get(device_id).ok_or(Error::IntegrityFailed)?;
                    entries.push((
                        *device_id,
                        CLASSIC_HPKE_SUITE,
                        sha256(device.input.hpke_pub.as_slice()),
                    ));
                    all_pq = false;
                }
            }
            let expected =
                root_recipients_digest_v3(&entries, root.generation, has_vetkd, offline_digest);
            ensure(root.recipients_digest == expected, Error::IntegrityFailed)?;
            let is_strict_pq = all_pq && !has_vetkd;
            ensure(!pq.pq_lock || is_strict_pq, Error::Forbidden)?;
            Ok(is_strict_pq)
        }
        _ => Err(Error::IntegrityFailed),
    }
}

/// Whether applying `m` against `s` may exceed [`PlanId::Free`]'s device limit
/// and therefore needs the account's authoritative commerce plan first.
pub(crate) fn needs_plan_check(s: &AccountState, m: &AccountMutation) -> bool {
    let active = s
        .devices
        .values()
        .filter(|d| d.revoked_at.is_none())
        .count();
    match &m.command {
        AccountCommand::AddDevice { .. } | AccountCommand::EnrollDevice { replaces: None, .. } => {
            active >= PlanId::Free.device_limit()
        }
        AccountCommand::EnrollDevice {
            replaces: Some(target),
            ..
        } if *target != m.approval.device_id => {
            let revoking = usize::from(
                s.devices
                    .get(target)
                    .is_some_and(|d| d.revoked_at.is_none()),
            );
            active.saturating_sub(revoking) >= PlanId::Free.device_limit()
        }
        _ => false,
    }
}

#[cfg(test)]
pub(crate) fn apply(
    s: &mut AccountState,
    caller: Principal,
    m: &AccountMutation,
    now: u64,
    handle_canister: Principal,
    plan: &PlanId,
) -> Result<OperationReceipt> {
    let mut pq_ctx = PqContext::default();
    apply_with_pq(s, &mut pq_ctx, caller, m, now, handle_canister, plan)
}

#[cfg(test)]
pub(crate) fn apply_with_pq(
    s: &mut AccountState,
    pq_ctx: &mut PqContext,
    caller: Principal,
    m: &AccountMutation,
    now: u64,
    handle_canister: Principal,
    plan: &PlanId,
) -> Result<OperationReceipt> {
    apply_with_pq_cached(s, pq_ctx, caller, m, now, handle_canister, plan, None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_with_pq_cached(
    s: &mut AccountState,
    pq_ctx: &mut PqContext,
    caller: Principal,
    m: &AccountMutation,
    now: u64,
    handle_canister: Principal,
    plan: &PlanId,
    cached: Option<&VerifiedApproval>,
) -> Result<OperationReceipt> {
    let fp = match authorize_mutation_with_context(s, caller, m, now, Some(pq_ctx), false, cached)?
    {
        Authorized::Replay(r) => return Ok(r),
        Authorized::Fresh(fp, _) => fp,
    };
    // Work on a candidate after authorization: errors cannot persist a partial
    // device/root/pq change, and rejected callers do not clone the account.
    let mut next = s.clone();
    let mut next_pq = pq_ctx.clone();
    match &m.command {
        AccountCommand::EnrollDevice {
            device,
            proof,
            pq_public_key,
            approval_key,
            pending_auth,
            replaces,
        } => {
            device.validate()?;
            let pq_kem_digest = match pq_public_key.as_ref() {
                Some(key) => {
                    validate_pq_kem_public(XWING_SUITE, key)?;
                    Some(pq_kem_key_digest(XWING_SUITE, key))
                }
                None => None,
            };
            let approved_key_id = match approval_key.as_ref() {
                Some(key) => Some(verify_approval_key(
                    &key.public_key,
                    approval_key_message(
                        s.home_user,
                        &s.account_id,
                        device.device_id,
                        &key.public_key,
                    )
                    .as_slice(),
                    &key.proof,
                )?),
                None => None,
            };
            verify(
                &device.signing_pub,
                device_enroll_message(
                    s.home_user,
                    &s.account_id,
                    device.device_id,
                    device.signing_pub,
                    device.hpke_pub,
                    pq_kem_digest,
                    approved_key_id,
                    pending_auth.as_ref(),
                    m.approval.request_id,
                )
                .as_slice(),
                proof.as_slice(),
            )?;
            match replaces {
                Some(target) if *target == m.approval.device_id => {
                    ensure(s.successions.is_empty(), Error::Pending)?;
                    let rights = &s.devices[target].input.capabilities;
                    ensure(
                        device.capabilities.iter().all(|c| rights.contains(c)),
                        Error::Forbidden,
                    )?;
                    enroll(
                        &mut next,
                        &mut next_pq,
                        device,
                        pq_public_key.as_ref(),
                        *target,
                        now,
                    )?;
                    next.successions.insert(*target, device.device_id);
                }
                Some(target) => {
                    ensure_valid(*target != device.device_id, "replacement target")?;
                    let old = next.devices.get_mut(target).ok_or(Error::NotFound)?;
                    ensure(old.revoked_at.is_none(), Error::DeviceNotApproved)?;
                    old.revoked_at = Some(now);
                    next.approval_keys.remove(target);
                    next_pq.remove_device(target);
                    next.successions
                        .retain(|old_id, new_id| old_id != target && new_id != target);
                    if let Some(receipt) = &mut next.completed_recovery
                        && receipt.device_id == *target
                    {
                        receipt.root_generation = None;
                    }
                    ensure(
                        next.devices
                            .values()
                            .filter(|d| d.revoked_at.is_none())
                            .count()
                            < plan.device_limit(),
                        Error::QuotaExceeded,
                    )?;
                    enroll(
                        &mut next,
                        &mut next_pq,
                        device,
                        pq_public_key.as_ref(),
                        m.approval.device_id,
                        now,
                    )?;
                    ensure_valid(has_administrator(&next), "last administrator")?;
                }
                None => {
                    ensure(
                        next.devices
                            .values()
                            .filter(|d| d.revoked_at.is_none())
                            .count()
                            < plan.device_limit(),
                        Error::QuotaExceeded,
                    )?;
                    enroll(
                        &mut next,
                        &mut next_pq,
                        device,
                        pq_public_key.as_ref(),
                        m.approval.device_id,
                        now,
                    )?;
                }
            }
            if let (Some(key), Some(key_id)) = (approval_key, approved_key_id) {
                ensure(
                    next.approval_keys
                        .iter()
                        .all(|(id, k)| *id == device.device_id || k.key_id != key_id),
                    Error::IdempotencyConflict,
                )?;
                next.approval_keys.insert(
                    device.device_id,
                    ApprovalKey {
                        key_id,
                        public_key: key.public_key.clone(),
                        registered_at: now,
                        registered_by: m.approval.device_id,
                    },
                );
            }
            changed(&mut next, &s.root_recipients());
            if let Some(auth) = pending_auth {
                authenticated(auth.principal)?;
                nonzero(auth.nonce.as_slice())?;
                if !next.auth_bindings.contains(&auth.principal) {
                    ensure(
                        next.auth_bindings.len() < MAX_AUTH_BINDINGS,
                        Error::QuotaExceeded,
                    )?;
                    next.pending_bindings.push(PendingBinding {
                        principal: auth.principal,
                        nonce: auth.nonce,
                        expires_at: now.saturating_add(BINDING_ACCEPT_MS),
                    });
                }
            }
        }
        AccountCommand::AddDevice {
            device,
            proof,
            pq_public_key,
        } => {
            device.validate()?;
            ensure(
                next.devices
                    .values()
                    .filter(|d| d.revoked_at.is_none())
                    .count()
                    < plan.device_limit(),
                Error::QuotaExceeded,
            )?;
            verify(
                &device.signing_pub,
                digest(
                    "dmsg/add-device/v1",
                    &(
                        s.home_user,
                        &s.account_id,
                        device,
                        m.expected_version,
                        m.approval.request_id,
                    ),
                )
                .as_slice(),
                proof.as_slice(),
            )?;
            enroll(
                &mut next,
                &mut next_pq,
                device,
                pq_public_key.as_ref(),
                m.approval.device_id,
                now,
            )?;
            changed(&mut next, &s.root_recipients());
        }
        AccountCommand::AddSuccessor {
            device,
            proof,
            pq_public_key,
        } => {
            let predecessor = m.approval.device_id;
            device.validate()?;
            // One succession at a time, outside the plan's device limit.
            ensure(s.successions.is_empty(), Error::Pending)?;
            // The approver is an administrator, so any role is within its own.
            let rights = &s.devices[&predecessor].input.capabilities;
            ensure(
                device.capabilities.iter().all(|c| rights.contains(c)),
                Error::Forbidden,
            )?;
            verify(
                &device.signing_pub,
                successor_device_message(
                    s.home_user,
                    &s.account_id,
                    device,
                    m.expected_version,
                    m.approval.request_id,
                    predecessor,
                )
                .as_slice(),
                proof.as_slice(),
            )?;
            enroll(
                &mut next,
                &mut next_pq,
                device,
                pq_public_key.as_ref(),
                predecessor,
                now,
            )?;
            next.successions.insert(predecessor, device.device_id);
            changed(&mut next, &s.root_recipients());
        }
        AccountCommand::RevokeDevice { device_id } => {
            let d = next.devices.get_mut(device_id).ok_or(Error::NotFound)?;
            ensure(d.revoked_at.is_none(), Error::DeviceNotApproved)?;
            d.revoked_at = Some(now);
            next.approval_keys.remove(device_id);
            next_pq.remove_device(device_id);
            // Revoking either device ends its succession.
            next.successions
                .retain(|old, new| old != device_id && new != device_id);
            if let Some(receipt) = &mut next.completed_recovery
                && receipt.device_id == *device_id
            {
                receipt.root_generation = None;
            }
            ensure_valid(has_administrator(&next), "last administrator")?;
            changed(&mut next, &s.root_recipients());
        }
        AccountCommand::SetDeviceCapabilities {
            device_id,
            capabilities,
        } => {
            let device = next.devices.get_mut(device_id).ok_or(Error::NotFound)?;
            ensure(device.revoked_at.is_none(), Error::DeviceNotApproved)?;
            let was_vault_unlock = device.input.capabilities.contains(&Capability::VaultUnlock);
            let now_vault_unlock = capabilities.contains(&Capability::VaultUnlock);
            if !was_vault_unlock
                && now_vault_unlock
                && next_pq
                    .effective(s)
                    .requires_pq_device(s.recovery_enabled.unwrap_or(true))
            {
                ensure(next_pq.has_device_key(device_id), Error::Forbidden)?;
            }
            let mut input = device.input.clone();
            input.capabilities = capabilities.clone();
            input.validate()?;
            device.input = input;
            ensure_valid(has_administrator(&next), "last administrator")?;
            changed(&mut next, &s.root_recipients());
        }
        AccountCommand::BindAuth { principal, nonce } => {
            authenticated(*principal)?;
            nonzero(nonce.as_slice())?;
            ensure(
                !next.auth_bindings.contains(principal)
                    && next.auth_bindings.len() < MAX_AUTH_BINDINGS,
                Error::QuotaExceeded,
            )?;
            // Approving the same login again replaces its nonce and deadline.
            next.pending_bindings
                .retain(|b| now < b.expires_at && b.principal != *principal);
            ensure(
                next.pending_bindings.len() < MAX_PENDING_BINDINGS,
                Error::QuotaExceeded,
            )?;
            next.pending_bindings.push(PendingBinding {
                principal: *principal,
                nonce: *nonce,
                expires_at: now.saturating_add(BINDING_ACCEPT_MS),
            });
        }
        AccountCommand::RemoveAuth { principal } => {
            ensure_valid(
                next.auth_bindings.contains(principal) && next.auth_bindings.len() > 1,
                "last/missing authentication binding",
            )?;
            next.auth_bindings.retain(|p| p != principal);
            // A takeover rests on the login that requested it.
            next.pending_recovery
                .take_if(|r| r.request.new_auth == *principal);
            changed(&mut next, &s.root_recipients());
        }
        AccountCommand::SetRecoveryDelay { delay_ms } => {
            // An old device cannot shorten or lengthen a recovery already pending.
            ensure(
                s.pending_recovery
                    .as_ref()
                    .is_none_or(|r| now >= r.request.expires_at),
                Error::Pending,
            )?;
            ensure_valid((DAY..=7 * DAY).contains(delay_ms), "recovery delay")?;
            next.recovery_delay_ms = *delay_ms;
            invalidate_approvals(&mut next);
        }
        AccountCommand::SetRecoveryPolicy { enabled, delay_ms } => {
            ensure_valid((DAY..=7 * DAY).contains(delay_ms), "recovery delay")?;
            let mut pq = next_pq.effective(s);
            // A legacy edit can represent only the combined takeover/vetKD switch.
            let legacy_recovery = matches!(pq.content_recovery, ContentRecoveryMode::VetKdClassic)
                || (matches!(pq.content_recovery, ContentRecoveryMode::None)
                    && !s.recovery_enabled.unwrap_or(true));
            ensure(legacy_recovery, Error::Forbidden)?;
            if *enabled {
                ensure(!pq.pq_lock, Error::Forbidden)?;
            }
            let target_recovery = if *enabled {
                ContentRecoveryMode::VetKdClassic
            } else {
                ContentRecoveryMode::None
            };
            let policy_changed = *enabled != s.recovery_enabled.unwrap_or(true)
                || pq.content_recovery != target_recovery;
            if policy_changed {
                // Finish already authorized derivations before changing their
                // policy. No new grants can start once disabling commits.
                ensure(
                    s.execution_expirations.values().all(Option::is_some),
                    Error::Pending,
                )?;
                next.pending_recovery = None;
                if let Some(receipt) = &mut next.completed_recovery {
                    receipt.root_generation = None;
                }
                if next.current_root.is_some() {
                    next.vault_write_state = VaultWriteState::RekeyRequired;
                }
            } else {
                ensure(
                    s.pending_recovery
                        .as_ref()
                        .is_none_or(|r| now >= r.request.expires_at),
                    Error::Pending,
                )?;
            }
            next.recovery_enabled = Some(*enabled);
            next.recovery_delay_ms = *delay_ms;
            if next_pq.state.is_some() {
                pq.set_content_recovery(target_recovery);
                next_pq.state = Some(pq);
            }
            invalidate_approvals(&mut next);
        }
        AccountCommand::SetPolicy { policy } => {
            ensure(
                policy.daily_executions <= FORMAL_DAILY_EXECUTIONS
                    && policy.allowed_purposes.len() <= 3
                    && policy
                        .allowed_purposes
                        .iter()
                        .enumerate()
                        .all(|(i, p)| !policy.allowed_purposes[..i].contains(p)),
                Error::QuotaExceeded,
            )?;
            next.sensitive_policy = policy.clone();
            invalidate_approvals(&mut next);
        }
        AccountCommand::ReserveRoot {
            expected_generation,
            op_id,
        } => {
            nonzero(op_id.as_slice())?;
            ensure(
                *expected_generation == s.current_root.as_ref().map_or(0, |r| r.generation),
                Error::VersionConflict,
            )?;
            if let Some(slot) = &s.root_slot {
                ensure(now >= slot.expires_at, Error::VersionConflict)?;
            }
            let generation = next.next_root_generation;
            next.next_root_generation = generation.checked_add(1).ok_or(Error::QuotaExceeded)?;
            next.root_slot = Some(RootReservation {
                op_id: *op_id,
                expected_generation: *expected_generation,
                generation,
                security_epoch: s.security_epoch,
                expires_at: now.saturating_add(15 * MINUTE),
            });
        }
        AccountCommand::CommitRoot {
            expected_generation,
            op_id,
            root,
        } => {
            let slot = s.root_slot.as_ref().ok_or(Error::VersionConflict)?;
            ensure(
                slot.op_id == *op_id
                    && slot.expected_generation == *expected_generation
                    && slot.generation == root.generation
                    && slot.security_epoch == s.security_epoch,
                Error::VersionConflict,
            )?;
            ensure(now < slot.expires_at, Error::Expired)?;
            let mut pq = next_pq.effective(s);
            let is_strict_pq = validate_root_commit(s, &next_pq, &pq, &m.approval.device_id, root)?;
            if is_strict_pq {
                pq.pq_root_strict = true;
                if pq.pq_since_generation.is_none() {
                    pq.pq_since_generation = Some(root.generation);
                }
            } else {
                // Any classical root (or VetKdClassic envelope) exposes earlier
                // roots via the `previous` chain, so reset strict tracking.
                pq.pq_root_strict = false;
                pq.pq_since_generation = None;
            }
            pq.offline_recovery_committed_digest = if root.suite == ROOT_SUITE_V4 {
                pq.offline_recovery_digest()
            } else {
                None
            };
            pq.post_recovery_reset_generation = None;
            if is_strict_pq || root.suite == ROOT_SUITE_V4 || next_pq.state.is_some() {
                next_pq.state = Some(pq);
            }
            next.current_root = Some(root.clone());
            next.root_slot = None;
            next.vault_write_state = VaultWriteState::Ready;
            // The recovered device holds the root it just wrapped; no derivation remains.
            if let Some(r) = &mut next.completed_recovery {
                r.root_generation = None;
            }
        }
        AccountCommand::AuthorizeHandle { intent } => {
            ensure(
                intent.account_id == s.account_id
                    && intent.handle_canister == handle_canister
                    && normalize_handle(&intent.handle)? == intent.handle,
                Error::IntegrityFailed,
            )?;
            expiry(now, m.approval.expires_at, HANDLE_AUTHORIZATION_MS)?;
            nonzero(intent.op_id.as_slice())?;
            // Either side of a transfer may authorize first and hand the token
            // over, so its authorization outlives the approval; authorizing
            // the same intent again renews it.
            let expires_at = match intent.action {
                HandleAction::Transfer | HandleAction::AcceptTransfer => {
                    now.saturating_add(TRANSFER_AUTHORIZATION_MS)
                }
                HandleAction::Register | HandleAction::ClaimLegacy => m.approval.expires_at,
            };
            next.handle_authorizations.retain(|_, a| a.expires_at > now);
            if let Some(a) = next.handle_authorizations.get_mut(&intent.op_id) {
                ensure(a.intent == *intent, Error::IdempotencyConflict)?;
                a.expires_at = expires_at;
            } else {
                ensure(next.handle_authorizations.len() < 32, Error::QuotaExceeded)?;
                next.handle_authorizations.insert(
                    intent.op_id,
                    HandleAuthorization {
                        intent: intent.clone(),
                        expires_at,
                    },
                );
            }
        }
        AccountCommand::DisputeRecovery { op_id } => {
            // A device in hand cancels the takeover; it adds devices by pairing.
            let r = next.pending_recovery.as_ref().ok_or(Error::NotFound)?;
            ensure(r.request.op_id == *op_id, Error::IdempotencyConflict)?;
            next.pending_recovery = None;
        }
        AccountCommand::SetApprovalKey { device_id, key } => {
            let device = next.devices.get(device_id).ok_or(Error::NotFound)?;
            ensure(device.revoked_at.is_none(), Error::DeviceNotApproved)?;
            match key {
                Some(key) => {
                    let key_id = verify_approval_key(
                        &key.public_key,
                        approval_key_message(
                            s.home_user,
                            &s.account_id,
                            *device_id,
                            &key.public_key,
                        )
                        .as_slice(),
                        &key.proof,
                    )?;
                    ensure(
                        next.approval_keys
                            .iter()
                            .all(|(id, k)| id == device_id || k.key_id != key_id),
                        Error::IdempotencyConflict,
                    )?;
                    next.approval_keys.insert(
                        *device_id,
                        ApprovalKey {
                            key_id,
                            public_key: key.public_key.clone(),
                            registered_at: now,
                            registered_by: m.approval.device_id,
                        },
                    );
                }
                None => {
                    next.approval_keys
                        .remove(device_id)
                        .ok_or(Error::NotFound)?;
                }
            }
            // Approvals in flight were made under the old keys.
            invalidate_approvals(&mut next);
        }
        AccountCommand::SetHardwarePolicy { purposes } => {
            validate_hardware_policy(purposes)?;
            // Turning it on shows one key that works: the approver's own.
            ensure(
                purposes.is_empty() || m.approval.hardware.is_some(),
                Error::Forbidden,
            )?;
            next.hardware_policy = purposes.clone();
            invalidate_approvals(&mut next);
        }
        AccountCommand::SetDevicePqKey {
            device_id,
            suite,
            public_key,
        } => {
            let device = next.devices.get(device_id).ok_or(Error::NotFound)?;
            ensure(device.revoked_at.is_none(), Error::DeviceNotApproved)?;
            validate_pq_kem_public(suite, public_key.as_slice())?;
            let kem_digest = pq_kem_key_digest(suite, public_key.as_slice());
            let prev_commitment = next_pq.commitment(device_id);
            let sig_pub = next_pq
                .device_keys
                .get(device_id)
                .and_then(|e| e.sig_pub.clone());
            let (sig_suite, sig_digest) = prev_commitment
                .as_ref()
                .map(|c| (c.sig_suite.clone(), c.sig_digest))
                .unwrap_or((None, None));
            next_pq.set_entry(
                *device_id,
                DevicePqKeyEntry {
                    device_id: *device_id,
                    kem_suite: suite.clone(),
                    kem_pub: public_key.clone(),
                    kem_digest,
                    registered_at: now,
                    registered_by: m.approval.device_id,
                    sig_suite,
                    sig_pub,
                    sig_digest,
                },
            );
            if next_pq.state.is_none() {
                next_pq.state = Some(AccountPqState::default_for(&next));
            }
            let unchanged = prev_commitment
                .as_ref()
                .is_some_and(|c| c.kem_suite == *suite && c.kem_digest == kem_digest);
            let is_root_recipient = device.input.capabilities.contains(&Capability::VaultUnlock);
            if !unchanged {
                if prev_commitment.is_some() {
                    if is_root_recipient && next.current_root.is_some() {
                        next.vault_write_state = VaultWriteState::RekeyRequired;
                    }
                    invalidate_approvals(&mut next);
                } else if is_root_recipient {
                    // First-time enrollment preserves `security_epoch` so active offers,
                    // grants, and inboxes remain valid; cancel any stale root reservation.
                    next.root_slot = None;
                }
            }
        }
        AccountCommand::SetDevicePqSigningKey {
            device_id,
            suite,
            public_key,
            proof,
        } => {
            let device = next.devices.get(device_id).ok_or(Error::NotFound)?;
            ensure(device.revoked_at.is_none(), Error::DeviceNotApproved)?;
            ensure(suite == MLDSA65_SUITE, Error::UnsupportedProtocol)?;
            let prev = next_pq.commitment(device_id).ok_or(Error::Forbidden)?;
            let pop = pq_signing_key_message(
                s.home_user,
                &s.account_id,
                *device_id,
                suite,
                public_key.as_slice(),
            );
            verify_mldsa65(public_key.as_slice(), pop.as_slice(), proof.as_slice())?;
            let sig_digest = pq_sig_key_digest(suite, public_key.as_slice());
            let had_sig = prev.sig_digest.is_some();
            let unchanged = prev.sig_suite.as_deref() == Some(suite.as_str())
                && prev.sig_digest == Some(sig_digest);
            next_pq.set_signing_commitment(
                *device_id,
                suite.clone(),
                public_key.clone(),
                sig_digest,
                now,
                m.approval.device_id,
            );
            if next_pq.state.is_none() {
                next_pq.state = Some(AccountPqState::default_for(&next));
            }
            if had_sig && !unchanged {
                invalidate_approvals(&mut next);
            }
        }
        AccountCommand::SetPqRecoveryPolicy {
            takeover_enabled,
            delay_ms,
            content_recovery,
            pq_lock,
        } => {
            ensure_valid((DAY..=7 * DAY).contains(delay_ms), "recovery delay")?;
            validate_content_recovery_mode(content_recovery)?;
            if matches!(content_recovery, ContentRecoveryMode::VetKdClassic) {
                ensure(*takeover_enabled && !*pq_lock, Error::Forbidden)?;
            }
            if crate::pqc::requires_pq_device(*pq_lock, content_recovery, *takeover_enabled) {
                let all_pq = s
                    .root_recipients()
                    .iter()
                    .all(|id| next_pq.has_device_key(id));
                ensure(all_pq, Error::Forbidden)?;
            }
            let mut pq = next_pq.effective(s);
            let takeover_changed = *takeover_enabled != s.recovery_enabled.unwrap_or(true);
            let recovery_changed = pq.content_recovery != *content_recovery;
            if takeover_changed || recovery_changed {
                ensure(
                    s.execution_expirations.values().all(Option::is_some),
                    Error::Pending,
                )?;
                next.pending_recovery = None;
                if let Some(receipt) = &mut next.completed_recovery {
                    receipt.root_generation = None;
                }
                if recovery_changed && next.current_root.is_some() {
                    next.vault_write_state = VaultWriteState::RekeyRequired;
                }
            } else if *delay_ms != s.recovery_delay_ms {
                ensure(
                    s.pending_recovery
                        .as_ref()
                        .is_none_or(|r| now >= r.request.expires_at),
                    Error::Pending,
                )?;
            }
            if *pq_lock && next.current_root.is_some() && !pq.pq_root_strict {
                next.vault_write_state = VaultWriteState::RekeyRequired;
            }
            next.recovery_enabled = Some(*takeover_enabled);
            next.recovery_delay_ms = *delay_ms;
            pq.set_content_recovery(content_recovery.clone());
            pq.pq_lock = *pq_lock;
            next_pq.state = Some(pq);
            invalidate_approvals(&mut next);
        }
        AccountCommand::ResetContentRoot {
            expected_generation,
            op_id,
            root,
        } => {
            let mut pq = next_pq.effective(s);
            ensure(
                s.completed_recovery
                    .as_ref()
                    .is_some_and(|r| r.device_id == m.approval.device_id)
                    && pq.post_recovery_reset_generation == Some(*expected_generation),
                Error::Forbidden,
            )?;
            let slot = s.root_slot.as_ref().ok_or(Error::VersionConflict)?;
            ensure(
                slot.op_id == *op_id
                    && slot.expected_generation == *expected_generation
                    && slot.generation == root.generation
                    && slot.security_epoch == s.security_epoch,
                Error::VersionConflict,
            )?;
            ensure(now < slot.expires_at, Error::Expired)?;
            let is_strict_pq = validate_root_commit(s, &next_pq, &pq, &m.approval.device_id, root)?;
            pq.pq_root_strict = is_strict_pq;
            pq.pq_since_generation = is_strict_pq.then_some(root.generation);
            pq.content_root_reset_generation = Some(root.generation);
            pq.offline_recovery_committed_digest = if root.suite == ROOT_SUITE_V4 {
                pq.offline_recovery_digest()
            } else {
                None
            };
            pq.post_recovery_reset_generation = None;
            next_pq.state = Some(pq);
            next.current_root = Some(root.clone());
            next.root_slot = None;
            next.vault_write_state = VaultWriteState::Ready;
            if let Some(r) = &mut next.completed_recovery {
                r.root_generation = None;
            }
        }
        AccountCommand::EnablePrincipal { .. }
        | AccountCommand::UpdatePrincipal { .. }
        | AccountCommand::RegisterController { .. }
        | AccountCommand::RetireController { .. }
        | AccountCommand::MarkControllerCompromised { .. }
        | AccountCommand::RenameController { .. } => {
            return Err(invalid("principal commands use the principal record"));
        }
    }
    let receipt = finish(&mut next, &m.approval, fp);
    *s = next;
    *pq_ctx = next_pq;
    Ok(receipt)
}
