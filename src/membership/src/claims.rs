//! Shared full-waiver application authorization, qualification, and product delivery.
use crate::{
    claim::{Claim, OBSERVATION_REUSE_MS, unverifiable_backoff_ms},
    rate, sns,
    stable_codec::FixedClaimHot,
    store::{
        self, CallBudget, actor_hot, begin_auth, begin_qualification, check_occupancy,
        clear_unused_authorization, ensure_promoted, expire_hot, insert_new_claim, live_claims,
        load, load_hot, load_lease, preflight_occupancy, save_hot_only, sweep_bounded,
        update_claim,
    },
};
use candid::{CandidType, Principal};
use dmsg_protocol::{commerce_v2::*, integration::*, *};
use dmsg_runtime::{CallFailure, call, call_classified};
use dmsg_types::{
    AccountId, CertifiedBatch, Environment, Error, Hash, MAX_PAYLOAD, MINUTE, Result as DmsgResult,
    ensure, ensure_valid, integration::*, integration_billing::*, integration_membership::*,
    membership::Eligibility, nanos_to_millis,
};
use std::{future::Future, marker::PhantomData, task::Poll};

/// Zero-dependency two-future join so `membership` avoids pulling the full `futures` crate.
pub(crate) async fn join2<F1, F2>(f1: F1, f2: F2) -> (F1::Output, F2::Output)
where
    F1: Future,
    F2: Future,
{
    let mut first = std::pin::pin!(f1);
    let mut second = std::pin::pin!(f2);
    let (mut a, mut b) = (None, None);
    std::future::poll_fn(|cx| {
        if a.is_none()
            && let Poll::Ready(value) = first.as_mut().poll(cx)
        {
            a = Some(value);
        }
        if b.is_none()
            && let Poll::Ready(value) = second.as_mut().poll(cx)
        {
            b = Some(value);
        }
        if a.is_some() && b.is_some() {
            Poll::Ready((a.take().unwrap(), b.take().unwrap()))
        } else {
            Poll::Pending
        }
    })
    .await
}

/// Marker return type for `manual_reply = true` queries that write pre-encoded
/// Candid bytes directly via `ic_cdk::api::msg_reply`, avoiding double serialization
/// while preserving the exact exported Candid return type `T`.
pub(crate) struct PreEncoded<T>(PhantomData<T>);

impl<T> PreEncoded<T> {
    fn reply_raw(bytes: &[u8]) -> Self {
        #[cfg(target_arch = "wasm32")]
        ic_cdk::api::msg_reply(bytes);
        #[cfg(not(target_arch = "wasm32"))]
        let _ = bytes;
        Self(PhantomData)
    }
}

impl<T: CandidType> CandidType for PreEncoded<T> {
    fn _ty() -> candid::types::Type {
        T::_ty()
    }

    fn idl_serialize<S>(&self, serializer: S) -> std::result::Result<(), S::Error>
    where
        S: candid::types::Serializer,
    {
        let _ = serializer;
        unreachable!("PreEncoded uses manual_reply")
    }
}

async fn registration(
    commerce: Principal,
    offer: &BillingOffer,
) -> DmsgResult<(AppRegistration, ProductRegistration)> {
    let result: DmsgResult<(AppRegistration, Option<ProductRegistration>)> = call(
        commerce,
        "read_integration_configuration",
        (offer.app_id.clone(), Some(offer.product_id.clone())),
    )
    .await?;
    let (a, p) = result?;
    Ok((a, p.ok_or(Error::NotFound)?))
}

/// Local admission gate requiring an unpaused service, unpaused home, and verified SNS.
fn admission_local(user_home: Principal) -> DmsgResult<Principal> {
    ensure(!store::paused() && store::sns_verified(), Error::Locked)?;
    store::with_config(|c| {
        let commerce = c.commerce(user_home)?;
        ensure(!c.is_home_paused(user_home), Error::Locked)?;
        Ok::<_, Error>(commerce)
    })
}

/// Like `admission_local`, except when SNS verification is missing or stale (and outside
/// the failure cooldown) it attempts one automatic `fresh_sns` recovery to avoid deadlock.
async fn ensure_admission(user_home: Principal, at: u64) -> DmsgResult<(Principal, u64)> {
    ensure(!store::paused(), Error::Locked)?;
    let commerce = store::with_config(|c| {
        let commerce = c.commerce(user_home)?;
        ensure(!c.is_home_paused(user_home), Error::Locked)?;
        Ok::<_, Error>(commerce)
    })?;
    if !store::sns_fresh(at) {
        if store::sns_failure_cooldown_active(at) {
            return Err(Error::Locked);
        }
        crate::api::fresh_sns(at, false)
            .await
            .map_err(|e| match e {
                Error::Pending | Error::QuotaExceeded => e,
                _ => Error::Locked,
            })?;
        let now = nanos_to_millis(ic_cdk::api::time());
        let commerce = admission_local(user_home)?;
        return Ok((commerce, now));
    }
    Ok((commerce, at))
}

