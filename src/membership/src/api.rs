//! Initialization, default-deny `inspect_message`, pre-decode guards, governance,
//! and SNS interface verification.
use crate::{claims::join2, sns, stable_codec::Config, store};
use candid::Principal;
use dmsg_protocol::authenticated;
use dmsg_runtime::admin::{self, Validation, validation};
use dmsg_types::{
    Environment, Error, Hash, MAX_PAYLOAD, MINUTE, Result as DmsgResult, ensure, ensure_valid,
    integration_billing::ProductAuthorizationRequest,
    integration_membership::{
        PandaClaimRequest, PandaClaimStatus, PandaClaimView, PandaServiceConfig, PandaServiceView,
    },
    membership::*,
    nanos_to_millis,
};
use std::cell::Cell;

const MAX_EMPTY_ARG: usize = 32;
const MAX_BOOL_ARG: usize = 64;
const MAX_HASH_ARG: usize = 128;
const MAX_OPERATIONS_ARG: usize = 160;
const MAX_HOME_PAUSE_ARG: usize = 160;
const MAX_LIMITS_ARG: usize = 1_024;
const MAX_RATE_ARG: usize = 4_096;
const MAX_SERVICE_ARG: usize = 32_768;
const MAX_QUOTE_ARG: usize = 16_384;
const MAX_CLAIM_ARG: usize = MAX_PAYLOAD + 8 * 1024;

const MAX_ACTOR_CALLS_PER_MINUTE: u32 = 1_000;
const MAX_INFLIGHT_LIMIT: u32 = 1_024;
const MAX_SNS_COOLDOWN_MS: u64 = 10 * MINUTE;

thread_local! {
    static VERIFYING: Cell<bool> = const { Cell::new(false) };
}

struct Verification;

impl Drop for Verification {
    fn drop(&mut self) {
        VERIFYING.set(false);
    }
}

#[inline]
fn arg_data_size() -> usize {
    #[cfg(target_arch = "wasm32")]
    {
        ic0::msg_arg_data_size()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        0
    }
}

fn check_arg_size(max: usize) -> std::result::Result<(), String> {
    if arg_data_size() <= max {
        Ok(())
    } else {
        Err("argument payload exceeds limit".into())
    }
}

pub(crate) fn guard_empty() -> std::result::Result<(), String> {
    check_arg_size(MAX_EMPTY_ARG)
}

pub(crate) fn guard_bool() -> std::result::Result<(), String> {
    check_arg_size(MAX_BOOL_ARG)
}

pub(crate) fn guard_hash() -> std::result::Result<(), String> {
    check_arg_size(MAX_HASH_ARG)
}

pub(crate) fn guard_operations() -> std::result::Result<(), String> {
    check_arg_size(MAX_OPERATIONS_ARG)
}

pub(crate) fn guard_home_pause() -> std::result::Result<(), String> {
    check_arg_size(MAX_HOME_PAUSE_ARG)
}

pub(crate) fn guard_limits() -> std::result::Result<(), String> {
    check_arg_size(MAX_LIMITS_ARG)
}

pub(crate) fn guard_rate() -> std::result::Result<(), String> {
    check_arg_size(MAX_RATE_ARG)
}

pub(crate) fn guard_service() -> std::result::Result<(), String> {
    check_arg_size(MAX_SERVICE_ARG)
}

pub(crate) fn guard_quote() -> std::result::Result<(), String> {
    check_arg_size(MAX_QUOTE_ARG)
}

pub(crate) fn guard_claim() -> std::result::Result<(), String> {
    check_arg_size(MAX_CLAIM_ARG)
}

