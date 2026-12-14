//! dMsg resource catalog and bounded leases. Money and PANDA delivery use the v2 adapters.
use crate::{
    model::{self, Subject},
    store::*,
};
use candid::Principal;
use dmsg_protocol::{billing::*, *};
use dmsg_runtime::admin::{self, Validation, hex, validation};
use dmsg_runtime::storage::MapExt;
use dmsg_types::integration_membership::{PandaClaimLease, PandaClaimView};
use dmsg_types::{billing::*, integration::LEASE_RENEW_WINDOW_MS, membership::*, *};

pub(crate) fn now() -> u64 {
    nanos_to_millis(ic_cdk::api::time())
}

pub(crate) fn valid_subject(b: &Beneficiary) -> Result<()> {
    beneficiary_account(b)?;
    ensure(
        config(|c| c.user_homes.contains(&b.authority_canister)),
        Error::Forbidden,
    )
}

pub(crate) fn get_subject(b: &Beneficiary) -> Result<Subject> {
    valid_subject(b)?;
    match load(b) {
        Ok(s) => Ok(s),
        Err(Error::NotFound) => {
            ensure(
                SUBJECTS.with_borrow(|t| t.len()) < config(|c| c.limits.max_subjects),
                Error::QuotaExceeded,
            )?;
            Ok(Subject::new(b.clone()))
        }
        Err(e) => Err(e),
    }
}

fn publish(canister_id: Principal, s: &mut Subject, at: u64) -> Result<EntitlementView> {
    let v = with_catalog(at, |cat| {
        model::project(canister_id, s, cat, at, next_catalog_at(at))
    })?;
    save(s);
    Ok(v)
}

/// Reproject only when the emitted view materially changes or extends `valid_until_ms`.
/// Prevents unthrottled `SUBJECTS` and `CERT` rewrites on `Unverifiable`/`Suspended`
/// subjects (`valid_until_ms == at`) and within the last 10 minutes before a fixed boundary.
fn publish_if_changed(canister_id: Principal, s: &mut Subject, at: u64) -> Result<EntitlementView> {
    if let Some(old) = s.view.clone() {
        let mut candidate = s.clone();
        let next = with_catalog(at, |cat| {
            model::project(canister_id, &mut candidate, cat, at, next_catalog_at(at))
        })?;
        let unchanged = old.business_revision == next.business_revision
            && old.active_contract_id == next.active_contract_id
            && old.plan_snapshot == next.plan_snapshot
            && old.addons == next.addons
            && old.effective_limits == next.effective_limits
            && old.next_limit_change_at_ms == next.next_limit_change_at_ms
            && old.lease_source_contract_ids == next.lease_source_contract_ids
            && old.source_status == next.source_status
            && old.eligibility_status == next.eligibility_status
            && old.observed_at_ms == next.observed_at_ms
            && old.service_terminated_at_ms == next.service_terminated_at_ms
            && same_catalog(old.issued_at_ms, at)
            && (next.valid_until_ms <= old.valid_until_ms
                || (old.source_status == SourceStatus::Unverifiable && next.valid_until_ms == at)
                || (old.source_status == SourceStatus::Suspended && next.valid_until_ms == at));
        if unchanged {
            return Ok(old);
        }
        *s = candidate;
        save(s);
        return Ok(next);
    }
    publish(canister_id, s, at)
}

/// Reproject catalog changes using the qualification already recorded. This
/// advances the lease revision without extending an unverified PANDA lease.
fn current_projection(canister_id: Principal, s: &mut Subject, at: u64) -> Result<EntitlementView> {
    if let Some(v) = &s.view
        && v.business_revision == s.business_revision
        && same_catalog(v.issued_at_ms, at)
        && next_catalog_at(at).is_none_or(|next| v.valid_until_ms <= next)
    {
        return Ok(v.clone());
    }
    publish(canister_id, s, at)
}

