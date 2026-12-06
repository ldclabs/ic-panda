use super::*;
use dmsg_protocol::{approval_message, decode_canonical, digest};
use ed25519_dalek::{Signer, SigningKey};

#[path = "../../dmsg_types/tests/support/integration.rs"]
mod fixtures;

fn account() -> AccountState {
    let sk = SigningKey::from_bytes(&[7; 32]);
    let input = DeviceInput {
        device_id: Hash::new([7; 32]),
        signing_pub: sk.verifying_key().to_bytes().into(),
        hpke_pub: Hash::new([8; 32]),
        role: ControllerRole::Administrator,
        capabilities: vec![
            Capability::RootManage,
            Capability::FormalApprove,
            Capability::VaultUnlock,
        ],
    };
    let caller = fixtures::principal(9);
    let home = fixtures::principal(1);
    let op = Hash::new([1; 32]);
    let expiry = fixtures::NOW + MINUTE;
    let proof = sk.sign(
        digest(
            "dmsg/create-account/v1",
            &(home, caller, &input, op, expiry),
        )
        .as_slice(),
    );
    crate::account::create(
        home,
        fixtures::principal(2),
        AccountId([1; 12]),
        caller,
        &CreateAccount {
            device: input,
            op_id: op,
            expires_at: expiry,
            proof: proof.to_bytes().into(),
            admission: None,
            root_op_id: None,
        },
        fixtures::NOW,
    )
    .unwrap()
}

fn signed(account: &AccountState, request: &AuthenticationRequest) -> Approval {
    let mut approval = Approval {
        device_id: Hash::new([7; 32]),
        security_epoch: account.security_epoch,
        sequence: account.devices[&Hash::new([7; 32])].next_sequence,
        request_id: request.operation_id,
        expires_at: request.expires_at_ms,
        signature: Default::default(),
        hardware: None,
    };
    approval.signature = SigningKey::from_bytes(&[7; 32])
        .sign(
            approval_message(
                account.home_user,
                &account.account_id,
                AUTH_DOMAIN,
                request,
                &approval,
            )
            .as_slice(),
        )
        .to_bytes()
        .into();
    approval
}

fn result(account: &AccountState, request: AuthenticationRequest) -> ExternalBody {
    ExternalBody::Authentication(AuthenticationResult {
        version: 1,
        expires_at_ms: request.expires_at_ms,
        request,
        account_id: account.account_id,
        home_user: account.home_user,
        security_epoch: account.security_epoch,
        device_id: Hash::new([7; 32]),
        approved_at_ms: fixtures::NOW,
    })
}

const FORMAL: (Capability, Option<HardwarePurpose>) = AUTHENTICATION_NEEDS;

#[test]
fn device_approval_is_purpose_separated_and_rechecked_after_a_callback() {
    let mut account = account();
    let request = fixtures::authentication();
    let approval = signed(&account, &request);
    let caller = fixtures::principal(9);
    let at = fixtures::NOW;
    precheck(
        &account,
        caller,
        &approval,
        AUTH_DOMAIN,
        &request,
        FORMAL,
        at,
        None,
    )
    .unwrap();
    assert!(
        precheck(
            &account,
            caller,
            &approval,
            APPLICATION_DOMAIN,
            &request,
            FORMAL,
            at,
            None,
        )
        .is_err()
    );
    assert!(
        precheck(
            &account,
            caller,
            &approval,
            AUTH_DOMAIN,
            &request,
            FORMAL,
            approval.expires_at,
            None,
        )
        .is_err()
    );
    // An account that protects attestations needs the device's key here;
    // payments and multisig wallets fall under their own purposes.
    account.hardware_policy = vec![HardwarePurpose::Attestation];
    assert_eq!(
        precheck(
            &account,
            caller,
            &approval,
            AUTH_DOMAIN,
            &request,
            FORMAL,
            at,
            None,
        ),
        Err(Error::Forbidden)
    );
    account.hardware_policy.clear();
    assert_eq!(
        application_needs(&ApprovalPurpose::CashCheckout),
        (Capability::FormalApprove, Some(HardwarePurpose::Payment))
    );
    assert_eq!(
        application_needs(&ApprovalPurpose::WalletJoin),
        (Capability::WalletApprove, None)
    );
    account.sensitive_policy.frozen = true;
    assert_eq!(
        precheck(
            &account,
            caller,
            &approval,
            AUTH_DOMAIN,
            &request,
            FORMAL,
            at,
            None,
        ),
        Err(Error::Locked)
    );
    account.sensitive_policy.frozen = false;
    account.security_epoch += 1;
    assert_eq!(
        precheck(
            &account,
            caller,
            &approval,
            AUTH_DOMAIN,
            &request,
            FORMAL,
            at,
            None,
        ),
        Err(Error::PolicyStale)
    );
    account.security_epoch -= 1;
    account
        .devices
        .get_mut(&approval.device_id)
        .unwrap()
        .revoked_at = Some(at);
    assert_eq!(
        precheck(
            &account,
            caller,
            &approval,
            AUTH_DOMAIN,
            &request,
            FORMAL,
            at,
            None,
        ),
        Err(Error::DeviceNotApproved)
    );
}

