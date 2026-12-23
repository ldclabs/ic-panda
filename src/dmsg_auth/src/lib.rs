//! First-party single-passkey identities and renewable hardware sessions.
mod sig_map;
mod state;
mod store;

use candid::Principal;
use dmsg_protocol::{authenticated, validate_ed25519_key};
use dmsg_runtime::admin::{self, Validation, validation};
use dmsg_types::{
    Error, Hash, MINUTE, NANOS_PER_MILLISECOND, Result as AuthResult, auth::*, ensure,
    nanos_to_millis,
};
use ic_cdk::api::msg_arg_data;
use sig_map::{
    MAX_PRUNE_PER_SWEEP, SIGNATURE_TTL_MS, SignatureMap, canister_sig_public_key_der,
    delegation_message_hash, hash_seed,
};
use std::{cell::RefCell, time::Duration};
use store::*;

const MAX_EMPTY_ARG: usize = 16;
const MAX_SMALL_ARG: usize = 512;
const MAX_AUTH_ARG: usize = 24 * 1024;
const INIT_RETRY_MIN_SECS: u64 = 10;
const INIT_RETRY_MAX_SECS: u64 = 300;
const CLEANUP_SWEEP_BATCH: usize = 256;

thread_local! {
    static SIGNATURES: RefCell<SignatureMap> = RefCell::new(SignatureMap::default());
}

fn guard_arg_size(max: usize) -> std::result::Result<(), String> {
    if ic0::msg_arg_data_size() <= max {
        Ok(())
    } else {
        Err("argument too large".into())
    }
}

fn guard_device_empty() -> std::result::Result<(), String> {
    if !state::is_self_authenticating(ic_cdk::api::msg_caller()) {
        return Err("self-authenticating caller required".into());
    }
    guard_arg_size(MAX_EMPTY_ARG)
}

fn guard_device_small() -> std::result::Result<(), String> {
    if !state::is_self_authenticating(ic_cdk::api::msg_caller()) {
        return Err("self-authenticating caller required".into());
    }
    guard_arg_size(MAX_SMALL_ARG)
}

fn guard_device_auth() -> std::result::Result<(), String> {
    if !state::is_self_authenticating(ic_cdk::api::msg_caller()) {
        return Err("self-authenticating caller required".into());
    }
    guard_arg_size(MAX_AUTH_ARG)
}

fn guard_small_arg() -> std::result::Result<(), String> {
    guard_arg_size(MAX_SMALL_ARG)
}

fn guard_admin_small() -> std::result::Result<(), String> {
    let caller = ic_cdk::api::msg_caller();
    if with_config(|cfg| admin::check_admin(caller, cfg.governance).is_err()) {
        return Err("forbidden".into());
    }
    guard_arg_size(MAX_SMALL_ARG)
}

fn publish() {
    SIGNATURES.with_borrow(|s| ic_cdk::api::certified_data_set(s.certified_root()));
}

