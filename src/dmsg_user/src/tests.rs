use super::*;
use dmsg_runtime::Budget;
use dmsg_types::billing::PlanId;
use ed25519_dalek::{Signer, SigningKey};
use std::collections::BTreeMap;

const NAMESPACE: &str = "https://dmsg.test/u/";
#[derive(Clone, Debug, PartialEq, Eq)]
struct TestAccount {
    account: AccountState,
    executions: BTreeMap<OpId, AuthorizedExecution>,
}

impl std::ops::Deref for TestAccount {
    type Target = AccountState;

    fn deref(&self) -> &AccountState {
        &self.account
    }
}

impl std::ops::DerefMut for TestAccount {
    fn deref_mut(&mut self) -> &mut AccountState {
        &mut self.account
    }
}

#[allow(deprecated)]
fn test_init() -> UserInit {
    UserInit {
        commerce_canister: Principal::from_slice(&[88]),
        membership_canister: Principal::from_slice(&[89]),
        environment: Environment::Local,
        issuer_namespace: NAMESPACE.into(),
        home_cose: p(2),
        handle_canister: p(7),
        payment_canister: Principal::anonymous(),
        max_accounts: 100,
        daily_new_accounts: 10,
        principal_origin: "https://id.dmsg.test".into(),
        directory_canister: p(9),
        governance: p(10),
        admission_key: None,
    }
}

fn p(n: u8) -> Principal {
    Principal::from_slice(&[n, 1])
}

fn sk(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}

fn device(n: u8, admin: bool) -> DeviceInput {
    DeviceInput {
        device_id: Hash::new([n; 32]),
        signing_pub: sk(n).verifying_key().to_bytes().into(),
        hpke_pub: Hash::new([n; 32]),
        role: if admin {
            ControllerRole::Administrator
        } else {
            ControllerRole::Member
        },
        capabilities: if admin {
            vec![
                Capability::RootManage,
                Capability::FormalApprove,
                Capability::VaultUnlock,
            ]
        } else {
            vec![Capability::ContentSign]
        },
    }
}

fn fresh_fixture() -> TestAccount {
    let input = CreateAccount {
        device: device(1, true),
        op_id: Hash::new([9; 32]),
        expires_at: MINUTE,
        proof: sk(1)
            .sign(
                digest(
                    "dmsg/create-account/v1",
                    &(p(5), p(1), device(1, true), Hash::new([9; 32]), MINUTE),
                )
                .as_slice(),
            )
            .to_bytes()
            .into(),
        admission: None,
        root_op_id: None,
    };
    TestAccount {
        account: account::create(p(5), p(6), AccountId([8; 12]), p(1), &input, 1).unwrap(),
        executions: BTreeMap::new(),
    }
}

// Existing scenarios model accounts created before recovery became opt-in.
fn fixture() -> TestAccount {
    let mut s = fresh_fixture();
    s.account.recovery_enabled = None;
    s
}

fn mutation(s: &AccountState, command: AccountCommand, n: u8, time: u64) -> AccountMutation {
    let mut m = AccountMutation {
        account_id: s.account_id,
        expected_version: s.account_version,
        command,
        approval: Approval {
            device_id: Hash::new([n; 32]),
            security_epoch: s.security_epoch,
            sequence: s.devices[&Hash::new([n; 32])].next_sequence,
            request_id: digest("test", &(s.account_version, n)),
            expires_at: time + MINUTE,
            signature: Default::default(),
            hardware: None,
        },
    };
    m.approval.signature = sk(n)
        .sign(
            approval_message(
                s.home_user,
                &s.account_id,
                "dmsg/account/v2",
                &(&m.expected_version, &m.command),
                &m.approval,
            )
            .as_slice(),
        )
        .to_bytes()
        .into();
    m
}

fn apply(s: &mut AccountState, command: AccountCommand, time: u64) -> Result<OperationReceipt> {
    let m = mutation(s, command, 1, time);
    account::apply(s, p(1), &m, time, p(7), &PlanId::Pro)
}

/// A generation-`generation` root reference wrapped to the account's root
/// recipients and the vetKD identity, with an arbitrary body digest.
fn root_ref(s: &AccountState, generation: u64) -> ContentRootRef {
    let recipients_digest = match s.recovery_enabled {
        Some(enabled) => root_recipients_digest_v2(&s.root_recipients(), generation, enabled),
        None => root_recipients_digest(&s.root_recipients(), generation),
    };
    let body_digest = Hash::new([generation as u8; 32]);
    ContentRootRef {
        generation,
        suite: if s.recovery_enabled.is_some() {
            "dmsg-root-v3"
        } else {
            "dmsg-root-v2"
        }
        .into(),
        recovery_enabled: s.recovery_enabled,
        bundle_digest: root_bundle_digest(recipients_digest, body_digest),
        recipients_digest,
        body_digest,
    }
}

fn committed(s: &mut AccountState, time: u64) -> ContentRootRef {
    committed_by(s, 1, time)
}

/// Reserve and commit the next root generation with administrator device `n`.
fn committed_by(s: &mut AccountState, n: u8, time: u64) -> ContentRootRef {
    let expected = s.current_root.as_ref().map_or(0, |r| r.generation);
    let op_id = digest("reserve", &(expected, time));
    let reserve = mutation(
        s,
        AccountCommand::ReserveRoot {
            expected_generation: expected,
            op_id,
        },
        n,
        time,
    );
    account::apply(s, p(n), &reserve, time, p(7), &PlanId::Pro).unwrap();
    let root = root_ref(s, s.root_slot.as_ref().unwrap().generation);
    let commit = mutation(
        s,
        AccountCommand::CommitRoot {
            expected_generation: expected,
            op_id,
            root: root.clone(),
        },
        n,
        time + 1,
    );
    account::apply(s, p(n), &commit, time + 1, p(7), &PlanId::Pro).unwrap();
    root
}

fn statement(s: &AccountState) -> Statement {
    Statement {
        issuer: account_issuer(NAMESPACE, &s.account_id),
        subject: Some("release".into()),
        issued_at: None,
        content: StatementContent::Text("Approved release v1".into()),
    }
}

fn attest_request(s: &AccountState, n: u8, statement: Statement, time: u64) -> AttestRequest {
    let sequence = s.devices[&Hash::new([n; 32])].next_sequence;
    let prepared =
        prepare_attestation(&statement, &sk(n).verifying_key().to_bytes().into()).unwrap();
    let mut r = AttestRequest {
        account_id: s.account_id,
        statement,
        origin: "https://example.com".into(),
        signature: sk(n).sign(&prepared.to_be_signed).to_bytes().into(),
        approval: Approval {
            device_id: Hash::new([n; 32]),
            security_epoch: s.security_epoch,
            sequence,
            request_id: execution_request_id(
                &s.account_id,
                s.security_epoch,
                Hash::new([n; 32]),
                sequence,
            ),
            expires_at: time + MINUTE,
            signature: Default::default(),
            hardware: None,
        },
        pq_signature: None,
        pq_signing_pub: None,
    };
    r.approval.signature = sk(n)
        .sign(
            approval_message(
                s.home_user,
                &r.account_id,
                ATTEST_APPROVAL_DOMAIN,
                &attest_approval_command(&r.statement, &r.origin, &r.signature),
                &r.approval,
            )
            .as_slice(),
        )
        .to_bytes()
        .into();
    r
}

fn attest_fingerprint(r: &AttestRequest) -> Hash {
    digest(
        "dmsg/attest-request/v1",
        &(
            &r.account_id,
            &r.statement,
            &r.origin,
            &r.signature,
            &r.approval,
        ),
    )
}

fn attest(
    s: &mut TestAccount,
    caller: Principal,
    r: &AttestRequest,
    now: u64,
) -> Result<SignedArtifact> {
    let fingerprint = attest_fingerprint(r);
    if let Some(e) = s.executions.get(&r.approval.request_id) {
        ensure(s.auth_bindings.contains(&caller), Error::AuthRequired)?;
        ensure(e.command_digest == fingerprint, Error::IdempotencyConflict)?;
        let ExecutionRecord::Attestation(a) = &e.record else {
            panic!()
        };
        return Ok(a.artifact.clone());
    }
    let checked = execution::check_attestation(
        &s.account,
        caller,
        &r.account_id,
        &r.statement,
        &r.origin,
        &r.signature,
        r.pq_signature.as_ref().map(|b| b.as_slice()),
        None,
        &r.approval,
        fingerprint,
        now,
        &test_init(),
    )?;
    let e = execution::commit_attestation(
        &mut s.account,
        &r.approval,
        r.origin.clone(),
        &r.signature,
        r.pq_signature.as_ref().map(|b| b.as_slice()),
        checked,
        fingerprint,
        now,
    )?;
    s.account
        .execution_expirations
        .retain(|_, deadline| deadline.is_none_or(|at| at > now));
    s.executions
        .retain(|id, _| s.account.execution_expirations.contains_key(id));
    let ExecutionRecord::Attestation(a) = &e.record else {
        panic!()
    };
    let artifact = a.artifact.clone();
    s.executions.insert(e.request_id, e);
    Ok(artifact)
}

// Standard compressed BLS12-381 G1 generator; no production transport key.
fn transport() -> serde_bytes::ByteArray<48> {
    let generator = "97f1d3a73197d7942695638c4fa9ac0fc3688c4f9774b905a14e3a3f171bac586c55e83ff97a1aeffb3af00adb22c6bb";
    let bytes: [u8; 48] = (0..generator.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&generator[i..i + 2], 16).unwrap())
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    bytes.into()
}

fn derive_request(s: &AccountState, n: u8, generation: u64, time: u64) -> DeriveRootRequest {
    let sequence = s.devices[&Hash::new([n; 32])].next_sequence;
    let mut r = DeriveRootRequest {
        account_id: s.account_id,
        generation,
        transport_public_key: transport(),
        max_cycles: 70_000_000_000,
        approval: Approval {
            device_id: Hash::new([n; 32]),
            security_epoch: s.security_epoch,
            sequence,
            request_id: execution_request_id(
                &s.account_id,
                s.security_epoch,
                Hash::new([n; 32]),
                sequence,
            ),
            expires_at: time + MINUTE,
            signature: Default::default(),
            hardware: None,
        },
    };
    r.approval.signature = sk(n)
        .sign(
            approval_message(
                s.home_user,
                &r.account_id,
                DERIVE_APPROVAL_DOMAIN,
                &derive_approval_command(&r),
                &r.approval,
            )
            .as_slice(),
        )
        .to_bytes()
        .into();
    r
}

fn derive(
    s: &mut TestAccount,
    caller: Principal,
    r: &DeriveRootRequest,
    now: u64,
) -> Result<AuthorizedExecution> {
    let fingerprint = digest("dmsg/derive-request/v1", r);
    if let Some(e) = s.executions.get(&r.approval.request_id) {
        ensure(s.auth_bindings.contains(&caller), Error::AuthRequired)?;
        ensure(e.command_digest == fingerprint, Error::IdempotencyConflict)?;
        return Ok(e.clone());
    }
    let budget = execution::check_derivation(&s.account, caller, r, fingerprint, now)?;
    let e = execution::commit_derivation(&mut s.account, r.clone(), fingerprint, budget, now);
    s.executions.insert(e.request_id, e.clone());
    Ok(e)
}

fn record_execution_response(
    s: &mut TestAccount,
    request_id: OpId,
    response: Result<ExecutionResult>,
) -> Result<ExecutionResult> {
    let e = s.executions.get_mut(&request_id).ok_or(Error::NotFound)?;
    let ExecutionRecord::Derivation { result, .. } = &e.record else {
        panic!()
    };
    let previous = result.clone();
    let result = execution::record_execution_response(e, response);
    // As in api::record_response, only a new terminal result settles once.
    if result != previous && result.is_terminal() {
        let ExecutionRecord::Derivation { grant, .. } = &e.record else {
            panic!()
        };
        execution::settle_budget(&mut s.account, grant, &result);
        s.account
            .execution_expirations
            .insert(request_id, Some(e.retention()));
    }
    Ok(result)
}

fn completed(r: &DeriveRootRequest, s: &AccountState) -> ExecutionResult {
    ExecutionResult {
        request_id: r.approval.request_id,
        cycles_cost_upper_bound: 1,
        cycles_charged: 0,
        outcome: ExecutionOutcome::Completed(EncryptedRootKey {
            encrypted_key: vec![1; 192].into(),
            key: KeyDescriptor {
                account_id: s.account_id,
                home_cose: s.home_cose,
                master_key_name: "key_1".into(),
                environment: Environment::Local,
                derivation_version: 2,
                key_generation: r.generation,
                public_key: vec![9; 96].into(),
                public_key_fingerprint: Hash::new([10; 32]),
            },
        }),
    }
}

/// Recover the fixture onto device `n` with login `p(n)`.
fn recovered(s: &mut TestAccount, n: u8, now: u64) -> OpId {
    let request = RecoveryRequest {
        op_id: digest("recovery", &(n, now)),
        new_auth: p(n),
        device: device(n, true),
        expires_at: now + 10 * DAY,
    };
    let proof = sk(n)
        .sign(recovery_device_message(s.home_user, &s.account_id, &request).as_slice())
        .to_bytes();
    s.auth_bindings.push(p(n));
    recovery::begin_recovery(&mut s.account, p(n), &request, &proof, now).unwrap();
    let after = s.pending_recovery.as_ref().unwrap().execute_after;
    recovery::complete_recovery(&mut s.account, p(n), request.op_id, after).unwrap();
    request.op_id
}

#[test]
fn root_cas_errors_have_no_partial_writes_and_retry_is_idempotent() {
    let mut s = fixture();
    let m = mutation(
        &s,
        AccountCommand::ReserveRoot {
            expected_generation: 0,
            op_id: Hash::new([5; 32]),
        },
        1,
        1,
    );
    let receipt = account::apply(&mut s, p(1), &m, 1, p(7), &PlanId::Pro).unwrap();
    assert_eq!(
        account::apply(&mut s, p(1), &m, 1, p(7), &PlanId::Pro).unwrap(),
        receipt
    );
    let before = s.clone();
    assert_eq!(
        apply(
            &mut s,
            AccountCommand::ReserveRoot {
                expected_generation: 0,
                op_id: Hash::new([6; 32])
            },
            1
        ),
        Err(Error::VersionConflict)
    );
    assert_eq!(s, before);
    let root = root_ref(&s, 1);
    apply(
        &mut s,
        AccountCommand::CommitRoot {
            expected_generation: 0,
            op_id: Hash::new([5; 32]),
            root: root.clone(),
        },
        2,
    )
    .unwrap();
    assert_eq!(s.current_root, Some(root));
    assert_eq!(s.vault_write_state, VaultWriteState::Ready);
}

#[test]
fn commit_root_binds_the_vault_devices_and_vetkd_identity() {
    let mut s = fixture();
    let enroll = |s: &mut TestAccount, input: DeviceInput, revoked_at: Option<u64>| {
        s.devices.insert(
            input.device_id,
            Device {
                input,
                added_at: 1,
                added_by: Some(Hash::new([1; 32])),
                revoked_at,
                next_sequence: 0,
            },
        );
    };
    let vault_member = |n: u8| DeviceInput {
        capabilities: vec![Capability::ContentSign, Capability::VaultUnlock],
        ..device(n, false)
    };
    enroll(&mut s, vault_member(2), None);
    enroll(&mut s, vault_member(3), Some(2));
    // An active device without VaultUnlock, and an administrator without it.
    enroll(&mut s, device(4, false), None);
    let mut admin = device(5, true);
    admin.capabilities.retain(|c| *c != Capability::VaultUnlock);
    enroll(&mut s, admin, None);
    apply(
        &mut s,
        AccountCommand::ReserveRoot {
            expected_generation: 0,
            op_id: Hash::new([5; 32]),
        },
        3,
    )
    .unwrap();
    let good = root_ref(&s, 1);
    assert_eq!(
        good.recipients_digest,
        root_recipients_digest(&[Hash::new([1; 32]), Hash::new([2; 32])], 1)
    );
    let commit = |s: &mut TestAccount, root: ContentRootRef| {
        apply(
            s,
            AccountCommand::CommitRoot {
                expected_generation: 0,
                op_id: Hash::new([5; 32]),
                root,
            },
            4,
        )
    };
    let rewrap = |recipients: &[Hash], generation: u64, body: Hash| {
        let recipients_digest = root_recipients_digest(recipients, generation);
        ContentRootRef {
            generation: 1,
            suite: "dmsg-root-v2".into(),
            recovery_enabled: None,
            bundle_digest: root_bundle_digest(recipients_digest, body),
            recipients_digest,
            body_digest: body,
        }
    };
    let before = s.clone();
    // An administrator outside the recipients cannot commit even the right root.
    let foreign = mutation(
        &s,
        AccountCommand::CommitRoot {
            expected_generation: 0,
            op_id: Hash::new([5; 32]),
            root: good.clone(),
        },
        5,
        4,
    );
    assert_eq!(
        account::apply(&mut s, p(1), &foreign, 4, p(7), &PlanId::Pro),
        Err(Error::IntegrityFailed)
    );
    assert_eq!(s, before);
    for bad in [
        // A revoked device, a device without VaultUnlock, a missing device, an
        // unknown device, the wrong generation and the old suite are refused.
        rewrap(
            &[Hash::new([1; 32]), Hash::new([2; 32]), Hash::new([3; 32])],
            1,
            good.body_digest,
        ),
        rewrap(
            &[Hash::new([1; 32]), Hash::new([2; 32]), Hash::new([4; 32])],
            1,
            good.body_digest,
        ),
        rewrap(&[Hash::new([1; 32])], 1, good.body_digest),
        rewrap(
            &[Hash::new([1; 32]), Hash::new([2; 32]), Hash::new([6; 32])],
            1,
            good.body_digest,
        ),
        rewrap(
            &[Hash::new([1; 32]), Hash::new([2; 32])],
            2,
            good.body_digest,
        ),
        ContentRootRef {
            suite: "dmsg-root-v1".into(),
            ..good.clone()
        },
        ContentRootRef {
            bundle_digest: Hash::new([9; 32]),
            ..good.clone()
        },
        ContentRootRef {
            body_digest: Hash::new([0; 32]),
            ..good.clone()
        },
    ] {
        assert!(commit(&mut s, bad).is_err());
        assert_eq!(s, before);
    }
    commit(&mut s, good.clone()).unwrap();
    assert_eq!(s.current_root, Some(good));
}

