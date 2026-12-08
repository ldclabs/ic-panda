use super::*;

fn counters(f: &Fixture) -> (u64, u64, bool, u64, u64) {
    candid::decode_args(
        &f.ic
            .query_call(
                f.sns,
                person(1),
                "membership_fixture_counts",
                candid::encode_args(()).unwrap(),
            )
            .unwrap(),
    )
    .unwrap()
}

fn failure(f: &Fixture, error: Option<Error>) {
    void(
        &f.ic,
        f.sns,
        person(1),
        "membership_fixture_failure",
        (error, None::<Error>),
    );
}

fn mock_request(f: &Fixture, id: AccountId) -> PandaClaimRequest {
    let at = time(&f.ic);
    let product = ProductRegistration {
        version: 2,
        environment: Environment::Local,
        product_id: "mock".into(),
        config_version: 1,
        quote_authority: f.sns,
        beneficiary_authorities: vec![f.sns],
        adapter: f.sns,
        subject_schema: "fixture-account-v1".into(),
        subject_size: 12,
        merchant: account(person(60)),
        ledgers: vec![f.ledger, f.ledger2],
        terms_hash: Hash::new([101; 32]),
        paused: false,
    };
    let registered: Result<()> = update(
        &f.ic,
        f.commerce,
        f.sns,
        "register_integration_product",
        (product.clone(),),
    );
    registered.unwrap();
    let app = AppRegistration {
        version: 1,
        environment: Environment::Local,
        app_id: "mock".into(),
        config_version: 1,
        origins: vec!["https://dmsg.test".into()],
        product_ids: vec!["mock".into()],
        capabilities: vec![AppCapability::Checkout],
        profiles: vec![],
        authentication_receiver: f.sns,
        action_authority: f.sns,
        action_schema: None,
        paused: false,
    };
    let registered: Result<()> =
        update(&f.ic, f.commerce, f.sns, "register_integration_app", (app,));
    registered.unwrap();
    let scheduled: Result<PandaRatePolicy> = update(
        &f.ic,
        f.membership,
        f.sns,
        "schedule_panda_rate",
        (PandaRatePolicy {
            version: 2,
            environment: Environment::Local,
            policy_version: 2,
            product_ids: vec!["mock".into()],
            r_num: 5000,
            r_den: 1,
            published_at_ms: at - POLICY_NOTICE_MS,
            effective_at_ms: at,
        },),
    );
    scheduled.unwrap();
    let bill = BillingOffer {
        version: 2,
        environment: Environment::Local,
        app_id: "mock".into(),
        product_id: "mock".into(),
        offer_id: Hash::new([210; 32]),
        operation_id: Hash::new([211; 32]),
        beneficiary: Beneficiary {
            product_id: "mock".into(),
            authority_canister: f.sns,
            subject_schema: product.subject_schema,
            subject_bytes: id.to_vec().into(),
        },
        quote_authority: f.sns,
        adapter: f.sns,
        sku: "annual".into(),
        product_terms_hash: product.terms_hash,
        expected_business_revision: 1,
        amount_usd_micros: 10_000_000,
        starts_at_ms: at,
        expires_at_ms: at + 365 * DAY,
        issued_at_ms: at,
        accept_by_ms: at + OFFER_TTL_MS,
        allowed_settlement_methods: vec![SettlementMethod::Panda],
    };
    void(
        &f.ic,
        f.sns,
        person(1),
        "configure_membership_fixture",
        (f.membership, bill.clone()),
    );
    let terms: Result<PandaApplicationTerms> = update(
        &f.ic,
        f.membership,
        person(1),
        "quote_panda_subscription",
        (bill.clone(), f.user, id, Hash::new([44; 32])),
    );
    let terms = terms.unwrap();
    let authorization = approve(
        f,
        &id,
        &bill,
        f.membership,
        ApprovalPurpose::PandaSubscription,
        panda_application_hash(&terms),
        212,
    );
    PandaClaimRequest {
        terms,
        authorization,
    }
}