/// Default-deny ingress filter rejecting unknown methods, replicated queries, oversized
/// payloads, unauthorized admin/claim calls, anonymous callers, and throttled maintenance spam
/// before consensus execution. Inter-canister calls bypass this hook and remain fully checked.
#[ic_cdk::inspect_message]
fn inspect_message() {
    let caller = ic_cdk::api::msg_caller();
    let method = ic_cdk::api::msg_method_name();
    let size = arg_data_size();
    let at = nanos_to_millis(ic_cdk::api::time());
    let is_admin = || store::check_admin(caller).is_ok();
    let is_auth = authenticated(caller).is_ok();

    let allowed = match method.as_str() {
        "set_admission_pause" => size <= MAX_BOOL_ARG && is_admin(),
        "configure_panda_service" => size <= MAX_SERVICE_ARG && is_admin(),
        "schedule_panda_rate" => size <= MAX_RATE_ARG && is_admin(),
        "admin_set_limits" => size <= MAX_LIMITS_ARG && is_admin(),
        "admin_set_home_paused" => size <= MAX_HOME_PAUSE_ARG && is_admin(),
        "admin_retire_applying" => size <= MAX_HASH_ARG && is_admin(),
        "verify_sns_configuration" => {
            size <= MAX_EMPTY_ARG
                && is_auth
                && !store::sns_fresh(at)
                && !VERIFYING.get()
                && !store::sns_failure_cooldown_active(at)
        }
        "sweep_panda_commitments" => {
            size <= MAX_EMPTY_ARG && is_auth && !store::empty_sweep_throttled(at)
        }
        "get_panda_claim_for_product" => {
            size <= MAX_HASH_ARG
                && is_auth
                && candid::decode_one::<Hash>(&ic_cdk::api::msg_arg_data()).is_ok_and(|id| {
                    store::load_hot(id).is_ok_and(|h| h.adapter_principal() == caller)
                })
        }
        "cancel_panda_application"
        | "reconcile_panda_claim"
        | "refresh_panda_claim"
        | "refresh_panda_claim_lease"
        | "certify_panda_claim" => {
            size <= MAX_HASH_ARG
                && is_auth
                && candid::decode_one::<Hash>(&ic_cdk::api::msg_arg_data()).is_ok_and(|id| {
                    store::load_hot(id).is_ok_and(|h| store::actor_hot(&h, caller).is_ok())
                })
        }
        "refresh_neuron_claim" => {
            size <= MAX_HASH_ARG
                && is_auth
                && candid::decode_one::<Hash>(&ic_cdk::api::msg_arg_data()).is_ok_and(|nid| {
                    dmsg_protocol::nonzero(nid.as_slice()).is_ok()
                        && !store::neuron_claim_ids(nid).is_empty()
                })
        }
        "quote_panda_subscription" => {
            size <= MAX_QUOTE_ARG
                && is_auth
                && store::try_with_config(|c| c.service.is_some()).unwrap_or(false)
        }
        "request_panda_claim" | "apply_panda_claim" => {
            size <= MAX_CLAIM_ARG
                && is_auth
                && candid::decode_one::<PandaClaimRequest>(&ic_cdk::api::msg_arg_data())
                    .is_ok_and(|req| req.terms.actor == caller)
        }
        "advance_panda_claim" => {
            size <= MAX_CLAIM_ARG
                && is_auth
                && candid::decode_args::<(Hash, ProductAuthorizationRequest)>(
                    &ic_cdk::api::msg_arg_data(),
                )
                .is_ok_and(|(id, _)| {
                    store::load_hot(id).is_ok_and(|h| h.actor_principal() == caller)
                })
        }
        _ => false,
    };
    if allowed {
        ic_cdk::api::accept_message();
    }
}

#[ic_cdk::init]
fn init(args: MembershipInit) {
    let self_id = store::self_id();
    for id in [args.governance, args.sns_root, args.panda_ledger] {
        authenticated(id).expect("service pin");
        assert!(self_id != Some(id), "service pin must not equal self");
    }
    if args.environment != Environment::Local {
        assert!(
            args.governance != args.sns_root
                && args.governance != args.panda_ledger
                && args.sns_root != args.panda_ledger,
            "non-local SNS service pins must be distinct"
        );
    }
    store::init_fresh(args);
}

#[ic_cdk::post_upgrade]
fn post_upgrade() {
    store::init_upgrade();
    ic_cdk::println!(
        "membership_upgrade schema={} live_claims={} migration_pending={} instructions={}",
        store::STABLE_SCHEMA,
        store::live_claims(),
        store::migration_pending(),
        store::total_instructions(),
    );
}

