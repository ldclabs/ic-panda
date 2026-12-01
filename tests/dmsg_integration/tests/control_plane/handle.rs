use super::*;

fn seal_snapshot(f: &Fixture, entries: &[LegacyReservation]) -> LegacySnapshot {
    let snapshot = LegacySnapshot {
        source_canister: person(80),
        snapshot_id: Hash::new([5; 32]),
        freeze_version: 1,
        event_tip: Hash::new([7; 32]),
        count: entries.len() as u64,
        entries_digest: entries.iter().fold(Hash::new([0; 32]), |tip, entry| {
            digest("dmsg/legacy-entry/v1", &(tip, entry))
        }),
    };
    let started: Result<()> = update(
        &f.ic,
        f.handle,
        Principal::anonymous(),
        "begin_legacy_snapshot",
        (snapshot.clone(),),
    );
    started.unwrap();
    for (offset, chunk) in (0u64..).step_by(256).zip(entries.chunks(256)) {
        let imported: Result<SnapshotProgress> = update(
            &f.ic,
            f.handle,
            Principal::anonymous(),
            "import_legacy_handles",
            (snapshot.snapshot_id, offset, chunk),
        );
        assert!(imported.unwrap().imported <= snapshot.count);
    }
    let sealed: Result<SnapshotProgress> = update(
        &f.ic,
        f.handle,
        Principal::anonymous(),
        "seal_legacy_snapshot",
        (),
    );
    assert!(sealed.unwrap().sealed);
    snapshot
}

fn registration(f: &Fixture, owner: &AccountId, name: &str, nonce: u8) -> Registration {
    let payer = account(person(1));
    Registration {
        display_handle: None,
        intent: HandleIntent {
            handle_canister: f.handle,
            action: HandleAction::Register,
            account_id: *owner,
            target_account: None,
            handle: name.into(),
            expected_version: 0,
            op_id: Hash::new([nonce; 32]),
            terms_digest: charge_terms_digest(f.ledger, &payer, price(name) - 10, 10),
        },
        payer,
        fee: 10,
    }
}

fn authorize(f: &Fixture, n: u8, intent: &HandleIntent) {
    f.mutate(
        n,
        &intent.account_id,
        AccountCommand::AuthorizeHandle {
            intent: intent.clone(),
        },
    )
    .unwrap();
}

fn register(f: &Fixture, input: &Registration) -> Result<HandleOperation> {
    update(&f.ic, f.handle, person(1), "register_handle", (input,))
}

// Retries an unknown charge with the original ledger arguments.
fn commit(f: &Fixture, input: &Registration) -> Result<HandleOperation> {
    update(
        &f.ic,
        f.handle,
        person(1),
        "commit_handle",
        (&input.intent.account_id, input.intent.op_id),
    )
}

fn measure<T>(f: &Fixture, history: usize, method: &str, run: impl FnOnce() -> T) -> T {
    let before = f.ic.cycle_balance(f.handle);
    let result = run();
    println!(
        "handle_cycles history={history} method={method} cycles={}",
        before - f.ic.cycle_balance(f.handle)
    );
    result
}

fn operation(f: &Fixture, input: &Registration) -> Result<HandleOperation> {
    query(
        &f.ic,
        f.handle,
        person(1),
        "get_handle_operation",
        (&input.intent.account_id, input.intent.op_id),
    )
}

fn legacy(f: &Fixture, name: &str) -> Result<Option<LegacyReservation>> {
    query(
        &f.ic,
        f.handle,
        person(1),
        "get_legacy_reservation",
        (name,),
    )
}

fn progress(f: &Fixture) -> SnapshotProgress {
    query(&f.ic, f.handle, person(1), "snapshot_progress", ())
}

fn with_max_pending(f: &Fixture, max_pending: u32) {
    f.ic.reinstall_canister(
        f.handle,
        wasm("dmsg_handle"),
        candid::encode_args((HandleInit {
            environment: Environment::Local,
            issuer_namespace: NAMESPACE.into(),
            user_homes: vec![f.user],
            registration_homes: vec![f.user],
            ledger: f.ledger,
            ledger_fee: 10,
            revenue: handle_revenue(),
            max_pending,
            governance: f.sns,
        },))
        .unwrap(),
        None,
    )
    .unwrap();
}

fn upgrade(f: &Fixture) {
    f.ic.upgrade_canister(
        f.handle,
        wasm("dmsg_handle"),
        candid::encode_args(()).unwrap(),
        None,
    )
    .unwrap();
}

// One [0]/[1] label per bucket bit, then the name.
fn handle_path(name: &str) -> Vec<Vec<u8>> {
    let bucket = handle_bucket(name);
    (0..HANDLE_BUCKET_BITS)
        .map(|i| vec![((bucket >> (HANDLE_BUCKET_BITS - 1 - i)) & 1) as u8])
        .chain([name.as_bytes().to_vec()])
        .collect()
}

fn verify_names(f: &Fixture, expected: &[HandleRecord]) {
    let mut handles: Vec<_> = expected.iter().map(|r| r.handle.to_uppercase()).collect();
    handles.push("missing".into());
    let batch: Result<CertifiedBatch> = query(
        &f.ic,
        f.handle,
        person(99),
        "resolve_handle_certified",
        (handles,),
    );
    let batch = batch.unwrap();
    assert_eq!(batch.canister, f.handle);
    assert_eq!(batch.entries.len(), expected.len() + 1);
    let cert: ic_certification::Certificate = cbor2::from_slice(&batch.certificate).unwrap();
    for (index, entry) in batch.entries.iter().enumerate() {
        let witness: ic_certification::HashTree = cbor2::from_slice(&entry.witness).unwrap();
        assert_eq!(
            cert.tree.lookup_path([
                b"canister".as_slice(),
                f.handle.as_slice(),
                b"certified_data".as_slice(),
            ]),
            ic_certification::LookupResult::Found(&witness.digest())
        );
        if let Some(record) = expected.get(index) {
            assert_eq!(entry.key.as_ref(), record.handle.as_bytes());
            assert_eq!(entry.value.as_ref().unwrap().as_ref(), canonical(record));
            assert_eq!(
                witness.lookup_path(handle_path(&record.handle)),
                ic_certification::LookupResult::Found(entry.value.as_ref().unwrap())
            );
        } else {
            assert!(entry.value.is_none());
            assert_eq!(
                witness.lookup_path(handle_path("missing")),
                ic_certification::LookupResult::Absent
            );
        }
    }
}

#[test]
fn handle_snapshot_import_validates_the_whole_batch_before_writing() {
    let f = Fixture::new();
    let entries: Vec<_> = ["alpha", "beta"]
        .into_iter()
        .map(|name| LegacyReservation {
            handle: name.into(),
            legacy_owner: person(1),
            legacy_name_principal: None,
            frozen_admins: vec![],
            quarantined: false,
        })
        .collect();
    let snapshot = LegacySnapshot {
        source_canister: person(80),
        snapshot_id: Hash::new([5; 32]),
        freeze_version: 1,
        event_tip: Hash::new([7; 32]),
        count: 2,
        entries_digest: entries.iter().fold(Hash::new([0; 32]), |tip, entry| {
            digest("dmsg/legacy-entry/v1", &(tip, entry))
        }),
    };
    let started: Result<()> = update(
        &f.ic,
        f.handle,
        Principal::anonymous(),
        "begin_legacy_snapshot",
        (snapshot.clone(),),
    );
    started.unwrap();
    let import = |offset: u64, entries: Vec<LegacyReservation>| -> Result<SnapshotProgress> {
        update(
            &f.ic,
            f.handle,
            Principal::anonymous(),
            "import_legacy_handles",
            (snapshot.snapshot_id, offset, entries),
        )
    };
    assert!(import(0, vec![entries[1].clone(), entries[0].clone()]).is_err());
    // A frozen administrator claims as a caller, so it must be authenticated.
    let mut anonymous_admin = entries[0].clone();
    anonymous_admin.frozen_admins = vec![Principal::anonymous()];
    assert_eq!(import(0, vec![anonymous_admin]), Err(Error::AuthRequired));
    // A later batch cannot run before its predecessor and leave a gap.
    assert_eq!(
        import(1, vec![entries[1].clone()]),
        Err(Error::VersionConflict)
    );
    assert_eq!(legacy(&f, "alpha"), Ok(None));
    assert_eq!(legacy(&f, "beta"), Ok(None));
    assert_eq!(progress(&f).imported, 0);
    assert_eq!(import(0, vec![entries[0].clone()]).unwrap().imported, 1);
    let replay = import(0, vec![entries[0].clone()]).unwrap();
    assert_eq!(replay.imported, 1);
    let mut conflict = entries[0].clone();
    conflict.legacy_owner = person(2);
    assert!(matches!(
        import(0, vec![conflict]),
        Err(Error::IdempotencyConflict)
    ));
    // Retry an overlap and append the suffix exactly once.
    let complete = import(0, entries.clone()).unwrap();
    assert_eq!(complete.imported, 2);
    assert_eq!(complete.rolling_digest, snapshot.entries_digest);
    upgrade(&f);
    assert_eq!(import(0, entries.clone()).unwrap().imported, 2);
    let sealed: Result<SnapshotProgress> = update(
        &f.ic,
        f.handle,
        Principal::anonymous(),
        "seal_legacy_snapshot",
        (),
    );
    assert!(sealed.unwrap().sealed);
    assert!(matches!(import(0, entries), Err(Error::VersionConflict)));
}