#[test]
fn abandoned_root_generation_is_never_reused() {
    let mut s = fixture();
    apply(
        &mut s,
        AccountCommand::ReserveRoot {
            expected_generation: 0,
            op_id: Hash::new([5; 32]),
        },
        1,
    )
    .unwrap();
    let m = mutation(
        &s,
        AccountCommand::SetPolicy {
            policy: SensitivePolicy::default(),
        },
        1,
        2,
    );
    account::apply(&mut s, p(1), &m, 2, p(7), &PlanId::Pro).unwrap();
    assert!(s.root_slot.is_none());
    apply(
        &mut s,
        AccountCommand::ReserveRoot {
            expected_generation: 0,
            op_id: Hash::new([6; 32]),
        },
        3,
    )
    .unwrap();
    assert_eq!(s.root_slot.as_ref().unwrap().generation, 2);
}

#[test]
fn content_device_cannot_administer_or_attest() {
    let mut s = fixture();
    s.devices.insert(
        Hash::new([2; 32]),
        Device {
            input: device(2, false),
            added_at: 1,
            added_by: None,
            revoked_at: None,
            next_sequence: 0,
        },
    );
    let m = mutation(
        &s,
        AccountCommand::SetPolicy {
            policy: SensitivePolicy::default(),
        },
        2,
        1,
    );
    let before = s.clone();
    assert_eq!(
        account::apply(&mut s, p(1), &m, 1, p(7), &PlanId::Pro),
        Err(Error::Forbidden)
    );
    assert_eq!(s, before);
    let req = attest_request(&s, 2, statement(&s), 1);
    assert_eq!(attest(&mut s, p(1), &req, 1), Err(Error::Forbidden));
}

#[test]
fn attestations_bind_statement_origin_signature_and_device() {
    let mut s = fixture();
    let r = attest_request(&s, 1, statement(&s), 1);
    let artifact = attest(&mut s, p(1), &r, 1).unwrap();
    assert_eq!(verify_artifact(&artifact).unwrap(), r.statement);
    assert_eq!((s.budget.executions, s.budget.cycles), (1, 0));
    // An exact retry returns the stored artifact without consuming anything.
    let after = s.clone();
    assert_eq!(attest(&mut s, p(1), &r, 1).unwrap(), artifact);
    assert_eq!(s, after);
    let e = &s.executions[&r.approval.request_id];
    let receipt = execution::receipt(e, NAMESPACE).unwrap();
    assert_eq!(receipt.schema, 2);
    assert_eq!(receipt.device_id, Hash::new([1; 32]));
    match_execution_receipt(&artifact, &receipt).unwrap();
    assert_eq!(
        receipt.public_key_fingerprint,
        key_thumbprint(&artifact.cose_key).unwrap()
    );
    // Tampering with any bound field is refused before any state changes.
    let mut altered = r.clone();
    altered.origin = "https://other.test".into();
    assert_eq!(
        attest(&mut s, p(1), &altered, 1),
        Err(Error::IdempotencyConflict)
    );
    let mut s = fixture();
    let r = attest_request(&s, 1, statement(&s), 1);
    let before = s.clone();
    let mut altered = r.clone();
    altered.statement.content = StatementContent::Text("different".into());
    assert_eq!(
        attest(&mut s, p(1), &altered, 1),
        Err(Error::IntegrityFailed)
    );
    let mut altered = r.clone();
    altered.signature = sk(2).sign(b"x").to_bytes().into();
    assert_eq!(
        attest(&mut s, p(1), &altered, 1),
        Err(Error::IntegrityFailed)
    );
    let mut forged = attest_request(&s, 1, statement(&s), 1);
    forged.signature = sk(2)
        .sign(
            &prepare_attestation(&forged.statement, &sk(1).verifying_key().to_bytes().into())
                .unwrap()
                .to_be_signed,
        )
        .to_bytes()
        .into();
    forged.approval.signature = sk(1)
        .sign(
            approval_message(
                s.home_user,
                &forged.account_id,
                ATTEST_APPROVAL_DOMAIN,
                &attest_approval_command(&forged.statement, &forged.origin, &forged.signature),
                &forged.approval,
            )
            .as_slice(),
        )
        .to_bytes()
        .into();
    assert_eq!(
        attest(&mut s, p(1), &forged, 1),
        Err(Error::IntegrityFailed)
    );
    assert_eq!(s, before);
    s.devices.get_mut(&Hash::new([1; 32])).unwrap().revoked_at = Some(1);
    assert_eq!(attest(&mut s, p(1), &r, 1), Err(Error::DeviceNotApproved));
    let mut s = fixture();
    s.sensitive_policy.allowed_purposes = vec![KeyPurpose::FileAttestation];
    assert_eq!(attest(&mut s, p(1), &r, 1), Err(Error::Forbidden));
    let mut s = fixture();
    s.sensitive_policy.frozen = true;
    assert_eq!(attest(&mut s, p(1), &r, 1), Err(Error::Locked));
}

#[test]
fn attestations_count_against_the_daily_policy_and_the_window() {
    let mut s = fixture();
    s.sensitive_policy.daily_executions = 2;
    for _ in 0..2 {
        let r = attest_request(&s, 1, statement(&s), 1);
        attest(&mut s, p(1), &r, 1).unwrap();
    }
    let refused = attest_request(&s, 1, statement(&s), 1);
    let before = s.clone();
    assert_eq!(attest(&mut s, p(1), &refused, 1), Err(Error::QuotaExceeded));
    assert_eq!(s, before);
    let tomorrow = attest_request(&s, 1, statement(&s), DAY + 1);
    attest(&mut s, p(1), &tomorrow, DAY + 1).unwrap();

    let mut s = fixture();
    s.sensitive_policy.daily_executions = 100;
    let mut requests = vec![];
    for _ in 0..dmsg_runtime::WINDOW {
        let r = attest_request(&s, 1, statement(&s), 1);
        attest(&mut s, p(1), &r, 1).unwrap();
        requests.push(r);
    }
    let next = attest_request(&s, 1, statement(&s), 2);
    assert_eq!(attest(&mut s, p(1), &next, 2), Err(Error::QuotaExceeded));
    // Results retire a day after their approval expired; receipts stay.
    let later = 2 * DAY;
    let next = attest_request(&s, 1, statement(&s), later);
    attest(&mut s, p(1), &next, later).unwrap();
    assert_eq!(s.executions.len(), 1);
    assert_eq!(
        attest(&mut s, p(1), &requests[0], later),
        Err(Error::ResultExpired)
    );
}

#[test]
fn login_recovery_waits_for_the_delay_and_a_dispute_cancels_it() {
    let mut s = fixture();
    committed(&mut s, 1);
    let request = RecoveryRequest {
        op_id: Hash::new([4; 32]),
        new_auth: p(4),
        device: device(4, true),
        expires_at: 10 * DAY,
    };
    let proof = sk(4)
        .sign(recovery_device_message(s.home_user, &s.account_id, &request).as_slice())
        .to_bytes();
    // Only a bound login may start a takeover.
    assert_eq!(
        recovery::begin_recovery(&mut s, p(4), &request, &proof, 1),
        Err(Error::AuthRequired)
    );
    s.auth_bindings.push(p(4));
    let mut wrong = proof;
    wrong[0] ^= 1;
    assert_eq!(
        recovery::begin_recovery(&mut s, p(4), &request, &wrong, 1),
        Err(Error::IntegrityFailed)
    );
    recovery::begin_recovery(&mut s, p(4), &request, &proof, 1).unwrap();
    assert_eq!(
        s.pending_recovery.as_ref().unwrap().execute_after,
        1 + DEFAULT_RECOVERY_DELAY_MS
    );
    assert_eq!(
        s.snapshot(NAMESPACE).pending_recovery_digest,
        Some(digest(
            "dmsg/pending-recovery/v1",
            s.pending_recovery.as_ref().unwrap()
        ))
    );
    // A retry keeps the original delay; completing early fails.
    recovery::begin_recovery(&mut s, p(4), &request, &proof, 2).unwrap();
    assert_eq!(
        recovery::complete_recovery(&mut s, p(4), request.op_id, DAY),
        Err(Error::Expired)
    );
    // Any active device cancels the takeover outright.
    apply(
        &mut s,
        AccountCommand::DisputeRecovery {
            op_id: request.op_id,
        },
        3,
    )
    .unwrap();
    assert!(s.pending_recovery.is_none());
    assert_eq!(
        recovery::complete_recovery(&mut s, p(4), request.op_id, 4 * DAY),
        Err(Error::NotFound)
    );
    // Without a dispute the replacement device takes over after the delay.
    recovery::begin_recovery(&mut s, p(4), &request, &proof, 4).unwrap();
    // Simulate a recovery already accepted by the previous canister version.
    #[allow(deprecated)]
    s.pending_recovery
        .as_mut()
        .unwrap()
        .request
        .device
        .capabilities
        .push(Capability::PaymentOffer);
    let after = s.pending_recovery.as_ref().unwrap().execute_after;
    assert_eq!(
        recovery::complete_recovery(&mut s, p(5), request.op_id, after),
        Err(Error::AuthRequired)
    );
    let epoch = s.security_epoch;
    recovery::complete_recovery(&mut s, p(4), request.op_id, after).unwrap();
    assert_eq!(s.auth_bindings, vec![p(4)]);
    assert_eq!(s.devices.len(), 1);
    assert_eq!(s.devices[&request.device.device_id].input, request.device);
    assert_eq!(s.security_epoch, epoch + 1);
    assert_eq!(s.vault_write_state, VaultWriteState::RekeyRequired);
    assert_eq!(
        s.info(NAMESPACE).recovered_device,
        Some((Hash::new([4; 32]), 1))
    );
    let done = s.clone();
    assert_eq!(
        recovery::complete_recovery(&mut s, p(4), request.op_id, after + 1),
        Ok(None)
    );
    assert_eq!(s, done);
    assert_eq!(
        recovery::begin_recovery(&mut s, p(4), &request, &proof, after),
        Err(Error::IdempotencyConflict)
    );
    assert_eq!(s, done);
}

#[test]
fn recovery_delay_is_bounded_and_frozen_while_a_takeover_is_pending() {
    let mut s = fixture();
    for delay in [DAY - 1, 8 * DAY] {
        assert!(
            apply(
                &mut s,
                AccountCommand::SetRecoveryDelay { delay_ms: delay },
                1
            )
            .is_err()
        );
    }
    let epoch = s.security_epoch;
    apply(
        &mut s,
        AccountCommand::SetRecoveryDelay { delay_ms: DAY },
        1,
    )
    .unwrap();
    assert_eq!(s.recovery_delay_ms, DAY);
    assert_eq!(s.snapshot(NAMESPACE).recovery_delay_ms, DAY);
    assert_eq!(s.security_epoch, epoch + 1);
    assert_eq!(s.vault_write_state, VaultWriteState::Uninitialized);
    let request = RecoveryRequest {
        op_id: Hash::new([4; 32]),
        new_auth: p(4),
        device: device(4, true),
        expires_at: 10 * DAY,
    };
    let proof = sk(4)
        .sign(recovery_device_message(s.home_user, &s.account_id, &request).as_slice())
        .to_bytes();
    s.auth_bindings.push(p(4));
    recovery::begin_recovery(&mut s, p(4), &request, &proof, 2).unwrap();
    assert_eq!(
        apply(
            &mut s,
            AccountCommand::SetRecoveryDelay { delay_ms: 2 * DAY },
            3
        ),
        Err(Error::Pending)
    );
}

#[test]
fn removing_the_requesting_login_voids_its_takeover() {
    let mut s = fixture();
    let request = RecoveryRequest {
        op_id: Hash::new([4; 32]),
        new_auth: p(4),
        device: device(4, true),
        expires_at: 10 * DAY,
    };
    let proof = sk(4)
        .sign(recovery_device_message(s.home_user, &s.account_id, &request).as_slice())
        .to_bytes();
    s.auth_bindings.push(p(4));
    recovery::begin_recovery(&mut s, p(4), &request, &proof, 2).unwrap();
    let after = s.pending_recovery.as_ref().unwrap().execute_after;
    // A device unbinds the login, e.g. a stolen one, without disputing.
    apply(&mut s, AccountCommand::RemoveAuth { principal: p(4) }, 3).unwrap();
    assert!(s.pending_recovery.is_none());
    assert_eq!(
        recovery::complete_recovery(&mut s, p(4), request.op_id, after),
        Err(Error::NotFound)
    );
    assert_eq!(s.devices.len(), 1);
}

#[test]
fn a_recovered_device_derives_the_committed_root_until_it_rekeys() {
    let mut s = fixture();
    committed(&mut s, 1);
    let now = 10 * DAY;
    // Only a recovered device may derive, and only the generation it recovered.
    let unrecovered = derive_request(&s, 1, 1, now);
    assert_eq!(
        derive(&mut s, p(1), &unrecovered, now),
        Err(Error::Forbidden)
    );
    recovered(&mut s, 4, now);
    let at = now + 4 * DAY;
    let other_generation = derive_request(&s, 4, 2, at);
    assert_eq!(
        derive(&mut s, p(4), &other_generation, at),
        Err(Error::Forbidden)
    );
    let mut bad = derive_request(&s, 4, 1, at);
    bad.transport_public_key = [1; 48].into();
    assert_eq!(derive(&mut s, p(4), &bad, at), Err(Error::IntegrityFailed));
    let r = derive_request(&s, 4, 1, at);
    let e = derive(&mut s, p(4), &r, at).unwrap();
    let ExecutionRecord::Derivation { grant, result } = &e.record else {
        panic!()
    };
    assert_eq!((grant.generation, grant.execution_sequence), (1, 1));
    assert_eq!(result.status(), ExecutionStatus::Authorized);
    assert_eq!(s.budget.executions, 1);
    let before = s.clone();
    assert_eq!(derive(&mut s, p(4), &r, at).unwrap(), e);
    assert_eq!(s, before, "an exact retry consumes no extra budget");
    // A failed derivation returns the count; the device may try again.
    let failed = ExecutionResult {
        request_id: r.approval.request_id,
        outcome: ExecutionOutcome::Failed(Error::Unavailable("rejected".into())),
        cycles_cost_upper_bound: 7,
        cycles_charged: 0,
    };
    record_execution_response(&mut s, r.approval.request_id, Ok(failed)).unwrap();
    assert_eq!(s.budget.executions, 0);
    let again = derive_request(&s, 4, 1, at);
    derive(&mut s, p(4), &again, at).unwrap();
    let mut wrong_key = completed(&again, &s);
    if let ExecutionOutcome::Completed(output) = &mut wrong_key.outcome {
        output.key.key_generation = 2;
    }
    assert_eq!(
        record_execution_response(&mut s, again.approval.request_id, Ok(wrong_key))
            .unwrap()
            .outcome,
        ExecutionOutcome::Unknown(Error::IntegrityFailed)
    );
    let done = completed(&again, &s);
    assert_eq!(
        record_execution_response(&mut s, again.approval.request_id, Ok(done.clone())),
        Ok(done.clone())
    );
    assert_eq!(s.budget.executions, 1);
    assert_eq!(
        record_execution_response(
            &mut s,
            again.approval.request_id,
            Err(Error::ExecutionUnknown)
        ),
        Ok(done)
    );
    // A completed derivation does not end the right: a new approval derives
    // again, counted against the daily executions.
    let later = derive_request(&s, 4, 1, at);
    derive(&mut s, p(4), &later, at).unwrap();
    assert_eq!(s.budget.executions, 2);
    // Committing a new root ends the derivation right.
    committed_by(&mut s.account, 4, at);
    assert_eq!(s.info(NAMESPACE).recovered_device, None);
    let rekeyed = derive_request(&s, 4, 2, at);
    assert_eq!(derive(&mut s, p(4), &rekeyed, at), Err(Error::Forbidden));
}

