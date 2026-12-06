use super::*;

#[test]
fn untrusted_service_is_rejected_before_commerce() {
    use dmsg_types::{integration::*, membership::Beneficiary};
    let f = Fixture::new();
    let mut expected = ApplicationApproval {
        version: 1,
        environment: Environment::Local,
        app_id: "sample".into(),
        app_config_version: 1,
        origin: "https://sample.test".into(),
        approving_account: AccountId([1; 12]),
        service: f.commerce,
        beneficiary: Beneficiary {
            authority_canister: f.user,
            product_id: "sample".into(),
            subject_schema: "dmsg-account-v1".into(),
            subject_bytes: vec![1; 12].into(),
        },
        actor: person(1),
        purpose: ApprovalPurpose::CashCheckout,
        action_digest: Hash::new([1; 32]),
        operation_id: Hash::new([2; 32]),
        nonce: Hash::new([3; 32]),
        expires_at_ms: time(&f.ic) + MINUTE,
    };
    f.ic.stop_canister(f.commerce, None).unwrap();
    // Ingress from outside the configured services never runs.
    assert_refused(
        &f.ic,
        f.user,
        Principal::anonymous(),
        "verify_application_authorization",
        (Hash::new([4; 32]), expected.clone()),
    );
    // A configured service other than the purpose's is refused before commerce.
    let denied: Result<ApplicationAuthorization> = update(
        &f.ic,
        f.user,
        f.membership,
        "verify_application_authorization",
        (Hash::new([4; 32]), expected.clone()),
    );
    assert_eq!(denied, Err(Error::Forbidden));
    // A matching configured service without a stored live approval fails locally
    // before touching the stopped commerce canister.
    let missing: Result<ApplicationAuthorization> = update(
        &f.ic,
        f.user,
        f.commerce,
        "verify_application_authorization",
        (Hash::new([4; 32]), expected.clone()),
    );
    assert_eq!(missing, Err(Error::NotFound));
    let existing_id = f.create(1);
    let mut existing = expected.clone();
    existing.approving_account = existing_id;
    let missing_op: Result<ApplicationAuthorization> = update(
        &f.ic,
        f.user,
        f.commerce,
        "verify_application_authorization",
        (Hash::new([4; 32]), existing),
    );
    assert_eq!(missing_op, Err(Error::NotFound));
    let mut bad_wallet = expected.clone();
    bad_wallet.purpose = ApprovalPurpose::WalletCreate;
    let bad_wallet_res: Result<ApplicationAuthorization> = update(
        &f.ic,
        f.user,
        f.commerce,
        "verify_application_authorization",
        (Hash::new([4; 32]), bad_wallet),
    );
    assert_eq!(bad_wallet_res, Err(Error::Forbidden));
    expected.service = Principal::anonymous();
    let reached: Result<ApplicationAuthorization> = update(
        &f.ic,
        f.user,
        f.commerce,
        "verify_application_authorization",
        (Hash::new([4; 32]), expected),
    );
    assert_eq!(reached, Err(Error::Forbidden));
}

#[test]
fn inspect_refuses_product_ingress_and_anonymous_accounts_but_not_maintenance() {
    let f = Fixture::new();
    let beneficiary = dmsg_types::membership::Beneficiary {
        authority_canister: f.user,
        product_id: "sample".into(),
        subject_schema: "dmsg-account-v1".into(),
        subject_bytes: vec![1; 12].into(),
    };
    for caller in [person(1), f.commerce] {
        assert_refused(
            &f.ic,
            f.user,
            caller,
            "verify_product_account",
            ("sample".to_string(), beneficiary.clone()),
        );
    }
    assert_refused(
        &f.ic,
        f.user,
        Principal::anonymous(),
        "create_account",
        (f.create_input(1),),
    );
    let id = f.create(1);
    // Replicated ingress to query methods and unknown methods is refused.
    assert_refused(&f.ic, f.user, person(1), "user_config", ());
    assert_refused(
        &f.ic,
        f.user,
        person(1),
        "security_snapshot_batch",
        (vec![id],),
    );
    assert_refused(
        &f.ic,
        f.user,
        person(1),
        "get_device_bundle",
        (id, Hash::new([1; 32])),
    );
    // Non-controllers cannot invoke maintenance cleanup; strangers cannot push another account.
    assert_refused(&f.ic, f.user, person(2), "prune_executions", (ByteBuf::new(),));
    assert_refused(
        &f.ic,
        f.user,
        person(2),
        "prune_external_approvals",
        (ByteBuf::new(),),
    );
    assert_refused(&f.ic, f.user, person(2), "publish_principal", (id,));
    // Unbound logins cannot run bound-account update methods.
    assert_refused(
        &f.ic,
        f.user,
        person(2),
        "refresh_execution_entitlement",
        (id,),
    );
    assert_refused(
        &f.ic,
        f.user,
        person(2),
        "reconcile_execution",
        (id, Hash::new([1; 32])),
    );
    // Controller maintenance cleanup remains permitted.
    let pruned: Option<ByteBuf> = update(
        &f.ic,
        f.user,
        Principal::anonymous(),
        "prune_executions",
        (ByteBuf::new(),),
    );
    assert_eq!(pruned, None);
}