#[test]
fn temporary_reservation_failures_retry_with_limits_and_archive_without_replaying() {
    let f = Fixture::commercial();
    let account = f.create(1);
    neuron(&f, 100_000_000_000_100);
    let request = mock_request(&f, account);
    let id = panda_claim_id(&request.terms);
    let unavailable = Error::Unavailable("temporary product authority".into());
    failure(&f, Some(unavailable.clone()));
    let result: Result<PandaClaimView> = update(
        &f.ic,
        f.membership,
        person(1),
        "request_panda_claim",
        (request.clone(),),
    );
    assert_eq!(result, Err(unavailable.clone()));
    let view: Result<PandaClaimView> =
        query(&f.ic, f.membership, person(1), "get_panda_claim", (id,));
    assert_eq!(view.unwrap().status, PandaClaimStatus::Checking);
    for error in [
        Error::ExecutionUnknown,
        Error::Pending,
        Error::QuotaExceeded,
    ] {
        failure(&f, Some(error.clone()));
        let retry: Result<PandaClaimView> = update(
            &f.ic,
            f.membership,
            person(1),
            "reconcile_panda_claim",
            (id,),
        );
        assert_eq!(retry, Err(error));
    }
    failure(&f, Some(unavailable.clone()));
    for _ in 4..10 {
        let retry: Result<PandaClaimView> = update(
            &f.ic,
            f.membership,
            person(1),
            "reconcile_panda_claim",
            (id,),
        );
        assert_eq!(retry, Err(unavailable.clone()));
    }
    let limited: Result<PandaClaimView> = update(
        &f.ic,
        f.membership,
        person(1),
        "reconcile_panda_claim",
        (id,),
    );
    assert_eq!(limited, Err(Error::QuotaExceeded));
    assert_eq!(counters(&f).0, 10);
    f.ic.advance_time(Duration::from_millis(MINUTE));
    failure(&f, None);
    void(
        &f.ic,
        f.sns,
        person(1),
        "membership_fixture_callback",
        (id, false),
    );
    let paused: Result<()> = update(&f.ic, f.membership, f.sns, "set_admission_pause", (true,));
    paused.unwrap();
    let recovered: Result<PandaClaimView> = update(
        &f.ic,
        f.membership,
        person(1),
        "reconcile_panda_claim",
        (id,),
    );
    assert_eq!(recovered.unwrap().status, PandaClaimStatus::Checking);
    assert_eq!(counters(&f).0, 11);
    assert!(counters(&f).2);
    let cancelled: Result<PandaClaimView> = update(
        &f.ic,
        f.membership,
        person(1),
        "cancel_panda_application",
        (id,),
    );
    assert_eq!(cancelled.unwrap().status, PandaClaimStatus::Cancelled);
    let before = counters(&f);
    for _ in 0..12 {
        let result: Result<PandaClaimView> = update(
            &f.ic,
            f.membership,
            person(1),
            "reconcile_panda_claim",
            (id,),
        );
        assert_eq!(result.unwrap().status, PandaClaimStatus::Cancelled);
    }
    assert_eq!(counters(&f), before);
    f.ic.advance_time(Duration::from_millis(32 * DAY));
    let swept: Result<u32> = update(
        &f.ic,
        f.membership,
        person(1),
        "sweep_panda_commitments",
        (),
    );
    swept.unwrap();
    f.ic.upgrade_canister(
        f.membership,
        wasm("membership"),
        candid::encode_args(()).unwrap(),
        None,
    )
    .unwrap();
    let expired: Result<PandaClaimView> =
        query(&f.ic, f.membership, person(1), "get_panda_claim", (id,));
    assert_eq!(expired, Err(Error::ResultExpired));
    let retry: Result<PandaClaimView> = update(
        &f.ic,
        f.membership,
        person(1),
        "request_panda_claim",
        (request.clone(),),
    );
    assert_eq!(retry, Err(Error::ResultExpired));
    let mut changed = request;
    changed.terms.neuron_id = Hash::new([77; 32]);
    let conflict: Result<PandaClaimView> = update(
        &f.ic,
        f.membership,
        person(1),
        "request_panda_claim",
        (changed,),
    );
    assert_eq!(conflict, Err(Error::IdempotencyConflict));
    let page: Result<PandaOperationsPage> = query(
        &f.ic,
        f.membership,
        person(1),
        "panda_operations",
        (None::<Hash>, 32u16),
    );
    assert!(page.unwrap().claims.is_empty());
}

#[test]
fn a_refused_reservation_retry_releases_an_earlier_unknown_attempt() {
    let f = Fixture::commercial();
    let account = f.create(1);
    neuron(&f, 100_000_000_000_100);
    let req = mock_request(&f, account);
    let id = panda_claim_id(&req.terms);
    failure(&f, Some(Error::ExecutionUnknown));
    let first: Result<PandaClaimView> = update(
        &f.ic,
        f.membership,
        person(1),
        "request_panda_claim",
        (req,),
    );
    assert_eq!(first, Err(Error::ExecutionUnknown));
    failure(&f, Some(Error::Forbidden));
    let result: Result<PandaClaimView> = update(
        &f.ic,
        f.membership,
        person(1),
        "reconcile_panda_claim",
        (id,),
    );
    assert_eq!(result.unwrap().status, PandaClaimStatus::Rejected);
    assert_eq!(counters(&f).1, 1);
}

#[test]
fn cancellation_during_reservation_ignores_late_errors_and_unlocks_recovery() {
    let f = Fixture::commercial();
    let account = f.create(1);
    let request = mock_request(&f, account);
    let id = panda_claim_id(&request.terms);
    failure(&f, Some(Error::Unavailable("late failure".into())));
    void(
        &f.ic,
        f.sns,
        person(1),
        "membership_fixture_callback",
        (id, true),
    );
    let result: Result<PandaClaimView> = update(
        &f.ic,
        f.membership,
        person(1),
        "request_panda_claim",
        (request,),
    );
    assert_eq!(result.unwrap().status, PandaClaimStatus::Cancelled);
    // The reentrant cancellation returned its durable view; the release it could
    // not make beside the in-flight reservation follows once that call returns.
    assert!(!counters(&f).2);
    assert_eq!(counters(&f).1, 1);
    let recovered: Result<PandaClaimView> = update(
        &f.ic,
        f.membership,
        person(1),
        "reconcile_panda_claim",
        (id,),
    );
    assert_eq!(recovered.unwrap().status, PandaClaimStatus::Cancelled);
    assert_eq!(counters(&f).1, 1);
    // `request_panda_claim` qualifies the neuron once before reserving the adapter interval.
    assert_eq!(counters(&f).4, 1);
}

#[test]
fn activation_rechecks_a_neuron_before_applying() {
    let f = Fixture::commercial();
    let account = f.create(1);
    neuron(&f, 100_000_000_000_100);
    let bill = offer(&f, &account, 220);
    let terms: Result<PandaApplicationTerms> = update(
        &f.ic,
        f.membership,
        person(1),
        "quote_panda_subscription",
        (bill.clone(), f.user, account, Hash::new([44; 32])),
    );
    let terms = terms.unwrap();
    let authorization = approve(
        &f,
        &account,
        &bill,
        f.membership,
        ApprovalPurpose::PandaSubscription,
        panda_application_hash(&terms),
        221,
    );
    let result: Result<PandaClaimView> = update(
        &f.ic,
        f.membership,
        person(1),
        "request_panda_claim",
        (PandaClaimRequest {
            terms: terms.clone(),
            authorization: authorization.clone(),
        },),
    );
    let claim = result.unwrap();
    assert_eq!(claim.status, PandaClaimStatus::Checking);
    let reads = counters(&f).4;
    // The first observation was eligible; activation must not trust it after
    // the neuron changes and must read the SNS once more before applying.
    neuron(&f, 0);
    let advanced: Result<PandaClaimView> = update(
        &f.ic,
        f.membership,
        person(1),
        "advance_panda_claim",
        (claim.claim_id, authorization),
    );
    assert_eq!(advanced, Err(Error::MembershipIneligible));
    assert_eq!(counters(&f).4, reads + 1);
    let rejected: Result<PandaClaimView> = query(
        &f.ic,
        f.membership,
        person(1),
        "get_panda_claim",
        (claim.claim_id,),
    );
    assert_eq!(rejected.unwrap().status, PandaClaimStatus::Rejected);
}

