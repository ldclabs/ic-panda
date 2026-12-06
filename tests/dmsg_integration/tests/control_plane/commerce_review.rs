use super::*;
use std::collections::BTreeSet;

#[test]
fn unpublished_prices_are_rejected_but_published_old_quotes_survive_updates() {
    let f = Fixture::commercial();
    let id = f.create(1);
    let bill = offer(&f, &id, 201);
    let q: Result<CheckoutQuote> = update(
        &f.ic,
        f.commerce,
        person(1),
        "quote_checkout",
        (bill.clone(), f.ledger, account(person(1))),
    );
    let q = q.unwrap();
    assert_eq!(q.asset.price_usd_micros, 1_000_000);
    let original_amount = q.cash.amount_atomic;
    let cfg: Result<(AppRegistration, Option<ProductRegistration>)> = update(
        &f.ic,
        f.commerce,
        person(1),
        "read_integration_configuration",
        ("dmsg".to_string(), Some(bill.product_id.clone())),
    );
    let (app, product) = cfg.unwrap();
    let mut unpublished = q.asset;
    unpublished.price_usd_micros = 1_010_000;
    let forged = checkout_quote(
        f.commerce,
        bill.clone(),
        &app,
        &product.unwrap(),
        unpublished,
        account(person(1)),
        q.quoted_at_ms,
    )
    .unwrap();
    assert!(forged.cash.amount_atomic < original_amount);
    let authorization = approve(
        &f,
        &id,
        &bill,
        f.commerce,
        ApprovalPurpose::CashCheckout,
        checkout_quote_hash(&forged),
        202,
    );
    let opened: Result<CheckoutView> = update(
        &f.ic,
        f.commerce,
        person(1),
        "open_checkout",
        (OpenCheckout {
            quote: forged,
            authorization,
        },),
    );
    assert_eq!(opened, Err(Error::PolicyStale));
    // A real earlier observation stays usable while a newer observation is published.
    let original_asset = q_asset(&f, f.ledger);
    let q = checkout_quote(
        f.commerce,
        bill.clone(),
        &app,
        &product_registration(&f, &bill),
        original_asset,
        account(person(1)),
        q.quoted_at_ms,
    )
    .unwrap();
    let publication: Result<SettlementAsset> = update(
        &f.ic,
        f.commerce,
        f.sns,
        "publish_settlement_price",
        (f.ledger, 999_000u128, 30 * MINUTE),
    );
    publication.unwrap();
    f.ic.upgrade_canister(
        f.commerce,
        wasm("dmsg_commerce"),
        candid::encode_args(()).unwrap(),
        None,
    )
    .unwrap();
    let authorization = approve(
        &f,
        &id,
        &bill,
        f.commerce,
        ApprovalPurpose::CashCheckout,
        checkout_quote_hash(&q),
        203,
    );
    let opened: Result<CheckoutView> = update(
        &f.ic,
        f.commerce,
        person(1),
        "open_checkout",
        (OpenCheckout {
            quote: q,
            authorization,
        },),
    );
    let opened = opened.unwrap();
    assert_eq!(opened.quote.cash.amount_atomic, original_amount);
    let amount = opened.quote.cash.amount_atomic + opened.quote.cash.fee_reserve_atomic;
    let block = deposit(&f, &opened, f.ledger, 1, amount);
    assert_eq!(
        funding(&f, opened.progress.order_id, block).status,
        CheckoutStatus::Applied
    );
}

#[test]
fn catalog_activation_keeps_lease_and_month_consistent() {
    let f = Fixture::commercial();
    let id = f.create(1);
    let catalogs: Vec<Catalog> = query(
        &f.ic,
        f.commerce,
        person(1),
        "list_catalogs",
        (None::<u64>,),
    );
    let mut next = catalogs.last().unwrap().clone();
    next.version = 3;
    next.effective_at_ms = time(&f.ic) + 31 * DAY;
    next.plans = dmsg_protocol::billing::default_plans(next.version);
    let effective = next.effective_at_ms;
    let scheduled: Result<()> = update(&f.ic, f.commerce, f.sns, "schedule_policy", (next,));
    scheduled.unwrap();
    f.ic.advance_time(Duration::from_millis(effective - time(&f.ic) - 5 * MINUTE));
    let old: Result<ExecutionUsage> = update(
        &f.ic,
        f.user,
        person(1),
        "refresh_execution_entitlement",
        (id,),
    );
    let old = old.unwrap();
    // The catalog boundary ends the lease, also for a Free account without a record.
    assert!(old.valid_until_ms <= effective);
    assert_eq!(old.lease_revision, 0);
    f.ic.advance_time(Duration::from_millis(6 * MINUTE));
    let refreshed: Result<ExecutionUsage> = update(
        &f.ic,
        f.user,
        person(1),
        "refresh_execution_entitlement",
        (id,),
    );
    let refreshed = refreshed.unwrap();
    assert!(refreshed.allowed_units > old.allowed_units);
    let month = month_utc(time(&f.ic)).unwrap();
    let (start, end) = month_bounds(month).unwrap();
    let expected = (3 * u128::from(effective - start) + 10 * u128::from(end - effective))
        / u128::from(end - start);
    assert_eq!(refreshed.allowed_units, expected as u64);
    let again: Result<ExecutionUsage> = update(
        &f.ic,
        f.user,
        person(1),
        "refresh_execution_entitlement",
        (id,),
    );
    let again = again.unwrap();
    assert_eq!(
        (again.allowed_units, again.lease_revision),
        (refreshed.allowed_units, refreshed.lease_revision)
    );
    // No commerce record was created for the Free account.
    let b = dmsg_protocol::billing::beneficiary(f.user, &id);
    let missing: Result<EntitlementView> = update(
        &f.ic,
        f.commerce,
        Principal::anonymous(),
        "refresh_entitlement",
        (&b,),
    );
    assert_eq!(missing, Err(Error::NotFound));
    let catalog: Result<CertifiedBatch> = query(&f.ic, f.commerce, person(1), "get_catalog", ());
    let active: Catalog =
        cbor2::from_slice(catalog.unwrap().entries[0].value.as_ref().unwrap()).unwrap();
    assert_eq!(active.version, 3);
    let batch: Result<CertifiedBatch> = query(
        &f.ic,
        f.commerce,
        person(1),
        "get_entitlement_batch",
        (vec![b],),
    );
    assert!(batch.unwrap().entries[0].value.is_none());
}

