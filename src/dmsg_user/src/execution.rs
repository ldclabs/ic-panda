//! Formal attestations recorded in one message, and the vetKD root
//! derivations a recovered device may request until it rekeys.
use crate::state::*;
use candid::Principal;
use dmsg_protocol::*;
use dmsg_runtime::*;
use dmsg_types::{cose::*, user::*, *};

use crate::account::{VerifiedApproval, check_device, check_device_cached, finish};

/// Shared read-only checks: binding, replay, request identity, lock state and
/// the retained-execution window. Nothing is consumed.
fn precheck(
    s: &AccountState,
    caller: Principal,
    account_id: &AccountId,
    approval: &Approval,
    fingerprint: Hash,
    now: u64,
) -> Result<()> {
    ensure(
        *account_id == s.account_id && s.auth_bindings.contains(&caller),
        Error::AuthRequired,
    )?;
    if let Some(r) = s.operations.iter().find(|r| r.id == approval.request_id) {
        // A cleaned result keeps its receipt: the same request has expired,
        // while different parameters under that ID conflict.
        return Err(if r.digest == fingerprint {
            Error::ResultExpired
        } else {
            Error::IdempotencyConflict
        });
    }
    ensure(
        approval.request_id
            == execution_request_id(
                &s.account_id,
                approval.security_epoch,
                approval.device_id,
                approval.sequence,
            ),
        Error::IdempotencyConflict,
    )?;
    ensure(!s.sensitive_policy.frozen, Error::Locked)?;
    // Count a small index, without loading or cloning historical payloads.
    let retained = s
        .execution_expirations
        .values()
        .filter(|expires_at| expires_at.is_none_or(|at| at > now))
        .count();
    ensure(
        retained < WINDOW && s.next_execution_sequence < u64::MAX,
        Error::QuotaExceeded,
    )
}

/// Prepared classical or hybrid attestation validated by [`check_attestation`].
pub(crate) enum CheckedPrepared {
    Classical(PreparedAttestation),
    Hybrid(PreparedHybridAttestation),
}

/// Validated attestation input and the budget it would consume.
pub(crate) struct CheckedAttestation {
    pub(crate) prepared: CheckedPrepared,
    pub(crate) budget: Budget,
    purpose: KeyPurpose,
    signing_pub: Hash,
    pq_signing_pub: Option<Vec<u8>>,
    verified_approval: VerifiedApproval,
}

/// Read-only authorization of a device-signed statement. The device must hold
/// `FormalApprove`, the statement purpose must be allowed, and the signature(s)
/// must verify over the exact Sig_structure(s) under the device's registered
/// key(s). Once a device registers an ML-DSA-65 signing key, single-Ed25519
/// attestations are refused (anti-stripping).
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_attestation(
    s: &AccountState,
    caller: Principal,
    account_id: &AccountId,
    statement: &Statement,
    origin: &str,
    signature: &Ed25519Signature,
    pq_signature: Option<&[u8]>,
    pq_signing_pub: Option<&[u8]>,
    approval: &Approval,
    fingerprint: Hash,
    now: u64,
    init: &UserInit,
) -> Result<CheckedAttestation> {
    check_attestation_with_cache(
        s,
        caller,
        account_id,
        statement,
        origin,
        signature,
        pq_signature,
        pq_signing_pub,
        approval,
        fingerprint,
        now,
        init,
        None,
    )
}