#[test]
fn handle_unknown_charges_keep_locks_across_time_and_upgrade() {
    let f = Fixture::new();
    // Exercise the global counter as well as the per-account set at capacity.
    with_max_pending(&f, 1);
    let owner = f.create(1);
    let other = f.create(2);
    seal_snapshot(&f, &[]);
    f.mint(person(1), price("first") + price("rejected"));
    f.approve_handle(person(1), price("first"));
    let unknown = registration(&f, &owner, "first", 1);
    authorize(&f, 1, &unknown.intent);
    void(
        &f.ic,
        f.ledger,
        Principal::anonymous(),
        "lose_next_response",
        (),
    );
    assert_eq!(register(&f, &unknown), Err(Error::ExecutionUnknown));
    let pending = operation(&f, &unknown).unwrap();
    assert_eq!(pending.phase, HandlePhase::ChargeUnknown);
    let same_owner = registration(&f, &owner, "second", 2);
    let other_owner = registration(&f, &other, "other", 3);
    // No authorization exists for these requests: the quota must reject them
    // locally, before user calls that would instead return NotFound.
    for input in [&same_owner, &other_owner] {
        assert_eq!(register(&f, input), Err(Error::QuotaExceeded));
        assert_eq!(operation(&f, input), Err(Error::NotFound));
    }
    assert_eq!(register(&f, &unknown).unwrap(), pending);
    f.ic.advance_time(Duration::from_secs(16 * 60));
    upgrade(&f);
    assert_eq!(register(&f, &other_owner), Err(Error::QuotaExceeded));
    let paid = commit(&f, &unknown).unwrap(); // ledger Duplicate, original timestamp
    assert_eq!(paid.phase, HandlePhase::Committed);
    assert_eq!(paid.ledger_block, Some(0));
    assert_eq!(commit(&f, &unknown).unwrap(), paid);
    assert_eq!(register(&f, &unknown).unwrap(), paid);
    let balance: Nat = query(
        &f.ic,
        f.ledger,
        person(1),
        "icrc1_balance_of",
        (unknown.payer,),
    );
    assert_eq!(balance, Nat::from(price("rejected")));

    // A definitive failure releases both locks exactly once and appends no event.
    let rejected = registration(&f, &owner, "rejected", 4);
    authorize(&f, 1, &rejected.intent);
    assert!(
        matches!(register(&f, &rejected), Err(Error::Unavailable(ref reason)) if reason.contains("allowance"))
    );
    let failed = operation(&f, &rejected).unwrap();
    assert!(matches!(failed.phase, HandlePhase::Rejected { .. }));
    assert_eq!(register(&f, &rejected).unwrap(), failed);
    assert_eq!(commit(&f, &rejected), Err(Error::VersionConflict));
    let absent: Option<HandleEvent> =
        query(&f.ic, f.handle, person(1), "get_handle_event", (1u64,));
    assert_eq!(absent, None);
    f.approve_handle(person(1), price("rejected"));
    let next = registration(&f, &other, "rejected", 5);
    authorize(&f, 2, &next.intent);
    assert_eq!(register(&f, &next).unwrap().phase, HandlePhase::Committed);
}

#[test]
fn handle_concurrent_registrations_charge_once_and_rebuild_certificates() {
    let f = Fixture::new();
    let owner = f.create(1);
    let snapshot = seal_snapshot(&f, &[]);
    let total = price("alpha") + price("beta") + price("gamma");
    f.mint(person(1), total);
    f.approve_handle(person(1), total);
    let inputs = [
        registration(&f, &owner, "alpha", 1),
        registration(&f, &owner, "beta", 2),
    ];
    for input in &inputs {
        authorize(&f, 1, &input.intent);
    }
    let submit = |input: &Registration| {
        f.ic.submit_call(
            f.handle,
            person(1),
            "register_handle",
            candid::encode_args((input,)).unwrap(),
        )
        .unwrap()
    };
    let calls: Vec<_> = inputs.iter().map(submit).collect();
    let results: Vec<Result<HandleOperation>> = calls
        .into_iter()
        .map(|call| candid::decode_one(&f.ic.await_call(call).unwrap()).unwrap())
        .collect();
    // An account holds at most one unresolved charge.
    assert_eq!(
        results
            .iter()
            .filter(|r| r.as_ref().is_ok_and(|o| o.phase == HandlePhase::Committed))
            .count(),
        1
    );
    assert_eq!(
        results
            .iter()
            .filter(|r| **r == Err(Error::QuotaExceeded))
            .count(),
        1
    );
    let winner = results.iter().position(|r| r.is_ok()).unwrap();
    assert_eq!(
        register(&f, &inputs[winner]).unwrap().phase,
        HandlePhase::Committed
    );
    assert_eq!(
        register(&f, &inputs[1 - winner]).unwrap().phase,
        HandlePhase::Committed
    );
    let mut records = vec![];
    let mut previous = Hash::new([0; 32]);
    for sequence in 0..2u64 {
        let event: Option<HandleEvent> =
            query(&f.ic, f.handle, person(1), "get_handle_event", (sequence,));
        let event = event.unwrap();
        assert_eq!(event.sequence, sequence);
        assert_eq!(event.previous, previous);
        assert_eq!(event.legacy_snapshot, snapshot.snapshot_id);
        assert_eq!(event.to, owner);
        assert_eq!(event.version, 1);
        previous = digest("dmsg/handle-event/v1", &event);
        records.push(HandleRecord {
            display_handle: None,
            handle: event.handle,
            owner_account: owner,
            version: 1,
            event_tip: previous,
        });
    }
    verify_names(&f, &records);
    upgrade(&f);
    verify_names(&f, &records);
    let event: Option<HandleEvent> = query(&f.ic, f.handle, person(1), "get_handle_event", (1u64,));
    assert_eq!(digest("dmsg/handle-event/v1", &event.unwrap()), previous);
    let absent: Option<HandleEvent> =
        query(&f.ic, f.handle, person(1), "get_handle_event", (2u64,));
    assert_eq!(absent, None);
    // The same request submitted twice charges once, and the log's own
    // persisted length supplies the next sequence after upgrade.
    let next = registration(&f, &owner, "gamma", 3);
    authorize(&f, 1, &next.intent);
    let calls = [submit(&next), submit(&next)];
    for call in calls {
        let result: Result<HandleOperation> =
            candid::decode_one(&f.ic.await_call(call).unwrap()).unwrap();
        assert!(matches!(
            result.unwrap().phase,
            HandlePhase::Committed | HandlePhase::Charging
        ));
    }
    assert_eq!(register(&f, &next).unwrap().phase, HandlePhase::Committed);
    let event: Option<HandleEvent> = query(&f.ic, f.handle, person(1), "get_handle_event", (2u64,));
    let event = event.unwrap();
    assert_eq!(event.sequence, 2);
    assert_eq!(event.previous, previous);
    assert_eq!(event.handle, "gamma");
    let absent: Option<HandleEvent> =
        query(&f.ic, f.handle, person(1), "get_handle_event", (3u64,));
    assert_eq!(absent, None);
    let balance: Nat = query(
        &f.ic,
        f.ledger,
        person(1),
        "icrc1_balance_of",
        (next.payer,),
    );
    assert_eq!(balance, Nat::from(0u8));
    let oversized: Result<CertifiedBatch> = query(
        &f.ic,
        f.handle,
        person(1),
        "resolve_handle_certified",
        (vec!["alpha"; MAX_BATCH + 1],),
    );
    assert!(matches!(oversized, Err(Error::QuotaExceeded)));
}