#[test]
fn immediate_limits_reach_existing_members_without_resetting_usage_or_contracts() {
    let f = Fixture::commercial();
    let id = f.create(1);
    let free_id = f.create(2);
    pay(&f, &id, "plus", 210);
    let refresh = || -> ExecutionUsage {
        let r: Result<ExecutionUsage> = update(
            &f.ic,
            f.user,
            person(1),
            "refresh_execution_entitlement",
            (id,),
        );
        r.unwrap()
    };
    let terms = || -> MembershipTerms {
        let r: Result<MembershipTerms> = query(
            &f.ic,
            f.commerce,
            person(1),
            "get_membership_terms",
            (beneficiary(f.user, &id),),
        );
        r.unwrap()
    };
    let before = refresh();
    let original = terms();
    f.attest(
        1,
        &id,
        Statement {
            issuer: f.account_id(1, &id).issuer,
            subject: None,
            issued_at: None,
            content: StatementContent::Text("before the limit increase".into()),
        },
    )
    .unwrap();
    let catalogs: Vec<Catalog> = query(
        &f.ic,
        f.commerce,
        person(1),
        "list_catalogs",
        (None::<u64>,),
    );
    let mut next = catalogs[0].clone();
    next.version += 1;
    next.effective_at_ms = 0;
    for (plan, units) in next.plans.iter_mut().zip([5, 20, 100, 10_000]) {
        plan.catalog_version = next.version;
        plan.limits.active_channels = units;
        plan.limits.monthly_execution_units = units;
    }
    assert_refused(&f.ic, f.commerce, person(1), "schedule_policy", (&next,));
    let earliest = time(&f.ic);
    let applied: Result<()> = update(&f.ic, f.commerce, f.sns, "schedule_policy", (&next,));
    applied.unwrap();
    // The certified catalog changes during publication; no later refresh is needed.
    let certified: Result<CertifiedBatch> = query(&f.ic, f.commerce, person(1), "get_catalog", ());
    let active: Catalog =
        cbor2::from_slice(certified.unwrap().entries[0].value.as_ref().unwrap()).unwrap();
    assert_eq!(active.version, next.version);
    assert!(active.effective_at_ms >= earliest && active.effective_at_ms <= time(&f.ic));

    let after = refresh();
    assert!(after.allowed_units > before.allowed_units);
    assert_eq!(after.charged_units, 1);
    assert!(after.lease_revision > before.lease_revision);
    assert_eq!(terms(), original);
    let view: Result<EntitlementView> = update(
        &f.ic,
        f.commerce,
        person(1),
        "refresh_entitlement",
        (beneficiary(f.user, &id),),
    );
    let view = view.unwrap();
    assert_eq!(view.effective_limits.active_channels, 20);
    assert_eq!(view.effective_limits.monthly_execution_units, 20);
    assert_eq!(view.plan_snapshot.catalog_version, 1);
    assert_eq!(view.plan_snapshot.price_cents, 1_000);
    let free: Result<ExecutionUsage> = update(
        &f.ic,
        f.user,
        person(2),
        "refresh_execution_entitlement",
        (free_id,),
    );
    assert!(free.unwrap().allowed_units > 3);

    f.ic.upgrade_canister(
        f.commerce,
        wasm("dmsg_commerce"),
        candid::encode_args(()).unwrap(),
        None,
    )
    .unwrap();
    let again = refresh();
    assert_eq!(again.allowed_units, after.allowed_units);
    assert_eq!(again.charged_units, after.charged_units);
    assert_eq!(terms(), original);
}

#[test]
fn immediate_limits_keep_panda_execution_consistent_when_membership_is_unavailable() {
    let f = Fixture::commercial();
    let id = f.create(1);
    activate_panda(&f, &id, 150);
    let refresh = || -> ExecutionUsage {
        let r: Result<ExecutionUsage> = update(
            &f.ic,
            f.user,
            person(1),
            "refresh_execution_entitlement",
            (id,),
        );
        r.unwrap()
    };
    let view = || -> EntitlementView {
        let r: Result<EntitlementView> = update(
            &f.ic,
            f.commerce,
            person(1),
            "refresh_entitlement",
            (beneficiary(f.user, &id),),
        );
        r.unwrap()
    };
    let mut previous = refresh();
    let original = view();
    f.ic.advance_time(Duration::from_millis(
        original.valid_until_ms - time(&f.ic) - 5 * MINUTE,
    ));
    f.ic.stop_canister(f.membership, None).unwrap();
    let catalogs: Vec<Catalog> = query(
        &f.ic,
        f.commerce,
        person(1),
        "list_catalogs",
        (None::<u64>,),
    );
    let mut next = catalogs[0].clone();
    // The first refresh hits an unavailable membership; the second hits the
    // retry cooldown. Both must publish the new limits with a new revision.
    for units in [20, 30] {
        next.version += 1;
        next.effective_at_ms = 0;
        for plan in &mut next.plans {
            plan.catalog_version = next.version;
            if plan.plan_id == PlanId::Plus {
                plan.limits.monthly_execution_units = units;
            }
        }
        let r: Result<()> = update(&f.ic, f.commerce, f.sns, "schedule_policy", (&next,));
        r.unwrap();
        // Views issued in the publication's millisecond are conservatively
        // reprojected; move past that boundary before checking cache reuse.
        f.ic.advance_time(Duration::from_millis(1));
        let after = refresh();
        assert!(after.allowed_units > previous.allowed_units);
        assert!(after.lease_revision > previous.lease_revision);
        assert_eq!(after.charged_units, previous.charged_units);
        let current = view();
        assert_eq!(current.effective_limits.monthly_execution_units, units);
        assert_eq!(current.plan_snapshot, original.plan_snapshot);
        assert_eq!(current.valid_until_ms, original.valid_until_ms);
        assert_eq!(refresh().lease_revision, after.lease_revision);
        previous = after;
    }
    f.ic.start_canister(f.membership, None).unwrap();
    f.ic.advance_time(Duration::from_millis(MINUTE + 1));
    assert!(view().valid_until_ms > original.valid_until_ms);
    assert_eq!(refresh().allowed_units, previous.allowed_units);
}

#[test]
fn a_new_catalog_schedule_clips_an_existing_cash_lease() {
    let f = Fixture::commercial();
    let id = f.create(1);
    pay(&f, &id, "plus", 210);
    f.ic.advance_time(Duration::from_millis(CASH_REFUND_WINDOW_MS));
    let refresh = || -> EntitlementView {
        let r: Result<EntitlementView> = update(
            &f.ic,
            f.commerce,
            person(1),
            "refresh_entitlement",
            (beneficiary(f.user, &id),),
        );
        r.unwrap()
    };
    let original = refresh();
    assert_eq!(original.valid_until_ms, original.issued_at_ms + 30 * DAY);
    let catalogs: Vec<Catalog> = query(
        &f.ic,
        f.commerce,
        person(1),
        "list_catalogs",
        (None::<u64>,),
    );
    let mut next = catalogs[0].clone();
    next.version += 1;
    next.effective_at_ms = time(&f.ic) + 8 * DAY;
    for plan in &mut next.plans {
        plan.catalog_version = next.version;
        if plan.plan_id == PlanId::Plus {
            plan.limits.monthly_execution_units = 20;
        }
    }
    let r: Result<()> = update(&f.ic, f.commerce, f.sns, "schedule_policy", (&next,));
    r.unwrap();
    let clipped = refresh();
    assert_eq!(clipped.valid_until_ms, next.effective_at_ms);
    assert_eq!(clipped.next_limit_change_at_ms, Some(next.effective_at_ms));
    assert!(clipped.lease_revision > original.lease_revision);
    assert_eq!(refresh().lease_revision, clipped.lease_revision);
    f.ic.advance_time(Duration::from_millis(
        next.effective_at_ms - time(&f.ic) - 5 * MINUTE,
    ));
    let usage: Result<ExecutionUsage> = update(
        &f.ic,
        f.user,
        person(1),
        "refresh_execution_entitlement",
        (id,),
    );
    assert!(usage.unwrap().valid_until_ms <= next.effective_at_ms);
    f.ic.advance_time(Duration::from_millis(6 * MINUTE));
    assert_eq!(refresh().effective_limits.monthly_execution_units, 20);
}