/// The pinned root lists the pinned governance and ledger, and the ledger has eight decimals.
/// Both calls run concurrently to halve latency and the `VERIFYING` lock window.
async fn verify_sns(at: u64) -> DmsgResult<()> {
    let init = store::with_config(|c| c.init.clone());
    let (reply, decimals): (DmsgResult<sns::SnsCanisters>, DmsgResult<u8>) = join2(
        dmsg_runtime::call(init.sns_root, "list_sns_canisters", (sns::ListRequest {},)),
        dmsg_runtime::call(init.panda_ledger, "icrc1_decimals", ()),
    )
    .await;
    let reply = reply?;
    ensure(
        reply.root == Some(init.sns_root)
            && reply.governance == Some(init.governance)
            && reply.ledger == Some(init.panda_ledger),
        Error::IntegrityFailed,
    )?;
    let decimals = decimals?;
    ensure(decimals == 8, Error::UnsupportedProtocol)?;
    store::clear_sns_failure();
    store::mutate_hot_state(|h| {
        if at >= h.sns_verified_at_ms {
            h.set_sns_verified(true);
            h.sns_verified_at_ms = at;
        }
    });
    Ok(())
}

/// Reuse a fresh verification; returns `Ok(true)` when an external verification actually ran.
/// When `proactive` is true, starts renewal inside the last `SNS_PROACTIVE_RENEW_MS` minute.
pub(crate) async fn fresh_sns(at: u64, proactive: bool) -> DmsgResult<bool> {
    let is_fresh = if proactive {
        !store::sns_needs_proactive_renew(at)
    } else {
        store::sns_fresh(at)
    };
    if is_fresh {
        return Ok(false);
    }
    if VERIFYING.get() {
        // During proactive renewal the existing verification is still valid; keep using it.
        if proactive && store::sns_fresh(at) {
            return Ok(false);
        }
        return Err(Error::Pending);
    }
    if store::sns_failure_cooldown_active(at) {
        if proactive && store::sns_fresh(at) {
            return Ok(false);
        }
        return Err(Error::Pending);
    }
    if let Err(err) = store::reserve_call(at, store::CallBudget::Refresh) {
        if proactive && store::sns_fresh(at) {
            return Ok(false);
        }
        return Err(err);
    }
    VERIFYING.set(true);
    let _guard = Verification;
    let result = verify_sns(at).await;
    if result.is_err() {
        let now = nanos_to_millis(ic_cdk::api::time());
        store::record_sns_failure(now);
        store::mutate_hot_state(|h| {
            if h.sns_verified() && h.sns_verified_at_ms <= at {
                h.set_sns_verified(false);
            }
        });
    }
    result.map(|()| true)
}

#[ic_cdk::update(guard = "guard_empty")]
async fn verify_sns_configuration() -> DmsgResult<()> {
    authenticated(ic_cdk::api::msg_caller())?;
    let at = nanos_to_millis(ic_cdk::api::time());
    fresh_sns(at, false).await.map(|_| ())
}

/// The SNS whose neurons qualify, its ledger, whether new applications are
/// paused and the active non-superseded announced rates.
#[ic_cdk::query(guard = "guard_empty")]
fn panda_service() -> PandaServiceView {
    let at = nanos_to_millis(ic_cdk::api::time());
    store::with_config(|c| PandaServiceView {
        governance: c.init.governance,
        panda_ledger: c.init.panda_ledger,
        paused: store::paused(),
        rates: crate::rate::announced(at),
    })
}

/// Read-only operational snapshot of limits, home map, SNS freshness, and tombstone counts.
#[ic_cdk::query(guard = "guard_empty")]
fn membership_policy() -> MembershipPolicy {
    let at = nanos_to_millis(ic_cdk::api::time());
    let h = store::hot_state();
    store::with_config(|c| MembershipPolicy {
        init: c.init.clone(),
        service: c.service.clone(),
        limits: c.limits.clone(),
        paused: h.paused(),
        paused_homes: c.paused_homes.clone(),
        sns_verified: h.sns_verified(),
        sns_verified_at_ms: h.sns_verified_at_ms,
        sns_fresh: store::sns_fresh(at),
        application_hour: h.application_hour,
        applications_in_hour: h.applications,
        schema: c.schema,
        migration_pending: c.migration.pending(),
        permanent_tombstones: h.permanent_tombstones,
        expirable_tombstones: h.expirable_tombstones,
        next_sweep_at_ms: store::next_sweep_at_ms(),
        policy_archive_count: crate::rate::archive_count(),
    })
}

/// Pause or resume new PANDA applications; existing claims keep refreshing.
#[ic_cdk::update(guard = "guard_bool")]
fn set_admission_pause(paused: bool) -> DmsgResult<()> {
    store::check_admin(ic_cdk::api::msg_caller())?;
    store::mutate_hot_state(|h| h.set_paused(paused));
    Ok(())
}