/// Cheap local validation executed before consuming authorization budgets or sending RPCs.
fn preflight_offer(offer: &BillingOffer, environment: &Environment, at: u64) -> DmsgResult<()> {
    ensure(
        offer.version == COMMERCE_VERSION,
        Error::UnsupportedProtocol,
    )?;
    ensure(offer.environment == *environment, Error::Forbidden)?;
    validate_identifier(&offer.app_id)?;
    validate_identifier(&offer.product_id)?;
    validate_identifier(&offer.sku)?;
    validate_identifier(&offer.beneficiary.subject_schema)?;
    ensure_valid(
        offer.beneficiary.product_id == offer.product_id
            && (1..=64).contains(&offer.beneficiary.subject_bytes.len()),
        "subject binding",
    )?;
    authenticated(offer.quote_authority)?;
    authenticated(offer.adapter)?;
    authenticated(offer.beneficiary.authority_canister)?;
    ensure_valid(
        offer.amount_usd_micros > 0 && offer.starts_at_ms < offer.expires_at_ms,
        "paid interval",
    )?;
    ensure(
        offer.issued_at_ms <= at.saturating_add(CLOCK_SKEW_MS)
            && offer.issued_at_ms < offer.accept_by_ms
            && at < offer.accept_by_ms
            && offer.accept_by_ms <= offer.expires_at_ms
            && offer.accept_by_ms.saturating_sub(offer.issued_at_ms) <= OFFER_TTL_MS,
        Error::Expired,
    )?;
    ensure_valid(
        !offer.allowed_settlement_methods.is_empty()
            && offer.allowed_settlement_methods.len() <= 2
            && (offer.allowed_settlement_methods.len() == 1
                || offer.allowed_settlement_methods[0] != offer.allowed_settlement_methods[1]),
        "settlement methods",
    )?;
    ensure(
        offer
            .allowed_settlement_methods
            .contains(&SettlementMethod::Panda),
        Error::Forbidden,
    )?;
    nonzero(&offer.offer_id[..])?;
    nonzero(&offer.operation_id[..])?;
    let _ = rate::current(&offer.product_id, at)?;
    Ok(())
}

fn preflight_request_local(
    request: &PandaClaimRequest,
    home: Principal,
    at: u64,
    initial: bool,
) -> DmsgResult<()> {
    let t = &request.terms;
    let a = &request.authorization;
    let (env, gov) = store::with_config(|c| (c.init.environment.clone(), c.init.governance));
    ensure(
        t.home_membership == home && t.sns_governance == gov,
        Error::Forbidden,
    )?;
    authenticated(t.actor)?;
    nonzero(t.approving_account.as_slice())?;
    nonzero(t.neuron_id.as_slice())?;
    ensure(
        a.offer == t.offer
            && a.user_home == t.user_home
            && a.account_approval.approving_account == t.approving_account
            && a.account_approval.actor == t.actor,
        Error::Forbidden,
    )?;
    ensure(
        t.quote.quoted_at_ms <= at.saturating_add(CLOCK_SKEW_MS)
            && t.quote.quoted_at_ms < t.quote.application_deadline_ms
            && at < t.quote.application_deadline_ms,
        Error::IntegrityFailed,
    )?;
    validate_product_request(a, home, SettlementMethod::Panda, at)?;
    if initial {
        preflight_offer(&t.offer, &env, at)?;
        ensure(
            rate::current(&t.offer.product_id, at)? == t.quote.policy,
            Error::PolicyStale,
        )?;
        preflight_occupancy(t, at)?;
        if !store::has_due_sweep(at) {
            store::check_capacity()?;
            let max_claims = store::with_config(|c| c.service().map(|s| s.max_claims))?;
            ensure(live_claims() < max_claims, Error::QuotaExceeded)?;
        }
        let hourly = store::with_config(|c| c.service().map(|s| s.hourly_applications))?;
        let h = store::hot_state();
        let hour = at / (60 * MINUTE);
        if h.application_hour == hour {
            ensure(h.applications < hourly, Error::QuotaExceeded)?;
        }
    } else {
        validate_identifier(&t.offer.app_id)?;
        validate_identifier(&t.offer.product_id)?;
    }
    ensure(
        a.account_approval.action_digest == panda_application_hash(t),
        Error::Forbidden,
    )?;
    Ok(())
}

#[ic_cdk::update(guard = "crate::api::guard_quote")]
async fn quote_panda_subscription(
    offer: BillingOffer,
    user_home: Principal,
    approving_account: AccountId,
    neuron_id: Hash,
) -> DmsgResult<PandaApplicationTerms> {
    let caller = ic_cdk::api::msg_caller();
    let home = ic_cdk::api::canister_self();
    authenticated(caller)?;
    nonzero(approving_account.as_slice())?;
    nonzero(neuron_id.as_slice())?;
    let at = nanos_to_millis(ic_cdk::api::time());
    let env = store::with_config(|c| c.init.environment.clone());
    ensure(!store::paused(), Error::Locked)?;
    let _ = store::with_config(|c| {
        let commerce = c.commerce(user_home)?;
        ensure(!c.is_home_paused(user_home), Error::Locked)?;
        Ok::<_, Error>(commerce)
    })?;
    preflight_offer(&offer, &env, at)?;
    let (commerce, at) = ensure_admission(user_home, at).await?;
    let _inflight = begin_auth(None)?;
    store::reserve_call(at, CallBudget::Authorization(caller))?;
    let (app, product) = registration(commerce, &offer).await?;
    let mid = nanos_to_millis(ic_cdk::api::time());
    validate_billing_offer(&offer, &app, &product, mid)?;
    let valid: DmsgResult<()> = call(
        product.quote_authority,
        "verify_billing_offer",
        (offer.clone(),),
    )
    .await?;
    valid?;
    let at = nanos_to_millis(ic_cdk::api::time());
    let _ = admission_local(user_home)?;
    let governance = store::with_config(|c| c.init.governance);
    let quote = quote_panda(
        &offer,
        &app,
        &product,
        &rate::current(&offer.product_id, at)?,
        at,
    )?;
    Ok(PandaApplicationTerms {
        home_membership: home,
        user_home,
        approving_account,
        actor: caller,
        sns_governance: governance,
        neuron_id,
        offer,
        quote,
    })
}