#[test]
fn recovery_retries_preserve_pending_and_completed_results() {
    let f = Fixture::new();
    let id = f.create(1);
    f.enable_recovery(1, &id);
    let s = f.account_id(1, &id);
    let at = time(&f.ic);
    let request = RecoveryRequest {
        op_id: Hash::new([77; 32]),
        new_auth: person(1),
        device: device(4),
        expires_at: at + s.recovery_delay_ms + 2 * DAY,
    };
    let proof: ByteBuf = key(4)
        .sign(recovery_device_message(f.user, &id, &request).as_slice())
        .to_bytes()
        .to_vec()
        .into();
    let args = (id, request.clone(), proof);
    let first: Result<()> = update(&f.ic, f.user, person(1), "request_recovery", args.clone());
    first.unwrap();
    f.ic.advance_time(Duration::from_millis(s.recovery_delay_ms + MINUTE));
    let retry: Result<()> = update(&f.ic, f.user, person(1), "request_recovery", args);
    assert_eq!(retry, Ok(()));
    let complete: Result<()> = update(
        &f.ic,
        f.user,
        person(1),
        "complete_recovery",
        (id, request.op_id),
    );
    complete.unwrap();
    let before = f.account_id(1, &id);
    // No root was committed, so the recovered device has nothing to derive.
    assert_eq!(before.recovered_device, None);
    assert_eq!(
        before.devices.keys().copied().collect::<Vec<_>>(),
        vec![Hash::new([4; 32])]
    );
    f.ic.upgrade_canister(
        f.user,
        wasm("dmsg_user"),
        candid::encode_args(()).unwrap(),
        None,
    )
    .unwrap();
    let retry: Result<()> = update(
        &f.ic,
        f.user,
        person(1),
        "complete_recovery",
        (id, request.op_id),
    );
    assert_eq!(retry, Ok(()));
    assert_eq!(f.account_id(1, &id), before);
    assert_refused(
        &f.ic,
        f.user,
        person(5),
        "complete_recovery",
        (id, request.op_id),
    );
    assert_eq!(f.account_id(1, &id).auth_bindings, vec![person(1)]);
}

#[test]
fn a_login_binds_only_by_accepting_an_administrator_approval() {
    let f = Fixture::new();
    let id = f.create(1);
    let nonce = Hash::new([5; 32]);
    let accept = |n: u8, nonce: Hash| -> Result<()> {
        update(&f.ic, f.user, person(n), "accept_auth_binding", (id, nonce))
    };
    // Nobody but an administrator device can stage a binding.
    assert_refused(&f.ic, f.user, person(5), "accept_auth_binding", (id, nonce));
    let version = f.account_id(1, &id).account_version;
    f.mutate(
        1,
        &id,
        AccountCommand::BindAuth {
            principal: person(5),
            nonce,
        },
    )
    .unwrap();
    // The approval alone binds nothing.
    let unbound: Option<AccountId> = query(&f.ic, f.user, person(5), "my_account", ());
    assert_eq!(unbound, None);
    let epoch = f.account_id(1, &id).security_epoch;
    assert_refused(&f.ic, f.user, person(6), "accept_auth_binding", (id, nonce));
    assert_refused(
        &f.ic,
        f.user,
        person(5),
        "accept_auth_binding",
        (id, Hash::new([6; 32])),
    );
    assert_eq!(accept(5, nonce), Ok(()));
    assert_eq!(accept(5, nonce), Ok(()));
    let routed: Option<AccountId> = query(&f.ic, f.user, person(5), "my_account", ());
    assert_eq!(routed, Some(id));
    let info = f.account_id(5, &id);
    assert!(info.auth_bindings.contains(&person(5)));
    assert_eq!(
        (info.account_version, info.security_epoch),
        (version + 2, epoch + 1)
    );

    // A login that already routes to another account cannot accept.
    let other = f.create(7);
    f.mutate(
        1,
        &id,
        AccountCommand::BindAuth {
            principal: person(7),
            nonce,
        },
    )
    .unwrap();
    assert_refused(&f.ic, f.user, person(7), "accept_auth_binding", (id, nonce));
    let kept: Option<AccountId> = query(&f.ic, f.user, person(7), "my_account", ());
    assert_eq!(kept, Some(other));

    // An approval lapses after ten minutes.
    f.mutate(
        1,
        &id,
        AccountCommand::BindAuth {
            principal: person(8),
            nonce,
        },
    )
    .unwrap();
    f.ic.advance_time(Duration::from_millis(BINDING_ACCEPT_MS));
    f.ic.tick();
    assert_refused(&f.ic, f.user, person(8), "accept_auth_binding", (id, nonce));
}

