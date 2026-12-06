//! Generic v2 merchant checkout. A product adapter owns delivery; only this book owns funds.
use crate::{
    api::now,
    calls::CallGuard,
    checkout_model::{self as model, Order},
    checkout_store::*,
    registrations, store,
};
use candid::{CandidType, Nat, Principal};
use dmsg_protocol::{commerce_v2::*, integration::*, *};
use dmsg_runtime::{
    admin::{self, Validation, validation},
    call, call_classified,
    ledger::{read_transfer, token_amount},
};
use dmsg_types::{integration::*, integration_billing::*, *};
use icrc_ledger_types::icrc1::{
    account::Account,
    transfer::{TransferArg, TransferError},
};
use serde::Deserialize;

fn configuration(offer: &BillingOffer) -> Result<(AppRegistration, ProductRegistration)> {
    registrations::product_configuration(&offer.app_id, &offer.product_id)
}

/// Asset terms other than the price observation and the version it advances.
fn terms(a: &SettlementAsset) -> SettlementAsset {
    SettlementAsset {
        policy_version: 0,
        price_usd_micros: 0,
        price_observed_at_ms: 0,
        price_valid_until_ms: 0,
        ..a.clone()
    }
}

/// The policy to store, or None when its terms are already registered. A new
/// ledger starts at version 1 with the submitted price. An update replaces only
/// the other terms: it keeps the latest published price and takes the next
/// version, so price publications before a proposal executes cannot stale it.
fn next_asset(policy: &SettlementAsset) -> Result<Option<SettlementAsset>> {
    ensure(
        store::config(|c| c.environment == policy.environment),
        Error::Forbidden,
    )?;
    let Ok(old) = asset(policy.ledger) else {
        validate_asset(policy)?;
        ensure(
            policy.policy_version == 1 && assets().len() < 2,
            Error::QuotaExceeded,
        )?;
        ensure(
            assets().iter().all(|a| a.policy.asset != policy.asset),
            Error::IdempotencyConflict,
        )?;
        return Ok(Some(policy.clone()));
    };
    ensure(
        old.policy.asset == policy.asset && old.policy.decimals == policy.decimals,
        Error::IntegrityFailed,
    )?;
    if terms(&old.policy) == terms(policy) {
        return Ok(None);
    }
    let next = SettlementAsset {
        policy_version: old
            .policy
            .policy_version
            .checked_add(1)
            .ok_or(Error::QuotaExceeded)?,
        price_usd_micros: old.policy.price_usd_micros,
        price_observed_at_ms: old.policy.price_observed_at_ms,
        price_valid_until_ms: old.policy.price_valid_until_ms,
        ..policy.clone()
    };
    validate_asset(&next)?;
    Ok(Some(next))
}

/// Register a settlement ledger or replace its non-price terms. Price
/// observations come from `publish_settlement_price`.
#[ic_cdk::update]
fn register_settlement_asset(policy: SettlementAsset) -> Result<()> {
    store::check_admin(ic_cdk::api::msg_caller())?;
    let Some(policy) = next_asset(&policy)? else {
        return Ok(());
    };
    let old = asset(policy.ledger).ok();
    let verified = old.as_ref().is_some_and(|o| o.verified);
    let fee = old.as_ref().map_or(policy.network_fee_atomic, |o| o.fee);
    save_asset(
        &Asset {
            fee,
            policy,
            verified,
        },
        now(),
    )
}

#[ic_cdk::query]
fn validate_register_settlement_asset(policy: SettlementAsset) -> Validation {
    validation(next_asset(&policy).map(|next| match next {
        Some(p) if p.policy_version == 1 => format!(
            "Register settlement asset {} on ledger {}: {} decimals, price {} USD micros observed at {} ms and valid until {} ms, network fee {} (cap {}), enabled {}.",
            p.asset,
            p.ledger,
            p.decimals,
            p.price_usd_micros,
            p.price_observed_at_ms,
            p.price_valid_until_ms,
            p.network_fee_atomic,
            p.max_network_fee_atomic,
            p.enabled,
        ),
        Some(p) => format!(
            "Update settlement asset {} on ledger {}: network fee {} (cap {}), enabled {}. The latest published price is kept and the next policy version is assigned at execution.",
            p.asset, p.ledger, p.network_fee_atomic, p.max_network_fee_atomic, p.enabled,
        ),
        None => format!(
            "Register settlement asset {} on ledger {}. Already registered; no change.",
            policy.asset, policy.ledger,
        ),
    }))
}

#[derive(CandidType, Deserialize)]
struct Standard {
    name: String,
    url: String,
}

fn check_verify(ledger: Principal, sample_transfer: Option<u128>) -> Result<Asset> {
    let previous = asset(ledger)?;
    if previous.policy.environment != Environment::Local {
        ensure_valid(
            sample_transfer.is_some(),
            "a verified transfer block is required",
        )?;
    }
    Ok(previous)
}

/// Check the ledger's live decimals, fee, standards and, outside Local, one
/// real transfer block before quotes may use it.
#[ic_cdk::update]
async fn verify_settlement_asset(ledger: Principal, sample_transfer: Option<u128>) -> Result<()> {
    store::check_admin(ic_cdk::api::msg_caller())?;
    let previous = check_verify(ledger, sample_transfer)?;
    let decimals: u8 = call(ledger, "icrc1_decimals", ()).await?;
    let fee: Nat = call(ledger, "icrc1_fee", ()).await?;
    let standards: Vec<Standard> = call(ledger, "icrc1_supported_standards", ()).await?;
    ensure(
        standards.len() <= 32
            && standards
                .iter()
                .all(|s| s.name.len() <= 64 && s.url.len() <= 1024)
            && ["ICRC-1", "ICRC-3"]
                .iter()
                .all(|name| standards.iter().any(|s| s.name == *name)),
        Error::UnsupportedProtocol,
    )?;
    if let Some(index) = sample_transfer {
        read_transfer(
            ledger,
            u64::try_from(index).map_err(|_| Error::QuotaExceeded)?,
        )
        .await?;
    }
    let fee = token_amount(fee)?;
    let mut current = asset(ledger)?;
    // A price published meanwhile does not change what was verified.
    ensure(
        terms(&current.policy) == terms(&previous.policy),
        Error::PolicyStale,
    )?;
    ensure(
        u16::from(decimals) == current.policy.decimals
            && fee == current.policy.network_fee_atomic
            && fee <= current.policy.max_network_fee_atomic,
        Error::FeeBlocked,
    )?;
    current.verified = true;
    current.fee = fee;
    let at = now();
    save_asset(&current, at)?;
    crate::settlement::wake_fee_blocked(at);
    Ok(())
}