#[test]
fn concurrent_sns_configuration_checks_share_one_call_and_retry_after_failure() {
    let f = Fixture::commercial();
    let start = counters(&f).3;
    f.ic.advance_time(Duration::from_millis(PANDA_LEASE_MS + 1));
    f.ic.tick();
    let run = || {
        let calls: Vec<_> = (0..16)
            .map(|_| {
                f.ic.submit_call(
                    f.membership,
                    person(1),
                    "verify_sns_configuration",
                    candid::encode_args(()).unwrap(),
                )
                .unwrap()
            })
            .collect();
        calls
            .into_iter()
            .map(|id| candid::decode_one::<Result<()>>(&f.ic.await_call(id).unwrap()).unwrap())
            .collect::<Vec<_>>()
    };
    let results = run();
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert!(
        results
            .iter()
            .all(|r| r.is_ok() || *r == Err(Error::Pending))
    );
    assert_eq!(counters(&f).3, start + 1);
    void(&f.ic, f.sns, person(1), "set_decimals", (6u8,));
    f.ic.advance_time(Duration::from_millis(PANDA_LEASE_MS + 1));
    f.ic.tick();
    let results = run();
    assert_eq!(
        results
            .iter()
            .filter(|r| **r == Err(Error::UnsupportedProtocol))
            .count(),
        1
    );
    assert!(
        results
            .iter()
            .all(|r| *r == Err(Error::UnsupportedProtocol) || *r == Err(Error::Pending))
    );
    assert_eq!(counters(&f).3, start + 2);
    void(&f.ic, f.sns, person(1), "set_decimals", (8u8,));
    // Immediate retry within the default 15-second SNS failure cooldown is rejected before consensus.
    assert!(
        f.ic.update_call(
            f.membership,
            person(1),
            "verify_sns_configuration",
            candid::encode_args(()).unwrap(),
        )
        .is_err()
    );
    f.ic.advance_time(Duration::from_secs(16));
    f.ic.tick();
    let results = run();
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert!(
        results
            .iter()
            .all(|r| r.is_ok() || *r == Err(Error::Pending))
    );
    assert_eq!(counters(&f).3, start + 3);
}

#[test]
fn activation_waiting_on_sns_cannot_outlive_its_authorizations() {
    let f = Fixture::commercial();
    let account = f.create(1);
    neuron(&f, 100_000_000_000_100);
    let bill = offer(&f, &account, 223);
    let terms: Result<PandaApplicationTerms> = update(
        &f.ic,
        f.membership,
        person(1),
        "quote_panda_subscription",
        (bill.clone(), f.user, account, Hash::new([44; 32])),
    );
    let terms = terms.unwrap();
    let authorization = approve(
        &f,
        &account,
        &bill,
        f.membership,
        ApprovalPurpose::PandaSubscription,
        panda_application_hash(&terms),
        224,
    );
    let requested: Result<PandaClaimView> = update(
        &f.ic,
        f.membership,
        person(1),
        "request_panda_claim",
        (PandaClaimRequest {
            terms: terms.clone(),
            authorization: authorization.clone(),
        },),
    );
    let claim = requested.unwrap();
    // Refresh the observation just before the account approval expires, so
    // advance's first qualification is cached and only its final read waits.
    f.ic.advance_time(Duration::from_millis(
        authorization.account_approval.expires_at_ms - time(&f.ic) - 30_000,
    ));
    let checked: Result<PandaClaimView> = update(
        &f.ic,
        f.membership,
        person(1),
        "reconcile_panda_claim",
        (claim.claim_id,),
    );
    assert_eq!(checked.unwrap().eligibility, Eligibility::Eligible);
    void(&f.ic, f.sns, person(1), "delay_neuron_read", (6u8,));
    let reads = counters(&f).4;
    let pending =
        f.ic.submit_call(
            f.membership,
            person(1),
            "advance_panda_claim",
            candid::encode_args((claim.claim_id, authorization)).unwrap(),
        )
        .unwrap();
    for _ in 0..100 {
        if counters(&f).4 > reads {
            break;
        }
        f.ic.tick();
    }
    assert_eq!(counters(&f).4, reads + 1);
    f.ic.advance_time(Duration::from_millis(45_000));
    let reply =
        candid::decode_one::<Result<PandaClaimView>>(&f.ic.await_call(pending).unwrap()).unwrap();
    assert_eq!(reply, Err(Error::PolicyStale));
    let saved: Result<PandaClaimView> = query(
        &f.ic,
        f.membership,
        person(1),
        "get_panda_claim",
        (claim.claim_id,),
    );
    let saved = saved.unwrap();
    assert_eq!(saved.status, PandaClaimStatus::Checking);
    assert!(saved.receipt.is_none());
    let fresh = approve(
        &f,
        &account,
        &bill,
        f.membership,
        ApprovalPurpose::PandaSubscription,
        panda_application_hash(&terms),
        225,
    );
    let applied: Result<PandaClaimView> = update(
        &f.ic,
        f.membership,
        person(1),
        "advance_panda_claim",
        (claim.claim_id, fresh),
    );
    assert_eq!(applied.unwrap().status, PandaClaimStatus::Active);
}