#[test]
fn a_device_handing_over_approves_no_application_or_authentication() {
    let mut account = account();
    let request = fixtures::authentication();
    let approval = signed(&account, &request);
    account
        .successions
        .insert(Hash::new([7; 32]), Hash::new([8; 32]));
    for domain in [AUTH_DOMAIN, APPLICATION_DOMAIN] {
        assert_eq!(
            precheck(
                &account,
                fixtures::principal(9),
                &approval,
                domain,
                &request,
                FORMAL,
                fixtures::NOW,
                None,
            ),
            Err(Error::Forbidden)
        );
    }
}

#[test]
fn failed_quota_does_not_consume_sequence_and_replay_does_not_charge_again() {
    let mut account = account();
    let mut state = ExternalState::default();
    let request = fixtures::authentication();
    let approval = signed(&account, &request);
    let at = fixtures::NOW;
    let body = result(&account, request.clone());
    let fingerprint = digest(AUTH_DOMAIN, &(&request, &approval));
    state.hour = at / (60 * MINUTE);
    state.used = MAX_HOURLY_APPROVALS;
    let saved_account = account.clone();
    let saved_state = state.clone();
    assert_eq!(
        commit(
            &mut state,
            &mut account,
            &approval,
            fingerprint,
            body.clone(),
            at
        ),
        Err(Error::QuotaExceeded)
    );
    assert_eq!(saved_account, account);
    assert_eq!(saved_state, state);
    state.used = 0;
    precheck(
        &account,
        fixtures::principal(9),
        &approval,
        AUTH_DOMAIN,
        &request,
        FORMAL,
        at,
        None,
    )
    .unwrap();
    commit(
        &mut state,
        &mut account,
        &approval,
        fingerprint,
        body.clone(),
        at,
    )
    .unwrap();
    assert_eq!(state.used, 1);
    assert_eq!(account.devices[&approval.device_id].next_sequence, 1);
    assert_eq!(
        existing(
            &state,
            &account,
            fixtures::principal(9),
            approval.request_id,
            fingerprint,
            at
        ),
        Ok(Some(body))
    );
    assert_eq!(state.used, 1);
    assert!(
        existing(
            &state,
            &account,
            fixtures::principal(9),
            approval.request_id,
            Hash::new([99; 32]),
            at
        )
        .is_err()
    );
    assert!(
        existing(
            &state,
            &account,
            fixtures::principal(99),
            approval.request_id,
            fingerprint,
            at
        )
        .is_err()
    );
    assert!(
        existing(
            &state,
            &account,
            fixtures::principal(9),
            approval.request_id,
            fingerprint,
            approval.expires_at
        )
        .is_err()
    );
}

#[test]
fn authentication_is_independent_of_formal_execution_and_vault_state() {
    let account = account();
    let request = fixtures::authentication();
    let approval = signed(&account, &request);
    assert_eq!(account.vault_write_state, VaultWriteState::Uninitialized);
    let budget = account.budget.clone();
    let mut changed = account.clone();
    let mut state = ExternalState::default();
    precheck(
        &changed,
        fixtures::principal(9),
        &approval,
        AUTH_DOMAIN,
        &request,
        FORMAL,
        fixtures::NOW,
        None,
    )
    .unwrap();
    commit(
        &mut state,
        &mut changed,
        &approval,
        Hash::new([5; 32]),
        result(&account, request),
        fixtures::NOW,
    )
    .unwrap();
    assert_eq!(changed.budget, budget);
    assert!(changed.execution_expirations.is_empty());
    changed.sensitive_policy.frozen = true;
    assert_eq!(
        current_device(
            &changed,
            approval.device_id,
            approval.security_epoch,
            &FORMAL.0
        ),
        Err(Error::Locked)
    );
}

