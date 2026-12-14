//! dMsg account-product adapter for the same v2 checkout/membership services used by other products.
use crate::{
    api::{self, now},
    model::{self, Subject},
    store,
};
use candid::Principal;
use dmsg_protocol::membership::mul_div;
use dmsg_protocol::{
    billing::*,
    commerce_v2::*,
    integration::*,
    product_book::{ProductBook, rejected},
    *,
};
use dmsg_runtime::{
    call,
    storage::{MapExt, Stored},
};
use dmsg_types::{
    billing::*,
    integration::*,
    integration_billing::*,
    integration_membership::*,
    membership::{Beneficiary, Eligibility},
    *,
};
use ic_stable_structures::{DefaultMemoryImpl, StableBTreeMap, memory_manager::VirtualMemory};
use std::cell::RefCell;

type Memory = VirtualMemory<DefaultMemoryImpl>;

thread_local! {
    static BOOKS: RefCell<StableBTreeMap<Vec<u8>, Stored<ProductBook>, Memory>> =
        RefCell::new(StableBTreeMap::init(store::memory(16)));
    // Delivered decisions by contract ID; cancellation finds the book from the offer.
    static DELIVERED: RefCell<StableBTreeMap<Vec<u8>, Stored<ProductDecision>, Memory>> =
        RefCell::new(StableBTreeMap::init(store::memory(17)));
    static RECEIPTS: RefCell<StableBTreeMap<Vec<u8>, Stored<ProductReceipt>, Memory>> =
        RefCell::new(StableBTreeMap::init(store::memory(18)));
    static CANCELLATIONS: RefCell<StableBTreeMap<Vec<u8>, Stored<CashCancellationReceipt>, Memory>> =
        RefCell::new(StableBTreeMap::init(store::memory(19)));
    static RELEASED: RefCell<StableBTreeMap<Vec<u8>, Stored<Hash>, Memory>> =
        RefCell::new(StableBTreeMap::init(store::memory(20)));
}

/// An annual plan, a cash upgrade of the current plan, or a storage add-on by product ID hex.
enum Sku<'a> {
    Plan(PlanId),
    Upgrade(PlanId),
    Storage(&'a str),
}

impl<'a> Sku<'a> {
    fn parse(sku: &'a str) -> Result<Self> {
        if let Some(target) = sku.strip_prefix("upgrade-") {
            Ok(Self::Upgrade(plan_id(target)?))
        } else if sku.len() == 64 {
            Ok(Self::Storage(sku))
        } else {
            Ok(Self::Plan(plan_id(sku)?))
        }
    }
}

fn plan_id(sku: &str) -> Result<PlanId> {
    match sku {
        "plus" => Ok(PlanId::Plus),
        "pro" => Ok(PlanId::Pro),
        "max" => Ok(PlanId::Max),
        _ => Err(Error::UnsupportedProtocol),
    }
}

fn hex(id: Hash) -> String {
    id.as_slice().iter().map(|b| format!("{b:02x}")).collect()
}

fn storage_product<'c>(catalog: &'c Catalog, sku: &str) -> Result<&'c StorageProduct> {
    catalog
        .storage_products
        .iter()
        .find(|p| hex(p.product_id) == sku)
        .ok_or(Error::NotFound)
}

/// Annual USD cents for the rest of a term `[term_start, end)`, in USD micros rounded up.
fn prorate(annual_cents: u64, term_start: u64, end: u64, at: u64) -> Result<u128> {
    mul_div(
        u128::from(annual_cents) * 10_000,
        u128::from(end - at),
        u128::from(end - term_start),
        true,
    )
}

fn base_key(b: &Beneficiary) -> Hash {
    digest("dmsg/product/base/v2", b)
}

/// End the superseded product interval too. The original receipt and any
/// PANDA commitment at membership keep their original terms.
pub(crate) fn end_switched_term(b: &Beneficiary, id: Hash) {
    let key = base_key(b);
    BOOKS.with_borrow_mut(|books| {
        if let Some(mut book) = books.load(key.as_slice())
            && let Some(old) = book.contracts.iter_mut().find(|c| c.contract_id == id)
        {
            old.status = SubscriptionStatus::Terminated;
            books.put(key.as_slice(), &book);
        }
    });
}

pub(crate) fn base_reserved(b: &Beneficiary, at: u64) -> bool {
    BOOKS.with_borrow(|t| {
        t.load(base_key(b).as_slice())
            .and_then(|book| book.reservation)
            .is_some_and(|r| r.decision_id.is_some() || at < r.until_ms)
    })
}

fn topic(offer: &BillingOffer) -> Hash {
    if matches!(Sku::parse(&offer.sku), Ok(Sku::Storage(_))) {
        digest(
            "dmsg/product/addon/v2",
            &(&offer.beneficiary, offer.operation_id),
        )
    } else {
        base_key(&offer.beneficiary)
    }
}