/// Check product and account approvals; returns `(at, shared_validity_deadline)`.
///
/// When `authority_canister == user_home` (a registered `dmsg_user` canister),
/// `dmsg_user::authorize_product_billing` already executes `verify_application`
/// over the exact `(approval_id, account_approval)`, so one call verifies both.
async fn authorize(
    request: &PandaClaimRequest,
    home: Principal,
    initial: bool,
) -> DmsgResult<(u64, u64)> {
    let t = &request.terms;
    let a = &request.authorization;
    let commerce = admission_local(t.user_home)?;
    let (app, product) = registration(commerce, &t.offer).await?;
    let at = nanos_to_millis(ic_cdk::api::time());
    let _ = admission_local(t.user_home)?;
    let governance = store::with_config(|c| c.init.governance);
    validate_panda_terms(t, &app, &product, home, governance, at, initial)?;
    if initial {
        ensure(
            rate::current(&t.offer.product_id, at)? == t.quote.policy,
            Error::PolicyStale,
        )?;
    }
    ensure(
        a.offer == t.offer
            && a.user_home == t.user_home
            && a.account_approval.approving_account == t.approving_account
            && a.account_approval.actor == t.actor
            && a.account_approval.action_digest == panda_application_hash(t),
        Error::Forbidden,
    )?;
    validate_product_request(a, home, SettlementMethod::Panda, at)?;
    validate_application_approval(&a.account_approval, &app, &product, home, at)?;

    let merged_home = t.offer.beneficiary.authority_canister == t.user_home;
    let (product_auth, approved) = if merged_home {
        let pa: DmsgResult<ProductAuthorization> =
            call(t.user_home, "authorize_product_billing", (a.clone(),)).await?;
        (pa?, None)
    } else {
        let (product_auth, approved): (
            DmsgResult<DmsgResult<ProductAuthorization>>,
            DmsgResult<DmsgResult<ApplicationAuthorization>>,
        ) = join2(
            call(
                t.offer.beneficiary.authority_canister,
                "authorize_product_billing",
                (a.clone(),),
            ),
            call(
                t.user_home,
                "verify_application_authorization",
                (a.approval_id, a.account_approval.clone()),
            ),
        )
        .await;
        (product_auth??, Some(approved??))
    };

    let at = nanos_to_millis(ic_cdk::api::time());
    let _ = admission_local(t.user_home)?;
    check_product_authorization(a, &product_auth, at)?;
    ensure(at < t.quote.application_deadline_ms, Error::PolicyStale)?;
    let until = if let Some(approved) = approved {
        ensure(
            approved.approval_id == a.approval_id
                && approved.approval_hash == application_approval_hash(&a.account_approval)
                && approved.verified_at_ms <= at.saturating_add(CLOCK_SKEW_MS)
                && approved.verified_at_ms < approved.valid_until_ms
                && at.saturating_sub(approved.verified_at_ms) <= MINUTE
                && at < approved.valid_until_ms,
            Error::PolicyStale,
        )?;
        approved
            .valid_until_ms
            .min(approved.verified_at_ms.saturating_add(MINUTE))
            .min(product_auth.valid_until_ms)
            .min(product_auth.verified_at_ms.saturating_add(MINUTE))
    } else {
        ensure(
            product_auth.operator == a.account_approval.actor,
            Error::Forbidden,
        )?;
        product_auth
            .valid_until_ms
            .min(product_auth.verified_at_ms.saturating_add(MINUTE))
    };
    if initial {
        ensure(
            at < t.offer.accept_by_ms && rate::current(&t.offer.product_id, at)? == t.quote.policy,
            Error::PolicyStale,
        )?;
    }
    Ok((at, until))
}

/// Shared admission + durable insertion for `request_panda_claim` and `apply_panda_claim`.
/// Returns `Ok((None, at, until))` when inserted freshly, or `Ok((Some(existing), at, 0))` on replay.
async fn admit_claim(
    request: PandaClaimRequest,
    caller: Principal,
    home: Principal,
    id: Hash,
) -> DmsgResult<(Option<Claim>, u64, u64)> {
    if let Some(c) = store::replay(id, &request.terms)? {
        return Ok((Some(c), nanos_to_millis(ic_cdk::api::time()), 0));
    }
    ensure(
        canonical(&request).len() <= MAX_PAYLOAD,
        Error::QuotaExceeded,
    )?;
    let at = nanos_to_millis(ic_cdk::api::time());
    preflight_request_local(&request, home, at, true)?;
    let (_, at) = ensure_admission(request.terms.user_home, at).await?;
    let _inflight = begin_auth(Some(id))?;
    if let Some(c) = store::replay(id, &request.terms)? {
        return Ok((Some(c), at, 0));
    }
    store::reserve_call(at, CallBudget::Authorization(caller))?;
    let (at, auth_until) = authorize(&request, home, true).await?;
    if let Some(c) = store::replay(id, &request.terms)? {
        return Ok((Some(c), at, auth_until));
    }
    if store::needs_aggressive_sweep() {
        sweep_bounded(at, 32, 32, 64)?;
    } else if store::has_due_sweep(at) {
        sweep_bounded(at, 4, 4, 8)?;
    }
    check_occupancy(&request.terms, at)?;
    store::check_capacity()?;
    let (max_claims, hourly_applications) = store::with_config(|c| {
        let s = c.service()?;
        Ok::<_, Error>((s.max_claims, s.hourly_applications))
    })?;
    ensure(live_claims() < max_claims, Error::QuotaExceeded)?;
    let hour = at / (60 * MINUTE);
    let mut hot = store::hot_state();
    if hot.application_hour != hour {
        hot.application_hour = hour;
        hot.applications = 0;
    }
    ensure(hot.applications < hourly_applications, Error::QuotaExceeded)?;
    hot.applications += 1;
    store::save_hot_state(hot);
    let mut claim = Claim::new(id, request);
    insert_new_claim(&mut claim, at, true);
    Ok((None, at, auth_until))
}