/// Refuse ingress before consensus execution when caller, method, or payload size
/// would unconditionally fail. Inter-canister calls bypass this hook and remain
/// guarded inside each update entry.
#[ic_cdk::inspect_message]
fn inspect_message() {
    use dmsg_types::integration_billing::{CashBlock, CashTransferStatus, OpenCheckout};
    const MAX_ADMIN_ARG: usize = 64 * 1024;
    const MAX_OPEN_ARG: usize = MAX_PAYLOAD + 8 * 1024;
    let caller = ic_cdk::api::msg_caller();
    let home = ic_cdk::api::canister_self();
    let args = ic_cdk::api::msg_arg_data();
    let method = ic_cdk::api::msg_method_name();
    let is_admin = || check_admin(caller).is_ok();
    let allowed = match method.as_str() {
        "admin_set_limits"
        | "admin_add_user_home"
        | "set_admission_pause"
        | "set_settlement_price_authority"
        | "clear_settlement_price_authority" => args.len() <= 512 && is_admin(),
        "verify_settlement_asset"
        | "register_settlement_asset"
        | "schedule_policy"
        | "register_integration_app"
        | "register_integration_product"
        | "set_app_store_config"
        | "set_google_play_config"
        | "set_stripe_config"
        | "set_promo_config" => args.len() <= MAX_ADMIN_ARG && is_admin(),
        "publish_settlement_price" => {
            args.len() <= 512
                && (crate::checkout_store::price_authority() == Some(caller) || is_admin())
        }
        "apply_app_store_transaction" => {
            args.len() <= 8 * 1024 && crate::app_store::is_verifier(caller)
        }
        "apply_app_store_transactions_batch" => {
            args.len() <= 192 * 1024 && crate::app_store::is_verifier(caller)
        }
        "apply_google_play_transaction" => {
            args.len() <= 8 * 1024 && crate::google_play::is_verifier(caller)
        }
        "apply_google_play_transactions_batch" => {
            args.len() <= 192 * 1024 && crate::google_play::is_verifier(caller)
        }
        "apply_stripe_transaction" => args.len() <= 8 * 1024 && crate::stripe::is_verifier(caller),
        "apply_stripe_transactions_batch" => {
            args.len() <= 192 * 1024 && crate::stripe::is_verifier(caller)
        }
        "apply_promo_grant" | "check_guest_pass_issuer" => {
            args.len() <= 4 * 1024 && crate::promo::is_authorized(caller, false)
        }
        "get_promo_receipt" | "revoke_promo_grant" => {
            args.len() <= 256 && crate::promo::is_authorized(caller, true)
        }
        // Strictly inter-canister endpoints (matching canister principal permits PocketIC tests
        // while rejecting all human-signed ingress on mainnet).
        "get_execution_entitlement" => {
            args.len() <= 1024 && config(|c| c.user_homes.contains(&caller))
        }
        "verify_billing_offer"
        | "reserve_product_billing"
        | "release_product_billing"
        | "apply_product_decision"
        | "get_product_decision" => {
            args.len() <= MAX_OPEN_ARG
                && (caller == home || caller == config(|c| c.membership_canister))
        }
        "cancel_cash_contract" | "get_cash_cancellation" => args.len() <= 512 && caller == home,
        "get_checkout_for_product" => {
            args.len() <= 256
                && candid::decode_one::<Hash>(&args).is_ok_and(|id| {
                    crate::checkout_store::order(id)
                        .is_ok_and(|o| o.quote.product.adapter == caller)
                })
        }
        "read_integration_configuration" => args.len() <= 512 && authenticated(caller).is_ok(),
        "open_checkout" => {
            args.len() <= MAX_OPEN_ARG
                && authenticated(caller).is_ok()
                && candid::decode_one::<OpenCheckout>(&args).is_ok_and(|input| {
                    caller == input.quote.cash.payer.owner
                        || crate::checkout_store::order(dmsg_protocol::commerce_v2::checkout_id(
                            home,
                            &input.quote.offer,
                        ))
                        .is_ok_and(|o| crate::checkout_store::read_access(&o, caller).is_ok())
                })
        }
        "cancel_checkout" => {
            args.len() <= 256
                && authenticated(caller).is_ok()
                && candid::decode_one::<Hash>(&args).is_ok_and(|id| {
                    crate::checkout_store::order(id)
                        .is_ok_and(|o| o.quote.cash.payer.owner == caller)
                })
        }
        "claim_checkout_refund" => {
            args.len() <= 4 * 1024
                && authenticated(caller).is_ok()
                && candid::decode_args::<(Hash, Principal, Vec<u128>, Hash)>(&args).is_ok_and(
                    |(id, _, blocks, _)| {
                        !blocks.is_empty()
                            && blocks.len() <= 32
                            && crate::checkout_store::has_order(id)
                    },
                )
        }
        "revise_checkout_transfer_fee" => {
            args.len() <= 256
                && authenticated(caller).is_ok()
                && candid::decode_args::<(Hash, u128)>(&args).is_ok_and(|(id, _)| {
                    crate::checkout_store::transfer(id).is_ok_and(|t| {
                        t.view.to.owner == caller
                            && !matches!(
                                t.view.status,
                                CashTransferStatus::Succeeded | CashTransferStatus::Superseded
                            )
                    })
                })
        }
        "check_checkout_funding" => {
            args.len() <= 512
                && authenticated(caller).is_ok()
                && candid::decode_args::<(Hash, CashBlock)>(&args)
                    .is_ok_and(|(id, _)| crate::checkout_store::has_order(id))
        }
        "reconcile_checkout" | "claim_checkout_fee_reserve" => {
            args.len() <= 256
                && candid::decode_one::<Hash>(&args).is_ok_and(crate::checkout_store::has_order)
        }
        "process_checkout_transfer" => {
            args.len() <= 256
                && candid::decode_one::<Hash>(&args).is_ok_and(crate::checkout_store::has_transfer)
        }
        "reconcile_checkout_transfer" => {
            args.len() <= 512
                && candid::decode_args::<(Hash, CashBlock)>(&args)
                    .is_ok_and(|(id, _)| crate::checkout_store::has_transfer(id))
        }
        "prepare_account_subscription" => args.len() <= 2 * 1024,
        "quote_checkout" => args.len() <= 8 * 1024,
        // Keep anonymous calls accepted while Core workers use an anonymous agent.
        "refresh_entitlement" => args.len() <= 1024,
        "refresh_catalog" | "sweep_checkout_history" => args.len() <= 64,
        _ => false,
    };
    if allowed {
        ic_cdk::api::accept_message();
    }
}

