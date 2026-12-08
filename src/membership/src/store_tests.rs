use super::*;
use crate::fixture;
use dmsg_protocol::integration::product_decision_hash;
use dmsg_types::{Environment, integration::*, membership::Eligibility};

fn init_test() {
    init_fresh(MembershipInit {
        environment: Environment::Local,
        governance: fixture::base::principal(9),
        sns_root: fixture::base::principal(9),
        panda_ledger: fixture::base::principal(9),
    });
}

fn claim_for(index: u64, actor: Principal) -> Claim {
    let mut request = fixture::claim();
    request.terms.offer.operation_id = digest("membership/test-operation", &index);
    request.terms.neuron_id = digest("membership/test-neuron", &index);
    request.terms.actor = actor;
    Claim::new(panda_claim_id(&request.terms), request)
}

#[test]
fn reader_index_pages_only_authorized_claims() {
    init_test();
    let at = fixture::base::NOW;
    let reader = fixture::base::principal(40);
    for i in 0..100 {
        let mut c = claim_for(
            i,
            fixture::base::principal(if i % 25 == 0 { 40 } else { 41 }),
        );
        save(&mut c, at);
    }
    let first = operations(reader, false, None, 2).unwrap();
    assert_eq!(first.claims.len(), 2);
    assert!(first.claims.iter().all(|c| c.terms.actor == reader));
    let second = operations(reader, false, first.next, 2).unwrap();
    assert_eq!(second.claims.len(), 2);
    assert!(second.next.is_none());
    assert!(first.claims.last().unwrap().claim_id < second.claims[0].claim_id);
    assert!(
        operations(fixture::base::principal(42), false, None, 32)
            .unwrap()
            .claims
            .is_empty()
    );
    assert_eq!(operations(reader, true, None, 32).unwrap().claims.len(), 32);
}

#[test]
fn terminal_cleanup_distinguishes_permanent_and_expirable_tombstones() {
    init_test();
    let at = fixture::base::NOW;
    let actor = fixture::base::principal(40);
    let mut closed = vec![];
    for i in 0..33 {
        let mut c = claim_for(i, actor);
        c.cancel().unwrap();
        save(&mut c, at);
        closed.push(c);
    }
    // One Released claim that did prepare Apply -> permanent tombstone.
    let mut applied = claim_for(99, actor);
    applied.product_reserved = true;
    applied.observe(Eligibility::Eligible, at, at).unwrap();
    applied.preparing_apply(at).unwrap();
    let d = applied.decision.clone().unwrap();
    applied
        .accept(ProductReceipt {
            version: COMMERCE_VERSION,
            decision_id: d.decision_id,
            decision_hash: product_decision_hash(&d),
            adapter: d.offer.adapter,
            outcome: ProductOutcome::Applied {
                business_revision: 1,
                contract_id: Hash::new([77; 32]),
                committed_until_ms: d.offer.expires_at_ms,
            },
            applied_at_ms: at,
        })
        .unwrap();
    let end = applied.view.committed_until_ms;
    applied.expire(end).unwrap();
    save(&mut applied, end);

    let until = closed[0].retain_until_ms.unwrap();
    let mut unknown = claim_for(100, actor);
    unknown.product_reserved = true;
    unknown.observe(Eligibility::Eligible, at, at).unwrap();
    unknown.preparing_apply(at).unwrap();
    save(&mut unknown, at);
    let mut committed = claim_for(101, actor);
    committed.view.status = PandaClaimStatus::Active;
    committed.view.observed_at_ms = at;
    committed.view.committed_until_ms = at + 365 * DAY;
    save(&mut committed, at);

    assert_eq!(prune_history(until - 1), 0);
    assert_eq!(prune_history(until), 32);
    assert_eq!(prune_history(until), 1);
    assert_eq!(prune_history(until), 0);
    assert_eq!(live_claims(), 2);
    assert_eq!(load(unknown.view.claim_id).unwrap(), unknown);
    assert_eq!(load(committed.view.claim_id).unwrap(), committed);

    let c = &closed[0];
    assert_eq!(load(c.view.claim_id), Err(Error::ResultExpired));
    assert_eq!(
        replay(c.view.claim_id, &c.view.terms),
        Err(Error::ResultExpired)
    );
    let mut changed = c.view.terms.clone();
    changed.neuron_id = Hash::new([99; 32]);
    assert_eq!(
        replay(c.view.claim_id, &changed),
        Err(Error::IdempotencyConflict)
    );
    assert!(CERT_V2.with_borrow(|t| t.get(&key(c.view.claim_id)).is_none()));
    assert_eq!(operations(actor, false, None, 32).unwrap().claims.len(), 3);
    assert_eq!(hot_state().expirable_tombstones, 33);
    assert_eq!(hot_state().permanent_tombstones, 0);

    // Compact the post-Apply Released claim too.
    let applied_until = applied.retain_until_ms.unwrap();
    assert_eq!(prune_history(applied_until), 1);
    assert_eq!(hot_state().permanent_tombstones, 1);

    // Before pre_apply_tombstone_ttl_ms elapses, pre-Apply tombstones remain reserved.
    let ttl = with_config(|cfg| cfg.limits.pre_apply_tombstone_ttl_ms);
    assert_eq!(prune_expired_tombstones(until + ttl - 1, 64), 0);
    // Once TTL passes, all 33 pre-Apply tombstones expire while the permanent one stays forever.
    assert_eq!(prune_expired_tombstones(until + ttl, 64), 33);
    assert_eq!(hot_state().expirable_tombstones, 0);
    assert_eq!(hot_state().permanent_tombstones, 1);
    assert_eq!(load(c.view.claim_id), Err(Error::NotFound));
    assert_eq!(load(applied.view.claim_id), Err(Error::ResultExpired));
}