#[ic_cdk::query]
fn validate_verify_settlement_asset(
    ledger: Principal,
    sample_transfer: Option<u128>,
) -> Validation {
    validation(check_verify(ledger, sample_transfer).map(|a| {
        let sample = sample_transfer.map_or(String::new(), |index| {
            format!(" and read transfer block {index}")
        });
        format!(
            "Verify settlement ledger {ledger} ({}): require {} decimals, fee {} and ICRC-1/ICRC-3 support{sample}.",
            a.policy.asset, a.policy.decimals, a.policy.network_fee_atomic,
        )
    }))
}

#[ic_cdk::query]
pub(crate) fn settlement_assets() -> Vec<SettlementAssetView> {
    asset_views()
}

fn quotable_asset(ledger: Principal) -> Result<Asset> {
    let a = asset(ledger)?;
    ensure(
        a.verified && a.fee == a.policy.network_fee_atomic,
        Error::Unavailable("ledger/fee is not verified".into()),
    )?;
    Ok(a)
}

/// Read-only checkout quote preview for products whose `quote_authority` is this canister.
/// Clients still verify terms locally and `open_checkout` re-verifies in consensus.
#[ic_cdk::query]
fn quote_checkout_query(
    offer: BillingOffer,
    ledger: Principal,
    payer: Account,
) -> Result<CheckoutQuote> {
    let home = ic_cdk::api::canister_self();
    let (app, product) = configuration(&offer)?;
    let at = now();
    validate_billing_offer(&offer, &app, &product, at)?;
    authenticated(payer.owner)?;
    ensure(!store::config(|c| c.paused), Error::Locked)?;
    ensure(
        offer
            .allowed_settlement_methods
            .contains(&SettlementMethod::Cash)
            && product.ledgers.contains(&ledger),
        Error::Forbidden,
    )?;
    ensure(product.quote_authority == home, Error::UnsupportedProtocol)?;
    let a = quotable_asset(ledger)?;
    asset_available(&a.policy, at)?;
    ensure(a.policy.environment == offer.environment, Error::Forbidden)?;
    crate::product::verify_billing_offer_local(home, &offer, at)?;
    checkout_quote(home, offer, &app, &product, a.policy, payer, at)
}

#[ic_cdk::update]
async fn quote_checkout(
    offer: BillingOffer,
    ledger: Principal,
    payer: Account,
) -> Result<CheckoutQuote> {
    let home = ic_cdk::api::canister_self();
    let (app, product) = configuration(&offer)?;
    let at = now();
    validate_billing_offer(&offer, &app, &product, at)?;
    authenticated(payer.owner)?;
    ensure(!store::config(|c| c.paused), Error::Locked)?;
    ensure(
        offer
            .allowed_settlement_methods
            .contains(&SettlementMethod::Cash)
            && product.ledgers.contains(&ledger),
        Error::Forbidden,
    )?;
    let a = quotable_asset(ledger)?;
    asset_available(&a.policy, at)?;
    ensure(a.policy.environment == offer.environment, Error::Forbidden)?;
    if product.quote_authority == home {
        crate::product::verify_billing_offer_local(home, &offer, at)?;
        return checkout_quote(home, offer, &app, &product, a.policy, payer, at);
    }
    store::reserve_call(
        at,
        store::CallBudget::Authorization(ic_cdk::api::msg_caller()),
    )?;
    let valid: Result<()> = call(
        product.quote_authority,
        "verify_billing_offer",
        (offer.clone(),),
    )
    .await?;
    valid?;
    let at = now();
    let (current, registration) = configuration(&offer)?;
    ensure(
        current == app && registration == product && !store::config(|c| c.paused),
        Error::PolicyStale,
    )?;
    let a = quotable_asset(ledger)?;
    checkout_quote(home, offer, &app, &product, a.policy, payer, at)
}