fn schedule_cleanup(now_ns: u64) {
    let next_sig = SIGNATURES.with_borrow(|s| s.next_expiration());
    let next_transient = TRANSIENT.with_borrow(|t| {
        if t.used_scan_from.is_some() {
            return Some(now_ns);
        }
        let pending = t
            .expirations
            .first()
            .map(|&(ms, _)| ms.saturating_mul(NANOS_PER_MILLISECOND));
        let used = t
            .used_expirations
            .first()
            .map(|&(ms, _)| ms.saturating_mul(NANOS_PER_MILLISECOND));
        let grant = t
            .grant_expirations
            .first()
            .map(|&(ms, _)| ms.saturating_mul(NANOS_PER_MILLISECOND));
        [pending, used, grant].into_iter().flatten().min()
    });
    let Some(target_ns) = [next_sig, next_transient].into_iter().flatten().min() else {
        if let Some((_, old)) = TRANSIENT.with_borrow_mut(|t| t.cleanup_timer.take()) {
            ic_cdk_timers::clear_timer(old);
        }
        return;
    };
    let old_timer = TRANSIENT.with_borrow_mut(|t| {
        if let Some((scheduled, _)) = t.cleanup_timer
            && scheduled <= target_ns
        {
            return Err(());
        }
        Ok(t.cleanup_timer.take().map(|(_, id)| id))
    });
    let Ok(old_timer) = old_timer else {
        return;
    };
    if let Some(old) = old_timer {
        ic_cdk_timers::clear_timer(old);
    }
    let delay_ns = target_ns.saturating_sub(now_ns).max(1_000_000_000);
    let timer_id = ic_cdk_timers::set_timer(Duration::from_nanos(delay_ns), async {
        TRANSIENT.with_borrow_mut(|t| t.cleanup_timer = None);
        let now_ns = ic_cdk::api::time();
        let now_ms = nanos_to_millis(now_ns);
        let removed_sigs =
            SIGNATURES.with_borrow_mut(|s| s.prune_expired(now_ns, MAX_PRUNE_PER_SWEEP));
        if removed_sigs > 0 {
            publish();
        }
        prune_grants(now_ms, CLEANUP_SWEEP_BATCH);
        state::prune_pending(now_ms, CLEANUP_SWEEP_BATCH);
        restore_used_challenges(CLEANUP_SWEEP_BATCH);
        prune_used_challenges(now_ms, CLEANUP_SWEEP_BATCH);
        schedule_cleanup(now_ns);
    });
    TRANSIENT.with_borrow_mut(|t| t.cleanup_timer = Some((target_ns, timer_id)));
}

#[cfg(target_arch = "wasm32")]
fn wasm_memory_bytes() -> u64 {
    core::arch::wasm32::memory_size(0) as u64 * 65_536
}

#[cfg(not(target_arch = "wasm32"))]
fn wasm_memory_bytes() -> u64 {
    0
}

fn initialize_salt(delay_secs: u64) {
    ic_cdk_timers::set_timer(Duration::from_secs(delay_secs), async move {
        let random = ic_cdk_management_canister::raw_rand().await;
        let mut cfg = config();
        if cfg.salt.is_some() {
            return;
        }
        match random.ok().and_then(|b| <[u8; 32]>::try_from(b).ok()) {
            Some(bytes) => {
                cfg.salt = Some(Hash::new(bytes));
                save_config(cfg);
            }
            None => {
                let next = delay_secs
                    .saturating_mul(2)
                    .clamp(INIT_RETRY_MIN_SECS, INIT_RETRY_MAX_SECS);
                initialize_salt(next);
            }
        }
    });
}

#[ic_cdk::init]
fn init(input: AuthInit) {
    authenticated(input.governance).expect("governance");
    state::validate_limits(&input.limits).expect("limits");
    if let Some(key) = input.admission_key {
        validate_ed25519_key(key.as_slice()).expect("admission key");
    }
    save_config(Config {
        schema: 1,
        governance: input.governance,
        salt: None,
        nonce: 0,
        admission_key: input.admission_key,
        limits: input.limits.into(),
        day: 0,
        registered: 0,
        delegation_ttl_ms: None,
    });
    publish();
    initialize_salt(0);
}

#[ic_cdk::pre_upgrade]
fn pre_upgrade() {
    persist_nonce();
}

#[ic_cdk::post_upgrade]
fn post_upgrade() {
    let start = ic_cdk::api::performance_counter(0);
    let (schema, nonce, needs_salt) =
        with_config(|cfg| (cfg.schema, cfg.nonce, cfg.salt.is_none()));
    assert_eq!(schema, 1, "auth stable schema");
    TRANSIENT.with_borrow_mut(|t| t.nonce = Some(nonce));
    start_used_challenge_restore();
    publish();
    if needs_salt {
        initialize_salt(0);
    }
    schedule_cleanup(ic_cdk::api::time());
    let instructions = ic_cdk::api::performance_counter(0).saturating_sub(start);
    let wasm_memory_bytes = wasm_memory_bytes();
    ic_cdk::println!(
        "dmsg_auth upgrade: instructions={instructions} wasm_memory_bytes={wasm_memory_bytes}"
    );
}