#[ic_cdk::update(guard = "crate::api::guard_claim")]
async fn request_panda_claim(request: PandaClaimRequest) -> DmsgResult<PandaClaimView> {
    let caller = ic_cdk::api::msg_caller();
    let home = ic_cdk::api::canister_self();
    authenticated(caller)?;
    ensure(caller == request.terms.actor, Error::Forbidden)?;
    let id = panda_claim_id(&request.terms);
    let (existing, at, _) = admit_claim(request, caller, home, id).await?;
    if let Some(c) = existing {
        return Ok(c.view);
    }
    // Check neuron eligibility before touching the adapter reservation so ineligible
    // applications avoid wasted reserve + release cross-canister writes.
    let hot = qualify_hot(id, at, caller, false, false).await?;
    if hot.holds() {
        let at = nanos_to_millis(ic_cdk::api::time());
        let _ = reserve_product(id, false, at).await?;
    }
    Ok(load(id)?.view)
}

/// Optional one-step application + immediate activation: reuses the initial authorization
/// without a second client round-trip or duplicate `read_integration_configuration` calls.
#[ic_cdk::update(guard = "crate::api::guard_claim")]
async fn apply_panda_claim(request: PandaClaimRequest) -> DmsgResult<PandaClaimView> {
    let caller = ic_cdk::api::msg_caller();
    let home = ic_cdk::api::canister_self();
    authenticated(caller)?;
    ensure(caller == request.terms.actor, Error::Forbidden)?;
    let id = panda_claim_id(&request.terms);
    let retry_auth = request.authorization.clone();
    let (existing, at, auth_until) = admit_claim(request, caller, home, id).await?;
    if let Some(c) = existing {
        return match c.view.status {
            PandaClaimStatus::Applying => {
                deliver(id, true, false, at).await?;
                Ok(load(id)?.view)
            }
            PandaClaimStatus::Active
            | PandaClaimStatus::Terminated
            | PandaClaimStatus::Released => Ok(c.view),
            PandaClaimStatus::Checking => advance_inner(id, retry_auth, caller, home, at).await,
            PandaClaimStatus::Cancelled | PandaClaimStatus::Rejected => Ok(c.view),
        };
    }
    let at = reserve_product(id, false, at).await?;
    // Forced fresh SNS read after the last external await and before preparing Apply.
    let hot = qualify_hot(id, at, caller, false, true).await?;
    ensure(
        hot.status() == PandaClaimStatus::Checking && hot.eligibility() == Eligibility::Eligible,
        Error::MembershipIneligible,
    )?;
    let at = nanos_to_millis(ic_cdk::api::time());
    ensure_promoted(id);
    let old = load(id)?;
    let _ = admission_local(old.view.terms.user_home)?;
    ensure(at < auth_until, Error::PolicyStale)?;
    let mut current = old.clone();
    current.preparing_apply(at)?;
    update_claim(&mut current, &old, at, true);
    deliver(id, false, false, at).await?;
    Ok(load(id)?.view)
}

/// Reserve the product interval once; returns the time after any product call.
async fn reserve_product(id: Hash, is_adapter: bool, at: u64) -> DmsgResult<u64> {
    let hot = load_hot(id)?;
    if hot.product_reserved() || !hot.holds() {
        return Ok(at);
    }
    let old = load(id)?;
    let auth = old.authorization.clone().ok_or(Error::IntegrityFailed)?;
    let guard = store::product_call(id, old.view.terms.actor, is_adapter, at)?;
    // A lost reply can leave a reservation at the adapter. Persist that
    // possibility before dispatch, so cancellation and retries can release it.
    let previously_clear = old.reservation_released;
    if previously_clear {
        let mut attempting = old.clone();
        attempting.reservation_released = false;
        update_claim(&mut attempting, &old, at, false);
    }
    let answer: std::result::Result<DmsgResult<()>, CallFailure> = call_classified(
        old.view.terms.offer.adapter,
        "reserve_product_billing",
        (auth, old.view.terms.quote.application_deadline_ms),
    )
    .await;
    let at = nanos_to_millis(ic_cdk::api::time());
    ensure_promoted(id);
    let current_old = load(id)?;
    let mut current = current_old.clone();
    if !current.holds() {
        let definite_unreserved = matches!(
            answer,
            Err(CallFailure::NotExecuted)
                | Ok(Err(Error::InvalidInput(_)
                    | Error::IntervalReserved
                    | Error::VersionConflict
                    | Error::IntegrityFailed
                    | Error::NotFound
                    | Error::Forbidden
                    | Error::Expired
                    | Error::PolicyStale
                    | Error::IdempotencyConflict
                    | Error::UnsupportedProtocol
                    | Error::Locked))
        );
        if previously_clear && definite_unreserved {
            current.mark_reservation_released();
            update_claim(&mut current, &current_old, at, true);
            return Ok(at);
        }
        // Cancelled or expired during an ambiguous or successful reservation:
        // release whatever the adapter may now hold for the dead claim.
        drop(guard);
        release_product(id, is_adapter, at).await?;
        return Ok(nanos_to_millis(ic_cdk::api::time()));
    }
    if !current.product_reserved {
        match answer {
            Ok(Ok(())) => current.product_reserved = true,
            Ok(Err(
                e @ (Error::Unavailable(_)
                | Error::ExecutionUnknown
                | Error::Pending
                | Error::QuotaExceeded),
            )) => return Err(e),
            Ok(Err(_)) => {
                current.reject();
                if previously_clear {
                    current.mark_reservation_released();
                }
            }
            Err(CallFailure::NotExecuted) if previously_clear => {
                current.mark_reservation_released();
                update_claim(&mut current, &current_old, at, false);
                return Err(CallFailure::NotExecuted.into());
            }
            Err(failure) => return Err(failure.into()),
        }
        update_claim(&mut current, &current_old, at, true);
        if !current.holds() && !current.reservation_released {
            drop(guard);
            release_product(id, is_adapter, at).await?;
            return Ok(nanos_to_millis(ic_cdk::api::time()));
        }
    }
    Ok(at)
}