#[test]
fn attestations_leave_the_execution_sequence_to_derivations() {
    let mut s = fixture();
    committed(&mut s, 1);
    for at in 10..13 {
        let r = attest_request(&s, 1, statement(&s), at);
        attest(&mut s, p(1), &r, at).unwrap();
    }
    // COSE closes its window only over sequences it executes, so attestations
    // must not open gaps ahead of the next derivation.
    assert_eq!(s.next_execution_sequence, 1);
    recovered(&mut s, 4, 10 * DAY);
    let at = 14 * DAY;
    let r = derive_request(&s, 4, 1, at);
    let e = derive(&mut s, p(4), &r, at).unwrap();
    let ExecutionRecord::Derivation { grant, .. } = &e.record else {
        panic!()
    };
    assert_eq!(grant.execution_sequence, 1);
}

#[test]
fn budget_failure_is_atomic() {
    let mut budget = Budget::default();
    budget.count(1, 1).unwrap();
    let before = budget.clone();
    assert_eq!(budget.count(1, 1), Err(Error::QuotaExceeded));
    assert_eq!(budget, before);
}

#[test]
fn snapshot_contains_no_auth_routes() {
    let s = fixture();
    let snapshot = canonical(&s.snapshot(NAMESPACE));
    let map: BTreeMap<String, cbor2::Value> = cbor2::from_slice(&snapshot).unwrap();
    assert!(!map.contains_key("auth_bindings"));
    assert_eq!(
        map["recovery_delay_ms"],
        cbor2::Value::Integer(DEFAULT_RECOVERY_DELAY_MS.into())
    );
}

#[test]
fn a_fresh_approval_cannot_repurpose_a_cleaned_request_id() {
    let mut s = fixture();
    let first = attest_request(&s, 1, statement(&s), 1);
    attest(&mut s, p(1), &first, 1).unwrap();
    for at in 10..75 {
        apply(
            &mut s,
            AccountCommand::SetPolicy {
                policy: SensitivePolicy::default(),
            },
            at,
        )
        .unwrap();
    }
    let next = attest_request(&s, 1, statement(&s), 2 * DAY);
    attest(&mut s, p(1), &next, 2 * DAY).unwrap();
    assert!(!s.executions.contains_key(&first.approval.request_id));
    let mut reused = attest_request(&s, 1, statement(&s), 2 * DAY + 1);
    reused.approval.request_id = first.approval.request_id;
    reused.approval.signature = sk(1)
        .sign(
            approval_message(
                s.home_user,
                &reused.account_id,
                ATTEST_APPROVAL_DOMAIN,
                &attest_approval_command(&reused.statement, &reused.origin, &reused.signature),
                &reused.approval,
            )
            .as_slice(),
        )
        .to_bytes()
        .into();
    assert_eq!(
        attest(&mut s, p(1), &reused, 2 * DAY + 1),
        Err(Error::IdempotencyConflict)
    );
}

#[test]
fn stored_callbacks_preserve_concurrent_account_changes_and_other_executions() {
    let mut s = fixture();
    committed(&mut s, 1);
    recovered(&mut s, 4, 10 * DAY);
    let at = 14 * DAY;
    save_config(&Config {
        schema: STABLE_SCHEMA,
        init: UserInit {
            home_cose: s.home_cose,
            ..test_init()
        },
        allocator: XidGenerator::new([1; 5]),
        allocator_namespace_digest: Hash::new([1; 32]),
        day: 0,
        created_today: 0,
        master_secret: Some(Hash::new([7; 32])),
        execution_months: Vec::new(),
        cert_migration: CertMigration::Ready,
        store_pq_blobs: true,
    });
    let request = derive_request(&s, 4, 1, at);
    let first = derive(&mut s, p(4), &request, at).unwrap();
    save_execution(&first);
    let attested = attest_request(&s, 4, statement(&s), at);
    attest(&mut s, p(4), &attested, at).unwrap();
    let second = s.executions[&attested.approval.request_id].clone();
    save_execution(&second);

    // A device policy change commits while the derivation is pending.
    let m = mutation(
        &s,
        AccountCommand::SetPolicy {
            policy: SensitivePolicy {
                frozen: true,
                ..SensitivePolicy::default()
            },
        },
        4,
        at + 1,
    );
    account::apply(&mut s, p(4), &m, at + 1, p(7), &PlanId::Pro).unwrap();
    save(&s.account);
    let before = load(&s.account_id).unwrap();
    let snapshot = CERT.with_borrow(|c| c.get(s.account_id.as_slice()));
    let completed = completed(&request, &s);
    let mut mismatched = completed.clone();
    mismatched.request_id = attested.approval.request_id;
    assert_eq!(
        record_response(&s.account_id, request.approval.request_id, Ok(mismatched))
            .unwrap()
            .outcome,
        ExecutionOutcome::Unknown(Error::IntegrityFailed)
    );
    assert_eq!(load(&s.account_id).unwrap(), before);
    assert_eq!(
        record_response(
            &s.account_id,
            request.approval.request_id,
            Ok(completed.clone())
        ),
        Ok(completed.clone())
    );
    let mut expected = before;
    expected
        .execution_expirations
        .insert(request.approval.request_id, Some(first.retention()));
    assert_eq!(load(&s.account_id).unwrap(), expected);
    assert_eq!(
        load_execution(&s.account_id, &attested.approval.request_id),
        Some(second.clone())
    );
    assert_eq!(
        CERT.with_borrow(|c| c.get(s.account_id.as_slice())),
        snapshot
    );
    // The attestation's receipt leaf is certified; the derivation has none.
    let receipt_key = execution_receipt_key(&s.account_id, attested.approval.request_id);
    assert_eq!(
        CERT.with_borrow(|c| c.get(&receipt_key)),
        Some(dmsg_runtime::cert_map::leaf_hash(&canonical(
            &execution::receipt(&second, NAMESPACE).unwrap()
        )))
    );
    assert_eq!(
        CERT.with_borrow(|c| c.get(&execution_receipt_key(
            &s.account_id,
            request.approval.request_id
        ))),
        None
    );
    assert_eq!(
        record_response(
            &s.account_id,
            request.approval.request_id,
            Err(Error::ExecutionUnknown)
        ),
        Ok(completed)
    );
    remove_execution_only(&s.account_id, &attested.approval.request_id);
    assert_eq!(CERT.with_borrow(|c| c.get(&receipt_key)), None);
    assert_eq!(
        record_response(
            &s.account_id,
            attested.approval.request_id,
            Err(Error::ExecutionUnknown)
        ),
        Err(Error::ResultExpired)
    );
    assert_eq!(
        crate::store::unlock_secret(&config(), &s.account_id, &Hash::new([4; 32])).unwrap(),
        digest(
            "dmsg/unlock-secret/v1",
            &(Hash::new([7; 32]), &s.account_id, Hash::new([4; 32]))
        )
    );
}

#[test]
fn transfer_authorizations_outlive_their_approval_and_renew() {
    use dmsg_types::handle::{HandleAction, HandleIntent, TRANSFER_AUTHORIZATION_MS};
    let mut s = fixture();
    let intent = |action, n: u8| HandleIntent {
        handle_canister: p(7),
        action,
        account_id: s.account_id,
        target_account: Some(AccountId([9; 12])),
        handle: format!("name{n}"),
        expected_version: 1,
        op_id: Hash::new([n; 32]),
        terms_digest: Hash::new([1; 32]),
    };
    let (transfer, register) = (
        intent(HandleAction::Transfer, 1),
        intent(HandleAction::Register, 2),
    );
    apply(
        &mut s,
        AccountCommand::AuthorizeHandle {
            intent: transfer.clone(),
        },
        1,
    )
    .unwrap();
    apply(
        &mut s,
        AccountCommand::AuthorizeHandle { intent: register },
        1,
    )
    .unwrap();
    let expires = |s: &AccountState, n: u8| s.handle_authorizations[&Hash::new([n; 32])].expires_at;
    assert_eq!(expires(&s, 1), 1 + TRANSFER_AUTHORIZATION_MS);
    assert_eq!(expires(&s, 2), 1 + MINUTE);
    // Authorizing the same side again starts its window over.
    apply(
        &mut s,
        AccountCommand::AuthorizeHandle { intent: transfer },
        5 * MINUTE,
    )
    .unwrap();
    assert_eq!(expires(&s, 1), 5 * MINUTE + TRANSFER_AUTHORIZATION_MS);
    assert!(!s.handle_authorizations.contains_key(&Hash::new([2; 32])));
}

#[test]
fn existing_handle_intent_can_be_reapproved_at_capacity() {
    let mut s = fixture();
    for n in 0..32 {
        let intent = dmsg_types::handle::HandleIntent {
            handle_canister: p(7),
            action: dmsg_types::handle::HandleAction::Register,
            account_id: s.account_id,
            target_account: None,
            handle: format!("user{n}"),
            expected_version: 0,
            op_id: Hash::new([n + 1; 32]),
            terms_digest: Hash::new([1; 32]),
        };
        apply(&mut s, AccountCommand::AuthorizeHandle { intent }, 1).unwrap();
    }
    let intent = s
        .handle_authorizations
        .values()
        .next()
        .unwrap()
        .intent
        .clone();
    apply(
        &mut s,
        AccountCommand::AuthorizeHandle {
            intent: intent.clone(),
        },
        1,
    )
    .unwrap();
    assert_eq!(s.handle_authorizations.len(), 32);
    let mut altered = intent;
    altered.terms_digest = Hash::new([2; 32]);
    let before = s.clone();
    assert_eq!(
        apply(
            &mut s,
            AccountCommand::AuthorizeHandle { intent: altered },
            1
        ),
        Err(Error::IdempotencyConflict)
    );
    assert_eq!(s, before);
}

#[test]
fn device_capability_changes_are_administrator_only_atomic_and_rekey_for_vault_access() {
    let mut s = fixture();
    committed(&mut s, 1);
    let device_id = Hash::new([1; 32]);
    let original = s.devices[&device_id].input.clone();
    // Other capabilities leave the root recipients, and the root, unchanged.
    let epoch = s.security_epoch;
    apply(
        &mut s,
        AccountCommand::SetDeviceCapabilities {
            device_id,
            capabilities: vec![Capability::RootManage, Capability::VaultUnlock],
        },
        2,
    )
    .unwrap();
    assert_eq!(s.security_epoch, epoch + 1);
    assert_eq!(s.vault_write_state, VaultWriteState::Ready);
    // Losing VaultUnlock drops the device from the recipients.
    let command = AccountCommand::SetDeviceCapabilities {
        device_id,
        capabilities: vec![Capability::RootManage, Capability::ContentSign],
    };
    let request = mutation(&s, command, 1, 3);
    let epoch = s.security_epoch;
    let receipt = account::apply(&mut s, p(1), &request, 3, p(7), &PlanId::Pro).unwrap();
    assert_eq!(s.security_epoch, epoch + 1);
    assert_eq!(s.vault_write_state, VaultWriteState::RekeyRequired);
    assert_eq!(
        s.devices[&device_id].input.signing_pub,
        original.signing_pub
    );
    assert_eq!(s.devices[&device_id].input.hpke_pub, original.hpke_pub);
    assert_eq!(
        account::apply(&mut s, p(1), &request, 3, p(7), &PlanId::Pro).unwrap(),
        receipt
    );
    let before = s.clone();
    assert!(
        apply(
            &mut s,
            AccountCommand::SetDeviceCapabilities {
                device_id,
                capabilities: vec![Capability::FormalApprove],
            },
            4
        )
        .is_err()
    );
    assert_eq!(s, before, "last administrator cannot lose RootManage");
    let mut denied = mutation(
        &s,
        AccountCommand::SetDeviceCapabilities {
            device_id,
            capabilities: original.capabilities,
        },
        1,
        4,
    );
    s.devices.get_mut(&device_id).unwrap().input.role = ControllerRole::Member;
    denied.expected_version = s.account_version;
    let before = s.clone();
    assert!(account::apply(&mut s, p(1), &denied, 4, p(7), &PlanId::Pro).is_err());
    assert_eq!(s, before);
}

/// Certified values are rebuilt from records at query time and checked against
/// leaf hashes that upgrades keep, so a changed encoding traps every query of
/// an existing leaf. These digests pin the encodings: changing one requires
/// recertifying every stored leaf, not just new code.
#[test]
#[allow(deprecated)]
fn certified_value_encodings_are_pinned() {
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let mut s = fixture();
    committed(&mut s, 1);
    // Pin the historical snapshot encoding including a legacy device with PaymentOffer.
    s.devices
        .get_mut(&Hash::new([1; 32]))
        .unwrap()
        .input
        .capabilities
        .push(Capability::PaymentOffer);
    let mut recovery_device = device(4, true);
    recovery_device.capabilities.push(Capability::PaymentOffer);
    s.pending_recovery = Some(PendingRecovery {
        request: RecoveryRequest {
            op_id: Hash::new([4; 32]),
            new_auth: p(1),
            device: recovery_device,
            expires_at: 10 * DAY,
        },
        execute_after: 3 * DAY,
    });
    s.principal_updated_at = Some(5);
    assert_eq!(
        hex(sha256(&canonical(&s.snapshot(NAMESPACE))).as_slice()),
        "79f84b8d778882c59562ce755f86e956b5ff94bc103809d700eca5491daee132"
    );
    let attestation = AuthorizedExecution {
        account_id: s.account_id,
        request_id: Hash::new([6; 32]),
        command_digest: Hash::new([7; 32]),
        record: ExecutionRecord::Attestation(Attestation {
            device_id: Hash::new([1; 32]),
            security_epoch: 2,
            approved_at: 3,
            expires_at: 4 + MINUTE,
            origin: "https://example.com".into(),
            to_be_signed_digest: Hash::new([8; 32]),
            public_key_fingerprint: Hash::new([9; 32]),
            signature_digest: Hash::new([10; 32]),
            artifact: SignedArtifact {
                cose_sign1: vec![1].into(),
                cose_key: vec![2].into(),
                pq_cose_key: None,
            },
            pq_to_be_signed_digest: None,
            pq_public_key_fingerprint: None,
            pq_signature_digest: None,
        }),
    };
    let receipt = execution::receipt(&attestation, NAMESPACE).unwrap();
    assert_eq!(
        hex(sha256(&canonical(&receipt)).as_slice()),
        "2422dd5aaa43efbdd11e4e22a8d7963171ecf63518c68fd0ef1481e03edf85ff"
    );
}

/// Enroll `input` with its own proof, approved by administrator 1.
fn add_device(s: &mut AccountState, input: DeviceInput, time: u64) -> Result<OperationReceipt> {
    let m = add_device_mutation(s, input, time);
    account::apply(s, p(1), &m, time, p(7), &PlanId::Pro)
}

fn add_device_mutation(s: &AccountState, input: DeviceInput, time: u64) -> AccountMutation {
    let request_id = digest("test", &(s.account_version, 1u8));
    let proof = SigningKey::from_bytes(&[input.device_id[0]; 32])
        .sign(
            digest(
                "dmsg/add-device/v1",
                &(
                    s.home_user,
                    &s.account_id,
                    &input,
                    s.account_version,
                    request_id,
                ),
            )
            .as_slice(),
        )
        .to_bytes()
        .into();
    mutation(
        s,
        AccountCommand::AddDevice {
            pq_public_key: None,
            device: input,
            proof,
        },
        1,
        time,
    )
}

#[test]
fn device_admission_obeys_each_plan_without_changing_existing_devices() {
    for (plan, limit) in [
        (PlanId::Free, 2),
        (PlanId::Plus, 3),
        (PlanId::Pro, 5),
        (PlanId::Max, 10),
    ] {
        let mut s = fixture();
        for n in 2..=limit {
            let m = add_device_mutation(&s, device(n, false), u64::from(n));
            let receipt = account::apply(&mut s, p(1), &m, u64::from(n), p(7), &plan).unwrap();
            // A committed enrollment still replays after downgrade and expiry.
            assert_eq!(
                account::apply(&mut s, p(1), &m, DAY, p(7), &PlanId::Free),
                Ok(receipt)
            );
        }
        let before = s.clone();
        let denied = add_device_mutation(&s, device(20, false), 20);
        assert_eq!(
            account::apply(&mut s, p(1), &denied, 20, p(7), &plan),
            Err(Error::QuotaExceeded)
        );
        assert_eq!(s, before);
        // Downgrade keeps every device and still permits security maintenance.
        assert_eq!(
            account::apply(&mut s, p(1), &denied, 20, p(7), &PlanId::Free),
            Err(Error::QuotaExceeded)
        );
        assert_eq!(s, before);
        let revoke = mutation(
            &s,
            AccountCommand::RevokeDevice {
                device_id: Hash::new([2; 32]),
            },
            1,
            21,
        );
        account::apply(&mut s, p(1), &revoke, 21, p(7), &PlanId::Free).unwrap();
        let replacement = add_device_mutation(&s, device(20, false), 22);
        account::apply(&mut s, p(1), &replacement, 22, p(7), &plan).unwrap();
        assert_eq!(
            s.devices
                .values()
                .filter(|d| d.revoked_at.is_none())
                .count(),
            usize::from(limit)
        );
    }
}