#[ic_cdk::query(guard = "guard_bool")]
fn validate_set_admission_pause(paused: bool) -> Validation {
    let action = if paused { "Pause" } else { "Resume" };
    Ok(format!(
        "{action} new PANDA applications.{}",
        admin::unchanged(store::paused() != paused, "Already set"),
    ))
}

fn check_service(c: &Config, next: &PandaServiceConfig) -> DmsgResult<()> {
    let homes = &next.commerce_homes;
    let self_id = store::self_id();
    ensure_valid(
        !homes.is_empty()
            && homes.len() <= dmsg_protocol::agent::MAX_USER_HOMES
            && homes
                .iter()
                .enumerate()
                .all(|(i, h)| homes[..i].iter().all(|o| o.user_home != h.user_home)),
        "commerce homes",
    )?;
    for h in homes {
        authenticated(h.user_home)?;
        authenticated(h.commerce_canister)?;
        ensure_valid(
            self_id != Some(h.user_home) && self_id != Some(h.commerce_canister),
            "commerce homes",
        )?;
        if c.init.environment != Environment::Local {
            ensure_valid(h.user_home != h.commerce_canister, "commerce homes")?;
        }
    }
    ensure_valid(
        next.max_claims > 0
            && next.max_claims <= c.limits.max_full_claims
            && next.hourly_applications > 0
            && next.hourly_applications <= 10_000
            && [
                next.qualifications_per_minute,
                next.authorizations_per_minute,
                next.product_calls_per_minute,
            ]
            .iter()
            .all(|v| (1..=100_000).contains(v)),
        "PANDA limits",
    )?;
    if let Some(old) = &c.service {
        // Claims keep the commerce of their home; homes are only appended.
        ensure(
            homes.starts_with(&old.commerce_homes) && next.max_claims >= store::live_claims(),
            Error::IntegrityFailed,
        )?;
    }
    Ok(())
}

/// Set the PANDA service limits and the commerce canister of each user home.
#[ic_cdk::update(guard = "guard_service")]
fn configure_panda_service(next: PandaServiceConfig) -> DmsgResult<()> {
    store::check_admin(ic_cdk::api::msg_caller())?;
    let mut c = store::config();
    check_service(&c, &next)?;
    c.service = Some(next);
    store::save_config(&c);
    Ok(())
}

#[ic_cdk::query(guard = "guard_service")]
fn validate_configure_panda_service(next: PandaServiceConfig) -> Validation {
    store::with_config(|c| {
        validation(check_service(c, &next).map(|()| {
            let homes: Vec<String> = next
                .commerce_homes
                .iter()
                .map(|h| format!("{} -> {}", h.user_home, h.commerce_canister))
                .collect();
            format!(
                "Configure the PANDA service for user homes [{}]: at most {} claims, {} applications per hour; per minute {} SNS reads, {} authorizations and as many activations, {} product calls.{}",
                homes.join(", "),
                next.max_claims,
                next.hourly_applications,
                next.qualifications_per_minute,
                next.authorizations_per_minute,
                next.product_calls_per_minute,
                admin::unchanged(c.service.as_ref() != Some(&next), "Already set"),
            )
        }))
    })
}

fn check_limits(c: &Config, next: &MembershipLimits) -> DmsgResult<()> {
    let min_full = c.service.as_ref().map_or(1, |s| s.max_claims.max(1));
    ensure_valid(
        (1..=MAX_ACTOR_CALLS_PER_MINUTE).contains(&next.actor_calls_per_minute)
            && (1..=MAX_ACTOR_CALLS_PER_MINUTE).contains(&next.actor_qualifications_per_minute)
            && next.reserved_active_qualifications <= 100_000
            && (1..=MAX_INFLIGHT_LIMIT).contains(&next.max_inflight_authorizations)
            && (1..=MAX_INFLIGHT_LIMIT).contains(&next.max_inflight_qualifications)
            && (1..=MAX_INFLIGHT_LIMIT).contains(&next.max_inflight_product_calls)
            && next.max_full_claims >= min_full
            && next.max_full_claims <= store::MAX_ALLOWED_FULL_CLAIMS
            && next.max_operations >= next.max_full_claims
            && next.max_operations <= store::MAX_ALLOWED_OPERATIONS
            && (store::MIN_PRE_APPLY_TOMBSTONE_TTL_MS..=store::MAX_PRE_APPLY_TOMBSTONE_TTL_MS)
                .contains(&next.pre_apply_tombstone_ttl_ms)
            && next.sns_failure_cooldown_ms <= MAX_SNS_COOLDOWN_MS,
        "membership limits",
    )
}