#[test]
fn product_calls_isolate_adapter_from_actor_share_and_enforce_caps() {
    init_test();
    let at = fixture::base::NOW;
    let actor = fixture::base::principal(1);
    let id = Hash::new([1; 32]);
    let guard = product_call(id, actor, false, at).unwrap();
    assert!(matches!(
        product_call(id, actor, false, at),
        Err(Error::Pending)
    ));
    assert_eq!(LIMITS.with_borrow(|l| l.products.used), 1);
    drop(guard);
    for _ in 1..10 {
        drop(product_call(id, actor, false, at).unwrap());
    }
    assert!(matches!(
        product_call(id, actor, false, at),
        Err(Error::QuotaExceeded)
    ));
    // Product adapter can still reconcile this actor's claim using global headroom.
    drop(product_call(id, actor, true, at).unwrap());
    for i in 0..189 {
        reserve_call(
            at,
            CallBudget::Product {
                actor: Principal::from_slice(&(i + 1000u64).to_be_bytes()),
                is_adapter: false,
            },
        )
        .unwrap();
    }
    assert!(matches!(
        product_call(id, fixture::base::principal(2), true, at),
        Err(Error::QuotaExceeded)
    ));
    drop(product_call(id, actor, false, at + MINUTE).unwrap());
}

#[test]
fn qualification_budget_reserves_active_renewals_and_bounds_direct_actors() {
    init_test();
    let at = fixture::base::NOW;
    // Default global sns_reads = 200, reserved_active = 100 -> non-active cap = 100.
    for i in 0..100 {
        let caller = Principal::from_slice(&(i + 3000u64).to_be_bytes());
        reserve_call(
            at,
            CallBudget::Qualification {
                caller,
                is_adapter: false,
                is_active_renewal: false,
            },
        )
        .unwrap();
    }
    assert_eq!(
        reserve_call(
            at,
            CallBudget::Qualification {
                caller: Principal::from_slice(&9999u64.to_be_bytes()),
                is_adapter: false,
                is_active_renewal: false,
            },
        ),
        Err(Error::QuotaExceeded)
    );
    // Reserved 100 slots remain available for adapter Active renewals.
    for _ in 0..100 {
        reserve_call(
            at,
            CallBudget::Qualification {
                caller: fixture::base::principal(6),
                is_adapter: true,
                is_active_renewal: true,
            },
        )
        .unwrap();
    }
    assert_eq!(
        reserve_call(
            at,
            CallBudget::Qualification {
                caller: fixture::base::principal(6),
                is_adapter: true,
                is_active_renewal: true,
            },
        ),
        Err(Error::QuotaExceeded)
    );
    // Per-actor limit (10/min) applies to direct callers on a fresh minute.
    let single = fixture::base::principal(77);
    for _ in 0..10 {
        reserve_call(
            at + MINUTE,
            CallBudget::Qualification {
                caller: single,
                is_adapter: false,
                is_active_renewal: true,
            },
        )
        .unwrap();
    }
    assert_eq!(
        reserve_call(
            at + MINUTE,
            CallBudget::Qualification {
                caller: single,
                is_adapter: false,
                is_active_renewal: true,
            },
        ),
        Err(Error::QuotaExceeded)
    );
}