/// The successor `input` of device `predecessor`, approved by device `by`.
fn successor_mutation(
    s: &AccountState,
    input: DeviceInput,
    by: u8,
    predecessor: u8,
    time: u64,
) -> AccountMutation {
    let request_id = digest("test", &(s.account_version, by));
    let proof = SigningKey::from_bytes(&[input.device_id[0]; 32])
        .sign(
            successor_device_message(
                s.home_user,
                &s.account_id,
                &input,
                s.account_version,
                request_id,
                Hash::new([predecessor; 32]),
            )
            .as_slice(),
        )
        .to_bytes()
        .into();
    mutation(
        s,
        AccountCommand::AddSuccessor {
            pq_public_key: None,
            device: input,
            proof,
        },
        by,
        time,
    )
}

fn free(s: &mut AccountState, m: &AccountMutation, time: u64) -> Result<OperationReceipt> {
    account::apply(s, p(1), m, time, p(7), &PlanId::Free)
}

fn revoke(n: u8) -> AccountCommand {
    AccountCommand::RevokeDevice {
        device_id: Hash::new([n; 32]),
    }
}

#[test]
fn a_successor_joins_a_full_account_and_its_predecessor_only_hands_over() {
    let mut s = fixture();
    add_device(&mut s, device(2, true), 2).unwrap();
    let denied = add_device_mutation(&s, device(3, true), 3);
    assert_eq!(free(&mut s, &denied, 3), Err(Error::QuotaExceeded));
    // Only the device the proof names approves, and the successor holds
    // nothing the predecessor lacks.
    let wrong = successor_mutation(&s, device(3, true), 1, 2, 3);
    assert_eq!(free(&mut s, &wrong, 3), Err(Error::IntegrityFailed));
    let beyond = successor_mutation(&s, device(3, false), 2, 2, 3);
    assert_eq!(free(&mut s, &beyond, 3), Err(Error::Forbidden));
    let before = s.clone();
    let m = successor_mutation(&s, device(3, true), 2, 2, 4);
    let receipt = free(&mut s, &m, 4).unwrap();
    assert_eq!(
        s.successions,
        BTreeMap::from([(Hash::new([2; 32]), Hash::new([3; 32]))])
    );
    assert_eq!(
        s.devices[&Hash::new([3; 32])].added_by,
        Some(Hash::new([2; 32]))
    );
    assert_eq!(s.security_epoch, before.security_epoch + 1);
    assert_eq!(free(&mut s, &m, 5), Ok(receipt));
    // One succession at a time.
    let second = successor_mutation(&s, device(4, true), 1, 1, 5);
    assert_eq!(free(&mut s, &second, 5), Err(Error::Pending));

    // The predecessor approves the handover and nothing else; the
    // successor is not limited.
    let delay = AccountCommand::SetRecoveryDelay { delay_ms: 2 * DAY };
    assert_eq!(
        apply_as(&mut s, delay.clone(), 2, None, 6),
        Err(Error::Forbidden)
    );
    assert_eq!(
        apply_as(&mut s, revoke(1), 2, None, 6),
        Err(Error::Forbidden)
    );
    assert_eq!(
        apply_as(&mut s, set_key(1, Some(key_input(1, 31))), 2, None, 6),
        Err(Error::Forbidden)
    );
    let r = attest_request(&s, 2, statement(&s), 6);
    assert_eq!(attest(&mut s, p(1), &r, 6), Err(Error::Forbidden));
    apply_as(&mut s, set_key(3, Some(key_input(3, 33))), 2, None, 7).unwrap();
    let op_id = Hash::new([70; 32]);
    let reserve = AccountCommand::ReserveRoot {
        expected_generation: 0,
        op_id,
    };
    apply_as(&mut s, reserve, 2, None, 8).unwrap();
    let root = root_ref(&s, s.root_slot.as_ref().unwrap().generation);
    let commit = AccountCommand::CommitRoot {
        expected_generation: 0,
        op_id,
        root,
    };
    apply_as(&mut s, commit, 2, None, 9).unwrap();
    apply_as(&mut s, delay, 3, None, 10).unwrap();

    // Revoking the successor cancels; the account is full again.
    apply_as(&mut s, revoke(3), 2, None, 11).unwrap();
    assert!(s.successions.is_empty());
    let denied = add_device_mutation(&s, device(4, true), 12);
    assert_eq!(free(&mut s, &denied, 12), Err(Error::QuotaExceeded));
    // Revoking itself completes the next one.
    let m = successor_mutation(&s, device(4, true), 2, 2, 13);
    free(&mut s, &m, 13).unwrap();
    apply_as(&mut s, revoke(2), 2, None, 14).unwrap();
    assert!(s.successions.is_empty());
    assert!(s.devices[&Hash::new([2; 32])].revoked_at.is_some());
    // A completed recovery clears one in progress.
    let m = successor_mutation(&s, device(5, true), 1, 1, 15);
    free(&mut s, &m, 15).unwrap();
    recovered(&mut s, 6, 16);
    assert!(s.successions.is_empty());
}

#[test]
fn a_predecessor_unlocks_until_a_week_after_its_successor_joined() {
    let mut s = fixture();
    add_device(&mut s, device(2, true), 2).unwrap();
    let m = successor_mutation(&s, device(3, true), 2, 2, 10);
    free(&mut s, &m, 10).unwrap();
    let old = Hash::new([2; 32]);
    let end = 10 + SUCCESSION_UNLOCK_MS;
    account::unlockable(&s, &old, end - 1).unwrap();
    assert_eq!(
        account::unlockable(&s, &old, end),
        Err(Error::DeviceNotApproved)
    );
    account::unlockable(&s, &Hash::new([3; 32]), end + 30 * DAY).unwrap();
    account::unlockable(&s, &Hash::new([1; 32]), end + 30 * DAY).unwrap();
    assert_eq!(
        account::unlockable(&s, &Hash::new([9; 32]), 11),
        Err(Error::DeviceNotApproved)
    );
    // Cancelling the succession lifts the limit; revoking still locks.
    apply_as(&mut s, revoke(3), 2, None, 11).unwrap();
    account::unlockable(&s, &old, end).unwrap();
    assert_eq!(
        account::unlockable(&s, &Hash::new([3; 32]), 12),
        Err(Error::DeviceNotApproved)
    );
}

#[test]
fn revoked_devices_free_plan_slots_and_old_records_remain_bounded() {
    let mut s = fixture();
    for n in 2..=25 {
        let at = u64::from(n) * 2;
        let m = add_device_mutation(&s, device(n, false), at);
        account::apply(&mut s, p(1), &m, at, p(7), &PlanId::Free).unwrap();
        assert!(s.devices.len() <= MAX_DEVICES);
        let revoke = mutation(
            &s,
            AccountCommand::RevokeDevice {
                device_id: Hash::new([n; 32]),
            },
            1,
            at + 1,
        );
        account::apply(&mut s, p(1), &revoke, at + 1, p(7), &PlanId::Free).unwrap();
    }
    assert_eq!(s.devices.len(), MAX_DEVICES);
    assert!(!s.devices.contains_key(&Hash::new([2; 32])));
}

#[test]
fn only_a_change_of_root_recipients_requires_a_rekey() {
    let mut s = fixture();
    committed(&mut s, 1);
    // Logins are not recipients: binding or removing one keeps the root in use.
    let epoch = s.security_epoch;
    apply(
        &mut s,
        AccountCommand::BindAuth {
            principal: p(4),
            nonce: Hash::new([4; 32]),
        },
        3,
    )
    .unwrap();
    account::accept_binding(&mut s, p(4), Hash::new([4; 32]), 3).unwrap();
    apply(&mut s, AccountCommand::RemoveAuth { principal: p(4) }, 4).unwrap();
    assert_eq!(s.security_epoch, epoch + 2);
    assert_eq!(s.vault_write_state, VaultWriteState::Ready);
    // A device without VaultUnlock never holds the root.
    add_device(&mut s, device(2, false), 5).unwrap();
    let removed = AccountCommand::RevokeDevice {
        device_id: Hash::new([2; 32]),
    };
    apply(&mut s, removed, 6).unwrap();
    assert_eq!(s.vault_write_state, VaultWriteState::Ready);
    // A device holding VaultUnlock must receive the next root, and losing it rekeys again.
    let vault = DeviceInput {
        capabilities: vec![Capability::ContentSign, Capability::VaultUnlock],
        ..device(3, false)
    };
    add_device(&mut s, vault, 7).unwrap();
    assert_eq!(s.vault_write_state, VaultWriteState::RekeyRequired);
    committed(&mut s, 8);
    assert_eq!(s.vault_write_state, VaultWriteState::Ready);
    let revoked = AccountCommand::RevokeDevice {
        device_id: Hash::new([3; 32]),
    };
    apply(&mut s, revoked, 10).unwrap();
    assert_eq!(s.vault_write_state, VaultWriteState::RekeyRequired);

    // The initial and the recovered device must be able to hold the root.
    let mut keyless = device(1, true);
    keyless
        .capabilities
        .retain(|c| *c != Capability::VaultUnlock);
    let create = CreateAccount {
        device: keyless.clone(),
        op_id: Hash::new([9; 32]),
        expires_at: MINUTE,
        proof: Default::default(),
        admission: None,
        root_op_id: None,
    };
    assert!(account::create(p(5), p(6), AccountId([7; 12]), p(1), &create, 1).is_err());
    let request = RecoveryRequest {
        op_id: Hash::new([4; 32]),
        new_auth: p(1),
        device: keyless,
        expires_at: 10 * DAY,
    };
    let before = s.clone();
    assert!(recovery::begin_recovery(&mut s, p(1), &request, &[], 11).is_err());
    assert_eq!(s, before);
}

#[test]
fn unsent_dispatch_preserves_prior_uncertainty_and_concurrent_completion() {
    let mut s = fixture();
    committed(&mut s, 1);
    recovered(&mut s, 4, 10 * DAY);
    let at = 14 * DAY;
    let request = derive_request(&s, 4, 1, at);
    let execution = derive(&mut s, p(4), &request, at).unwrap();
    let ExecutionRecord::Derivation { result, .. } = &execution.record else {
        panic!()
    };
    assert!(matches!(
        execution::rejected_dispatch_result(
            result.clone(),
            stable::CallFailure::NotExecuted.into()
        ),
        Err(Error::Unavailable(_))
    ));
    // Retrying uses the same grant and consumes no additional device/execution sequence.
    let before = s.clone();
    let retry = derive(&mut s, p(4), &request, at + 1).unwrap();
    assert_eq!(retry, execution);
    assert_eq!(s, before);
    for outcome in [
        ExecutionOutcome::Executing,
        ExecutionOutcome::Unknown(Error::ExecutionUnknown),
        ExecutionOutcome::Failed(Error::Forbidden),
        ExecutionOutcome::ResultExpired,
    ] {
        let current = ExecutionResult {
            outcome,
            ..result.clone()
        };
        assert_eq!(
            execution::rejected_dispatch_result(current.clone(), Error::QuotaExceeded),
            Ok(current)
        );
    }
    let current = completed(&request, &s);
    assert_eq!(
        execution::rejected_dispatch_result(current.clone(), Error::QuotaExceeded),
        Ok(current)
    );
}

fn principal_apply(
    s: &mut AccountState,
    principal: &mut Option<crate::principal::AgentPrincipal>,
    command: AccountCommand,
    time: u64,
) -> Result<OperationReceipt> {
    let m = mutation(s, command, 1, time);
    crate::principal::apply(s, principal, p(1), &m, time)
}

fn restricted() -> dmsg_types::agent::DelegationAuthority {
    dmsg_types::agent::DelegationAuthority::Restricted {
        scopes: vec!["message.draft".into()],
        audiences: vec!["https://dmsg.net".into()],
    }
}

/// A registration whose proof is signed by controller key `key` after the
/// approval's request ID is known.
fn register(
    s: &AccountState,
    generation: u32,
    key: u8,
    delegation: dmsg_types::agent::DelegationAuthority,
    time: u64,
) -> AccountMutation {
    let request_id = digest("test", &(s.account_version, 1u8));
    let command = AccountCommand::RegisterController {
        generation,
        public_key: sk(key).verifying_key().to_bytes().into(),
        name: Some(format!("dMsg signer #{generation}")),
        delegation: delegation.clone(),
        proof: sk(key)
            .sign(
                controller_pop_message(
                    s.home_user,
                    &s.account_id,
                    generation,
                    &delegation,
                    request_id,
                )
                .as_slice(),
            )
            .to_bytes()
            .into(),
    };
    let m = mutation(s, command, 1, time);
    assert_eq!(m.approval.request_id, request_id);
    m
}

#[test]
fn principal_changes_are_monotonic_bounded_and_epoch_neutral() {
    use dmsg_types::agent::*;
    let mut s = fixture();
    let mut principal = None;
    let enable = AccountCommand::EnablePrincipal {
        principal_type: PrincipalType::Person,
    };
    let epoch = s.security_epoch;
    let m = register(&s, 1, 20, restricted(), 10);
    assert_eq!(
        crate::principal::apply(&mut s, &mut principal, p(1), &m, 10),
        Err(Error::NotFound)
    );
    principal_apply(&mut s, &mut principal, enable.clone(), 10).unwrap();
    let state = principal.as_ref().unwrap().state.clone();
    assert_eq!((state.version, state.updated_at), (1, 10));
    assert_eq!(s.principal_updated_at, Some(10));
    assert_eq!(s.security_epoch, epoch);
    assert_eq!(
        principal_apply(&mut s, &mut principal, enable, 10),
        Err(Error::VersionConflict)
    );
    // Generations are allocated in order; the same millisecond still advances time.
    let m = register(&s, 2, 20, restricted(), 10);
    assert_eq!(
        crate::principal::apply(&mut s, &mut principal, p(1), &m, 10),
        Err(Error::VersionConflict)
    );
    // The proof must come from the registered key and bind this approval.
    let mut forged = register(&s, 1, 20, restricted(), 10);
    if let AccountCommand::RegisterController { proof, .. } = &mut forged.command {
        *proof = sk(21).sign(b"x").to_bytes().into();
    }
    forged.approval.signature = sk(1)
        .sign(
            approval_message(
                s.home_user,
                &s.account_id,
                "dmsg/account/v2",
                &(&forged.expected_version, &forged.command),
                &forged.approval,
            )
            .as_slice(),
        )
        .to_bytes()
        .into();
    let before = (s.clone(), principal.clone());
    assert_eq!(
        crate::principal::apply(&mut s, &mut principal, p(1), &forged, 10),
        Err(Error::IntegrityFailed)
    );
    assert_eq!((s.clone(), principal.clone()), before);
    let m = register(&s, 1, 20, restricted(), 10);
    let receipt = crate::principal::apply(&mut s, &mut principal, p(1), &m, 10).unwrap();
    let before = (s.clone(), principal.clone());
    assert_eq!(
        crate::principal::apply(&mut s, &mut principal, p(1), &m, 10),
        Ok(receipt)
    );
    assert_eq!((s.clone(), principal.clone()), before);
    let m = register(&s, 2, 21, restricted(), 10);
    crate::principal::apply(&mut s, &mut principal, p(1), &m, 10).unwrap();
    let state = &principal.as_ref().unwrap().state;
    assert_eq!(
        state
            .controllers
            .iter()
            .map(|c| c.valid_from)
            .collect::<Vec<_>>(),
        vec![11, 12]
    );
    assert_eq!((state.version, state.updated_at), (3, 12));
    // A key appears once.
    let m = register(&s, 3, 21, restricted(), 12);
    assert!(crate::principal::apply(&mut s, &mut principal, p(1), &m, 12).is_err());

    principal_apply(
        &mut s,
        &mut principal,
        AccountCommand::RetireController { generation: 1 },
        20,
    )
    .unwrap();
    assert_eq!(
        principal_apply(
            &mut s,
            &mut principal,
            AccountCommand::RetireController { generation: 1 },
            21
        ),
        Err(Error::VersionConflict)
    );
    let compromise = |invalid_from| AccountCommand::MarkControllerCompromised {
        generation: 1,
        invalid_from,
    };
    for invalid_from in [10, 21] {
        assert!(principal_apply(&mut s, &mut principal, compromise(invalid_from), 22).is_err());
    }
    principal_apply(&mut s, &mut principal, compromise(15), 22).unwrap();
    assert!(principal_apply(&mut s, &mut principal, compromise(16), 23).is_err());
    principal_apply(&mut s, &mut principal, compromise(11), 23).unwrap();
    // Compromising a current key retires it at the commit time.
    principal_apply(
        &mut s,
        &mut principal,
        AccountCommand::MarkControllerCompromised {
            generation: 2,
            invalid_from: 12,
        },
        30,
    )
    .unwrap();
    principal_apply(
        &mut s,
        &mut principal,
        AccountCommand::RenameController {
            generation: 1,
            name: None,
        },
        31,
    )
    .unwrap();
    let state = &principal.as_ref().unwrap().state;
    assert_eq!(
        (
            state.controllers[0].retired_at,
            state.controllers[0].invalid_from,
            state.controllers[0].name.clone()
        ),
        (Some(20), Some(11), None)
    );
    assert_eq!(
        (
            state.controllers[1].retired_at,
            state.controllers[1].invalid_from
        ),
        (Some(30), Some(12))
    );
    assert_eq!(s.principal_updated_at, Some(state.updated_at));
    assert_eq!(s.security_epoch, epoch);
    // The ordinary account path never applies principal commands.
    let m = register(&s, 3, 22, restricted(), 40);
    assert!(matches!(
        account::apply(&mut s, p(1), &m, 40, p(7), &PlanId::Pro),
        Err(Error::InvalidInput(_))
    ));
    // At most eight current controllers.
    for generation in 3..=10 {
        let m = register(&s, generation, generation as u8 + 30, restricted(), 40);
        crate::principal::apply(&mut s, &mut principal, p(1), &m, 40).unwrap();
    }
    let m = register(&s, 11, 60, restricted(), 40);
    assert_eq!(
        crate::principal::apply(&mut s, &mut principal, p(1), &m, 40),
        Err(Error::QuotaExceeded)
    );
}