#[test]
fn a_neuron_read_returning_after_the_sns_verification_expired_issues_no_lease() {
    let f = Fixture::commercial();
    let account = f.create(1);
    neuron(&f, 100_000_000_000_100);
    // Verify at a known time, then apply two minutes before that verification expires.
    f.ic.advance_time(Duration::from_millis(60 * MINUTE + 1));
    f.ic.tick();
    let verified: Result<()> = update(
        &f.ic,
        f.membership,
        person(1),
        "verify_sns_configuration",
        (),
    );
    verified.unwrap();
    f.ic.advance_time(Duration::from_millis(58 * MINUTE));
    let bill = offer(&f, &account, 230);
    let terms: Result<PandaApplicationTerms> = update(
        &f.ic,
        f.membership,
        person(1),
        "quote_panda_subscription",
        (bill.clone(), f.user, account, Hash::new([44; 32])),
    );
    let terms = terms.unwrap();
    let authorization = approve(
        &f,
        &account,
        &bill,
        f.membership,
        ApprovalPurpose::PandaSubscription,
        panda_application_hash(&terms),
        231,
    );
    void(&f.ic, f.sns, person(1), "delay_neuron_read", (6u8,));
    let reads = counters(&f).4;
    let pending =
        f.ic.submit_call(
            f.membership,
            person(1),
            "request_panda_claim",
            candid::encode_args((PandaClaimRequest {
                terms,
                authorization,
            },))
            .unwrap(),
        )
        .unwrap();
    for _ in 0..100 {
        if counters(&f).4 > reads {
            break;
        }
        f.ic.tick();
    }
    // The read started under a fresh verification; it returns after the verification expired.
    assert_eq!(counters(&f).4, reads + 1);
    f.ic.advance_time(Duration::from_millis(3 * MINUTE));
    let claim =
        candid::decode_one::<Result<PandaClaimView>>(&f.ic.await_call(pending).unwrap()).unwrap();
    let claim = claim.unwrap();
    assert_eq!(claim.status, PandaClaimStatus::Checking);
    assert_eq!(claim.eligibility, Eligibility::Unverifiable);
    assert!(claim.valid_until_ms <= time(&f.ic));
}

#[test]
fn nonlocal_rate_retry_and_pruned_version_identity_survive_upgrade() {
    let ic = PocketIcBuilder::new().with_application_subnet().build();
    let membership = ic.create_canister();
    ic.add_cycles(membership, 10_000_000_000_000);
    ic.install_canister(
        membership,
        wasm("membership"),
        candid::encode_args((MembershipInit {
            environment: Environment::Staging,
            governance: person(1),
            sns_root: person(2),
            panda_ledger: person(3),
        },))
        .unwrap(),
        None,
    );
    let at = time(&ic);
    let mut policy = PandaRatePolicy {
        version: 2,
        environment: Environment::Staging,
        policy_version: 1,
        product_ids: vec!["dmsg".into()],
        r_num: 5000,
        r_den: 1,
        published_at_ms: at,
        effective_at_ms: at + POLICY_NOTICE_MS + MINUTE,
    };
    let first: Result<PandaRatePolicy> = update(
        &ic,
        membership,
        person(1),
        "schedule_panda_rate",
        (policy.clone(),),
    );
    let first = first.unwrap();
    ic.advance_time(Duration::from_secs(1));
    let retry: Result<PandaRatePolicy> = update(
        &ic,
        membership,
        person(1),
        "schedule_panda_rate",
        (policy.clone(),),
    );
    assert_eq!(retry.unwrap(), first);
    policy.policy_version = 2;
    policy.effective_at_ms += MINUTE;
    let second: Result<PandaRatePolicy> = update(
        &ic,
        membership,
        person(1),
        "schedule_panda_rate",
        (policy.clone(),),
    );
    let second = second.unwrap();
    ic.advance_time(Duration::from_millis(POLICY_NOTICE_MS + 3 * MINUTE));
    policy.policy_version = 3;
    policy.effective_at_ms = time(&ic) + POLICY_NOTICE_MS + MINUTE;
    let third: Result<PandaRatePolicy> = update(
        &ic,
        membership,
        person(1),
        "schedule_panda_rate",
        (policy.clone(),),
    );
    third.unwrap();
    ic.upgrade_canister(
        membership,
        wasm("membership"),
        candid::encode_args(()).unwrap(),
        None,
    )
    .unwrap();
    let retry: Result<PandaRatePolicy> = update(
        &ic,
        membership,
        person(1),
        "schedule_panda_rate",
        (second.clone(),),
    );
    assert_eq!(retry.unwrap(), second);
    policy.policy_version = 1;
    policy.r_num += 1;
    let reused: Result<PandaRatePolicy> =
        update(&ic, membership, person(1), "schedule_panda_rate", (policy,));
    assert_eq!(reused, Err(Error::VersionConflict));
}

#[test]
#[ignore = "membership-only cycles for 16 concurrent SNS configuration checks"]
fn membership_verification_profile() {
    let mut variants = vec![("current", wasm("membership"))];
    if let Some(path) = std::env::var_os("DMSG_MEMBERSHIP_BASELINE_WASM") {
        variants.push(("baseline", std::fs::read(path).unwrap()));
    }
    for (name, module) in variants {
        let ic = PocketIcBuilder::new().with_application_subnet().build();
        let membership = ic.create_canister();
        let sns = ic.create_canister();
        for id in [membership, sns] {
            ic.add_cycles(id, 10_000_000_000_000);
        }
        ic.install_canister(
            sns,
            wasm("dmsg_test_sns"),
            candid::encode_args(()).unwrap(),
            None,
        );
        ic.install_canister(
            membership,
            module,
            candid::encode_args((MembershipInit {
                environment: Environment::Local,
                governance: sns,
                sns_root: sns,
                panda_ledger: sns,
            },))
            .unwrap(),
            None,
        );
        let before = ic.cycle_balance(membership);
        let calls: Vec<_> = (0..16)
            .map(|_| {
                ic.submit_call(
                    membership,
                    person(1),
                    "verify_sns_configuration",
                    candid::encode_args(()).unwrap(),
                )
                .unwrap()
            })
            .collect();
        let mut pending = 0;
        for id in calls {
            let result: Result<()> = candid::decode_one(&ic.await_call(id).unwrap()).unwrap();
            assert!(result.is_ok() || result == Err(Error::Pending));
            pending += u32::from(result == Err(Error::Pending));
        }
        let burst = before - ic.cycle_balance(membership);
        for _ in 0..pending {
            // Once verified, `inspect_message` rejects redundant already-fresh retries at zero cost.
            let _ = ic.update_call(
                membership,
                person(1),
                "verify_sns_configuration",
                candid::encode_args(()).unwrap(),
            );
        }
        let spent = before - ic.cycle_balance(membership);
        let counts: (u64, u64, bool, u64, u64) = candid::decode_args(
            &ic.query_call(
                sns,
                person(1),
                "membership_fixture_counts",
                candid::encode_args(()).unwrap(),
            )
            .unwrap(),
        )
        .unwrap();
        println!(
            "MEMBERSHIP verification={name} concurrent=16 sns_checks={} pending={pending} burst_cycles={burst} completed_cycles={spent}",
            counts.3
        );
        if name == "current" {
            assert_eq!(counts.3, 1);
        }
    }
}