// Use the same PocketIC, dependencies and build settings for both Wasm sets.
// Balance deltas cover dmsg_handle only, excluding user/ledger execution fees.
#[test]
#[ignore = "cycles comparison for dmsg_handle builds"]
fn handle_cycles_profile() {
    let f = Fixture::new();
    let owner = f.create(1);
    let entries: Vec<_> = (0..256)
        .map(|n| LegacyReservation {
            handle: format!("legacy{n:04}"),
            legacy_owner: person(1),
            legacy_name_principal: None,
            frozen_admins: vec![],
            quarantined: false,
        })
        .collect();
    let snapshot = seal_snapshot(&f, &entries);
    // A sealed snapshot deliberately rejects further import calls. Profile the
    // idempotent seal separately from name writes and registration retries.
    measure(&f, 0, "seal_retry", || {
        let r: Result<SnapshotProgress> = update(
            &f.ic,
            f.handle,
            Principal::anonymous(),
            "seal_legacy_snapshot",
            (),
        );
        assert_eq!(r.unwrap().rolling_digest, snapshot.entries_digest);
    });
    f.mint(person(1), 40 * price("newname"));
    f.approve_handle(person(1), 40 * price("newname"));
    for history in 0..17 {
        let input = registration(&f, &owner, &format!("name{history:04}"), history as u8 + 1);
        authorize(&f, 1, &input.intent);
        if [0, 8, 16].contains(&history) {
            measure(&f, history, "register", || register(&f, &input)).unwrap();
            measure(&f, history, "register_retry", || register(&f, &input)).unwrap();
            let taken = registration(&f, &owner, &input.intent.handle, history as u8 + 80);
            assert_eq!(
                measure(&f, history, "register_taken", || register(&f, &taken)),
                Err(Error::VersionConflict)
            );
        } else {
            register(&f, &input).unwrap();
        }
    }
    println!(
        "handle_storage names=17 legacy=256 stable_bytes={} wasm_bytes={}",
        f.ic.get_stable_memory(f.handle).len(),
        wasm("dmsg_handle").len()
    );
    measure(&f, 17, "upgrade", || upgrade(&f));
}

fn claim_intent(
    f: &Fixture,
    owner: &AccountId,
    snapshot: &LegacySnapshot,
    legacy: &LegacyReservation,
    nonce: u8,
) -> HandleIntent {
    HandleIntent {
        handle_canister: f.handle,
        action: HandleAction::ClaimLegacy,
        account_id: *owner,
        target_account: None,
        handle: legacy.handle.clone(),
        expected_version: 0,
        op_id: Hash::new([nonce; 32]),
        terms_digest: digest(
            "dmsg/legacy-claim/v1",
            &(snapshot.snapshot_id, legacy, owner),
        ),
    }
}

fn transfer_intents(
    f: &Fixture,
    owner: &AccountId,
    target: &AccountId,
    name: &str,
    version: u64,
    nonce: u8,
) -> (HandleIntent, HandleIntent) {
    let op_id = Hash::new([nonce; 32]);
    let from = HandleIntent {
        handle_canister: f.handle,
        action: HandleAction::Transfer,
        account_id: *owner,
        target_account: Some(*target),
        handle: name.into(),
        expected_version: version,
        op_id,
        terms_digest: digest(
            "dmsg/handle-transfer/v1",
            &(f.handle, name, owner, target, version, op_id),
        ),
    };
    let accept = HandleIntent {
        action: HandleAction::AcceptTransfer,
        account_id: *target,
        target_account: Some(*owner),
        ..from.clone()
    };
    (from, accept)
}

#[test]
fn handle_failed_charges_are_diagnostic_and_release_names_accounts_and_capacity() {
    let f = Fixture::new();
    with_max_pending(&f, 1);
    let owner = f.create(1);
    let other = f.create(2);
    seal_snapshot(&f, &[]);
    f.mint(person(1), 3 * price("allowance"));
    for (nonce, approved) in [(1, 0), (2, price("allowance") - 1)] {
        f.approve_handle(person(1), approved);
        let input = registration(&f, &owner, "allowance", nonce);
        authorize(&f, 1, &input.intent);
        let result = register(&f, &input);
        assert!(
            matches!(result, Err(Error::Unavailable(ref reason)) if reason.contains("allowance"))
        );
        let HandlePhase::Rejected { reason } = operation(&f, &input).unwrap().phase else {
            panic!("rejected")
        };
        assert!(reason.contains("allowance"));
    }
    f.approve_handle(person(1), price("allowance"));
    void(
        &f.ic,
        f.ledger,
        Principal::anonymous(),
        "reject_next_transfers",
        (1u32,),
    );
    let input = registration(&f, &owner, "allowance", 3);
    authorize(&f, 1, &input.intent);
    assert!(
        matches!(register(&f, &input), Err(Error::Unavailable(ref reason)) if reason.contains("temporarily"))
    );
    let rejected = operation(&f, &input).unwrap();
    assert!(matches!(rejected.phase, HandlePhase::Rejected { .. }));
    // The spent operation ID never charges again, even after upgrade.
    upgrade(&f);
    assert_eq!(register(&f, &input).unwrap(), rejected);
    assert_eq!(commit(&f, &input), Err(Error::VersionConflict));
    // Another account can buy the name at once: no unpaid lock or capacity remains.
    let next = registration(&f, &other, "allowance", 4);
    authorize(&f, 2, &next.intent);
    let paid = register(&f, &next).unwrap();
    assert_eq!(paid.phase, HandlePhase::Committed);
    assert_eq!(register(&f, &next).unwrap(), paid);
    let allowance: icrc_ledger_types::icrc2::allowance::Allowance = query(
        &f.ic,
        f.ledger,
        person(1),
        "icrc2_allowance",
        (icrc_ledger_types::icrc2::allowance::AllowanceArgs {
            account: next.payer,
            spender: account(f.handle),
        },),
    );
    assert_eq!(allowance.allowance, 0u64);
    let balance: Nat = query(
        &f.ic,
        f.ledger,
        person(1),
        "icrc1_balance_of",
        (next.payer,),
    );
    assert_eq!(balance, Nat::from(2 * price("allowance")));
}

#[test]
fn handle_fee_and_revenue_updates_only_affect_new_operations() {
    let f = Fixture::new();
    let owner = f.create(1);
    seal_snapshot(&f, &[]);
    f.mint(person(1), 3 * price("feechange"));
    f.approve_handle(person(1), 3 * price("feechange"));
    let denied: Result<()> = update(&f.ic, f.handle, person(99), "update_ledger_fee", (11u128,));
    assert_eq!(denied, Err(Error::Forbidden));
    void(
        &f.ic,
        f.ledger,
        Principal::anonymous(),
        "set_fee",
        (11u128,),
    );
    let changed: Result<()> = update(
        &f.ic,
        f.handle,
        Principal::anonymous(),
        "update_ledger_fee",
        (11u128,),
    );
    changed.unwrap();
    let config: HandleInit = query(&f.ic, f.handle, person(1), "get_handle_config", ());
    assert_eq!(config.ledger_fee, 11);
    // An approval prepared under the old quote must be prepared again.
    let old = registration(&f, &owner, "feechange", 1);
    authorize(&f, 1, &old.intent);
    assert_eq!(register(&f, &old), Err(Error::FeeBlocked));
    assert_eq!(operation(&f, &old), Err(Error::NotFound));
    let mut new = registration(&f, &owner, "feechange", 2);
    new.fee = 11;
    new.intent.terms_digest =
        charge_terms_digest(f.ledger, &new.payer, price("feechange") - 11, 11);
    authorize(&f, 1, &new.intent);
    void(
        &f.ic,
        f.ledger,
        Principal::anonymous(),
        "lose_next_response",
        (),
    );
    assert_eq!(register(&f, &new), Err(Error::ExecutionUnknown));
    let unknown = operation(&f, &new).unwrap();
    let changed: Result<()> = update(
        &f.ic,
        f.handle,
        Principal::anonymous(),
        "update_ledger_fee",
        (12u128,),
    );
    changed.unwrap();
    let moved: Result<()> = update(
        &f.ic,
        f.handle,
        Principal::anonymous(),
        "admin_set_revenue",
        (account(person(77)),),
    );
    moved.unwrap();
    void(
        &f.ic,
        f.ledger,
        Principal::anonymous(),
        "set_fee",
        (12u128,),
    );
    upgrade(&f);
    // Replays keep the original terms instead of requoting the current fee.
    assert_eq!(register(&f, &new).unwrap(), unknown);
    let result = commit(&f, &new).unwrap();
    assert_eq!(result.phase, HandlePhase::Committed);
    assert_eq!(result.registration.fee, 11);
    assert_eq!(result.payee, handle_revenue());
    assert_eq!(result.memo, unknown.memo);
    assert_eq!(result.created_at, unknown.created_at);
    let balance =
        |who: Account| -> Nat { query(&f.ic, f.ledger, person(1), "icrc1_balance_of", (who,)) };
    assert_eq!(
        balance(handle_revenue()),
        Nat::from(price("feechange") - 11)
    );
    assert_eq!(balance(account(person(77))), Nat::from(0u8));
}