#[ic_cdk::inspect_message]
fn inspect_message() {
    let caller = ic_cdk::api::msg_caller();
    let now_ns = ic_cdk::api::time();
    let now = nanos_to_millis(now_ns);
    let len = ic0::msg_arg_data_size();
    let method = ic_cdk::api::msg_method_name();
    let allowed = match method.as_str() {
        "renew" => {
            len <= MAX_EMPTY_ARG
                && state::inspect_renew(caller, now, |grant| signature_present(grant, now_ns))
        }
        "logout" => len <= MAX_EMPTY_ARG && state::inspect_logout(caller),
        "prepare_challenge" => {
            len <= MAX_SMALL_ARG && state::inspect_prepare(caller, now, &msg_arg_data())
        }
        "register" => {
            len <= MAX_AUTH_ARG
                && state::inspect_complete_v1(
                    caller,
                    ic_cdk::api::canister_self(),
                    AuthAction::Register,
                    now,
                    &msg_arg_data(),
                )
        }
        "login" => {
            len <= MAX_AUTH_ARG
                && state::inspect_complete_v1(
                    caller,
                    ic_cdk::api::canister_self(),
                    AuthAction::Login,
                    now,
                    &msg_arg_data(),
                )
        }
        "logout_all" => {
            len <= MAX_AUTH_ARG
                && state::inspect_complete_v1(
                    caller,
                    ic_cdk::api::canister_self(),
                    AuthAction::LogoutAll,
                    now,
                    &msg_arg_data(),
                )
        }
        "register_v2" => {
            len <= MAX_AUTH_ARG
                && state::inspect_register_v2(
                    caller,
                    ic_cdk::api::canister_self(),
                    now,
                    &msg_arg_data(),
                )
        }
        "login_v2" => {
            len <= MAX_AUTH_ARG
                && state::inspect_auth_v2(
                    caller,
                    ic_cdk::api::canister_self(),
                    AuthAction::Login,
                    now,
                    &msg_arg_data(),
                )
        }
        "logout_all_v2" => {
            len <= MAX_AUTH_ARG
                && state::inspect_auth_v2(
                    caller,
                    ic_cdk::api::canister_self(),
                    AuthAction::LogoutAll,
                    now,
                    &msg_arg_data(),
                )
        }
        "admin_set_limits"
        | "admin_set_admission_key"
        | "admin_set_android_signers"
        | "admin_set_delegation_ttl" => {
            len <= MAX_SMALL_ARG
                && with_config(|cfg| admin::check_admin(caller, cfg.governance).is_ok())
        }
        _ => false,
    };
    if allowed {
        ic_cdk::api::accept_message();
    }
}

fn signature_present(grant: &LiveGrant, now_ns: u64) -> bool {
    SIGNATURES.with_borrow(|s| s.contains(&grant.seed_hash, &grant.msg_hash, now_ns))
}

fn issue(grant: state::IssuedGrant, now_ns: u64, now_ms: u64) -> AuthResult<u64> {
    let seed = with_config(|cfg| state::seed(cfg, &grant.identity))?;
    let seed_hash = hash_seed(&seed);
    let msg_hash = delegation_message_hash(&grant.public, grant.expiration);
    let previous = record_grant(
        grant.caller,
        LiveGrant {
            renewed_at: grant.renewed_at,
            expiration: grant.expiration,
            seed_hash,
            msg_hash,
            sig_expires_at_ms: now_ms.saturating_add(SIGNATURE_TTL_MS),
        },
        now_ms,
    );
    SIGNATURES.with_borrow_mut(|s| {
        if let Some(old) = previous
            && (old.seed_hash, old.msg_hash) != (seed_hash, msg_hash)
        {
            s.delete(&old.seed_hash, &old.msg_hash);
        }
        s.add_signature(seed_hash, msg_hash, now_ns);
    });
    publish();
    schedule_cleanup(now_ns);
    Ok(grant.expiration)
}