/// Returns the time read after the authority replies.
async fn authorize(
    input: &OpenCheckout,
    caller: Principal,
    home: Principal,
    at: u64,
) -> Result<u64> {
    let quote = &input.quote;
    let auth = &input.authorization;
    let (app, product) = configuration(&quote.offer)?;
    ensure(
        auth.offer == quote.offer
            && caller == quote.cash.payer.owner
            && caller == auth.account_approval.actor
            && auth.account_approval.action_digest == checkout_quote_hash(quote)
            && store::config(|c| c.user_homes.contains(&auth.user_home)),
        Error::Forbidden,
    )?;
    validate_product_request(auth, home, SettlementMethod::Cash, at)?;
    validate_application_approval(&auth.account_approval, &app, &product, home, at)?;
    let reconstructed = checkout_quote(
        home,
        quote.offer.clone(),
        &app,
        &product,
        quote.asset.clone(),
        quote.cash.payer,
        quote.quoted_at_ms,
    )?;
    ensure(
        reconstructed == *quote
            && quote.quoted_at_ms <= at
            && at < quote.offer.accept_by_ms
            && at < quote.cash.funding_deadline_ms,
        Error::IntegrityFailed,
    )?;
    let a = check_price(&quote.asset, at)?;
    ensure(
        a.verified && a.fee == a.policy.network_fee_atomic && !store::config(|c| c.paused),
        Error::PolicyStale,
    )?;
    // Reserve authorization budget only after all local validation passes so invalid
    // inputs cannot exhaust the shared global quota without issuing remote calls.
    store::reserve_call(at, store::CallBudget::Authorization(caller))?;
    // The product and account authorities are independent; ask both at once.
    let (product_auth, approved) = futures::future::join(
        // The subject's own authority, which the registration lists.
        call::<_, Result<ProductAuthorization>>(
            quote.offer.beneficiary.authority_canister,
            "authorize_product_billing",
            (auth.clone(),),
        ),
        call::<_, Result<ApplicationAuthorization>>(
            auth.user_home,
            "verify_application_authorization",
            (auth.approval_id, auth.account_approval.clone()),
        ),
    )
    .await;
    let product_auth = product_auth??;
    let approved = approved??;
    let at = now();
    check_product_authorization(auth, &product_auth, at)?;
    ensure(
        approved.approval_id == auth.approval_id
            && approved.approval_hash == application_approval_hash(&auth.account_approval)
            && approved.verified_at_ms <= at
            && at - approved.verified_at_ms <= MINUTE
            && at < approved.valid_until_ms,
        Error::PolicyStale,
    )?;
    let (current, next) = configuration(&quote.offer)?;
    ensure(
        current == app
            && next == product
            && at < quote.offer.accept_by_ms
            && at < quote.cash.funding_deadline_ms
            && !store::config(|c| c.paused),
        Error::PolicyStale,
    )?;
    let a = check_price(&quote.asset, at)?;
    ensure(
        a.verified && a.fee == a.policy.network_fee_atomic,
        Error::PolicyStale,
    )?;
    Ok(at)
}

#[ic_cdk::update]
async fn open_checkout(input: OpenCheckout) -> Result<CheckoutView> {
    let caller = ic_cdk::api::msg_caller();
    let home = ic_cdk::api::canister_self();
    authenticated(caller)?;
    let id = checkout_id(home, &input.quote.offer);
    if let Ok(old) = order(id) {
        read_access(&old, caller)?;
        ensure(old.matches_input(&input), Error::IdempotencyConflict)?;
        return Ok(old.view());
    }
    let at = now();
    ensure(canonical(&input).len() <= MAX_PAYLOAD, Error::QuotaExceeded)?;
    check_capacity()?;
    let at = authorize(&input, caller, home, at).await?;
    if let Ok(old) = order(id) {
        ensure(old.matches_input(&input), Error::IdempotencyConflict)?;
        return Ok(old.view());
    }
    check_capacity()?;
    store::reserve_order(at)?;
    let mut o = Order::new(home, input);
    save(&mut o, at);
    reserve(id, caller, at, true).await?;
    Ok(order(id)?.view())
}

async fn reserve(
    id: Hash,
    caller: Principal,
    at: u64,
    account_already_verified: bool,
) -> Result<()> {
    let old = order(id)?;
    if old.status != CheckoutStatus::Reserving {
        return Ok(());
    }
    let home = ic_cdk::api::canister_self();
    let _call = CallGuard::product(id)?;
    let auth = old.authorization.clone().ok_or(Error::IntegrityFailed)?;
    let result: Result<Result<()>> = if old.quote.product.adapter == home {
        if !account_already_verified {
            store::reserve_call(at, store::CallBudget::Funds(caller))?;
        }
        Ok(crate::product::reserve_local(
            home,
            auth,
            old.quote.cash.activation_deadline_ms,
            home,
            at,
            account_already_verified,
        )
        .await)
    } else {
        store::reserve_call(at, store::CallBudget::Funds(caller))?;
        call(
            old.quote.product.adapter,
            "reserve_product_billing",
            (auth, old.quote.cash.activation_deadline_ms),
        )
        .await
    };
    let at = now();
    let mut current = order(id)?;
    if current.status != CheckoutStatus::Reserving {
        return Ok(());
    }
    let mut release_late_local = false;
    match result {
        Ok(Ok(())) => {
            if at < current.quote.cash.funding_deadline_ms {
                current.status = CheckoutStatus::AwaitingFunding;
            } else {
                current.status = CheckoutStatus::RefundCommitted;
                release_late_local = current.quote.product.adapter == home;
            }
        }
        // The adapter could not reach its own authority; the reservation may still succeed.
        Ok(Err(e @ (Error::Unavailable(_) | Error::ExecutionUnknown))) => return Err(e),
        Ok(Err(_)) => {
            current.status = CheckoutStatus::Rejected;
            // Definite rejection never created a reservation, so the order can archive on schedule.
            current.reservation_released = true;
        }
        Err(_) => return Err(Error::ExecutionUnknown),
    }
    if release_late_local
        && let Some(auth) = current.authorization.as_ref()
        && crate::product::release_local(auth).is_ok()
    {
        current.reservation_released = true;
    }
    save(&mut current, at);
    Ok(())
}

/// Safe progress can be advanced without revealing the payer or private bill.
#[ic_cdk::update]
async fn reconcile_checkout(id: Hash) -> Result<CheckoutProgress> {
    let caller = ic_cdk::api::msg_caller();
    let at = now();
    let mut current = order(id)?;
    if current.status == CheckoutStatus::AwaitingFunding
        && at >= current.quote.cash.activation_deadline_ms
    {
        current.status = CheckoutStatus::RefundCommitted;
        save(&mut current, at);
    }
    let release = matches!(
        current.status,
        CheckoutStatus::RefundCommitted | CheckoutStatus::Rejected
    ) && current.decision.is_none()
        && !current.reservation_released;
    // Only an actual adapter call consumes the shared call budget.
    if current.status == CheckoutStatus::Reserving
        || current.status == CheckoutStatus::Applying
        || current.cancellation_pending
        || release
    {
        if current.status == CheckoutStatus::Reserving {
            reserve(id, caller, at, false).await?;
        } else if current.status == CheckoutStatus::Applying {
            deliver(id, true, caller, at).await?;
        } else if current.cancellation_pending {
            cancel(id, true, caller, at).await?;
        } else {
            release_reservation(id, caller, at).await?;
        }
    }
    Ok(order(id)?.progress())
}