/// Loads host-built images written by membership's `capacity_image` from
/// DMSG_MEMBERSHIP_IMAGE_DIR and measures the upgrade, hourly refreshes and
/// sweeping to zero at that size.
#[test]
#[ignore = "100k/1M-claim capacity; build the images with membership capacity_image first"]
fn membership_capacity_profile() {
    use dmsg_types::membership::MembershipStats;
    let dir = PathBuf::from(std::env::var_os("DMSG_MEMBERSHIP_IMAGE_DIR").expect("image dir"));
    // Matches membership::capacity: fixture time, actors, neurons and 64 due records of each kind.
    let at = 1_800_000_000_000u64;
    let actor = |i: u64| Principal::from_slice(&digest("membership capacity actor", &i)[..20]);
    let neuron_id = |i: u64| digest("membership capacity neuron", &i);
    for claims in [100_000u64, 1_000_000] {
        let Ok(file) = std::fs::File::open(dir.join(format!("membership-{claims}.bin"))) else {
            continue;
        };
        let image_bytes = file.metadata().unwrap().len();
        let ic = PocketIcBuilder::new().with_application_subnet().build();
        ic.set_time(pocket_ic::Time::from_nanos_since_unix_epoch(
            millis_to_nanos(at + MINUTE).unwrap(),
        ));
        let sns = ic.create_canister();
        assert_eq!(
            sns.to_text(),
            "xp3jw-ot777-77777-aaaaa-cai",
            "update membership::capacity::SNS"
        );
        let membership = ic.create_canister();
        for id in [sns, membership] {
            ic.add_cycles(id, 100_000_000_000_000_000);
        }
        ic.install_canister(
            sns,
            wasm("dmsg_test_sns"),
            candid::encode_args(()).unwrap(),
            None,
        );
        // An empty module, so nothing runs against the image before the upgrade.
        ic.install_canister(membership, b"\0asm\x01\0\0\0".to_vec(), vec![], None);
        // Streamed and compressed, so a multi-GiB image fits one upload.
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::copy(&mut std::io::BufReader::new(file), &mut gzip).unwrap();
        ic.set_stable_memory(
            membership,
            gzip.finish().unwrap(),
            pocket_ic::common::rest::BlobCompression::Gzip,
        );
        let cycles = ic.cycle_balance(membership);
        ic.upgrade_canister(
            membership,
            wasm("membership"),
            candid::encode_args(()).unwrap(),
            None,
        )
        .unwrap();
        let upgrade_cycles = cycles - ic.cycle_balance(membership);
        let upgrade = ic
            .fetch_canister_logs(membership, Principal::anonymous())
            .unwrap()
            .into_iter()
            .map(|l| String::from_utf8_lossy(&l.content).into_owned())
            .find(|l| l.contains("membership_upgrade"))
            .unwrap();
        let stats: MembershipStats = query(&ic, membership, person(1), "membership_stats", ());
        assert_eq!(
            (stats.live_claims, stats.full_claims, stats.tombstones),
            (claims, claims + 64, 0)
        );
        // Every lease has ended; an owner's actor renews it with a fresh neuron read.
        ic.set_time(pocket_ic::Time::from_nanos_since_unix_epoch(
            millis_to_nanos(at + 32 * DAY).unwrap(),
        ));
        let refresh = |i: u64| -> u128 {
            void(
                &ic,
                sns,
                person(1),
                "set_neuron",
                (Some(TestNeuron {
                    id: Some(TestNeuronId {
                        id: neuron_id(i).to_vec(),
                    }),
                    permissions: vec![TestPermission {
                        principal: Some(actor(i)),
                        permission_type: vec![3, 4],
                    }],
                    cached_neuron_stake_e8s: 1_000_000_000_000_000_000,
                    neuron_fees_e8s: 0,
                    dissolve_state: Some(TestDissolve::DissolveDelaySeconds(400 * 86_400)),
                }),),
            );
            let page: Result<PandaOperationsPage> = query(
                &ic,
                membership,
                actor(i),
                "panda_operations",
                (None::<Hash>, 1u16),
            );
            let id = page.unwrap().claims[0].claim_id;
            let cycles = ic.cycle_balance(membership);
            let view: Result<PandaClaimView> =
                update(&ic, membership, actor(i), "refresh_panda_claim", (id,));
            let view = view.unwrap();
            assert_eq!(view.eligibility, Eligibility::Eligible);
            assert!(view.valid_until_ms > at + 32 * DAY);
            cycles - ic.cycle_balance(membership)
        };
        // The first refresh also verifies the SNS configuration, once per hour.
        let verify_refresh_cycles = refresh(1_000);
        let refresh_cycles = refresh(claims - 7);
        let mut sweeps = vec![];
        loop {
            let cycles = ic.cycle_balance(membership);
            let swept: Result<u32> =
                update(&ic, membership, person(1), "sweep_panda_commitments", ());
            let swept = swept.unwrap();
            if swept == 0 {
                break;
            }
            sweeps.push((swept, cycles - ic.cycle_balance(membership)));
        }
        // Background timer may already drain one batch during the earlier refresh tick.
        assert!(sweeps.iter().map(|s| s.0).sum::<u32>() <= 128);
        let stats: MembershipStats = query(&ic, membership, person(1), "membership_stats", ());
        assert_eq!(
            (stats.live_claims, stats.full_claims, stats.tombstones),
            (claims - 64, claims, 64)
        );
        println!("{upgrade}");
        println!(
            "membership_capacity claims={claims} image_bytes={image_bytes} upgrade_cycles={upgrade_cycles} verify_refresh_cycles={verify_refresh_cycles} refresh_cycles={refresh_cycles} sweep64_cycles={} stable_pages={}",
            sweeps
                .iter()
                .map(|s| s.1.to_string())
                .collect::<Vec<_>>()
                .join("/"),
            stats.stable_pages,
        );
    }
}