#[ic_cdk::init]
fn init(args: CommerceInit) {
    let at = now();
    for p in [args.governance, args.membership_canister] {
        authenticated(p).expect("configuration");
    }
    assert!(!args.user_homes.is_empty(), "user homes");
    for (index, home) in args.user_homes.iter().enumerate() {
        assert!(
            check_user_home(&args.user_homes[..index], *home).expect("user home"),
            "duplicate user home"
        );
    }
    check_limits(&args.limits).expect("limits");
    model::validate_catalog(&args.catalog).expect("catalog");
    assert!(args.catalog.effective_at_ms <= at);
    save_catalog(&args.catalog);
    set_config(Config::new(args));
    persist_config();
    publish_certification(at);
    crate::settlement::start(at);
}

#[ic_cdk::pre_upgrade]
fn pre_upgrade() {
    persist_config_at(now());
}

#[ic_cdk::post_upgrade]
fn post_upgrade() {
    let started = ic_cdk::api::performance_counter(0);
    let at = now();
    // Decoding the configuration rejects another stable schema before any call runs.
    config(|_| ());
    load_catalogs();
    resume_cert_migration();
    crate::registrations::reload_caches();
    crate::checkout_store::reload_caches();
    publish_certification(at);
    crate::settlement::start(at);
    ic_cdk::println!(
        "commerce_upgrade subjects={} instructions={}",
        SUBJECTS.with_borrow(|t| t.len()),
        ic_cdk::api::performance_counter(0) - started,
    );
}