#[test]
fn merchants_read_only_their_orders() {
    let f = Fixture::commercial();
    let id = f.create(1);
    let (o, _) = pay(&f, &id, "plus", 203);
    let merchant = o.quote.product.merchant.owner;
    let view: Result<CheckoutView> = query(
        &f.ic,
        f.commerce,
        merchant,
        "get_checkout",
        (o.progress.order_id,),
    );
    let view = view.unwrap();
    assert_eq!(view.quote, o.quote);
    assert_eq!(view.progress.status, CheckoutStatus::Applied);
    let page: Result<CheckoutOperationsPage> = query(
        &f.ic,
        f.commerce,
        merchant,
        "checkout_operations",
        (None::<Hash>, 32u16),
    );
    let page = page.unwrap();
    assert_eq!(page.orders.len(), 1);
    assert!(page.next.is_none());
    let denied: Result<CheckoutView> = query(
        &f.ic,
        f.commerce,
        person(99),
        "get_checkout",
        (o.progress.order_id,),
    );
    assert_eq!(denied, Err(Error::Forbidden));
    let page: Result<CheckoutOperationsPage> = query(
        &f.ic,
        f.commerce,
        person(99),
        "checkout_operations",
        (None::<Hash>, 32u16),
    );
    assert!(page.unwrap().orders.is_empty());
}

#[test]
fn an_inflight_transfer_excludes_retries_reconciliation_and_replacement() {
    let f = Fixture::commercial();
    let id = f.create(1);
    let o = open(&f, &id, f.ledger, 205);
    let wrong = deposit(&f, &o, f.ledger, 2, 1000);
    funding(&f, o.progress.order_id, wrong.clone());
    let other = deposit(&f, &o, f.ledger, 3, 1000);
    funding(&f, o.progress.order_id, other);
    let refund: Result<CashTransfer> = update(
        &f.ic,
        f.commerce,
        person(2),
        "claim_checkout_refund",
        (
            o.progress.order_id,
            f.ledger,
            vec![wrong.block_index],
            Hash::new([207; 32]),
        ),
    );
    let refund = refund.unwrap();
    void(&f.ic, f.ledger, person(1), "reject_next_transfers", (1u32,));
    void(&f.ic, f.ledger, person(1), "delay_next_response", (20u8,));
    let first =
        f.ic.submit_call(
            f.commerce,
            person(2),
            "process_checkout_transfer",
            candid::encode_args((refund.transfer_id,)).unwrap(),
        )
        .unwrap();
    for _ in 0..10 {
        f.ic.tick();
    }
    f.ic.advance_time(Duration::from_millis(MINUTE + 1));
    let second: Result<CashTransferProgress> = update(
        &f.ic,
        f.commerce,
        person(2),
        "process_checkout_transfer",
        (refund.transfer_id,),
    );
    assert_eq!(second, Err(Error::Pending));
    let replacement: Result<CashTransfer> = update(
        &f.ic,
        f.commerce,
        person(2),
        "revise_checkout_transfer_fee",
        (refund.transfer_id, refund.fee_atomic),
    );
    assert_eq!(replacement, Err(Error::Pending));
    let reconciled: Result<CashTransferProgress> = update(
        &f.ic,
        f.commerce,
        person(2),
        "reconcile_checkout_transfer",
        (refund.transfer_id, wrong),
    );
    assert_eq!(reconciled, Err(Error::Pending));
    let answer: Result<CashTransferProgress> =
        candid::decode_one(&f.ic.await_call(first).unwrap()).unwrap();
    assert_eq!(answer.unwrap().status, CashTransferStatus::Rejected);
    let repeated: Result<CashTransferProgress> = update(
        &f.ic,
        f.commerce,
        person(2),
        "process_checkout_transfer",
        (refund.transfer_id,),
    );
    assert_eq!(repeated.unwrap().status, CashTransferStatus::Succeeded);
    let balance: Nat = query(
        &f.ic,
        f.ledger,
        person(2),
        "icrc1_balance_of",
        (account(person(2)),),
    );
    assert_eq!(balance, Nat::from(990u64));
    let balance: Nat = query(
        &f.ic,
        f.ledger,
        person(2),
        "icrc1_balance_of",
        (o.quote.cash.deposit,),
    );
    assert_eq!(balance, Nat::from(1000u64));
}

fn q_asset(f: &Fixture, ledger: Principal) -> SettlementAsset {
    let a: Vec<SettlementAssetView> = query(&f.ic, f.commerce, person(1), "settlement_assets", ());
    a.into_iter()
        .find(|a| a.policy.ledger == ledger)
        .unwrap()
        .policy
}

fn product_registration(f: &Fixture, bill: &BillingOffer) -> ProductRegistration {
    let cfg: Result<(AppRegistration, Option<ProductRegistration>)> = update(
        &f.ic,
        f.commerce,
        person(1),
        "read_integration_configuration",
        ("dmsg".to_string(), Some(bill.product_id.clone())),
    );
    cfg.unwrap().1.unwrap()
}

fn refund(f: &Fixture, o: &CheckoutView, who: u8, amount: u128, op: u8) -> CashTransfer {
    let block = deposit(f, o, f.ledger, who, amount);
    funding(f, o.progress.order_id, block.clone());
    let r: Result<CashTransfer> = update(
        &f.ic,
        f.commerce,
        person(who),
        "claim_checkout_refund",
        (
            o.progress.order_id,
            f.ledger,
            vec![block.block_index],
            Hash::new([op; 32]),
        ),
    );
    r.unwrap()
}

#[test]
fn upgrade_discards_only_the_live_guard_and_recovers_the_frozen_transfer() {
    let f = Fixture::commercial();
    let id = f.create(1);
    let o = open(&f, &id, f.ledger, 210);
    let leg = refund(&f, &o, 2, 1000, 212);
    void(&f.ic, f.ledger, person(1), "delay_next_response", (60u8,));
    f.ic.submit_call(
        f.commerce,
        person(2),
        "process_checkout_transfer",
        candid::encode_args((leg.transfer_id,)).unwrap(),
    )
    .unwrap();
    for _ in 0..10 {
        f.ic.tick();
    }
    let paid: Nat = query(
        &f.ic,
        f.ledger,
        person(2),
        "icrc1_balance_of",
        (account(person(2)),),
    );
    assert_eq!(paid, Nat::from(990u64));
    f.ic.upgrade_canister(
        f.commerce,
        wasm("dmsg_commerce"),
        candid::encode_args(()).unwrap(),
        None,
    )
    .unwrap();
    let retry: Result<CashTransferProgress> = update(
        &f.ic,
        f.commerce,
        person(2),
        "process_checkout_transfer",
        (leg.transfer_id,),
    );
    assert_eq!(retry.unwrap().status, CashTransferStatus::Succeeded);
    let saved: Result<CashTransfer> = query(
        &f.ic,
        f.commerce,
        person(2),
        "get_checkout_transfer",
        (leg.transfer_id,),
    );
    let saved = saved.unwrap();
    assert_eq!(saved.created_at_time_ns, leg.created_at_time_ns);
    assert_eq!(saved.memo, leg.memo);
    assert_eq!(saved.amount_atomic, leg.amount_atomic);
    let paid: Nat = query(
        &f.ic,
        f.ledger,
        person(2),
        "icrc1_balance_of",
        (account(person(2)),),
    );
    assert_eq!(paid, Nat::from(990u64));
}