#[test]
fn admission_tickets_gate_new_accounts_when_governance_sets_a_key() {
    let f = Fixture::new();
    let issuer = key(60);
    let issuer_key: Hash = issuer.verifying_key().to_bytes().into();
    let validate = |key: Option<Hash>| -> std::result::Result<String, String> {
        query(
            &f.ic,
            f.user,
            Principal::anonymous(),
            "validate_admin_set_admission_key",
            (key,),
        )
    };
    assert!(
        validate(Some(issuer_key))
            .unwrap()
            .contains("none (open admission)")
    );
    assert!(validate(Some(Hash::new([0; 32]))).is_err());
    assert_refused(
        &f.ic,
        f.user,
        person(1),
        "admin_set_admission_key",
        (Some(issuer_key),),
    );
    let set: Result<()> = update(
        &f.ic,
        f.user,
        f.sns,
        "admin_set_admission_key",
        (Some(issuer_key),),
    );
    set.unwrap();
    let config: UserInit = query(&f.ic, f.user, Principal::anonymous(), "user_config", ());
    assert_eq!(config.admission_key, Some(issuer_key));
    let ticket = |home: Principal, caller: Principal, expires_at: u64| AdmissionTicket {
        expires_at,
        signature: issuer
            .sign(account_admission_message(home, caller, expires_at).as_slice())
            .to_bytes()
            .into(),
    };
    let create = |n: u8, admission: Option<AdmissionTicket>| -> Result<AccountId> {
        let input = CreateAccount {
            admission,
            ..f.create_input(n)
        };
        update(&f.ic, f.user, person(n), "create_account", (input,))
    };
    let deadline = time(&f.ic) + 5 * MINUTE;
    let create_arg = |n: u8, admission: Option<AdmissionTicket>| {
        (CreateAccount {
            admission,
            ..f.create_input(n)
        },)
    };
    assert_refused(&f.ic, f.user, person(1), "create_account", create_arg(1, None));
    assert_refused(
        &f.ic,
        f.user,
        person(1),
        "create_account",
        create_arg(1, Some(ticket(f.user, person(2), deadline))),
    );
    assert_refused(
        &f.ic,
        f.user,
        person(1),
        "create_account",
        create_arg(
            1,
            Some(ticket(f.user, person(1), time(&f.ic) + 11 * MINUTE)),
        ),
    );
    let stats: UserStats = query(&f.ic, f.user, Principal::anonymous(), "user_stats", ());
    assert_eq!((stats.accounts, stats.created_today), (0, 0));
    let used_ticket = ticket(f.user, person(1), deadline);
    let id = create(1, Some(used_ticket.clone())).unwrap();
    // The route makes a retry return the account without another ticket.
    assert_eq!(create(1, None), Ok(id));
    // Replaying the same ticket after removing the original login binding is blocked (S1).
    f.bind(1, 3, &id, Hash::new([33; 32]));
    f.mutate(
        1,
        &id,
        AccountCommand::RemoveAuth {
            principal: person(1),
        },
    )
    .unwrap();
    assert_refused(
        &f.ic,
        f.user,
        person(1),
        "create_account",
        create_arg(1, Some(used_ticket)),
    );
    let stats: UserStats = query(&f.ic, f.user, Principal::anonymous(), "user_stats", ());
    assert_eq!(stats.accounts, 1);
    // Clearing the key reopens creation to any authenticated caller.
    let cleared: Result<()> = update(
        &f.ic,
        f.user,
        f.sns,
        "admin_set_admission_key",
        (None::<Hash>,),
    );
    cleared.unwrap();
    assert!(create(2, None).is_ok());
}

#[test]
fn public_cleanup_pages_through_every_account() {
    let f = Fixture::new();
    let statement = |n: u8, id: &AccountId, text: &str| Statement {
        issuer: f.account_id(n, id).issuer,
        subject: None,
        issued_at: None,
        content: StatementContent::Text(text.into()),
    };
    let mut requests = vec![];
    for n in 1..=3u8 {
        let id = f.create(n);
        for i in 0..2 {
            let request = f.attest_request(n, &id, statement(n, &id, &format!("s{n}-{i}")));
            let done: Result<SignedArtifact> =
                update(&f.ic, f.user, person(n), "attest", (request.clone(),));
            done.unwrap();
            requests.push((n, id, request.approval.request_id));
        }
    }
    let present = |n: u8, id: &AccountId, request: Hash| {
        query::<_, Result<SignedArtifact>>(
            &f.ic,
            f.user,
            person(n),
            "get_attestation",
            (id, request),
        )
        .is_ok()
    };
    f.prune_executions();
    assert!(requests.iter().all(|(n, id, r)| present(*n, id, *r)));
    f.ic.advance_time(Duration::from_millis(2 * DAY));
    // Six records of three accounts fit in one page; the next returns None.
    assert_eq!(f.prune_executions(), 2);
    assert!(requests.iter().all(|(n, id, r)| !present(*n, id, *r)));
    assert_eq!(f.prune_executions(), 1);
}

#[test]
fn logins_start_at_most_the_hourly_remote_calls() {
    let f = Fixture::new();
    let id = f.create(1);
    let refresh = || -> Result<dmsg_types::billing::ExecutionUsage> {
        update(
            &f.ic,
            f.user,
            person(1),
            "refresh_execution_entitlement",
            (id,),
        )
    };
    // Start on an hour boundary so the whole budget falls in one hour.
    let hour = 60 * MINUTE;
    f.ic.advance_time(Duration::from_millis(hour - time(&f.ic) % hour));
    for _ in 0..MAX_HOURLY_ACCOUNT_CALLS {
        refresh().unwrap();
    }
    assert_eq!(refresh(), Err(Error::QuotaExceeded));
    // Another account's budget is separate.
    let other = f.create(2);
    let theirs: Result<dmsg_types::billing::ExecutionUsage> = update(
        &f.ic,
        f.user,
        person(2),
        "refresh_execution_entitlement",
        (other,),
    );
    assert!(theirs.is_ok());
    f.ic.advance_time(Duration::from_millis(hour));
    assert!(refresh().is_ok());
}