/// Replace the admission limits. Accepted subjects, orders and recovery are unaffected.
#[ic_cdk::update]
fn admin_set_limits(limits: CommerceLimits) -> Result<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    check_limits(&limits)?;
    set_limits(limits, now());
    Ok(())
}

#[ic_cdk::query]
fn validate_admin_set_limits(limits: CommerceLimits) -> Validation {
    validation(check_limits(&limits).map(|()| {
        format!(
            "Set commerce limits: {} subjects, {} hot and {} total orders, {} orders per day, {} funding/product/transfer calls ({} per caller), {} authorizations and {} PANDA refreshes per minute (currently {:?}).{}",
            limits.max_subjects,
            limits.max_hot_orders,
            limits.max_orders,
            limits.daily_orders,
            limits.calls_per_minute,
            limits.calls_per_caller,
            limits.authorizations_per_minute,
            limits.refreshes_per_minute,
            config(|c| c.limits.clone()),
            admin::unchanged(config(|c| c.limits != limits), "Already set"),
        )
    }))
}

#[ic_cdk::query]
fn get_commerce_limits() -> CommerceLimits {
    config(|c| c.limits.clone())
}

/// Record counts against the limits, with the stable size and cycle balance.
#[ic_cdk::query]
fn commerce_stats() -> CommerceStats {
    crate::checkout_store::stats(
        SUBJECTS.with_borrow(|t| t.len()),
        CERT.with_borrow(|c| c.len()),
    )
}

/// Append a user home. Its `dmsg_user` must name this canister as
/// `commerce_canister`; product registrations list it separately.
#[ic_cdk::update]
fn admin_add_user_home(home: Principal) -> Result<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    if config(|c| check_user_home(&c.user_homes, home))? {
        add_user_home(home, now());
    }
    Ok(())
}

#[ic_cdk::query]
fn validate_admin_add_user_home(home: Principal) -> Validation {
    validation(
        config(|c| check_user_home(&c.user_homes, home)).map(|fresh| {
            format!(
                "Add user home {home} as an account beneficiary authority.{}",
                admin::unchanged(fresh, "Already listed"),
            )
        }),
    )
}

fn check_policy(mut c: Catalog, at: u64) -> Result<Catalog> {
    model::validate_catalog(&c)?;
    let old = latest_catalog();
    if c.effective_at_ms == 0 {
        ensure_valid(old.effective_at_ms < at, "pending catalog")?;
        ensure_valid(
            c.terms_digest == old.terms_digest && c.storage_products == old.storage_products,
            "immediate increase preserves terms and storage products",
        )?;
        let mut increased = false;
        for previous in &old.plans {
            let next = model::plan(&c, &previous.plan_id)?;
            ensure_valid(
                next.price_cents == previous.price_cents
                    && next.terms_version == previous.terms_version
                    && next.weights == previous.weights
                    && next.limits.storage_bytes >= previous.limits.storage_bytes
                    && next.limits.active_channels >= previous.limits.active_channels
                    && next.limits.monthly_execution_units
                        >= previous.limits.monthly_execution_units,
                "immediate policy must only increase limits",
            )?;
            increased |= next.limits != previous.limits;
        }
        ensure_valid(increased, "unchanged limits")?;
        c.effective_at_ms = at;
    } else {
        ensure_valid(
            c.effective_at_ms >= at.saturating_add(7 * DAY),
            "catalog notice",
        )?;
    }
    ensure_valid(
        c.effective_at_ms > old.effective_at_ms && c.version > old.version,
        "catalog notice",
    )?;
    ensure(
        CATALOGS.with_borrow(|t| t.len()) < 256,
        Error::QuotaExceeded,
    )?;
    // A single month must never mix algorithm weight denominations.
    ensure_valid(
        c.plans[0].weights == old.plans[0].weights
            || month_bounds(month_utc(c.effective_at_ms)?)?.0 == c.effective_at_ms,
        "weight change at UTC month boundary",
    )?;
    Ok(c)
}