/// The offer's product book. Every book of a subject follows the subject's business revision.
fn book(offer: &BillingOffer, s: &Subject) -> ProductBook {
    let mut b = BOOKS
        .with_borrow(|t| t.load(topic(offer).as_slice()))
        .unwrap_or_else(|| ProductBook::new(offer.beneficiary.clone(), 0));
    b.business_revision = s.business_revision;
    b
}

fn save(offer: &BillingOffer, b: &ProductBook) {
    BOOKS.with_borrow_mut(|t| t.put(topic(offer).as_slice(), b));
}

/// A cash upgrade replaces the cash term it overlaps; a PANDA commitment is never retired.
fn retire_upgraded(b: &mut ProductBook, offer: &BillingOffer) {
    if matches!(Sku::parse(&offer.sku), Ok(Sku::Upgrade(_))) {
        b.contracts.retain(|c| {
            !matches!(c.source, SubscriptionSource::Cash { .. })
                || c.offer.starts_at_ms >= offer.starts_at_ms
                || c.offer.expires_at_ms <= offer.starts_at_ms
        });
    }
}

fn receipt(id: Hash) -> Option<ProductReceipt> {
    RECEIPTS.with_borrow(|t| t.load(id.as_slice()))
}

fn put_receipt(r: &ProductReceipt) {
    RECEIPTS.with_borrow_mut(|t| t.put(r.decision_id.as_slice(), r));
}

fn released_key(offer: &BillingOffer) -> Hash {
    digest(
        "dmsg/product/released/v2",
        &(&offer.app_id, offer.operation_id),
    )
}

fn release_marker_deadline(offer: &BillingOffer) -> u64 {
    offer
        .expires_at_ms
        .min(offer.accept_by_ms.saturating_add(APPLICATION_TTL_MS))
}

/// Release a local adapter reservation synchronously when archiving an unfunded order.
/// Avoids creating empty `BOOKS` rows or `RELEASED` markers that have already expired.
pub(crate) fn release_local_for_archive(
    home: Principal,
    order: &crate::checkout_model::Order,
    at: u64,
) -> bool {
    if order.quote.product.adapter != home {
        return false;
    }
    if order.reservation_released {
        return true;
    }
    let Some(auth) = &order.authorization else {
        return false;
    };
    let offer = &auth.offer;
    let scoped = released_key(offer);
    let hash = billing_offer_hash(offer);
    let needs_marker = at < release_marker_deadline(offer);
    if needs_marker
        && let Some(old) = RELEASED.with_borrow(|t| {
            t.load(scoped.as_slice())
                .or_else(|| t.load(offer.operation_id.as_slice()))
        })
        && old != hash
    {
        return false;
    }
    let key = topic(offer);
    if let Some(mut b) = BOOKS.with_borrow(|t| t.load(key.as_slice())) {
        let had_reservation = b.reservation.is_some();
        if b.release(offer).is_err() {
            return false;
        }
        if had_reservation && b.reservation.is_none() {
            BOOKS.with_borrow_mut(|t| t.put(key.as_slice(), &b));
        }
    }
    if needs_marker {
        RELEASED.with_borrow_mut(|t| t.put(scoped.as_slice(), &hash));
    }
    true
}

/// Remove local adapter artifacts that can no longer be exercised once `order` is archived:
/// - `DELIVERED` decisions (only used for cash cancellation before term end),
/// - single-use storage add-on `BOOKS` rows once expired,
/// - `RELEASED` operation markers after the latest possible reservation deadline.
pub(crate) fn prune_archived_order(home: Principal, order: &crate::checkout_model::Order, at: u64) {
    if order.quote.product.adapter != home {
        return;
    }
    let offer = &order.quote.offer;
    if let Some(r) = &order.receipt
        && let ProductOutcome::Applied { contract_id, .. } = r.outcome
        && (order.cancellation.is_some()
            || (order.service_end() <= at
                && offer.starts_at_ms.saturating_add(CASH_REFUND_WINDOW_MS) <= at))
    {
        DELIVERED.with_borrow_mut(|t| t.delete(contract_id.as_slice()));
    }
    if matches!(Sku::parse(&offer.sku), Ok(Sku::Storage(_))) {
        let key = topic(offer);
        BOOKS.with_borrow_mut(|t| {
            if let Some(book) = t.load(key.as_slice())
                && book.reservation.as_ref().is_none_or(|r| {
                    r.request.offer == *offer && r.decision_id.is_none() && r.until_ms <= at
                })
                && book.contracts.iter().all(|c| c.offer.expires_at_ms <= at)
            {
                t.delete(key.as_slice());
            }
        });
    }
    if at >= release_marker_deadline(offer) {
        let scoped = released_key(offer);
        let hash = billing_offer_hash(offer);
        RELEASED.with_borrow_mut(|t| {
            for key in [scoped, offer.operation_id] {
                if t.load(key.as_slice()) == Some(hash) {
                    t.delete(key.as_slice());
                }
            }
        });
    }
}