/// Apply an eligibility observation directly onto `FixedClaimHot` without decoding `CLAIM_COLD`.
fn apply_observation_hot(
    hot: &mut FixedClaimHot,
    eligibility: Eligibility,
    observed: u64,
    at: u64,
) -> DmsgResult<()> {
    ensure(
        observed <= at && observed >= hot.observed_at_ms,
        Error::PolicyStale,
    )?;
    let status = hot.status();
    if !hot.holds()
        || matches!(
            status,
            PandaClaimStatus::Applying | PandaClaimStatus::Terminated
        )
    {
        return Ok(());
    }
    let end = hot.expires_at_ms;
    let lease = if eligibility == Eligibility::Eligible {
        observed.saturating_add(PANDA_LEASE_MS).min(end)
    } else {
        at
    };
    if eligibility == Eligibility::Eligible {
        ensure(at < lease, Error::MembershipStale)?;
        hot.max_issued_lease_ms = hot.max_issued_lease_ms.max(lease);
        hot.unverifiable_streak = 0;
    } else if eligibility == Eligibility::Unverifiable {
        hot.unverifiable_streak = hot.unverifiable_streak.saturating_add(1);
    } else {
        hot.unverifiable_streak = 0;
    }
    hot.set_eligibility(&eligibility);
    hot.observed_at_ms = observed;
    hot.valid_until_ms = lease;
    if status == PandaClaimStatus::Checking {
        if eligibility == Eligibility::Ineligible {
            hot.set_status(&PandaClaimStatus::Rejected);
        }
    } else if eligibility == Eligibility::Ineligible {
        hot.set_status(&PandaClaimStatus::Terminated);
        hot.valid_until_ms = at;
    }
    Ok(())
}

/// Observe the neuron at `at` using `FixedClaimHot` and a heap `QualificationGuard`.
/// SNS configuration freshness runs BEFORE reserving `CallBudget::Qualification` so
/// coalesced/throttled verification bursts consume zero qualification quota and do zero writes.
async fn qualify_hot(
    id: Hash,
    at: u64,
    caller: Principal,
    is_adapter: bool,
    force: bool,
) -> DmsgResult<FixedClaimHot> {
    let mut hot = load_hot(id)?;
    let status = hot.status();
    if !hot.holds()
        || matches!(
            status,
            PandaClaimStatus::Applying | PandaClaimStatus::Terminated
        )
    {
        return Ok(hot);
    }
    if hot.release_at().is_some_and(|end| at >= end) {
        let old = hot;
        expire_hot(&mut hot, at)?;
        save_hot_only(id, &old, &mut hot, at, true);
        clear_unused_authorization(id, &hot, at);
        return Ok(hot);
    }
    if !force && hot.observed_at_ms > 0 {
        let reuse = if hot.eligibility() == Eligibility::Unverifiable {
            unverifiable_backoff_ms(hot.unverifiable_streak)
        } else {
            OBSERVATION_REUSE_MS
        };
        if at < hot.observed_at_ms.saturating_add(reuse) {
            return Ok(hot);
        }
    }
    let guard = begin_qualification(Hash::new(hot.neuron_id))?;
    let start_gen = hot.generation;
    let is_active_renewal = status == PandaClaimStatus::Active;

    // Verify SNS configuration BEFORE taking qualification quota or reading the neuron.
    let verified = crate::api::fresh_sns(at, true).await;
    let did_await_sns = matches!(verified, Ok(true)) || verified.is_err();
    if let Err(e @ (Error::Pending | Error::QuotaExceeded)) = verified {
        return Err(e);
    }
    if did_await_sns {
        hot = load_hot(id)?;
        ensure(hot.generation == start_gen, Error::VersionConflict)?;
    }

    let result: DmsgResult<sns::GetNeuronResponse> = match verified {
        Ok(_) => {
            let reserve_at = if did_await_sns {
                nanos_to_millis(ic_cdk::api::time())
            } else {
                at
            };
            store::reserve_call(
                reserve_at,
                CallBudget::Qualification {
                    caller,
                    is_adapter,
                    is_active_renewal,
                },
            )?;
            let gov = store::with_config(|c| c.init.governance);
            call(
                gov,
                "get_neuron",
                (sns::GetNeuronRequest {
                    neuron_id: Some(sns::NeuronId {
                        id: hot.neuron_id.to_vec(),
                    }),
                },),
            )
            .await
        }
        Err(e) => Err(e),
    };

    let now = nanos_to_millis(ic_cdk::api::time());
    let old = load_hot(id)?;
    ensure(old.generation == start_gen, Error::VersionConflict)?;
    let mut current = old;

    // If the 1-hour SNS verification TTL merely rolled over mid-call while `sns_verified`
    // is still true, preserve an Active member's existing valid lease instead of terminating it.
    if !store::sns_fresh(now)
        && store::sns_verified()
        && current.status() == PandaClaimStatus::Active
        && current.eligibility() == Eligibility::Eligible
        && now < current.valid_until_ms
    {
        return Err(Error::Pending);
    }

    // The observation starts at `at`, never at the delayed callback time.
    let eligibility = match result {
        Ok(sns::GetNeuronResponse {
            result: Some(sns::NeuronResult::Neuron(n)),
        }) if store::sns_fresh(now) => sns::assess(
            &n,
            Hash::new(current.neuron_id),
            current.actor_principal(),
            current.required_stake_e8s,
            current.expires_at_ms,
            at,
        ),
        _ => Eligibility::Unverifiable,
    };
    if current.release_at().is_some_and(|end| now >= end) {
        expire_hot(&mut current, now)?;
    } else {
        apply_observation_hot(&mut current, eligibility, at, now)?;
    }
    save_hot_only(id, &old, &mut current, now, true);
    clear_unused_authorization(id, &current, now);
    drop(guard);
    if !current.holds()
        && !current.reservation_released()
        && !current.had_decision()
        && now < current.application_deadline_ms
        && let Err(err) = release_product(id, is_adapter, now).await
        && err != Error::Pending
    {
        return Err(err);
    }
    Ok(current)
}