#[test]
fn a_small_service_can_still_qualify_new_applications() {
    init_test();
    let caller = fixture::base::principal(1);
    let mut cfg = config();
    cfg.service = Some(PandaServiceConfig {
        commerce_homes: vec![],
        qualifications_per_minute: 2,
        authorizations_per_minute: 10,
        product_calls_per_minute: 10,
        max_claims: 10,
        hourly_applications: 10,
    });
    save_config(&cfg);
    let read = |active| {
        reserve_call(
            fixture::base::NOW,
            CallBudget::Qualification {
                caller,
                is_adapter: false,
                is_active_renewal: active,
            },
        )
    };
    assert_eq!(read(false), Ok(()));
    assert_eq!(read(false), Err(Error::QuotaExceeded));
    assert_eq!(read(true), Ok(()));
}

#[test]
fn record_owner_refresh_evicts_earliest_entry_when_full() {
    init_test();
    let at = fixture::base::NOW;
    for i in 0..MAX_OWNER_COOLDOWN_ENTRIES {
        let mut id = [0u8; 32];
        id[..8].copy_from_slice(&(i as u64).to_be_bytes());
        record_owner_refresh(id, at + i as u64);
    }
    let extra = [0xff; 32];
    let now = at + MAX_OWNER_COOLDOWN_ENTRIES as u64;
    assert_eq!(
        check_owner_refresh_cooldown(extra, now),
        Err(Error::QuotaExceeded)
    );
    // Recording after an in-flight verified read evicts the earliest-expiring entry (`0`)
    // instead of failing and discarding the observation.
    record_owner_refresh(extra, now);
    assert_eq!(
        LIMITS.with_borrow(|l| l.owner_cooldowns.len()),
        MAX_OWNER_COOLDOWN_ENTRIES
    );
    assert_eq!(
        check_owner_refresh_cooldown(extra, now),
        Err(Error::Pending)
    );
    assert!(LIMITS.with_borrow(|l| !l.owner_cooldowns.contains_key(&[0u8; 32])));
}

#[test]
fn quotes_exhausting_the_authorization_budget_leave_activations_available() {
    init_test();
    let at = fixture::base::NOW;
    let caller = |i: u64| Principal::from_slice(&(i + 2000).to_be_bytes());
    for i in 0..200 {
        reserve_call(at, CallBudget::Authorization(caller(i))).unwrap();
    }
    assert_eq!(
        reserve_call(at, CallBudget::Authorization(caller(200))),
        Err(Error::QuotaExceeded)
    );
    for _ in 0..10 {
        reserve_call(at, CallBudget::Activation(caller(0))).unwrap();
    }
    assert_eq!(
        reserve_call(at, CallBudget::Activation(caller(0))),
        Err(Error::QuotaExceeded)
    );
    reserve_call(at, CallBudget::Activation(caller(1))).unwrap();
}