// A second dmsg_user sharing the deployment's environment and namespace.
#[test]
fn handle_routes_authorizations_to_each_accounts_user_home() {
    let mut f = Fixture::new();
    seal_snapshot(&f, &[]);
    let first = f.user;
    let owner = f.create(1);
    let second = install_user_home(&f, f.commerce);
    f.user = second;
    let remote = f.create(2);
    // An account from an unlisted home has no route.
    let input = registration(&f, &remote, "remotename", 1);
    authorize(&f, 2, &input.intent);
    f.mint(person(1), 2 * price("remotename"));
    f.approve_handle(person(1), 2 * price("remotename"));
    assert_eq!(register(&f, &input), Err(Error::NotFound));

    let add = |caller: Principal, home: Principal| -> Result<()> {
        update(&f.ic, f.handle, caller, "admin_add_user_home", (home,))
    };
    let rendered: std::result::Result<String, String> = query(
        &f.ic,
        f.handle,
        person(9),
        "validate_admin_add_user_home",
        (second,),
    );
    assert!(
        rendered
            .unwrap()
            .starts_with(&format!("Add user home {second}"))
    );
    assert_eq!(add(person(9), second), Err(Error::Forbidden));
    assert_eq!(add(f.sns, Principal::anonymous()), Err(Error::AuthRequired));
    assert_eq!(add(f.sns, second), Ok(()));
    assert_eq!(add(f.sns, second), Ok(()));
    let rendered: std::result::Result<String, String> = query(
        &f.ic,
        f.handle,
        person(9),
        "validate_admin_add_user_home",
        (second,),
    );
    assert!(rendered.unwrap().ends_with("Already listed; no change."));
    let config: HandleInit = query(&f.ic, f.handle, person(1), "get_handle_config", ());
    assert_eq!(config.user_homes, vec![first, second]);

    // The same operation now reaches the account's own home.
    let paid = register(&f, &input).unwrap();
    assert_eq!(paid.phase, HandlePhase::Committed);
    // Each side of a transfer between homes is checked at its own home.
    let (from, accept) = transfer_intents(&f, &remote, &owner, "remotename", 1, 3);
    authorize(&f, 2, &from);
    f.user = first;
    authorize(&f, 1, &accept);
    let moved: Result<HandleRecord> = update(
        &f.ic,
        f.handle,
        person(1),
        "transfer_handle",
        (&from, &accept),
    );
    let moved = moved.unwrap();
    assert_eq!((moved.owner_account, moved.version), (owner, 2));
    verify_names(&f, &[moved]);
}

#[test]
fn handle_governance_runs_validated_admin_operations() {
    type Rendered = std::result::Result<String, String>;
    let f = Fixture::new();
    let owner = f.create(1);
    let entries: Vec<_> = ["alpha", "beta", "gamma"]
        .into_iter()
        .map(|name| LegacyReservation {
            handle: name.into(),
            legacy_owner: person(1),
            legacy_name_principal: None,
            frozen_admins: vec![],
            quarantined: false,
        })
        .collect();
    let snapshot = LegacySnapshot {
        source_canister: person(80),
        snapshot_id: Hash::new([5; 32]),
        freeze_version: 1,
        event_tip: Hash::new([7; 32]),
        count: 3,
        entries_digest: entries.iter().fold(Hash::new([0; 32]), |tip, entry| {
            digest("dmsg/legacy-entry/v1", &(tip, entry))
        }),
    };
    // Anyone may dry-run a payload; only controllers and governance execute it.
    let rendered: Rendered = query(
        &f.ic,
        f.handle,
        person(99),
        "validate_begin_legacy_snapshot",
        (snapshot.clone(),),
    );
    assert!(
        rendered
            .unwrap()
            .starts_with(&format!("Begin legacy snapshot {}", "05".repeat(32)))
    );
    let denied: Result<()> = update(
        &f.ic,
        f.handle,
        person(99),
        "begin_legacy_snapshot",
        (snapshot.clone(),),
    );
    assert_eq!(denied, Err(Error::Forbidden));
    let begun: Result<()> = update(
        &f.ic,
        f.handle,
        f.sns,
        "begin_legacy_snapshot",
        (snapshot.clone(),),
    );
    begun.unwrap();
    // Proposals run in adoption order, so a later batch is rejected before its
    // predecessor both when proposed and when executed.
    let later = (snapshot.snapshot_id, 2u64, vec![entries[2].clone()]);
    let early: Rendered = query(
        &f.ic,
        f.handle,
        f.sns,
        "validate_import_legacy_handles",
        later.clone(),
    );
    assert_eq!(early, Err("VersionConflict".into()));
    let early: Result<SnapshotProgress> = update(
        &f.ic,
        f.handle,
        f.sns,
        "import_legacy_handles",
        later.clone(),
    );
    assert_eq!(early, Err(Error::VersionConflict));
    assert_eq!(progress(&f).imported, 0);
    let first = (snapshot.snapshot_id, 0u64, entries[..2].to_vec());
    let rendered: Rendered = query(
        &f.ic,
        f.handle,
        f.sns,
        "validate_import_legacy_handles",
        first.clone(),
    );
    assert!(
        rendered
            .unwrap()
            .starts_with("Import legacy handles alpha..=beta at offset 0")
    );
    assert_eq!(progress(&f).imported, 0);
    let imported: Result<SnapshotProgress> =
        update(&f.ic, f.handle, f.sns, "import_legacy_handles", first);
    assert_eq!(imported.unwrap().imported, 2);
    let imported: Result<SnapshotProgress> =
        update(&f.ic, f.handle, f.sns, "import_legacy_handles", later);
    assert_eq!(imported.unwrap().rolling_digest, snapshot.entries_digest);
    let rendered: Rendered = query(&f.ic, f.handle, f.sns, "validate_seal_legacy_snapshot", ());
    rendered.unwrap();
    let sealed: Result<SnapshotProgress> =
        update(&f.ic, f.handle, f.sns, "seal_legacy_snapshot", ());
    assert!(sealed.unwrap().sealed);

    // Charges pay the revenue account directly; the registry holds nothing.
    let balance =
        |who: Account| -> Nat { query(&f.ic, f.ledger, person(1), "icrc1_balance_of", (who,)) };
    let (first, second) = ("collected", "rerouted");
    f.mint(person(1), price(first) + price(second));
    f.approve_handle(person(1), price(first) + price(second));
    let input = registration(&f, &owner, first, 1);
    authorize(&f, 1, &input.intent);
    let paid = register(&f, &input).unwrap();
    assert_eq!(
        (paid.phase, paid.payee),
        (HandlePhase::Committed, handle_revenue())
    );
    assert_eq!(balance(handle_revenue()), Nat::from(price(first) - 10));
    assert_eq!(balance(account(f.handle)), Nat::from(0u8));
    // Revenue may go anywhere except the registry, which cannot pay it out.
    for invalid in [account(f.handle), account(Principal::anonymous())] {
        let rendered: Rendered = query(
            &f.ic,
            f.handle,
            f.sns,
            "validate_admin_set_revenue",
            (invalid,),
        );
        assert!(rendered.is_err());
        let rejected: Result<()> = update(&f.ic, f.handle, f.sns, "admin_set_revenue", (invalid,));
        assert!(rejected.is_err());
    }
    let wallet = Account {
        owner: person(77),
        subaccount: Some([4; 32]),
    };
    let rendered: Rendered = query(
        &f.ic,
        f.handle,
        f.sns,
        "validate_admin_set_revenue",
        (wallet,),
    );
    assert!(rendered.unwrap().contains(&wallet.to_string()));
    let denied: Result<()> = update(&f.ic, f.handle, person(1), "admin_set_revenue", (wallet,));
    assert_eq!(denied, Err(Error::Forbidden));
    let set: Result<()> = update(&f.ic, f.handle, f.sns, "admin_set_revenue", (wallet,));
    set.unwrap();
    let same: Rendered = query(
        &f.ic,
        f.handle,
        f.sns,
        "validate_admin_set_revenue",
        (wallet,),
    );
    assert!(same.unwrap().ends_with("Same account; no change."));
    let input = registration(&f, &owner, second, 2);
    authorize(&f, 1, &input.intent);
    assert_eq!(register(&f, &input).unwrap().payee, wallet);
    assert_eq!(balance(wallet), Nat::from(price(second) - 10));
    assert_eq!(balance(handle_revenue()), Nat::from(price(first) - 10));
    assert_eq!(balance(account(f.handle)), Nat::from(0u8));

    let rejected: Rendered = query(
        &f.ic,
        f.handle,
        f.sns,
        "validate_update_ledger_fee",
        (MIN_HANDLE_PRICE,),
    );
    assert_eq!(rejected, Err("FeeBlocked".into()));
    let changed: Result<()> = update(&f.ic, f.handle, f.sns, "update_ledger_fee", (11u128,));
    changed.unwrap();
    let config: HandleInit = query(&f.ic, f.handle, person(1), "get_handle_config", ());
    assert_eq!(
        (config.ledger_fee, config.revenue, config.governance),
        (11, wallet, f.sns)
    );
}