async fn advance_inner(
    id: Hash,
    authorization: ProductAuthorizationRequest,
    caller: Principal,
    home: Principal,
    at: u64,
) -> DmsgResult<PandaClaimView> {
    let hot = load_hot(id)?;
    ensure(caller == hot.actor_principal(), Error::Forbidden)?;
    match hot.status() {
        PandaClaimStatus::Applying => {
            deliver(id, true, false, at).await?;
            return Ok(load(id)?.view);
        }
        PandaClaimStatus::Active | PandaClaimStatus::Terminated | PandaClaimStatus::Released => {
            return Ok(load(id)?.view);
        }
        _ => {}
    }
    ensure(hot.holds(), Error::MembershipIneligible)?;
    ensure(at < hot.application_deadline_ms, Error::Expired)?;
    ensure(
        canonical(&authorization).len() <= MAX_PAYLOAD,
        Error::QuotaExceeded,
    )?;

    let checked = load(id)?;
    let (_, at) = ensure_admission(checked.view.terms.user_home, at).await?;
    let request = PandaClaimRequest {
        terms: checked.view.terms.clone(),
        authorization,
    };
    preflight_request_local(&request, home, at, false)?;
    let _inflight = begin_auth(Some(id))?;
    store::reserve_call(at, CallBudget::Activation(caller))?;

    reserve_product(id, false, at).await?;
    let after_reserve = load_hot(id)?;
    ensure(
        after_reserve.status() == PandaClaimStatus::Checking,
        Error::MembershipIneligible,
    )?;
    let expected_gen = after_reserve.generation;
    let (at, authorization_until) = authorize(&request, home, false).await?;
    let current_hot = load_hot(id)?;
    ensure(
        current_hot.generation == expected_gen,
        Error::VersionConflict,
    )?;

    // Immediate activation closes the approval window with one fresh SNS read
    // after the last external await and before the local decision.
    let qualified = qualify_hot(id, at, caller, false, true).await?;
    ensure(
        qualified.status() == PandaClaimStatus::Checking
            && qualified.eligibility() == Eligibility::Eligible,
        Error::MembershipIneligible,
    )?;
    let at = nanos_to_millis(ic_cdk::api::time());
    ensure_promoted(id);
    let old = load(id)?;
    let _ = admission_local(old.view.terms.user_home)?;
    ensure(at < authorization_until, Error::PolicyStale)?;
    let mut current = old.clone();
    current.preparing_apply(at)?;
    update_claim(&mut current, &old, at, true);
    deliver(id, false, false, at).await?;
    Ok(load(id)?.view)
}

#[ic_cdk::update(guard = "crate::api::guard_claim")]
async fn advance_panda_claim(
    id: Hash,
    authorization: ProductAuthorizationRequest,
) -> DmsgResult<PandaClaimView> {
    let caller = ic_cdk::api::msg_caller();
    let home = ic_cdk::api::canister_self();
    authenticated(caller)?;
    let at = nanos_to_millis(ic_cdk::api::time());
    advance_inner(id, authorization, caller, home, at).await
}

async fn deliver(id: Hash, reconcile: bool, is_adapter: bool, at: u64) -> DmsgResult<()> {
    let c = load(id)?;
    if c.view.receipt.is_some() {
        return Ok(());
    }
    let decision = c.decision.clone().ok_or(Error::NotFound)?;
    let _guard = store::product_call(id, c.view.terms.actor, is_adapter, at)?;
    let receipt = if reconcile {
        let r: DmsgResult<Option<ProductReceipt>> = call(
            c.view.terms.offer.adapter,
            "get_product_decision",
            (decision.decision_id,),
        )
        .await?;
        r?
    } else {
        None
    };
    let receipt = if let Some(r) = receipt {
        r
    } else {
        if reconcile {
            let at = nanos_to_millis(ic_cdk::api::time());
            store::reserve_call(
                at,
                CallBudget::Product {
                    actor: c.view.terms.actor,
                    is_adapter,
                },
            )?;
        }
        let r: DmsgResult<ProductReceipt> = call(
            c.view.terms.offer.adapter,
            "apply_product_decision",
            (decision.clone(),),
        )
        .await?;
        r?
    };
    ensure_promoted(id);
    let old = load(id)?;
    if old.view.receipt.is_some() {
        return Ok(());
    }
    ensure(
        old.decision.as_ref() == Some(&decision),
        Error::IdempotencyConflict,
    )?;
    let at = nanos_to_millis(ic_cdk::api::time());
    let mut current = old.clone();
    current.accept(receipt)?;
    update_claim(&mut current, &old, at, true);
    Ok(())
}