#[test]
fn pure_active_lease_renewal_skips_cert_update_without_breaking_witness() {
    init_test();
    let at = fixture::base::NOW;
    let mut c = claim_for(1, fixture::base::principal(10));
    let id = c.view.claim_id;
    c.product_reserved = true;
    c.observe(Eligibility::Eligible, at, at).unwrap();
    c.preparing_apply(at).unwrap();
    let d = c.decision.clone().unwrap();
    c.accept(ProductReceipt {
        version: COMMERCE_VERSION,
        decision_id: d.decision_id,
        decision_hash: product_decision_hash(&d),
        adapter: d.offer.adapter,
        outcome: ProductOutcome::Applied {
            business_revision: 1,
            contract_id: Hash::new([12; 32]),
            committed_until_ms: d.offer.expires_at_ms,
        },
        applied_at_ms: at,
    })
    .unwrap();
    insert_new_claim(&mut c, at, true);
    let initial_hash = CERT_V2.with_borrow(|t| t.get(&key(id))).unwrap();
    let initial_root = CERT_V2.with_borrow(|t| t.root_hash());

    // Pure Active/Eligible renewal leaves CERT untouched while advancing live lease.
    let old_hot = load_hot(id).unwrap();
    let mut new_hot = old_hot;
    let renew_at = at + PANDA_LEASE_MS - 5 * MINUTE;
    new_hot.observed_at_ms = renew_at;
    new_hot.valid_until_ms = renew_at + PANDA_LEASE_MS;
    new_hot.max_issued_lease_ms = new_hot.valid_until_ms;
    assert!(!save_hot_only(id, &old_hot, &mut new_hot, renew_at, true));
    assert_eq!(CERT_V2.with_borrow(|t| t.root_hash()), initial_root);

    let loaded = load(id).unwrap();
    assert_eq!(loaded.view.valid_until_ms, renew_at + PANDA_LEASE_MS);
    assert_eq!(loaded.view.lease_revision, 2);
    // Certified snapshot still hashes identically to the stored leaf!
    let cert_bytes = canonical(&loaded.certified_view());
    assert_eq!(dmsg_runtime::cert_map::leaf_hash(&cert_bytes), initial_hash);

    // Explicit recertify updates the leaf to the latest lease revision.
    let synced = recertify_claim(id).unwrap();
    assert_eq!(synced.lease_revision, 2);
    assert_ne!(CERT_V2.with_borrow(|t| t.root_hash()), initial_root);
    let synced_bytes = canonical(&load(id).unwrap().certified_view());
    assert_eq!(
        dmsg_runtime::cert_map::leaf_hash(&synced_bytes),
        CERT_V2.with_borrow(|t| t.get(&key(id))).unwrap()
    );
}

#[test]
fn terminated_claim_blocks_contiguous_renewal_and_releases_at_issued_lease() {
    init_test();
    let at = fixture::base::NOW;
    let actor = fixture::base::principal(40);
    let mut c = claim_for(200, actor);
    c.view.status = PandaClaimStatus::Active;
    c.view.committed_until_ms = c.view.terms.offer.expires_at_ms;
    c.observe(Eligibility::Eligible, at, at).unwrap();
    save(&mut c, at);
    let issued = at + PANDA_LEASE_MS;
    let check_at = issued - 5 * MINUTE;
    c.observe(Eligibility::Ineligible, check_at, check_at)
        .unwrap();
    save(&mut c, check_at);
    assert_eq!(c.view.status, PandaClaimStatus::Terminated);

    // Contiguous next-term application is blocked while prior claim is Terminated.
    let mut next_terms = c.view.terms.clone();
    next_terms.offer.starts_at_ms = c.view.terms.offer.expires_at_ms;
    next_terms.offer.expires_at_ms = next_terms.offer.starts_at_ms + 365 * DAY;
    assert_eq!(
        check_occupancy(&next_terms, issued - 1),
        Err(Error::NeuronOccupied)
    );
    // Released exactly at `issued` (NOT `check_at + PANDA_LEASE_MS`!).
    assert_eq!(check_occupancy(&c.view.terms, issued), Ok(()));
    assert_eq!(
        load(c.view.claim_id).unwrap().view.status,
        PandaClaimStatus::Released
    );
}