#[test]
fn one_caller_cannot_exhaust_other_callers_funding_and_refund_budget() {
    let f = Fixture::commercial();
    let id = f.create(1);
    let o = open(&f, &id, f.ledger, 215);
    let missing = CashBlock {
        ledger: f.ledger,
        block_index: u128::from(u64::MAX),
    };
    for _ in 0..40 {
        let r: Result<CheckoutProgress> = update(
            &f.ic,
            f.commerce,
            person(90),
            "check_checkout_funding",
            (o.progress.order_id, missing.clone()),
        );
        assert_eq!(r, Err(Error::NotFound));
    }
    let denied: Result<CheckoutProgress> = update(
        &f.ic,
        f.commerce,
        person(90),
        "check_checkout_funding",
        (o.progress.order_id, missing),
    );
    assert_eq!(denied, Err(Error::QuotaExceeded));
    // Local allocation does not need another ledger call or another caller's permission.
    let r = refund(&f, &o, 90, 1000, 217);
    let paid: Result<CashTransferProgress> = update(
        &f.ic,
        f.commerce,
        person(91),
        "process_checkout_transfer",
        (r.transfer_id,),
    );
    assert_eq!(paid.unwrap().status, CashTransferStatus::Succeeded);
}

#[test]
fn cold_history_preserves_replay_reads_and_late_original_source_refunds() {
    let f = Fixture::commercial();
    let id = f.create(1);
    let bill = offer(&f, &id, 220);
    let quote: Result<CheckoutQuote> = update(
        &f.ic,
        f.commerce,
        person(1),
        "quote_checkout",
        (bill.clone(), f.ledger, account(person(1))),
    );
    let quote = quote.unwrap();
    let authorization = approve(
        &f,
        &id,
        &bill,
        f.commerce,
        ApprovalPurpose::CashCheckout,
        checkout_quote_hash(&quote),
        221,
    );
    let input = OpenCheckout {
        quote,
        authorization,
    };
    let opened: Result<CheckoutView> = update(
        &f.ic,
        f.commerce,
        person(1),
        "open_checkout",
        (input.clone(),),
    );
    let o = opened.unwrap();
    let leg = refund(&f, &o, 2, 1000, 222);
    let moved: Result<CashTransferProgress> = update(
        &f.ic,
        f.commerce,
        person(2),
        "process_checkout_transfer",
        (leg.transfer_id,),
    );
    assert_eq!(moved.unwrap().status, CashTransferStatus::Succeeded);
    let cancelled: Result<CheckoutProgress> = update(
        &f.ic,
        f.commerce,
        person(1),
        "cancel_checkout",
        (o.progress.order_id,),
    );
    assert_eq!(cancelled.unwrap().status, CheckoutStatus::RefundCommitted);
    f.ic.advance_time(Duration::from_millis(32 * DAY));
    let swept: CheckoutHistorySweep =
        update(&f.ic, f.commerce, person(99), "sweep_checkout_history", ());
    assert_eq!(swept.orders, 1);
    assert_eq!(swept.transfers, 1);
    f.ic.upgrade_canister(
        f.commerce,
        wasm("dmsg_commerce"),
        candid::encode_args(()).unwrap(),
        None,
    )
    .unwrap();
    // Cold orders stay readable by their readers.
    let cold: Result<CheckoutView> = query(
        &f.ic,
        f.commerce,
        person(1),
        "get_checkout",
        (o.progress.order_id,),
    );
    assert_eq!(
        cold.unwrap().progress.status,
        CheckoutStatus::RefundCommitted
    );
    let old: Result<CashTransfer> = query(
        &f.ic,
        f.commerce,
        person(2),
        "get_checkout_transfer",
        (leg.transfer_id,),
    );
    assert_eq!(old.unwrap().status, CashTransferStatus::Succeeded);
    let page: Result<CheckoutOperationsPage> = query(
        &f.ic,
        f.commerce,
        o.quote.product.merchant.owner,
        "checkout_operations",
        (None::<Hash>, 32u16),
    );
    assert_eq!(page.unwrap().orders.len(), 1);
    let replay: Result<CheckoutView> = update(
        &f.ic,
        f.commerce,
        person(1),
        "open_checkout",
        (input.clone(),),
    );
    assert_eq!(
        replay.unwrap().progress.status,
        CheckoutStatus::RefundCommitted
    );
    let mut changed = input;
    changed.quote.cash.amount_atomic += 1;
    let denied: Result<CheckoutView> =
        update(&f.ic, f.commerce, person(1), "open_checkout", (changed,));
    assert_eq!(denied, Err(Error::IdempotencyConflict));
    // A sender can still recover a new deposit to an old receiving subaccount.
    let late = refund(&f, &o, 3, 1000, 223);
    let moved: Result<CashTransferProgress> = update(
        &f.ic,
        f.commerce,
        person(3),
        "process_checkout_transfer",
        (late.transfer_id,),
    );
    assert_eq!(moved.unwrap().status, CashTransferStatus::Succeeded);
    let balance: Nat = query(
        &f.ic,
        f.ledger,
        person(3),
        "icrc1_balance_of",
        (account(person(3)),),
    );
    assert_eq!(balance, Nat::from(990u64));
}

#[test]
fn unknown_transfers_and_their_orders_are_not_archived() {
    let f = Fixture::commercial();
    let id = f.create(1);
    let o = open(&f, &id, f.ledger, 225);
    let leg = refund(&f, &o, 2, 1000, 227);
    void(&f.ic, f.ledger, person(1), "lose_next_response", ());
    let lost: Result<CashTransferProgress> = update(
        &f.ic,
        f.commerce,
        person(2),
        "process_checkout_transfer",
        (leg.transfer_id,),
    );
    assert_eq!(lost, Err(Error::ExecutionUnknown));
    let cancelled: Result<CheckoutProgress> = update(
        &f.ic,
        f.commerce,
        person(1),
        "cancel_checkout",
        (o.progress.order_id,),
    );
    cancelled.unwrap();
    f.ic.advance_time(Duration::from_millis(32 * DAY));
    let swept: CheckoutHistorySweep =
        update(&f.ic, f.commerce, person(99), "sweep_checkout_history", ());
    assert_eq!(
        swept,
        CheckoutHistorySweep {
            orders: 0,
            transfers: 0
        }
    );
    // The unknown transfer stays live and readable by its recipient.
    let live: Result<CashTransfer> = query(
        &f.ic,
        f.commerce,
        person(2),
        "get_checkout_transfer",
        (leg.transfer_id,),
    );
    assert_eq!(live.unwrap().transfer_id, leg.transfer_id);
}