#[test]
fn handle_legacy_lookups_and_frozen_admin_claims_survive_upgrade() {
    let f = Fixture::new();
    let owner = f.create(1);
    let entries = vec![
        LegacyReservation {
            handle: "namedowner".into(),
            legacy_owner: person(80),
            legacy_name_principal: Some(person(80)),
            frozen_admins: vec![person(1)],
            quarantined: false,
        },
        LegacyReservation {
            handle: "quarantined".into(),
            legacy_owner: person(1),
            legacy_name_principal: None,
            frozen_admins: vec![],
            quarantined: true,
        },
    ];
    let snapshot = seal_snapshot(&f, &entries);
    for upgraded in [false, true] {
        if upgraded {
            upgrade(&f);
        }
        assert_eq!(legacy(&f, "NAMEDOWNER"), Ok(Some(entries[0].clone())));
        assert_eq!(legacy(&f, "missing"), Ok(None));
        // Frozen records stay out of the certified tree because every claim
        // rechecks the exact record on chain. With no names yet, the empty
        // tree still proves absence, before and after an upgrade.
        assert!(progress(&f).sealed);
        verify_names(&f, &[]);
        let batch: Result<CertifiedBatch> = query(
            &f.ic,
            f.handle,
            person(1),
            "resolve_handle_certified",
            (vec!["namedowner".to_string()],),
        );
        assert!(batch.unwrap().entries[0].value.is_none());
    }
    for (n, entry) in entries.iter().enumerate() {
        let intent = claim_intent(&f, &owner, &snapshot, entry, n as u8 + 1);
        authorize(&f, 1, &intent);
        for caller in [person(2), person(80)] {
            let result: Result<HandleRecord> = update(
                &f.ic,
                f.handle,
                caller,
                "claim_legacy_handle",
                (&intent, snapshot.snapshot_id),
            );
            assert_eq!(
                result,
                Err(if entry.quarantined {
                    Error::Locked
                } else {
                    Error::Forbidden
                })
            );
        }
        let result: Result<HandleRecord> = update(
            &f.ic,
            f.handle,
            person(1),
            "claim_legacy_handle",
            (&intent, snapshot.snapshot_id),
        );
        if entry.quarantined {
            assert_eq!(result, Err(Error::Locked));
        } else {
            assert_eq!(result.unwrap().owner_account, owner);
        }
    }
}

#[test]
fn handle_batched_transfer_checks_both_approvals_and_commits_once() {
    let f = Fixture::new();
    let owner = f.create(1);
    let target = f.create(2);
    let legacy = LegacyReservation {
        handle: "transfername".into(),
        legacy_owner: person(1),
        legacy_name_principal: None,
        frozen_admins: vec![],
        quarantined: false,
    };
    let snapshot = seal_snapshot(&f, std::slice::from_ref(&legacy));
    let claim = claim_intent(&f, &owner, &snapshot, &legacy, 1);
    authorize(&f, 1, &claim);
    let result: Result<HandleRecord> = update(
        &f.ic,
        f.handle,
        person(1),
        "claim_legacy_handle",
        (claim, snapshot.snapshot_id),
    );
    result.unwrap();
    let names = |account: &AccountId| -> Vec<String> {
        let r: Result<Vec<HandleRecord>> = query(
            &f.ic,
            f.handle,
            person(9),
            "account_handles",
            (account, None::<String>, 64u16),
        );
        r.unwrap().into_iter().map(|r| r.handle).collect()
    };
    assert_eq!(names(&owner), vec!["transfername".to_string()]);
    assert!(names(&target).is_empty());
    let (from, accept) = transfer_intents(&f, &owner, &target, "transfername", 1, 2);
    authorize(&f, 1, &from);
    // Either side reads whether the other has authorized, and until when.
    let authorized = |account: &AccountId| -> Option<u64> {
        let r: Result<Option<u64>> = query(
            &f.ic,
            f.user,
            person(9),
            "get_handle_authorization",
            (account, from.op_id),
        );
        r.unwrap()
    };
    assert_eq!(
        authorized(&owner),
        Some(time(&f.ic) + dmsg_types::handle::TRANSFER_AUTHORIZATION_MS)
    );
    assert_eq!(authorized(&target), None);
    let denied: Result<HandleRecord> = update(
        &f.ic,
        f.handle,
        person(1),
        "transfer_handle",
        (&from, &accept),
    );
    assert_eq!(denied, Err(Error::NotFound));
    // Renew only the receiver. The expired sender still rejects the whole pair.
    f.ic.advance_time(Duration::from_millis(
        dmsg_types::handle::TRANSFER_AUTHORIZATION_MS + 1_000,
    ));
    // A query reads the time of the last executed round.
    f.ic.tick();
    assert_eq!(authorized(&owner), None);
    authorize(&f, 2, &accept);
    let expired: Result<HandleRecord> = update(
        &f.ic,
        f.handle,
        person(1),
        "transfer_handle",
        (&from, &accept),
    );
    assert_eq!(expired, Err(Error::Expired));
    authorize(&f, 1, &from);
    assert_refused(
        &f.ic,
        f.user,
        person(1),
        "consume_handle_transfer_authorizations",
        (&from, &accept),
    );
    let calls: Vec<_> = (0..2)
        .map(|_| {
            f.ic.submit_call(
                f.handle,
                person(1),
                "transfer_handle",
                candid::encode_args((&from, &accept)).unwrap(),
            )
            .unwrap()
        })
        .collect();
    for call in calls {
        let result: Result<HandleRecord> =
            candid::decode_one(&f.ic.await_call(call).unwrap()).unwrap();
        assert_eq!(result.unwrap().version, 2);
    }
    let absent: Option<HandleEvent> =
        query(&f.ic, f.handle, person(1), "get_handle_event", (2u64,));
    assert!(absent.is_none());
    upgrade(&f);
    let replay: Result<HandleRecord> = update(
        &f.ic,
        f.handle,
        person(1),
        "transfer_handle",
        (&from, &accept),
    );
    assert_eq!(replay.unwrap().owner_account, target);
    // The owner index follows the name to its new account.
    assert!(names(&owner).is_empty());
    assert_eq!(names(&target), vec!["transfername".to_string()]);
}

// Measures deployed public endpoints, without a privileged seeding API. Frozen
// legacy names stay out of the heap certification tree; active names rebuild it.
#[test]
#[ignore = "legacy and active-name capacity profile"]
fn handle_scale_profile() {
    for (legacy_names, active) in [(1_000usize, 17usize), (10_000, 17), (1_000, 1_017)] {
        let f = Fixture::new();
        let owner = f.create(1);
        let target = f.create(2);
        let entries: Vec<_> = (0..legacy_names)
            .map(|n| LegacyReservation {
                handle: format!("legacy{n:05}"),
                legacy_owner: person(1),
                legacy_name_principal: None,
                frozen_admins: vec![],
                quarantined: false,
            })
            .collect();
        seal_snapshot(&f, &entries);
        let total = active as u128 * price("scale0000");
        f.mint(person(1), total);
        f.approve_handle(person(1), total);
        let label = format!("legacy={legacy_names} active={active}");
        for n in 0..active {
            let mut input = registration(&f, &owner, &format!("scale{n:04}"), 0);
            let mut op_id = [1; 32];
            op_id[..8].copy_from_slice(&(n as u64).to_be_bytes());
            input.intent.op_id = Hash::new(op_id);
            // An account keeps at most 32 live one-minute handle authorizations.
            if n % 30 == 29 {
                f.ic.advance_time(Duration::from_secs(61));
            }
            authorize(&f, 1, &input.intent);
            if n + 1 == active {
                measure(&f, active, &format!("scale_register {label}"), || {
                    register(&f, &input)
                })
                .unwrap();
            } else {
                register(&f, &input).unwrap();
            }
        }
        let (from, accept) = transfer_intents(&f, &owner, &target, "scale0000", 1, 100);
        authorize(&f, 1, &from);
        authorize(&f, 2, &accept);
        let result: Result<HandleRecord> =
            measure(&f, active, &format!("scale_transfer {label}"), || {
                update(
                    &f.ic,
                    f.handle,
                    person(1),
                    "transfer_handle",
                    (&from, &accept),
                )
            });
        assert_eq!(result.unwrap().version, 2);
        let found = legacy(&f, "legacy00000");
        let bytes = candid::encode_one(&found).unwrap().len();
        assert!(found.unwrap().is_some());
        let names: Result<CertifiedBatch> = query(
            &f.ic,
            f.handle,
            person(1),
            "resolve_handle_certified",
            (vec!["scale0000", "missing"],),
        );
        assert_eq!(names.unwrap().entries.len(), 2);
        let status = f.ic.canister_status(f.handle, None).unwrap();
        println!(
            "handle_scale {label} heap_bytes={} stable_bytes={} legacy_response_bytes={bytes}",
            status.memory_metrics.wasm_memory_size, status.memory_metrics.stable_memory_size
        );
        measure(&f, active, &format!("scale_upgrade {label}"), || {
            upgrade(&f)
        });
        // The first upgrade after a long run can include a one-off charge that
        // does not recur; an install-code rate limit also applies right after it.
        f.ic.advance_time(Duration::from_secs(600));
        for _ in 0..20 {
            f.ic.tick();
        }
        measure(&f, active, &format!("scale_upgrade_repeat {label}"), || {
            upgrade(&f)
        });
        assert!(legacy(&f, "legacy00000").unwrap().is_some());
        verify_names(
            &f,
            &[record_of(&f, "scale0001"), record_of(&f, "scale0000")],
        );
    }
}