/// Announce a catalog at least 7 days ahead. With effective_at_ms = 0,
/// apply a limits-only increase now, preserving prices, terms and weights.
#[ic_cdk::update]
fn schedule_policy(c: Catalog) -> Result<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    let at = now();
    let c = check_policy(c, at)?;
    save_catalog(&c);
    publish_certification(at);
    Ok(())
}

#[ic_cdk::query]
fn validate_schedule_policy(c: Catalog) -> Validation {
    validation(check_policy(c, now()).map(|c| {
        let plans: Vec<String> = c
            .plans
            .iter()
            .map(|p| format!("{:?} {} cents", p.plan_id, p.price_cents))
            .collect();
        format!(
            "Schedule catalog version {} effective at {} ms: plans [{}], {} storage products, terms digest {}.",
            c.version,
            c.effective_at_ms,
            plans.join(", "),
            c.storage_products.len(),
            hex(c.terms_digest.as_slice()),
        )
    }))
}

#[ic_cdk::update]
fn refresh_catalog() -> Catalog {
    let at = now();
    certify_catalog(at);
    catalog(at)
}

#[ic_cdk::query]
fn get_catalog() -> Result<CertifiedBatch> {
    CERT.with_borrow(|c| {
        c.batch(
            ic_cdk::api::canister_self(),
            vec![catalog_key().to_vec()],
            |_| certified_catalog(),
        )
    })
}

#[ic_cdk::query]
fn list_catalogs(after_version: Option<u64>) -> Vec<Catalog> {
    list_cached_catalogs(after_version, 64)
}

/// Pause or resume new admissions; reconciliation, refunds, store status refreshes,
/// PANDA lease refreshes, and expiry continue.
#[ic_cdk::update]
fn set_admission_pause(paused: bool) -> Result<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    set_paused(paused, now());
    Ok(())
}

#[ic_cdk::query]
fn validate_set_admission_pause(paused: bool) -> Validation {
    let action = if paused { "Pause" } else { "Resume" };
    Ok(format!(
        "{action} new cash checkouts.{}",
        admin::unchanged(config(|c| c.paused != paused), "Already set"),
    ))
}

// Commerce can be upgraded first while its pinned membership still serves schema 4.
async fn refresh_claim_lease(membership: Principal, id: Hash) -> Result<Result<PandaClaimLease>> {
    use ic_cdk::call::{Call, CallFailed, RejectCode};

    const METHOD: &str = "refresh_panda_claim_lease";
    match Call::bounded_wait(membership, METHOD).with_arg(id).await {
        Ok(reply) => reply.candid().map_err(|_| Error::ExecutionUnknown),
        Err(CallFailed::CallRejected(r))
            if r.reject_code() == Ok(RejectCode::CanisterError)
                && r.reject_message().starts_with(&format!(
                    "IC0536: Error from Canister {membership}: Canister has no update method '{METHOD}'."
                )) =>
        {
            let view: Result<PandaClaimView> =
                dmsg_runtime::call(membership, "refresh_panda_claim", (id,)).await?;
            Ok(view.map(Into::into))
        }
        Err(_) => Err(Error::ExecutionUnknown),
    }
}