#[test]
fn principal_document_budget_rejects_registration_before_commit_and_reserves_safety_changes() {
    use dmsg_types::agent::*;
    let mut s = fixture();
    let mut principal = None;
    principal_apply(
        &mut s,
        &mut principal,
        AccountCommand::EnablePrincipal {
            principal_type: PrincipalType::Person,
        },
        10,
    )
    .unwrap();
    let wide = DelegationAuthority::Restricted {
        scopes: (0..8).map(|i| format!("{i}{}", "s".repeat(63))).collect(),
        audiences: (0..4)
            .map(|i| format!("https://{i}{}", "a".repeat(247)))
            .collect(),
    };
    let mut rejected = false;
    for generation in 1..=MAX_CONTROLLER_RECORDS as u32 {
        if generation > 1 {
            principal_apply(
                &mut s,
                &mut principal,
                AccountCommand::RetireController {
                    generation: generation - 1,
                },
                10,
            )
            .unwrap();
        }
        let m = register(&s, generation, generation as u8 + 20, wide.clone(), 10);
        let before = (s.clone(), principal.clone());
        if crate::principal::apply(&mut s, &mut principal, p(1), &m, 10)
            == Err(Error::QuotaExceeded)
        {
            assert_eq!((s.clone(), principal.clone()), before);
            rejected = true;
            break;
        }
        assert_eq!(
            principal.as_ref().unwrap().state.controllers.len(),
            generation as usize
        );
    }
    assert!(rejected);
    let records = principal.as_ref().unwrap().state.controllers.clone();
    for c in records {
        principal_apply(
            &mut s,
            &mut principal,
            AccountCommand::MarkControllerCompromised {
                generation: c.generation,
                invalid_from: c.valid_from,
            },
            10,
        )
        .unwrap();
        principal_apply(
            &mut s,
            &mut principal,
            AccountCommand::RenameController {
                generation: c.generation,
                name: Some("\"".repeat(64)),
            },
            10,
        )
        .unwrap();
    }
    let config = DirectoryInit {
        environment: Environment::Local,
        issuer_namespace: NAMESPACE.into(),
        user_homes: vec![p(1)],
        principal_origin: "https://id.dmsg.test".into(),
        controller_source: "https://dmsg.test".into(),
        delegation_service: "https://api.dmsg.test".into(),
        profile_url_prefix: "https://dmsg.test/".into(),
        custom_domains: vec![],
        governance: p(9),
    };
    let document = dmsg_protocol::agent::render_principal_document(
        &config,
        &s.account_id,
        &principal.unwrap().state,
    )
    .unwrap();
    assert!(document.len() <= dmsg_protocol::agent::MAX_PRINCIPAL_DOCUMENT_BYTES);
}

#[test]
fn admission_tickets_bind_the_home_the_caller_and_a_short_deadline() {
    let issuer = sk(30);
    let key: Hash = issuer.verifying_key().to_bytes().into();
    let ticket = |home: Principal, caller: Principal, expires_at: u64| AdmissionTicket {
        expires_at,
        signature: issuer
            .sign(account_admission_message(home, caller, expires_at).as_slice())
            .to_bytes()
            .into(),
    };
    let check = |t: Option<&AdmissionTicket>, now: u64| {
        account::check_admission(Some(&key), p(5), p(1), t, now)
    };
    // Without a key any caller is admitted, with or without a ticket.
    assert_eq!(account::check_admission(None, p(5), p(1), None, 1), Ok(()));
    assert_eq!(check(Some(&ticket(p(5), p(1), MINUTE)), 1), Ok(()));
    assert_eq!(check(None, 1), Err(Error::Forbidden));
    // Another home's or another caller's ticket does not verify.
    assert_eq!(
        check(Some(&ticket(p(6), p(1), MINUTE)), 1),
        Err(Error::IntegrityFailed)
    );
    assert_eq!(
        check(Some(&ticket(p(5), p(2), MINUTE)), 1),
        Err(Error::IntegrityFailed)
    );
    // Expired tickets and deadlines past the ten-minute limit are refused.
    assert_eq!(
        check(Some(&ticket(p(5), p(1), MINUTE)), MINUTE),
        Err(Error::Expired)
    );
    assert_eq!(
        check(Some(&ticket(p(5), p(1), MAX_ADMISSION_TTL_MS + 2)), 1),
        Err(Error::Expired)
    );
}

#[test]
fn a_login_binds_only_by_accepting_a_live_approval() {
    let mut s = fixture();
    let nonce = Hash::new([4; 32]);
    let approve = |s: &mut AccountState, principal: Principal, nonce: Hash, at: u64| {
        apply(s, AccountCommand::BindAuth { principal, nonce }, at)
    };
    // The approval records the login without binding it or changing the epoch.
    let epoch = s.security_epoch;
    approve(&mut s, p(4), nonce, 10).unwrap();
    assert!(!s.auth_bindings.contains(&p(4)));
    assert_eq!(s.security_epoch, epoch);
    assert_eq!(s.pending_bindings.len(), 1);
    // Only the approved login with the approved nonce, before the deadline.
    let before = s.clone();
    assert_eq!(
        account::accept_binding(&mut s, p(3), nonce, 11),
        Err(Error::NotFound)
    );
    assert_eq!(
        account::accept_binding(&mut s, p(4), Hash::new([5; 32]), 11),
        Err(Error::NotFound)
    );
    assert_eq!(
        account::accept_binding(&mut s, p(4), nonce, 10 + BINDING_ACCEPT_MS),
        Err(Error::NotFound)
    );
    assert_eq!(s, before);
    let version = s.account_version;
    account::accept_binding(&mut s, p(4), nonce, 11).unwrap();
    assert!(s.auth_bindings.contains(&p(4)));
    assert_eq!(
        (s.security_epoch, s.account_version),
        (epoch + 1, version + 1)
    );
    assert!(s.pending_bindings.is_empty());

    // Approving the same login again replaces it; the account holds at most
    // MAX_PENDING_BINDINGS approvals.
    for n in 0..MAX_PENDING_BINDINGS as u8 {
        approve(&mut s, p(20 + n), nonce, 20).unwrap();
    }
    approve(&mut s, p(20), Hash::new([6; 32]), 21).unwrap();
    assert_eq!(s.pending_bindings.len(), MAX_PENDING_BINDINGS);
    assert_eq!(approve(&mut s, p(30), nonce, 22), Err(Error::QuotaExceeded));
    // Expired approvals free their slots.
    approve(&mut s, p(30), nonce, 21 + BINDING_ACCEPT_MS).unwrap();
    assert_eq!(s.pending_bindings.len(), 1);
    // Any security-epoch change withdraws every outstanding approval.
    apply(
        &mut s,
        AccountCommand::SetPolicy {
            policy: SensitivePolicy::default(),
        },
        30 + BINDING_ACCEPT_MS,
    )
    .unwrap();
    assert!(s.pending_bindings.is_empty());
    assert_eq!(
        account::accept_binding(&mut s, p(30), nonce, 31 + BINDING_ACCEPT_MS),
        Err(Error::NotFound)
    );
}

#[test]
fn accounts_keep_only_the_latest_operation_receipts() {
    let mut s = fixture();
    let mut receipts = vec![];
    for at in 1..=MAX_OPERATION_RECEIPTS as u64 + 4 {
        let policy = SensitivePolicy::default();
        receipts.push(apply(&mut s, AccountCommand::SetPolicy { policy }, at).unwrap());
    }
    assert_eq!(s.operations, receipts[4..]);
}

#[test]
fn home_totals_keep_the_latest_charged_months() {
    save_config(&Config {
        schema: STABLE_SCHEMA,
        init: test_init(),
        allocator: XidGenerator::new([1; 5]),
        allocator_namespace_digest: Hash::new([1; 32]),
        day: 0,
        created_today: 0,
        master_secret: None,
        execution_months: Vec::new(),
        cert_migration: CertMigration::Ready,
        store_pq_blobs: true,
    });
    let month = |at: u64| dmsg_protocol::billing::month_utc(at).unwrap();
    let row = |id: AccountId, at: u64| {
        crate::commerce::save(&crate::commerce::Month {
            usage: ExecutionUsage {
                account_id: id,
                month_utc: month(at),
                month_revision: 1,
                business_revision: 1,
                lease_revision: 1,
                weight_policy_version: 1,
                allowed_units: 100,
                charged_units: 0,
                valid_until_ms: at + MINUTE,
            },
            weights: ExecutionWeights {
                version: 1,
                ed25519: 2,
            },
            entitlement_digest: Hash::new([0; 32]),
        })
    };
    let (a, b) = (AccountId([1; 12]), AccountId([2; 12]));
    // Mid-January 2026; 30-day steps then land in thirteen distinct months.
    let start = 1_768_478_400_000;
    row(a, start);
    row(b, start);
    for id in [a, a, b] {
        crate::commerce::charge(&id, start).unwrap();
    }
    assert_eq!(
        config().execution_months,
        vec![ExecutionMonthStats {
            month_utc: 202601,
            accounts: 2,
            attestations: 3,
            charged_units: 6,
        }]
    );
    for k in 1..=EXECUTION_STATS_MONTHS as u64 {
        let at = start + k * 30 * DAY;
        row(a, at);
        crate::commerce::charge(&a, at).unwrap();
    }
    let months = config().execution_months;
    assert_eq!(months.len(), EXECUTION_STATS_MONTHS);
    assert_eq!(months[0].month_utc, 202701);
    assert_eq!(months[EXECUTION_STATS_MONTHS - 1].month_utc, 202602);
    assert!(
        months
            .iter()
            .all(|m| (m.accounts, m.attestations, m.charged_units) == (1, 1, 2))
    );
}

#[test]
fn principal_details_initialize_cas_and_preserve_controller_authority() {
    save_config(&Config {
        schema: STABLE_SCHEMA,
        init: test_init(),
        allocator: XidGenerator::new([1; 5]),
        allocator_namespace_digest: Hash::new([1; 32]),
        day: 0,
        created_today: 0,
        master_secret: None,
        execution_months: vec![],
        cert_migration: CertMigration::Ready,
        store_pq_blobs: true,
    });
    let mut s = fixture();
    let mut principal = None;
    let mut document = serde_json::json!({
        "id": format!("https://id.dmsg.test/{}", s.account_id),
        "protocol": "agent-delegation/1.0", "type": "person", "updated_at": 0,
        "name": "Panda", "description": "Public details", "controllers": [],
        "links": [{"name":"Home","url":"https://example.test/","rel":"related"}],
        "extra": {"dmsg.link_images":{"https://example.test/":"https://example.test/logo.png"}}
    });
    let command = |doc: &serde_json::Value| AccountCommand::UpdatePrincipal {
        document: serde_json::to_vec(doc).unwrap().into(),
    };
    let epoch = s.security_epoch;
    principal_apply(&mut s, &mut principal, command(&document), 10).unwrap();
    assert_eq!(principal.as_ref().unwrap().state.version, 1);
    assert_eq!(s.security_epoch, epoch);
    assert_eq!(s.principal_updated_at, Some(10));
    assert_eq!(
        principal_apply(&mut s, &mut principal, command(&document), 11),
        Err(Error::VersionConflict)
    );
    let registration = register(&s, 1, 9, restricted(), 12);
    crate::principal::apply(&mut s, &mut principal, p(1), &registration, 12).unwrap();
    let controllers = principal.as_ref().unwrap().state.controllers.clone();
    document["updated_at"] = 12.into();
    document["name"] = "New name".into();
    // A stale/empty authority projection in the form cannot remove controllers.
    principal_apply(&mut s, &mut principal, command(&document), 13).unwrap();
    assert_eq!(principal.as_ref().unwrap().state.controllers, controllers);
    let stored: serde_json::Value =
        serde_json::from_slice(&principal.as_ref().unwrap().state.metadata).unwrap();
    assert_eq!(stored["name"], "New name");
    assert_eq!(stored["extra"], document["extra"]);
    assert!(stored.get("controllers").is_none());
    document["updated_at"] = 13.into();
    document["id"] = "https://impostor.test/account".into();
    let before = principal.clone();
    assert!(principal_apply(&mut s, &mut principal, command(&document), 14).is_err());
    assert_eq!(principal, before);
}

/// Approval key `k`: a P-256 key, apart from every device's Ed25519 key.
fn hw(k: u8) -> p256::ecdsa::SigningKey {
    p256::ecdsa::SigningKey::from_slice(&[k; 32]).unwrap()
}

fn hw_public(k: u8) -> serde_bytes::ByteBuf {
    hw(k)
        .verifying_key()
        .to_sec1_point(true)
        .as_bytes()
        .to_vec()
        .into()
}

fn hw_sign(k: u8, message: Hash) -> P256Signature {
    use p256::ecdsa::signature::Signer;
    let signature: p256::ecdsa::Signature = hw(k).sign(message.as_slice());
    P256Signature::new(signature.normalize_s().to_bytes().into())
}

/// Key `k` as registered for the fixture's device `n`, with its proof of
/// possession.
fn key_input(n: u8, k: u8) -> ApprovalKeyInput {
    let public_key = hw_public(k);
    ApprovalKeyInput {
        proof: hw_sign(
            k,
            dmsg_protocol::approval_key_message(
                p(5),
                &AccountId([8; 12]),
                Hash::new([n; 32]),
                &public_key,
            ),
        ),
        public_key,
    }
}

/// Key `k`'s proof for an approval of `payload` under `domain`.
fn prove<T: serde::Serialize>(
    s: &AccountState,
    approval: &mut Approval,
    domain: &str,
    payload: &T,
    k: u8,
) {
    let message = approval_message(s.home_user, &s.account_id, domain, payload, approval);
    let key_id = dmsg_protocol::approval_key_id(&hw_public(k)).unwrap();
    approval.hardware = Some(HardwareProof {
        key_id,
        signature: hw_sign(k, dmsg_protocol::hardware_message(message, key_id)),
    });
}

/// Apply `command` approved by device `n`, with key `k`'s proof if any.
fn apply_as(
    s: &mut AccountState,
    command: AccountCommand,
    n: u8,
    k: Option<u8>,
    time: u64,
) -> Result<OperationReceipt> {
    let mut m = mutation(s, command, n, time);
    if let Some(k) = k {
        let payload = (&m.expected_version, &m.command);
        let mut approval = m.approval.clone();
        prove(s, &mut approval, "dmsg/account/v2", &payload, k);
        m.approval = approval;
    }
    account::apply(s, p(1), &m, time, p(7), &PlanId::Pro)
}

fn set_key(n: u8, key: Option<ApprovalKeyInput>) -> AccountCommand {
    AccountCommand::SetApprovalKey {
        device_id: Hash::new([n; 32]),
        key,
    }
}

fn hardware_policy(purposes: &[HardwarePurpose]) -> AccountCommand {
    AccountCommand::SetHardwarePolicy {
        purposes: purposes.to_vec(),
    }
}