fn record_of(f: &Fixture, name: &str) -> HandleRecord {
    let batch: Result<CertifiedBatch> = query(
        &f.ic,
        f.handle,
        person(1),
        "resolve_handle_certified",
        (vec![name],),
    );
    decode_canonical(batch.unwrap().entries[0].value.as_ref().unwrap()).unwrap()
}

#[test]
#[ignore = "requires pre-casing Wasm; run scripts/test-dmsg-principal-upgrade.sh"]
fn handle_display_casing_survives_old_schema_upgrade() {
    let f = Fixture::with_identity_modules(
        true,
        |_| {},
        [
            wasm("dmsg_user"),
            wasm("dmsg_directory"),
            super::principal_upgrade::old_wasm("dmsg_handle"),
        ],
    );
    let owner = f.create(1);
    let target = f.create(2);
    seal_snapshot(&f, &[]);
    // Both earlier names become reserved at upgrade, including the unresolved charge.
    let old_name = "support";
    let pending_name = "dmsg_pending";
    let total = price(old_name) + price(pending_name) + price("mixedcase");
    f.mint(person(1), total);
    f.approve_handle(person(1), total);
    let before = registration(&f, &owner, old_name, 80);
    authorize(&f, 1, &before.intent);
    let committed = register(&f, &before).unwrap();
    let original = record_of(&f, old_name);
    assert!(original.display_handle.is_none());
    let pending = registration(&f, &owner, pending_name, 81);
    authorize(&f, 1, &pending.intent);
    void(
        &f.ic,
        f.ledger,
        Principal::anonymous(),
        "lose_next_response",
        (),
    );
    assert_eq!(register(&f, &pending), Err(Error::ExecutionUnknown));
    let pending_before = operation(&f, &pending).unwrap();

    upgrade(&f);
    assert_eq!(record_of(&f, &old_name.to_ascii_uppercase()), original);
    verify_names(&f, std::slice::from_ref(&original));
    assert_eq!(register(&f, &before).unwrap(), committed);
    assert_eq!(operation(&f, &pending).unwrap(), pending_before);
    assert_eq!(commit(&f, &pending).unwrap().phase, HandlePhase::Committed);
    assert!(record_of(&f, pending_name).display_handle.is_none());

    let mut mixed = registration(&f, &owner, "mixedcase", 82);
    mixed.display_handle = Some("MixedCase".into());
    mixed.intent.terms_digest = registration_terms_digest(
        f.ledger,
        &mixed.payer,
        price("mixedcase") - 10,
        10,
        mixed.display_handle.as_deref(),
    );
    authorize(&f, 1, &mixed.intent);
    let mut changed = mixed.clone();
    changed.display_handle = Some("MIXEDCASE".into());
    assert_eq!(register(&f, &changed), Err(Error::IntegrityFailed));
    changed.display_handle = Some("OtherName".into());
    assert!(matches!(
        register(&f, &changed),
        Err(Error::InvalidInput(_))
    ));
    let paid = register(&f, &mixed).unwrap();
    assert_eq!(paid.phase, HandlePhase::Committed);
    assert_eq!(register(&f, &mixed).unwrap(), paid);
    let record = record_of(&f, "mIxEdCaSe");
    assert_eq!(record.handle, "mixedcase");
    assert_eq!(record.display_handle.as_deref(), Some("MixedCase"));
    let proof: Result<CertifiedBatch> = query(
        &f.ic,
        f.handle,
        person(99),
        "resolve_handle_certified",
        (vec!["MIXEDCASE"],),
    );
    let path = handle_path("mixedcase");
    let path: Vec<&[u8]> = path.iter().map(Vec::as_slice).collect();
    assert_eq!(
        dmsg_client::certified::certified_path(
            &proof.unwrap(),
            b"mixedcase",
            &path,
            f.handle,
            &f.ic.root_key().unwrap(),
            time(&f.ic)
        )
        .unwrap(),
        Some(canonical(&record))
    );
    // Another spelling is the same name and cannot be charged as a new one.
    let mut duplicate = registration(&f, &owner, "mixedcase", 83);
    duplicate.display_handle = Some("mIxEdCaSe".into());
    duplicate.intent.terms_digest = registration_terms_digest(
        f.ledger,
        &duplicate.payer,
        price("mixedcase") - 10,
        10,
        duplicate.display_handle.as_deref(),
    );
    authorize(&f, 1, &duplicate.intent);
    assert_eq!(register(&f, &duplicate), Err(Error::VersionConflict));
    let balance: Nat = query(
        &f.ic,
        f.ledger,
        person(1),
        "icrc1_balance_of",
        (mixed.payer,),
    );
    assert_eq!(balance, Nat::from(0u64));

    let (from, accept) = transfer_intents(&f, &owner, &target, "mixedcase", 1, 84);
    authorize(&f, 1, &from);
    authorize(&f, 2, &accept);
    let moved: Result<HandleRecord> = update(
        &f.ic,
        f.handle,
        person(1),
        "transfer_handle",
        (&from, &accept),
    );
    let moved = moved.unwrap();
    assert_eq!(moved.display_handle, record.display_handle);
    assert_eq!(moved.owner_account, target);
    upgrade(&f);
    assert_eq!(record_of(&f, "mixedcase"), moved);
    assert_eq!(record_of(&f, old_name), original);
    verify_names(&f, &[original, moved]);
}

#[test]
fn handle_claim_receipts_survive_transfer_and_reject_other_operations() {
    let f = Fixture::new();
    let owner = f.create(1);
    let target = f.create(2);
    let entries: Vec<_> = ["claimone", "claimtwo"]
        .into_iter()
        .map(|name| LegacyReservation {
            handle: name.into(),
            legacy_owner: person(1),
            legacy_name_principal: None,
            frozen_admins: vec![],
            quarantined: false,
        })
        .collect();
    let snapshot = seal_snapshot(&f, &entries);
    let claim = claim_intent(&f, &owner, &snapshot, &entries[0], 1);
    authorize(&f, 1, &claim);
    let run = |intent: &HandleIntent| -> Result<HandleRecord> {
        update(
            &f.ic,
            f.handle,
            person(1),
            "claim_legacy_handle",
            (intent, snapshot.snapshot_id),
        )
    };
    let calls: Vec<_> = (0..2)
        .map(|_| {
            f.ic.submit_call(
                f.handle,
                person(1),
                "claim_legacy_handle",
                candid::encode_args((&claim, snapshot.snapshot_id)).unwrap(),
            )
            .unwrap()
        })
        .collect();
    let results: Vec<Result<HandleRecord>> = calls
        .into_iter()
        .map(|call| candid::decode_one(&f.ic.await_call(call).unwrap()).unwrap())
        .collect();
    let original = results[0].clone().unwrap();
    assert_eq!(results[1], Ok(original.clone()));
    let mut other_op = claim.clone();
    other_op.op_id = Hash::new([99; 32]);
    assert_eq!(run(&other_op), Err(Error::IdempotencyConflict));
    // Reusing the same operation for another reserved name cannot return its receipt.
    let other_name = claim_intent(&f, &owner, &snapshot, &entries[1], 1);
    assert_eq!(run(&other_name), Err(Error::IdempotencyConflict));
    let (from, accept) = transfer_intents(&f, &owner, &target, "claimone", 1, 2);
    authorize(&f, 1, &from);
    authorize(&f, 2, &accept);
    let moved: Result<HandleRecord> = update(
        &f.ic,
        f.handle,
        person(1),
        "transfer_handle",
        (&from, &accept),
    );
    assert_eq!(moved.unwrap().version, 2);
    upgrade(&f);
    assert_eq!(run(&claim), Ok(original));
    assert_eq!(run(&other_op), Err(Error::IdempotencyConflict));
    let end: Option<HandleEvent> = query(&f.ic, f.handle, person(1), "get_handle_event", (2u64,));
    assert_eq!(end, None);
    assert_eq!(record_of(&f, "claimone").owner_account, target);
}