/// Re-run every mutable account, policy, time and anti-stripping check after an
/// async boundary while reusing already-verified COSE preparation and signatures
/// when the device's classical and PQ signing keys are unchanged.
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_attestation_with_cache(
    s: &AccountState,
    caller: Principal,
    account_id: &AccountId,
    statement: &Statement,
    origin: &str,
    signature: &Ed25519Signature,
    pq_signature: Option<&[u8]>,
    pq_signing_pub: Option<&[u8]>,
    approval: &Approval,
    fingerprint: Hash,
    now: u64,
    init: &UserInit,
    previous: Option<CheckedAttestation>,
) -> Result<CheckedAttestation> {
    precheck(s, caller, account_id, approval, fingerprint, now)?;
    validate_origin(origin, &init.environment)?;
    ensure(
        statement.issuer == account_issuer(&init.issuer_namespace, &s.account_id),
        Error::IntegrityFailed,
    )?;
    if let StatementContent::AppAction(action) = &statement.content {
        ensure(
            action.origin == origin
                && action.issued_at_ms <= now
                && now < action.expires_at_ms
                && approval.expires_at <= action.expires_at_ms,
            Error::Expired,
        )?;
    }
    let cached_approval = previous.as_ref().map(|p| &p.verified_approval);
    let (prepared, purpose, signing_pub, verified_approval) = match (pq_signing_pub, pq_signature) {
        (Some(pq_pub), Some(pq_sig)) => {
            let (device, verified_approval) = check_device_cached(
                s,
                caller,
                approval,
                ATTEST_APPROVAL_DOMAIN_V2,
                &attest_approval_command_v2(statement, origin, signature, pq_sig),
                (
                    Some(Capability::FormalApprove),
                    false,
                    Some(HardwarePurpose::Attestation),
                ),
                now,
                cached_approval,
            )?;
            let signing_pub = device.input.signing_pub;
            let reused = previous.filter(|p| {
                matches!(p.prepared, CheckedPrepared::Hybrid(_))
                    && p.signing_pub == signing_pub
                    && p.pq_signing_pub.as_deref() == Some(pq_pub)
            });
            if let Some(prev) = reused {
                ensure(
                    s.sensitive_policy.allowed_purposes.contains(&prev.purpose),
                    Error::Forbidden,
                )?;
                (prev.prepared, prev.purpose, signing_pub, verified_approval)
            } else {
                let prepared = prepare_hybrid_attestation(statement, &signing_pub, pq_pub)?;
                let purpose = prepared.purpose.clone();
                ensure(
                    s.sensitive_policy.allowed_purposes.contains(&purpose),
                    Error::Forbidden,
                )?;
                verify(
                    &signing_pub,
                    &prepared.classical_to_be_signed,
                    signature.as_slice(),
                )?;
                prepared.verify_pq_signature(pq_sig)?;
                (
                    CheckedPrepared::Hybrid(prepared),
                    purpose,
                    signing_pub,
                    verified_approval,
                )
            }
        }
        // Anti-stripping: a device with a registered PQ signing key must not
        // downgrade formal documents to classical Ed25519-only signatures, and
        // a device without one cannot submit an uncertified PQ signature.
        (Some(_), None) | (None, Some(_)) => return Err(Error::Forbidden),
        (None, None) => {
            let (device, verified_approval) = check_device_cached(
                s,
                caller,
                approval,
                ATTEST_APPROVAL_DOMAIN,
                &attest_approval_command(statement, origin, signature),
                (
                    Some(Capability::FormalApprove),
                    false,
                    Some(HardwarePurpose::Attestation),
                ),
                now,
                cached_approval,
            )?;
            let signing_pub = device.input.signing_pub;
            let reused = previous.filter(|p| {
                matches!(p.prepared, CheckedPrepared::Classical(_))
                    && p.signing_pub == signing_pub
                    && p.pq_signing_pub.is_none()
            });
            if let Some(prev) = reused {
                ensure(
                    s.sensitive_policy.allowed_purposes.contains(&prev.purpose),
                    Error::Forbidden,
                )?;
                (prev.prepared, prev.purpose, signing_pub, verified_approval)
            } else {
                let prepared = prepare_attestation(statement, &signing_pub)?;
                let purpose = prepared.purpose.clone();
                ensure(
                    s.sensitive_policy.allowed_purposes.contains(&purpose),
                    Error::Forbidden,
                )?;
                verify(&signing_pub, &prepared.to_be_signed, signature.as_slice())?;
                (
                    CheckedPrepared::Classical(prepared),
                    purpose,
                    signing_pub,
                    verified_approval,
                )
            }
        }
    };
    let mut budget = s.budget.clone();
    budget.count(now, s.sensitive_policy.daily_executions)?;
    Ok(CheckedAttestation {
        prepared,
        budget,
        purpose,
        signing_pub,
        pq_signing_pub: pq_signing_pub.map(Vec::from),
        verified_approval,
    })
}