#[ic_cdk::update]
async fn check_checkout_funding(id: Hash, block: CashBlock) -> Result<CheckoutProgress> {
    let caller = ic_cdk::api::msg_caller();
    authenticated(caller)?;
    if let Some(old) = block_owner(&block) {
        ensure(old == id, Error::IdempotencyConflict)?;
        return Ok(order(id)?.progress());
    }
    order(id)?;
    ensure(asset(block.ledger)?.verified, Error::UnsupportedProtocol)?;
    let index = u64::try_from(block.block_index).map_err(|_| Error::QuotaExceeded)?;
    let _call = CallGuard::funding(id)?;
    store::reserve_call(now(), store::CallBudget::Funds(caller))?;
    let tx = read_transfer(block.ledger, index).await?;
    let at = now();
    let mut current = order(id)?;
    if let Some(old) = block_owner(&block) {
        ensure(old == id, Error::IdempotencyConflict)?;
        return Ok(current.progress());
    }

    let deposit = current.deposit(block.ledger, &tx, at)?;
    let applying = current.status == CheckoutStatus::Applying;
    save_deposit(&deposit);
    save(&mut current, at);
    if applying {
        deliver(id, false, caller, at).await?;
    }
    Ok(order(id)?.progress())
}

fn restore_refund(o: &mut Order) -> Result<()> {
    let amount = o.refund_price()?;
    restore_deposit(o, amount)
}

/// Add `amount` back to the funding deposit's refundable obligation.
fn restore_deposit(o: &Order, amount: u128) -> Result<()> {
    if amount > 0 {
        let block = o.funding.as_ref().ok_or(Error::IntegrityFailed)?;
        let mut d = deposit(o.id, block)?;
        d.refundable_atomic = d
            .refundable_atomic
            .checked_add(amount)
            .ok_or(Error::QuotaExceeded)?;
        save_deposit(&d);
    }
    Ok(())
}

async fn deliver(id: Hash, reconcile: bool, caller: Principal, mut at: u64) -> Result<()> {
    let o = order(id)?;
    if o.receipt.is_some() {
        return Ok(());
    }
    let _call = CallGuard::product(id)?;
    let decision = o.decision.clone().ok_or(Error::NotFound)?;
    let adapter = o.quote.product.adapter;
    let home = ic_cdk::api::canister_self();
    let receipt = if adapter == home {
        if let Some(found) = reconcile.then(|| crate::product::get_decision_local(decision.decision_id)).flatten() {
            found
        } else {
            store::reserve_call(at, store::CallBudget::Funds(caller))?;
            let found = crate::product::apply_decision_local(home, decision.clone(), at).await?;
            at = now();
            found
        }
    } else {
        let found = if reconcile {
            store::reserve_call(at, store::CallBudget::Funds(caller))?;
            let found: Result<Option<ProductReceipt>> =
                call(adapter, "get_product_decision", (decision.decision_id,)).await?;
            at = now();
            found?
        } else {
            None
        };
        if let Some(value) = found {
            value
        } else {
            store::reserve_call(at, store::CallBudget::Funds(caller))?;
            let result: Result<ProductReceipt> =
                call(adapter, "apply_product_decision", (decision.clone(),)).await?;
            at = now();
            result?
        }
    };
    let mut current = order(id)?;
    if current.receipt.is_some() {
        return Ok(());
    }
    ensure(
        current.decision.as_ref() == Some(&decision),
        Error::IdempotencyConflict,
    )?;
    current.accept(receipt)?;
    if current.status == CheckoutStatus::RefundCommitted {
        restore_refund(&mut current)?;
    }
    save(&mut current, at);
    Ok(())
}

#[ic_cdk::query]
fn get_checkout(id: Hash) -> Result<CheckoutView> {
    let o = order(id)?;
    read_access(&o, ic_cdk::api::msg_caller())?;
    Ok(o.view())
}

#[ic_cdk::query]
fn checkout_progress(id: Hash) -> Result<CheckoutProgress> {
    Ok(order(id)?.progress())
}

#[ic_cdk::query]
fn checkout_deposits(id: Hash, after: Option<Hash>, take: u16) -> Result<CheckoutDepositsPage> {
    read_access(&order(id)?, ic_cdk::api::msg_caller())?;
    deposits(id, after, take)
}

#[ic_cdk::update]
async fn cancel_checkout(id: Hash) -> Result<CheckoutProgress> {
    let caller = ic_cdk::api::msg_caller();
    let mut o = order(id)?;
    ensure(caller == o.quote.cash.payer.owner, Error::Forbidden)?;
    let at = now();
    match o.status {
        CheckoutStatus::AwaitingFunding | CheckoutStatus::Reserving => {
            o.status = CheckoutStatus::RefundCommitted;
            save(&mut o, at);
            release_reservation(id, caller, at).await?;
        }
        CheckoutStatus::Applied => {
            if o.begin_cancellation(at)? {
                save_state(&o);
                cancel(id, false, caller, at).await?;
            }
        }
        CheckoutStatus::RefundCommitted | CheckoutStatus::Rejected => {}
        CheckoutStatus::Applying => return Err(Error::ExecutionUnknown),
    }
    Ok(order(id)?.progress())
}