#[test]
fn handle_charging_recovers_after_upgrade_with_or_without_a_committed_debit() {
    for reject_first in [false, true] {
        let f = Fixture::new();
        with_max_pending(&f, 1);
        let owner = f.create(1);
        seal_snapshot(&f, &[]);
        let input = registration(&f, &owner, "upgradename", 1);
        let total = 2 * price("upgradename");
        f.mint(person(1), total);
        f.approve_handle(person(1), total);
        authorize(&f, 1, &input.intent);
        if reject_first {
            void(
                &f.ic,
                f.ledger,
                Principal::anonymous(),
                "reject_next_transfers",
                (1u32,),
            );
        }
        void(
            &f.ic,
            f.ledger,
            Principal::anonymous(),
            "delay_next_response",
            (10u8,),
        );
        f.ic.submit_call(
            f.handle,
            person(1),
            "register_handle",
            candid::encode_args((&input,)).unwrap(),
        )
        .unwrap();
        let mut charging = None;
        for _ in 0..10 {
            f.ic.tick();
            if let Ok(o) = operation(&f, &input)
                && o.phase == HandlePhase::Charging
            {
                charging = Some(o);
                break;
            }
        }
        let before = charging.expect("observe the in-flight charge");
        upgrade(&f);
        for _ in 0..20 {
            f.ic.tick();
        }
        assert_eq!(operation(&f, &input).unwrap().phase, HandlePhase::Charging);
        let paid = commit(&f, &input).unwrap();
        assert_eq!(paid.phase, HandlePhase::Committed);
        assert_eq!(paid.memo, before.memo);
        assert_eq!(paid.created_at, before.created_at);
        assert_eq!(paid.ledger_block, Some(0));
        assert_eq!(commit(&f, &input), Ok(paid));
        let balance: Nat = query(
            &f.ic,
            f.ledger,
            person(1),
            "icrc1_balance_of",
            (input.payer,),
        );
        assert_eq!(balance, Nat::from(price("upgradename")));
        let end: Option<HandleEvent> =
            query(&f.ic, f.handle, person(1), "get_handle_event", (1u64,));
        assert_eq!(end, None);
        let next = registration(&f, &owner, "nextupgrade", 2);
        authorize(&f, 1, &next.intent);
        assert_eq!(register(&f, &next).unwrap().phase, HandlePhase::Committed);
    }
}

fn reconcile(f: &Fixture, input: &Registration, block: u64) -> Result<HandleOperation> {
    update(
        &f.ic,
        f.handle,
        person(99),
        "reconcile_handle_charge",
        (&input.intent.account_id, input.intent.op_id, block),
    )
}

#[test]
fn handle_reconciliation_rejects_mismatched_evidence_without_changing_state() {
    use icrc_ledger_types::{
        icrc::generic_value::ICRC3Value as Value,
        icrc3::blocks::{GetBlocksRequest, GetBlocksResult},
    };
    let f = Fixture::new();
    with_max_pending(&f, 1);
    let owner = f.create(1);
    seal_snapshot(&f, &[]);
    let input = registration(&f, &owner, "evidence", 1);
    f.mint(person(1), 2 * price("evidence"));
    f.approve_handle(person(1), 2 * price("evidence"));
    authorize(&f, 1, &input.intent);
    void(
        &f.ic,
        f.ledger,
        Principal::anonymous(),
        "lose_next_response",
        (),
    );
    assert_eq!(register(&f, &input), Err(Error::ExecutionUnknown));
    let original = operation(&f, &input).unwrap();
    let blocks: GetBlocksResult = query(
        &f.ic,
        f.ledger,
        person(1),
        "icrc3_get_blocks",
        (vec![GetBlocksRequest {
            start: 0u64.into(),
            length: 1u64.into(),
        }],),
    );
    let correct = blocks.blocks[0].block.clone();
    for (field, value) in [
        (
            "from",
            Value::Array(vec![Value::Blob(person(2).as_slice().to_vec().into())]),
        ),
        (
            "to",
            Value::Array(vec![Value::Blob(person(2).as_slice().to_vec().into())]),
        ),
        (
            "spender",
            Value::Array(vec![Value::Blob(person(2).as_slice().to_vec().into())]),
        ),
        ("amt", Value::Nat((original.amount + 1).into())),
        ("memo", Value::Blob(vec![0; 32].into())),
        (
            "ts",
            Value::Nat((millis_to_nanos(original.created_at).unwrap() + 1).into()),
        ),
    ] {
        let mut wrong = correct.clone();
        let Value::Map(fields) = &mut wrong else {
            panic!("block")
        };
        let Value::Map(tx) = fields.get_mut("tx").unwrap() else {
            panic!("tx")
        };
        tx.insert(field.into(), value);
        void(
            &f.ic,
            f.ledger,
            Principal::anonymous(),
            "replace_block",
            (0u64, wrong),
        );
        assert_eq!(
            reconcile(&f, &input, 0),
            Err(Error::IntegrityFailed),
            "{field}"
        );
        assert_eq!(operation(&f, &input), Ok(original.clone()));
        let end: Option<HandleEvent> =
            query(&f.ic, f.handle, person(1), "get_handle_event", (0u64,));
        assert_eq!(end, None);
    }
    void(
        &f.ic,
        f.ledger,
        Principal::anonymous(),
        "replace_block",
        (0u64, correct),
    );
    // The original sender timestamp is now outside the ledger replay window.
    f.ic.advance_time(Duration::from_secs(25 * 60 * 60));
    assert_eq!(commit(&f, &input), Err(Error::ExecutionUnknown));
    let calls: Vec<_> = (0..2)
        .map(|_| {
            f.ic.submit_call(
                f.handle,
                person(99),
                "reconcile_handle_charge",
                candid::encode_args((&owner, input.intent.op_id, 0u64)).unwrap(),
            )
            .unwrap()
        })
        .collect();
    for call in calls {
        let result: Result<HandleOperation> =
            candid::decode_one(&f.ic.await_call(call).unwrap()).unwrap();
        assert!(
            result
                .as_ref()
                .is_ok_and(|o| o.phase == HandlePhase::Committed)
                || result == Err(Error::Pending)
        );
    }
    let paid = reconcile(&f, &input, 0).unwrap();
    assert_eq!(paid.phase, HandlePhase::Committed);
    assert_eq!(reconcile(&f, &input, 0), Ok(paid));
    let next = registration(&f, &owner, "afterevidence", 2);
    authorize(&f, 1, &next.intent);
    assert_eq!(register(&f, &next).unwrap().phase, HandlePhase::Committed);
    let end: Option<HandleEvent> = query(&f.ic, f.handle, person(1), "get_handle_event", (2u64,));
    assert_eq!(end, None);
}

#[test]
fn handle_live_charge_excludes_retry_and_reconciliation() {
    let f = Fixture::new();
    let owner = f.create(1);
    seal_snapshot(&f, &[]);
    let input = registration(&f, &owner, "concurrentcharge", 1);
    f.mint(person(1), price("concurrentcharge"));
    f.approve_handle(person(1), price("concurrentcharge"));
    authorize(&f, 1, &input.intent);
    void(
        &f.ic,
        f.ledger,
        Principal::anonymous(),
        "lose_next_response",
        (),
    );
    assert_eq!(register(&f, &input), Err(Error::ExecutionUnknown));
    // Delay the Duplicate response of a retry, then compete with its live guard.
    void(
        &f.ic,
        f.ledger,
        Principal::anonymous(),
        "delay_next_response",
        (4u8,),
    );
    let retry =
        f.ic.submit_call(
            f.handle,
            person(1),
            "commit_handle",
            candid::encode_args((&owner, input.intent.op_id)).unwrap(),
        )
        .unwrap();
    f.ic.tick();
    assert_eq!(operation(&f, &input).unwrap().phase, HandlePhase::Charging);
    assert_eq!(commit(&f, &input), Err(Error::Pending));
    assert_eq!(reconcile(&f, &input, 0), Err(Error::Pending));
    let paid: Result<HandleOperation> =
        candid::decode_one(&f.ic.await_call(retry).unwrap()).unwrap();
    let paid = paid.unwrap();
    assert_eq!(paid.phase, HandlePhase::Committed);
    assert_eq!(reconcile(&f, &input, 0), Ok(paid));
    let end: Option<HandleEvent> = query(&f.ic, f.handle, person(1), "get_handle_event", (1u64,));
    assert_eq!(end, None);
}