/// Update extended operational limits, tombstone TTL, and lease renewal certification mode.
#[ic_cdk::update(guard = "guard_limits")]
fn admin_set_limits(next: MembershipLimits) -> DmsgResult<()> {
    store::check_admin(ic_cdk::api::msg_caller())?;
    let mut c = store::config();
    check_limits(&c, &next)?;
    c.limits = next;
    store::save_config(&c);
    Ok(())
}

#[ic_cdk::query(guard = "guard_limits")]
fn validate_admin_set_limits(next: MembershipLimits) -> Validation {
    store::with_config(|c| {
        validation(check_limits(c, &next).map(|()| {
            format!(
                "Set membership limits: actor {}/min, actor_qual {}/min, reserved_active {}, inflight ({}/{}/{}), max_full {}, max_ops {}, pre_apply_tombstone_ttl {} ms, sns_cooldown {} ms, certify_lease_renewals {}.{}",
                next.actor_calls_per_minute,
                next.actor_qualifications_per_minute,
                next.reserved_active_qualifications,
                next.max_inflight_authorizations,
                next.max_inflight_qualifications,
                next.max_inflight_product_calls,
                next.max_full_claims,
                next.max_operations,
                next.pre_apply_tombstone_ttl_ms,
                next.sns_failure_cooldown_ms,
                next.certify_lease_renewals,
                admin::unchanged(c.limits != next, "Already set"),
            )
        }))
    })
}

fn check_home_pause(c: &Config, user_home: Principal) -> DmsgResult<()> {
    authenticated(user_home)?;
    let _ = c.commerce(user_home)?;
    Ok(())
}

/// Pause or resume new PANDA admissions for one registered `user_home`; existing claims keep refreshing.
#[ic_cdk::update(guard = "guard_home_pause")]
fn admin_set_home_paused(user_home: Principal, paused: bool) -> DmsgResult<()> {
    store::check_admin(ic_cdk::api::msg_caller())?;
    let mut c = store::config();
    check_home_pause(&c, user_home)?;
    match (paused, c.paused_homes.binary_search(&user_home)) {
        (true, Err(pos)) => {
            c.paused_homes.insert(pos, user_home);
            store::save_config(&c);
        }
        (false, Ok(pos)) => {
            c.paused_homes.remove(pos);
            store::save_config(&c);
        }
        _ => {}
    }
    Ok(())
}

#[ic_cdk::query(guard = "guard_home_pause")]
fn validate_admin_set_home_paused(user_home: Principal, paused: bool) -> Validation {
    store::with_config(|c| {
        validation(check_home_pause(c, user_home).map(|()| {
            let action = if paused { "Pause" } else { "Resume" };
            let changed = c.is_home_paused(user_home) != paused;
            format!(
                "{action} new PANDA admissions for user home {user_home}.{}",
                admin::unchanged(changed, "Already set"),
            )
        }))
    })
}

/// Governance retirement of an unresolved `Applying` claim after its entire contract end `E` has elapsed.
#[ic_cdk::update(guard = "guard_hash")]
fn admin_retire_applying(id: Hash) -> DmsgResult<PandaClaimView> {
    store::check_admin(ic_cdk::api::msg_caller())?;
    let at = nanos_to_millis(ic_cdk::api::time());
    store::ensure_promoted(id);
    let old = store::load(id)?;
    let mut c = old.clone();
    c.retire_applying(at)?;
    store::update_claim(&mut c, &old, at, true);
    Ok(c.view)
}

#[ic_cdk::query(guard = "guard_hash")]
fn validate_admin_retire_applying(id: Hash) -> Validation {
    let at = nanos_to_millis(ic_cdk::api::time());
    validation((|| {
        let hot = store::load_hot(id)?;
        ensure(
            hot.status() == PandaClaimStatus::Applying,
            Error::VersionConflict,
        )?;
        ensure(at >= hot.expires_at_ms, Error::Forbidden)?;
        Ok(format!(
            "Retire unresolved Applying claim {} whose contract ended at {} ms.",
            admin::hex(id.as_slice()),
            hot.expires_at_ms,
        ))
    })())
}