fn released(offer: &BillingOffer) -> bool {
    let scoped = released_key(offer);
    RELEASED
        .with_borrow(|t| t.contains(scoped.as_slice()) || t.contains(offer.operation_id.as_slice()))
}

/// A definite rejection frees only this decision's reservation.
fn reject(decision: &ProductDecision, reason: ProductRejection, at: u64) -> ProductReceipt {
    let r = match BOOKS.with_borrow(|t| t.load(topic(&decision.offer).as_slice())) {
        Some(mut b) => {
            let r = b.reject(decision, reason, at);
            save(&decision.offer, &b);
            r
        }
        None => rejected(decision, reason, at),
    };
    put_receipt(&r);
    r
}

fn rejection(e: &Error) -> ProductRejection {
    match e {
        Error::Forbidden => ProductRejection::Unauthorized,
        Error::Expired => ProductRejection::Expired,
        Error::IntervalReserved => ProductRejection::IntervalReserved,
        _ => ProductRejection::RevisionConflict,
    }
}

/// The settlement service of a method: this canister settles cash.
fn service(home: Principal, method: SettlementMethod) -> Principal {
    match method {
        SettlementMethod::Cash => home,
        SettlementMethod::Panda => store::config(|c| c.membership_canister),
    }
}

/// Billing approvals only; a wallet approval never settles an offer.
fn settlement(a: &ApplicationApproval) -> Result<SettlementMethod> {
    match a.purpose {
        ApprovalPurpose::CashCheckout => Ok(SettlementMethod::Cash),
        ApprovalPurpose::PandaSubscription => Ok(SettlementMethod::Panda),
        _ => Err(Error::Forbidden),
    }
}

fn registration(
    home: Principal,
    app: &str,
    product: &str,
) -> Result<(AppRegistration, ProductRegistration)> {
    let (a, p) = crate::registrations::product_configuration(app, product)?;
    ensure(
        p.quote_authority == home && p.adapter == home,
        Error::Forbidden,
    )?;
    Ok((a, p))
}

/// The authoritative offer. Its terms come from the product registration alone,
/// so a terms change takes effect with that registration, not a catalog switch.
fn offer(
    home: Principal,
    app_id: String,
    b: Beneficiary,
    sku: String,
    operation_id: Hash,
    at: u64,
) -> Result<BillingOffer> {
    let s = api::get_subject(&b)?;
    validate_identifier(&sku)?;
    nonzero(operation_id.as_slice())?;
    let (app, product) = registration(home, &app_id, &b.product_id)?;
    let catalog = store::catalog(at);
    let base = BOOKS.with_borrow(|t| t.load(base_key(&b).as_slice()));
    let current = base.as_ref().and_then(|book| book.current(at));
    let (start, end, amount, methods) = match Sku::parse(&sku)? {
        Sku::Upgrade(target) => {
            let current = current.ok_or(Error::NotFound)?;
            ensure(
                matches!(current.source, SubscriptionSource::Cash { .. }),
                Error::Forbidden,
            )?;
            let old = s
                .contracts
                .iter()
                .find(|c| c.contract_id == current.contract_id)
                .ok_or(Error::IntegrityFailed)?;
            let next = model::plan(&catalog, &target)?;
            ensure(next.price_cents > old.plan.price_cents, Error::Forbidden)?;
            let end = current.offer.expires_at_ms;
            (
                at,
                end,
                prorate(
                    next.price_cents - old.plan.price_cents,
                    old.term_starts_at_ms,
                    end,
                    at,
                )?,
                vec![SettlementMethod::Cash],
            )
        }
        Sku::Storage(id) => {
            ensure(
                s.addons.iter().filter(|a| a.expires_at_ms > at).count() < model::MAX_ADDONS,
                Error::QuotaExceeded,
            )?;
            let current = s
                .active(at)
                .filter(|c| c.source.priority() == 2 && c.terminated_at_ms.is_none())
                .ok_or(Error::MembershipIneligible)?;
            ensure(
                current.eligibility == Eligibility::Eligible && at < current.qualified_until_ms,
                Error::MembershipStale,
            )?;
            let item = storage_product(&catalog, id)?;
            let end = model::end(current);
            (
                at,
                end,
                prorate(item.price_cents, current.term_starts_at_ms, end, at)?,
                vec![SettlementMethod::Cash],
            )
        }
        Sku::Plan(id) => {
            // Store and Stripe renewals stay with their provider; another base term waits until expiry.
            ensure(
                !s.contracts.iter().any(|c| {
                    matches!(
                        c.source,
                        ContractSource::AppStore { .. }
                            | ContractSource::GooglePlay { .. }
                            | ContractSource::Stripe { .. }
                    ) && !c.source.is_sandbox()
                        && model::end(c) > at
                }),
                Error::Forbidden,
            )?;
            let plan = model::plan(&catalog, &id)?;
            let start = if let Some(current) = current {
                ensure(
                    at.saturating_add(RENEWAL_WINDOW_MS) >= current.offer.expires_at_ms,
                    Error::Expired,
                )?;
                current.offer.expires_at_ms
            } else {
                at
            };
            (
                start,
                next_year(start)?,
                u128::from(plan.price_cents) * 10_000,
                vec![SettlementMethod::Cash, SettlementMethod::Panda],
            )
        }
    };
    let value = BillingOffer {
        version: 2,
        environment: store::config(|c| c.environment.clone()),
        app_id,
        product_id: b.product_id.clone(),
        offer_id: digest(
            "dmsg/product/offer/v2",
            &(&b, &sku, operation_id, s.business_revision, at),
        ),
        beneficiary: b,
        quote_authority: home,
        adapter: home,
        sku,
        product_terms_hash: product.terms_hash,
        expected_business_revision: s.business_revision,
        amount_usd_micros: amount,
        starts_at_ms: start,
        expires_at_ms: end,
        issued_at_ms: at,
        accept_by_ms: at.saturating_add(OFFER_TTL_MS).min(end),
        operation_id,
        allowed_settlement_methods: methods,
    };
    validate_billing_offer(&value, &app, &product, at)?;
    Ok(value)
}