/// Run the same sample against each build using DMSG_WASM_DIR. The baseline
/// deliberately skips the new archive API; its heap still contains all 32 orders.
#[test]
#[ignore = "explicit commerce cycles/stable-memory/upgrade sample"]
fn commerce_cost_profile() {
    let f = Fixture::commercial();
    let id = f.create(1);
    for i in 0..32u8 {
        f.ic.advance_time(Duration::from_millis(MINUTE));
        if i % 10 == 0 {
            reprice(&f);
        }
        let before = f.ic.cycle_balance(f.commerce);
        let o = open(&f, &id, f.ledger, 20 + i * 2);
        let open_cycles = before - f.ic.cycle_balance(f.commerce);
        let cancelled: Result<CheckoutProgress> = update(
            &f.ic,
            f.commerce,
            person(1),
            "cancel_checkout",
            (o.progress.order_id,),
        );
        cancelled.unwrap();
        if [0, 7, 31].contains(&i) {
            let started = std::time::Instant::now();
            let page: Result<CheckoutOperationsPage> = query(
                &f.ic,
                f.commerce,
                person(99),
                "checkout_operations",
                (None::<Hash>, 32u16),
            );
            assert!(page.unwrap().orders.is_empty());
            let host_query_us = started.elapsed().as_micros();
            let metrics =
                f.ic.canister_status(f.commerce, None)
                    .unwrap()
                    .memory_metrics;
            println!(
                "commerce orders={} open_scenario_cycles={open_cycles} unrelated_reader_host_us={host_query_us} stable_bytes={} heap_bytes={}",
                i + 1,
                metrics.stable_memory_size,
                metrics.wasm_memory_size
            );
        }
    }
    let before = f.ic.cycle_balance(f.commerce);
    f.ic.upgrade_canister(
        f.commerce,
        wasm("dmsg_commerce"),
        candid::encode_args(()).unwrap(),
        None,
    )
    .unwrap();
    let upgrade_cycles = before - f.ic.cycle_balance(f.commerce);
    let metrics =
        f.ic.canister_status(f.commerce, None)
            .unwrap()
            .memory_metrics;
    println!(
        "commerce hot_upgrade_orders=32 cycles={upgrade_cycles} stable_bytes={} heap_bytes={}",
        metrics.stable_memory_size, metrics.wasm_memory_size
    );
    if std::env::var_os("DMSG_COMMERCE_BASELINE").is_none() {
        f.ic.advance_time(Duration::from_millis(32 * DAY));
        let swept: CheckoutHistorySweep =
            update(&f.ic, f.commerce, person(99), "sweep_checkout_history", ());
        assert_eq!(swept.orders, 32);
        let before = f.ic.cycle_balance(f.commerce);
        f.ic.upgrade_canister(
            f.commerce,
            wasm("dmsg_commerce"),
            candid::encode_args(()).unwrap(),
            None,
        )
        .unwrap();
        let cycles = before - f.ic.cycle_balance(f.commerce);
        let metrics =
            f.ic.canister_status(f.commerce, None)
                .unwrap()
                .memory_metrics;
        println!(
            "commerce cold_upgrade_orders=32 cycles={cycles} stable_bytes={} heap_bytes={}",
            metrics.stable_memory_size, metrics.wasm_memory_size
        );
    }
}

#[test]
fn deposit_pagination_returns_every_source_through_the_public_interface() {
    let f = Fixture::commercial();
    let id = f.create(1);
    let o = open(&f, &id, f.ledger, 230);
    let mut expected = BTreeSet::new();
    for who in [2, 3, 4] {
        let b = deposit(&f, &o, f.ledger, who, 1000);
        expected.insert(b.block_index);
        funding(&f, o.progress.order_id, b);
    }
    let first: Result<CheckoutDepositsPage> = query(
        &f.ic,
        f.commerce,
        o.quote.product.merchant.owner,
        "checkout_deposits",
        (o.progress.order_id, None::<Hash>, 2u16),
    );
    let first = first.unwrap();
    assert_eq!(first.deposits.len(), 2);
    assert!(first.next.is_some());
    let second: Result<CheckoutDepositsPage> = query(
        &f.ic,
        f.commerce,
        person(1),
        "checkout_deposits",
        (o.progress.order_id, first.next, 2u16),
    );
    let second = second.unwrap();
    assert_eq!(second.deposits.len(), 1);
    assert!(second.next.is_none());
    assert_eq!(
        expected,
        first
            .deposits
            .into_iter()
            .chain(second.deposits)
            .map(|d| d.block.block_index)
            .collect()
    );
}

/// Loads host-built images written by dmsg_commerce's `capacity_image` from
/// DMSG_COMMERCE_IMAGE_DIR and measures upgrades, certified reads, execution
/// entitlement reads and lease renewal at that size.
#[test]
#[ignore = "100k/1M-subject capacity; build the images with dmsg_commerce capacity_image first"]
fn commerce_capacity_profile() {
    let dir = PathBuf::from(std::env::var_os("DMSG_COMMERCE_IMAGE_DIR").expect("image dir"));
    // Matches dmsg_commerce::capacity: fixture time, user home and accounts.
    let at = 1_800_000_000_000u64;
    let home = Principal::from_slice(&[92, 1]);
    let account = |i: u64| AccountId(digest("capacity subject", &i)[..12].try_into().unwrap());
    for subjects in [100_000u64, 1_000_000] {
        let Ok(image) = std::fs::read(dir.join(format!("commerce-{subjects}.bin"))) else {
            continue;
        };
        let ic = PocketIcBuilder::new().with_application_subnet().build();
        ic.set_time(pocket_ic::Time::from_nanos_since_unix_epoch(
            millis_to_nanos(at + MINUTE).unwrap(),
        ));
        let commerce = ic.create_canister();
        ic.add_cycles(commerce, 100_000_000_000_000_000);
        // An empty module has no pre_upgrade that could write over the image.
        ic.install_canister(commerce, b"\0asm\x01\0\0\0".to_vec(), vec![], None);
        let image_bytes = image.len();
        // Compressed, so a multi-GiB image fits one upload.
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut gzip, &image).unwrap();
        drop(image);
        ic.set_stable_memory(
            commerce,
            gzip.finish().unwrap(),
            pocket_ic::common::rest::BlobCompression::Gzip,
        );
        let cycles = ic.cycle_balance(commerce);
        ic.upgrade_canister(
            commerce,
            wasm("dmsg_commerce"),
            candid::encode_args(()).unwrap(),
            None,
        )
        .unwrap();
        let upgrade_cycles = cycles - ic.cycle_balance(commerce);
        let upgrade = ic
            .fetch_canister_logs(commerce, Principal::anonymous())
            .unwrap()
            .into_iter()
            .map(|l| String::from_utf8_lossy(&l.content).into_owned())
            .find(|l| l.contains("commerce_upgrade"))
            .unwrap();
        let spent = |method: &str, sender: Principal, args: Vec<u8>| -> (u128, Vec<u8>) {
            let cycles = ic.cycle_balance(commerce);
            let reply = ic.update_call(commerce, sender, method, args).unwrap();
            (cycles - ic.cycle_balance(commerce), reply)
        };
        let b = |i: u64| beneficiary(home, &account(i));
        let batch: Vec<_> = (0..64).map(|n| b(n * (subjects / 64))).collect();
        let began = std::time::Instant::now();
        let certified: Result<CertifiedBatch> =
            query(&ic, commerce, person(1), "get_entitlement_batch", (batch,));
        let elapsed = began.elapsed();
        let certified = certified.unwrap();
        assert!(certified.entries.iter().all(|e| e.value.is_some()));
        let batch_bytes = candid::encode_one(Ok::<_, Error>(&certified))
            .unwrap()
            .len();
        let month = month_utc(at + MINUTE).unwrap();
        let entitlement = |i: u64| candid::encode_args((b(i), month, at - 60 * DAY)).unwrap();
        let (paid_cycles, reply) = spent("get_execution_entitlement", home, entitlement(7));
        let paid: Result<ExecutionEntitlement> = candid::decode_one(&reply).unwrap();
        assert_eq!(paid.unwrap().view.plan_snapshot.plan_id, PlanId::Plus);
        let (free_cycles, reply) =
            spent("get_execution_entitlement", home, entitlement(subjects + 7));
        let free: Result<ExecutionEntitlement> = candid::decode_one(&reply).unwrap();
        assert_eq!(free.unwrap().view.lease_revision, 0);
        // Renewal inside the window re-projects and recertifies one subject.
        ic.set_time(pocket_ic::Time::from_nanos_since_unix_epoch(
            millis_to_nanos(at + 30 * DAY - 5 * MINUTE).unwrap(),
        ));
        let (renew_cycles, reply) = spent(
            "refresh_entitlement",
            person(1),
            candid::encode_args((b(11),)).unwrap(),
        );
        let renewed: Result<EntitlementView> = candid::decode_one(&reply).unwrap();
        assert!(renewed.unwrap().valid_until_ms > at + 30 * DAY);
        let status = ic.canister_status(commerce, None).unwrap();
        println!("{upgrade}");
        println!(
            "commerce_capacity subjects={subjects} image_bytes={image_bytes} upgrade_cycles={upgrade_cycles} renew_cycles={renew_cycles} paid_entitlement_cycles={paid_cycles} free_entitlement_cycles={free_cycles} batch64_bytes={batch_bytes} host_query_ms={} heap_bytes={} stable_bytes={}",
            elapsed.as_millis(),
            status.memory_metrics.wasm_memory_size,
            status.memory_metrics.stable_memory_size,
        );
    }
}