#[test]
fn approval_keys_guard_account_control_once_the_account_requires_them() {
    let mut s = fixture();
    add_device(&mut s, device(2, true), 2).unwrap();
    add_device(&mut s, device(3, false), 3).unwrap();
    // Possession is proven for this device by this key.
    let mut stolen = key_input(2, 31);
    assert_eq!(
        apply_as(&mut s, set_key(1, Some(stolen.clone())), 1, None, 4),
        Err(Error::IntegrityFailed)
    );
    stolen.public_key = hw_public(32);
    assert_eq!(
        apply_as(&mut s, set_key(2, Some(stolen)), 1, None, 4),
        Err(Error::IntegrityFailed)
    );
    // While the policy is off, the device's Ed25519 approval registers it.
    let epoch = s.security_epoch;
    apply_as(&mut s, set_key(1, Some(key_input(1, 31))), 1, None, 4).unwrap();
    assert_eq!(s.security_epoch, epoch + 1);
    let registered = &s.approval_keys[&Hash::new([1; 32])];
    assert_eq!(
        (registered.key_id, registered.registered_by),
        (
            dmsg_protocol::approval_key_id(&hw_public(31)).unwrap(),
            Hash::new([1; 32])
        )
    );
    // One key, one device.
    assert_eq!(
        apply_as(&mut s, set_key(2, Some(key_input(2, 31))), 1, None, 5),
        Err(Error::IdempotencyConflict)
    );
    // A member sets its own key, never another device's.
    apply_as(&mut s, set_key(3, Some(key_input(3, 33))), 3, None, 5).unwrap();
    assert_eq!(
        apply_as(&mut s, set_key(2, Some(key_input(2, 32))), 3, None, 6),
        Err(Error::Forbidden)
    );
    // Turning it on takes the approver's proof and the control purposes.
    assert_eq!(
        apply_as(&mut s, hardware_policy(&CONTROL_PURPOSES), 1, None, 6),
        Err(Error::Forbidden)
    );
    assert!(
        apply_as(
            &mut s,
            hardware_policy(&[HardwarePurpose::Payment]),
            1,
            Some(31),
            6
        )
        .is_err()
    );
    let epoch = s.security_epoch;
    apply_as(&mut s, hardware_policy(&CONTROL_PURPOSES), 1, Some(31), 6).unwrap();
    assert_eq!(
        (s.security_epoch, s.info(NAMESPACE).hardware_policy),
        (epoch + 1, CONTROL_PURPOSES.to_vec())
    );
    // Every control change now needs the approving device's own key.
    let delay = AccountCommand::SetRecoveryDelay { delay_ms: 2 * DAY };
    for (n, k) in [(1, None), (2, None), (1, Some(33)), (2, Some(31))] {
        assert_eq!(
            apply_as(&mut s, delay.clone(), n, k, 7),
            Err(Error::Forbidden)
        );
    }
    apply_as(&mut s, delay, 1, Some(31), 7).unwrap();
    // A proof for one change does not carry over to another.
    let mut m = mutation(&s, set_key(3, None), 1, 8);
    let mut approval = m.approval.clone();
    prove(
        &s,
        &mut approval,
        "dmsg/account/v2",
        &(&m.expected_version, &set_key(1, None)),
        31,
    );
    m.approval.hardware = approval.hardware;
    assert_eq!(
        account::apply(&mut s, p(1), &m, 8, p(7), &PlanId::Pro),
        Err(Error::IntegrityFailed)
    );
    // Root rotation is not protected.
    apply_as(
        &mut s,
        AccountCommand::ReserveRoot {
            expected_generation: 0,
            op_id: Hash::new([77; 32]),
        },
        1,
        None,
        8,
    )
    .unwrap();
    // A device without a key cannot give itself one; a device with one can.
    assert_eq!(
        apply_as(&mut s, set_key(2, Some(key_input(2, 32))), 2, None, 9),
        Err(Error::Forbidden)
    );
    apply_as(&mut s, set_key(2, Some(key_input(2, 32))), 1, Some(31), 9).unwrap();
    apply_as(
        &mut s,
        AccountCommand::SetRecoveryDelay { delay_ms: 3 * DAY },
        2,
        Some(32),
        10,
    )
    .unwrap();
    // Revoking a device retires its key.
    apply_as(
        &mut s,
        AccountCommand::RevokeDevice {
            device_id: Hash::new([3; 32]),
        },
        2,
        Some(32),
        11,
    )
    .unwrap();
    assert!(!s.approval_keys.contains_key(&Hash::new([3; 32])));
    // Turning it off is a control change too; afterwards none is needed,
    // but one sent is still checked.
    assert_eq!(
        apply_as(&mut s, hardware_policy(&[]), 1, None, 12),
        Err(Error::Forbidden)
    );
    apply_as(&mut s, hardware_policy(&[]), 1, Some(31), 12).unwrap();
    apply_as(
        &mut s,
        AccountCommand::SetRecoveryDelay { delay_ms: DAY },
        2,
        None,
        13,
    )
    .unwrap();
    assert_eq!(
        apply_as(
            &mut s,
            AccountCommand::SetRecoveryDelay { delay_ms: 2 * DAY },
            2,
            Some(31),
            14
        ),
        Err(Error::Forbidden)
    );
    // Retiring a key that is not there.
    apply_as(&mut s, set_key(2, None), 2, None, 15).unwrap();
    assert_eq!(
        apply_as(&mut s, set_key(2, None), 2, None, 16),
        Err(Error::NotFound)
    );
}

#[test]
fn optional_purposes_protect_attestations_and_recovery_resets_the_policy() {
    let mut s = fixture();
    apply_as(&mut s, set_key(1, Some(key_input(1, 31))), 1, None, 2).unwrap();
    let mut purposes = CONTROL_PURPOSES.to_vec();
    purposes.push(HardwarePurpose::Attestation);
    apply_as(&mut s, hardware_policy(&purposes), 1, Some(31), 3).unwrap();
    let r = attest_request(&s, 1, statement(&s), 4);
    assert_eq!(attest(&mut s, p(1), &r, 4), Err(Error::Forbidden));
    let mut r = attest_request(&s, 1, statement(&s), 4);
    let command = attest_approval_command(&r.statement, &r.origin, &r.signature);
    let mut approval = r.approval.clone();
    prove(&s, &mut approval, ATTEST_APPROVAL_DOMAIN, &command, 31);
    r.approval = approval;
    attest(&mut s, p(1), &r, 4).unwrap();
    // Recovery replaces the devices and their keys, and the policy goes.
    let epoch = s.security_epoch;
    recovered(&mut s, 4, 5);
    assert!(s.security_epoch > epoch);
    assert!(s.approval_keys.is_empty() && s.hardware_policy.is_empty());
    let now = s.completed_recovery.as_ref().map(|_| 4 * DAY).unwrap();
    let mut m = mutation(
        &s,
        AccountCommand::SetRecoveryDelay { delay_ms: DAY },
        4,
        now,
    );
    m.approval.request_id = Hash::new([78; 32]);
    m.approval.signature = sk(4)
        .sign(
            approval_message(
                s.home_user,
                &s.account_id,
                "dmsg/account/v2",
                &(&m.expected_version, &m.command),
                &m.approval,
            )
            .as_slice(),
        )
        .to_bytes()
        .into();
    account::apply(&mut s, p(4), &m, now, p(7), &PlanId::Pro).unwrap();
}

#[test]
fn new_accounts_cannot_recover_without_an_authorized_opt_in() {
    let mut s = fresh_fixture();
    assert_eq!(s.recovery_enabled, Some(false));
    assert_eq!(s.snapshot(NAMESPACE).schema, 5);
    let root = committed(&mut s, 2);
    assert_eq!(root.recovery_enabled, Some(false));
    let request = RecoveryRequest {
        op_id: Hash::new([70; 32]),
        new_auth: p(1),
        device: device(4, true),
        expires_at: 10 * DAY,
    };
    let proof = sk(4)
        .sign(recovery_device_message(s.home_user, &s.account_id, &request).as_slice())
        .to_bytes();
    let before = s.clone();
    assert_eq!(
        recovery::begin_recovery(&mut s, p(1), &request, &proof, 3),
        Err(Error::Forbidden)
    );
    assert_eq!(
        recovery::complete_recovery(&mut s, p(1), request.op_id, 4 * DAY),
        Err(Error::Forbidden)
    );
    let derive_input = derive_request(&s, 1, root.generation, 4);
    assert_eq!(
        derive(&mut s, p(1), &derive_input, 4),
        Err(Error::Forbidden)
    );
    assert_eq!(s, before);
    let command = AccountCommand::SetRecoveryPolicy {
        enabled: true,
        delay_ms: DAY,
    };
    let mut unsigned = mutation(&s, command.clone(), 1, 5);
    unsigned.approval.signature = Default::default();
    assert!(account::apply(&mut s, p(1), &unsigned, 5, p(7), &PlanId::Pro).is_err());
    assert_eq!(s, before);
    apply(&mut s, command, 5).unwrap();
    assert_eq!(s.vault_write_state, VaultWriteState::RekeyRequired);
    // A policy opt-in alone cannot offer recovery until its envelope commits.
    assert_eq!(
        recovery::begin_recovery(&mut s, p(1), &request, &proof, 6),
        Err(Error::RekeyRequired)
    );
    committed(&mut s, 6);
    recovery::begin_recovery(&mut s, p(1), &request, &proof, 7).unwrap();
    recovery::complete_recovery(&mut s, p(1), request.op_id, DAY + 7).unwrap();
    assert_eq!(s.devices.len(), 1);
    assert!(s.devices.contains_key(&Hash::new([4; 32])));
}

#[test]
fn disabling_recovery_cancels_takeover_and_requires_a_root_without_recovery() {
    let mut s = fixture();
    committed(&mut s, 1);
    let request = RecoveryRequest {
        op_id: Hash::new([71; 32]),
        new_auth: p(1),
        device: device(4, true),
        expires_at: 10 * DAY,
    };
    let proof = sk(4)
        .sign(recovery_device_message(s.home_user, &s.account_id, &request).as_slice())
        .to_bytes();
    recovery::begin_recovery(&mut s, p(1), &request, &proof, 2).unwrap();
    apply(
        &mut s,
        AccountCommand::SetRecoveryPolicy {
            enabled: false,
            delay_ms: 3 * DAY,
        },
        3,
    )
    .unwrap();
    assert!(s.pending_recovery.is_none());
    assert_eq!(s.snapshot(NAMESPACE).recovery_enabled, Some(false));
    assert_eq!(s.vault_write_state, VaultWriteState::RekeyRequired);
    assert_eq!(
        recovery::complete_recovery(&mut s, p(1), request.op_id, 4 * DAY),
        Err(Error::Forbidden)
    );
    let op_id = Hash::new([72; 32]);
    apply(
        &mut s,
        AccountCommand::ReserveRoot {
            expected_generation: 1,
            op_id,
        },
        4,
    )
    .unwrap();
    let generation = s.root_slot.as_ref().unwrap().generation;
    let mut root = root_ref(&s, generation);
    root.recovery_enabled = Some(true);
    root.recipients_digest = root_recipients_digest_v2(&s.root_recipients(), generation, true);
    root.bundle_digest = root_bundle_digest(root.recipients_digest, root.body_digest);
    let command = |root| AccountCommand::CommitRoot {
        expected_generation: 1,
        op_id,
        root,
    };
    assert_eq!(
        apply(&mut s, command(root.clone()), 5),
        Err(Error::IntegrityFailed)
    );
    root.suite = "dmsg-root-v2".into();
    root.recovery_enabled = None;
    root.recipients_digest = root_recipients_digest(&s.root_recipients(), generation);
    root.bundle_digest = root_bundle_digest(root.recipients_digest, root.body_digest);
    assert_eq!(apply(&mut s, command(root), 5), Err(Error::IntegrityFailed));
    let valid = root_ref(&s, generation);
    apply(&mut s, command(valid), 5).unwrap();
    assert_eq!(s.vault_write_state, VaultWriteState::Ready);
    assert_eq!(
        s.current_root.as_ref().unwrap().recovery_enabled,
        Some(false)
    );
}

#[test]
fn a_policy_change_waits_for_already_authorized_derivations() {
    let mut s = fixture();
    let pending = Hash::new([73; 32]);
    s.execution_expirations.insert(pending, None);
    let change = AccountCommand::SetRecoveryPolicy {
        enabled: false,
        delay_ms: DAY,
    };
    let before = s.clone();
    assert_eq!(apply(&mut s, change.clone(), 2), Err(Error::Pending));
    assert_eq!(s, before);
    s.execution_expirations.insert(pending, Some(DAY));
    apply(&mut s, change, 3).unwrap();
    assert_eq!(s.recovery_enabled, Some(false));
}

#[test]
fn create_account_optional_root_op_id_pre_reserves_generation_one() {
    let make_input = |root_op_id: Option<OpId>| CreateAccount {
        device: device(1, true),
        op_id: Hash::new([9; 32]),
        expires_at: MINUTE,
        proof: sk(1)
            .sign(
                digest(
                    "dmsg/create-account/v1",
                    &(p(5), p(1), device(1, true), Hash::new([9; 32]), MINUTE),
                )
                .as_slice(),
            )
            .to_bytes()
            .into(),
        admission: None,
        root_op_id,
    };

    // 1. Omitted root_op_id keeps legacy behavior (no slot, next_root_generation = 1).
    let legacy =
        account::create(p(5), p(6), AccountId([8; 12]), p(1), &make_input(None), 10).unwrap();
    assert!(legacy.root_slot.is_none());
    assert_eq!(legacy.next_root_generation, 1);
    assert_eq!(legacy.account_version, 0);

    // 2. All-zero root_op_id is rejected before writing state.
    assert!(matches!(
        account::create(
            p(5),
            p(6),
            AccountId([8; 12]),
            p(1),
            &make_input(Some(Hash::new([0; 32]))),
            10,
        ),
        Err(Error::InvalidInput(_))
    ));

    // 3. Valid root_op_id pre-reserves generation 1 and allows direct CommitRoot.
    let root_op = Hash::new([88; 32]);
    let mut s = TestAccount {
        account: account::create(
            p(5),
            p(6),
            AccountId([8; 12]),
            p(1),
            &make_input(Some(root_op)),
            10,
        )
        .unwrap(),
        executions: BTreeMap::new(),
    };
    assert_eq!(s.account_version, 0);
    assert_eq!(s.next_root_generation, 2);
    assert_eq!(
        s.root_slot,
        Some(RootReservation {
            op_id: root_op,
            expected_generation: 0,
            generation: 1,
            security_epoch: 0,
            expires_at: 10 + 15 * MINUTE,
        })
    );
    let root = root_ref(&s, 1);
    let receipt = apply(
        &mut s,
        AccountCommand::CommitRoot {
            expected_generation: 0,
            op_id: root_op,
            root: root.clone(),
        },
        20,
    )
    .unwrap();
    assert_eq!(receipt.account_version, 1);
    assert_eq!(s.account_version, 1);
    assert_eq!(s.current_root, Some(root));
    assert!(s.root_slot.is_none());
    assert_eq!(s.vault_write_state, VaultWriteState::Ready);

    // 4. Expired pre-reserved slot cannot commit and can be replaced by ReserveRoot.
    let mut expired = TestAccount {
        account: account::create(
            p(5),
            p(6),
            AccountId([8; 12]),
            p(1),
            &make_input(Some(root_op)),
            10,
        )
        .unwrap(),
        executions: BTreeMap::new(),
    };
    let root_gen1 = root_ref(&expired, 1);
    assert_eq!(
        apply(
            &mut expired,
            AccountCommand::CommitRoot {
                expected_generation: 0,
                op_id: root_op,
                root: root_gen1,
            },
            10 + 15 * MINUTE,
        ),
        Err(Error::Expired)
    );
    let replacement = Hash::new([89; 32]);
    apply(
        &mut expired,
        AccountCommand::ReserveRoot {
            expected_generation: 0,
            op_id: replacement,
        },
        10 + 15 * MINUTE,
    )
    .unwrap();
    assert_eq!(
        expired
            .root_slot
            .as_ref()
            .map(|slot| (slot.op_id, slot.generation)),
        Some((replacement, 2))
    );
    assert_eq!(expired.next_root_generation, 3);
}