async fn release_product(id: Hash, is_adapter: bool, at: u64) -> DmsgResult<()> {
    let hot = load_hot(id)?;
    if hot.reservation_released() || hot.committed_until_ms > 0 || hot.had_decision() {
        return Ok(());
    }
    ensure(!hot.holds(), Error::Forbidden)?;
    // Once the application deadline passed, any reservation expired on the adapter.
    if at >= hot.application_deadline_ms {
        ensure_promoted(id);
        let old = load(id)?;
        let mut current = old.clone();
        current.mark_reservation_released();
        update_claim(&mut current, &old, at, true);
        return Ok(());
    }
    let c = load(id)?;
    let Some(auth) = c.authorization.clone() else {
        ensure_promoted(id);
        let mut current = c.clone();
        current.mark_reservation_released();
        update_claim(&mut current, &c, at, true);
        return Ok(());
    };
    let _guard = store::product_call(id, c.view.terms.actor, is_adapter, at)?;
    let result: DmsgResult<()> = call(
        c.view.terms.offer.adapter,
        "release_product_billing",
        (auth,),
    )
    .await?;
    result?;
    ensure_promoted(id);
    let old = load(id)?;
    let at = nanos_to_millis(ic_cdk::api::time());
    let mut current = old.clone();
    current.mark_reservation_released();
    update_claim(&mut current, &old, at, true);
    Ok(())
}

#[ic_cdk::update(guard = "crate::api::guard_hash")]
async fn cancel_panda_application(id: Hash) -> DmsgResult<PandaClaimView> {
    let caller = ic_cdk::api::msg_caller();
    authenticated(caller)?;
    let at = nanos_to_millis(ic_cdk::api::time());
    let hot = load_hot(id)?;
    let is_adapter = actor_hot(&hot, caller)?;
    ensure_promoted(id);
    let old = load(id)?;
    let mut c = old.clone();
    c.cancel()?;
    update_claim(&mut c, &old, at, true);
    // The cancellation is already durable. An in-flight reservation releases once it
    // returns; any other release this call cannot finish is retried by `reconcile_panda_claim`.
    let _ = release_product(id, is_adapter, at).await;
    Ok(load(id)?.view)
}

#[ic_cdk::update(guard = "crate::api::guard_hash")]
async fn reconcile_panda_claim(id: Hash) -> DmsgResult<PandaClaimView> {
    let caller = ic_cdk::api::msg_caller();
    authenticated(caller)?;
    let at = nanos_to_millis(ic_cdk::api::time());
    let hot = load_hot(id)?;
    let is_adapter = actor_hot(&hot, caller)?;
    match hot.status() {
        PandaClaimStatus::Applying => {
            deliver(id, true, is_adapter, at).await?;
        }
        status if !crate::claim::status_holds(&status) => {
            release_product(id, is_adapter, at).await?;
        }
        PandaClaimStatus::Checking => {
            let at = reserve_product(id, is_adapter, at).await?;
            let _ = qualify_hot(id, at, caller, is_adapter, false).await?;
        }
        _ => {}
    }
    Ok(load(id)?.view)
}

async fn refresh_inner(
    id: Hash,
    hot: FixedClaimHot,
    caller: Principal,
    is_adapter: bool,
    at: u64,
) -> DmsgResult<FixedClaimHot> {
    if hot.status() == PandaClaimStatus::Applying {
        deliver(id, true, is_adapter, at).await?;
        return load_hot(id);
    }
    if hot.release_at().is_some_and(|end| at >= end) {
        let mut next = hot;
        expire_hot(&mut next, at)?;
        save_hot_only(id, &hot, &mut next, at, true);
        clear_unused_authorization(id, &next, at);
        return Ok(next);
    }
    if hot.status() == PandaClaimStatus::Active
        && (hot.eligibility() != Eligibility::Eligible
            // Commerce renews its resource lease in the same window.
            || hot.valid_until_ms <= at.saturating_add(LEASE_RENEW_WINDOW_MS))
    {
        return qualify_hot(id, at, caller, is_adapter, false).await;
    }
    Ok(hot)
}

#[ic_cdk::update(guard = "crate::api::guard_hash")]
async fn refresh_panda_claim(id: Hash) -> DmsgResult<PandaClaimView> {
    let caller = ic_cdk::api::msg_caller();
    authenticated(caller)?;
    let hot = load_hot(id)?;
    let is_adapter = actor_hot(&hot, caller)?;
    let at = nanos_to_millis(ic_cdk::api::time());
    let _ = refresh_inner(id, hot, caller, is_adapter, at).await?;
    Ok(load(id)?.view)
}

/// Compact qualification refresh for product adapters: returns only `PandaClaimLease`
/// (~100 B) instead of the full `PandaClaimView` (~2 KB).
#[ic_cdk::update(guard = "crate::api::guard_hash")]
async fn refresh_panda_claim_lease(id: Hash) -> DmsgResult<PandaClaimLease> {
    let caller = ic_cdk::api::msg_caller();
    authenticated(caller)?;
    let hot = load_hot(id)?;
    let is_adapter = actor_hot(&hot, caller)?;
    let at = nanos_to_millis(ic_cdk::api::time());
    let updated = refresh_inner(id, hot, caller, is_adapter, at).await?;
    load_lease(id, &updated)
}