#[test]
fn ingress_guard_pause_store_refresh_and_price_eviction() {
    use dmsg_types::app_store::*;

    let f = Fixture::commercial();
    let owner = f.create(1);
    let other = f.create(2);

    // Anonymous and unauthorized ingress are refused before consensus.
    assert_refused(
        &f.ic,
        f.commerce,
        Principal::anonymous(),
        "check_checkout_funding",
        (
            Hash::new([1; 32]),
            CashBlock {
                ledger: f.ledger,
                block_index: 1,
            },
        ),
    );
    assert_refused(
        &f.ic,
        f.commerce,
        person(1),
        "set_admission_pause",
        (true,),
    );
    assert_refused(
        &f.ic,
        f.commerce,
        person(1),
        "publish_settlement_price",
        (f.ledger, 1_000_000u128, 60 * MINUTE),
    );
    assert_refused(
        &f.ic,
        f.commerce,
        person(1),
        "get_execution_entitlement",
        (beneficiary(f.user, &owner), month_utc(time(&f.ic)).unwrap(), time(&f.ic)),
    );

    // Pause blocks new App Store & Google Play purchases while keeping existing tx refreshes open.
    let apple_verifier = person(88);
    let apple_cfg = AppStoreConfig {
        environment: StoreEnvironment::Production,
        verifiers: vec![apple_verifier],
        bundle_id: "net.dmsg.ios".into(),
        app_apple_id: 42,
        products: vec![StoreProduct {
            product_id: "test.plus.annual".into(),
            kind: StoreProductKind::Plan(PlanId::Plus),
        }],
        accept_sandbox: Some(false),
    };
    update::<_, Result<()>>(&f.ic, f.commerce, f.sns, "set_app_store_config", (apple_cfg,))
        .unwrap();
    super::google_play::configure(&f);

    let now = time(&f.ic);
    let mut apple_tx = StoreTransaction {
        beneficiary: beneficiary(f.user, &owner),
        transaction_id: "2001".into(),
        original_transaction_id: "2000".into(),
        product_id: "test.plus.annual".into(),
        app_account_token: dmsg_protocol::app_store::account_token(f.user, &owner),
        bundle_id: "net.dmsg.ios".into(),
        environment: StoreEnvironment::Production,
        purchased_at_ms: now,
        expires_at_ms: Some(now + 365 * DAY),
        revoked_at_ms: None,
        is_upgraded: None,
        signed_at_ms: now,
        checked_at_ms: now,
    };
    update::<_, Result<EntitlementView>>(
        &f.ic,
        f.commerce,
        apple_verifier,
        "apply_app_store_transaction",
        (&apple_tx,),
    )
    .unwrap();
    let mut play_tx = super::google_play::transaction(&f, &other);
    super::google_play::deliver(&f, &play_tx).unwrap();

    update::<_, Result<()>>(&f.ic, f.commerce, f.sns, "set_admission_pause", (true,)).unwrap();

    // New transactions are blocked while paused.
    let new_apple = StoreTransaction {
        transaction_id: "2002".into(),
        original_transaction_id: "2003".into(),
        ..apple_tx.clone()
    };
    let res: Result<EntitlementView> = update(
        &f.ic,
        f.commerce,
        apple_verifier,
        "apply_app_store_transaction",
        (&new_apple,),
    );
    assert_eq!(res, Err(Error::Forbidden));
    let mut new_play = super::google_play::transaction(&f, &owner);
    new_play.token_hash = Hash::new([99; 32]);
    new_play.order_id = Some("GPA.NEW-PAUSED".into());
    assert_eq!(super::google_play::deliver(&f, &new_play), Err(Error::Forbidden));
    let mut renewal = play_tx.clone();
    renewal.order_id = Some("GPA.RENEWAL".into());
    renewal.revision += 1;
    assert_eq!(
        super::google_play::deliver(&f, &renewal),
        Err(Error::Forbidden)
    );

    // Existing transactions still refresh/revoke while paused.
    f.ic.advance_time(std::time::Duration::from_secs(10 * 60));
    let refreshed_at = time(&f.ic);
    apple_tx.checked_at_ms = refreshed_at;
    apple_tx.signed_at_ms = refreshed_at;
    apple_tx.revoked_at_ms = Some(refreshed_at);
    let revoked: Result<EntitlementView> = update(
        &f.ic,
        f.commerce,
        apple_verifier,
        "apply_app_store_transaction",
        (&apple_tx,),
    );
    assert_eq!(revoked.unwrap().plan_snapshot.plan_id, PlanId::Free);

    play_tx.checked_at_ms = refreshed_at;
    assert_eq!(
        super::google_play::deliver(&f, &play_tx)
            .unwrap()
            .valid_until_ms,
        play_tx.checked_at_ms + DAY
    );
    update::<_, Result<()>>(&f.ic, f.commerce, f.sns, "set_admission_pause", (false,)).unwrap();

    // Over 256 live price updates FIFO-evict oldest snapshots and never block governance disable.
    let oracle = person(77);
    update::<_, Result<()>>(
        &f.ic,
        f.commerce,
        f.sns,
        "set_settlement_price_authority",
        (oracle,),
    )
    .unwrap();
    let mut latest = None;
    for i in 0..260u128 {
        let asset = update::<_, Result<SettlementAsset>>(
            &f.ic,
            f.commerce,
            oracle,
            "publish_settlement_price",
            (f.ledger, 1_000_000 + (i % 5), DAY),
        )
        .unwrap();
        latest = Some(asset);
    }
    let mut disabled = latest.unwrap();
    disabled.policy_version += 1;
    disabled.enabled = false;
    update::<_, Result<()>>(
        &f.ic,
        f.commerce,
        f.sns,
        "register_settlement_asset",
        (disabled,),
    )
    .unwrap();
}