#[test]
fn a_snapshot_restores_accounts_and_their_certified_state() {
    let f = Fixture::new();
    let id = f.create(1);
    let controller = f.ic.get_controllers(f.user)[0];
    f.ic.stop_canister(f.user, Some(controller)).unwrap();
    let snapshot =
        f.ic.take_canister_snapshot(f.user, Some(controller), None)
            .unwrap();
    f.ic.start_canister(f.user, Some(controller)).unwrap();
    let before = f.account_id(1, &id);
    f.mutate(
        1,
        &id,
        AccountCommand::SetRecoveryDelay { delay_ms: 2 * DAY },
    )
    .unwrap();
    let later = f.create(2);
    // Roll back: stop, load the snapshot, start.
    f.ic.stop_canister(f.user, Some(controller)).unwrap();
    f.ic.load_canister_snapshot(f.user, Some(controller), snapshot.id)
        .unwrap();
    f.ic.start_canister(f.user, Some(controller)).unwrap();
    assert_eq!(f.account_id(1, &id), before);
    let gone: Option<AccountId> = query(&f.ic, f.user, person(2), "my_account", ());
    assert_eq!(gone, None);
    // The restored certification root matches the restored records.
    let batch: Result<CertifiedBatch> = query(
        &f.ic,
        f.user,
        Principal::anonymous(),
        "security_snapshot_batch",
        (vec![id],),
    );
    let leaf = certified_value(&f, batch.unwrap(), id.as_slice());
    let snapshot: SecuritySnapshot = cbor2::from_slice(&leaf).unwrap();
    assert_eq!(snapshot.account_version, before.account_version);
    assert_eq!(snapshot.recovery_delay_ms, before.recovery_delay_ms);
    // IDs start with the allocation second, so an account created after the
    // rollback never reuses an ID handed out before it.
    f.ic.advance_time(Duration::from_secs(1));
    assert_ne!(f.create(2), later);
}

#[test]
fn independent_cleanup_preserves_pending_executions_billing_and_replay_guards() {
    let f = Fixture::new();
    let id = f.root_account(1);
    let statement = |text: &str| Statement {
        issuer: f.account_id(1, &id).issuer,
        subject: None,
        issued_at: None,
        content: StatementContent::Text(text.into()),
    };
    // Recovery moves the clock past the delay; attest afterwards so the
    // retention deadlines below are the ones being tested.
    f.recover(1, 9, &id);
    let signed = f.attest_request_by(1, 9, &id, statement("first"));
    let done: Result<SignedArtifact> =
        update(&f.ic, f.user, person(1), "attest", (signed.clone(),));
    done.unwrap();
    f.attest_by(1, 9, &id, statement("second")).unwrap();
    // A derivation stays pending while COSE is unreachable.
    f.ic.stop_canister(f.cose, None).unwrap();
    let transport = ic_vetkeys::TransportSecretKey::from_seed(vec![91; 32]).unwrap();
    let pending = f.derive_request(1, 9, &id, transport.public_key());
    let _: Result<ExecutionResult> =
        update(&f.ic, f.user, person(1), "derive_root", (pending.clone(),));
    let pending_result: Result<ExecutionResult> = query(
        &f.ic,
        f.user,
        person(1),
        "get_execution",
        (id, pending.approval.request_id),
    );
    assert!(!pending_result.as_ref().unwrap().is_terminal());
    let month = dmsg_protocol::billing::month_utc(time(&f.ic)).unwrap();
    let usage = || {
        query::<_, Result<dmsg_types::billing::ExecutionUsage>>(
            &f.ic,
            f.user,
            person(1),
            "get_execution_usage",
            (id, month),
        )
        .unwrap()
    };
    let before_usage = usage();
    assert_eq!(before_usage.charged_units, 2);
    let before_account = f.account_id(1, &id);
    let attested = |request: Hash| {
        query::<_, Result<SignedArtifact>>(
            &f.ic,
            f.user,
            person(1),
            "get_attestation",
            (id, request),
        )
        .is_ok()
    };
    f.prune_executions();
    assert!(attested(signed.approval.request_id));
    f.ic.advance_time(Duration::from_millis(2 * DAY));
    f.prune_executions();
    assert!(!attested(signed.approval.request_id));
    f.prune_executions();
    assert_eq!(f.account_id(1, &id), before_account);
    assert_eq!(usage(), before_usage);
    let current: Result<ExecutionResult> = query(
        &f.ic,
        f.user,
        person(1),
        "get_execution",
        (id, pending.approval.request_id),
    );
    assert_eq!(current, pending_result);
    let replay: Result<SignedArtifact> =
        update(&f.ic, f.user, person(1), "attest", (signed.clone(),));
    assert_eq!(replay, Err(Error::ResultExpired));
    for _ in 0..2 {
        let receipt: Result<CertifiedBatch> = query(
            &f.ic,
            f.user,
            person(1),
            "get_execution_receipt",
            (id, signed.approval.request_id),
        );
        let batch = receipt.unwrap();
        assert!(batch.entries[0].value.is_none());
        let witness: ic_certification::HashTree =
            cbor2::from_slice(&batch.entries[0].witness).unwrap();
        let cert: ic_certification::Certificate = cbor2::from_slice(&batch.certificate).unwrap();
        assert_eq!(
            cert.tree.lookup_path([
                b"canister".as_slice(),
                f.user.as_slice(),
                b"certified_data".as_slice()
            ]),
            ic_certification::LookupResult::Found(&witness.digest())
        );
        assert_eq!(
            witness.lookup_path([execution_receipt_key(&id, signed.approval.request_id)]),
            ic_certification::LookupResult::Absent
        );
        f.ic.upgrade_canister(
            f.user,
            wasm("dmsg_user"),
            candid::encode_args(()).unwrap(),
            None,
        )
        .unwrap();
    }
}