#[test]
fn create_account_candid_compatible_with_and_without_root_op_id() {
    #[derive(candid::CandidType, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
    struct LegacyCreateAccount {
        device: DeviceInput,
        op_id: OpId,
        expires_at: u64,
        proof: Ed25519Signature,
        admission: Option<AdmissionTicket>,
    }

    let dev = device(1, true);
    let op_id = Hash::new([9; 32]);
    let proof: Ed25519Signature = sk(1)
        .sign(digest("dmsg/create-account/v1", &(p(5), p(1), &dev, op_id, MINUTE)).as_slice())
        .to_bytes()
        .into();

    // New client -> old canister (extra optional field ignored by Candid subtyping).
    let new_input = CreateAccount {
        device: dev.clone(),
        op_id,
        expires_at: MINUTE,
        proof,
        admission: None,
        root_op_id: Some(Hash::new([77; 32])),
    };
    let encoded_new = candid::encode_one(&new_input).unwrap();
    let decoded_old: LegacyCreateAccount = candid::decode_one(&encoded_new).unwrap();
    assert_eq!(decoded_old.device, dev);
    assert_eq!(decoded_old.op_id, op_id);
    assert_eq!(decoded_old.expires_at, MINUTE);
    assert_eq!(decoded_old.proof, proof);
    assert_eq!(decoded_old.admission, None);

    // Old client -> new canister (missing optional field decodes as None).
    let encoded_old = candid::encode_one(&decoded_old).unwrap();
    let decoded_new: CreateAccount = candid::decode_one(&encoded_old).unwrap();
    assert_eq!(decoded_new.root_op_id, None);
    assert_eq!(decoded_new.device, dev);
    assert_eq!(decoded_new.op_id, op_id);
    assert_eq!(decoded_new.proof, proof);
}

#[test]
#[allow(deprecated)]
fn deprecated_payment_offer_capability_cannot_be_granted_but_existing_devices_can_drop_it() {
    let mut bad_dev = device(1, true);
    bad_dev.capabilities.push(Capability::PaymentOffer);
    let create = CreateAccount {
        device: bad_dev.clone(),
        op_id: Hash::new([9; 32]),
        expires_at: MINUTE,
        proof: sk(1)
            .sign(
                digest(
                    "dmsg/create-account/v1",
                    &(p(5), p(1), &bad_dev, Hash::new([9; 32]), MINUTE),
                )
                .as_slice(),
            )
            .to_bytes()
            .into(),
        admission: None,
        root_op_id: None,
    };
    assert!(matches!(
        account::create(p(5), p(6), AccountId([8; 12]), p(1), &create, 1),
        Err(Error::InvalidInput(_))
    ));

    // A stored legacy device carrying PaymentOffer remains readable and can drop it.
    let mut s = fixture();
    let admin_id = Hash::new([1; 32]);
    s.account
        .devices
        .get_mut(&admin_id)
        .unwrap()
        .input
        .capabilities
        .push(Capability::PaymentOffer);
    let legacy_root = s.snapshot(NAMESPACE).devices_root;
    assert!(
        s.info(NAMESPACE).devices[&admin_id]
            .input
            .capabilities
            .contains(&Capability::PaymentOffer)
    );
    assert_eq!(s.snapshot(NAMESPACE).devices_root, legacy_root);

    // Re-granting PaymentOffer via SetDeviceCapabilities is rejected.
    let keep = apply(
        &mut s,
        AccountCommand::SetDeviceCapabilities {
            device_id: admin_id,
            capabilities: vec![
                Capability::RootManage,
                Capability::FormalApprove,
                Capability::VaultUnlock,
                Capability::PaymentOffer,
            ],
        },
        10,
    );
    assert!(matches!(keep, Err(Error::InvalidInput(_))));

    // Dropping PaymentOffer via SetDeviceCapabilities succeeds.
    apply(
        &mut s,
        AccountCommand::SetDeviceCapabilities {
            device_id: admin_id,
            capabilities: vec![
                Capability::RootManage,
                Capability::FormalApprove,
                Capability::VaultUnlock,
            ],
        },
        10,
    )
    .unwrap();
    assert!(
        !s.devices[&admin_id]
            .input
            .capabilities
            .contains(&Capability::PaymentOffer)
    );
}

#[test]
fn admission_tickets_block_replay_and_prune_expired_entries() {
    let key = Hash::new([41; 32]);
    let caller = p(41);
    assert!(!is_admission_consumed(&key, caller, 1_000));
    record_admission_consumed(&key, caller, 1_000, 500);
    assert!(is_admission_consumed(&key, caller, 1_000));
    // Distinct caller, expiry, or admission key remains distinct.
    assert!(!is_admission_consumed(&key, p(42), 1_000));
    assert!(!is_admission_consumed(&key, caller, 1_001));
    assert!(!is_admission_consumed(&Hash::new([42; 32]), caller, 1_000));
    // Recording a later ticket once the earlier deadline passes lazily prunes the expired entry.
    record_admission_consumed(&key, p(42), 2_000, 1_000);
    assert!(!is_admission_consumed(&key, caller, 1_000));
    assert!(is_admission_consumed(&key, p(42), 2_000));
}

#[test]
fn pq_key_rotation_and_cross_device_enrollment_require_device_control() {
    let mut s = fixture();
    let mut pq = crate::pqc::PqContext::default();
    let admin_id = Hash::new([1; 32]);
    let peer_id = Hash::new([2; 32]);
    add_device(&mut s, device(2, false), 10).unwrap();
    apply(&mut s, set_key(1, Some(key_input(1, 21))), 11).unwrap();
    apply_as(&mut s, hardware_policy(&CONTROL_PURPOSES), 1, Some(21), 12).unwrap();

    let run = |s: &mut AccountState,
               pq: &mut crate::pqc::PqContext,
               cmd: AccountCommand,
               hw_key: Option<u8>,
               t: u64| {
        let mut m = mutation(s, cmd, 1, t);
        if let Some(k) = hw_key {
            let payload = (&m.expected_version, &m.command);
            let mut approval = m.approval.clone();
            prove(s, &mut approval, "dmsg/account/v2", &payload, k);
            m.approval = approval;
        }
        account::apply_with_pq(s, pq, p(1), &m, t, p(7), &PlanId::Pro)
    };

    let xwing = |seed: u8| {
        let mut buf = vec![0u8; XWING_PUBLIC_LEN];
        buf[1184..1216].fill(seed.max(1));
        serde_bytes::ByteBuf::from(buf)
    };
    // First-time self X-Wing enrollment is exempt from hardware proof.
    run(
        &mut s,
        &mut pq,
        AccountCommand::SetDevicePqKey {
            device_id: admin_id,
            suite: XWING_SUITE.into(),
            public_key: xwing(1),
        },
        None,
        20,
    )
    .unwrap();
    // Rotating own existing X-Wing key requires DeviceControl hardware proof.
    let rotate_kem = AccountCommand::SetDevicePqKey {
        device_id: admin_id,
        suite: XWING_SUITE.into(),
        public_key: xwing(2),
    };
    assert_eq!(
        run(&mut s, &mut pq, rotate_kem.clone(), None, 21),
        Err(Error::Forbidden)
    );
    run(&mut s, &mut pq, rotate_kem, Some(21), 21).unwrap();
    // Setting another device's X-Wing key requires DeviceControl hardware proof.
    let set_peer_kem = AccountCommand::SetDevicePqKey {
        device_id: peer_id,
        suite: XWING_SUITE.into(),
        public_key: xwing(3),
    };
    assert_eq!(
        run(&mut s, &mut pq, set_peer_kem.clone(), None, 22),
        Err(Error::Forbidden)
    );
    run(&mut s, &mut pq, set_peer_kem, Some(21), 22).unwrap();

    let sig_cmd = |s: &AccountState, target: Hash, seed: u8| {
        let signer = cose2::ml_dsa::MlDsaSigner::from_seed(
            cose2::iana::AlgorithmML_DSA_65,
            &[seed; 32],
            None,
        )
        .unwrap();
        let pub_key = signer.public_key();
        let pop = signer
            .sign_deterministic(
                pq_signing_key_message(s.home_user, &s.account_id, target, MLDSA65_SUITE, &pub_key)
                    .as_slice(),
            )
            .unwrap();
        AccountCommand::SetDevicePqSigningKey {
            device_id: target,
            suite: MLDSA65_SUITE.into(),
            public_key: serde_bytes::ByteBuf::from(pub_key),
            proof: serde_bytes::ByteBuf::from(pop),
        }
    };
    // First-time self ML-DSA-65 enrollment is exempt.
    let first_self_sig = sig_cmd(&s, admin_id, 11);
    run(&mut s, &mut pq, first_self_sig, None, 23).unwrap();
    // Rotating own ML-DSA-65 key requires DeviceControl hardware proof.
    let rotate_self_sig = sig_cmd(&s, admin_id, 12);
    assert_eq!(
        run(&mut s, &mut pq, rotate_self_sig.clone(), None, 24),
        Err(Error::Forbidden)
    );
    run(&mut s, &mut pq, rotate_self_sig, Some(21), 24).unwrap();
    // Setting another device's ML-DSA-65 key requires DeviceControl hardware proof.
    let peer_sig = sig_cmd(&s, peer_id, 13);
    assert_eq!(
        run(&mut s, &mut pq, peer_sig.clone(), None, 25),
        Err(Error::Forbidden)
    );
    run(&mut s, &mut pq, peer_sig, Some(21), 25).unwrap();
}

#[test]
fn first_update_principal_requires_principal_control_under_hardware_policy() {
    save_config(&Config {
        schema: STABLE_SCHEMA,
        init: test_init(),
        allocator: XidGenerator::new([1; 5]),
        allocator_namespace_digest: Hash::new([1; 32]),
        day: 0,
        created_today: 0,
        master_secret: None,
        execution_months: vec![],
        cert_migration: CertMigration::Ready,
        store_pq_blobs: true,
    });
    let mut s = fixture();
    apply(&mut s, set_key(1, Some(key_input(1, 31))), 10).unwrap();
    apply_as(&mut s, hardware_policy(&CONTROL_PURPOSES), 1, Some(31), 11).unwrap();
    let mut principal = None;
    let mut doc = serde_json::json!({
        "id": format!("https://id.dmsg.test/{}", s.account_id),
        "protocol": "agent-delegation/1.0", "type": "person", "updated_at": 0,
        "name": "Panda", "description": "Initial", "controllers": [],
    });
    let run = |s: &mut AccountState,
               principal: &mut Option<crate::principal::AgentPrincipal>,
               doc: &serde_json::Value,
               hw_key: Option<u8>,
               t: u64| {
        let cmd = AccountCommand::UpdatePrincipal {
            document: serde_json::to_vec(doc).unwrap().into(),
        };
        let mut m = mutation(s, cmd, 1, t);
        if let Some(k) = hw_key {
            let payload = (&m.expected_version, &m.command);
            let mut approval = m.approval.clone();
            prove(s, &mut approval, "dmsg/account/v2", &payload, k);
            m.approval = approval;
        }
        crate::principal::apply(s, principal, p(1), &m, t)
    };
    assert_eq!(
        run(&mut s, &mut principal, &doc, None, 20),
        Err(Error::Forbidden)
    );
    run(&mut s, &mut principal, &doc, Some(31), 20).unwrap();
    doc["updated_at"] = 20.into();
    doc["name"] = "Updated".into();
    // Subsequent metadata-only updates stay exempt from hardware proof.
    run(&mut s, &mut principal, &doc, None, 21).unwrap();
}

#[test]
fn commerce_charge_handles_out_of_order_months_and_rejects_zero_weight() {
    save_config(&Config {
        schema: STABLE_SCHEMA,
        init: test_init(),
        allocator: XidGenerator::new([1; 5]),
        allocator_namespace_digest: Hash::new([1; 32]),
        day: 0,
        created_today: 0,
        master_secret: None,
        execution_months: Vec::new(),
        cert_migration: CertMigration::Ready,
        store_pq_blobs: true,
    });
    let id = AccountId([55; 12]);
    let feb = 1_771_070_400_000; // 2026-02-14
    let jan = 1_768_478_400_000; // 2026-01-15
    let seed = |at: u64, weight: u64| {
        crate::commerce::save(&crate::commerce::Month {
            usage: ExecutionUsage {
                account_id: id,
                month_utc: dmsg_protocol::billing::month_utc(at).unwrap(),
                month_revision: 1,
                business_revision: 1,
                lease_revision: 1,
                weight_policy_version: 1,
                allowed_units: 100,
                charged_units: 0,
                valid_until_ms: at + MINUTE,
            },
            weights: ExecutionWeights {
                version: 1,
                ed25519: weight,
            },
            entitlement_digest: Hash::new([0; 32]),
        });
    };
    seed(feb, 2);
    seed(jan, 3);
    crate::commerce::charge(&id, feb).unwrap();
    crate::commerce::charge(&id, jan).unwrap();
    crate::commerce::charge(&id, jan).unwrap();
    let months = config().execution_months;
    assert_eq!(months.len(), 2);
    assert_eq!(months[0].month_utc, 202602);
    assert_eq!(months[1].month_utc, 202601);
    assert_eq!(
        (
            months[1].accounts,
            months[1].attestations,
            months[1].charged_units
        ),
        (1, 2, 6)
    );

    let zero_id = AccountId([56; 12]);
    crate::commerce::save(&crate::commerce::Month {
        usage: ExecutionUsage {
            account_id: zero_id,
            month_utc: dmsg_protocol::billing::month_utc(feb).unwrap(),
            month_revision: 1,
            business_revision: 1,
            lease_revision: 1,
            weight_policy_version: 1,
            allowed_units: 100,
            charged_units: 0,
            valid_until_ms: feb + MINUTE,
        },
        weights: ExecutionWeights {
            version: 1,
            ed25519: 0,
        },
        entitlement_digest: Hash::new([0; 32]),
    });
    assert_eq!(
        crate::commerce::check_charge(&zero_id, feb),
        Err(Error::IntegrityFailed)
    );
    assert_eq!(
        crate::commerce::charge(&zero_id, feb),
        Err(Error::IntegrityFailed)
    );
}

#[test]
fn migrating_cert_map_preserves_root_across_interleaved_writes_and_deletes() {
    use dmsg_runtime::cert_map::leaf_hash;
    use ic_stable_structures::VectorMemory;

    let leaves = VectorMemory::default();
    let nodes = VectorMemory::default();
    let compact = [
        VectorMemory::default(),
        VectorMemory::default(),
        VectorMemory::default(),
    ];
    let reopen =
        || MigratingCertMap::new(compact[0].clone(), compact[1].clone(), compact[2].clone());
    let mut map = reopen();
    map.resume(CertMigration::Ready, leaves.clone(), nodes.clone());
    assert!(leaves.borrow().is_empty());
    map.resume(CertMigration::Legacy, leaves.clone(), nodes.clone());
    let mut expected = BTreeMap::new();
    for i in 0u32..50 {
        let h = leaf_hash(&i.to_be_bytes());
        let key = h[..12].to_vec();
        let val = leaf_hash(&format!("init-{i}").into_bytes());
        map.legacy_mut().set(key.clone(), val);
        expected.insert(key, val);
    }
    let initial_root = map.root_hash();

    // Page 1: copy 12 leaves into compact tree while staying in Migrating mode.
    let state = map.step_migration(12);
    let CertMigration::Migrating {
        cursor: Some(ref bound),
    } = state
    else {
        panic!("expected Migrating with cursor, got {state:?}");
    };
    assert_eq!(map.root_hash(), initial_root);

    // Interleave updates/inserts/deletes strictly below, equal to, and strictly above `bound`.
    let below_existing = expected.keys().next().unwrap().clone();
    let updated_below = leaf_hash(b"updated-below");
    assert!(map.set(below_existing.clone(), updated_below));
    expected.insert(below_existing, updated_below);

    let insert_below = vec![0u8; 12];
    let val_insert_below = leaf_hash(b"insert-below");
    assert!(map.set(insert_below.clone(), val_insert_below));
    expected.insert(insert_below, val_insert_below);

    let delete_at_cursor = bound.clone();
    assert!(map.delete(&delete_at_cursor));
    expected.remove(&delete_at_cursor);

    let above_existing = expected.keys().next_back().unwrap().clone();
    assert!(map.delete(&above_existing));
    expected.remove(&above_existing);

    let insert_above = [&b"pq/"[..], &[0xff; 12]].concat();
    let val_insert_above = leaf_hash(b"insert-above");
    assert!(map.set(insert_above.clone(), val_insert_above));
    expected.insert(insert_above, val_insert_above);

    // Also include a large (>15 B) leaf after cursor.
    let large_key = [&b"r/"[..], &[0xee; 12], &[0xaa; 32]].concat();
    let large_val = leaf_hash(b"large-receipt");
    assert!(map.set(large_key.clone(), large_val));
    expected.insert(large_key, large_val);

    let root_before_finish = map.root_hash();
    // Reopen both stable trees and resume from the persisted cursor.
    let persisted = map.mode().clone();
    map = reopen();
    map.resume(persisted, leaves.clone(), nodes.clone());

    let mut steps = 0;
    while map.step_migration(13) != CertMigration::Ready {
        steps += 1;
        assert!(steps < 10);
        assert_eq!(map.root_hash(), root_before_finish);
    }
    assert_eq!(*map.mode(), CertMigration::Ready);
    assert_eq!(map.root_hash(), root_before_finish);
    assert!(dmsg_runtime::cert_map::CertMap::new(leaves, nodes).is_empty());
    for (k, v) in &expected {
        assert_eq!(map.get(k), Some(*v));
    }
    assert_eq!(map.get(&delete_at_cursor), None);
    assert_eq!(map.get(&above_existing), None);
}