#[test]
fn inspect_message_rejects_anonymous_oversized_unknown_replicated_queries_and_empty_sweep_spam() {
    let f = Fixture::commercial();
    let empty = candid::encode_args(()).unwrap();
    // Unknown method rejected before consensus.
    assert!(
        f.ic.update_call(f.membership, person(1), "nonexistent_method", empty.clone())
            .is_err()
    );
    // Replicated ingress to a query method rejected.
    assert!(
        f.ic.update_call(f.membership, person(1), "membership_stats", empty.clone())
            .is_err()
    );
    // Non-admin rejected on governance updates.
    assert!(
        f.ic.update_call(
            f.membership,
            person(1),
            "set_admission_pause",
            candid::encode_args((true,)).unwrap(),
        )
        .is_err()
    );
    // Anonymous rejected on sweep_panda_commitments.
    assert!(
        f.ic.update_call(
            f.membership,
            Principal::anonymous(),
            "sweep_panda_commitments",
            empty.clone(),
        )
        .is_err()
    );
    // Already-fresh verify_sns_configuration rejected before consensus.
    assert!(
        f.ic.update_call(
            f.membership,
            person(1),
            "verify_sns_configuration",
            empty.clone(),
        )
        .is_err()
    );
    // Oversized payload rejected before Candid decoding.
    assert!(
        f.ic.update_call(
            f.membership,
            person(1),
            "quote_panda_subscription",
            vec![0u8; 20_000],
        )
        .is_err()
    );
    // Anonymous request_panda_claim with `terms.actor = anonymous` rejected before commerce RPC.
    let acct = f.create(1);
    let mut bad = mock_request(&f, acct);
    bad.terms.actor = Principal::anonymous();
    assert!(
        f.ic.update_call(
            f.membership,
            Principal::anonymous(),
            "request_panda_claim",
            candid::encode_args((bad,)).unwrap(),
        )
        .is_err()
    );
    // First empty sweep returns Ok(0); immediate repeat during 60s cooldown is rejected.
    let first: Result<u32> = update(
        &f.ic,
        f.membership,
        person(1),
        "sweep_panda_commitments",
        (),
    );
    assert_eq!(first, Ok(0));
    assert!(
        f.ic.update_call(f.membership, person(1), "sweep_panda_commitments", empty)
            .is_err()
    );
    // Stranger rejected on strictly inter-canister product reads.
    let fake_id = Hash::new([55; 32]);
    assert!(
        f.ic.update_call(
            f.membership,
            person(9),
            "get_panda_claim_for_product",
            candid::encode_args((fake_id,)).unwrap(),
        )
        .is_err()
    );
}

#[test]
#[ignore = "requires a schema 4 DMSG_MEMBERSHIP_BASELINE_WASM"]
fn commerce_renews_across_the_schema4_membership_upgrade() {
    let old = std::fs::read(
        std::env::var_os("DMSG_MEMBERSHIP_BASELINE_WASM").expect("schema 4 Wasm path"),
    )
    .unwrap();
    let f = Fixture::with_membership_module(
        false,
        |_| {},
        [
            wasm("dmsg_user"),
            wasm("dmsg_directory"),
            wasm("dmsg_handle"),
            wasm("dmsg_commerce"),
        ],
        old,
    );
    let account = f.create(1);
    let active = activate_panda(&f, &account, 230);
    let renew = || {
        let view: Result<EntitlementView> = update(
            &f.ic,
            f.commerce,
            person(1),
            "refresh_entitlement",
            (beneficiary(f.user, &account),),
        );
        let view = view.unwrap();
        assert_eq!(view.source_status, SourceStatus::Active);
        view.valid_until_ms
    };
    f.ic.advance_time(Duration::from_millis(DAY + 1));
    let legacy_until = renew();
    assert!(legacy_until > active.valid_until_ms);
    let before: Result<CertifiedBatch> = query(
        &f.ic,
        f.membership,
        person(1),
        "panda_claim_certificate",
        (active.claim_id,),
    );
    f.ic.upgrade_canister(
        f.membership,
        wasm("membership"),
        candid::encode_args(()).unwrap(),
        None,
    )
    .unwrap();
    let after: Result<CertifiedBatch> = query(
        &f.ic,
        f.membership,
        person(1),
        "panda_claim_certificate",
        (active.claim_id,),
    );
    assert_eq!(
        before.unwrap().entries[0].value,
        after.unwrap().entries[0].value
    );
    f.ic.advance_time(Duration::from_millis(DAY + 1));
    assert!(renew() > legacy_until + DAY);
}