fn revoke_witnesses(grants: &[LiveGrant]) {
    let changed = SIGNATURES.with_borrow_mut(|s| {
        let mut any = false;
        for grant in grants {
            if s.delete(&grant.seed_hash, &grant.msg_hash) {
                any = true;
            }
        }
        any
    });
    if changed {
        publish();
    }
}

#[ic_cdk::query(guard = "guard_small_arg")]
fn issue_challenge(input: StatelessChallengeRequest) -> AuthResult<AuthChallenge> {
    let caller = ic_cdk::api::msg_caller();
    let now = nanos_to_millis(ic_cdk::api::time());
    state::issue_challenge(caller, ic_cdk::api::canister_self(), input, now)
}

#[ic_cdk::query(guard = "guard_small_arg")]
fn issue_challenge_v3(input: StatelessChallengeRequest) -> AuthResult<AuthChallenge> {
    let caller = ic_cdk::api::msg_caller();
    let now = nanos_to_millis(ic_cdk::api::time());
    state::issue_challenge_v3(caller, ic_cdk::api::canister_self(), input, now)
}

#[ic_cdk::update(guard = "guard_device_small")]
fn prepare_challenge(input: ChallengeRequest) -> AuthResult<AuthChallenge> {
    let caller = ic_cdk::api::msg_caller();
    let now_ns = ic_cdk::api::time();
    let now = nanos_to_millis(now_ns);
    let challenge = state::prepare(caller, ic_cdk::api::canister_self(), input, now)?;
    schedule_cleanup(now_ns);
    Ok(challenge)
}

#[ic_cdk::update(guard = "guard_device_auth")]
fn register(input: RegisterPasskey) -> AuthResult<u64> {
    let caller = ic_cdk::api::msg_caller();
    let now_ns = ic_cdk::api::time();
    let now = nanos_to_millis(now_ns);
    let grant = state::register(caller, ic_cdk::api::canister_self(), input, now)?;
    issue(grant, now_ns, now)
}

#[ic_cdk::update(guard = "guard_device_auth")]
fn register_v2(input: RegisterPasskeyV2) -> AuthResult<u64> {
    let caller = ic_cdk::api::msg_caller();
    let now_ns = ic_cdk::api::time();
    let now = nanos_to_millis(now_ns);
    let grant = state::register_v2(caller, ic_cdk::api::canister_self(), input, now)?;
    issue(grant, now_ns, now)
}

#[ic_cdk::update(guard = "guard_device_auth")]
fn login(input: AuthenticatePasskey) -> AuthResult<u64> {
    let caller = ic_cdk::api::msg_caller();
    let now_ns = ic_cdk::api::time();
    let now = nanos_to_millis(now_ns);
    let grant = state::login(caller, input, now)?;
    issue(grant, now_ns, now)
}

#[ic_cdk::update(guard = "guard_device_auth")]
fn login_v2(input: AuthenticatePasskeyV2) -> AuthResult<u64> {
    let caller = ic_cdk::api::msg_caller();
    let now_ns = ic_cdk::api::time();
    let now = nanos_to_millis(now_ns);
    let grant = state::login_v2(caller, ic_cdk::api::canister_self(), input, now)?;
    issue(grant, now_ns, now)
}

#[ic_cdk::update(guard = "guard_device_empty")]
fn renew() -> AuthResult<u64> {
    let caller = ic_cdk::api::msg_caller();
    let now_ns = ic_cdk::api::time();
    let now = nanos_to_millis(now_ns);
    let grant = state::renew(caller, now, |grant| signature_present(grant, now_ns))?;
    issue(grant, now_ns, now)
}

#[ic_cdk::update(guard = "guard_device_empty")]
fn logout() -> AuthResult<()> {
    if let Some(grant) = state::logout(ic_cdk::api::msg_caller())? {
        revoke_witnesses(&[grant]);
    }
    Ok(())
}

