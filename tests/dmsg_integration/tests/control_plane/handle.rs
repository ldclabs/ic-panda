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
    // No authorization exists for these requests: inspect_message refuses them
    // before consensus (0 cycles) without calling user homes or writing OPS.
    for input in [&same_owner, &other_owner] {
        assert_refused(&f.ic, f.handle, person(1), "register_handle", (input,));
        assert_eq!(operation(&f, input), Err(Error::NotFound));
    }
    assert_eq!(register(&f, &unknown).unwrap(), pending);
    f.ic.advance_time(Duration::from_secs(16 * 60));
    upgrade(&f);
    assert_refused(
        &f.ic,
        f.handle,
        person(1),
        "register_handle",
        (&other_owner,),
    );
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
    assert_refused(
        &f.ic,
        f.handle,
        person(1),
        "commit_handle",
        (&rejected.intent.account_id, rejected.intent.op_id),
    );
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
    let mut succeeded = 0;
    for call in calls {
        let result: Result<HandleOperation> =
            candid::decode_one(&f.ic.await_call(call).unwrap()).unwrap();
        match result {
            Ok(op) => {
                assert!(matches!(
                    op.phase,
                    HandlePhase::Committed | HandlePhase::Charging
                ));
                succeeded += 1;
            }
            Err(Error::Pending) => {}
            other => panic!("unexpected concurrent register result: {other:?}"),
        }
    }
    assert!(succeeded >= 1);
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
            measure(&f, history, "register_taken", || {
                match f.ic.update_call(
                    f.handle,
                    person(1),
                    "register_handle",
                    candid::encode_args((&taken,)).unwrap(),
                ) {
                    // Older builds returned the business error in the reply.
                    Ok(reply) => assert_eq!(
                        candid::decode_one::<Result<HandleOperation>>(&reply).unwrap(),
                        Err(Error::VersionConflict)
                    ),
                    Err(reject) => assert_eq!(
                        reject.error_code,
                        pocket_ic::ErrorCode::CanisterRejectedMessage
                    ),
                }
            });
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
    assert_refused(
        &f.ic,
        f.handle,
        person(1),
        "commit_handle",
        (&input.intent.account_id, input.intent.op_id),
    );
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
    assert_denied(&f.ic, f.handle, person(99), "update_ledger_fee", (11u128,));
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
    assert_refused(&f.ic, f.handle, person(1), "register_handle", (&old,));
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
    assert_refused(&f.ic, f.handle, person(1), "register_handle", (&input,));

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
    assert_denied(&f.ic, f.handle, person(9), "admin_add_user_home", (second,));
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
    assert_denied(
        &f.ic,
        f.handle,
        person(99),
        "begin_legacy_snapshot",
        (snapshot.clone(),),
    );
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
    assert_denied(&f.ic, f.handle, person(1), "admin_set_revenue", (wallet,));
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
            assert_refused(
                &f.ic,
                f.handle,
                caller,
                "claim_legacy_handle",
                (&intent, snapshot.snapshot_id),
            );
        }
        if entry.quarantined {
            assert_refused(
                &f.ic,
                f.handle,
                person(1),
                "claim_legacy_handle",
                (&intent, snapshot.snapshot_id),
            );
        } else {
            let result: Result<HandleRecord> = update(
                &f.ic,
                f.handle,
                person(1),
                "claim_legacy_handle",
                (&intent, snapshot.snapshot_id),
            );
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
    let mut committed = 0;
    for call in calls {
        let result: Result<HandleRecord> =
            candid::decode_one(&f.ic.await_call(call).unwrap()).unwrap();
        match result {
            Ok(rec) => {
                assert_eq!(rec.version, 2);
                committed += 1;
            }
            Err(Error::Pending) => {}
            other => panic!("unexpected concurrent transfer result: {other:?}"),
        }
    }
    assert!(committed >= 1);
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
    assert_refused(&f.ic, f.handle, person(1), "register_handle", (&changed,));
    changed.display_handle = Some("OtherName".into());
    assert_refused(&f.ic, f.handle, person(1), "register_handle", (&changed,));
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
    assert_refused(&f.ic, f.handle, person(1), "register_handle", (&duplicate,));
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
    let original = results
        .iter()
        .find_map(|r| r.as_ref().ok().cloned())
        .expect("at least one concurrent claim succeeds");
    for r in &results {
        assert!(matches!(r, Ok(rec) if *rec == original) || *r == Err(Error::Pending));
    }
    let mut other_op = claim.clone();
    other_op.op_id = Hash::new([99; 32]);
    assert_refused(
        &f.ic,
        f.handle,
        person(1),
        "claim_legacy_handle",
        (&other_op, snapshot.snapshot_id),
    );
    // Reusing the same operation for another reserved name cannot return its receipt.
    let other_name = claim_intent(&f, &owner, &snapshot, &entries[1], 1);
    assert_refused(
        &f.ic,
        f.handle,
        person(1),
        "claim_legacy_handle",
        (&other_name, snapshot.snapshot_id),
    );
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
    assert_refused(
        &f.ic,
        f.handle,
        person(1),
        "claim_legacy_handle",
        (&other_op, snapshot.snapshot_id),
    );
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
        f.ic.advance_time(Duration::from_millis(
            DEFAULT_HANDLE_OP_RETRY_COOLDOWN_MS,
        ));
        f.ic.tick();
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
    assert_refused(
        &f.ic,
        f.handle,
        person(1),
        "commit_handle",
        (&input.intent.account_id, input.intent.op_id),
    );
    assert_refused(
        &f.ic,
        f.handle,
        person(99),
        "reconcile_handle_charge",
        (&input.intent.account_id, input.intent.op_id, 0u64),
    );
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
    use dmsg_runtime::name_tree::NameTree;
    use ic_stable_structures::{
        StableBTreeMap, StableBTreeSet, Storable,
        memory_manager::{MemoryId, MemoryManager},
        storable::Bound,
    };
    use std::{borrow::Cow, cell::RefCell, rc::Rc, time::Instant};

    #[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
    struct BoundedKey<const MAX: usize>(Vec<u8>);
    impl<const MAX: usize> Storable for BoundedKey<MAX> {
        const BOUND: Bound = Bound::Bounded {
            max_size: MAX as u32,
            is_fixed_size: false,
        };
        fn to_bytes(&self) -> Cow<'_, [u8]> {
            Cow::Borrowed(&self.0)
        }
        fn into_bytes(self) -> Vec<u8> {
            self.0
        }
        fn from_bytes(bytes: Cow<'_, [u8]>) -> Self {
            Self(bytes.into_owned())
        }
    }

    let encode_fixed = |r: &HandleRecord| -> [u8; 55] {
        let mut out = [0u8; 55];
        out[..12].copy_from_slice(r.owner_account.as_slice());
        out[12..20].copy_from_slice(&r.version.to_be_bytes());
        out[20..52].copy_from_slice(r.event_tip.as_slice());
        let mask: u32 = if let Some(display) = &r.display_handle {
            let mut m = 1u32 << 19;
            for (i, b) in display.bytes().enumerate() {
                if b.is_ascii_uppercase() {
                    m |= 1u32 << i;
                }
            }
            m
        } else {
            0
        };
        out[52..55].copy_from_slice(&mask.to_be_bytes()[1..4]);
        out
    };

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
            display_handle: Some(format!("Capacity{n:011}")),
            handle: format!("capacity{n:011}"),
            owner_account: owner,
            version: 1,
            event_tip: digest("capacity-fixture", &n),
        };
        let began = Instant::now();
        let memory = Rc::new(RefCell::new(f.ic.get_stable_memory(f.handle)));
        {
            // Schema 12: 16 MiB buckets on fresh canisters; NAMES_V2 in memory 11,
            // OWNERS_V2 in memory 12, certification tree nodes in memory 9.
            let manager = MemoryManager::init_with_bucket_size(memory.clone(), 256);
            let mut names = StableBTreeMap::<BoundedKey<23>, [u8; 55], _>::init(
                manager.get(MemoryId::new(11)),
            );
            let mut owners =
                StableBTreeSet::<BoundedKey<31>, _>::init(manager.get(MemoryId::new(12)));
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
                    BoundedKey([&bucket[..], r.handle.as_bytes()].concat()),
                    encode_fixed(&r),
                );
                owners.insert(BoundedKey(
                    [r.owner_account.as_slice(), r.handle.as_bytes()].concat(),
                ));
            }
            let mut tree = NameTree::new(manager.get(MemoryId::new(9)));
            let mut members: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
            let mut current = None;
            for (n, e) in (0..).zip(names.iter()) {
                keep_alive(n);
                let raw_key = e.key().0.as_slice();
                let bucket = u32::from_be_bytes(raw_key[..4].try_into().unwrap());
                if let Some(previous) = current.filter(|b| *b != bucket) {
                    tree.update(previous, &members);
                    members.clear();
                }
                current = Some(bucket);
                let h = std::str::from_utf8(&raw_key[4..]).unwrap();
                let mut disp = h.as_bytes().to_vec();
                disp[0] = disp[0].to_ascii_uppercase();
                let val = e.value();
                let r = HandleRecord {
                    handle: h.into(),
                    display_handle: Some(String::from_utf8(disp).unwrap()),
                    owner_account: AccountId(val[..12].try_into().unwrap()),
                    version: u64::from_be_bytes(val[12..20].try_into().unwrap()),
                    event_tip: Hash::new(val[20..52].try_into().unwrap()),
                };
                members.push((raw_key[4..].to_vec(), canonical(&r)));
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
            let limits = HandleLimits {
                max_active_names: 10_000_000,
                ..Default::default()
            };
            let set: Result<()> = update(&f.ic, f.handle, f.sns, "admin_set_limits", (limits,));
            set.unwrap();
            let addition = registration(&f, &owner, "capacityaddition", 1);
            assert_refused(&f.ic, f.handle, person(1), "register_handle", (&addition,));
            let claim = claim_intent(&f, &owner, &snapshot, &legacy, 2);
            assert_refused(
                &f.ic,
                f.handle,
                person(1),
                "claim_legacy_handle",
                (&claim, snapshot.snapshot_id),
            );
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
        assert_refused(&f.ic, f.handle, person(1), "register_handle", (&input,));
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

fn verify_certified_config(f: &Fixture) -> HandleInit {
    let batch: Result<CertifiedBatch> = query(
        &f.ic,
        f.handle,
        person(99),
        "get_handle_config_certified",
        (),
    );
    let batch = batch.unwrap();
    let raw = dmsg_client::certified::certified_leaf(
        &batch,
        b"config",
        f.handle,
        &f.ic.root_key().unwrap(),
        time(&f.ic),
    )
    .unwrap()
    .expect("certified config leaf present");
    let decoded: HandleInit = cbor2::from_slice(&raw).unwrap();
    let plain: HandleInit = query(&f.ic, f.handle, person(99), "get_handle_config", ());
    assert_eq!(decoded, plain);
    decoded
}

fn stats_of(f: &Fixture) -> HandleStats {
    query(&f.ic, f.handle, person(99), "handle_stats", ())
}

fn policy_of(f: &Fixture) -> HandlePolicy {
    query(&f.ic, f.handle, person(99), "handle_policy", ())
}

#[test]
fn handle_inspect_message_refuses_unauthorized_oversized_and_replicated_queries() {
    let f = Fixture::new();
    let stable_bytes =
        f.ic.canister_status(f.handle, None)
            .unwrap()
            .memory_metrics
            .stable_memory_size;
    assert_eq!(Nat::from(stats_of(&f).stable_pages * 65_536), stable_bytes);
    let owner = f.create(1);
    seal_snapshot(&f, &[]);
    let before_cycles = f.ic.cycle_balance(f.handle);

    // Unknown methods and replicated ingress calls to query methods are refused at 0 cycles.
    assert_refused(&f.ic, f.handle, person(1), "no_such_method", ());
    assert_refused(&f.ic, f.handle, person(1), "get_handle_config", ());
    assert_refused(
        &f.ic,
        f.handle,
        person(1),
        "get_handle_config_certified",
        (),
    );
    assert_refused(&f.ic, f.handle, person(1), "handle_stats", ());
    assert_refused(&f.ic, f.handle, person(1), "handle_policy", ());
    assert_refused(
        &f.ic,
        f.handle,
        person(1),
        "resolve_handle_certified",
        (vec!["alice"],),
    );
    assert_refused(&f.ic, f.handle, person(1), "snapshot_progress", ());
    assert_refused(&f.ic, f.handle, person(1), "get_handle_event", (0u64,));
    assert_refused(&f.ic, f.handle, person(1), "get_handle_events", (0u64, 8u16));
    assert_refused(
        &f.ic,
        f.handle,
        person(1),
        "validate_update_ledger_fee",
        (10u128,),
    );

    // Non-admin callers are refused on every admin endpoint.
    let limits = HandleLimits::default();
    assert_refused(&f.ic, f.handle, person(1), "admin_set_limits", (&limits,));
    assert_refused(
        &f.ic,
        f.handle,
        person(1),
        "admin_set_home_paused",
        (f.user, true),
    );
    assert_refused(
        &f.ic,
        f.handle,
        person(1),
        "admin_set_registration_homes",
        (vec![f.user],),
    );
    assert_refused(
        &f.ic,
        f.handle,
        person(1),
        "admin_retire_unknown",
        (&owner, Hash::new([1; 32]), "unexecuted"),
    );
    assert_refused(&f.ic, f.handle, person(1), "prune_handle_history", (16u32,));
    assert_refused(&f.ic, f.handle, person(1), "seal_legacy_snapshot", ());

    // Anonymous callers are refused on all public business updates.
    let mut anon_reg = registration(&f, &owner, "anontest", 1);
    anon_reg.payer = account(Principal::anonymous());
    anon_reg.intent.terms_digest =
        charge_terms_digest(f.ledger, &anon_reg.payer, price("anontest") - 10, 10);
    assert_refused(
        &f.ic,
        f.handle,
        Principal::anonymous(),
        "register_handle",
        (&anon_reg,),
    );
    assert_refused(
        &f.ic,
        f.handle,
        Principal::anonymous(),
        "commit_handle",
        (&owner, Hash::new([1; 32])),
    );
    assert_refused(
        &f.ic,
        f.handle,
        Principal::anonymous(),
        "reconcile_handle_charge",
        (&owner, Hash::new([1; 32]), 0u64),
    );
    let (from, accept) = transfer_intents(&f, &owner, &f.create(2), "anontest", 1, 2);
    assert_refused(
        &f.ic,
        f.handle,
        Principal::anonymous(),
        "transfer_handle",
        (&from, &accept),
    );

    // Oversized payloads are refused before Candid decoding.
    let reject = f
        .ic
        .update_call(f.handle, person(1), "register_handle", vec![0u8; 4_096])
        .expect_err("oversized register_handle");
    assert_eq!(
        reject.error_code,
        pocket_ic::ErrorCode::CanisterRejectedMessage
    );

    // Query guards reject oversized arguments before decoding.
    let q_reject = f
        .ic
        .query_call(
            f.handle,
            person(1),
            "resolve_handle_certified",
            vec![0u8; 8_192],
        )
        .expect_err("oversized query");
    assert!(q_reject.reject_message.contains("exceeds limit"));

    // None of the refused ingress messages charged canister execution cycles.
    assert_eq!(f.ic.cycle_balance(f.handle), before_cycles);
}

#[test]
fn handle_certified_config_tracks_empty_nonempty_and_admin_mutations() {
    let f = Fixture::new();
    let owner = f.create(1);
    seal_snapshot(&f, &[]);

    // Empty tree: both certified config and certified handle absence proofs verify.
    let cfg0 = verify_certified_config(&f);
    assert_eq!(cfg0.user_homes, vec![f.user]);
    let absent_batch: Result<CertifiedBatch> = query(
        &f.ic,
        f.handle,
        person(99),
        "resolve_handle_certified",
        (vec!["alice", "Alice", "panda"],),
    );
    let absent_batch = absent_batch.unwrap();
    assert_eq!(absent_batch.entries.len(), 3);
    for name in ["alice", "panda"] {
        let p = handle_path(name);
        let p_refs: Vec<&[u8]> = p.iter().map(Vec::as_slice).collect();
        assert_eq!(
            dmsg_client::certified::certified_path(
                &absent_batch,
                name.as_bytes(),
                &p_refs,
                f.handle,
                &f.ic.root_key().unwrap(),
                time(&f.ic),
            )
            .unwrap(),
            None
        );
    }

    // Admin updates on empty tree refresh the certified config leaf immediately.
    let second_home = install_user_home(&f, f.commerce);
    let r: Result<()> = update(&f.ic, f.handle, f.sns, "admin_add_user_home", (second_home,));
    r.unwrap();
    assert_eq!(verify_certified_config(&f).user_homes, vec![f.user, second_home]);

    let r: Result<()> = update(
        &f.ic,
        f.handle,
        f.sns,
        "admin_set_registration_homes",
        (vec![second_home],),
    );
    r.unwrap();
    assert_eq!(
        verify_certified_config(&f).registration_homes,
        vec![second_home]
    );

    // Three precomputed 7+ byte names sharing certification bucket 820,844 to exercise
    // `PreparedBucket` multi-key witness generation in one batch without debug-mode grinding.
    let same_bucket: Vec<String> = ["bucket_a0", "bkt438857", "bkt5470340"]
        .into_iter()
        .map(str::to_string)
        .collect();
    let target_bucket = handle_bucket(&same_bucket[0]);
    assert!(same_bucket.iter().all(|n| handle_bucket(n) == target_bucket));

    let total: u128 = same_bucket.iter().map(|n| price(n)).sum();
    f.mint(person(1), total);
    f.approve_handle(person(1), total);
    let mut committed_records = Vec::new();
    for (idx, name) in same_bucket.iter().enumerate() {
        let mut reg = registration(&f, &owner, name, idx as u8 + 1);
        let mut disp = name.as_bytes().to_vec();
        disp[0] = disp[0].to_ascii_uppercase();
        reg.display_handle = Some(String::from_utf8(disp).unwrap());
        reg.intent.terms_digest = registration_terms_digest(
            f.ledger,
            &reg.payer,
            price(name) - 10,
            10,
            reg.display_handle.as_deref(),
        );
        authorize(&f, 1, &reg.intent);
        assert_eq!(register(&f, &reg).unwrap().phase, HandlePhase::Committed);
        committed_records.push(record_of(&f, name));
    }

    // Query all 3 same-bucket names plus a duplicate uppercase spelling and an absent name.
    let mut query_names = same_bucket.clone();
    query_names.push(same_bucket[0].to_ascii_uppercase());
    query_names.push("missingname".into());
    let batch: Result<CertifiedBatch> = query(
        &f.ic,
        f.handle,
        person(99),
        "resolve_handle_certified",
        (query_names,),
    );
    let batch = batch.unwrap();
    assert_eq!(batch.entries.len(), 5);
    assert_eq!(batch.entries[0].witness, batch.entries[3].witness);
    for rec in &committed_records {
        let p = handle_path(&rec.handle);
        let p_refs: Vec<&[u8]> = p.iter().map(Vec::as_slice).collect();
        assert_eq!(
            dmsg_client::certified::certified_path(
                &batch,
                rec.handle.as_bytes(),
                &p_refs,
                f.handle,
                &f.ic.root_key().unwrap(),
                time(&f.ic),
            )
            .unwrap(),
            Some(canonical(rec))
        );
    }
    let mp = handle_path("missingname");
    let mp_refs: Vec<&[u8]> = mp.iter().map(Vec::as_slice).collect();
    assert_eq!(
        dmsg_client::certified::certified_path(
            &batch,
            b"missingname",
            &mp_refs,
            f.handle,
            &f.ic.root_key().unwrap(),
            time(&f.ic),
        )
        .unwrap(),
        None
    );

    // Non-empty tree: admin mutations to fee, revenue, and limits.max_pending recertify config.
    let r: Result<()> = update(&f.ic, f.handle, f.sns, "update_ledger_fee", (25u128,));
    r.unwrap();
    let mut limits = policy_of(&f).limits;
    limits.max_pending = 2_500;
    let r: Result<()> = update(&f.ic, f.handle, f.sns, "admin_set_limits", (limits,));
    r.unwrap();
    let new_rev = Account {
        owner: person(55),
        subaccount: Some([9; 32]),
    };
    let r: Result<()> = update(&f.ic, f.handle, f.sns, "admin_set_revenue", (new_rev,));
    r.unwrap();
    let cfg1 = verify_certified_config(&f);
    assert_eq!(cfg1.ledger_fee, 25);
    assert_eq!(cfg1.max_pending, 2_500);
    assert_eq!(cfg1.revenue, new_rev);

    upgrade(&f);
    assert_eq!(verify_certified_config(&f), cfg1);
    verify_names(&f, &committed_records);
}

#[test]
fn handle_option_b_ttl_prunes_terminal_ops_ownership_and_rolls_events() {
    let f = Fixture::new();
    let owner = f.create(1);
    let target = f.create(2);
    let legacy = LegacyReservation {
        handle: "ttlclaim".into(),
        legacy_owner: person(1),
        legacy_name_principal: None,
        frozen_admins: vec![],
        quarantined: false,
    };
    let snapshot = seal_snapshot(&f, std::slice::from_ref(&legacy));

    // Configure short retention windows and rolling event cap of 2.
    let limits = HandleLimits {
        op_retention_ms: MIN_HANDLE_OP_RETENTION_MS, // 1h
        rejected_op_retention_ms: MIN_HANDLE_REJECTED_OP_RETENTION_MS, // 10m
        ownership_retention_ms: MIN_HANDLE_OP_RETENTION_MS, // 1h
        max_retained_events: 2,
        ..Default::default()
    };
    let r: Result<()> = update(&f.ic, f.handle, f.sns, "admin_set_limits", (limits,));
    r.unwrap();

    // 1. Rejected registration (0 allowance) -> pruned after 10m.
    let rejected = registration(&f, &owner, "ttlreject", 1);
    authorize(&f, 1, &rejected.intent);
    assert!(matches!(register(&f, &rejected), Err(Error::Unavailable(_))));
    assert!(operation(&f, &rejected).is_ok());

    // 2. Committed registration -> pruned after 1h.
    let paid_name = registration(&f, &owner, "ttlpaid", 2);
    f.mint(person(1), price("ttlpaid") + price("ttlunknown"));
    f.approve_handle(person(1), price("ttlpaid") + price("ttlunknown"));
    authorize(&f, 1, &paid_name.intent);
    assert_eq!(register(&f, &paid_name).unwrap().phase, HandlePhase::Committed);

    // 3. Legacy claim + transfer -> OWNERSHIP receipts pruned after 1h; total 3 events (> cap 2).
    let claim = claim_intent(&f, &owner, &snapshot, &legacy, 3);
    authorize(&f, 1, &claim);
    let claimed: Result<HandleRecord> = update(
        &f.ic,
        f.handle,
        person(1),
        "claim_legacy_handle",
        (&claim, snapshot.snapshot_id),
    );
    claimed.unwrap();

    let (from, accept) = transfer_intents(&f, &owner, &target, "ttlclaim", 1, 4);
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
    assert_eq!(moved.version, 2);

    // Rolling cap evicted event 0 (keeping events 1 and 2) with unbroken event_tip.
    let ev0: Option<HandleEvent> = query(&f.ic, f.handle, person(1), "get_handle_event", (0u64,));
    assert_eq!(ev0, None);
    let batch_ev: Result<Vec<HandleEvent>> =
        query(&f.ic, f.handle, person(1), "get_handle_events", (0u64, 10u16));
    let batch_ev = batch_ev.unwrap();
    assert_eq!(batch_ev.len(), 2);
    assert_eq!(batch_ev[0].sequence, 1);
    assert_eq!(batch_ev[1].sequence, 2);
    assert_eq!(digest("dmsg/handle-event/v1", &batch_ev[1]), moved.event_tip);

    // 4. ChargeUnknown operation -> MUST NEVER be pruned by TTL.
    let unknown = registration(&f, &owner, "ttlunknown", 5);
    authorize(&f, 1, &unknown.intent);
    void(
        &f.ic,
        f.ledger,
        Principal::anonymous(),
        "lose_next_response",
        (),
    );
    assert_eq!(register(&f, &unknown), Err(Error::ExecutionUnknown));

    // After 11 minutes: rejected op pruned by timer; committed op & ownership remain.
    f.ic.advance_time(Duration::from_secs(11 * 60));
    f.ic.tick();
    f.ic.tick();
    assert_eq!(operation(&f, &rejected), Err(Error::NotFound));
    assert!(operation(&f, &paid_name).is_ok());
    assert_eq!(
        operation(&f, &unknown).unwrap().phase,
        HandlePhase::ChargeUnknown
    );
    let s1 = stats_of(&f);
    assert_eq!(s1.pruned_ops, 1);
    assert_eq!(s1.pruned_events, 1);
    assert_eq!(s1.events_total, 3);
    assert_eq!(s1.events_retained, 2);

    // After 61 minutes: committed op & both ownership receipts pruned; ChargeUnknown intact.
    f.ic.advance_time(Duration::from_secs(55 * 60));
    f.ic.tick();
    f.ic.tick();
    assert_eq!(operation(&f, &paid_name), Err(Error::NotFound));
    assert_eq!(
        operation(&f, &unknown).unwrap().phase,
        HandlePhase::ChargeUnknown
    );
    let s2 = stats_of(&f);
    assert_eq!(s2.ops, 1); // only ChargeUnknown
    assert_eq!(s2.ownership_receipts, 0);
    assert_eq!(s2.expiry_entries, 0);
    assert_eq!(s2.pruned_ops, 2);
    assert_eq!(s2.pruned_ownership, 2);

    // After TTL pruning, NAMES_V2 and version CAS still prevent any double execution.
    assert_refused(&f.ic, f.handle, person(1), "register_handle", (&paid_name,));
    assert_refused(
        &f.ic,
        f.handle,
        person(1),
        "claim_legacy_handle",
        (&claim, snapshot.snapshot_id),
    );
    assert_refused(
        &f.ic,
        f.handle,
        person(1),
        "transfer_handle",
        (&from, &accept),
    );
}

#[test]
fn handle_admin_retire_unknown_releases_stuck_locks_after_window() {
    let f = Fixture::new();
    let owner = f.create(1);
    let other = f.create(2);
    seal_snapshot(&f, &[]);

    let limits = HandleLimits {
        unknown_retire_after_ms: MIN_HANDLE_UNKNOWN_RETIRE_AFTER_MS, // 25h
        rejected_op_retention_ms: MIN_HANDLE_REJECTED_OP_RETENTION_MS, // 10m
        ..Default::default()
    };
    let r: Result<()> = update(&f.ic, f.handle, f.sns, "admin_set_limits", (limits,));
    r.unwrap();

    // Interrupt the callback for a charge without an allowance. Retiring it
    // requires evidence that the ledger never debited the payer.
    f.mint(person(1), price("stuckname"));
    let stuck = registration(&f, &owner, "stuckname", 1);
    authorize(&f, 1, &stuck.intent);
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
        candid::encode_args((&stuck,)).unwrap(),
    )
    .unwrap();
    for _ in 0..10 {
        f.ic.tick();
        if operation(&f, &stuck).is_ok() {
            break;
        }
    }
    assert_eq!(operation(&f, &stuck).unwrap().phase, HandlePhase::Charging);
    upgrade(&f);
    assert_eq!(commit(&f, &stuck), Err(Error::ExecutionUnknown));
    let balance: Nat = query(
        &f.ic,
        f.ledger,
        person(1),
        "icrc1_balance_of",
        (stuck.payer,),
    );
    assert_eq!(balance, Nat::from(price("stuckname")));
    assert_eq!(stats_of(&f).pending, 1);

    // Validator and update both refuse retirement before 25h.
    let early_val: std::result::Result<String, String> = query(
        &f.ic,
        f.handle,
        person(99),
        "validate_admin_retire_unknown",
        (&owner, stuck.intent.op_id, "verified no debit"),
    );
    assert_eq!(early_val, Err("Pending".into()));
    let early: Result<HandleOperation> = update(
        &f.ic,
        f.handle,
        f.sns,
        "admin_retire_unknown",
        (&owner, stuck.intent.op_id, "verified no debit"),
    );
    assert_eq!(early, Err(Error::Pending));

    // Advance past 25h: governance retires it, freeing name, account and pending count.
    f.ic.advance_time(Duration::from_secs(25 * 3600 + 1));
    f.ic.tick();
    let preview: std::result::Result<String, String> = query(
        &f.ic,
        f.handle,
        person(99),
        "validate_admin_retire_unknown",
        (&owner, stuck.intent.op_id, "verified no debit"),
    );
    assert!(preview.unwrap().contains("stuckname"));

    let retired: Result<HandleOperation> = update(
        &f.ic,
        f.handle,
        f.sns,
        "admin_retire_unknown",
        (&owner, stuck.intent.op_id, "verified no debit"),
    );
    assert_eq!(
        retired.unwrap().phase,
        HandlePhase::Rejected {
            reason: "verified no debit".into()
        }
    );
    let st = stats_of(&f);
    assert_eq!(st.pending, 0);
    assert_eq!(st.locks, 0);
    assert_eq!(st.active_accounts, 0);
    assert_eq!(st.retired_unknown, 1);

    // Same name and original account are both unlocked and usable again.
    f.mint(person(1), 2 * price("stuckname"));
    f.approve_handle(person(1), 2 * price("stuckname"));
    let fresh_other = registration(&f, &other, "stuckname", 2);
    authorize(&f, 2, &fresh_other.intent);
    assert_eq!(
        register(&f, &fresh_other).unwrap().phase,
        HandlePhase::Committed
    );
    let owner_new = registration(&f, &owner, "ownerfree", 3);
    authorize(&f, 1, &owner_new.intent);
    assert_eq!(
        register(&f, &owner_new).unwrap().phase,
        HandlePhase::Committed
    );

    // Retired op is also TTL-pruned via explicit admin prune after 10m.
    f.ic.advance_time(Duration::from_secs(11 * 60));
    let report: Result<HandlePruneReport> =
        update(&f.ic, f.handle, f.sns, "prune_handle_history", (64u32,));
    let report = report.unwrap();
    assert_eq!(report.pruned_ops, 1);
    assert_eq!(operation(&f, &stuck), Err(Error::NotFound));
}