async fn cancel(id: Hash, reconcile: bool, caller: Principal, mut at: u64) -> Result<()> {
    let o = order(id)?;
    if o.cancellation.is_some() {
        return Ok(());
    }
    let _call = CallGuard::product(id)?;
    let receipt = o.receipt.as_ref().ok_or(Error::NotFound)?;
    let contract_id = match receipt.outcome {
        ProductOutcome::Applied { contract_id, .. } => contract_id,
        _ => return Err(Error::Forbidden),
    };
    let decision = o.decision.as_ref().ok_or(Error::NotFound)?;
    let hash = product_decision_hash(decision);
    let home = ic_cdk::api::canister_self();
    let result = if o.quote.product.adapter == home {
        if let Some(value) = reconcile.then(|| crate::product::get_cancellation_local(id)).flatten() {
            value
        } else {
            crate::product::cancel_cash_local(home, id, contract_id, hash, at)?
        }
    } else {
        let found = if reconcile {
            store::reserve_call(at, store::CallBudget::Funds(caller))?;
            let result: Result<Option<CashCancellationReceipt>> =
                call(o.quote.product.adapter, "get_cash_cancellation", (id,)).await?;
            at = now();
            result?
        } else {
            None
        };
        if let Some(value) = found {
            value
        } else {
            store::reserve_call(at, store::CallBudget::Funds(caller))?;
            let value: Result<CashCancellationReceipt> = call(
                o.quote.product.adapter,
                "cancel_cash_contract",
                (id, contract_id, hash),
            )
            .await?;
            at = now();
            value?
        }
    };
    let mut current = order(id)?;
    if current.cancellation.is_some() {
        return Ok(());
    }
    ensure(
        result.order_id == id && result.contract_id == contract_id && result.decision_hash == hash,
        Error::IntegrityFailed,
    )?;
    let cancelled = result.cancelled;
    current.cancellation_pending = false;
    current.cancellation = Some(result);
    if cancelled {
        // The merchant keeps what the term earned before it stopped; an
        // unstarted term earned nothing and is refunded with its fee reserve.
        let kept = current.service_total()?;
        ensure(kept >= current.earned_allocated, Error::IntegrityFailed)?;
        if kept == 0 {
            current.status = CheckoutStatus::RefundCommitted;
            restore_refund(&mut current)?;
        } else {
            let refund = current
                .quote
                .cash
                .amount_atomic
                .checked_sub(kept)
                .ok_or(Error::IntegrityFailed)?;
            current.refund_unearned(refund)?;
            restore_deposit(&current, refund)?;
        }
        ensure(current.conserved(), Error::IntegrityFailed)?;
    }
    save(&mut current, at);
    Ok(())
}

async fn release_reservation(id: Hash, caller: Principal, at: u64) -> Result<()> {
    let o = order(id)?;
    ensure(
        matches!(
            o.status,
            CheckoutStatus::RefundCommitted | CheckoutStatus::Rejected
        ) && o.decision.is_none(),
        Error::Forbidden,
    )?;
    if o.reservation_released {
        return Ok(());
    }
    let _call = CallGuard::product(id)?;
    let auth = o.authorization.clone().ok_or(Error::IntegrityFailed)?;
    let at = if o.quote.product.adapter == ic_cdk::api::canister_self() {
        crate::product::release_local(&auth)?;
        at
    } else {
        store::reserve_call(at, store::CallBudget::Funds(caller))?;
        let result: Result<()> = call(
            o.quote.product.adapter,
            "release_product_billing",
            (auth,),
        )
        .await?;
        result?;
        now()
    };
    let mut current = order(id)?;
    current.reservation_released = true;
    save(&mut current, at);
    Ok(())
}

#[ic_cdk::update]
fn claim_checkout_refund(
    id: Hash,
    ledger: Principal,
    blocks: Vec<u128>,
    operation_id: Hash,
) -> Result<CashTransfer> {
    ensure_valid(
        !blocks.is_empty() && blocks.len() <= 32 && blocks.windows(2).all(|w| w[0] < w[1]),
        "ordered refund blocks",
    )?;
    nonzero(operation_id.as_slice())?;
    let refund_id = digest(
        "dmsg/checkout/refund-operation/v2",
        &(id, ledger, &blocks, operation_id),
    );
    let caller = ic_cdk::api::msg_caller();
    if let Ok(old) = transfer(refund_id) {
        ensure(
            old.view.to.owner == caller || read_access(&order(id)?, caller).is_ok(),
            Error::Forbidden,
        )?;
        return Ok(old.view);
    }
    let mut o = order(id)?;
    let mut deposits = Vec::new();
    let mut total = 0u128;
    let mut destination = None;
    for index in &blocks {
        let d = deposit(
            id,
            &CashBlock {
                ledger,
                block_index: *index,
            },
        )?;
        ensure(
            destination.is_none_or(|a| a == d.from),
            Error::IntegrityFailed,
        )?;
        destination = Some(d.from);
        total = total
            .checked_add(d.refundable_atomic)
            .ok_or(Error::QuotaExceeded)?;
        deposits.push(d);
    }
    ensure(
        destination.is_some_and(|a| a.owner == caller) || caller == o.quote.cash.payer.owner,
        Error::Forbidden,
    )?;
    let a = asset(ledger)?;
    let at = now();
    let balance = o.balances.get_mut(&ledger).ok_or(Error::NotFound)?;
    balance.refundable = balance
        .refundable
        .checked_sub(total)
        .ok_or(Error::IntegrityFailed)?;
    let cap = if ledger == o.quote.cash.ledger {
        o.quote.cash.max_network_fee_atomic
    } else {
        a.policy.max_network_fee_atomic
    };
    // The operation id includes the exact selected blocks. Passing it directly avoids
    // wasting a sequential `next_transfer` slot and guarantees idempotent allocation.
    let mut leg = model::transfer_with_id(
        &mut o,
        Some(refund_id),
        ledger,
        destination.ok_or(Error::NotFound)?,
        total,
        a.fee,
        cap,
        at,
    )?;
    ensure(o.conserved(), Error::IntegrityFailed)?;
    for mut d in deposits {
        d.refundable_atomic = 0;
        save_deposit(&d);
    }
    save_transfer(&mut leg, at);
    save(&mut o, at);
    Ok(leg.view)
}