#[test]
fn one_step_apply_compact_lease_refresh_and_deferred_cert_renewal() {
    use dmsg_types::integration_membership::PandaClaimLease;
    let f = Fixture::commercial();
    let acct = f.create(1);
    neuron(&f, 100_000_000_000_100);
    let bill = offer(&f, &acct, 240);
    let terms: Result<PandaApplicationTerms> = update(
        &f.ic,
        f.membership,
        person(1),
        "quote_panda_subscription",
        (bill.clone(), f.user, acct, Hash::new([44; 32])),
    );
    let terms = terms.unwrap();
    let authorization = approve(
        &f,
        &acct,
        &bill,
        f.membership,
        ApprovalPurpose::PandaSubscription,
        panda_application_hash(&terms),
        241,
    );
    // One-step apply_panda_claim activates immediately using merged user-home verification.
    let active: Result<PandaClaimView> = update(
        &f.ic,
        f.membership,
        person(1),
        "apply_panda_claim",
        (PandaClaimRequest {
            terms,
            authorization,
        },),
    );
    let active = active.unwrap();
    assert_eq!(active.status, PandaClaimStatus::Active);
    assert_eq!(
        active.valid_until_ms,
        active.observed_at_ms + PANDA_LEASE_MS
    );

    let cert_before: Result<CertifiedBatch> = query(
        &f.ic,
        f.membership,
        person(1),
        "panda_claim_certificate",
        (active.claim_id,),
    );
    let cert_before = cert_before.unwrap();
    assert_eq!(cert_before.entries.len(), 1);
    let leaf_before = cert_before.entries[0].value.clone().unwrap();

    // Advance into the 10-minute renewal window of the 3-day lease.
    f.ic.advance_time(Duration::from_millis(PANDA_LEASE_MS - 5 * MINUTE));
    f.ic.tick();
    let lease: Result<PandaClaimLease> = update(
        &f.ic,
        f.membership,
        person(1),
        "refresh_panda_claim_lease",
        (active.claim_id,),
    );
    let lease = lease.unwrap();
    assert_eq!(lease.status, PandaClaimStatus::Active);
    assert_eq!(lease.eligibility, Eligibility::Eligible);
    assert!(lease.valid_until_ms > active.valid_until_ms);
    assert!(lease.lease_revision > active.lease_revision);

    // Default `certify_lease_renewals = false` skips CERT rewrite without trapping on witness.
    let cert_after: Result<CertifiedBatch> = query(
        &f.ic,
        f.membership,
        person(1),
        "panda_claim_certificate",
        (active.claim_id,),
    );
    let cert_after = cert_after.unwrap();
    assert_eq!(cert_after.entries[0].value.as_ref().unwrap(), &leaf_before);

    // Explicit `certify_panda_claim` syncs the certified leaf to the renewed revision.
    let synced: Result<PandaClaimView> = update(
        &f.ic,
        f.membership,
        person(1),
        "certify_panda_claim",
        (active.claim_id,),
    );
    assert_eq!(synced.unwrap().lease_revision, lease.lease_revision);
    let cert_synced: Result<CertifiedBatch> = query(
        &f.ic,
        f.membership,
        person(1),
        "panda_claim_certificate",
        (active.claim_id,),
    );
    assert_ne!(
        cert_synced.unwrap().entries[0].value.as_ref().unwrap(),
        &leaf_before
    );
}

#[test]
fn owner_refresh_neuron_claim_terminates_revoked_hotkey_and_releases_at_exact_lease() {
    let f = Fixture::commercial();
    let acct = f.create(1);
    let owner = person(20);
    let hotkey = person(1);
    let nid = Hash::new([44; 32]);
    void(
        &f.ic,
        f.sns,
        person(1),
        "set_neuron",
        (Some(TestNeuron {
            id: Some(TestNeuronId { id: nid.to_vec() }),
            permissions: vec![
                TestPermission {
                    principal: Some(owner),
                    permission_type: vec![0, 1, 2, 3, 4],
                },
                TestPermission {
                    principal: Some(hotkey),
                    permission_type: vec![3, 4],
                },
            ],
            cached_neuron_stake_e8s: 100_000_000_000_100,
            neuron_fees_e8s: 0,
            dissolve_state: Some(TestDissolve::DissolveDelaySeconds(400 * 86_400)),
        }),),
    );
    let active = activate_panda(&f, &acct, 245);
    let issued_lease = active.valid_until_ms;

    // An unlisted caller cannot consume the owner's cooldown.
    f.ic.advance_time(Duration::from_millis(PANDA_LEASE_MS - 3 * MINUTE));
    f.ic.tick();
    let denied: Result<u32> = update(
        &f.ic,
        f.membership,
        person(99),
        "refresh_neuron_claim",
        (nid,),
    );
    assert_eq!(denied, Err(Error::Forbidden));

    // The owner can refresh immediately after revoking the hotkey.
    void(
        &f.ic,
        f.sns,
        person(1),
        "set_neuron",
        (Some(TestNeuron {
            id: Some(TestNeuronId { id: nid.to_vec() }),
            permissions: vec![TestPermission {
                principal: Some(owner),
                permission_type: vec![0, 1, 2, 3, 4],
            }],
            cached_neuron_stake_e8s: 100_000_000_000_100,
            neuron_fees_e8s: 0,
            dissolve_state: Some(TestDissolve::DissolveDelaySeconds(400 * 86_400)),
        }),),
    );
    let updated: Result<u32> = update(&f.ic, f.membership, owner, "refresh_neuron_claim", (nid,));
    assert_eq!(updated, Ok(1));

    let view: Result<PandaClaimView> = query(
        &f.ic,
        f.membership,
        hotkey,
        "get_panda_claim",
        (active.claim_id,),
    );
    assert_eq!(view.unwrap().status, PandaClaimStatus::Terminated);

    // Wait just 4 minutes (past the original issued lease, NOT +3 days) -> Released.
    f.ic.advance_time(Duration::from_millis(4 * MINUTE));
    f.ic.tick();
    assert!(time(&f.ic) > issued_lease);
    let _: Result<u32> = update(&f.ic, f.membership, owner, "sweep_panda_commitments", ());
    let released: Result<PandaClaimView> = query(
        &f.ic,
        f.membership,
        hotkey,
        "get_panda_claim",
        (active.claim_id,),
    );
    assert_eq!(released.unwrap().status, PandaClaimStatus::Released);
}