#[ic_cdk::update]
fn prepare_account_subscription(
    app_id: String,
    beneficiary: Beneficiary,
    sku: String,
    operation_id: Hash,
) -> Result<BillingOffer> {
    offer(
        ic_cdk::api::canister_self(),
        app_id,
        beneficiary,
        sku,
        operation_id,
        now(),
    )
}

/// Read-only preview variant of `prepare_account_subscription`. The returned offer is
/// still re-verified in consensus inside `open_checkout`.
#[ic_cdk::query]
fn prepare_account_subscription_query(
    app_id: String,
    beneficiary: Beneficiary,
    sku: String,
    operation_id: Hash,
) -> Result<BillingOffer> {
    offer(
        ic_cdk::api::canister_self(),
        app_id,
        beneficiary,
        sku,
        operation_id,
        now(),
    )
}

pub(crate) fn verify_billing_offer_local(
    home: Principal,
    value: &BillingOffer,
    at: u64,
) -> Result<()> {
    ensure(
        at < value.accept_by_ms
            && offer(
                home,
                value.app_id.clone(),
                value.beneficiary.clone(),
                value.sku.clone(),
                value.operation_id,
                value.issued_at_ms,
            )? == *value,
        Error::VersionConflict,
    )
}

#[ic_cdk::update]
fn verify_billing_offer(value: BillingOffer) -> Result<()> {
    let home = ic_cdk::api::canister_self();
    ensure(
        [home, store::config(|c| c.membership_canister)].contains(&ic_cdk::api::msg_caller()),
        Error::Forbidden,
    )?;
    verify_billing_offer_local(home, &value, now())
}

/// Local structural/offer check before the optional `verify_product_account` call.
fn validate_request_local(
    home: Principal,
    request: &ProductAuthorizationRequest,
    service: Principal,
    at: u64,
) -> Result<()> {
    let expected = offer(
        home,
        request.offer.app_id.clone(),
        request.offer.beneficiary.clone(),
        request.offer.sku.clone(),
        request.offer.operation_id,
        request.offer.issued_at_ms,
    )?;
    ensure(
        expected == request.offer
            && request.offer.issued_at_ms <= at
            && at < request.offer.expires_at_ms,
        Error::VersionConflict,
    )?;
    // The pinned settlement service has already verified the exact device proof.
    // The product adapter cannot consume it: it only rechecks its own beneficiary.
    validate_product_request(request, service, settlement(&request.account_approval)?, at)?;
    ensure(
        request.user_home == request.offer.beneficiary.authority_canister
            && request.offer.beneficiary.subject_bytes.as_ref()
                == request.account_approval.approving_account.as_slice(),
        Error::Forbidden,
    )
}

pub(crate) async fn reserve_local(
    home: Principal,
    request: ProductAuthorizationRequest,
    until_ms: u64,
    service: Principal,
    mut at: u64,
    account_already_verified: bool,
) -> Result<()> {
    ensure(!released(&request.offer), Error::Forbidden)?;
    let mut b = book(
        &request.offer,
        &api::get_subject(&request.offer.beneficiary)?,
    );
    if b.reservation
        .as_ref()
        .is_some_and(|r| r.request.offer == request.offer)
    {
        return b.reserve(request, until_ms, at);
    }
    validate_request_local(home, &request, service, at)?;
    if !account_already_verified {
        let answer: Result<()> = call(
            request.offer.beneficiary.authority_canister,
            "verify_product_account",
            (
                request.offer.app_id.clone(),
                request.offer.beneficiary.clone(),
            ),
        )
        .await?;
        answer?;
        at = now();
        ensure(!released(&request.offer), Error::Forbidden)?;
        b = book(
            &request.offer,
            &api::get_subject(&request.offer.beneficiary)?,
        );
    }
    // Check the interval as it will be after delivery, but keep the live contracts until then.
    let contracts = b.contracts.clone();
    retire_upgraded(&mut b, &request.offer);
    b.reserve(request.clone(), until_ms, at)?;
    b.contracts = contracts;
    save(&request.offer, &b);
    Ok(())
}