#[test]
fn schema4_incremental_migration_preserves_claims_tombstones_and_cert_root() {
    let init = MembershipInit {
        environment: Environment::Local,
        governance: fixture::base::principal(9),
        sns_root: fixture::base::principal(9),
        panda_ledger: fixture::base::principal(9),
    };
    let at = fixture::base::NOW;
    let mut legacy_claims = Vec::new();
    let mut ids = Vec::new();
    for i in 0..5u64 {
        let req = claim_for(i, fixture::base::principal(40 + i as u8));
        ids.push(req.view.claim_id);
        legacy_claims.push(crate::migration::Schema4Claim {
            view: req.view,
            authorization: req.authorization.unwrap(),
            decision: None,
            product_reserved: true,
            reservation_released: false,
            generation: i,
            busy_until_ms: 0,
            retain_until_ms: None,
        });
    }
    let tomb_id = digest("legacy-tomb", &1u64);
    let tomb_hash = digest("legacy-tomb-hash", &1u64);
    seed_legacy_schema4_for_test(
        init,
        vec![fixture::base::rate()],
        legacy_claims,
        vec![(tomb_id, tomb_hash)],
    );
    let expected_root = LEGACY_CERT.with_borrow(|c| c.root_hash());

    // Transition schema 4 -> 5 without exhausting all rows (step 2 at a time manually).
    clear_caches();
    let mut c = STABLE_CONFIG.with_borrow(|s| s.get().0.clone()).unwrap();
    assert_eq!(c.schema, LEGACY_STABLE_SCHEMA);
    c.schema = STABLE_SCHEMA;
    c.claim_schema = CLAIM_SCHEMA;
    c.migration = MigrationState {
        claims_done: false,
        tombstones_done: false,
    };
    save_config(&c);
    let mut h = FixedHotState {
        live_claims: 5,
        last_policy_version: 1,
        sns_verified_at_ms: 1_000,
        application_hour: 42,
        applications: 7,
        ..Default::default()
    };
    h.set_sns_verified(true);
    save_hot_state(h);

    // Dual-read counts stay exact across interrupted incremental batches.
    assert!(!step_migration(2, 1));
    assert_eq!(full_claims(), 5);
    assert_eq!(tombstones(), 1);
    assert!(load(ids[4]).is_ok());
    assert_eq!(load(tomb_id), Err(Error::ResultExpired));

    assert!(!step_migration(2, 1));
    assert_eq!(full_claims(), 5);

    assert!(step_migration(2, 2));
    assert!(!migration_pending());
    assert_eq!(full_claims(), 5);
    assert_eq!(tombstones(), 1);
    assert_eq!(hot_state().permanent_tombstones, 1);
    assert_eq!(hot_state().live_claims, 5);
    assert_eq!(CERT_V2.with_borrow(|t| t.root_hash()), expected_root);
    assert_eq!(LEGACY_CLAIMS.with_borrow(|t| t.len()), 0);
    assert_eq!(LEGACY_TOMBSTONES.with_borrow(|t| t.len()), 0);
    for id in ids {
        assert_eq!(load(id).unwrap().view.status, PandaClaimStatus::Checking);
    }
    let _ = at;
}