/// Commit a checked attestation in the same synchronous message as its final
/// authorization. The caller persists it after charging the month.
#[allow(clippy::too_many_arguments)]
pub(crate) fn commit_attestation(
    s: &mut AccountState,
    approval: &Approval,
    origin: String,
    signature: &Ed25519Signature,
    pq_signature: Option<&[u8]>,
    checked: CheckedAttestation,
    fingerprint: Hash,
    now: u64,
) -> Result<AuthorizedExecution> {
    let CheckedAttestation {
        prepared, budget, ..
    } = checked;
    let (
        to_be_signed_digest,
        public_key_fingerprint,
        artifact,
        pq_to_be_signed_digest,
        pq_public_key_fingerprint,
        pq_signature_digest,
    ) = match prepared {
        CheckedPrepared::Classical(prepared) => {
            let to_be_signed_digest = sha256(&prepared.to_be_signed);
            let public_key_fingerprint = prepared.thumbprint;
            let artifact = prepared.finish(signature.as_slice())?;
            (
                to_be_signed_digest,
                public_key_fingerprint,
                artifact,
                None,
                None,
                None,
            )
        }
        CheckedPrepared::Hybrid(prepared) => {
            let pq_sig = pq_signature.ok_or(Error::IntegrityFailed)?;
            let to_be_signed_digest = sha256(&prepared.classical_to_be_signed);
            let public_key_fingerprint = prepared.thumbprint;
            let pq_to_be_signed_digest = sha256(&prepared.pq_to_be_signed);
            let pq_public_key_fingerprint = prepared.pq_thumbprint;
            let artifact = prepared.finish(signature.as_slice(), pq_sig)?;
            (
                to_be_signed_digest,
                public_key_fingerprint,
                artifact,
                Some(pq_to_be_signed_digest),
                Some(pq_public_key_fingerprint),
                Some(sha256(pq_sig)),
            )
        }
    };
    s.budget = budget;
    let e = AuthorizedExecution {
        account_id: s.account_id,
        request_id: approval.request_id,
        command_digest: fingerprint,
        record: ExecutionRecord::Attestation(Attestation {
            device_id: approval.device_id,
            security_epoch: s.security_epoch,
            approved_at: now,
            expires_at: approval.expires_at,
            origin,
            to_be_signed_digest,
            public_key_fingerprint,
            signature_digest: sha256(signature.as_slice()),
            artifact,
            pq_to_be_signed_digest,
            pq_public_key_fingerprint,
            pq_signature_digest,
        }),
    };
    // Attestations never reach COSE, whose window closes only over the
    // derivation sequences it executes; they take no execution sequence.
    s.execution_expirations
        .insert(approval.request_id, Some(e.retention()));
    finish(s, approval, fingerprint);
    Ok(e)
}

/// Minimum `max_cycles` accepted for a vetKD recovery derivation grant (20B),
/// blocking trivial zero-budget `max_cycles = 1` failure spam before dispatch.
const MIN_DERIVE_MAX_CYCLES: u128 = 20_000_000_000;
/// Maximum `max_cycles` accepted for a single vetKD recovery derivation grant.
const MAX_DERIVE_MAX_CYCLES: u128 = 100_000_000_000;
/// Maximum lifetime of a completed recovery's derivation right before rekeying.
const RECOVERY_DERIVATION_WINDOW: u64 = 30 * DAY;
/// Maximum vetKD derivations allowed under a single completed recovery.
const MAX_RECOVERY_DERIVATIONS: u32 = 10;

/// Effective completion time for a recovery receipt. Legacy receipts without
/// `completed_at` fall back to the original recovery device's enrollment time,
/// rejecting devices re-enrolled later via `AddDevice` (`added_by: Some(_)`).
fn recovery_completed_at(s: &AccountState, receipt: &RecoveryReceipt) -> Option<u64> {
    receipt.completed_at.or_else(|| {
        s.devices
            .get(&receipt.device_id)
            .filter(|d| d.added_by.is_none())
            .map(|d| d.added_at)
    })
}