#[test]
fn stored_approval_preserves_exact_bytes_through_stable_encoding() {
    let mut account = account();
    let request = fixtures::authentication();
    let approval = signed(&account, &request);
    let mut state = ExternalState::default();
    let body = result(&account, request.clone());
    commit(
        &mut state,
        &mut account,
        &approval,
        Hash::new([5; 32]),
        body,
        fixtures::NOW,
    )
    .unwrap();
    let bytes = canonical(&state);
    let decoded: ExternalState = decode_canonical(&bytes).unwrap();
    assert_eq!(state, decoded);
}

#[test]
fn saved_authentication_leaves_follow_committed_and_pruned_records() {
    let mut account = account();
    let id = account.account_id;
    let mut state = ExternalState::default();
    let mut request = fixtures::authentication();
    for n in 1..=3u8 {
        request.operation_id = Hash::new([n; 32]);
        let approval = signed(&account, &request);
        let fingerprint = digest(AUTH_DOMAIN, &(&request, &approval));
        let body = result(&account, request.clone());
        commit(
            &mut state,
            &mut account,
            &approval,
            fingerprint,
            body,
            fixtures::NOW,
        )
        .unwrap();
    }
    let leaves = || {
        store::CERT.with_borrow(|c| {
            (1..=3u8)
                .map(|n| c.get(&authentication_key(&id, &Hash::new([n; 32]))))
                .collect::<Vec<_>>()
        })
    };
    let expected = |n: u8| {
        let ExternalBody::Authentication(result) = &state.operations[&Hash::new([n; 32])].body
        else {
            unreachable!()
        };
        Some(dmsg_runtime::cert_map::leaf_hash(&canonical(result)))
    };
    save(&id, &ExternalState::default(), &state);
    assert_eq!(leaves(), [expected(1), expected(2), expected(3)]);
    let mut pruned = state.clone();
    pruned.operations.remove(&Hash::new([2; 32]));
    save(&id, &state, &pruned);
    assert_eq!(leaves(), [expected(1), None, expected(3)]);
}

#[test]
fn prune_external_approvals_drops_empty_rows_only_after_hour_elapsed() {
    let mut account = account();
    let id = AccountId([99; 12]);
    account.account_id = id;
    let mut state = ExternalState::default();
    let mut request = fixtures::authentication();
    let hour_ms = 60 * MINUTE;
    let at = (fixtures::NOW / hour_ms) * hour_ms + MINUTE;
    request.expires_at_ms = at + MINUTE;
    let approval = signed(&account, &request);
    let fingerprint = digest(AUTH_DOMAIN, &(&request, &approval));
    let body = result(&account, request);
    commit(&mut state, &mut account, &approval, fingerprint, body, at).unwrap();
    save(&id, &ExternalState::default(), &state);

    // Expired within the same rate-limit hour: drop operation & cert leaf, keep row for hourly count.
    let same_hour_expired = at + 2 * MINUTE;
    assert_eq!(
        prune_external_approvals_at(Vec::new(), same_hour_expired),
        Some(id.as_slice().to_vec())
    );
    let stored = EXTERNAL
        .with_borrow(|t| t.load(id.as_slice()))
        .expect("row kept during current hour");
    assert!(stored.operations.is_empty());
    assert_eq!(stored.used, 1);
    assert_eq!(
        store::CERT.with_borrow(|c| c.get(&authentication_key(&id, &approval.request_id))),
        None
    );

    // Once the rate-limit hour elapses, pruning removes the empty row entirely.
    let next_hour = at + hour_ms;
    assert_eq!(
        prune_external_approvals_at(Vec::new(), next_hour),
        Some(id.as_slice().to_vec())
    );
    assert!(EXTERNAL.with_borrow(|t| t.load(id.as_slice())).is_none());
}