#[test]
#[ignore = "requires DMSG_PRE_COMPACT_COMMERCE_WASM built from schema 8 before compaction"]
fn schema_8_to_9_upgrade_preserves_records_witnesses_and_governance_pages() {
    use dmsg_types::{app_store::*, promo::*};

    let old_wasm = std::fs::read(
        std::env::var_os("DMSG_PRE_COMPACT_COMMERCE_WASM")
            .expect("DMSG_PRE_COMPACT_COMMERCE_WASM"),
    )
    .expect("read old commerce wasm");
    assert_ne!(
        dmsg_protocol::sha256(&old_wasm),
        dmsg_protocol::sha256(&wasm("dmsg_commerce"))
    );
    let f = Fixture::with_modules(
        false,
        |_| {},
        [
            wasm("dmsg_user"),
            wasm("dmsg_directory"),
            wasm("dmsg_handle"),
            old_wasm,
        ],
    );

    let cash_acct = f.create(1);
    let apple_acct = f.create(2);
    let play_acct = f.create(3);
    let promo_acct = f.create(4);

    let cash_order_id = pay(&f, &cash_acct, "plus", 10).0.progress.order_id;

    let apple_verifier = person(88);
    let apple_cfg = AppStoreConfig {
        environment: StoreEnvironment::Production,
        verifiers: vec![apple_verifier],
        bundle_id: "net.dmsg.ios".into(),
        app_apple_id: 42,
        products: vec![StoreProduct {
            product_id: "test.plus.annual".into(),
            kind: StoreProductKind::Plan(PlanId::Plus),
        }],
        accept_sandbox: Some(false),
    };
    update::<_, Result<()>>(
        &f.ic,
        f.commerce,
        f.sns,
        "set_app_store_config",
        (apple_cfg,),
    )
    .unwrap();
    let now = time(&f.ic);
    let mut apple_tx = StoreTransaction {
        beneficiary: beneficiary(f.user, &apple_acct),
        transaction_id: "9001".into(),
        original_transaction_id: "9000".into(),
        product_id: "test.plus.annual".into(),
        app_account_token: dmsg_protocol::app_store::account_token(f.user, &apple_acct),
        bundle_id: "net.dmsg.ios".into(),
        environment: StoreEnvironment::Production,
        purchased_at_ms: now,
        expires_at_ms: Some(now + 365 * DAY),
        revoked_at_ms: None,
        is_upgraded: None,
        signed_at_ms: now,
        checked_at_ms: now,
    };
    update::<_, Result<EntitlementView>>(
        &f.ic,
        f.commerce,
        apple_verifier,
        "apply_app_store_transaction",
        (&apple_tx,),
    )
    .unwrap();

    let play_cfg = super::google_play::configure(&f);
    let mut play_tx = super::google_play::transaction(&f, &play_acct);
    super::google_play::deliver(&f, &play_tx).unwrap();

    let promo_verifier = person(91);
    update::<_, Result<()>>(
        &f.ic,
        f.commerce,
        f.sns,
        "set_promo_config",
        (PromoConfig {
            enabled: true,
            verifiers: vec![promo_verifier],
        },),
    )
    .unwrap();
    let grant = PromoGrant {
        grant_id: Hash::new([55; 32]),
        beneficiary: beneficiary(f.user, &promo_acct),
        plan: PlanId::Pro,
        compensation: false,
        starts_at_ms: now,
        expires_at_ms: now + 30 * DAY,
    };
    let promo_before: PromoReceipt = update::<_, Result<PromoReceipt>>(
        &f.ic,
        f.commerce,
        promo_verifier,
        "apply_promo_grant",
        (&grant,),
    )
    .unwrap();

    let targets = vec![
        beneficiary(f.user, &cash_acct),
        beneficiary(f.user, &apple_acct),
        beneficiary(f.user, &play_acct),
        beneficiary(f.user, &promo_acct),
    ];
    let batch_before: CertifiedBatch = query::<_, Result<CertifiedBatch>>(
        &f.ic,
        f.commerce,
        person(1),
        "get_entitlement_batch",
        (targets.clone(),),
    )
    .unwrap();
    let stats_before: CommerceStats = query(&f.ic, f.commerce, person(1), "commerce_stats", ());

    // Upgrade from schema 8 -> schema 9 + CompactCertMap::new_32 (inline migration for <1024 leaves).
    f.ic.upgrade_canister(
        f.commerce,
        wasm("dmsg_commerce"),
        candid::encode_args(()).unwrap(),
        None,
    )
    .unwrap();

    let batch_after: CertifiedBatch = query::<_, Result<CertifiedBatch>>(
        &f.ic,
        f.commerce,
        person(1),
        "get_entitlement_batch",
        (targets.clone(),),
    )
    .unwrap();
    assert_eq!(batch_after.entries.len(), batch_before.entries.len());
    for (before, after) in batch_before.entries.iter().zip(&batch_after.entries) {
        assert_eq!(before.key, after.key);
        assert_eq!(before.value, after.value);
    }
    let stats_after: CommerceStats = query(&f.ic, f.commerce, person(1), "commerce_stats", ());
    assert_eq!(stats_after.subjects, stats_before.subjects);
    assert_eq!(stats_after.certified_leaves, stats_before.certified_leaves);

    // Pre-upgrade records decode lazily and re-save in compact schema 9.
    let promo_after: Option<PromoReceipt> = update::<_, Result<Option<PromoReceipt>>>(
        &f.ic,
        f.commerce,
        promo_verifier,
        "get_promo_receipt",
        (grant.grant_id,),
    )
    .unwrap();
    assert_eq!(promo_after, Some(promo_before));

    f.ic.advance_time(std::time::Duration::from_secs(600));
    let refreshed_at = time(&f.ic);
    apple_tx.checked_at_ms = refreshed_at;
    let apple_refreshed = update::<_, Result<EntitlementView>>(
        &f.ic,
        f.commerce,
        apple_verifier,
        "apply_app_store_transaction",
        (&apple_tx,),
    )
    .unwrap();
    assert_eq!(apple_refreshed.source_status, SourceStatus::Active);

    play_tx.checked_at_ms = refreshed_at;
    let play_refreshed = super::google_play::deliver(&f, &play_tx).unwrap();
    assert_eq!(play_refreshed.source_status, SourceStatus::Active);
    let play_rec: Option<dmsg_types::google_play::PlayReceipt> = query::<_, Result<_>>(
        &f.ic,
        f.commerce,
        play_cfg.verifiers[0],
        "get_google_play_receipt",
        (play_tx.environment.clone(), play_tx.token_hash),
    )
    .unwrap();
    assert!(play_rec.is_some());

    // Governance pagination merges pre-upgrade (schema 8) + post-upgrade (schema 9) orders without
    // writing governance rows to ORDER_READERS.
    let post_order_id = pay(&f, &cash_acct, "upgrade-pro", 11).0.progress.order_id;
    let gov_page: CheckoutOperationsPage = query::<_, Result<CheckoutOperationsPage>>(
        &f.ic,
        f.commerce,
        f.sns,
        "checkout_operations",
        (None::<Hash>, 32u16),
    )
    .unwrap();
    let gov_ids: std::collections::BTreeSet<Hash> = gov_page
        .orders
        .into_iter()
        .map(|o| o.order.progress.order_id)
        .collect();
    assert!(gov_ids.contains(&cash_order_id));
    assert!(gov_ids.contains(&post_order_id));
}