async fn refresh_loaded(
    mut s: Subject,
    canister_id: Principal,
    caller: Principal,
    mut at: u64,
) -> Result<(Subject, EntitlementView, u64)> {
    if let Some(v) = &s.view
        && at.saturating_add(LEASE_RENEW_WINDOW_MS) < v.valid_until_ms
        && v.business_revision == s.business_revision
    {
        let view = current_projection(canister_id, &mut s, at)?;
        return Ok((s, view, at));
    }
    let source = s.active(at).and_then(|c| match c.source {
        ContractSource::Sns { claim_id } => Some((c.contract_id, claim_id)),
        _ => None,
    });
    if let Some((contract, id)) = source {
        let b = s.beneficiary.clone();
        let _call = crate::calls::CallGuard::entitlement(entitlement_key(&b))?;
        if at < s.retry_after_ms {
            let view = current_projection(canister_id, &mut s, at)?;
            return Ok((s, view, at));
        }
        reserve_call(at, CallBudget::Refresh(caller))?;
        let response = refresh_claim_lease(config(|c| c.membership_canister), id).await;
        at = now();
        s = load(&b)?;
        match response {
            Ok(Ok(lease))
                if lease.claim_id == id
                    && lease.beneficiary == b
                    && lease.home_membership == config(|c| c.membership_canister) =>
            {
                crate::product::observe(&mut s, &lease, at)?;
            }
            // Membership coalesced or rate-limited the check, or the call did
            // not complete: nothing was learned, so the previous qualification
            // lease stands until its original deadline.
            Ok(Err(
                Error::Pending
                | Error::QuotaExceeded
                | Error::Unavailable(_)
                | Error::ExecutionUnknown,
            ))
            | Err(_) => {
                s.retry_after_ms = at.saturating_add(MINUTE);
                save_subject(&s);
                let view = current_projection(canister_id, &mut s, at)?;
                return Ok((s, view, at));
            }
            Ok(_) => {
                s.retry_after_ms = at.saturating_add(MINUTE);
                let marked = s
                    .contracts
                    .iter()
                    .position(|c| c.contract_id == contract)
                    .map_or(Ok(()), |idx| {
                        model::set_eligibility(&mut s, idx, Eligibility::Unverifiable, at)
                    });
                if let Err(err) = marked {
                    save_subject(&s);
                    return Err(err);
                }
            }
        }
        let view = publish(canister_id, &mut s, at)?;
        return Ok((s, view, at));
    }
    let view = publish_if_changed(canister_id, &mut s, at)?;
    Ok((s, view, at))
}

#[ic_cdk::update]
async fn refresh_entitlement(b: Beneficiary) -> Result<EntitlementView> {
    valid_subject(&b)?;
    let at = now();
    certify_catalog(at);
    let s = load(&b)?;
    refresh_loaded(
        s,
        ic_cdk::api::canister_self(),
        ic_cdk::api::msg_caller(),
        at,
    )
    .await
    .map(|(_, view, _)| view)
}

#[ic_cdk::query]
fn get_entitlement_batch(subjects: Vec<Beneficiary>) -> Result<CertifiedBatch> {
    ensure(
        !subjects.is_empty() && subjects.len() <= MAX_BATCH,
        Error::QuotaExceeded,
    )?;
    for b in &subjects {
        valid_subject(b)?;
    }
    CERT.with_borrow(|c| {
        c.batch(
            ic_cdk::api::canister_self(),
            subjects
                .iter()
                .map(|b| entitlement_key(b).to_vec())
                .collect(),
            |key| {
                let view = SUBJECTS.with_borrow(|t| t.load(key))?.view?;
                Some(dmsg_protocol::canonical(&view))
            },
        )
    })
}

/// Original display interface. Google Play terms require get_membership_terms_v2;
/// return UnsupportedProtocol instead of changing the original source variant.
#[ic_cdk::query]
fn get_membership_terms(b: Beneficiary) -> Result<crate::terms_v1::MembershipTermsV1> {
    membership_terms(b)?.try_into()
}