/// Read-only authorization of a recovered device's derivation: only the
/// committed generation it was enrolled for, within the recovery window and
/// attempt cap, until it commits a new root. Each new request counts against
/// the daily executions.
pub(crate) fn check_derivation(
    s: &AccountState,
    caller: Principal,
    input: &DeriveRootRequest,
    fingerprint: Hash,
    now: u64,
) -> Result<Budget> {
    ensure(s.recovery_enabled.unwrap_or(true), Error::Forbidden)?;
    precheck(
        s,
        caller,
        &input.account_id,
        &input.approval,
        fingerprint,
        now,
    )?;
    let receipt = s.completed_recovery.as_ref().ok_or(Error::Forbidden)?;
    ensure(
        receipt.device_id == input.approval.device_id
            && receipt.root_generation == Some(input.generation)
            && s.current_root
                .as_ref()
                .is_some_and(|r| r.generation == input.generation),
        Error::Forbidden,
    )?;
    // Recovery replaced the device table and enrolled this device at completion
    // with `added_by: None`. Reject a revoked device evicted and re-enrolled later.
    let device = s
        .devices
        .get(&receipt.device_id)
        .ok_or(Error::DeviceNotApproved)?;
    ensure(device.added_by.is_none(), Error::Forbidden)?;
    let completed_at = recovery_completed_at(s, receipt).ok_or(Error::Forbidden)?;
    ensure(
        now < completed_at.saturating_add(RECOVERY_DERIVATION_WINDOW),
        Error::Expired,
    )?;
    ensure(
        receipt.derivations < MAX_RECOVERY_DERIVATIONS,
        Error::QuotaExceeded,
    )?;
    ensure(
        (MIN_DERIVE_MAX_CYCLES..=MAX_DERIVE_MAX_CYCLES).contains(&input.max_cycles),
        Error::QuotaExceeded,
    )?;
    validate_transport_key(&input.transport_public_key)?;
    check_device(
        s,
        caller,
        &input.approval,
        DERIVE_APPROVAL_DOMAIN,
        &derive_approval_command(input),
        // Recovery needs no approval key: the lost devices took theirs.
        (Some(Capability::RootManage), true, None),
        now,
    )?;
    let mut budget = s.budget.clone();
    budget.count(now, s.sensitive_policy.daily_executions)?;
    Ok(budget)
}

/// Commit the checked derivation and build the grant the COSE home executes.
pub(crate) fn commit_derivation(
    s: &mut AccountState,
    input: DeriveRootRequest,
    fingerprint: Hash,
    budget: Budget,
    now: u64,
) -> AuthorizedExecution {
    s.budget = budget;
    if let Some(receipt) = &mut s.completed_recovery {
        receipt.derivations = receipt.derivations.saturating_add(1);
    }
    let grant = ExecutionGrant {
        account_id: s.account_id,
        home_user: s.home_user,
        home_cose: s.home_cose,
        request_id: input.approval.request_id,
        execution_sequence: s.next_execution_sequence,
        security_epoch: s.security_epoch,
        device_id: input.approval.device_id,
        device_sequence: input.approval.sequence,
        approved_at: now,
        expires_at: input.approval.expires_at,
        generation: input.generation,
        transport_key: input.transport_public_key,
        max_cycles: input.max_cycles,
    };
    s.next_execution_sequence += 1;
    let e = AuthorizedExecution {
        account_id: s.account_id,
        request_id: input.approval.request_id,
        command_digest: fingerprint,
        record: ExecutionRecord::Derivation {
            grant,
            result: ExecutionResult {
                request_id: input.approval.request_id,
                outcome: ExecutionOutcome::Authorized,
                cycles_cost_upper_bound: 0,
                cycles_charged: 0,
            },
        },
    };
    s.execution_expirations
        .insert(input.approval.request_id, None);
    finish(s, &input.approval, fingerprint);
    e
}