#[test]
#[ignore = "requires DMSG_PRE_RECOVERY_USER_WASM from the pre-opt-in user module"]
fn recovery_policy_upgrade_preserves_existing_accounts_and_defaults_new_accounts_off() {
    let old =
        std::fs::read(std::env::var_os("DMSG_PRE_RECOVERY_USER_WASM").expect("pre-opt-in Wasm"))
            .unwrap();
    let f = Fixture::with_identity_modules(
        false,
        |_| {},
        [old, wasm("dmsg_directory"), wasm("dmsg_handle")],
    );
    let id = f.root_account(1);
    let before = f.account_id(1, &id);
    assert!(before.recovery_enabled.is_none());
    let leaf = |id: AccountId| {
        let batch: Result<CertifiedBatch> = query(
            &f.ic,
            f.user,
            Principal::anonymous(),
            "security_snapshot_batch",
            (vec![id],),
        );
        certified_value(&f, batch.unwrap(), id.as_slice())
    };
    let old_leaf = leaf(id);
    f.ic.upgrade_canister(
        f.user,
        wasm("dmsg_user"),
        candid::encode_args(()).unwrap(),
        None,
    )
    .unwrap();
    assert_eq!(f.account_id(1, &id), before);
    assert_eq!(leaf(id), old_leaf);
    let fresh = f.create(2);
    assert_eq!(f.account_id(2, &fresh).recovery_enabled, Some(false));
    f.mutate(
        1,
        &id,
        AccountCommand::SetRecoveryPolicy {
            enabled: false,
            delay_ms: DAY,
        },
    )
    .unwrap();
    let snapshot: SecuritySnapshot = decode_canonical(&leaf(id)).unwrap();
    assert_eq!(snapshot.schema, 5);
    assert_eq!(snapshot.recovery_enabled, Some(false));
    let root = f.rekey(1, &id);
    assert_eq!(root.recovery_enabled, Some(false));
    f.ic.upgrade_canister(
        f.user,
        wasm("dmsg_user"),
        candid::encode_args(()).unwrap(),
        None,
    )
    .unwrap();
    assert_eq!(f.account_id(1, &id).current_root, Some(root));
    assert_eq!(f.account_id(1, &id).recovery_enabled, Some(false));
}

#[test]
fn create_account_pre_reserves_root_slot_and_retry_keeps_it() {
    let f = Fixture::new();
    let root_op = Hash::new([91; 32]);
    let input = CreateAccount {
        root_op_id: Some(root_op),
        ..f.create_input(1)
    };
    let id: AccountId =
        update::<_, Result<AccountId>>(&f.ic, f.user, person(1), "create_account", (input,))
            .unwrap();
    let before = f.account_id(1, &id);
    assert_eq!(before.account_version, 0);
    let slot = before.root_slot.clone().expect("pre-reserved root slot");
    assert_eq!(slot.op_id, root_op);
    assert_eq!(slot.expected_generation, 0);
    assert_eq!(slot.generation, 1);
    assert_eq!(slot.security_epoch, 0);

    // Repeating create_account from the same caller returns the original account
    // without overwriting or extending its pre-reserved root slot.
    let retry = CreateAccount {
        root_op_id: Some(Hash::new([92; 32])),
        ..f.create_input(1)
    };
    let again: AccountId =
        update::<_, Result<AccountId>>(&f.ic, f.user, person(1), "create_account", (retry,))
            .unwrap();
    assert_eq!(again, id);
    assert_eq!(f.account_id(1, &id).root_slot, Some(slot));

    // Direct CommitRoot succeeds without ReserveRoot, advancing account_version 0 -> 1.
    let root = f.root_ref(1, &id, 1);
    let receipt = f
        .mutate(
            1,
            &id,
            AccountCommand::CommitRoot {
                expected_generation: 0,
                op_id: root_op,
                root: root.clone(),
            },
        )
        .unwrap();
    assert_eq!(receipt.account_version, 1);
    let after = f.account_id(1, &id);
    assert_eq!(after.account_version, 1);
    assert_eq!(after.current_root, Some(root));
    assert!(after.root_slot.is_none());
    assert_eq!(after.vault_write_state, VaultWriteState::Ready);
}