#[ic_cdk::update]
async fn reserve_product_billing(
    request: ProductAuthorizationRequest,
    until_ms: u64,
) -> Result<()> {
    let home = ic_cdk::api::canister_self();
    let service = service(home, settlement(&request.account_approval)?);
    ensure(ic_cdk::api::msg_caller() == service, Error::Forbidden)?;
    reserve_local(home, request, until_ms, service, now(), false).await
}

pub(crate) fn release_local(request: &ProductAuthorizationRequest) -> Result<()> {
    let mut b = book(
        &request.offer,
        &api::get_subject(&request.offer.beneficiary)?,
    );
    b.release(&request.offer)?;
    let hash = billing_offer_hash(&request.offer);
    let scoped = released_key(&request.offer);
    if let Some(old) = RELEASED.with_borrow(|t| {
        t.load(scoped.as_slice())
            .or_else(|| t.load(request.offer.operation_id.as_slice()))
    }) {
        ensure(old == hash, Error::IdempotencyConflict)?;
    }
    RELEASED.with_borrow_mut(|t| t.put(scoped.as_slice(), &hash));
    save(&request.offer, &b);
    Ok(())
}

#[ic_cdk::update]
fn release_product_billing(request: ProductAuthorizationRequest) -> Result<()> {
    ensure(
        ic_cdk::api::msg_caller()
            == service(
                ic_cdk::api::canister_self(),
                settlement(&request.account_approval)?,
            ),
        Error::Forbidden,
    )?;
    release_local(&request)
}

pub(crate) async fn apply_decision_local(
    home: Principal,
    decision: ProductDecision,
    at: u64,
) -> Result<ProductReceipt> {
    if let Some(old) = receipt(decision.decision_id) {
        ensure(
            old.decision_hash == product_decision_hash(&decision),
            Error::IdempotencyConflict,
        )?;
        return Ok(old);
    }
    let begun = api::get_subject(&decision.offer.beneficiary).and_then(|s| {
        let mut b = book(&decision.offer, &s);
        b.begin_apply(&decision, at)?;
        save(&decision.offer, &b);
        Ok(b.reservation.expect("reserved").request)
    });
    let request = match begun {
        Ok(request) => request,
        Err(_) => return Ok(reject(&decision, ProductRejection::Expired, at)),
    };
    let source = match &decision.source {
        SettlementSource::Cash {
            order_id,
            ledger,
            block_index,
            amount_atomic,
        } => Ok(SubscriptionSource::Cash {
            order_id: *order_id,
            ledger: *ledger,
            block_index: *block_index,
            amount_atomic: *amount_atomic,
        }),
        SettlementSource::Panda {
            claim_id,
            quote_hash,
            committed_until_ms,
            lease_until_ms,
        } => {
            let view: Result<PandaClaimView> = call(
                store::config(|c| c.membership_canister),
                "get_panda_claim_for_product",
                (*claim_id,),
            )
            .await?;
            // Only a transport failure leaves the decision unknown; a definite
            // membership application error turns into a durable rejection so the
            // book's reservation is never wedged permanently.
            match view {
                Ok(v) => ensure(
                    v.claim_id == *claim_id
                        && v.terms.offer == decision.offer
                        && v.terms.home_membership == store::config(|c| c.membership_canister)
                        && panda_quote_hash(&v.terms.quote) == *quote_hash
                        && v.terms.quote.committed_until_ms == *committed_until_ms
                        && v.valid_until_ms >= *lease_until_ms
                        && v.eligibility == Eligibility::Eligible
                        && panda_application_hash(&v.terms)
                            == request.account_approval.action_digest,
                    Error::IntegrityFailed,
                )
                .map(|()| SubscriptionSource::PandaClaim {
                    claim_id: *claim_id,
                    quote: v.terms.quote,
                }),
                Err(e @ (Error::Unavailable(_) | Error::ExecutionUnknown)) => return Err(e),
                Err(e) => Err(e),
            }
        }
    };
    let active: Result<()> = call(
        decision.offer.beneficiary.authority_canister,
        "verify_product_account",
        (
            decision.offer.app_id.clone(),
            decision.offer.beneficiary.clone(),
        ),
    )
    .await?;
    let at = now();
    if let Some(old) = receipt(decision.decision_id) {
        ensure(
            old.decision_hash == product_decision_hash(&decision),
            Error::IdempotencyConflict,
        )?;
        return Ok(old);
    }
    let result = active
        .map_err(|_| Error::Forbidden)
        .and(source)
        .and_then(|source| deliver(home, &decision, source, at));
    Ok(match result {
        Ok(r) => r,
        Err(e) => reject(&decision, rejection(&e), at),
    })
}