/// Allocate the final earned income after service ends on an already-loaded order.
fn allocate_revenue(o: &mut Order, at: u64) -> Result<CashTransfer> {
    ensure(at >= o.service_end(), Error::Pending)?;
    let earned = o.earned(at)?;
    let total = o.service_total()?;
    let available = earned
        .checked_sub(o.earned_allocated)
        .ok_or(Error::IntegrityFailed)?;
    ensure(available > 0, Error::NotFound)?;
    let ledger = o.quote.cash.ledger;
    let a = asset(ledger)?;
    let balance = o.balances.get_mut(&ledger).ok_or(Error::NotFound)?;
    let mut subsidized = balance.fees.min(a.fee);
    // The last collection also takes a fee-reserve remainder too small to be
    // returned on its own, so a settled order can be archived.
    if earned == total && balance.fees - subsidized <= a.fee {
        subsidized = balance.fees;
    }
    let debit = available
        .checked_add(subsidized)
        .ok_or(Error::QuotaExceeded)?;
    balance.service = balance
        .service
        .checked_sub(available)
        .ok_or(Error::IntegrityFailed)?;
    balance.fees -= subsidized;
    let merchant = o.quote.product.merchant;
    let cap = o.quote.cash.max_network_fee_atomic;
    let mut leg = model::transfer(o, ledger, merchant, debit, a.fee, cap, at)?;
    o.earned_allocated = earned;
    ensure(o.conserved(), Error::IntegrityFailed)?;
    save_transfer(&mut leg, at);
    Ok(leg.view)
}

/// Return the unused fee reserve to the payer once all revenue is collected.
/// Anyone may trigger it: the destination is the payer frozen in the quote.
#[ic_cdk::update]
fn claim_checkout_fee_reserve(id: Hash) -> Result<CashTransfer> {
    let at = now();
    let mut o = order(id)?;
    let view = allocate_fee_reserve(&mut o, at)?;
    save(&mut o, at);
    Ok(view)
}

fn allocate_fee_reserve(o: &mut Order, at: u64) -> Result<CashTransfer> {
    ensure(
        o.status == CheckoutStatus::Applied
            && !o.cancellation_pending
            && Ok(o.earned_allocated) == o.service_total(),
        Error::Pending,
    )?;
    let ledger = o.quote.cash.ledger;
    let a = asset(ledger)?;
    let balance = o.balances.get_mut(&ledger).ok_or(Error::NotFound)?;
    let total = balance.fees;
    balance.fees = 0;
    let payer = o.quote.cash.payer;
    let cap = o.quote.cash.max_network_fee_atomic;
    let mut leg = model::transfer(o, ledger, payer, total, a.fee, cap, at)?;
    ensure(o.conserved(), Error::IntegrityFailed)?;
    save_transfer(&mut leg, at);
    Ok(leg.view)
}

/// Both allocations are idempotent through the order's remaining obligations.
/// Loads and persists the order once per settled batch instead of five times.
pub(crate) fn settle_revenue(id: Hash, at: u64) -> Result<()> {
    let mut o = order(id)?;
    ensure(at >= o.service_end(), Error::Pending)?;
    let mut dirty = false;
    if o.earned_allocated < o.service_total()? {
        allocate_revenue(&mut o, at)?;
        dirty = true;
    }
    let ledger = o.quote.cash.ledger;
    let fee_err = if o.balances.get(&ledger).is_some_and(|b| b.fees > 0) {
        let mut candidate = o.clone();
        match allocate_fee_reserve(&mut candidate, at) {
            Ok(_) => {
                o = candidate;
                dirty = true;
                None
            }
            Err(e) => Some(e),
        }
    } else {
        None
    };
    if dirty {
        save(&mut o, at);
    } else {
        // The timer may have reserved a slot; resync so a settled order stops waking.
        crate::settlement::schedule_order(&o, at);
    }
    if let Some(e) = fee_err {
        return Err(e);
    }
    Ok(())
}

#[ic_cdk::query]
fn get_checkout_transfer(id: Hash) -> Result<CashTransfer> {
    let caller = ic_cdk::api::msg_caller();
    let t = transfer(id)?;
    let o = order(t.view.order_id)?;
    ensure(
        t.view.to.owner == caller || read_access(&o, caller).is_ok(),
        Error::Forbidden,
    )?;
    Ok(t.view)
}

fn complete_transfer(id: Hash, block: u128, at: u64) -> Result<CashTransfer> {
    let mut current = transfer(id)?;
    if current.view.status == CashTransferStatus::Succeeded {
        return Ok(current.view);
    }
    ensure(
        current.view.status != CashTransferStatus::Superseded,
        Error::VersionConflict,
    )?;
    let mut o = order(current.view.order_id)?;
    o.pending_transfers = o
        .pending_transfers
        .checked_sub(1)
        .ok_or(Error::IntegrityFailed)?;
    current.view.status = CashTransferStatus::Succeeded;
    current.view.block_index = Some(block);
    current.view.error_code = None;
    current.view.expected_fee_atomic = None;
    save_transfer(&mut current, at);
    save(&mut o, at);
    Ok(current.view)
}

#[ic_cdk::update]
async fn process_checkout_transfer(id: Hash) -> Result<CashTransferProgress> {
    let caller = ic_cdk::api::msg_caller();
    let mut at = now();
    dispatch_transfer(id, caller, false, &mut at)
        .await
        .map(Into::into)
}