#[test]
fn failed_add_device_remote_calls_are_counted_against_hourly_budget() {
    let f = Fixture::new();
    let id = f.create(1);
    let add_attempt = |n: u8, req: u8| -> Result<OperationReceipt> {
        let s = f.account_id(1, &id);
        let input = device(n);
        let request_id = Hash::new([req; 32]);
        let proof: Ed25519Signature = key(n)
            .sign(
                digest(
                    "dmsg/add-device/v1",
                    &(f.user, &id, &input, s.account_version, request_id),
                )
                .as_slice(),
            )
            .to_bytes()
            .into();
        let command = AccountCommand::AddDevice {
            device: input,
            proof,
            pq_public_key: None,
        };
        let mut approval = Approval {
            device_id: Hash::new([1; 32]),
            security_epoch: s.security_epoch,
            sequence: s.devices[&Hash::new([1; 32])].next_sequence,
            request_id,
            expires_at: time(&f.ic) + MINUTE,
            signature: Default::default(),
            hardware: None,
        };
        approval.signature = key(1)
            .sign(
                approval_message(
                    f.user,
                    &id,
                    "dmsg/account/v2",
                    &(s.account_version, &command),
                    &approval,
                )
                .as_slice(),
            )
            .to_bytes()
            .into();
        let mutation = AccountMutation {
            account_id: id,
            expected_version: s.account_version,
            command,
            approval,
        };
        update(&f.ic, f.user, person(1), "mutate_account", (mutation,))
    };
    // Fill the free plan's 2-device cap first.
    add_attempt(2, 10).unwrap();
    let hour = 60 * MINUTE;
    f.ic.advance_time(Duration::from_millis(hour - time(&f.ic) % hour));
    for i in 0..MAX_HOURLY_ACCOUNT_CALLS {
        let res = add_attempt(3, 20 + i as u8);
        assert_eq!(res, Err(Error::QuotaExceeded));
    }
    // Budget is now exhausted: even refresh_execution_entitlement is blocked without remote calls.
    let refreshed: Result<dmsg_types::billing::ExecutionUsage> = update(
        &f.ic,
        f.user,
        person(1),
        "refresh_execution_entitlement",
        (id,),
    );
    assert_eq!(refreshed, Err(Error::QuotaExceeded));
}

#[test]
fn device_pq_commitments_query_omits_raw_keys_and_matches_bundle() {
    let f = Fixture::new();
    let id = f.create(1);
    // Replicated ingress to the new query method is refused.
    assert_refused(&f.ic, f.user, person(1), "get_device_pq_commitments", (id,));
    let mut xwing = vec![0u8; XWING_PUBLIC_LEN];
    xwing[1184..1216].fill(7);
    f.mutate(
        1,
        &id,
        AccountCommand::SetDevicePqKey {
            device_id: Hash::new([1; 32]),
            suite: XWING_SUITE.into(),
            public_key: ByteBuf::from(xwing),
        },
    )
    .unwrap();
    let full: Result<DevicePqKeysBundle> = query(
        &f.ic,
        f.user,
        Principal::anonymous(),
        "get_device_pq_keys",
        (id, Vec::<Hash>::new()),
    );
    let full = full.unwrap();
    assert_eq!(full.keys.len(), 1);
    let slim: Result<DevicePqKeysBundle> = query(
        &f.ic,
        f.user,
        Principal::anonymous(),
        "get_device_pq_commitments",
        (id,),
    );
    let slim = slim.unwrap();
    assert!(slim.keys.is_empty());
    assert_eq!(slim.snapshot, full.snapshot);
    assert_eq!(slim.commitments, full.commitments);
    let selective: Result<DevicePqKeysBundle> = query(
        &f.ic,
        f.user,
        Principal::anonymous(),
        "get_device_pq_keys",
        (id, vec![Hash::new([1; 32]), Hash::new([1; 32])]),
    );
    let selective = selective.unwrap();
    assert_eq!(selective.keys, full.keys);
    assert_eq!(selective.commitments, full.commitments);
}

