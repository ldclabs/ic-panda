use super::*;
use icrc_ledger_types::icrc1::account::Account;

fn config() -> Config {
    let home = Principal::from_slice(&[1]);
    Config {
        schema: STABLE_SCHEMA,
        init: HandleInit {
            environment: Environment::Local,
            issuer_namespace: "https://example.test/u/".into(),
            user_homes: vec![home],
            registration_homes: vec![home],
            ledger: home,
            ledger_fee: 10,
            revenue: Account::from(home),
            max_pending: 10,
            governance: home,
        },
        progress: SnapshotProgress {
            snapshot: None,
            imported: 0,
            rolling_digest: Hash::default(),
            last_handle: None,
            sealed: false,
        },
        legacy_event_tip: Hash::default(),
        legacy_pending: 0,
        limits: HandleLimits::default(),
        paused_homes: vec![],
        migration: MigrationState::from_legacy(11, 100),
        legacy_events_end: 0,
    }
}

fn handle(name: &str) -> HandleRecord {
    HandleRecord {
        handle: name.into(),
        display_handle: None,
        owner_account: AccountId([1; 12]),
        version: 1,
        event_tip: Hash::default(),
    }
}

fn checks_left(count: usize) -> impl Fn() -> bool {
    let left = Cell::new(count);
    move || left.replace(left.get().saturating_sub(1)) > 0
}

fn reset_store() {
    CACHED_CONFIG.with_borrow_mut(|slot| *slot = None);
    CACHED_HOT.set(None);
    save_hot(HotState {
        initialized: true,
        ..Default::default()
    });
    if memory(1).size() != 0 {
        with_legacy_names_mut(StableBTreeMap::clear_new);
    }
    if memory(3).size() != 0 {
        OPS.with_borrow_mut(StableBTreeMap::clear_new);
    }
    if memory(4).size() != 0 {
        LOCKS.with_borrow_mut(StableBTreeMap::clear_new);
    }
    if memory(7).size() != 0 {
        OWNERSHIP.with_borrow_mut(StableBTreeMap::clear_new);
    }
    if memory(10).size() != 0 {
        with_legacy_owners_mut(StableBTreeSet::clear);
    }
    if memory(11).size() != 0 {
        NAMES_V2.with_borrow_mut(StableBTreeMap::clear_new);
    }
    if memory(12).size() != 0 {
        OWNERS_V2.with_borrow_mut(StableBTreeSet::clear);
    }
    if memory(13).size() != 0 {
        EVENTS_V2.with_borrow_mut(StableBTreeMap::clear_new);
    }
    with_expiry_if_present((), StableBTreeSet::clear);
}

#[test]
fn migration_yields_without_hiding_names_or_counting_owners_twice() {
    reset_store();
    let mut c = config();
    save_cfg(c.clone());
    let rows = [handle("alice"), handle("bob")];
    for r in &rows {
        let name = r.handle.as_bytes();
        let key = NameKey::new(bucket_of(&r.handle), name);
        with_legacy_names_mut(|t| t.put(key.as_slice(), r));
        with_legacy_owners_mut(|t| t.insert([r.owner_account.as_slice(), name].concat()));
    }
    // The budget runs out between entering the phase and processing its first row.
    assert!(!step_migration(&mut c, 10, checks_left(1)));
    assert!(!c.migration.names_done);
    assert!(step_migration(&mut c, 10, checks_left(2)));
    save_cfg(c.clone());
    assert_eq!(legacy_names_len(), 1);
    assert_eq!(active_names_len(), 2);
    assert_eq!(owners_len(), 2);
    assert_eq!(
        list_account_handles(&rows[0].owner_account, None, 10).unwrap(),
        rows
    );

    assert!(step_migration(&mut c, 1, || true));
    assert!(c.migration.names_done);
    assert!(!step_migration(&mut c, 1, checks_left(0)));
    assert!(!c.migration.legacy_owners_done);
    assert_eq!(with_legacy_owners(StableBTreeSet::len), 2);
    assert!(step_migration(&mut c, 1, checks_left(1)));
    assert!(with_legacy_owners(StableBTreeSet::is_empty));
    while c.migration.is_pending() {
        assert!(step_migration(&mut c, 1, || true));
    }
    save_cfg(c);
    assert_eq!(owners_len(), 2);
    assert_eq!(
        list_account_handles(&rows[0].owner_account, None, 10).unwrap(),
        rows
    );
}