// Synthetic name tables isolate the Wasm upgrade, query and write cost at
// scale; business histories are covered by handle_scale_profile. The host lays
// out stable memory like dmsg_handle's store and hashes the certification tree
// with the same NameTree code. Run with --release: the host builds 10M names.
#[test]
#[ignore = "1k–10M active-name upgrade, certificate and transfer capacity"]
fn handle_active_name_capacity_profile() {
    use dmsg_runtime::{name_tree::NameTree, storage::CompactStored};
    use ic_stable_structures::{
        StableBTreeMap,
        memory_manager::{MemoryId, MemoryManager},
    };
    use std::{cell::RefCell, rc::Rc, time::Instant};
    for count in [1_000u64, 100_000, 1_000_000, 10_000_000] {
        let f = Fixture::new();
        let owner = f.create(1);
        let target = f.create(2);
        let legacy = LegacyReservation {
            handle: "capacityclaim".into(),
            legacy_owner: person(1),
            legacy_name_principal: None,
            frozen_admins: vec![],
            quarantined: false,
        };
        let snapshot = seal_snapshot(&f, std::slice::from_ref(&legacy));
        let record = |n: u64| HandleRecord {
            display_handle: None,
            handle: format!("capacity{n:011}"),
            owner_account: owner,
            version: 1,
            event_tip: digest("capacity-fixture", &n),
        };
        let began = Instant::now();
        let memory = Rc::new(RefCell::new(f.ic.get_stable_memory(f.handle)));
        {
            // 8 MiB buckets; names in memory 1 keyed by bucket and name, tree
            // nodes in memory 9.
            let manager = MemoryManager::init_with_bucket_size(memory.clone(), 128);
            let mut names = StableBTreeMap::<Vec<u8>, CompactStored<HandleRecord>, _>::init(
                manager.get(MemoryId::new(1)),
            );
            // The PocketIC server stops after a minute without requests.
            let keep_alive = |n: u64| {
                if n.is_multiple_of(500_000) {
                    f.ic.get_time();
                }
            };
            for n in 0..count {
                keep_alive(n);
                let r = record(n);
                let bucket = handle_bucket(&r.handle).to_be_bytes();
                names.insert(
                    [&bucket[..], r.handle.as_bytes()].concat(),
                    CompactStored::new(&r),
                );
            }
            let mut tree = NameTree::new(manager.get(MemoryId::new(9)));
            let mut members: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
            let mut current = None;
            for (n, e) in (0..).zip(names.iter()) {
                keep_alive(n);
                let bucket = u32::from_be_bytes(e.key()[..4].try_into().unwrap());
                if let Some(previous) = current.filter(|b| *b != bucket) {
                    tree.update(previous, &members);
                    members.clear();
                }
                current = Some(bucket);
                members.push((e.key()[4..].to_vec(), canonical(&e.value().into_inner())));
            }
            if let Some(bucket) = current {
                tree.update(bucket, &members);
            }
        }
        let host_build = began.elapsed();
        f.ic.set_stable_memory(
            f.handle,
            Rc::try_unwrap(memory).unwrap().into_inner(),
            pocket_ic::common::rest::BlobCompression::NoCompression,
        );
        let cycles = f.ic.cycle_balance(f.handle);
        upgrade(&f);
        let upgrade_cycles = cycles - f.ic.cycle_balance(f.handle);
        verify_names(&f, &[record(0), record(count - 1)]);
        let handles: Vec<_> = (0..64).map(|n| record(n * (count / 64)).handle).collect();
        let began = Instant::now();
        let batch: Result<CertifiedBatch> = query(
            &f.ic,
            f.handle,
            person(1),
            "resolve_handle_certified",
            (handles,),
        );
        let elapsed = began.elapsed();
        let batch = batch.unwrap();
        assert_eq!(batch.entries.len(), 64);
        let wire_bytes = candid::encode_one(Ok::<_, Error>(&batch)).unwrap().len();
        // A write rehashes one bucket and the path above it.
        let (from, accept) = transfer_intents(&f, &owner, &target, &record(1).handle, 1, 3);
        authorize(&f, 1, &from);
        authorize(&f, 2, &accept);
        let cycles = f.ic.cycle_balance(f.handle);
        let moved: Result<HandleRecord> = update(
            &f.ic,
            f.handle,
            person(1),
            "transfer_handle",
            (&from, &accept),
        );
        let transfer_cycles = cycles - f.ic.cycle_balance(f.handle);
        let moved = moved.unwrap();
        assert_eq!(moved.owner_account, target);
        verify_names(&f, &[record(0), moved]);
        let status = f.ic.canister_status(f.handle, None).unwrap();
        let logs =
            f.ic.fetch_canister_logs(f.handle, Principal::anonymous())
                .unwrap();
        for log in logs {
            let line = String::from_utf8_lossy(&log.content);
            if line.contains("handle_upgrade") {
                println!("{line}");
            }
        }
        println!(
            "handle_capacity names={count} upgrade_cycles={upgrade_cycles} transfer_cycles={transfer_cycles} heap_bytes={} stable_bytes={} batch64_bytes={wire_bytes} host_query_ms={} host_build_s={}",
            status.memory_metrics.wasm_memory_size,
            status.memory_metrics.stable_memory_size,
            elapsed.as_millis(),
            host_build.as_secs()
        );
        if count == 10_000_000 {
            // Full registries reject additions locally but still transfer names.
            let addition = registration(&f, &owner, "capacityaddition", 1);
            assert_eq!(register(&f, &addition), Err(Error::QuotaExceeded));
            let claim = claim_intent(&f, &owner, &snapshot, &legacy, 2);
            let result: Result<HandleRecord> = update(
                &f.ic,
                f.handle,
                person(1),
                "claim_legacy_handle",
                (&claim, snapshot.snapshot_id),
            );
            assert_eq!(result, Err(Error::QuotaExceeded));
        }
    }
}

#[test]
fn reserved_handles_block_new_registrations_without_affecting_legacy_claims_or_transfers() {
    let f = Fixture::new();
    let owner = f.create(1);
    let target = f.create(2);
    let legacy_dmsg = LegacyReservation {
        handle: "dmsg".into(),
        legacy_owner: person(1),
        legacy_name_principal: None,
        frozen_admins: vec![],
        quarantined: false,
    };
    let snapshot = seal_snapshot(&f, std::slice::from_ref(&legacy_dmsg));

    let is_reserved = |name: &str| -> Result<bool> {
        query(
            &f.ic,
            f.handle,
            person(1),
            "is_handle_reserved",
            (name,),
        )
    };
    for name in [
        "postmaster",
        "PostMaster",
        "abuse",
        "security",
        "support",
        "noreply",
        "no_reply",
        "do_not_reply",
        "dmarc",
        "tls_rpt",
        "mailer_daemon",
        "root",
        "mail",
        "billing",
        "privacy",
        "legal",
        "admin",
        "legacy",
        "dmsg",
        "dmsg_support",
        "DmsgTeam",
    ] {
        assert_eq!(is_reserved(name), Ok(true), "{name}");
    }
    for name in ["alice", "panda", "Panda123", "icpanda", "ldclabs", "mydmsg"] {
        assert_eq!(is_reserved(name), Ok(false), "{name}");
    }
    assert!(matches!(is_reserved("_bad"), Err(Error::InvalidInput(_))));
    assert!(matches!(is_reserved("no-reply"), Err(Error::InvalidInput(_))));

    // New registrations of system or `dmsg*` brand handles fail before charging
    // or taking locks, while normal names (including `panda` / `icpanda`) succeed.
    let funded = price("postmaster") + price("icpanda") + price("panda123");
    f.mint(person(1), funded);
    f.approve_handle(person(1), funded);
    for (nonce, name) in [
        (1, "postmaster"),
        (2, "support"),
        (3, "dmsg_support"),
        (4, "dmsg_team"),
        (5, "dmsg1"),
    ] {
        let input = registration(&f, &owner, name, nonce);
        authorize(&f, 1, &input.intent);
        assert_eq!(register(&f, &input), Err(Error::Forbidden), "{name}");
        assert_eq!(operation(&f, &input), Err(Error::NotFound), "{name}");
    }
    let remaining: Nat = query(
        &f.ic,
        f.ledger,
        person(1),
        "icrc1_balance_of",
        (account(person(1)),),
    );
    assert_eq!(remaining, Nat::from(funded));

    // Account lock and pending count remain clean after rejected reserved names.
    for (nonce, name) in [(10, "icpanda"), (11, "panda123")] {
        let input = registration(&f, &owner, name, nonce);
        authorize(&f, 1, &input.intent);
        assert_eq!(register(&f, &input).unwrap().phase, HandlePhase::Committed);
    }

    // Frozen legacy reservations matching reserved rules (e.g. `dmsg`) remain
    // claimable, certified-resolvable, and transferable across upgrades.
    let claim = claim_intent(&f, &owner, &snapshot, &legacy_dmsg, 20);
    authorize(&f, 1, &claim);
    let claimed: Result<HandleRecord> = update(
        &f.ic,
        f.handle,
        person(1),
        "claim_legacy_handle",
        (&claim, snapshot.snapshot_id),
    );
    let claimed = claimed.unwrap();
    assert_eq!(claimed.handle, "dmsg");
    assert_eq!(claimed.owner_account, owner);
    verify_names(&f, std::slice::from_ref(&claimed));

    upgrade(&f);
    verify_names(&f, std::slice::from_ref(&claimed));
    assert_eq!(is_reserved("postmaster"), Ok(true));
    assert_eq!(is_reserved("dmsg_support"), Ok(true));

    let (from, accept) = transfer_intents(&f, &owner, &target, "dmsg", 1, 21);
    authorize(&f, 1, &from);
    authorize(&f, 2, &accept);
    let moved: Result<HandleRecord> = update(
        &f.ic,
        f.handle,
        person(1),
        "transfer_handle",
        (&from, &accept),
    );
    let moved = moved.unwrap();
    assert_eq!(moved.owner_account, target);
    assert_eq!(moved.version, 2);
    verify_names(&f, &[moved]);
}