/// Share the execution segment's clock with the timer batch; refresh it once
/// when the ledger reply resumes this message. Internal settlement transfers
/// draw from their own isolated concurrency pool and per-minute budget.
pub(crate) async fn dispatch_transfer(
    id: Hash,
    caller: Principal,
    is_settlement: bool,
    at: &mut u64,
) -> Result<CashTransfer> {
    let mut t = transfer(id)?;
    if t.view.status == CashTransferStatus::Succeeded {
        return Ok(t.view);
    }
    ensure(
        t.view.status != CashTransferStatus::Superseded,
        Error::VersionConflict,
    )?;
    let _call = if is_settlement {
        CallGuard::settlement_transfer(id)?
    } else {
        CallGuard::transfer(id)?
    };
    let was_unknown = matches!(
        t.view.status,
        CashTransferStatus::Unknown | CashTransferStatus::InFlight
    );
    let budget = if is_settlement {
        store::CallBudget::Settlement
    } else {
        store::CallBudget::Funds(caller)
    };
    store::reserve_call(*at, budget)?;
    t.view.status = CashTransferStatus::InFlight;
    save_transfer(&mut t, *at);
    let v = &t.view;
    let result: std::result::Result<
        std::result::Result<Nat, TransferError>,
        dmsg_runtime::CallFailure,
    > = call_classified(
        v.ledger,
        "icrc1_transfer",
        (TransferArg {
            from_subaccount: Some(v.source_subaccount.into_array()),
            to: v.to,
            fee: Some(v.fee_atomic.into()),
            created_at_time: Some(v.created_at_time_ns),
            memo: Some(v.memo.to_vec().into()),
            amount: v.amount_atomic.into(),
        },),
    )
    .await;
    *at = now();
    let mut current = transfer(id)?;
    let outcome = model::transfer_result(&mut current, was_unknown, result);
    if let Ok(Some(block)) = outcome {
        return complete_transfer(id, block, *at);
    }
    if let Some(fee) = current.view.expected_fee_atomic {
        observe_fee(current.view.ledger, fee)?;
    }
    if is_settlement {
        save_transfer_only(&mut current, *at);
    } else {
        save_transfer(&mut current, *at);
    }
    outcome.map(|_| current.view)
}

#[ic_cdk::update]
async fn reconcile_checkout_transfer(id: Hash, block: CashBlock) -> Result<CashTransferProgress> {
    verify_transfer(id, block).await.map(Into::into)
}

async fn verify_transfer(id: Hash, block: CashBlock) -> Result<CashTransfer> {
    let t = transfer(id)?;
    ensure(block.ledger == t.view.ledger, Error::Forbidden)?;
    if t.view.status == CashTransferStatus::Succeeded {
        return Ok(t.view);
    }
    ensure(
        matches!(
            t.view.status,
            CashTransferStatus::InFlight | CashTransferStatus::Unknown
        ),
        Error::VersionConflict,
    )?;
    let _call = CallGuard::transfer(id)?;
    store::reserve_call(now(), store::CallBudget::Funds(ic_cdk::api::msg_caller()))?;
    let tx = read_transfer(
        block.ledger,
        u64::try_from(block.block_index).map_err(|_| Error::QuotaExceeded)?,
    )
    .await?;
    let current = transfer(id)?;
    if current.view.status == CashTransferStatus::Succeeded {
        return Ok(current.view);
    }
    let v = &current.view;
    ensure(
        matches!(
            v.status,
            CashTransferStatus::InFlight | CashTransferStatus::Unknown
        ),
        Error::VersionConflict,
    )?;
    ensure(
        tx.from
            == Account {
                owner: ic_cdk::api::canister_self(),
                subaccount: Some(v.source_subaccount.into_array()),
            }
            && tx.to == v.to
            && tx.amount == v.amount_atomic
            && tx.fee == Some(v.fee_atomic)
            && tx.memo == Some(v.memo.to_vec())
            && tx.created_at_time == Some(v.created_at_time_ns),
        Error::IntegrityFailed,
    )?;
    complete_transfer(id, block.block_index, now())
}

/// The recipient may reissue a definitely rejected leg with a fresh ledger timestamp,
/// keeping its fee or adopting the ledger's expected fee within the original cap.
#[ic_cdk::update]
fn revise_checkout_transfer_fee(id: Hash, new_fee: u128) -> Result<CashTransfer> {
    let at = now();
    let _call = CallGuard::transfer(id)?;
    let mut old = transfer(id)?;
    ensure(
        old.view.status == CashTransferStatus::Rejected && old.view.replaced_by.is_none(),
        Error::VersionConflict,
    )?;
    ensure(
        ic_cdk::api::msg_caller() == old.view.to.owner,
        Error::Forbidden,
    )?;
    let total = old
        .view
        .amount_atomic
        .checked_add(old.view.fee_atomic)
        .ok_or(Error::QuotaExceeded)?;
    ensure(
        new_fee > 0
            && new_fee <= old.view.max_fee_atomic
            && new_fee < total
            && (new_fee == old.view.fee_atomic || old.view.expected_fee_atomic == Some(new_fee)),
        Error::FeeBlocked,
    )?;
    let mut o = order(old.view.order_id)?;
    let new_id = o.next_transfer_id()?;
    let mut t = old.clone();
    t.view.transfer_id = new_id;
    t.view.memo = new_id;
    t.view.fee_atomic = new_fee;
    t.view.amount_atomic = total - new_fee;
    t.view.created_at_time_ns = millis_to_nanos(at)?;
    t.view.status = CashTransferStatus::Pending;
    t.view.replaces = Some(id);
    t.view.replaced_by = None;
    t.view.error_code = None;
    t.view.expected_fee_atomic = None;
    old.view.replaced_by = Some(new_id);
    old.view.status = CashTransferStatus::Superseded;
    // The original obligation is already allocated; its total debit is unchanged.
    save_transfer(&mut t, at);
    save_transfer(&mut old, at);
    save_state(&o);
    Ok(t.view)
}

#[ic_cdk::update]
fn set_settlement_price_authority(authority: Principal) -> Result<()> {
    store::check_admin(ic_cdk::api::msg_caller())?;
    authenticated(authority)?;
    set_price_authority(authority);
    Ok(())
}