/// A clean failure describes only this attempt; never overwrite a concurrent
/// completion or turn an earlier unknown result into an unsent operation.
pub(crate) fn rejected_dispatch_result(
    current: ExecutionResult,
    error: Error,
) -> Result<ExecutionResult> {
    if current.status() == ExecutionStatus::Authorized {
        Err(error)
    } else {
        Ok(current)
    }
}

/// Return the counted derivation when COSE returned a transient/expired failure
/// with zero cycles charged; caller-induced rejections (`QuotaExceeded`,
/// `InvalidInput`, `IntegrityFailed`) keep their execution count so low
/// `max_cycles` cannot spam COSE for free.
pub(crate) fn settle_budget(
    s: &mut AccountState,
    grant: &ExecutionGrant,
    result: &ExecutionResult,
) {
    let executed = match &result.outcome {
        ExecutionOutcome::Completed(_) => true,
        ExecutionOutcome::Failed(
            Error::QuotaExceeded | Error::InvalidInput(_) | Error::IntegrityFailed,
        ) => true,
        ExecutionOutcome::Failed(_) => result.cycles_charged > 0,
        _ => return,
    };
    s.budget.settle(grant.approved_at, 0, 0, executed);
    let completed_at = s
        .completed_recovery
        .as_ref()
        .and_then(|receipt| recovery_completed_at(s, receipt));
    if !executed
        && let Some(receipt) = &mut s.completed_recovery
        && receipt.device_id == grant.device_id
        && receipt.root_generation == Some(grant.generation)
        && completed_at.is_some_and(|at| grant.approved_at >= at)
    {
        receipt.derivations = receipt.derivations.saturating_sub(1);
    }
}

/// Record COSE's answer on a derivation. The answer must name this request
/// and, when completed, describe this account's key of the granted generation.
pub(crate) fn record_execution_response(
    execution: &mut AuthorizedExecution,
    response: Result<ExecutionResult>,
) -> ExecutionResult {
    let ExecutionRecord::Derivation { grant, result } = &mut execution.record else {
        unreachable!("attestations complete at commit");
    };
    if result.is_terminal() {
        return result.clone();
    }
    let response = response.and_then(|r| {
        ensure(r.request_id == grant.request_id, Error::IntegrityFailed)?;
        if let ExecutionOutcome::Completed(output) = &r.outcome {
            ensure(
                output.key.account_id == grant.account_id
                    && output.key.home_cose == grant.home_cose
                    && output.key.key_generation == grant.generation,
                Error::IntegrityFailed,
            )?;
        }
        Ok(r)
    });
    match response {
        Ok(r) => *result = r,
        Err(Error::ResultExpired) => result.outcome = ExecutionOutcome::ResultExpired,
        Err(error) => result.outcome = ExecutionOutcome::Unknown(error),
    }
    result.clone()
}

pub(crate) fn receipt(
    execution: &AuthorizedExecution,
    namespace: &str,
) -> Result<ExecutionReceipt> {
    let ExecutionRecord::Attestation(a) = &execution.record else {
        return Err(Error::UnsupportedProtocol);
    };
    let schema = if a.pq_public_key_fingerprint.is_some() {
        3
    } else {
        2
    };
    Ok(ExecutionReceipt {
        schema,
        account_id: execution.account_id,
        issuer: account_issuer(namespace, &execution.account_id),
        request_id: execution.request_id,
        device_id: a.device_id,
        security_epoch: a.security_epoch,
        approved_at: a.approved_at,
        expires_at: a.expires_at,
        origin: a.origin.clone(),
        to_be_signed_digest: a.to_be_signed_digest,
        public_key_fingerprint: a.public_key_fingerprint,
        signature_digest: a.signature_digest,
        pq_to_be_signed_digest: a.pq_to_be_signed_digest,
        pq_public_key_fingerprint: a.pq_public_key_fingerprint,
        pq_signature_digest: a.pq_signature_digest,
    })
}