/// Only a failed call to an authority leaves the decision unknown. Every other failure
/// is a durable rejection, so the settlement service can refund without waiting.
#[ic_cdk::update]
async fn apply_product_decision(decision: ProductDecision) -> Result<ProductReceipt> {
    let method = match decision.source {
        SettlementSource::Cash { .. } => SettlementMethod::Cash,
        SettlementSource::Panda { .. } => SettlementMethod::Panda,
    };
    let home = ic_cdk::api::canister_self();
    ensure(
        ic_cdk::api::msg_caller() == service(home, method),
        Error::Forbidden,
    )?;
    apply_decision_local(home, decision, now()).await
}

/// Build the contract, resources and receipt, then commit them together.
fn deliver(
    home: Principal,
    decision: &ProductDecision,
    source: SubscriptionSource,
    at: u64,
) -> Result<ProductReceipt> {
    let offer = &decision.offer;
    let mut s = api::get_subject(&offer.beneficiary)?;
    let mut b = book(offer, &s);
    retire_upgraded(&mut b, offer);
    let (contract, r) = b.apply(decision, source, at)?;
    let catalog = store::catalog(offer.issued_at_ms);
    let plan = match Sku::parse(&offer.sku)? {
        Sku::Storage(id) => {
            let item = storage_product(&catalog, id)?;
            let SubscriptionSource::Cash { order_id, .. } = contract.source else {
                return Err(Error::Forbidden);
            };
            model::add_storage(
                &mut s,
                StorageAddon {
                    contract_id: contract.contract_id,
                    order_id,
                    storage_bytes: item.storage_bytes,
                    starts_at_ms: contract.offer.starts_at_ms.max(at),
                    expires_at_ms: contract.offer.expires_at_ms,
                    last_issued_until_ms: 0,
                },
                at,
            )?;
            None
        }
        Sku::Upgrade(id) => {
            let old = s
                .contracts
                .iter_mut()
                .rev()
                .find(|c| c.starts_at_ms <= at && at < model::end(c) && c.source.priority() == 2)
                .ok_or(Error::NotFound)?;
            ensure(
                matches!(old.source, ContractSource::Cash { .. }),
                Error::Forbidden,
            )?;
            old.terminated_at_ms = Some(at);
            // The upgrade keeps the annual anchor, so later prorations use the full term.
            Some((id, old.term_starts_at_ms))
        }
        Sku::Plan(id) => Some((id, contract.offer.starts_at_ms)),
    };
    if let Some((id, term_starts_at_ms)) = plan {
        model::push_contract(
            &mut s,
            MembershipContract {
                term_starts_at_ms,
                resource_pauses: vec![],
                contract_id: contract.contract_id,
                plan: model::plan(&catalog, &id)?,
                source: match &contract.source {
                    SubscriptionSource::Cash { order_id, .. } => ContractSource::Cash {
                        order_id: *order_id,
                    },
                    SubscriptionSource::PandaClaim { claim_id, .. } => ContractSource::Sns {
                        claim_id: *claim_id,
                    },
                    _ => return Err(Error::UnsupportedProtocol),
                },
                starts_at_ms: contract.offer.starts_at_ms.max(at),
                expires_at_ms: contract.offer.expires_at_ms,
                terminated_at_ms: None,
                eligibility: Eligibility::Eligible,
                observed_at_ms: at,
                qualified_until_ms: contract.lease_until_ms,
            },
            at,
        )?;
    }
    s.business_revision = b.business_revision;
    // Complete the fallible projection before writing the contract and receipt.
    model::project(
        home,
        &mut s,
        &store::catalog(at),
        at,
        store::next_catalog_at(at),
    )?;
    if matches!(decision.source, SettlementSource::Cash { .. }) {
        DELIVERED.with_borrow_mut(|t| t.put(contract.contract_id.as_slice(), decision));
    }
    crate::promo::observe_purchase(&mut s, at);
    store::save(&s);
    save(offer, &b);
    put_receipt(&r);
    Ok(r)
}

pub(crate) fn get_decision_local(id: Hash) -> Option<ProductReceipt> {
    receipt(id)
}

#[ic_cdk::update]
fn get_product_decision(id: Hash) -> Result<Option<ProductReceipt>> {
    ensure(
        [
            ic_cdk::api::canister_self(),
            store::config(|c| c.membership_canister),
        ]
        .contains(&ic_cdk::api::msg_caller()),
        Error::Forbidden,
    )?;
    Ok(receipt(id))
}