#[ic_cdk::update(guard = "guard_device_auth")]
fn logout_all(input: AuthenticatePasskey) -> AuthResult<()> {
    let caller = ic_cdk::api::msg_caller();
    let now = nanos_to_millis(ic_cdk::api::time());
    let removed = state::logout_all(caller, input, now)?;
    revoke_witnesses(&removed);
    Ok(())
}

#[ic_cdk::update(guard = "guard_device_auth")]
fn logout_all_v2(input: AuthenticatePasskeyV2) -> AuthResult<()> {
    let caller = ic_cdk::api::msg_caller();
    let now_ns = ic_cdk::api::time();
    let now = nanos_to_millis(now_ns);
    let removed = state::logout_all_v2(caller, ic_cdk::api::canister_self(), input, now)?;
    revoke_witnesses(&removed);
    schedule_cleanup(now_ns);
    Ok(())
}

#[ic_cdk::query(guard = "guard_small_arg")]
fn get_delegation(public_key: serde_bytes::ByteBuf) -> AuthResult<AuthDelegation> {
    let caller = ic_cdk::api::msg_caller();
    state::require_device_caller(caller)?;
    ensure(public_key.len() == 91, Error::IntegrityFailed)?;
    ensure(
        Principal::self_authenticating(&public_key) == caller,
        Error::Forbidden,
    )?;
    let session = session(caller).ok_or(Error::AuthRequired)?;
    ensure(session.public == public_key, Error::IntegrityFailed)?;
    let now_ns = ic_cdk::api::time();
    // An over-budget renewal can be rejected at ingress without a Candid reply.
    let missing_witness = || {
        if state::renewal_budget_available(caller, nanos_to_millis(now_ns)) {
            Error::Unavailable("delegation signature expired; renew".into())
        } else {
            Error::QuotaExceeded
        }
    };
    let grant = live_grant(caller).ok_or_else(missing_witness)?;
    ensure(now_ns < grant.expiration, Error::Expired)?;
    let certificate = ic_cdk::api::data_certificate()
        .ok_or_else(|| Error::Unavailable("data certificate unavailable".into()))?;
    let signature = SIGNATURES
        .with_borrow(|s| s.cbor_signature(&grant.seed_hash, &grant.msg_hash, &certificate, now_ns))
        .ok_or_else(missing_witness)?;
    let seed = with_config(|cfg| state::seed(cfg, &session.identity))?;
    let user_key = canister_sig_public_key_der(ic_cdk::api::canister_self(), &seed);
    Ok(AuthDelegation {
        user_key: user_key.into(),
        public_key,
        expiration: grant.expiration,
        signature: signature.into(),
    })
}

#[ic_cdk::query]
fn auth_stats() -> AuthStats {
    let now = nanos_to_millis(ic_cdk::api::time());
    let (ready, admission_required, limits) = with_config(|cfg| {
        (
            cfg.salt.is_some(),
            cfg.admission_key.is_some(),
            AuthLimits::from(cfg.limits.clone()),
        )
    });
    AuthStats {
        identities: IDENTITIES.with_borrow(|m| m.len()),
        sessions: SESSIONS.with_borrow(|m| m.len()),
        challenges: state::live_pending_count(now),
        ready,
        admission_required,
        limits,
        stable_pages: ic_cdk::api::stable_size(),
        cycles: ic_cdk::api::canister_cycle_balance(),
    }
}

#[ic_cdk::query]
fn auth_runtime_stats() -> AuthRuntimeStats {
    let now = nanos_to_millis(ic_cdk::api::time());
    let signatures = SIGNATURES.with_borrow(|s| s.len() as u64);
    state::runtime_stats(now, signatures)
}

#[ic_cdk::query]
fn delegation_ttl_ms() -> u64 {
    with_config(state::delegation_ttl_ms)
}

#[ic_cdk::update(guard = "guard_admin_small")]
fn admin_set_limits(limits: AuthLimits) -> AuthResult<()> {
    let caller = ic_cdk::api::msg_caller();
    let mut cfg = config();
    admin::check_admin(caller, cfg.governance)?;
    state::validate_limits(&limits)?;
    cfg.limits = limits.into();
    save_config(cfg);
    Ok(())
}