#[test]
fn handle_governance_limits_pause_home_pause_and_rate_limits() {
    let f = Fixture::new();
    let owner = f.create(1);
    let target = f.create(2);
    seal_snapshot(&f, &[]);

    // Prepare one ChargeUnknown op before pausing, to verify settlement stays open.
    f.mint(person(1), 5 * price("pausetest"));
    f.approve_handle(person(1), price("pausetest"));
    let pending_op = registration(&f, &target, "pausetest", 1);
    authorize(&f, 2, &pending_op.intent);
    void(
        &f.ic,
        f.ledger,
        Principal::anonymous(),
        "lose_next_response",
        (),
    );
    assert_eq!(register(&f, &pending_op), Err(Error::ExecutionUnknown));

    // Global emergency pause blocks new writes, while commit_handle still settles!
    let mut paused = HandleLimits {
        paused: true,
        ..Default::default()
    };
    let r: Result<()> = update(&f.ic, f.handle, f.sns, "admin_set_limits", (&paused,));
    r.unwrap();
    let blocked = registration(&f, &owner, "blockednew", 2);
    authorize(&f, 1, &blocked.intent);
    assert_refused(&f.ic, f.handle, person(1), "register_handle", (&blocked,));
    assert_eq!(
        commit(&f, &pending_op).unwrap().phase,
        HandlePhase::Committed
    );

    // Unpause, then pause only `f.user`.
    paused.paused = false;
    let r: Result<()> = update(&f.ic, f.handle, f.sns, "admin_set_limits", (&paused,));
    r.unwrap();
    let val_pause: std::result::Result<String, String> = query(
        &f.ic,
        f.handle,
        person(99),
        "validate_admin_set_home_paused",
        (f.user, true),
    );
    assert!(val_pause.unwrap().starts_with("Pause new handle operations"));
    let r: Result<()> = update(
        &f.ic,
        f.handle,
        f.sns,
        "admin_set_home_paused",
        (f.user, true),
    );
    r.unwrap();
    assert_eq!(policy_of(&f).paused_homes, vec![f.user]);
    assert_refused(&f.ic, f.handle, person(1), "register_handle", (&blocked,));
    let r: Result<()> = update(
        &f.ic,
        f.handle,
        f.sns,
        "admin_set_home_paused",
        (f.user, false),
    );
    r.unwrap();

    // Per-account daily registration failure limit blocks 0-allowance spam.
    let tight = HandleLimits {
        account_daily_registration_failures: 1,
        account_daily_transfers: 1,
        handle_transfer_cooldown_ms: 60_000,
        auth_failures_per_minute: 1,
        ..Default::default()
    };
    let r: Result<()> = update(&f.ic, f.handle, f.sns, "admin_set_limits", (&tight,));
    r.unwrap();

    // 1 rejected reg (0 allowance left) hits account_daily_registration_failures = 1.
    assert!(matches!(register(&f, &blocked), Err(Error::Unavailable(_))));
    let blocked2 = registration(&f, &owner, "blockedtwo", 3);
    authorize(&f, 1, &blocked2.intent);
    assert_refused(&f.ic, f.handle, person(1), "register_handle", (&blocked2,));

    // 1 unauthorized consume() triggers global auth_failures_per_minute = 1.
    let unauth = registration(&f, &target, "unauthtest", 4);
    assert_eq!(register(&f, &unauth), Err(Error::NotFound));
    let unauth2 = registration(&f, &target, "unauthtwo", 5);
    assert_refused(&f.ic, f.handle, person(1), "register_handle", (&unauth2,));

    // Next minute restores auth failure budget; transfer quota & cooldown enforce limits.
    f.ic.advance_time(Duration::from_secs(61));
    let (from1, accept1) = transfer_intents(&f, &target, &owner, "pausetest", 1, 6);
    authorize(&f, 2, &from1);
    authorize(&f, 1, &accept1);
    let moved: Result<HandleRecord> = update(
        &f.ic,
        f.handle,
        person(1),
        "transfer_handle",
        (&from1, &accept1),
    );
    assert_eq!(moved.unwrap().version, 2);

    // Immediate transfer back is refused by handle_transfer_cooldown_ms = 60s.
    let (from2, accept2) = transfer_intents(&f, &owner, &target, "pausetest", 2, 7);
    authorize(&f, 1, &from2);
    authorize(&f, 2, &accept2);
    assert_refused(
        &f.ic,
        f.handle,
        person(1),
        "transfer_handle",
        (&from2, &accept2),
    );
    f.ic.advance_time(Duration::from_secs(61));
    f.ic.tick();
    let moved2: Result<HandleRecord> = update(
        &f.ic,
        f.handle,
        person(1),
        "transfer_handle",
        (&from2, &accept2),
    );
    assert_eq!(moved2.unwrap().version, 3);

    // `min_liquid_cycles` above a low-cycle canister's balance refuses new writes cleanly.
    let low = f.ic.create_canister();
    f.ic.add_cycles(low, 5_000_000_000_000); // 5T cycles
    let low_init = HandleInit {
        environment: Environment::Local,
        issuer_namespace: "https://dmsg.example/u/".into(),
        user_homes: vec![f.user],
        registration_homes: vec![f.user],
        ledger: f.ledger,
        ledger_fee: 10,
        revenue: handle_revenue(),
        max_pending: 16,
        governance: f.sns,
    };
    f.ic.install_canister(
        low,
        wasm("dmsg_handle"),
        candid::encode_one(&low_init).unwrap(),
        None,
    );
    let snap = LegacySnapshot {
        source_canister: person(80),
        snapshot_id: Hash::new([6; 32]),
        freeze_version: 1,
        event_tip: Hash::new([0; 32]),
        count: 0,
        entries_digest: Hash::new([0; 32]),
    };
    let r: Result<()> = update(&f.ic, low, f.sns, "begin_legacy_snapshot", (snap,));
    r.unwrap();
    let r: Result<SnapshotProgress> = update(&f.ic, low, f.sns, "seal_legacy_snapshot", ());
    r.unwrap();
    let high_floor = HandleLimits {
        min_liquid_cycles: 10_000_000_000_000, // 10T > 5T balance
        ..Default::default()
    };
    let r: Result<()> = update(&f.ic, low, f.sns, "admin_set_limits", (high_floor,));
    r.unwrap();
    let mut low_reg = registration(&f, &owner, "lowcycles", 8);
    low_reg.intent.handle_canister = low;
    assert_refused(&f.ic, low, person(1), "register_handle", (&low_reg,));
}