#[test]
fn a_migration_slice_moves_reader_occupancy_and_certified_view_together() {
    init_test();
    let at = fixture::base::NOW;
    let reader = fixture::base::principal(40);
    let mut cfg = config();
    cfg.migration.claims_done = false;
    save_config(&cfg);
    for tag in [1, 2] {
        let mut claim = claim_for(tag, reader);
        let id = Hash::new([tag as u8; 32]);
        claim.view.claim_id = id;
        claim.view.terms.sns_governance = cfg.init.governance;
        let nk = legacy_neuron_key(&claim.view.terms);
        let mut view = cbor2::Value::serialized(&claim.view).unwrap();
        // Claim schema 2 certified the view before the two compatibility fields were added.
        view.as_map_mut().unwrap().retain(|(k, _)| {
            !matches!(k.as_text(), Some("cooling_until_ms" | "repair_elapsed_ms"))
        });
        let leaf = canonical(&view);
        let row = crate::migration::Schema4Claim {
            view: claim.view,
            authorization: claim.authorization.unwrap(),
            decision: None,
            product_reserved: false,
            reservation_released: false,
            generation: 0,
            busy_until_ms: 0,
            retain_until_ms: None,
        };
        let mut row = cbor2::Value::serialized(&row).unwrap();
        row.as_map_mut()
            .unwrap()
            .iter_mut()
            .find(|(k, _)| k.as_text() == Some("view"))
            .unwrap()
            .1 = view;
        LEGACY_CLAIMS.with_borrow_mut(|t| t.insert(id.to_vec(), Raw(canonical(&row))));
        LEGACY_READERS.with_borrow_mut(|t| t.insert(legacy_reader_key(reader, id), ()));
        LEGACY_NEURONS.with_borrow_mut(|t| t.put(nk.as_slice(), &vec![id]));
        LEGACY_CERT.with_borrow_mut(|t| t.set(key(id), dmsg_runtime::cert_map::leaf_hash(&leaf)));
        assert_eq!(certified_claim_bytes(id, reader).unwrap(), leaf);
    }
    mutate_hot_state(|h| h.live_claims = 2);
    assert!(!step_migration(1, 0));
    let id = Hash::new([1; 32]);
    let old = load(id).unwrap();
    let leaf = certified_claim_bytes(id, reader).unwrap();
    assert_eq!(
        LEGACY_CERT.with_borrow(|t| t.get(&key(id))),
        Some(dmsg_runtime::cert_map::leaf_hash(&leaf))
    );
    let mut cancelled = old.clone();
    cancelled.cancel().unwrap();
    update_claim(&mut cancelled, &old, at, true);
    assert!(neuron_claim_ids(old.view.terms.neuron_id).is_empty());
    assert_eq!(prune_history(cancelled.retain_until_ms.unwrap()), 1);
    let page = operations(reader, false, None, 2).unwrap();
    assert_eq!(page.claims.len(), 1);
    assert_eq!(page.claims[0].claim_id, Hash::new([2; 32]));
}

#[test]
#[ignore = "native 1,000/10,000 terminal-history and indexed-query sample"]
fn history_profile() {
    init_test();
    let at = fixture::base::NOW;
    for count in [1_000u64, 10_000] {
        let present = full_claims();
        for i in present..count {
            let mut c = claim_for(i, fixture::base::principal(9));
            c.cancel().unwrap();
            c.mark_reservation_released();
            insert_new_claim(&mut c, at, false);
        }
        let start = std::time::Instant::now();
        assert!(
            operations(fixture::base::principal(99), false, None, 32)
                .unwrap()
                .claims
                .is_empty()
        );
        let query_ms = start.elapsed().as_secs_f64() * 1000.;
        let pages: u64 = [12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22]
            .into_iter()
            .map(memory_pages)
            .sum();
        println!(
            "MEMBERSHIP count={count} stable_bytes={} empty_reader_ms={query_ms:.3}",
            pages * 65536
        );
    }
    let after = at + APPLICATION_TTL_MS + HISTORY_RETENTION_MS;
    while prune_history(after) > 0 {}
    println!(
        "MEMBERSHIP compacted=10000 full={} tombstones={} certified={}",
        full_claims(),
        tombstones(),
        CERT_V2.with_borrow(|t| t.len()),
    );
}