#[ic_cdk::query(guard = "guard_small_arg")]
fn validate_admin_set_limits(limits: AuthLimits) -> Validation {
    validation(state::validate_limits(&limits).map(|()| {
        let fresh = with_config(|cfg| AuthLimits::from(cfg.limits.clone()) != limits);
        format!(
            "Set authentication budgets: {limits:?}.{}",
            admin::unchanged(fresh, "Matches current limits")
        )
    }))
}

#[ic_cdk::update(guard = "guard_admin_small")]
fn admin_set_admission_key(key: Option<Hash>) -> AuthResult<()> {
    let caller = ic_cdk::api::msg_caller();
    let mut cfg = config();
    admin::check_admin(caller, cfg.governance)?;
    if let Some(key) = key {
        validate_ed25519_key(key.as_slice())?;
    }
    cfg.admission_key = key;
    save_config(cfg);
    Ok(())
}

#[ic_cdk::query(guard = "guard_small_arg")]
fn validate_admin_set_admission_key(key: Option<Hash>) -> Validation {
    validation((|| {
        if let Some(key) = key {
            validate_ed25519_key(key.as_slice())?;
        }
        let fresh = with_config(|cfg| cfg.admission_key != key);
        let rendered = match key {
            Some(k) => admin::hex(k.as_slice()),
            None => "none (open registration)".into(),
        };
        Ok(format!(
            "Set auth registration admission key: {rendered}.{}",
            admin::unchanged(fresh, "Already configured")
        ))
    })())
}

#[ic_cdk::query]
fn android_signers() -> Vec<Hash> {
    store::android_signers()
}

#[ic_cdk::update(guard = "guard_admin_small")]
fn admin_set_android_signers(signers: Vec<Hash>) -> AuthResult<()> {
    let caller = ic_cdk::api::msg_caller();
    with_config(|cfg| admin::check_admin(caller, cfg.governance))?;
    dmsg_protocol::passkey::validate_android_signers(&signers)?;
    save_android_signers(signers);
    Ok(())
}

#[ic_cdk::query(guard = "guard_small_arg")]
fn validate_admin_set_android_signers(signers: Vec<Hash>) -> Validation {
    validation(
        dmsg_protocol::passkey::validate_android_signers(&signers).map(|()| {
            let fresh = with_android_signers(|current| current != signers.as_slice());
            let hexes: Vec<String> = signers.iter().map(|h| admin::hex(h.as_slice())).collect();
            format!(
                "Replace Android Passkey certificate allowlist with {} entries: [{}].{}",
                signers.len(),
                hexes.join(", "),
                admin::unchanged(fresh, "Matches current allowlist")
            )
        }),
    )
}

#[ic_cdk::update(guard = "guard_admin_small")]
fn admin_set_delegation_ttl(ttl_ms: u64) -> AuthResult<()> {
    let caller = ic_cdk::api::msg_caller();
    let mut cfg = config();
    admin::check_admin(caller, cfg.governance)?;
    state::validate_delegation_ttl(ttl_ms)?;
    cfg.delegation_ttl_ms = Some(ttl_ms);
    save_config(cfg);
    Ok(())
}

#[ic_cdk::query(guard = "guard_small_arg")]
fn validate_admin_set_delegation_ttl(ttl_ms: u64) -> Validation {
    validation(state::validate_delegation_ttl(ttl_ms).map(|()| {
        let fresh = with_config(|cfg| state::delegation_ttl_ms(cfg) != ttl_ms);
        let hours = ttl_ms / (60 * MINUTE);
        let rem_ms = ttl_ms % (60 * MINUTE);
        format!(
            "Set auth delegation TTL to {ttl_ms} ms ({hours}h{rem}).{}",
            admin::unchanged(fresh, "Matches current TTL"),
            rem = if rem_ms == 0 {
                String::new()
            } else {
                format!(" +{rem_ms}ms")
            }
        )
    }))
}

ic_cdk::export_candid!();