/// A beneficiary's base contracts and storage add-ons for display, with the
/// refund window of its first cash purchase. An account that never bought
/// anything has none; its rights are the certified Free entitlement.
#[ic_cdk::query]
fn get_membership_terms_v2(b: Beneficiary) -> Result<crate::terms_v1::MembershipTermsV2> {
    membership_terms(b)?.try_into()
}

fn membership_terms(b: Beneficiary) -> Result<MembershipTerms> {
    valid_subject(&b)?;
    let at = now();
    let s = match load(&b) {
        Ok(s) => s,
        Err(Error::NotFound) => {
            return Ok(MembershipTerms {
                contracts: vec![],
                addons: vec![],
                refund: None,
            });
        }
        Err(e) => return Err(e),
    };
    Ok(MembershipTerms {
        refund: model::refund_window(&s, at),
        contracts: s.contracts,
        addons: s
            .addons
            .into_iter()
            .filter(|a| a.expires_at_ms > at)
            .collect(),
    })
}

#[ic_cdk::update]
async fn get_execution_entitlement(
    b: Beneficiary,
    month: u32,
    account_created_at_ms: u64,
) -> Result<ExecutionEntitlement> {
    let at = now();
    let caller = ic_cdk::api::msg_caller();
    ensure(
        caller == b.authority_canister && account_created_at_ms <= at && month == month_utc(at)?,
        Error::Forbidden,
    )?;
    valid_subject(&b)?;
    let home = ic_cdk::api::canister_self();
    let mut s = match load(&b) {
        Ok(s) => s,
        // An account that never bought anything keeps no commerce state.
        Err(Error::NotFound) => {
            return model::free(
                home,
                b,
                account_created_at_ms,
                &month_catalogs(month, at)?,
                at,
                next_catalog_at(at),
            );
        }
        Err(e) => return Err(e),
    };
    if let Some(created) = s.created_at_ms {
        ensure(created == account_created_at_ms, Error::IntegrityFailed)?;
    } else {
        s.created_at_ms = Some(account_created_at_ms);
        save_subject(&s);
    }
    let (s, view, at) = refresh_loaded(s, home, caller, at).await?;
    ensure(month_utc(at)? == month, Error::MembershipStale)?;
    let month = model::month(&s, &month_catalogs(month, at)?, month)?;
    Ok(ExecutionEntitlement { view, month })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkout_model::fixture;

    #[test]
    fn catalog_notice_requires_seven_days() {
        let at = fixture::base::NOW;
        let mut next = fixture::init().catalog;
        save_catalog(&next);
        next.version += 1;
        for plan in &mut next.plans {
            plan.catalog_version = next.version;
        }

        next.effective_at_ms = at + 7 * DAY - 1;
        assert_eq!(
            check_policy(next.clone(), at),
            Err(Error::InvalidInput("catalog notice".into()))
        );
        next.effective_at_ms += 1;
        assert_eq!(check_policy(next.clone(), at), Ok(next.clone()));
        next.effective_at_ms = at + 8 * DAY;
        assert_eq!(check_policy(next.clone(), at), Ok(next));
    }

    #[test]
    fn an_immediate_catalog_does_not_reuse_a_view_issued_at_the_same_timestamp() {
        let at = fixture::base::NOW;
        let mut c = fixture::init().catalog;
        save_catalog(&c);
        assert!(same_catalog(at, at));
        c.version += 1;
        c.effective_at_ms = at;
        save_catalog(&c);
        assert!(!same_catalog(at, at));
        assert!(!same_catalog(at - 1, at + 1));
        assert!(same_catalog(at + 1, at + 2));
    }

    #[test]
    fn immediate_policy_only_accepts_increases_without_repricing_or_pending_catalogs() {
        let at = fixture::base::NOW;
        let old = fixture::init().catalog;
        save_catalog(&old);
        let mut next = old.clone();
        next.version += 1;
        for plan in &mut next.plans {
            plan.catalog_version = next.version;
        }
        assert!(check_policy(next.clone(), at).is_err());
        next.plans[1].limits.active_channels += 10;
        next.plans[1].limits.monthly_execution_units += 10;
        let accepted = check_policy(next.clone(), at).unwrap();
        assert_eq!(accepted.effective_at_ms, at);

        let mut invalid = next.clone();
        invalid.plans[2].limits.active_channels -= 1;
        assert!(check_policy(invalid, at).is_err());
        let mut invalid = next.clone();
        invalid.plans[1].price_cents += 1;
        assert!(check_policy(invalid, at).is_err());
        let mut invalid = next.clone();
        invalid.plans[1].terms_version += 1;
        assert!(check_policy(invalid, at).is_err());
        let mut invalid = next.clone();
        invalid.terms_digest = Hash::new([7; 32]);
        assert!(check_policy(invalid, at).is_err());
        let mut invalid = next.clone();
        for plan in &mut invalid.plans {
            plan.weights.version += 1;
        }
        assert!(check_policy(invalid, at).is_err());
        let mut invalid = next.clone();
        invalid.storage_products.push(StorageProduct {
            product_id: Hash::new([1; 32]),
            storage_bytes: 100,
            price_cents: 100,
        });
        assert!(check_policy(invalid, at).is_err());

        let mut scheduled = next.clone();
        scheduled.effective_at_ms = at + 8 * DAY;
        save_catalog(&scheduled);
        next.version += 1;
        for plan in &mut next.plans {
            plan.catalog_version = next.version;
        }
        assert_eq!(
            check_policy(next, at),
            Err(Error::InvalidInput("pending catalog".into()))
        );
    }

    #[test]
    fn publish_if_changed_skips_redundant_writes_when_unverifiable_or_clamped() {
        let init = fixture::init();
        let cat = init.catalog.clone();
        set_config(Config::new(init));
        save_catalog(&cat);
        let home = fixture::base::principal(8);
        let at = fixture::base::NOW;
        let b = beneficiary(home, &AccountId([9; 12]));
        let mut s = Subject::new(b);
        s.business_revision = 1;
        s.contracts.push(MembershipContract {
            term_starts_at_ms: at - DAY,
            resource_pauses: vec![],
            contract_id: Hash::new([3; 32]),
            plan: model::plan(&cat, &PlanId::Plus).unwrap(),
            source: ContractSource::AppStore {
                transaction_id: Hash::new([3; 32]),
                environment: Some(dmsg_types::app_store::StoreEnvironment::Production),
            },
            starts_at_ms: at - DAY,
            expires_at_ms: at + 30 * DAY,
            terminated_at_ms: None,
            eligibility: Eligibility::Eligible,
            observed_at_ms: at - DAY,
            qualified_until_ms: at,
        });
        let first = publish_if_changed(home, &mut s, at).unwrap();
        assert_eq!(first.source_status, SourceStatus::Unverifiable);
        assert_eq!(first.lease_revision, 1);
        // Repeated refresh while still unverifiable does not bump lease_revision.
        let second = publish_if_changed(home, &mut s, at + 5_000).unwrap();
        assert_eq!(second.lease_revision, 1);
        assert_eq!(s.lease_revision, 1);
    }

    #[test]
    fn persist_config_strips_transient_per_caller_maps() {
        let init = fixture::init();
        set_config(Config::new(init));
        let at = fixture::base::NOW;
        reserve_call(at, CallBudget::Funds(fixture::base::principal(1))).unwrap();
        reserve_call(at, CallBudget::Authorization(fixture::base::principal(2))).unwrap();
        persist_config_at(at);
        // Still tracked in heap for the active minute.
        assert_eq!(config(|c| c.reads.callers.len()), 1);
        // Pruned when crossing into the next minute.
        persist_config_at(at + MINUTE);
        assert_eq!(config(|c| c.reads.calls), 0);
        assert!(config(|c| c.reads.callers.is_empty()));
    }
}