#[test]
fn ineligible_application_skips_adapter_reservation_and_governance_controls_work() {
    use dmsg_types::membership::{MembershipLimits, MembershipPolicy};
    let f = Fixture::commercial();
    let acct = f.create(1);
    neuron(&f, 1);
    let req = mock_request(&f, acct);
    let id = panda_claim_id(&req.terms);
    let before = counters(&f);
    let res: Result<PandaClaimView> = update(
        &f.ic,
        f.membership,
        person(1),
        "request_panda_claim",
        (req,),
    );
    assert_eq!(res.unwrap().status, PandaClaimStatus::Rejected);
    let reconciled: Result<PandaClaimView> = update(
        &f.ic,
        f.membership,
        person(1),
        "reconcile_panda_claim",
        (id,),
    );
    assert_eq!(reconciled.unwrap().status, PandaClaimStatus::Rejected);
    // Zero reserve_product_billing and zero release_product_billing calls sent to adapter.
    assert_eq!(counters(&f).0, before.0);
    assert_eq!(counters(&f).1, before.1);
    assert_eq!(counters(&f).4, before.4 + 1);

    let mut policy: MembershipPolicy =
        query(&f.ic, f.membership, person(1), "membership_policy", ());
    assert_eq!(policy.schema, 5);
    assert!(!policy.migration_pending);
    let mut limits: MembershipLimits = policy.limits;
    limits.pre_apply_tombstone_ttl_ms = 30 * DAY;
    let val: std::result::Result<String, String> = query(
        &f.ic,
        f.membership,
        person(1),
        "validate_admin_set_limits",
        (limits.clone(),),
    );
    assert!(val.is_ok());
    let set: Result<()> = update(&f.ic, f.membership, f.sns, "admin_set_limits", (limits,));
    set.unwrap();

    let pause_home: Result<()> = update(
        &f.ic,
        f.membership,
        f.sns,
        "admin_set_home_paused",
        (f.user, true),
    );
    pause_home.unwrap();
    let bill = offer(&f, &acct, 250);
    let blocked: Result<PandaApplicationTerms> = update(
        &f.ic,
        f.membership,
        person(1),
        "quote_panda_subscription",
        (bill, f.user, acct, Hash::new([44; 32])),
    );
    assert_eq!(blocked, Err(Error::Locked));
    let unpause: Result<()> = update(
        &f.ic,
        f.membership,
        f.sns,
        "admin_set_home_paused",
        (f.user, false),
    );
    unpause.unwrap();

    // Advance 32d (compact to expirable pre-Apply tombstone) -> 31d (tombstone purged).
    f.ic.advance_time(Duration::from_millis(32 * DAY));
    f.ic.tick();
    let _: Result<u32> = update(
        &f.ic,
        f.membership,
        person(1),
        "sweep_panda_commitments",
        (),
    );
    policy = query(&f.ic, f.membership, person(1), "membership_policy", ());
    assert_eq!(policy.expirable_tombstones, 1);
    assert_eq!(policy.permanent_tombstones, 0);

    f.ic.advance_time(Duration::from_millis(31 * DAY));
    f.ic.tick();
    let _: Result<u32> = update(
        &f.ic,
        f.membership,
        person(1),
        "sweep_panda_commitments",
        (),
    );
    policy = query(&f.ic, f.membership, person(1), "membership_policy", ());
    assert_eq!(policy.expirable_tombstones, 0);
}

#[test]
fn admin_retire_applying_releases_wedged_claim_only_after_contract_end() {
    use dmsg_types::membership::MembershipPolicy;
    let f = Fixture::commercial();
    let acct = f.create(1);
    neuron(&f, 100_000_000_000_100);
    let req = mock_request(&f, acct);
    let id = panda_claim_id(&req.terms);
    let end = req.terms.offer.expires_at_ms;
    let checked: Result<PandaClaimView> = update(
        &f.ic,
        f.membership,
        person(1),
        "request_panda_claim",
        (req.clone(),),
    );
    assert_eq!(checked.unwrap().status, PandaClaimStatus::Checking);
    void(
        &f.ic,
        f.sns,
        person(1),
        "membership_fixture_failure",
        (None::<Error>, Some(Error::ExecutionUnknown)),
    );
    let stuck: Result<PandaClaimView> = update(
        &f.ic,
        f.membership,
        person(1),
        "advance_panda_claim",
        (id, req.authorization),
    );
    assert_eq!(stuck, Err(Error::ExecutionUnknown));
    let view: Result<PandaClaimView> =
        query(&f.ic, f.membership, person(1), "get_panda_claim", (id,));
    assert_eq!(view.unwrap().status, PandaClaimStatus::Applying);

    let early: Result<PandaClaimView> =
        update(&f.ic, f.membership, f.sns, "admin_retire_applying", (id,));
    assert_eq!(early, Err(Error::Forbidden));

    f.ic.advance_time(Duration::from_millis(end - time(&f.ic)));
    f.ic.tick();
    let val: std::result::Result<String, String> = query(
        &f.ic,
        f.membership,
        person(1),
        "validate_admin_retire_applying",
        (id,),
    );
    assert!(val.is_ok());
    let retired: Result<PandaClaimView> =
        update(&f.ic, f.membership, f.sns, "admin_retire_applying", (id,));
    assert_eq!(retired.unwrap().status, PandaClaimStatus::Released);

    f.ic.advance_time(Duration::from_millis(31 * DAY));
    f.ic.tick();
    let _: Result<u32> = update(
        &f.ic,
        f.membership,
        person(1),
        "sweep_panda_commitments",
        (),
    );
    let policy: MembershipPolicy = query(&f.ic, f.membership, person(1), "membership_policy", ());
    assert_eq!(policy.permanent_tombstones, 1);
    assert_eq!(policy.expirable_tombstones, 0);
}

#[test]
fn sns_verification_auto_recovers_on_quote_after_failure_cooldown() {
    let f = Fixture::commercial();
    let acct = f.create(1);
    void(&f.ic, f.sns, person(1), "set_decimals", (6u8,));
    f.ic.advance_time(Duration::from_millis(60 * MINUTE + 1));
    f.ic.tick();
    let failed: Result<()> = update(
        &f.ic,
        f.membership,
        person(1),
        "verify_sns_configuration",
        (),
    );
    assert_eq!(failed, Err(Error::UnsupportedProtocol));

    let bill = offer(&f, &acct, 250);
    let locked: Result<PandaApplicationTerms> = update(
        &f.ic,
        f.membership,
        person(1),
        "quote_panda_subscription",
        (bill.clone(), f.user, acct, Hash::new([44; 32])),
    );
    assert_eq!(locked, Err(Error::Locked));

    void(&f.ic, f.sns, person(1), "set_decimals", (8u8,));
    f.ic.advance_time(Duration::from_secs(16));
    f.ic.tick();
    let recovered: Result<PandaApplicationTerms> = update(
        &f.ic,
        f.membership,
        person(1),
        "quote_panda_subscription",
        (bill, f.user, acct, Hash::new([44; 32])),
    );
    assert!(recovered.is_ok());
}