#[test]
#[ignore = "requires DMSG_PRE_SCHEMA22_USER_WASM pointing to schema 21 dmsg_user.wasm"]
fn schema_21_smoothly_upgrades_to_schema_22_with_inline_and_timer_cert_migration() {
    let pre_path = std::env::var("DMSG_PRE_SCHEMA22_USER_WASM")
        .expect("set DMSG_PRE_SCHEMA22_USER_WASM to schema 21 dmsg_user.wasm");
    let pre_wasm = std::fs::read(&pre_path).expect("read pre-schema-22 wasm");
    let new_wasm = wasm("dmsg_user");

    // Part 1: Inline migration (<= 1,024 leaves) with PQ keys, root, receipt, and absence proof.
    let f = Fixture::new();
    let mut init: UserInit = query(&f.ic, f.user, Principal::anonymous(), "user_config", ());
    init.max_accounts = 10_000;
    init.daily_new_accounts = 10_000;
    f.ic.reinstall_canister(
        f.user,
        pre_wasm.clone(),
        candid::encode_one(&init).unwrap(),
        None,
    )
    .unwrap();
    f.ic.tick();

    let id = f.create(1);
    let mut xwing = vec![0u8; XWING_PUBLIC_LEN];
    xwing[1184..1216].fill(19);
    f.mutate(
        1,
        &id,
        AccountCommand::SetDevicePqKey {
            device_id: Hash::new([1; 32]),
            suite: XWING_SUITE.into(),
            public_key: ByteBuf::from(xwing),
        },
    )
    .unwrap();
    let _root = f.rekey(1, &id);
    let stmt = Statement {
        issuer: f.account_id(1, &id).issuer,
        subject: None,
        issued_at: None,
        content: StatementContent::Text("before-upgrade".into()),
    };
    let req = f.attest_request(1, &id, stmt);
    let _: SignedArtifact =
        update::<_, Result<SignedArtifact>>(&f.ic, f.user, person(1), "attest", (req.clone(),))
            .unwrap();
    let info_before = f.account_id(1, &id);
    let pq_before: DevicePqKeysBundle = query::<_, Result<DevicePqKeysBundle>>(
        &f.ic,
        f.user,
        Principal::anonymous(),
        "get_device_pq_keys",
        (id, Vec::<Hash>::new()),
    )
    .unwrap();
    let snap_before: CertifiedBatch = query::<_, Result<CertifiedBatch>>(
        &f.ic,
        f.user,
        Principal::anonymous(),
        "security_snapshot_with_pq_batch",
        (vec![id],),
    )
    .unwrap();
    let verify_entry = |f: &Fixture, batch: &CertifiedBatch, path: &[u8]| -> Option<Vec<u8>> {
        assert_eq!(batch.canister, f.user);
        let entry = batch
            .entries
            .iter()
            .find(|e| e.key.as_ref() == path)
            .expect("missing certified batch entry");
        let witness: ic_certification::HashTree = cbor2::from_slice(&entry.witness).unwrap();
        let cert: ic_certification::Certificate = cbor2::from_slice(&batch.certificate).unwrap();
        assert_eq!(
            cert.tree.lookup_path([
                b"canister".as_slice(),
                f.user.as_slice(),
                b"certified_data".as_slice()
            ]),
            ic_certification::LookupResult::Found(&witness.digest())
        );
        match &entry.value {
            Some(val) => {
                assert_eq!(
                    witness.lookup_path([path]),
                    ic_certification::LookupResult::Found(val.as_slice())
                );
                Some(val.to_vec())
            }
            None => {
                assert_eq!(
                    witness.lookup_path([path]),
                    ic_certification::LookupResult::Absent
                );
                None
            }
        }
    };

    let leaf_before = verify_entry(&f, &snap_before, id.as_slice()).unwrap();
    let pq_leaf_before = verify_entry(&f, &snap_before, &pq_leaf_key(&id)).unwrap();

    f.ic.upgrade_canister(
        f.user,
        new_wasm.clone(),
        candid::encode_args(()).unwrap(),
        None,
    )
    .unwrap();
    assert_eq!(f.account_id(1, &id), info_before);
    let absent_id = AccountId([0xff; 12]);
    let snap_after: CertifiedBatch = query::<_, Result<CertifiedBatch>>(
        &f.ic,
        f.user,
        Principal::anonymous(),
        "security_snapshot_with_pq_batch",
        (vec![id, absent_id],),
    )
    .unwrap();
    assert_eq!(verify_entry(&f, &snap_after, id.as_slice()), Some(leaf_before));
    assert_eq!(
        verify_entry(&f, &snap_after, &pq_leaf_key(&id)),
        Some(pq_leaf_before)
    );
    assert_eq!(verify_entry(&f, &snap_after, absent_id.as_slice()), None);
    assert_eq!(verify_entry(&f, &snap_after, &pq_leaf_key(&absent_id)), None);
    // Legacy PQ row (commitments = None) falls back cleanly on get_device_pq_commitments.
    let slim_legacy: DevicePqKeysBundle = query::<_, Result<DevicePqKeysBundle>>(
        &f.ic,
        f.user,
        Principal::anonymous(),
        "get_device_pq_commitments",
        (id,),
    )
    .unwrap();
    assert!(slim_legacy.keys.is_empty());
    assert_eq!(slim_legacy.snapshot, pq_before.snapshot);
    assert_eq!(slim_legacy.commitments, pq_before.commitments);
    let receipt_after: CertifiedBatch = query::<_, Result<CertifiedBatch>>(
        &f.ic,
        f.user,
        person(1),
        "get_execution_receipt",
        (id, req.approval.request_id),
    )
    .unwrap();
    assert!(
        verify_entry(
            &f,
            &receipt_after,
            &execution_receipt_key(&id, req.approval.request_id),
        )
        .is_some()
    );

    // Post-upgrade mutation lazily rewrites AccountState to compact schema 22 and keeps cert valid.
    f.mutate(
        1,
        &id,
        AccountCommand::SetRecoveryDelay { delay_ms: 2 * DAY },
    )
    .unwrap();
    assert_eq!(f.account_id(1, &id).recovery_delay_ms, 2 * DAY);
    // PQ rotation backfills inline commitments and omits device_id in DEVICE_PQ_KEYS.
    let mut xwing2 = vec![0u8; XWING_PUBLIC_LEN];
    xwing2[1184..1216].fill(23);
    f.mutate(
        1,
        &id,
        AccountCommand::SetDevicePqKey {
            device_id: Hash::new([1; 32]),
            suite: XWING_SUITE.into(),
            public_key: ByteBuf::from(xwing2),
        },
    )
    .unwrap();
    let slim_cached: DevicePqKeysBundle = query::<_, Result<DevicePqKeysBundle>>(
        &f.ic,
        f.user,
        Principal::anonymous(),
        "get_device_pq_commitments",
        (id,),
    )
    .unwrap();
    assert_eq!(slim_cached.commitments.len(), 1);
    assert!(slim_cached.keys.is_empty());

    // Part 2: Multi-page timer-driven CertMap migration (> 1,024 leaves) with live writes mid-flight.
    f.ic.reinstall_canister(
        f.user,
        pre_wasm,
        candid::encode_one(&init).unwrap(),
        None,
    )
    .unwrap();
    f.ic.tick();
    let mut ids = Vec::with_capacity(1_060);
    for i in 0u32..1_060 {
        let caller = Principal::self_authenticating(
            dmsg_protocol::sha256(&i.to_be_bytes()).as_slice(),
        );
        let sk = ed25519_dalek::SigningKey::from_bytes(&dmsg_protocol::sha256(
            &[&b"dev"[..], &i.to_be_bytes()].concat(),
        ));
        let dev = DeviceInput {
            device_id: dmsg_protocol::sha256(&[&b"id"[..], &i.to_be_bytes()].concat()),
            signing_pub: sk.verifying_key().to_bytes().into(),
            hpke_pub: dmsg_protocol::sha256(&[&b"hpke"[..], &i.to_be_bytes()].concat()),
            role: ControllerRole::Administrator,
            capabilities: vec![
                Capability::RootManage,
                Capability::FormalApprove,
                Capability::VaultUnlock,
                Capability::ContentSign,
            ],
        };
        let op_id = dmsg_protocol::sha256(&[&b"op"[..], &i.to_be_bytes()].concat());
        let expires_at = time(&f.ic) + MINUTE;
        let proof: Ed25519Signature = sk
            .sign(
                digest(
                    "dmsg/create-account/v1",
                    &(f.user, caller, &dev, op_id, expires_at),
                )
                .as_slice(),
            )
            .to_bytes()
            .into();
        let input = CreateAccount {
            device: dev,
            op_id,
            expires_at,
            proof,
            admission: None,
            root_op_id: None,
        };
        let created: AccountId =
            update::<_, Result<AccountId>>(&f.ic, f.user, caller, "create_account", (input,))
                .unwrap();
        ids.push(created);
    }
    // Upgrade stops inline migration at 1,024 leaves and schedules background timer for remaining 36.
    f.ic.upgrade_canister(
        f.user,
        new_wasm.clone(),
        candid::encode_args(()).unwrap(),
        None,
    )
    .unwrap();
    // Create one more account while / right as timer migration executes.
    let extra = f.create(9);
    // Advance ticks so the scheduled zero-delay timer drains remaining leaves and flips to Ready.
    for _ in 0..4 {
        f.ic.tick();
    }
    // Verify certified batch across first, middle, last legacy accounts, new account, and absent ID.
    let sample = vec![ids[0], ids[512], ids[1_023], ids[1_059], extra];
    let batch: CertifiedBatch = query::<_, Result<CertifiedBatch>>(
        &f.ic,
        f.user,
        Principal::anonymous(),
        "security_snapshot_with_pq_batch",
        (sample.clone(),),
    )
    .unwrap();
    for check_id in &sample {
        let bytes = verify_entry(&f, &batch, check_id.as_slice()).unwrap();
        let snap: SecuritySnapshot = decode_canonical(&bytes).unwrap();
        assert_eq!(snap.account_id, *check_id);
        assert_eq!(verify_entry(&f, &batch, &pq_leaf_key(check_id)), None);
    }
    // Re-upgrade already-migrated schema 22 canister stays fast and preserves all certified leaves.
    f.ic.upgrade_canister(
        f.user,
        new_wasm,
        candid::encode_args(()).unwrap(),
        None,
    )
    .unwrap();
    let absent2 = AccountId([0xfe; 12]);
    let batch2: CertifiedBatch = query::<_, Result<CertifiedBatch>>(
        &f.ic,
        f.user,
        Principal::anonymous(),
        "security_snapshot_with_pq_batch",
        (vec![ids[0], ids[1_059], extra, absent2],),
    )
    .unwrap();
    assert!(verify_entry(&f, &batch2, ids[0].as_slice()).is_some());
    assert!(verify_entry(&f, &batch2, ids[1_059].as_slice()).is_some());
    assert!(verify_entry(&f, &batch2, extra.as_slice()).is_some());
    assert_eq!(verify_entry(&f, &batch2, absent2.as_slice()), None);
}