#[ic_cdk::query]
fn validate_set_settlement_price_authority(authority: Principal) -> Validation {
    let current = price_authority();
    validation(authenticated(authority).map(|()| {
        format!(
            "Set the settlement price authority to {authority} (currently {}).{}",
            current.map_or("unset".into(), |p| p.to_text()),
            admin::unchanged(current != Some(authority), "Already set"),
        )
    }))
}

/// Remove the delegated settlement price authority so only governance/controllers may publish prices.
#[ic_cdk::update]
fn clear_settlement_price_authority() -> Result<()> {
    store::check_admin(ic_cdk::api::msg_caller())?;
    clear_price_authority();
    Ok(())
}

#[ic_cdk::query]
fn validate_clear_settlement_price_authority() -> Validation {
    let current = price_authority();
    validation(Ok(format!(
        "Clear the settlement price authority (currently {}).{}",
        current.map_or("unset".into(), |p| p.to_text()),
        admin::unchanged(current.is_some(), "Already unset"),
    )))
}

fn check_observation(
    ledger: Principal,
    price_usd_micros: u128,
    valid_for_ms: u64,
) -> Result<Asset> {
    ensure_valid(
        price_usd_micros > 0 && valid_for_ms > 0 && valid_for_ms <= PRICE_WINDOW_MS,
        "price observation",
    )?;
    asset(ledger)
}

/// Publish a reference price observed now; the price authority calls this routinely.
#[ic_cdk::update]
fn publish_settlement_price(
    ledger: Principal,
    price_usd_micros: u128,
    valid_for_ms: u64,
) -> Result<SettlementAsset> {
    let caller = ic_cdk::api::msg_caller();
    if price_authority() != Some(caller) {
        store::check_admin(caller)?;
    }
    let mut a = check_observation(ledger, price_usd_micros, valid_for_ms)?;
    let at = now();
    a.policy.policy_version = a
        .policy
        .policy_version
        .checked_add(1)
        .ok_or(Error::QuotaExceeded)?;
    a.policy.price_usd_micros = price_usd_micros;
    a.policy.price_observed_at_ms = at;
    a.policy.price_valid_until_ms = at.checked_add(valid_for_ms).ok_or(Error::QuotaExceeded)?;
    save_asset(&a, at)?;
    Ok(a.policy)
}

#[ic_cdk::query]
fn validate_publish_settlement_price(
    ledger: Principal,
    price_usd_micros: u128,
    valid_for_ms: u64,
) -> Validation {
    validation(
        check_observation(ledger, price_usd_micros, valid_for_ms).map(|a| {
            let depeg = if price_usd_micros.abs_diff(1_000_000) > MAX_DEPEG_USD_MICROS {
                " WARNING: deviates by more than 1% from 1 USD and will halt new cash quotes and checkouts until replaced."
            } else {
                ""
            };
            format!(
                "Publish a {:?} reference price of {price_usd_micros} USD micros on ledger {ledger}, valid for {valid_for_ms} ms after execution.{depeg}",
                a.policy.asset,
            )
        }),
    )
}

/// Consensus read for the pinned product adapter during Apply. Query replies are not delivery authority.
#[ic_cdk::update]
fn get_checkout_for_product(id: Hash) -> Result<CheckoutView> {
    let value = order(id)?;
    ensure(
        ic_cdk::api::msg_caller() == value.quote.product.adapter,
        Error::Forbidden,
    )?;
    Ok(value.view())
}

/// Private operations centre; quoting and monitoring never reserve an interval.
#[ic_cdk::query]
fn checkout_operations(after: Option<Hash>, take: u16) -> Result<CheckoutOperationsPage> {
    operations(ic_cdk::api::msg_caller(), after, take)
}

#[ic_cdk::query]
fn checkout_transfers(after: Option<Hash>, take: u16) -> Result<CashTransfersPage> {
    transfers(ic_cdk::api::msg_caller(), after, take)
}

/// Monitor the calling merchant's applied orders still awaiting automatic
/// collection, ordered by service end (including an early refund).
#[ic_cdk::query]
fn collectable_checkouts(after: Option<Hash>, take: u16) -> Result<CheckoutOperationsPage> {
    collectable(ic_cdk::api::msg_caller(), after, take)
}

/// Bounded maintenance; funds, original-source refunds and idempotency survive archival.
#[ic_cdk::update]
fn sweep_checkout_history() -> CheckoutHistorySweep {
    sweep(ic_cdk::api::canister_self(), now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkout_model::fixture::{self, base::*};

    fn setup() {
        store::set_config(store::Config::new(fixture::init()));
    }

    #[test]
    fn asset_updates_keep_the_published_price_and_take_the_next_version() {
        setup();
        let first = fixture::asset();
        assert_eq!(next_asset(&first).unwrap(), Some(first.clone()));
        let stored = |policy: SettlementAsset| Asset {
            fee: policy.network_fee_atomic,
            policy,
            verified: true,
        };
        save_asset(&stored(first.clone()), NOW).unwrap();
        // The price authority publishes while a proposal built from version 1 waits.
        let mut published = first.clone();
        published.policy_version = 2;
        published.price_usd_micros = 999_000;
        published.price_observed_at_ms = NOW + MINUTE;
        published.price_valid_until_ms = NOW + 31 * MINUTE;
        save_asset(&stored(published.clone()), NOW + MINUTE).unwrap();
        let mut proposal = first.clone();
        proposal.enabled = false;
        let next = next_asset(&proposal).unwrap().unwrap();
        assert_eq!(next.policy_version, 3);
        assert_eq!(
            (next.price_usd_micros, next.price_observed_at_ms),
            (999_000, NOW + MINUTE)
        );
        assert!(!next.enabled);
        // Other price fields or versions with the same terms change nothing.
        let mut same = published.clone();
        same.policy_version = 77;
        same.price_usd_micros = 1;
        assert_eq!(next_asset(&same).unwrap(), None);
        let mut other = proposal.clone();
        other.decimals = 8;
        assert_eq!(next_asset(&other), Err(Error::IntegrityFailed));
    }
}