#[test]
fn handle_schema_10_and_11_upgrade_migrates_incrementally_and_preserves_proofs() {
    use cbor2::Cbor;
    use dmsg_runtime::{
        name_tree::NameTree,
        stable_types::{HandleInitRepr, HandleRecordRepr, SnapshotProgressRepr},
        storage::{CompactStored, StableCodec},
    };
    use ic_stable_structures::{
        StableBTreeMap, StableBTreeSet, StableCell, StableLog,
        memory_manager::{MemoryId, MemoryManager},
    };
    use std::{cell::RefCell, rc::Rc};

    #[derive(Clone, Cbor)]
    struct OldConfigRepr {
        #[cbor(key = 1)]
        schema: u16,
        #[cbor(key = 2)]
        init: HandleInitRepr,
        #[cbor(key = 3)]
        progress: SnapshotProgressRepr,
        #[cbor(key = 5)]
        event_tip: Hash,
        #[cbor(key = 6)]
        pending: u32,
    }
    #[derive(Clone, Cbor)]
    struct OldReceiptRepr {
        #[cbor(key = 1)]
        digest: Hash,
        #[cbor(key = 2)]
        record: HandleRecordRepr,
    }
    struct OldConfig(OldConfigRepr);
    impl StableCodec for OldConfig {
        type Repr = OldConfigRepr;
        fn to_repr(&self) -> Self::Repr {
            self.0.clone()
        }
        fn from_repr(repr: Self::Repr) -> Self {
            Self(repr)
        }
    }
    struct OldReceipt(OldReceiptRepr);
    impl StableCodec for OldReceipt {
        type Repr = OldReceiptRepr;
        fn to_repr(&self) -> Self::Repr {
            self.0.clone()
        }
        fn from_repr(repr: Self::Repr) -> Self {
            Self(repr)
        }
    }

    for from_schema in [10u16, 11u16] {
        let f = Fixture::new();
        let owner = f.create(1);
        let init: HandleInit = query(&f.ic, f.handle, person(1), "get_handle_config", ());
        let snap = LegacySnapshot {
            source_canister: person(80),
            snapshot_id: Hash::new([9; 32]),
            freeze_version: 1,
            event_tip: Hash::new([0; 32]),
            count: 0,
            entries_digest: Hash::new([0; 32]),
        };
        let ev0 = HandleEvent {
            sequence: 0,
            previous: Hash::new([0; 32]),
            handle: "legacyone".into(),
            from: None,
            to: owner,
            version: 1,
            at: time(&f.ic),
            legacy_snapshot: snap.snapshot_id,
        };
        let tip0 = digest("dmsg/handle-event/v1", &ev0);
        let rec0 = HandleRecord {
            handle: "legacyone".into(),
            display_handle: Some("LegacyOne".into()),
            owner_account: owner,
            version: 1,
            event_tip: tip0,
        };
        let rec1 = HandleRecord {
            handle: "legacytwo".into(),
            display_handle: None,
            owner_account: owner,
            version: 1,
            event_tip: tip0,
        };
        let receipt_key = digest("dmsg/handle-operation/v1", &(owner, Hash::new([7; 32])));
        let committed_reg = registration(&f, &owner, "legacyone", 11);
        let committed_key = digest(
            "dmsg/handle-operation/v1",
            &(owner, committed_reg.intent.op_id),
        );
        let committed_op = HandleOperation {
            digest: digest("dmsg/handle-registration/v1", &committed_reg),
            registration: committed_reg,
            phase: HandlePhase::Committed,
            amount: price("legacyone") - 10,
            payee: init.revenue,
            created_at: time(&f.ic),
            memo: Hash::new([3; 32]),
            ledger_block: Some(0),
        };

        // Construct a genuine 128-page (8 MiB bucket) schema 10 or 11 stable memory image.
        let mem = Rc::new(RefCell::new(Vec::<u8>::new()));
        {
            let mgr = MemoryManager::init_with_bucket_size(mem.clone(), 128);
            let mut cfg_cell = StableCell::<CompactStored<Option<OldConfig>>, _>::init(
                mgr.get(MemoryId::new(0)),
                CompactStored::new(&None),
            );
            cfg_cell.set(CompactStored::some(&OldConfig(OldConfigRepr {
                schema: from_schema,
                init: init.to_repr(),
                progress: SnapshotProgress {
                    snapshot: Some(snap.clone()),
                    imported: 0,
                    rolling_digest: Hash::new([0; 32]),
                    last_handle: None,
                    sealed: true,
                }
                .to_repr(),
                event_tip: tip0,
                pending: 0,
            })));
            let mut names = StableBTreeMap::<Vec<u8>, CompactStored<HandleRecord>, _>::init(
                mgr.get(MemoryId::new(1)),
            );
            let mut tree = NameTree::new(mgr.get(MemoryId::new(9)));
            for r in [&rec0, &rec1] {
                let b = handle_bucket(&r.handle);
                names.insert(
                    [&b.to_be_bytes()[..], r.handle.as_bytes()].concat(),
                    CompactStored::new(r),
                );
                tree.update(b, &[(r.handle.as_bytes().to_vec(), canonical(r))]);
            }
            if from_schema == 11 {
                let mut owners = StableBTreeSet::<Vec<u8>, _>::init(mgr.get(MemoryId::new(10)));
                for r in [&rec0, &rec1] {
                    owners.insert([owner.as_slice(), r.handle.as_bytes()].concat());
                }
            }
            let mut ops = StableBTreeMap::<[u8; 32], CompactStored<HandleOperation>, _>::init(
                mgr.get(MemoryId::new(3)),
            );
            ops.insert(
                committed_key.into_array(),
                CompactStored::new(&committed_op),
            );
            let events = StableLog::<CompactStored<HandleEvent>, _, _>::init(
                mgr.get(MemoryId::new(5)),
                mgr.get(MemoryId::new(8)),
            );
            events.append(&CompactStored::new(&ev0)).unwrap();
            let mut ownership = StableBTreeMap::<[u8; 32], CompactStored<OldReceipt>, _>::init(
                mgr.get(MemoryId::new(7)),
            );
            ownership.insert(
                receipt_key.into_array(),
                CompactStored::new(&OldReceipt(OldReceiptRepr {
                    digest: Hash::new([8; 32]),
                    record: rec1.to_repr(),
                })),
            );
        }

        f.ic.set_stable_memory(
            f.handle,
            Rc::try_unwrap(mem).unwrap().into_inner(),
            pocket_ic::common::rest::BlobCompression::NoCompression,
        );
        upgrade(&f);

        let st = stats_of(&f);
        assert_eq!(st.schema, 12);
        assert!(!st.migration_pending);
        assert_eq!(st.active_names, 2);
        assert_eq!(st.legacy_names_pending, 0);
        assert_eq!(st.owners, 2);
        assert_eq!(st.events_total, 1);
        assert_eq!(st.ops, 1);
        assert_eq!(st.ownership_receipts, 1);
        assert_eq!(st.expiry_entries, 2); // 1 committed OPS + 1 OWNERSHIP receipt

        verify_names(&f, &[rec0.clone(), rec1.clone()]);
        assert_eq!(verify_certified_config(&f), init);
        let listed: Result<Vec<HandleRecord>> = query(
            &f.ic,
            f.handle,
            person(1),
            "account_handles",
            (&owner, Option::<String>::None, 10u16),
        );
        assert_eq!(listed.unwrap(), vec![rec0, rec1]);
        let read_ev0: Option<HandleEvent> =
            query(&f.ic, f.handle, person(1), "get_handle_event", (0u64,));
        assert_eq!(read_ev0, Some(ev0));

        // New registration appends compact event seq=1 chaining from legacy tip0.
        let new_reg = registration(&f, &owner, "afterupgrade", 12);
        f.mint(person(1), price("afterupgrade"));
        f.approve_handle(person(1), price("afterupgrade"));
        authorize(&f, 1, &new_reg.intent);
        assert_eq!(
            register(&f, &new_reg).unwrap().phase,
            HandlePhase::Committed
        );
        let read_ev1: Option<HandleEvent> =
            query(&f.ic, f.handle, person(1), "get_handle_event", (1u64,));
        let ev1 = read_ev1.unwrap();
        assert_eq!(ev1.sequence, 1);
        assert_eq!(ev1.previous, tip0);
        assert_eq!(ev1.legacy_snapshot, snap.snapshot_id);

        // Pre-upgrade terminal OPS and OWNERSHIP receipts expire cleanly after default 7d TTL.
        f.ic.advance_time(Duration::from_secs(7 * 24 * 3600 + 5));
        f.ic.tick();
        f.ic.tick();
        let st_after = stats_of(&f);
        assert_eq!(st_after.ops, 0);
        assert_eq!(st_after.ownership_receipts, 0);
        assert_eq!(st_after.expiry_entries, 0);
        assert_eq!(st_after.pruned_ops, 2);
        assert_eq!(st_after.pruned_ownership, 1);
    }
}