#[test]
fn batch_iap_query_quote_and_clear_price_authority() {
    use dmsg_types::app_store::*;

    let f = Fixture::commercial();
    let a1 = f.create(1);
    let a2 = f.create(2);
    let now = time(&f.ic);

    // Query offer & quote match consensus terms without issuing update calls.
    let op_id = Hash::new([61; 32]);
    let b1 = beneficiary(f.user, &a1);
    let offer: BillingOffer = query::<_, Result<BillingOffer>>(
        &f.ic,
        f.commerce,
        Principal::anonymous(),
        "prepare_account_subscription_query",
        ("dmsg".to_string(), b1.clone(), "plus".to_string(), op_id),
    )
    .unwrap();
    let payer = icrc_ledger_types::icrc1::account::Account {
        owner: person(1),
        subaccount: None,
    };
    let q: CheckoutQuote = query::<_, Result<CheckoutQuote>>(
        &f.ic,
        f.commerce,
        Principal::anonymous(),
        "quote_checkout_query",
        (&offer, f.ledger, payer),
    )
    .unwrap();
    assert_eq!(q.offer, offer);
    assert_eq!(q.asset.ledger, f.ledger);

    // App Store batch: 2 valid + 1 invalid inside a single update, publishing root once.
    let apple_verifier = person(88);
    let apple_cfg = AppStoreConfig {
        environment: StoreEnvironment::Production,
        verifiers: vec![apple_verifier],
        bundle_id: "net.dmsg.ios".into(),
        app_apple_id: 42,
        products: vec![StoreProduct {
            product_id: "test.plus.annual".into(),
            kind: StoreProductKind::Plan(PlanId::Plus),
        }],
        accept_sandbox: Some(false),
    };
    update::<_, Result<()>>(
        &f.ic,
        f.commerce,
        f.sns,
        "set_app_store_config",
        (apple_cfg,),
    )
    .unwrap();
    let make_apple = |acct: &AccountId, id: &str| StoreTransaction {
        beneficiary: beneficiary(f.user, acct),
        transaction_id: id.into(),
        original_transaction_id: id.into(),
        product_id: "test.plus.annual".into(),
        app_account_token: dmsg_protocol::app_store::account_token(f.user, acct),
        bundle_id: "net.dmsg.ios".into(),
        environment: StoreEnvironment::Production,
        purchased_at_ms: now,
        expires_at_ms: Some(now + 365 * DAY),
        revoked_at_ms: None,
        is_upgraded: None,
        signed_at_ms: now,
        checked_at_ms: now,
    };
    let mut bad_apple = make_apple(&a1, "bad-id");
    bad_apple.transaction_id = "not-numeric".into();
    assert_refused(
        &f.ic,
        f.commerce,
        person(1),
        "apply_app_store_transactions_batch",
        (vec![make_apple(&a1, "7001")],),
    );
    let apple_results: Vec<Result<EntitlementView>> = update::<_, Result<_>>(
        &f.ic,
        f.commerce,
        apple_verifier,
        "apply_app_store_transactions_batch",
        (vec![make_apple(&a1, "7001"), bad_apple, make_apple(&a2, "7002")],),
    )
    .unwrap();
    assert_eq!(apple_results.len(), 3);
    assert_eq!(apple_results[0].as_ref().unwrap().plan_snapshot.plan_id, PlanId::Plus);
    assert!(matches!(apple_results[1], Err(Error::InvalidInput(_))));
    assert_eq!(apple_results[2].as_ref().unwrap().plan_snapshot.plan_id, PlanId::Plus);

    // Google Play batch: 1 valid + 1 invalid on separate accounts.
    let a3 = f.create(3);
    let play_cfg = super::google_play::configure(&f);
    let play_tx = super::google_play::transaction(&f, &a3);
    let mut bad_play = play_tx.clone();
    bad_play.package_name = "wrong.pkg".into();
    assert_refused(
        &f.ic,
        f.commerce,
        person(1),
        "apply_google_play_transactions_batch",
        (vec![play_tx.clone()],),
    );
    let play_results: Vec<Result<EntitlementView>> = update::<_, Result<_>>(
        &f.ic,
        f.commerce,
        play_cfg.verifiers[0],
        "apply_google_play_transactions_batch",
        (vec![play_tx, bad_play],),
    )
    .unwrap();
    assert_eq!(play_results.len(), 2);
    assert_eq!(play_results[0].as_ref().unwrap().plan_snapshot.plan_id, PlanId::Plus);
    assert!(play_results[1].is_err());

    // Certified query reflects both Apple & Play batched leaves immediately.
    let batch: CertifiedBatch = query::<_, Result<CertifiedBatch>>(
        &f.ic,
        f.commerce,
        person(1),
        "get_entitlement_batch",
        (vec![b1, beneficiary(f.user, &a2), beneficiary(f.user, &a3)],),
    )
    .unwrap();
    assert!(batch.entries.iter().all(|e| e.value.is_some()));

    // Clear delegated price authority revokes oracle publish permission.
    let oracle = person(77);
    update::<_, Result<()>>(
        &f.ic,
        f.commerce,
        f.sns,
        "set_settlement_price_authority",
        (oracle,),
    )
    .unwrap();
    let preview: std::result::Result<String, String> = query(
        &f.ic,
        f.commerce,
        person(1),
        "validate_clear_settlement_price_authority",
        (),
    );
    assert!(preview.unwrap().contains(&oracle.to_text()));
    assert_refused(
        &f.ic,
        f.commerce,
        person(1),
        "clear_settlement_price_authority",
        (),
    );
    update::<_, Result<()>>(
        &f.ic,
        f.commerce,
        f.sns,
        "clear_settlement_price_authority",
        (),
    )
    .unwrap();
    assert_refused(
        &f.ic,
        f.commerce,
        oracle,
        "publish_settlement_price",
        (f.ledger, 1_000_000u128, DAY),
    );
    let preview_again: std::result::Result<String, String> = query(
        &f.ic,
        f.commerce,
        person(1),
        "validate_clear_settlement_price_authority",
        (),
    );
    assert!(preview_again.unwrap().contains("Already unset"));
}