#[test]
fn backfill_and_stale_markers_preserve_the_live_retention_window() {
    reset_store();
    let mut c = config();
    c.migration.names_done = true;
    c.migration.legacy_owners_done = true;
    let r = handle("alice");
    let key = Hash::new([3; 32]);
    // The operation was unresolved at upgrade, then settled before backfill.
    let op = HandleOperation {
        registration: Registration {
            display_handle: None,
            intent: HandleIntent {
                handle_canister: c.init.governance,
                action: HandleAction::Register,
                account_id: r.owner_account,
                target_account: None,
                handle: r.handle.clone(),
                expected_version: 0,
                op_id: key,
                terms_digest: Hash::default(),
            },
            payer: c.init.revenue,
            fee: c.init.ledger_fee,
        },
        digest: key,
        phase: HandlePhase::Committed,
        amount: 200,
        payee: c.init.revenue,
        created_at: c.migration.upgrade_at_ms - 1,
        memo: key,
        ledger_block: Some(1),
    };
    let backfill_deadline = c.migration.upgrade_at_ms + c.limits.op_retention_ms;
    let live_deadline = backfill_deadline + 60_000;
    save_op(&key, &op, Some(live_deadline));
    save_ownership(&key, key, r.clone(), live_deadline);

    assert!(!step_migration(&mut c, 10, checks_left(1)));
    assert!(!c.migration.ops_done);
    assert!(step_migration(&mut c, 10, || true));
    assert!(!step_migration(&mut c, 10, checks_left(1)));
    assert!(!c.migration.ownership_done);
    assert!(step_migration(&mut c, 10, || true));
    assert!(!c.migration.is_pending());
    assert_eq!(expiry_len(), 2);

    // A duplicate marker left by the previous schema 12 build may outlive its row.
    schedule_expiry(backfill_deadline, EXPIRY_KIND_OP, &key);
    schedule_expiry(backfill_deadline, EXPIRY_KIND_OWNERSHIP, &key);
    assert_eq!(prune_expired(backfill_deadline, 10, 0, || true), (0, 0, 0));
    assert_eq!(super::op(&key).unwrap(), op);
    assert_eq!(ownership_replay(&key, &key).unwrap(), Some(r));
    // Exhaust the budget on the first removal, regardless of how many keys
    // were cheap enough to read beforehand.
    assert_eq!(
        prune_expired(live_deadline, 10, 0, || OPS
            .with_borrow(|t| t.contains_key(&key.into_array()))),
        (1, 0, 0)
    );
    assert_eq!(expiry_len(), 1);
    assert_eq!(prune_expired(live_deadline, 10, 0, || true), (0, 1, 0));
}

#[test]
fn pending_charges_reserve_bucket_space_across_lock_formats() {
    reset_store();
    let mut c = config();
    c.migration = MigrationState::done();
    save_cfg(c);
    let key = Hash::new([5; 32]);
    let old = "bucket_a0";
    let new = "bkt438857";
    let bucket = bucket_of(old);
    assert_eq!(bucket, bucket_of(new));
    let other = "bob";
    let other_bucket = bucket_of(other);
    assert_ne!(bucket, other_bucket);
    LOCKS.with_borrow_mut(|t| t.insert(old.as_bytes().to_vec(), key.into_array()));
    lock_name(bucket, new, &key);
    lock_name(other_bucket, other, &key);
    save_hot(HotState {
        initialized: true,
        pending: 3,
        ..Default::default()
    });
    assert!(!bucket_has_room(bucket, 2));
    assert!(bucket_has_room(bucket, 3));
    assert!(bucket_has_room(other_bucket, 2));

    assert_eq!(name_lock(bucket, old), Some(key.into_array()));
    unlock_name(bucket, old);
    put_name_and_owner(bucket, old, &handle(old), None);
    save_hot(HotState {
        pending: 2,
        ..hot()
    });
    assert!(!bucket_has_room(bucket, 2));
    assert!(name_lock(bucket, old).is_none());
    assert_eq!(name_lock(bucket, new), Some(key.into_array()));
    unlock_name(bucket, new);
    save_hot(HotState {
        pending: 1,
        ..hot()
    });
    assert!(bucket_has_room(bucket, 2));
}