pub(crate) fn cancel_cash_local(
    home: Principal,
    order_id: Hash,
    contract_id: Hash,
    decision_hash: Hash,
    at: u64,
) -> Result<CashCancellationReceipt> {
    if let Some(old) = CANCELLATIONS.with_borrow(|t| t.load(order_id.as_slice())) {
        ensure(
            old.contract_id == contract_id && old.decision_hash == decision_hash,
            Error::IdempotencyConflict,
        )?;
        return Ok(old);
    }
    let decision = DELIVERED
        .with_borrow(|t| t.load(contract_id.as_slice()))
        .ok_or(Error::NotFound)?;
    ensure(
        product_decision_hash(&decision) == decision_hash,
        Error::IntegrityFailed,
    )?;
    let mut s = store::load(&decision.offer.beneficiary)?;
    let mut b = book(&decision.offer, &s);
    // A first cash purchase may be refunded early: its rights stop once the
    // resource lease it already supports runs out.
    let refund_from = model::refund_window(&s, at)
        .filter(|w| w.contract_id == contract_id)
        .map(|_| {
            s.view
                .as_ref()
                .filter(|v| v.lease_source_contract_ids.contains(&contract_id))
                .map_or(at, |v| v.valid_until_ms.max(at))
        });
    let result = b.cancel_cash(order_id, contract_id, decision_hash, at, refund_from)?;
    if result.cancelled {
        match refund_from {
            Some(_) => {
                let c = s
                    .contracts
                    .iter_mut()
                    .find(|c| c.contract_id == contract_id)
                    .ok_or(Error::IntegrityFailed)?;
                c.terminated_at_ms = Some(result.cancelled_at_ms);
            }
            None => {
                s.contracts.retain(|c| c.contract_id != contract_id);
                s.addons.retain(|c| c.contract_id != contract_id);
            }
        }
        s.business_revision = b.business_revision;
        model::project(
            home,
            &mut s,
            &store::catalog(at),
            at,
            store::next_catalog_at(at),
        )?;
        store::save(&s);
    }
    save(&decision.offer, &b);
    CANCELLATIONS.with_borrow_mut(|t| t.put(order_id.as_slice(), &result));
    DELIVERED.with_borrow_mut(|t| t.delete(contract_id.as_slice()));
    Ok(result)
}

#[ic_cdk::update]
fn cancel_cash_contract(
    order_id: Hash,
    contract_id: Hash,
    decision_hash: Hash,
) -> Result<CashCancellationReceipt> {
    let home = ic_cdk::api::canister_self();
    ensure(ic_cdk::api::msg_caller() == home, Error::Forbidden)?;
    cancel_cash_local(home, order_id, contract_id, decision_hash, now())
}

pub(crate) fn get_cancellation_local(id: Hash) -> Option<CashCancellationReceipt> {
    CANCELLATIONS.with_borrow(|t| t.load(id.as_slice()))
}

#[ic_cdk::update]
fn get_cash_cancellation(id: Hash) -> Result<Option<CashCancellationReceipt>> {
    ensure(
        ic_cdk::api::msg_caller() == ic_cdk::api::canister_self(),
        Error::Forbidden,
    )?;
    Ok(CANCELLATIONS.with_borrow(|t| t.load(id.as_slice())))
}