#[test]
fn recovery_derivation_enforces_min_cycles_window_cap_and_caller_fault_accounting() {
    let mut s = fresh_fixture();
    let _ = committed(&mut s, 2);
    apply(
        &mut s,
        AccountCommand::SetRecoveryPolicy {
            enabled: true,
            delay_ms: DAY,
        },
        3,
    )
    .unwrap();
    let root = committed(&mut s, 4);
    let req = RecoveryRequest {
        op_id: Hash::new([91; 32]),
        new_auth: p(1),
        device: device(4, true),
        expires_at: 10 * DAY,
    };
    let proof = sk(4)
        .sign(recovery_device_message(s.home_user, &s.account_id, &req).as_slice())
        .to_bytes();
    recovery::begin_recovery(&mut s, p(1), &req, &proof, 5).unwrap();
    let completed_at = DAY + 5;
    recovery::complete_recovery(&mut s, p(1), req.op_id, completed_at).unwrap();

    // Below 20B minimum max_cycles is rejected before committing a grant.
    let mut low = derive_request(&s, 4, root.generation, completed_at + 1);
    low.max_cycles = 1;
    low.approval.signature = sk(4)
        .sign(
            approval_message(
                s.home_user,
                &low.account_id,
                DERIVE_APPROVAL_DOMAIN,
                &derive_approval_command(&low),
                &low.approval,
            )
            .as_slice(),
        )
        .to_bytes()
        .into();
    assert_eq!(
        derive(&mut s, p(1), &low, completed_at + 1),
        Err(Error::QuotaExceeded)
    );

    // Caller-induced Failed(QuotaExceeded) retains both daily budget and recovery attempt.
    let r1 = derive_request(&s, 4, root.generation, completed_at + 1);
    let e1 = derive(&mut s, p(1), &r1, completed_at + 1).unwrap();
    let ExecutionRecord::Derivation { grant: g1, .. } = &e1.record else {
        panic!("derivation");
    };
    assert_eq!(s.budget.executions, 1);
    assert_eq!(s.completed_recovery.as_ref().unwrap().derivations, 1);
    execution::settle_budget(
        &mut s,
        g1,
        &ExecutionResult {
            request_id: g1.request_id,
            outcome: ExecutionOutcome::Failed(Error::QuotaExceeded),
            cycles_cost_upper_bound: 0,
            cycles_charged: 0,
        },
    );
    assert_eq!(s.budget.executions, 1);
    assert_eq!(s.completed_recovery.as_ref().unwrap().derivations, 1);

    // Transient Failed(Unavailable) with 0 charged refunds both daily budget and attempt.
    let r2 = derive_request(&s, 4, root.generation, completed_at + 2);
    let e2 = derive(&mut s, p(1), &r2, completed_at + 2).unwrap();
    let ExecutionRecord::Derivation { grant: g2, .. } = &e2.record else {
        panic!("derivation");
    };
    execution::settle_budget(
        &mut s,
        g2,
        &ExecutionResult {
            request_id: g2.request_id,
            outcome: ExecutionOutcome::Failed(Error::Unavailable("transient".into())),
            cycles_cost_upper_bound: 0,
            cycles_charged: 0,
        },
    );
    assert_eq!(s.budget.executions, 1);
    assert_eq!(s.completed_recovery.as_ref().unwrap().derivations, 1);

    // Hitting the 10-derivation cap per completed recovery returns QuotaExceeded.
    s.completed_recovery.as_mut().unwrap().derivations = 10;
    let capped = derive_request(&s, 4, root.generation, completed_at + 3);
    assert_eq!(
        derive(&mut s, p(1), &capped, completed_at + 3),
        Err(Error::QuotaExceeded)
    );

    // Past the 30-day window returns Expired even with attempts remaining.
    s.completed_recovery.as_mut().unwrap().derivations = 1;
    let late_at = completed_at + 30 * DAY;
    let late = derive_request(&s, 4, root.generation, late_at);
    assert_eq!(derive(&mut s, p(1), &late, late_at), Err(Error::Expired));
    s.completed_recovery.as_mut().unwrap().completed_at = None;
    assert_eq!(derive(&mut s, p(1), &late, late_at), Err(Error::Expired));

    // A delayed failure from an earlier takeover using the same device and
    // root generation must not refund an attempt in the current recovery.
    s.completed_recovery.as_mut().unwrap().completed_at = Some(late_at);
    let expired_g2 = ExecutionResult {
        request_id: g2.request_id,
        outcome: ExecutionOutcome::Failed(Error::Expired),
        cycles_cost_upper_bound: 0,
        cycles_charged: 0,
    };
    execution::settle_budget(&mut s, g2, &expired_g2);
    assert_eq!(s.completed_recovery.as_ref().unwrap().derivations, 1);

    // Legacy receipts (completed_at = None) use the original recovery device's
    // enrollment timestamp for refunds too, never refreshing on re-enrollment.
    let recovered_id = Hash::new([4; 32]);
    s.completed_recovery.as_mut().unwrap().completed_at = None;
    s.devices.get_mut(&recovered_id).unwrap().added_at = late_at;
    execution::settle_budget(&mut s, g2, &expired_g2);
    assert_eq!(s.completed_recovery.as_ref().unwrap().derivations, 1);

    s.devices.get_mut(&recovered_id).unwrap().added_at = completed_at;
    s.devices.get_mut(&recovered_id).unwrap().added_by = Some(Hash::new([5; 32]));
    let reenr = derive_request(&s, 4, root.generation, completed_at + 4);
    assert_eq!(
        derive(&mut s, p(1), &reenr, completed_at + 4),
        Err(Error::Forbidden)
    );
    execution::settle_budget(&mut s, g2, &expired_g2);
    assert_eq!(s.completed_recovery.as_ref().unwrap().derivations, 1);

    // A matching legacy grant approved at/after the original enrollment still refunds.
    s.devices.get_mut(&recovered_id).unwrap().added_by = None;
    execution::settle_budget(&mut s, g2, &expired_g2);
    assert_eq!(s.completed_recovery.as_ref().unwrap().derivations, 0);

    // Revoking the recovered device permanently clears its root_generation right.
    s.devices.insert(
        Hash::new([5; 32]),
        Device {
            input: device(5, true),
            added_at: completed_at + 5,
            added_by: Some(recovered_id),
            revoked_at: None,
            next_sequence: 0,
        },
    );
    let revoke_recovered = mutation(&s, revoke(4), 5, completed_at + 6);
    account::apply(
        &mut s,
        p(1),
        &revoke_recovered,
        completed_at + 6,
        p(7),
        &PlanId::Free,
    )
    .unwrap();
    assert_eq!(s.completed_recovery.as_ref().unwrap().root_generation, None);
}

#[test]
fn enroll_device_commits_login_binding_keys_and_admin_role_choice_after_version_bump() {
    let mut s = fresh_fixture();
    let _ = committed(&mut s, 2);
    let mut pq_ctx = crate::pqc::PqContext::default();

    // Joining device 2 signs only its identity, keys, pending login, and request_id.
    let raw_dev = device(2, true);
    let pq_pub = ByteBuf::from(vec![0x42; XWING_PUBLIC_LEN]);
    let pq_digest = pq_kem_key_digest(XWING_SUITE, &pq_pub);
    let hw_key = key_input(2, 2);
    let hw_id = approval_key_id(&hw_key.public_key).unwrap();
    let nonce = Hash::new([0x77; 32]);
    let pending_auth = PendingAuthBinding {
        principal: p(9),
        nonce,
    };
    let request_id = Hash::new([0x55; 32]);
    let pop = sk(2)
        .sign(
            device_enroll_message(
                s.home_user,
                &s.account_id,
                raw_dev.device_id,
                raw_dev.signing_pub,
                raw_dev.hpke_pub,
                Some(pq_digest),
                Some(hw_id),
                Some(&pending_auth),
                request_id,
            )
            .as_slice(),
        )
        .to_bytes()
        .into();

    // Concurrent account mutation bumps account_version before the admin approves.
    apply(
        &mut s,
        AccountCommand::SetRecoveryDelay { delay_ms: 2 * DAY },
        3,
    )
    .unwrap();

    // Admin overrides role to Member + [ContentSign, VaultUnlock] without re-signing on device 2.
    let chosen_device = DeviceInput {
        role: ControllerRole::Member,
        capabilities: vec![Capability::ContentSign, Capability::VaultUnlock],
        ..raw_dev
    };
    let cmd = AccountCommand::EnrollDevice {
        device: chosen_device.clone(),
        proof: pop,
        pq_public_key: Some(pq_pub),
        approval_key: Some(hw_key),
        pending_auth: Some(pending_auth),
        replaces: None,
    };
    let mut m = mutation(&s, cmd, 1, 4);
    m.approval.request_id = request_id;
    m.approval.signature = sk(1)
        .sign(
            approval_message(
                s.home_user,
                &s.account_id,
                "dmsg/account/v2",
                &(&m.expected_version, &m.command),
                &m.approval,
            )
            .as_slice(),
        )
        .to_bytes()
        .into();

    account::apply_with_pq(&mut s, &mut pq_ctx, p(1), &m, 4, p(7), &PlanId::Free).unwrap();

    let enrolled = &s.devices[&chosen_device.device_id];
    assert_eq!(enrolled.input.role, ControllerRole::Member);
    assert_eq!(enrolled.input.capabilities, chosen_device.capabilities);
    assert!(pq_ctx.has_device_key(&chosen_device.device_id));
    assert_eq!(s.approval_keys[&chosen_device.device_id].key_id, hw_id);
    assert_eq!(s.vault_write_state, VaultWriteState::RekeyRequired);
    assert_eq!(s.pending_bindings.len(), 1);

    // Admin completes ReserveRoot + CommitRoot; pending login binding survives root rotation!
    let _ = committed(&mut s, 5);
    assert_eq!(s.vault_write_state, VaultWriteState::Ready);
    assert_eq!(s.pending_bindings.len(), 1);

    // Joining device accepts its login binding once root is ready.
    account::accept_binding(&mut s, p(9), nonce, 6).unwrap();
    assert!(s.auth_bindings.contains(&p(9)));
    assert!(s.pending_bindings.is_empty());
}

#[test]
fn enroll_device_replaces_other_device_atomically_or_starts_self_handover() {
    let mut s = fresh_fixture();
    let mut pq_ctx = crate::pqc::PqContext::default();

    // Enroll device 2 under Free plan (device limit = 2).
    let dev2 = device(2, false);
    let req2 = Hash::new([0x21; 32]);
    let pop2 = sk(2)
        .sign(
            device_enroll_message(
                s.home_user,
                &s.account_id,
                dev2.device_id,
                dev2.signing_pub,
                dev2.hpke_pub,
                None,
                None,
                None,
                req2,
            )
            .as_slice(),
        )
        .to_bytes()
        .into();
    let mut m2 = mutation(
        &s,
        AccountCommand::EnrollDevice {
            device: dev2.clone(),
            proof: pop2,
            pq_public_key: None,
            approval_key: None,
            pending_auth: None,
            replaces: None,
        },
        1,
        2,
    );
    m2.approval.request_id = req2;
    m2.approval.signature = sk(1)
        .sign(
            approval_message(
                s.home_user,
                &s.account_id,
                "dmsg/account/v2",
                &(&m2.expected_version, &m2.command),
                &m2.approval,
            )
            .as_slice(),
        )
        .to_bytes()
        .into();
    account::apply_with_pq(&mut s, &mut pq_ctx, p(1), &m2, 2, p(7), &PlanId::Free).unwrap();

    // Quota is now full (2/2 on Free). Device 3 without `replaces` hits QuotaExceeded.
    let dev3 = device(3, true);
    let req3 = Hash::new([0x31; 32]);
    let pop3 = sk(3)
        .sign(
            device_enroll_message(
                s.home_user,
                &s.account_id,
                dev3.device_id,
                dev3.signing_pub,
                dev3.hpke_pub,
                None,
                None,
                None,
                req3,
            )
            .as_slice(),
        )
        .to_bytes()
        .into();
    let mut m3_full = mutation(
        &s,
        AccountCommand::EnrollDevice {
            device: dev3.clone(),
            proof: pop3,
            pq_public_key: None,
            approval_key: None,
            pending_auth: None,
            replaces: None,
        },
        1,
        3,
    );
    m3_full.approval.request_id = req3;
    m3_full.approval.signature = sk(1)
        .sign(
            approval_message(
                s.home_user,
                &s.account_id,
                "dmsg/account/v2",
                &(&m3_full.expected_version, &m3_full.command),
                &m3_full.approval,
            )
            .as_slice(),
        )
        .to_bytes()
        .into();
    assert_eq!(
        account::apply_with_pq(&mut s, &mut pq_ctx, p(1), &m3_full, 3, p(7), &PlanId::Free),
        Err(Error::QuotaExceeded)
    );

    // Admin selects `replaces: Some(dev2)` using the SAME proof from device 3!
    assert!(!account::needs_plan_check(
        &s,
        &AccountMutation {
            command: AccountCommand::EnrollDevice {
                device: dev3.clone(),
                proof: pop3,
                pq_public_key: None,
                approval_key: None,
                pending_auth: None,
                replaces: Some(dev2.device_id),
            },
            ..m3_full.clone()
        }
    ));
    let mut m3_replace = mutation(
        &s,
        AccountCommand::EnrollDevice {
            device: dev3.clone(),
            proof: pop3,
            pq_public_key: None,
            approval_key: None,
            pending_auth: None,
            replaces: Some(dev2.device_id),
        },
        1,
        3,
    );
    m3_replace.approval.request_id = req3;
    m3_replace.approval.signature = sk(1)
        .sign(
            approval_message(
                s.home_user,
                &s.account_id,
                "dmsg/account/v2",
                &(&m3_replace.expected_version, &m3_replace.command),
                &m3_replace.approval,
            )
            .as_slice(),
        )
        .to_bytes()
        .into();
    account::apply_with_pq(
        &mut s,
        &mut pq_ctx,
        p(1),
        &m3_replace,
        3,
        p(7),
        &PlanId::Free,
    )
    .unwrap();
    assert_eq!(s.devices[&dev2.device_id].revoked_at, Some(3));
    assert!(s.devices[&dev3.device_id].revoked_at.is_none());
    assert_eq!(
        s.info("https://dmsg.test/u/").successions,
        Some(BTreeMap::new())
    );

    // Self-replacement (`replaces: Some(device 1)`) starts a quota-exempt handover.
    let dev4 = device(4, true);
    let req4 = Hash::new([0x41; 32]);
    let pop4 = sk(4)
        .sign(
            device_enroll_message(
                s.home_user,
                &s.account_id,
                dev4.device_id,
                dev4.signing_pub,
                dev4.hpke_pub,
                None,
                None,
                None,
                req4,
            )
            .as_slice(),
        )
        .to_bytes()
        .into();
    let mut m4 = mutation(
        &s,
        AccountCommand::EnrollDevice {
            device: dev4.clone(),
            proof: pop4,
            pq_public_key: None,
            approval_key: None,
            pending_auth: None,
            replaces: Some(Hash::new([1; 32])),
        },
        1,
        4,
    );
    m4.approval.request_id = req4;
    m4.approval.signature = sk(1)
        .sign(
            approval_message(
                s.home_user,
                &s.account_id,
                "dmsg/account/v2",
                &(&m4.expected_version, &m4.command),
                &m4.approval,
            )
            .as_slice(),
        )
        .to_bytes()
        .into();
    // Changing the proposed permissions cannot leave an incapable successor
    // and a predecessor restricted to handover operations.
    for (role, capabilities) in [
        (ControllerRole::Member, vec![Capability::VaultUnlock]),
        (ControllerRole::Administrator, vec![Capability::VaultUnlock]),
        (ControllerRole::Administrator, vec![Capability::RootManage]),
    ] {
        let mut invalid = m4.clone();
        let AccountCommand::EnrollDevice { device, .. } = &mut invalid.command else {
            unreachable!()
        };
        device.role = role;
        device.capabilities = capabilities;
        invalid.approval.signature = sk(1)
            .sign(
                approval_message(
                    s.home_user,
                    &s.account_id,
                    "dmsg/account/v2",
                    &(&invalid.expected_version, &invalid.command),
                    &invalid.approval,
                )
                .as_slice(),
            )
            .to_bytes()
            .into();
        assert_eq!(
            account::apply_with_pq(&mut s, &mut pq_ctx, p(1), &invalid, 4, p(7), &PlanId::Free),
            Err(Error::Forbidden)
        );
        assert!(s.successions.is_empty());
        assert!(!s.devices.contains_key(&dev4.device_id));
    }
    account::apply_with_pq(&mut s, &mut pq_ctx, p(1), &m4, 4, p(7), &PlanId::Free).unwrap();
    assert_eq!(
        s.info("https://dmsg.test/u/").successions.as_ref(),
        Some(&s.successions)
    );
    assert_eq!(
        s.successions.get(&Hash::new([1; 32])),
        Some(&dev4.device_id)
    );
}