#[test]
fn migration_rewrites_legacy_bare_locks_within_budget() {
    reset_store();
    let mut c = config();
    c.migration.names_done = true;
    c.migration.legacy_owners_done = true;
    save_cfg(c.clone());

    let k1 = Hash::new([7; 32]);
    let k2 = Hash::new([8; 32]);
    LOCKS.with_borrow_mut(|t| {
        t.insert(b"alice".to_vec(), k1.into_array());
        t.insert(b"bob".to_vec(), k2.into_array());
    });
    save_hot(HotState {
        initialized: true,
        pending: 2,
        ..Default::default()
    });

    // Budget expires before moving the first bare lock: yields without marking ops_done.
    assert!(!step_migration(&mut c, 10, checks_left(1)));
    assert!(!c.migration.ops_done);
    assert_eq!(LOCKS.with_borrow(|t| t.keys_range(vec![b'0']..).count()), 2);

    // Move one bare lock per budgeted step while preserving lookup and count.
    assert!(step_migration(&mut c, 10, checks_left(2)));
    assert!(!c.migration.ops_done);
    assert_eq!(LOCKS.with_borrow(StableBTreeMap::len), 2);
    assert_eq!(LOCKS.with_borrow(|t| t.keys_range(vec![b'0']..).count()), 1);
    assert_eq!(
        name_lock(bucket_of("alice"), "alice"),
        Some(k1.into_array())
    );
    assert_eq!(name_lock(bucket_of("bob"), "bob"), Some(k2.into_array()));

    assert!(step_migration(&mut c, 10, || true));
    assert_eq!(LOCKS.with_borrow(StableBTreeMap::len), 2);
    assert_eq!(LOCKS.with_borrow(|t| t.keys_range(vec![b'0']..).count()), 0);
    assert_eq!(
        name_lock(bucket_of("alice"), "alice"),
        Some(k1.into_array())
    );
    assert_eq!(name_lock(bucket_of("bob"), "bob"), Some(k2.into_array()));
    assert!(!bucket_has_room(bucket_of("alice"), 1));

    while c.migration.is_pending() {
        assert!(step_migration(&mut c, 10, || true));
    }
    assert!(c.migration.ops_done && c.migration.ownership_done);
}

#[test]
fn prune_skips_legacy_event_floor_in_one_step_and_caps_v2_removals() {
    reset_store();
    let mut c = config();
    c.migration = MigrationState::done();
    c.legacy_events_end = 10_000;
    save_cfg(c);

    for seq in 10_000u64..10_005 {
        let ev = CompactEvent::from_event(&HandleEvent {
            sequence: seq,
            handle: "alice".into(),
            from: None,
            to: AccountId([1; 12]),
            version: seq,
            at: 100,
            previous: Hash::default(),
            legacy_snapshot: Hash::default(),
        });
        EVENTS_V2.with_borrow_mut(|t| t.insert(seq, ev));
    }
    save_hot(HotState {
        initialized: true,
        events_len: 10_005,
        events_floor: 0,
        ..Default::default()
    });

    // Retain 2 events (target floor = 10_003) with max_items = 2:
    // hides all 10_000 legacy events in O(1) and removes only 2 v2 rows.
    assert_eq!(prune_expired(100, 2, 2, || true), (0, 0, 10_002));
    assert_eq!(hot().events_floor, 10_002);
    assert_eq!(EVENTS_V2.with_borrow(StableBTreeMap::len), 3);

    // Next call drops the final excess v2 row.
    assert_eq!(prune_expired(100, 2, 2, || true), (0, 0, 1));
    assert_eq!(hot().events_floor, 10_003);
    assert_eq!(EVENTS_V2.with_borrow(StableBTreeMap::len), 2);
}