/// Explicitly synchronize a claim's certified Merkle leaf with its latest renewed lease.
#[ic_cdk::update(guard = "crate::api::guard_hash")]
fn certify_panda_claim(id: Hash) -> DmsgResult<PandaClaimView> {
    let caller = ic_cdk::api::msg_caller();
    authenticated(caller)?;
    let hot = load_hot(id)?;
    let _ = actor_hot(&hot, caller)?;
    store::recertify_claim(id)
}

/// Allow any principal still holding an SNS permission on `neuron_id` (e.g. the owner
/// after revoking a hotkey) to trigger an immediate eligibility re-check on occupying
/// claims without exposing another account's claim details. Returns updated claim count.
#[ic_cdk::update(guard = "crate::api::guard_hash")]
async fn refresh_neuron_claim(neuron_id: Hash) -> DmsgResult<u32> {
    let caller = ic_cdk::api::msg_caller();
    authenticated(caller)?;
    nonzero(neuron_id.as_slice())?;
    let at = nanos_to_millis(ic_cdk::api::time());
    let candidates: Vec<(Hash, u64)> = store::neuron_claim_ids(neuron_id)
        .into_iter()
        .filter_map(|id| {
            let h = load_hot(id).ok()?;
            matches!(
                h.status(),
                PandaClaimStatus::Active | PandaClaimStatus::Checking
            )
            .then_some((id, h.generation))
        })
        .collect();
    ensure(!candidates.is_empty(), Error::NotFound)?;
    store::check_owner_refresh_cooldown(neuron_id.into_array(), at)?;
    let guard = begin_qualification(neuron_id)?;
    let _ = crate::api::fresh_sns(at, true).await?;
    let reserve_at = nanos_to_millis(ic_cdk::api::time());
    store::reserve_call(
        reserve_at,
        CallBudget::Qualification {
            caller,
            is_adapter: false,
            is_active_renewal: false,
        },
    )?;
    let gov = store::with_config(|c| c.init.governance);
    let reply: sns::GetNeuronResponse = call(
        gov,
        "get_neuron",
        (sns::GetNeuronRequest {
            neuron_id: Some(sns::NeuronId {
                id: neuron_id.to_vec(),
            }),
        },),
    )
    .await?;
    let now = nanos_to_millis(ic_cdk::api::time());
    ensure(store::sns_fresh(now), Error::Pending)?;
    let Some(sns::NeuronResult::Neuron(neuron)) = reply.result else {
        return Err(Error::Unavailable("neuron unverifiable".into()));
    };
    ensure(
        neuron
            .id
            .as_ref()
            .is_some_and(|id| id.id == neuron_id.as_slice()),
        Error::IntegrityFailed,
    )?;
    ensure(sns::has_permission(&neuron, caller), Error::Forbidden)?;
    store::record_owner_refresh(neuron_id.into_array(), now);

    let mut updated = 0u32;
    let mut cert_dirty = false;
    let mut to_release = Vec::new();
    for (id, start_gen) in candidates {
        let Ok(old) = load_hot(id) else {
            continue;
        };
        if old.generation != start_gen
            || !matches!(
                old.status(),
                PandaClaimStatus::Active | PandaClaimStatus::Checking
            )
        {
            continue;
        }
        let mut current = old;
        if current.release_at().is_some_and(|end| now >= end) {
            if expire_hot(&mut current, now).is_ok() {
                cert_dirty |= save_hot_only(id, &old, &mut current, now, false);
                clear_unused_authorization(id, &current, now);
                updated += 1;
            }
            continue;
        }
        let eligibility = sns::assess(
            &neuron,
            Hash::new(current.neuron_id),
            current.actor_principal(),
            current.required_stake_e8s,
            current.expires_at_ms,
            at,
        );
        if apply_observation_hot(&mut current, eligibility, at, now).is_ok() {
            cert_dirty |= save_hot_only(id, &old, &mut current, now, false);
            clear_unused_authorization(id, &current, now);
            updated += 1;
            if !current.holds()
                && !current.reservation_released()
                && !current.had_decision()
                && now < current.application_deadline_ms
            {
                to_release.push(id);
            }
        }
    }
    if cert_dirty {
        store::publish();
    }
    drop(guard);
    for id in to_release {
        let _ = release_product(id, false, nanos_to_millis(ic_cdk::api::time())).await;
    }
    Ok(updated)
}

#[ic_cdk::update(guard = "crate::api::guard_hash")]
fn get_panda_claim_for_product(id: Hash) -> DmsgResult<PandaClaimView> {
    let caller = ic_cdk::api::msg_caller();
    authenticated(caller)?;
    let hot = load_hot(id)?;
    ensure(caller == hot.adapter_principal(), Error::Forbidden)?;
    Ok(load(id)?.view)
}

#[ic_cdk::query(guard = "crate::api::guard_hash")]
fn get_panda_claim(id: Hash) -> DmsgResult<PandaClaimView> {
    let caller = ic_cdk::api::msg_caller();
    authenticated(caller)?;
    let hot = load_hot(id)?;
    let _ = actor_hot(&hot, caller)?;
    Ok(load(id)?.view)
}

#[ic_cdk::query(guard = "crate::api::guard_hash", manual_reply = true)]
fn panda_claim_certificate(id: Hash) -> PreEncoded<DmsgResult<CertifiedBatch>> {
    let caller = ic_cdk::api::msg_caller();
    let encoded = (|| -> DmsgResult<Vec<u8>> {
        authenticated(caller)?;
        store::encode_claim_certificate(ic_cdk::api::canister_self(), id, caller)
    })();
    let bytes = match encoded {
        Ok(bytes) => bytes,
        Err(err) => candid::encode_one(Err::<CertifiedBatch, Error>(err)).expect("encode error"),
    };
    PreEncoded::reply_raw(&bytes)
}