/// Qualification updates never change a business CAS revision or revive terminated rights.
/// Returns the updated subject without writing `SUBJECTS` yet when the caller will project it.
pub(crate) fn observe(s: &mut Subject, view: &PandaClaimLease, at: u64) -> Result<()> {
    let key = base_key(&s.beneficiary);
    let mut b = BOOKS
        .with_borrow(|t| t.load(key.as_slice()))
        .ok_or(Error::NotFound)?;
    let generic = b
        .contracts
        .iter_mut()
        .find(|c| {
            matches!(c.source, SubscriptionSource::PandaClaim { claim_id, .. } if claim_id == view.claim_id)
        })
        .ok_or(Error::NotFound)?;
    if matches!(view.status, PandaClaimStatus::Terminated) {
        generic.status = SubscriptionStatus::Terminated;
        generic.lease_until_ms = at;
    } else if view.status == PandaClaimStatus::Released {
        generic.status = SubscriptionStatus::Expired;
        generic.lease_until_ms = generic.offer.expires_at_ms;
    } else {
        observe_contract(
            generic,
            view.eligibility.clone(),
            view.observed_at_ms,
            view.valid_until_ms,
            at,
        )?;
    }
    let idx = s
        .contracts
        .iter()
        .position(|c| c.contract_id == generic.contract_id)
        .ok_or(Error::NotFound)?;
    if matches!(
        generic.status,
        SubscriptionStatus::Terminated | SubscriptionStatus::Expired
    ) {
        s.contracts[idx].terminated_at_ms.get_or_insert(at);
    }
    model::set_eligibility(s, idx, view.eligibility.clone(), at)?;
    let native = &mut s.contracts[idx];
    native.observed_at_ms = view.observed_at_ms;
    native.qualified_until_ms = generic.lease_until_ms;
    BOOKS.with_borrow_mut(|t| t.put(key.as_slice(), &b));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switched_cash_term_no_longer_blocks_future_checkout() {
        use crate::checkout_model::fixture;
        let decision = fixture::cash_decision();
        let at = decision.offer.starts_at_ms;
        let cash = contract(&decision, fixture::cash_source(&decision), 10, at).unwrap();
        let owner = &decision.offer.beneficiary;
        let mut book = ProductBook::new(owner.clone(), cash.business_revision);
        let id = cash.contract_id;
        book.contracts.push(cash);
        let key = base_key(owner);
        BOOKS.with_borrow_mut(|t| t.put(key.as_slice(), &book));
        let current =
            || BOOKS.with_borrow(|t| t.load(key.as_slice()).unwrap().current(at).cloned());
        assert!(current().is_some());
        end_switched_term(owner, id);
        assert!(current().is_none());
    }

    #[test]
    fn archive_only_removes_release_markers_for_its_exact_offer() {
        use crate::checkout_model::{Order, fixture};
        let order = Order::new(fixture::base::principal(8), fixture::open());
        let offer = &order.quote.offer;
        let this = billing_offer_hash(offer);
        let other = Hash::new([77; 32]);
        let scoped = released_key(offer);
        RELEASED.with_borrow_mut(|t| {
            t.put(offer.operation_id.as_slice(), &other);
            t.put(scoped.as_slice(), &this);
        });
        // External adapter orders do not prune local adapter release markers.
        prune_archived_order(
            fixture::base::principal(99),
            &order,
            offer.accept_by_ms + APPLICATION_TTL_MS,
        );
        assert_eq!(
            RELEASED.with_borrow(|t| t.load(scoped.as_slice())),
            Some(this)
        );
        prune_archived_order(
            order.quote.product.adapter,
            &order,
            offer.accept_by_ms + APPLICATION_TTL_MS,
        );
        RELEASED.with_borrow(|t| {
            assert_eq!(t.load(offer.operation_id.as_slice()), Some(other));
            assert_eq!(t.load(scoped.as_slice()), None);
        });
    }

    #[test]
    fn archive_releases_unused_local_reservation_without_stale_markers() {
        use crate::checkout_model::{Order, fixture};
        let home = fixture::base::principal(8);
        let mut order = Order::new(home, fixture::open());
        let offer = order.quote.offer.clone();
        let auth = order.authorization.clone().unwrap();
        let key = topic(&offer);
        let after_deadline = release_marker_deadline(&offer);

        // External adapter orders stay untouched.
        assert!(!release_local_for_archive(home, &order, after_deadline));

        // Local adapter with no `BOOKS` row succeeds without creating an empty row or expired marker.
        order.quote.product.adapter = home;
        assert!(release_local_for_archive(home, &order, after_deadline));
        assert!(BOOKS.with_borrow(|t| t.load(key.as_slice())).is_none());
        assert!(
            RELEASED
                .with_borrow(|t| t.load(released_key(&offer).as_slice()))
                .is_none()
        );

        // An unused reservation is cleared; an in-flight decision prevents release.
        let mut b = ProductBook::new(offer.beneficiary.clone(), 0);
        b.reservation = Some(dmsg_protocol::product_book::Reservation {
            request: auth.clone(),
            until_ms: offer.accept_by_ms,
            decision_id: Some(Hash::new([3; 32])),
        });
        save(&offer, &b);
        assert!(!release_local_for_archive(home, &order, after_deadline));
        assert!(
            BOOKS
                .with_borrow(|t| t.load(key.as_slice()))
                .unwrap()
                .reservation
                .is_some()
        );

        b.reservation.as_mut().unwrap().decision_id = None;
        save(&offer, &b);
        assert!(release_local_for_archive(home, &order, after_deadline));
        assert!(
            BOOKS
                .with_borrow(|t| t.load(key.as_slice()))
                .unwrap()
                .reservation
                .is_none()
        );
        assert!(
            RELEASED
                .with_borrow(|t| t.load(released_key(&offer).as_slice()))
                .is_none()
        );
    }

    #[test]
    fn skus_select_one_product_kind() {
        assert!(matches!(Sku::parse("plus"), Ok(Sku::Plan(PlanId::Plus))));
        assert!(matches!(
            Sku::parse("upgrade-max"),
            Ok(Sku::Upgrade(PlanId::Max))
        ));
        let id = hex(Hash::new([120; 32]));
        assert!(matches!(Sku::parse(&id), Ok(Sku::Storage(s)) if s == id));
        assert!(Sku::parse("free").is_err());
        assert!(Sku::parse("upgrade-free").is_err());
    }

    #[test]
    fn prorations_use_the_full_annual_term() {
        let start = 1_000;
        let end = start + 365 * DAY;
        assert_eq!(prorate(4000, start, end, start).unwrap(), 40_000_000);
        // One month before the end of the original term, the whole-year anchor keeps
        // a second upgrade to about one twelfth of the annual difference.
        let late = end - 365 * DAY / 12;
        assert_eq!(prorate(15_000, start, end, late).unwrap(), 12_500_000);
        assert_eq!(prorate(100, start, end, end - 1).unwrap(), 1);
    }
}
