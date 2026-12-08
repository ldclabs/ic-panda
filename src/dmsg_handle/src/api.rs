use crate::{
    calls::{
        AuthGuard, ChargeGuard, RETRY_COMMIT, RETRY_RECONCILE, auth_failures_in_minute,
        check_auth_failure_budget, check_handle_transfer_cooldown, check_op_retry_cooldown,
        check_reg_failure_quota, check_transfer_quota, clear_op_retry, is_caller_auth_failure,
        record_auth_failure, record_handle_transfer, record_op_retry, record_reg_failure,
        record_transfer,
    },
    stable_codec::{HotState, MAX_ERROR_BYTES, truncate_utf8},
    store::*,
};
use candid::{CandidType, Nat, Principal};
use dmsg_protocol::{agent::*, *};
use dmsg_runtime::admin::{self, Validation, hex, validation};
use dmsg_runtime::storage::MapExt;
use dmsg_runtime::{self as stable};
use dmsg_types::{
    AccountId, CertifiedBatch, Environment, Error, Hash, MAX_BATCH, Result as HandleResult, ensure,
    ensure_valid, handle::*, millis_to_nanos, nanos_to_millis,
};
use icrc_ledger_types::{
    icrc1::account::Account,
    icrc2::transfer_from::{TransferFromArgs, TransferFromError},
};
#[cfg(target_arch = "wasm32")]
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::marker::PhantomData;
#[cfg(target_arch = "wasm32")]
use std::time::Duration;

// Pre-decode Candid payload bounds checked without copying oversized arguments.
const MAX_EMPTY_ARG: usize = 16;
const MAX_SMALL_ARG: usize = 256;
const MAX_RETIRE_ARG: usize = 512;
const MAX_REGISTER_ARG: usize = 1_024;
const MAX_TRANSFER_ARG: usize = 1_536;
const MAX_HOMES_ARG: usize = 8_192; // 256 Candid principals of up to 29 bytes each.
const MAX_BATCH_QUERY_ARG: usize = 4_096;
const MAX_IMPORT_ARG: usize = 192 * 1024;

// Bounded background execution budgets (well below IC's 40B single-slice limit).
const UPGRADE_MIGRATION_INSTRUCTIONS: u64 = 20_000_000_000;
#[cfg(target_arch = "wasm32")]
const TIMER_INSTRUCTIONS: u64 = 15_000_000_000;
const PRUNE_INSTRUCTIONS: u64 = 20_000_000_000;
const MIGRATION_BATCH: usize = 1_024;
#[cfg(target_arch = "wasm32")]
const TIMER_PRUNE_BATCH: usize = 512;
const MAX_PRUNE_LIMIT: u32 = 4_096;

/// Marker return type for `manual_reply = true` queries that write pre-encoded
/// Candid bytes directly via `ic_cdk::api::msg_reply`, avoiding double serialization
/// while preserving the exported Candid return type `T`.
pub(crate) struct PreEncoded<T>(PhantomData<T>);

impl<T> PreEncoded<T> {
    fn reply_raw(bytes: &[u8]) -> Self {
        #[cfg(target_arch = "wasm32")]
        ic_cdk::api::msg_reply(bytes);
        #[cfg(not(target_arch = "wasm32"))]
        let _ = bytes;
        Self(PhantomData)
    }

    fn reply_result<V: CandidType>(res: HandleResult<Vec<u8>>) -> PreEncoded<HandleResult<V>> {
        match res {
            Ok(encoded) => PreEncoded::reply_raw(&encoded),
            Err(err) => {
                let encoded = candid::encode_one(Err::<V, Error>(err)).expect("encode error reply");
                PreEncoded::reply_raw(&encoded)
            }
        }
    }
}

impl<T: CandidType> CandidType for PreEncoded<T> {
    fn _ty() -> candid::types::Type {
        T::_ty()
    }

    fn idl_serialize<S: candid::types::Serializer>(
        &self,
        _serializer: S,
    ) -> std::result::Result<(), S::Error> {
        unreachable!("PreEncoded uses manual_reply")
    }
}

thread_local! {
    #[cfg(target_arch = "wasm32")]
    static MIGRATION_TIMER_ACTIVE: Cell<bool> = const { Cell::new(false) };
    #[cfg(target_arch = "wasm32")]
    static NEXT_CLEANUP_TIMER: Cell<Option<(ic_cdk_timers::TimerId, u64)>> = const { Cell::new(None) };
}

fn arg_size() -> usize {
    #[cfg(target_arch = "wasm32")]
    {
        ic0::msg_arg_data_size()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        0
    }
}

fn guard_size(max: usize) -> std::result::Result<(), String> {
    if arg_size() <= max {
        Ok(())
    } else {
        Err("request payload exceeds limit".into())
    }
}

fn guard_empty_arg() -> std::result::Result<(), String> {
    guard_size(MAX_EMPTY_ARG)
}

fn guard_small_arg() -> std::result::Result<(), String> {
    guard_size(MAX_SMALL_ARG)
}

fn guard_retire_arg() -> std::result::Result<(), String> {
    guard_size(MAX_RETIRE_ARG)
}

fn guard_register_arg() -> std::result::Result<(), String> {
    guard_size(MAX_REGISTER_ARG)
}

fn guard_transfer_arg() -> std::result::Result<(), String> {
    guard_size(MAX_TRANSFER_ARG)
}

fn guard_homes_arg() -> std::result::Result<(), String> {
    guard_size(MAX_HOMES_ARG)
}

fn guard_batch_query_arg() -> std::result::Result<(), String> {
    guard_size(MAX_BATCH_QUERY_ARG)
}

fn guard_import_arg() -> std::result::Result<(), String> {
    guard_size(MAX_IMPORT_ARG)
}

fn now() -> u64 {
    nanos_to_millis(ic_cdk::api::time())
}

fn total_instructions() -> u64 {
    #[cfg(target_arch = "wasm32")]
    {
        ic_cdk::api::performance_counter(1)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        0
    }
}

fn within_instructions(limit: u64) -> bool {
    total_instructions() < limit
}

fn liquid_cycles() -> u128 {
    #[cfg(target_arch = "wasm32")]
    {
        ic_cdk::api::canister_liquid_cycle_balance()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        u128::MAX
    }
}

fn check_liquid_cycles(limits: &HandleLimits) -> HandleResult<()> {
    if limits.min_liquid_cycles == 0 {
        return Ok(());
    }
    ensure(
        liquid_cycles() >= limits.min_liquid_cycles,
        Error::Unavailable("insufficient canister liquid cycles".into()),
    )
}

fn check_admin(caller: Principal) -> HandleResult<()> {
    admin::check_admin(caller, with_cfg(|c| c.init.governance))
}

fn check_not_paused(limits: &HandleLimits) -> HandleResult<()> {
    ensure(
        !limits.paused,
        Error::Unavailable("handle writes are paused".into()),
    )
}

fn check_intent(
    i: &HandleIntent,
    action: HandleAction,
    canister_id: Principal,
) -> HandleResult<()> {
    ensure(
        i.handle_canister == canister_id
            && i.action == action
            && normalize_handle(&i.handle)? == i.handle,
        Error::IntegrityFailed,
    )?;
    nonzero(i.op_id.as_slice())?;
    nonzero(i.account_id.as_slice())
}

fn user_home(cached: &CachedConfig, account: &AccountId) -> HandleResult<Principal> {
    cached.user_home(account).ok_or(Error::NotFound)
}

fn check_home_active(cached: &CachedConfig, home: Principal) -> HandleResult<()> {
    ensure(
        !cached.is_home_paused(home),
        Error::Unavailable("user home is paused".into()),
    )
}

// Returns false when the home is already listed.
fn check_home(init: &HandleInit, home: Principal) -> HandleResult<bool> {
    check_user_home(
        &init.environment,
        &init.issuer_namespace,
        &init.user_homes,
        home,
    )
}

async fn consume(home: Principal, i: &HandleIntent) -> HandleResult<()> {
    let r: HandleResult<()> = stable::call(home, "consume_handle_authorization", (i,)).await?;
    r
}

fn check_registration_homes(init: &HandleInit, homes: &[Principal]) -> HandleResult<()> {
    let mut seen = BTreeSet::new();
    ensure_valid(
        homes
            .iter()
            .all(|h| init.user_homes.contains(h) && seen.insert(*h)),
        "registration homes must be distinct listed user homes",
    )
}

fn is_governance_default_account(account: &Account, governance: Principal) -> bool {
    account.owner == governance && account.effective_subaccount() == &[0; 32]
}

// Charges pay the revenue account directly; the registry holds no funds.
fn check_revenue(
    account: &Account,
    canister_id: Principal,
    governance: Principal,
    environment: &Environment,
) -> HandleResult<()> {
    ensure_valid(
        authenticated(account.owner).is_ok() && account.owner != canister_id,
        "revenue account",
    )?;
    if *environment == Environment::Production {
        ensure_valid(
            !is_governance_default_account(account, governance),
            "revenue account cannot be governance default subaccount",
        )?;
    }
    Ok(())
}

fn check_fee(fee: u128) -> HandleResult<()> {
    ensure(fee < MIN_HANDLE_PRICE, Error::FeeBlocked)
}

fn check_bucket_capacity(bucket: u32, max_bucket_names: u32) -> HandleResult<()> {
    ensure(
        bucket_has_room(bucket, max_bucket_names),
        Error::QuotaExceeded,
    )
}

fn events_need_prune(h: &HotState, max_retained_events: u64) -> bool {
    max_retained_events > 0 && h.events_len.saturating_sub(h.events_floor) > max_retained_events
}

fn sync_cleanup_timer(at: u64) {
    #[cfg(target_arch = "wasm32")]
    {
        let max_events = with_cfg(|c| c.limits.max_retained_events);
        let h = hot();
        let due = if events_need_prune(&h, max_events) {
            Some(at)
        } else {
            next_expiry_ms()
        };
        let Some(due) = due else {
            if let Some((id, _)) = NEXT_CLEANUP_TIMER.take() {
                ic_cdk_timers::clear_timer(id);
            }
            return;
        };
        if let Some((_, scheduled_at)) = NEXT_CLEANUP_TIMER.get()
            && scheduled_at <= due
        {
            return;
        }
        if let Some((id, _)) = NEXT_CLEANUP_TIMER.take() {
            ic_cdk_timers::clear_timer(id);
        }
        let delay = Duration::from_millis(due.saturating_sub(at));
        let id = ic_cdk_timers::set_timer(delay, async {
            NEXT_CLEANUP_TIMER.set(None);
            run_cleanup_tick();
        });
        NEXT_CLEANUP_TIMER.set(Some((id, due)));
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = at;
    }
}

#[cfg(target_arch = "wasm32")]
fn run_cleanup_tick() {
    let at = now();
    let max_events = with_cfg(|c| c.limits.max_retained_events);
    prune_expired(at, TIMER_PRUNE_BATCH, max_events, || {
        within_instructions(TIMER_INSTRUCTIONS)
    });
    sync_cleanup_timer(at);
}

fn schedule_migration_timer() {
    #[cfg(target_arch = "wasm32")]
    {
        if MIGRATION_TIMER_ACTIVE.replace(true) {
            return;
        }
        ic_cdk_timers::set_timer(Duration::ZERO, async {
            MIGRATION_TIMER_ACTIVE.set(false);
            run_migration_tick();
        });
    }
}

#[cfg(target_arch = "wasm32")]
fn run_migration_tick() {
    let mut c = cfg();
    if !c.migration.is_pending() {
        return;
    }
    let mut dirty = false;
    while c.migration.is_pending() && within_instructions(TIMER_INSTRUCTIONS) {
        if !step_migration(&mut c, MIGRATION_BATCH, || {
            within_instructions(TIMER_INSTRUCTIONS)
        }) {
            break;
        }
        dirty = true;
    }
    let still_pending = c.migration.is_pending();
    if dirty {
        save_cfg(c);
    }
    if still_pending {
        schedule_migration_timer();
    }
    sync_cleanup_timer(now());
}

fn piggyback_prune(at: u64, max_retained_events: u64) {
    let h = hot();
    let has_due_expiry = next_expiry_ms().is_some_and(|due| due <= at);
    if has_due_expiry || events_need_prune(&h, max_retained_events) {
        prune_expired(at, PIGGYBACK_PRUNE_BATCH, max_retained_events, || true);
    }
    sync_cleanup_timer(at);
}

/// Strict default-deny allowlist rejecting unknown methods, replicated ingress
/// calls to query methods, oversized payloads, unauthorized admin calls,
/// anonymous callers, and locally invalid business writes before consensus.
/// Inter-canister calls bypass this hook and remain guarded inside each method.
#[ic_cdk::inspect_message]
fn inspect_message() {
    let caller = ic_cdk::api::msg_caller();
    let len = arg_size();
    let method = ic_cdk::api::msg_method_name();
    let canister_id = ic_cdk::api::canister_self();
    let allowed = with_cached(|cached| {
        let is_admin = || admin::check_admin(caller, cached.config.init.governance).is_ok();
        match method.as_str() {
            "seal_legacy_snapshot" => len <= MAX_EMPTY_ARG && is_admin(),
            "admin_add_user_home"
            | "admin_set_revenue"
            | "update_ledger_fee"
            | "admin_set_home_paused"
            | "prune_handle_history" => len <= MAX_SMALL_ARG && is_admin(),
            "admin_set_limits" | "admin_retire_unknown" | "begin_legacy_snapshot" => {
                len <= MAX_RETIRE_ARG && is_admin()
            }
            "admin_set_registration_homes" => len <= MAX_HOMES_ARG && is_admin(),
            "import_legacy_handles" => len <= MAX_IMPORT_ARG && is_admin(),
            "register_handle" => {
                if len > MAX_REGISTER_ARG || authenticated(caller).is_err() {
                    return false;
                }
                let args = ic_cdk::api::msg_arg_data();
                candid::decode_one::<Registration>(&args).is_ok_and(|reg| {
                    preflight_register(cached, caller, canister_id, &reg, now()).is_ok()
                })
            }
            "claim_legacy_handle" => {
                if len > MAX_REGISTER_ARG || authenticated(caller).is_err() {
                    return false;
                }
                let args = ic_cdk::api::msg_arg_data();
                candid::decode_args::<(HandleIntent, Hash)>(&args).is_ok_and(|(intent, snap)| {
                    preflight_claim(cached, caller, canister_id, &intent, snap, now()).is_ok()
                })
            }
            "transfer_handle" => {
                if len > MAX_TRANSFER_ARG || authenticated(caller).is_err() {
                    return false;
                }
                let args = ic_cdk::api::msg_arg_data();
                candid::decode_args::<(HandleIntent, HandleIntent)>(&args).is_ok_and(
                    |(from, accept)| {
                        preflight_transfer(cached, caller, canister_id, &from, &accept, now())
                            .is_ok()
                    },
                )
            }
            "commit_handle" => {
                if len > MAX_SMALL_ARG || authenticated(caller).is_err() {
                    return false;
                }
                let args = ic_cdk::api::msg_arg_data();
                candid::decode_args::<(AccountId, Hash)>(&args).is_ok_and(|(account_id, op_id)| {
                    preflight_commit(cached, caller, &account_id, op_id, now()).is_ok()
                })
            }
            "reconcile_handle_charge" => {
                if len > MAX_SMALL_ARG || authenticated(caller).is_err() {
                    return false;
                }
                let args = ic_cdk::api::msg_arg_data();
                candid::decode_args::<(AccountId, Hash, u64)>(&args).is_ok_and(
                    |(account_id, op_id, _block)| {
                        preflight_reconcile(cached, &account_id, op_id, now()).is_ok()
                    },
                )
            }
            _ => false,
        }
    });
    if allowed {
        ic_cdk::api::accept_message();
    }
}

#[ic_cdk::init]
fn init(args: HandleInit) {
    let canister_id = ic_cdk::api::canister_self();
    validate_namespace(&args.issuer_namespace).expect("issuer namespace");
    validate_user_homes(&args.environment, &args.issuer_namespace, &args.user_homes)
        .expect("user homes");
    check_registration_homes(&args, &args.registration_homes).expect("registration homes");
    authenticated(args.governance).expect("governance");
    check_revenue(
        &args.revenue,
        canister_id,
        args.governance,
        &args.environment,
    )
    .expect("revenue account");
    authenticated(args.ledger).expect("ledger");
    assert!(
        args.ledger_fee < MIN_HANDLE_PRICE && args.max_pending > 0 && args.max_pending <= 10_000
    );
    let limits = HandleLimits {
        max_pending: args.max_pending,
        ..HandleLimits::default()
    };
    validate_handle_limits(&limits).expect("handle limits");
    let c = Config {
        schema: STABLE_SCHEMA,
        init: args,
        progress: SnapshotProgress {
            snapshot: None,
            imported: 0,
            rolling_digest: Hash::new([0; 32]),
            last_handle: None,
            sealed: false,
        },
        legacy_event_tip: Hash::new([0; 32]),
        legacy_pending: 0,
        limits,
        paused_homes: Vec::new(),
        migration: MigrationState::done(),
        legacy_events_end: 0,
    };
    save_hot(HotState {
        initialized: true,
        ..HotState::default()
    });
    save_cfg(c);
    // The empty tree plus config leaf is certified immediately.
    publish_root();
}

/// Supports lossless in-place upgrades from schema 10, 11, and 12, migrating
/// names, owner index, and TTL expiry markers via a bounded inline step and
/// draining any remainder via `ic_cdk_timers`.
#[ic_cdk::post_upgrade]
fn post_upgrade() {
    let started = total_instructions();
    let canister_id = ic_cdk::api::canister_self();
    let at = now();
    let mut c = load_stable_config();
    let from_schema = c.schema;
    let mut dirty = false;

    match from_schema {
        10 | 11 => {
            let legacy_events = legacy_events_len();
            let current_hot = hot();
            if !current_hot.initialized {
                save_hot(HotState {
                    initialized: true,
                    pending: c.legacy_pending,
                    event_tip: c.legacy_event_tip,
                    events_len: legacy_events,
                    events_floor: 0,
                    pruned_ops: 0,
                    pruned_ownership: 0,
                    pruned_events: 0,
                    retired_unknown: 0,
                });
            }
            c.schema = STABLE_SCHEMA;
            c.legacy_events_end = legacy_events;
            c.limits.max_pending = c.init.max_pending;
            c.migration = MigrationState::from_legacy(from_schema, at);
            dirty = true;
        }
        STABLE_SCHEMA => {
            assert!(hot().initialized, "hot state must be initialized");
        }
        schema => panic!("explicit stable-state migration required from schema {schema}"),
    }

    validate_namespace(&c.init.issuer_namespace).expect("issuer namespace");
    validate_user_homes(
        &c.init.environment,
        &c.init.issuer_namespace,
        &c.init.user_homes,
    )
    .expect("user homes");
    check_registration_homes(&c.init, &c.init.registration_homes).expect("registration homes");
    authenticated(c.init.governance).expect("governance");
    // Preserve already-accepted revenue accounts on existing upgrades while checking basic validity.
    assert!(
        authenticated(c.init.revenue.owner).is_ok() && c.init.revenue.owner != canister_id,
        "revenue account"
    );
    authenticated(c.init.ledger).expect("ledger");
    assert!(c.init.ledger_fee < MIN_HANDLE_PRICE, "ledger fee");
    validate_handle_limits(&c.limits).expect("handle limits");
    assert!(
        c.paused_homes.iter().all(|h| c.init.user_homes.contains(h)),
        "paused home not registered"
    );
    if !c.paused_homes.is_sorted() {
        c.paused_homes.sort();
        c.paused_homes.dedup();
        dirty = true;
    }

    while c.migration.is_pending() && within_instructions(UPGRADE_MIGRATION_INSTRUCTIONS) {
        if !step_migration(&mut c, MIGRATION_BATCH, || {
            within_instructions(UPGRADE_MIGRATION_INSTRUCTIONS)
        }) {
            break;
        }
        dirty = true;
    }
    let pending_migration = c.migration.is_pending();
    if dirty {
        save_cfg(c);
    } else {
        with_cached(|_| {});
    }

    // Node hashes persist in stable memory; only the combined root is republished.
    publish_root();
    if pending_migration {
        schedule_migration_timer();
    }
    sync_cleanup_timer(at);
    ic_cdk::println!(
        "handle_upgrade from_schema={} schema={} names={} legacy_pending={} migration_pending={} instructions={}",
        from_schema,
        STABLE_SCHEMA,
        active_names_len(),
        legacy_names_len(),
        pending_migration,
        total_instructions().saturating_sub(started),
    );
}

#[ic_cdk::query(guard = "guard_empty_arg")]
fn get_handle_config() -> HandleInit {
    with_cfg(|c| c.init.clone())
}

/// IC-certified canonical CBOR encoding of `HandleInit` under leaf path `["config"]`.
#[ic_cdk::query(guard = "guard_empty_arg", manual_reply = true)]
fn get_handle_config_certified() -> PreEncoded<HandleResult<CertifiedBatch>> {
    let result = (|| {
        let certificate = stable::query_certificate()?;
        let canister_id = ic_cdk::api::canister_self();
        with_cached(|cached| {
            let witness = cbor2::to_vec(&config_witness(cached)).expect("config witness");
            let value = cached.config_cbor.clone();
            stable::certified_batch_encoded(
                canister_id,
                vec![CONFIG_CERT_LABEL.to_vec()],
                certificate,
                |_| (Some(value.clone()), witness.clone()),
            )
        })
    })();
    PreEncoded::<HandleResult<CertifiedBatch>>::reply_result(result)
}

/// Active governance policy, limits and paused user homes.
#[ic_cdk::query(guard = "guard_empty_arg")]
fn handle_policy() -> HandlePolicy {
    with_cfg(|c| HandlePolicy {
        schema: c.schema,
        limits: c.limits.clone(),
        paused_homes: c.paused_homes.clone(),
        migration_pending: c.migration.is_pending(),
    })
}

/// Live capacity, storage, migration, pruning and cycle metrics.
#[ic_cdk::query(guard = "guard_empty_arg")]
fn handle_stats() -> HandleStats {
    let h = hot();
    let at = now();
    with_cfg(|c| HandleStats {
        schema: c.schema,
        active_names: active_names_len(),
        legacy_names_pending: legacy_names_len(),
        owners: owners_len(),
        legacy_reservations: allocated_len(2, || LEGACY.with_borrow(|t| t.len())),
        ops: allocated_len(3, || OPS.with_borrow(|t| t.len())),
        locks: allocated_len(4, || LOCKS.with_borrow(|t| t.len())),
        active_accounts: allocated_len(6, || ACTIVE_ACCOUNTS.with_borrow(|t| t.len())),
        ownership_receipts: allocated_len(7, || OWNERSHIP.with_borrow(|t| t.len())),
        expiry_entries: expiry_len(),
        events_total: h.events_len,
        events_retained: h.events_len.saturating_sub(h.events_floor),
        events_floor: h.events_floor,
        pending: h.pending,
        live_charges: ChargeGuard::live_count(),
        inflight_auth: AuthGuard::inflight_count(),
        user_homes: c.init.user_homes.len() as u32,
        registration_homes: c.init.registration_homes.len() as u32,
        paused_homes: c.paused_homes.clone(),
        migration_pending: c.migration.is_pending(),
        pruned_ops: h.pruned_ops,
        pruned_ownership: h.pruned_ownership,
        pruned_events: h.pruned_events,
        retired_unknown: h.retired_unknown,
        auth_failures_current_minute: auth_failures_in_minute(at),
        stable_pages: stable_pages(),
        cycle_balance: cycle_balance(),
        liquid_cycles: liquid_cycles(),
    })
}

fn stable_pages() -> u64 {
    #[cfg(target_arch = "wasm32")]
    {
        ic_cdk::stable::stable_size()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        0
    }
}

fn cycle_balance() -> u128 {
    #[cfg(target_arch = "wasm32")]
    {
        ic_cdk::api::canister_cycle_balance()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        0
    }
}

/// Append a user home. Its `dmsg_user` must name this canister as
/// `handle_canister` and share the environment and issuer namespace.
#[ic_cdk::update(guard = "guard_small_arg")]
fn admin_add_user_home(home: Principal) -> HandleResult<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    if with_cfg(|c| check_home(&c.init, home))? {
        let mut c = cfg();
        c.init.user_homes.push(home);
        save_cfg(c);
        publish_root();
    }
    Ok(())
}

#[ic_cdk::query(guard = "guard_small_arg")]
fn validate_admin_add_user_home(home: Principal) -> Validation {
    validation(with_cfg(|c| {
        Ok(admin::user_home_payload(
            &c.init.environment,
            &c.init.issuer_namespace,
            home,
            check_home(&c.init, home)?,
        ))
    }))
}

/// Replace the homes accepting new accounts. An empty list closes registration.
#[ic_cdk::update(guard = "guard_homes_arg")]
fn admin_set_registration_homes(homes: Vec<Principal>) -> HandleResult<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    let mut c = cfg();
    check_registration_homes(&c.init, &homes)?;
    if c.init.registration_homes != homes {
        c.init.registration_homes = homes;
        save_cfg(c);
        publish_root();
    }
    Ok(())
}

#[ic_cdk::query(guard = "guard_homes_arg")]
fn validate_admin_set_registration_homes(homes: Vec<Principal>) -> Validation {
    validation(with_cfg(|c| {
        check_registration_homes(&c.init, &homes).map(|()| {
            let list = |homes: &[Principal]| {
                homes
                    .iter()
                    .map(Principal::to_text)
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            format!(
                "Accept new accounts at [{}] (currently [{}]).{}",
                list(&homes),
                list(&c.init.registration_homes),
                admin::unchanged(c.init.registration_homes != homes, "Same homes"),
            )
        })
    }))
}

#[ic_cdk::update(guard = "guard_small_arg")]
fn update_ledger_fee(fee: u128) -> HandleResult<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    check_fee(fee)?;
    let mut c = cfg();
    if c.init.ledger_fee != fee {
        c.init.ledger_fee = fee;
        save_cfg(c);
        publish_root();
    }
    Ok(())
}

#[ic_cdk::query(guard = "guard_small_arg")]
fn validate_update_ledger_fee(fee: u128) -> Validation {
    validation(check_fee(fee).map(|()| {
        format!("Set the handle registry ledger fee to {fee} base units for new registrations.")
    }))
}

/// Send the charges of new registrations to `account`. Operations already
/// started keep their payee.
#[ic_cdk::update(guard = "guard_small_arg")]
fn admin_set_revenue(account: Account) -> HandleResult<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    let canister_id = ic_cdk::api::canister_self();
    let mut c = cfg();
    check_revenue(
        &account,
        canister_id,
        c.init.governance,
        &c.init.environment,
    )?;
    if c.init.revenue != account {
        c.init.revenue = account;
        save_cfg(c);
        publish_root();
    }
    Ok(())
}

#[ic_cdk::query(guard = "guard_small_arg")]
fn validate_admin_set_revenue(account: Account) -> Validation {
    let canister_id = ic_cdk::api::canister_self();
    validation(with_cfg(|c| {
        check_revenue(
            &account,
            canister_id,
            c.init.governance,
            &c.init.environment,
        )
        .map(|()| {
            let warning = if is_governance_default_account(&account, c.init.governance) {
                " WARNING: matches governance default subaccount."
            } else {
                ""
            };
            format!(
                "Send new handle registration charges to {account} (currently {}).{}{warning}",
                c.init.revenue,
                admin::unchanged(c.init.revenue != account, "Same account"),
            )
        })
    }))
}

/// Update governance-configurable capacity, TTL retention, cycle headroom and rate limits.
#[ic_cdk::update(guard = "guard_retire_arg")]
fn admin_set_limits(limits: HandleLimits) -> HandleResult<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    validate_handle_limits(&limits)?;
    let mut c = cfg();
    let init_changed = c.init.max_pending != limits.max_pending;
    if c.limits != limits || init_changed {
        c.init.max_pending = limits.max_pending;
        c.limits = limits;
        save_cfg(c);
        if init_changed {
            publish_root();
        }
        sync_cleanup_timer(now());
    }
    Ok(())
}

#[ic_cdk::query(guard = "guard_retire_arg")]
fn validate_admin_set_limits(limits: HandleLimits) -> Validation {
    validation(with_cfg(|c| {
        validate_handle_limits(&limits).map(|()| {
            format!(
                "Set handle limits: max_active_names={}, max_pending={}, paused={}, min_liquid_cycles={}, op_retention_ms={}, rejected_op_retention_ms={}, ownership_retention_ms={}, unknown_retire_after_ms={}, max_retained_events={}, max_inflight_auth={}, auth_failures_per_minute={}, account_daily_registration_failures={}, account_daily_transfers={}, handle_transfer_cooldown_ms={}, op_retry_cooldown_ms={}, max_bucket_names={}.{}",
                limits.max_active_names,
                limits.max_pending,
                limits.paused,
                limits.min_liquid_cycles,
                limits.op_retention_ms,
                limits.rejected_op_retention_ms,
                limits.ownership_retention_ms,
                limits.unknown_retire_after_ms,
                limits.max_retained_events,
                limits.max_inflight_auth,
                limits.auth_failures_per_minute,
                limits.account_daily_registration_failures,
                limits.account_daily_transfers,
                limits.handle_transfer_cooldown_ms,
                limits.op_retry_cooldown_ms,
                limits.max_bucket_names,
                admin::unchanged(c.limits != limits, "Same limits"),
            )
        })
    }))
}

/// Pause or resume new handle operations for a registered user home.
/// Existing `commit_handle`, `reconcile_handle_charge` and replays remain available.
#[ic_cdk::update(guard = "guard_small_arg")]
fn admin_set_home_paused(home: Principal, paused: bool) -> HandleResult<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    let mut c = cfg();
    ensure(c.init.user_homes.contains(&home), Error::NotFound)?;
    let changed = if paused {
        match c.paused_homes.binary_search(&home) {
            Ok(_) => false,
            Err(idx) => {
                c.paused_homes.insert(idx, home);
                true
            }
        }
    } else if let Ok(idx) = c.paused_homes.binary_search(&home) {
        c.paused_homes.remove(idx);
        true
    } else {
        false
    };
    if changed {
        save_cfg(c);
    }
    Ok(())
}

#[ic_cdk::query(guard = "guard_small_arg")]
fn validate_admin_set_home_paused(home: Principal, paused: bool) -> Validation {
    validation(with_cfg(|c| {
        ensure(c.init.user_homes.contains(&home), Error::NotFound)?;
        let already = c.paused_homes.binary_search(&home).is_ok();
        let action = if paused { "Pause" } else { "Resume" };
        let state = if paused {
            "Already paused"
        } else {
            "Already active"
        };
        Ok(format!(
            "{action} new handle operations for user home {home}.{}",
            admin::unchanged(already != paused, state),
        ))
    }))
}

fn check_retire_unknown(
    c: &Config,
    account_id: &AccountId,
    op_id: Hash,
    reason: &str,
    at: u64,
) -> HandleResult<(Hash, HandleOperation)> {
    ensure_valid(
        !reason.is_empty() && reason.len() <= MAX_ERROR_BYTES,
        "reason",
    )?;
    let key = op_key(account_id, op_id);
    let o = op(&key)?;
    ensure(
        matches!(o.phase, HandlePhase::ChargeUnknown | HandlePhase::Charging),
        Error::VersionConflict,
    )?;
    ensure(!ChargeGuard::is_live(&key), Error::Pending)?;
    let min_at = o
        .created_at
        .saturating_add(c.limits.unknown_retire_after_ms);
    ensure(at >= min_at, Error::Pending)?;
    Ok((key, o))
}

/// Retire an unresolved `ChargeUnknown` (or orphaned `Charging`) registration once
/// `unknown_retire_after_ms` (at least 25 hours, past the ledger dedup window) has
/// elapsed and governance has verified off-chain that no ledger debit executed.
#[ic_cdk::update(guard = "guard_retire_arg")]
fn admin_retire_unknown(
    account_id: AccountId,
    op_id: Hash,
    reason: String,
) -> HandleResult<HandleOperation> {
    check_admin(ic_cdk::api::msg_caller())?;
    let at = now();
    let (key, mut o) = with_cfg(|c| check_retire_unknown(c, &account_id, op_id, &reason, at))?;
    let _call = ChargeGuard::acquire(key)?;
    let clean_reason = truncate_utf8(reason, MAX_ERROR_BYTES);
    o.phase = HandlePhase::Rejected {
        reason: clean_reason,
    };
    let (retention, max_events) = with_cfg(|c| {
        (
            c.limits.rejected_op_retention_ms,
            c.limits.max_retained_events,
        )
    });
    save_op(&key, &o, Some(at.saturating_add(retention)));
    let mut h = hot();
    release(&mut h, &o, bucket_of(&o.registration.intent.handle));
    h.retired_unknown = h.retired_unknown.saturating_add(1);
    save_hot(h);
    clear_op_retry(&key);
    piggyback_prune(at, max_events);
    Ok(o)
}

#[ic_cdk::query(guard = "guard_retire_arg")]
fn validate_admin_retire_unknown(account_id: AccountId, op_id: Hash, reason: String) -> Validation {
    let at = now();
    validation(with_cfg(|c| {
        let (_, o) = check_retire_unknown(c, &account_id, op_id, &reason, at)?;
        Ok(format!(
            "Retire unresolved registration of `{}` (account {account_id}, op {}, created_at {}, memo {}): {reason}",
            o.registration.intent.handle,
            hex(op_id.as_slice()),
            o.created_at,
            hex(o.memo.as_slice()),
        ))
    }))
}

/// Bounded administrative cleanup of expired `OPS` / `OWNERSHIP` entries, excess
/// rolling events, and any remaining schema migration batches.
#[ic_cdk::update(guard = "guard_small_arg")]
fn prune_handle_history(limit: u32) -> HandleResult<HandlePruneReport> {
    check_admin(ic_cdk::api::msg_caller())?;
    ensure_valid(limit > 0 && limit <= MAX_PRUNE_LIMIT, "prune limit")?;
    let at = now();
    let mut migrated_step = false;
    let mut c = cfg();
    if c.migration.is_pending()
        && within_instructions(PRUNE_INSTRUCTIONS)
        && step_migration(&mut c, (limit as usize).min(MIGRATION_BATCH), || {
            within_instructions(PRUNE_INSTRUCTIONS)
        })
    {
        migrated_step = true;
        save_cfg(c.clone());
    }
    let max_events = c.limits.max_retained_events;
    let migration_pending = c.migration.is_pending();
    let (pruned_ops, pruned_ownership, pruned_events) =
        prune_expired(at, limit as usize, max_events, || {
            within_instructions(PRUNE_INSTRUCTIONS)
        });
    if migration_pending {
        schedule_migration_timer();
    }
    sync_cleanup_timer(at);
    let h = hot();
    Ok(HandlePruneReport {
        pruned_ops,
        pruned_ownership,
        pruned_events,
        remaining_expiry: expiry_len(),
        remaining_events: h.events_len.saturating_sub(h.events_floor),
        migrated_step,
        migration_pending,
    })
}

// Returns false when the same snapshot is already recorded.
fn check_begin(c: &Config, snapshot: &LegacySnapshot) -> HandleResult<bool> {
    if let Some(existing) = &c.progress.snapshot {
        ensure(existing == snapshot, Error::IdempotencyConflict)?;
        return Ok(false);
    }
    ensure(
        !c.progress.sealed && snapshot.count <= 1_000_000,
        Error::QuotaExceeded,
    )?;
    authenticated(snapshot.source_canister)?;
    nonzero(snapshot.snapshot_id.as_slice())?;
    Ok(true)
}

#[ic_cdk::update(guard = "guard_retire_arg")]
fn begin_legacy_snapshot(snapshot: LegacySnapshot) -> HandleResult<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    if with_cfg(|c| check_begin(c, &snapshot))? {
        let mut c = cfg();
        c.progress.snapshot = Some(snapshot);
        save_cfg(c);
    }
    Ok(())
}

#[ic_cdk::query(guard = "guard_retire_arg")]
fn validate_begin_legacy_snapshot(snapshot: LegacySnapshot) -> Validation {
    validation(with_cfg(|c| check_begin(c, &snapshot)).map(|fresh| {
        format!(
            "Begin legacy snapshot {} from {}: {} entries, entries digest {}, freeze version {}.{}",
            hex(snapshot.snapshot_id.as_slice()),
            snapshot.source_canister,
            snapshot.count,
            hex(snapshot.entries_digest.as_slice()),
            snapshot.freeze_version,
            admin::unchanged(fresh, "Already recorded"),
        )
    }))
}

// A batch may repeat imported entries, but its new entries must start at the
// current position, so a batch executed out of order cannot leave a gap.
fn check_import<'a>(
    c: &Config,
    snapshot_id: Hash,
    offset: u64,
    entries: &'a [LegacyReservation],
) -> HandleResult<(SnapshotProgress, Vec<&'a LegacyReservation>)> {
    let snapshot = c.progress.snapshot.as_ref().ok_or(Error::NotFound)?;
    ensure(
        snapshot.snapshot_id == snapshot_id && !c.progress.sealed && offset <= c.progress.imported,
        Error::VersionConflict,
    )?;
    ensure(
        !entries.is_empty() && entries.len() <= 256,
        Error::QuotaExceeded,
    )?;
    let mut progress = c.progress.clone();
    let mut inserts = Vec::with_capacity(entries.len());
    for (position, e) in (offset..).zip(entries) {
        ensure_valid(
            normalize_handle(&e.handle)? == e.handle && e.frozen_admins.len() <= 16,
            "legacy record",
        )?;
        authenticated(e.legacy_owner)?;
        // Frozen administrators claim as callers, so each must be a real identity.
        e.frozen_admins
            .iter()
            .try_for_each(|admin| authenticated(*admin))?;
        if position < c.progress.imported {
            ensure(
                LEGACY.with_borrow(|t| t.load(e.handle.as_bytes())).as_ref() == Some(e),
                Error::IdempotencyConflict,
            )?;
            continue;
        }
        ensure_valid(
            progress
                .last_handle
                .as_ref()
                .is_none_or(|last| last < &e.handle),
            "snapshot entries must be sorted and unique",
        )?;
        progress.rolling_digest = digest("dmsg/legacy-entry/v1", &(progress.rolling_digest, e));
        progress.imported += 1;
        progress.last_handle = Some(e.handle.clone());
        inserts.push(e);
    }
    ensure(progress.imported <= snapshot.count, Error::IntegrityFailed)?;
    Ok((progress, inserts))
}

#[ic_cdk::update(guard = "guard_import_arg")]
fn import_legacy_handles(
    snapshot_id: Hash,
    offset: u64,
    entries: Vec<LegacyReservation>,
) -> HandleResult<SnapshotProgress> {
    check_admin(ic_cdk::api::msg_caller())?;
    let (progress, inserts) = with_cfg(|c| check_import(c, snapshot_id, offset, &entries))?;
    if !inserts.is_empty() {
        LEGACY.with_borrow_mut(|t| {
            for e in inserts {
                t.put(e.handle.as_bytes(), e);
            }
        });
        let mut c = cfg();
        c.progress = progress.clone();
        save_cfg(c);
    }
    Ok(progress)
}

#[ic_cdk::query(guard = "guard_import_arg")]
fn validate_import_legacy_handles(
    snapshot_id: Hash,
    offset: u64,
    entries: Vec<LegacyReservation>,
) -> Validation {
    validation(
        with_cfg(|c| check_import(c, snapshot_id, offset, &entries)).map(|(progress, inserts)| {
            format!(
                "Import legacy handles {}..={} at offset {offset} into snapshot {}: {} entries, {} new; {} of {} imported afterwards.",
                entries[0].handle,
                entries[entries.len() - 1].handle,
                hex(snapshot_id.as_slice()),
                entries.len(),
                inserts.len(),
                progress.imported,
                progress.snapshot.as_ref().map_or(0, |s| s.count),
            )
        }),
    )
}

// Returns false when the snapshot is already sealed.
fn check_seal(c: &Config) -> HandleResult<bool> {
    if c.progress.sealed {
        return Ok(false);
    }
    let s = c.progress.snapshot.as_ref().ok_or(Error::NotFound)?;
    ensure(
        c.progress.imported == s.count && c.progress.rolling_digest == s.entries_digest,
        Error::IntegrityFailed,
    )?;
    Ok(true)
}

#[ic_cdk::update(guard = "guard_empty_arg")]
fn seal_legacy_snapshot() -> HandleResult<SnapshotProgress> {
    check_admin(ic_cdk::api::msg_caller())?;
    let mut c = cfg();
    if !check_seal(&c)? {
        return Ok(c.progress);
    }
    c.progress.sealed = true;
    let progress = c.progress.clone();
    save_cfg(c);
    Ok(progress)
}

#[ic_cdk::query(guard = "guard_empty_arg")]
fn validate_seal_legacy_snapshot() -> Validation {
    validation(with_cfg(|c| {
        let fresh = check_seal(c)?;
        let s = c.progress.snapshot.as_ref().ok_or(Error::NotFound)?;
        Ok(format!(
            "Seal legacy snapshot {} with {} imported entries and open new registrations.{}",
            hex(s.snapshot_id.as_slice()),
            c.progress.imported,
            admin::unchanged(fresh, "Already sealed"),
        ))
    }))
}

// The caller persists the updated `HotState` together with its other local changes.
// No await or fallible business validation may follow the first write.
#[allow(clippy::too_many_arguments)]
fn commit_name(
    h: &mut HotState,
    snapshot_id: Hash,
    bucket: u32,
    name: &str,
    display_handle: Option<String>,
    from: Option<AccountId>,
    to: AccountId,
    version: u64,
    at: u64,
) -> HandleRecord {
    let event = HandleEvent {
        sequence: h.events_len,
        previous: h.event_tip,
        handle: name.into(),
        from,
        to,
        version,
        at,
        legacy_snapshot: snapshot_id,
    };
    let tip = digest("dmsg/handle-event/v1", &event);
    append_event(h, &event);
    h.event_tip = tip;
    let r = HandleRecord {
        handle: name.into(),
        display_handle,
        owner_account: to,
        version,
        event_tip: tip,
    };
    put_name_and_owner(bucket, name, &r, from.as_ref());
    certify_bucket(bucket);
    r
}

fn check_claim_static(
    cached: &CachedConfig,
    caller: Principal,
    canister_id: Principal,
    intent: &HandleIntent,
    snapshot_id: Hash,
) -> HandleResult<LegacyReservation> {
    authenticated(caller)?;
    check_intent(intent, HandleAction::ClaimLegacy, canister_id)?;
    ensure(
        cached.config.progress.sealed
            && cached
                .config
                .progress
                .snapshot
                .as_ref()
                .is_some_and(|s| s.snapshot_id == snapshot_id),
        Error::VersionConflict,
    )?;
    let legacy = LEGACY
        .with_borrow(|t| t.load(intent.handle.as_bytes()))
        .ok_or(Error::NotFound)?;
    ensure(!legacy.quarantined, Error::Locked)?;
    let owner_is_name = legacy.legacy_name_principal == Some(legacy.legacy_owner);
    ensure(
        if owner_is_name {
            legacy.frozen_admins.contains(&caller) && caller != legacy.legacy_owner
        } else {
            caller == legacy.legacy_owner
        },
        Error::Forbidden,
    )?;
    ensure(
        intent.target_account.is_none()
            && intent.expected_version == 0
            && intent.terms_digest
                == digest(
                    "dmsg/legacy-claim/v1",
                    &(snapshot_id, &legacy, &intent.account_id),
                ),
        Error::IntegrityFailed,
    )?;
    Ok(legacy)
}

enum ClaimPreflight {
    Replay(HandleRecord),
    Proceed {
        key: Hash,
        bucket: u32,
        home: Principal,
        max_inflight: u32,
    },
}

fn preflight_claim(
    cached: &CachedConfig,
    caller: Principal,
    canister_id: Principal,
    intent: &HandleIntent,
    snapshot_id: Hash,
    at: u64,
) -> HandleResult<ClaimPreflight> {
    check_claim_static(cached, caller, canister_id, intent, snapshot_id)?;
    let key = op_key(&intent.account_id, intent.op_id);
    if has_ownership(&key) {
        let fingerprint = digest("dmsg/handle-claim/v1", &(intent, snapshot_id));
        if let Some(r) = ownership_replay(&key, &fingerprint)? {
            return Ok(ClaimPreflight::Replay(r));
        }
    }
    let limits = &cached.config.limits;
    check_not_paused(limits)?;
    check_liquid_cycles(limits)?;
    let bucket = bucket_of(&intent.handle);
    ensure(
        !contains_name_in_bucket(bucket, &intent.handle),
        Error::IdempotencyConflict,
    )?;
    check_name_capacity(limits, &hot())?;
    check_bucket_capacity(bucket, limits.max_bucket_names)?;
    let home = user_home(cached, &intent.account_id)?;
    check_home_active(cached, home)?;
    check_auth_failure_budget(at, limits.auth_failures_per_minute)?;
    AuthGuard::check_available(&key, limits.max_inflight_auth)?;
    Ok(ClaimPreflight::Proceed {
        key,
        bucket,
        home,
        max_inflight: limits.max_inflight_auth,
    })
}

#[ic_cdk::update(guard = "guard_register_arg")]
async fn claim_legacy_handle(
    intent: HandleIntent,
    snapshot_id: Hash,
) -> HandleResult<HandleRecord> {
    let caller = ic_cdk::api::msg_caller();
    let canister_id = ic_cdk::api::canister_self();
    let at0 = now();
    let (key, bucket, home, max_inflight) = match with_cached(|c| {
        preflight_claim(c, caller, canister_id, &intent, snapshot_id, at0)
    })? {
        ClaimPreflight::Replay(r) => return Ok(r),
        ClaimPreflight::Proceed {
            key,
            bucket,
            home,
            max_inflight,
        } => (key, bucket, home, max_inflight),
    };
    let auth_guard = AuthGuard::acquire(key, max_inflight)?;
    let auth = consume(home, &intent).await;
    drop(auth_guard);
    let at = now();
    if let Err(err) = auth {
        if is_caller_auth_failure(&err) {
            record_auth_failure(at);
        }
        return Err(err);
    }
    let fingerprint = digest("dmsg/handle-claim/v1", &(&intent, snapshot_id));
    if let Some(r) = ownership_replay(&key, &fingerprint)? {
        return Ok(r);
    }
    let (ownership_retention, max_events, snapshot_commit) =
        with_cached(|cached| -> HandleResult<_> {
            let limits = &cached.config.limits;
            check_not_paused(limits)?;
            check_home_active(cached, home)?;
            check_liquid_cycles(limits)?;
            ensure(
                !contains_name_in_bucket(bucket, &intent.handle),
                Error::IdempotencyConflict,
            )?;
            check_name_capacity(limits, &hot())?;
            check_bucket_capacity(bucket, limits.max_bucket_names)?;
            Ok((
                limits.ownership_retention_ms,
                limits.max_retained_events,
                cached.snapshot_id(),
            ))
        })?;
    let mut h = hot();
    let result = commit_name(
        &mut h,
        snapshot_commit,
        bucket,
        &intent.handle,
        None,
        None,
        intent.account_id,
        1,
        at,
    );
    save_ownership(
        &key,
        fingerprint,
        result.clone(),
        at.saturating_add(ownership_retention),
    );
    save_hot(h);
    piggyback_prune(at, max_events);
    Ok(result)
}

enum RegisterPreflight {
    Replay(Box<HandleOperation>),
    Proceed {
        key: Hash,
        bucket: u32,
        home: Principal,
        max_inflight: u32,
    },
}

fn preflight_register(
    cached: &CachedConfig,
    caller: Principal,
    canister_id: Principal,
    registration: &Registration,
    at: u64,
) -> HandleResult<RegisterPreflight> {
    authenticated(caller)?;
    let i = &registration.intent;
    check_intent(i, HandleAction::Register, canister_id)?;
    ensure(caller == registration.payer.owner, Error::AuthRequired)?;
    let key = op_key(&i.account_id, i.op_id);
    if OPS.with_borrow(|t| t.contains_key(&key.into_array())) {
        let fp = digest("dmsg/handle-registration/v1", registration);
        if let Some(o) = registration_replay(&key, &fp)? {
            return Ok(RegisterPreflight::Replay(Box::new(o)));
        }
    }
    let c = &cached.config;
    check_not_paused(&c.limits)?;
    check_registration_cheap(c, registration)?;
    let home = user_home(cached, &i.account_id)?;
    check_home_active(cached, home)?;
    check_liquid_cycles(&c.limits)?;
    let h = hot();
    check_pending(&c.limits, &h, &i.account_id)?;
    check_auth_failure_budget(at, c.limits.auth_failures_per_minute)?;
    check_reg_failure_quota(
        at,
        &i.account_id,
        c.limits.account_daily_registration_failures,
    )?;
    let bucket = bucket_of(&i.handle);
    check_available(bucket, &i.handle)?;
    check_bucket_capacity(bucket, c.limits.max_bucket_names)?;
    check_registration_terms(c, registration)?;
    AuthGuard::check_available(&key, c.limits.max_inflight_auth)?;
    Ok(RegisterPreflight::Proceed {
        key,
        bucket,
        home,
        max_inflight: c.limits.max_inflight_auth,
    })
}

// Lock the name and account when dispatching the fixed ledger charge.
// Authorization-only requests do not reserve a name between messages.
#[ic_cdk::update(guard = "guard_register_arg")]
async fn register_handle(registration: Registration) -> HandleResult<HandleOperation> {
    let caller = ic_cdk::api::msg_caller();
    let canister_id = ic_cdk::api::canister_self();
    let at0 = now();
    let (key, bucket, home, max_inflight) =
        match with_cached(|c| preflight_register(c, caller, canister_id, &registration, at0))? {
            RegisterPreflight::Replay(o) => return Ok(*o),
            RegisterPreflight::Proceed {
                key,
                bucket,
                home,
                max_inflight,
            } => (key, bucket, home, max_inflight),
        };
    let auth_guard = AuthGuard::acquire(key, max_inflight)?;
    let auth = consume(home, &registration.intent).await;
    drop(auth_guard);
    let at = now();
    if let Err(err) = auth {
        if is_caller_auth_failure(&err) {
            record_auth_failure(at);
        }
        return Err(err);
    }
    let fp = digest("dmsg/handle-registration/v1", &registration);
    // Configuration, locks and capacity can all change during authorization.
    if let Some(o) = registration_replay(&key, &fp)? {
        return Ok(o);
    }
    let i = &registration.intent;
    let (amount, payee) = with_cached(|cached| -> HandleResult<_> {
        let c = &cached.config;
        check_not_paused(&c.limits)?;
        check_home_active(cached, home)?;
        check_liquid_cycles(&c.limits)?;
        // `c.init.ledger` is immutable and `registration` has not changed; rechecking
        // `ledger_fee` and registration preconditions preserves the verified terms digest.
        let amount = check_registration_cheap(c, &registration)?;
        let h = hot();
        check_pending(&c.limits, &h, &i.account_id)?;
        check_reg_failure_quota(
            at,
            &i.account_id,
            c.limits.account_daily_registration_failures,
        )?;
        check_available(bucket, &i.handle)?;
        check_bucket_capacity(bucket, c.limits.max_bucket_names)?;
        Ok((amount, c.init.revenue))
    })?;
    let o = HandleOperation {
        registration,
        digest: fp,
        phase: HandlePhase::Charging,
        amount,
        payee,
        created_at: at,
        memo: digest("dmsg/handle-memo/v1", &(canister_id, key)),
        ledger_block: None,
    };
    let args = transfer_args(&o)?;
    let _call = ChargeGuard::acquire(key)?;
    let i = &o.registration.intent;
    lock_name(bucket, &i.handle, &key);
    ACTIVE_ACCOUNTS.with_borrow_mut(|t| t.insert(i.account_id.0));
    save_op(&key, &o, None);
    let mut h = hot();
    h.pending = h.pending.checked_add(1).expect("pending overflow");
    save_hot(h);
    charge(&key, args, false, bucket).await
}

// Replays stay cheap and independent of current quote configuration.
fn registration_replay(key: &Hash, fingerprint: &Hash) -> HandleResult<Option<HandleOperation>> {
    let Ok(o) = op(key) else { return Ok(None) };
    ensure(o.digest == *fingerprint, Error::IdempotencyConflict)?;
    Ok(Some(o))
}

fn check_registration_cheap(c: &Config, registration: &Registration) -> HandleResult<u128> {
    ensure(c.progress.sealed, Error::LegacyWriteDisabled)?;
    let i = &registration.intent;
    ensure(!is_reserved_handle(&i.handle), Error::Forbidden)?;
    if let Some(display) = &registration.display_handle {
        ensure_valid(
            normalize_handle(display)? == i.handle,
            "handle display spelling",
        )?;
    }
    let amount = price(&i.handle)
        .checked_sub(c.init.ledger_fee)
        .ok_or(Error::FeeBlocked)?;
    ensure(registration.fee == c.init.ledger_fee, Error::FeeBlocked)?;
    ensure(
        i.target_account.is_none() && i.expected_version == 0,
        Error::IntegrityFailed,
    )?;
    Ok(amount)
}

fn check_registration_terms(c: &Config, registration: &Registration) -> HandleResult<u128> {
    let i = &registration.intent;
    let amount = price(&i.handle)
        .checked_sub(c.init.ledger_fee)
        .ok_or(Error::FeeBlocked)?;
    ensure(
        i.terms_digest
            == registration_terms_digest(
                c.init.ledger,
                &registration.payer,
                amount,
                registration.fee,
                registration.display_handle.as_deref(),
            ),
        Error::IntegrityFailed,
    )?;
    Ok(amount)
}

fn check_available(bucket: u32, name: &str) -> HandleResult<()> {
    let raw = name.as_bytes();
    ensure(
        !contains_name_in_bucket(bucket, name)
            && !LEGACY.with_borrow(|t| t.contains(raw))
            && name_lock(bucket, name).is_none(),
        Error::VersionConflict,
    )
}

fn check_pending(limits: &HandleLimits, h: &HotState, account_id: &AccountId) -> HandleResult<()> {
    check_name_capacity(limits, h)?;
    ensure(
        h.pending < limits.max_pending
            && !ACTIVE_ACCOUNTS.with_borrow(|t| t.contains(&account_id.0)),
        Error::QuotaExceeded,
    )
}

fn check_name_capacity(limits: &HandleLimits, h: &HotState) -> HandleResult<()> {
    // Pending charges already own a slot, so a concurrent claim cannot consume
    // the capacity needed to commit a debit that has left this canister.
    ensure(
        active_names_len().saturating_add(u64::from(h.pending)) < limits.max_active_names,
        Error::QuotaExceeded,
    )
}

fn release(h: &mut HotState, o: &HandleOperation, bucket: u32) {
    unlock_name(bucket, &o.registration.intent.handle);
    ACTIVE_ACCOUNTS.with_borrow_mut(|t| t.remove(&o.registration.intent.account_id.0));
    h.pending = h.pending.checked_sub(1).expect("pending accounting");
}

fn transfer_args(o: &HandleOperation) -> HandleResult<TransferFromArgs> {
    Ok(TransferFromArgs {
        spender_subaccount: None,
        from: o.registration.payer,
        to: o.payee,
        amount: Nat::from(o.amount),
        fee: Some(Nat::from(o.registration.fee)),
        memo: Some(o.memo.to_vec().into()),
        created_at_time: Some(millis_to_nanos(o.created_at)?),
    })
}

// The caller persists `Charging` before this call. A retry of an unknown
// charge stays unknown unless the ledger proves payment.
async fn charge(
    key: &Hash,
    args: TransferFromArgs,
    was_unknown: bool,
    bucket: u32,
) -> HandleResult<HandleOperation> {
    let response: std::result::Result<
        std::result::Result<Nat, TransferFromError>,
        stable::CallFailure,
    > = stable::call_classified(with_cfg(|c| c.init.ledger), "icrc2_transfer_from", (args,)).await;
    let at = now();
    // Reload after await; the guard excludes another charge or reconciliation.
    let o = op(key)?;
    match response {
        Ok(Ok(block))
        | Ok(Err(TransferFromError::Duplicate {
            duplicate_of: block,
        })) => match dmsg_runtime::ledger::block_index(block) {
            Ok(block) => finish_paid(key, o, block, at, bucket),
            Err(_) => charge_unknown(key, o, was_unknown, at),
        },
        // This rejection cannot resolve the previous ambiguous attempt.
        Ok(Err(_)) if was_unknown => charge_unknown(key, o, true, at),
        Ok(Err(error)) => reject(key, o, error.to_string(), at, bucket),
        Err(failure) if failure.preserves_unknown(was_unknown) => {
            charge_unknown(key, o, was_unknown, at)
        }
        Err(_) => reject(key, o, "ledger call not executed".into(), at, bucket),
    }
}

fn charge_unknown(
    key: &Hash,
    mut o: HandleOperation,
    was_unknown: bool,
    at: u64,
) -> HandleResult<HandleOperation> {
    o.phase = HandlePhase::ChargeUnknown;
    save_op(key, &o, None);
    if was_unknown {
        let cooldown = with_cfg(|c| c.limits.op_retry_cooldown_ms);
        record_op_retry(at, key, RETRY_COMMIT, cooldown);
    }
    Err(Error::ExecutionUnknown)
}

// A definitive nonexecution releases both locks; the operation stays retained
// until `rejected_op_retention_ms` elapses.
fn reject(
    key: &Hash,
    mut o: HandleOperation,
    reason: String,
    at: u64,
    bucket: u32,
) -> HandleResult<HandleOperation> {
    let reason = truncate_utf8(reason, MAX_ERROR_BYTES);
    o.phase = HandlePhase::Rejected {
        reason: reason.clone(),
    };
    let (retention, max_events) = with_cfg(|c| {
        (
            c.limits.rejected_op_retention_ms,
            c.limits.max_retained_events,
        )
    });
    save_op(key, &o, Some(at.saturating_add(retention)));
    record_reg_failure(at, &o.registration.intent.account_id);
    let mut h = hot();
    release(&mut h, &o, bucket);
    save_hot(h);
    clear_op_retry(key);
    piggyback_prune(at, max_events);
    Err(Error::Unavailable(reason))
}

fn finish_paid(
    key: &Hash,
    mut o: HandleOperation,
    block: u64,
    at: u64,
    bucket: u32,
) -> HandleResult<HandleOperation> {
    ensure(
        matches!(o.phase, HandlePhase::Charging | HandlePhase::ChargeUnknown),
        Error::VersionConflict,
    )?;
    let i = &o.registration.intent;
    ensure(
        name_lock(bucket, &i.handle) == Some(key.into_array())
            && !contains_name_in_bucket(bucket, &i.handle),
        Error::VersionConflict,
    )?;
    o.ledger_block = Some(block);
    let (op_retention, max_events, snapshot_id) = with_cached(|cached| {
        (
            cached.config.limits.op_retention_ms,
            cached.config.limits.max_retained_events,
            cached.snapshot_id(),
        )
    });
    let mut h = hot();
    // Ownership, receipt and lock release commit in the same callback.
    commit_name(
        &mut h,
        snapshot_id,
        bucket,
        &i.handle,
        o.registration.display_handle.clone(),
        None,
        i.account_id,
        1,
        at,
    );
    o.phase = HandlePhase::Committed;
    save_op(key, &o, Some(at.saturating_add(op_retention)));
    release(&mut h, &o, bucket);
    save_hot(h);
    clear_op_retry(key);
    piggyback_prune(at, max_events);
    Ok(o)
}

fn preflight_commit(
    cached: &CachedConfig,
    caller: Principal,
    account_id: &AccountId,
    op_id: Hash,
    at: u64,
) -> HandleResult<(Hash, HandleOperation)> {
    authenticated(caller)?;
    let key = op_key(account_id, op_id);
    let o = op(&key)?;
    ensure(caller == o.registration.payer.owner, Error::AuthRequired)?;
    match o.phase {
        HandlePhase::Committed => Ok((key, o)),
        HandlePhase::ChargeUnknown | HandlePhase::Charging => {
            ensure(!ChargeGuard::is_live(&key), Error::Pending)?;
            check_op_retry_cooldown(
                at,
                &key,
                RETRY_COMMIT,
                cached.config.limits.op_retry_cooldown_ms,
            )?;
            Ok((key, o))
        }
        HandlePhase::Rejected { .. } => Err(Error::VersionConflict),
    }
}

// Retry an uncertain charge, including Charging left behind by a lost callback.
#[ic_cdk::update(guard = "guard_small_arg")]
async fn commit_handle(account_id: AccountId, op_id: Hash) -> HandleResult<HandleOperation> {
    let caller = ic_cdk::api::msg_caller();
    let at = now();
    let (key, mut o) = with_cached(|c| preflight_commit(c, caller, &account_id, op_id, at))?;
    if o.phase == HandlePhase::Committed {
        return Ok(o);
    }
    let _call = ChargeGuard::acquire(key)?;
    let args = transfer_args(&o)?;
    let bucket = bucket_of(&o.registration.intent.handle);
    if o.phase != HandlePhase::Charging {
        o.phase = HandlePhase::Charging;
        save_op(&key, &o, None);
    }
    charge(&key, args, true, bucket).await
}

fn preflight_reconcile(
    cached: &CachedConfig,
    account_id: &AccountId,
    op_id: Hash,
    at: u64,
) -> HandleResult<(Hash, HandleOperation)> {
    let key = op_key(account_id, op_id);
    let o = op(&key)?;
    if o.phase == HandlePhase::Committed {
        return Ok((key, o));
    }
    ensure(
        matches!(o.phase, HandlePhase::Charging | HandlePhase::ChargeUnknown),
        Error::VersionConflict,
    )?;
    ensure(!ChargeGuard::is_live(&key), Error::Pending)?;
    check_op_retry_cooldown(
        at,
        &key,
        RETRY_RECONCILE,
        cached.config.limits.op_retry_cooldown_ms,
    )?;
    Ok((key, o))
}

#[ic_cdk::update(guard = "guard_small_arg")]
async fn reconcile_handle_charge(
    account_id: AccountId,
    op_id: Hash,
    block: u64,
) -> HandleResult<HandleOperation> {
    authenticated(ic_cdk::api::msg_caller())?;
    let at0 = now();
    let (key, o) = with_cached(|c| preflight_reconcile(c, &account_id, op_id, at0))?;
    if o.phase == HandlePhase::Committed {
        return Ok(o);
    }
    let _call = ChargeGuard::acquire(key)?;
    let ledger = with_cfg(|c| c.init.ledger);
    let tx_res = dmsg_runtime::ledger::read_transfer(ledger, block).await;
    let at = now();
    let cooldown = with_cfg(|c| c.limits.op_retry_cooldown_ms);
    let tx = match tx_res {
        Ok(tx) => tx,
        Err(err) => {
            record_op_retry(at, &key, RETRY_RECONCILE, cooldown);
            return Err(err);
        }
    };
    // Reload operation after await before verifying transfer evidence.
    let o = op(&key)?;
    if o.phase == HandlePhase::Committed {
        return Ok(o);
    }
    let canister_id = ic_cdk::api::canister_self();
    let expected_ts = millis_to_nanos(o.created_at)?;
    let matches = tx.from == o.registration.payer
        && tx.to == o.payee
        && tx.amount == o.amount
        && tx.memo == Some(o.memo.to_vec())
        && tx.created_at_time == Some(expected_ts)
        && tx.spender
            == Some(Account {
                owner: canister_id,
                subaccount: None,
            });
    if !matches {
        record_op_retry(at, &key, RETRY_RECONCILE, cooldown);
        return Err(Error::IntegrityFailed);
    }
    let bucket = bucket_of(&o.registration.intent.handle);
    finish_paid(&key, o, block, at, bucket)
}

enum TransferPreflight {
    Replay(HandleRecord),
    Proceed {
        key: Hash,
        bucket: u32,
        record: HandleRecord,
        from_home: Principal,
        accept_home: Principal,
        max_inflight: u32,
    },
}

fn preflight_transfer(
    cached: &CachedConfig,
    caller: Principal,
    canister_id: Principal,
    from: &HandleIntent,
    accept: &HandleIntent,
    at: u64,
) -> HandleResult<TransferPreflight> {
    authenticated(caller)?;
    check_intent(from, HandleAction::Transfer, canister_id)?;
    check_intent(accept, HandleAction::AcceptTransfer, canister_id)?;
    ensure(
        from.account_id != accept.account_id
            && from.target_account.as_ref() == Some(&accept.account_id)
            && accept.target_account.as_ref() == Some(&from.account_id)
            && from.handle == accept.handle
            && from.expected_version == accept.expected_version
            && from.op_id == accept.op_id,
        Error::IntegrityFailed,
    )?;
    let key = op_key(&from.account_id, from.op_id);
    if has_ownership(&key) {
        let fingerprint = digest("dmsg/transfer/v1", &(from, accept));
        if let Some(record) = ownership_replay(&key, &fingerprint)? {
            return Ok(TransferPreflight::Replay(record));
        }
    }
    let limits = &cached.config.limits;
    check_not_paused(limits)?;
    check_liquid_cycles(limits)?;
    let bucket = bucket_of(&from.handle);
    let r = record_in_bucket(bucket, &from.handle).ok_or(Error::NotFound)?;
    ensure(
        r.owner_account == from.account_id
            && r.version == from.expected_version
            && r.version < u64::MAX,
        Error::VersionConflict,
    )?;
    let from_home = user_home(cached, &from.account_id)?;
    let accept_home = user_home(cached, &accept.account_id)?;
    check_home_active(cached, from_home)?;
    check_home_active(cached, accept_home)?;
    check_auth_failure_budget(at, limits.auth_failures_per_minute)?;
    check_transfer_quota(at, &from.account_id, limits.account_daily_transfers)?;
    check_handle_transfer_cooldown(at, &from.handle, limits.handle_transfer_cooldown_ms)?;
    let terms = digest(
        "dmsg/handle-transfer/v1",
        &(
            canister_id,
            &from.handle,
            &from.account_id,
            &accept.account_id,
            from.expected_version,
            from.op_id,
        ),
    );
    ensure(
        from.terms_digest == terms && accept.terms_digest == terms,
        Error::IntegrityFailed,
    )?;
    AuthGuard::check_available(&key, limits.max_inflight_auth)?;
    Ok(TransferPreflight::Proceed {
        key,
        bucket,
        record: r,
        from_home,
        accept_home,
        max_inflight: limits.max_inflight_auth,
    })
}

fn check_transfer_state(
    cached: &CachedConfig,
    from: &HandleIntent,
    expected: &HandleRecord,
    bucket: u32,
    from_home: Principal,
    accept_home: Principal,
    at: u64,
) -> HandleResult<(u64, u64, u64, Hash)> {
    let limits = &cached.config.limits;
    check_not_paused(limits)?;
    check_home_active(cached, from_home)?;
    check_home_active(cached, accept_home)?;
    check_liquid_cycles(limits)?;
    check_transfer_quota(at, &from.account_id, limits.account_daily_transfers)?;
    check_handle_transfer_cooldown(at, &from.handle, limits.handle_transfer_cooldown_ms)?;
    let current = record_in_bucket(bucket, &from.handle).ok_or(Error::NotFound)?;
    ensure(current == *expected, Error::VersionConflict)?;
    Ok((
        limits.ownership_retention_ms,
        limits.max_retained_events,
        limits.handle_transfer_cooldown_ms,
        cached.snapshot_id(),
    ))
}

#[ic_cdk::update(guard = "guard_transfer_arg")]
async fn transfer_handle(from: HandleIntent, accept: HandleIntent) -> HandleResult<HandleRecord> {
    let caller = ic_cdk::api::msg_caller();
    let canister_id = ic_cdk::api::canister_self();
    let at0 = now();
    let (key, bucket, r, from_home, accept_home, max_inflight) =
        match with_cached(|c| preflight_transfer(c, caller, canister_id, &from, &accept, at0))? {
            TransferPreflight::Replay(record) => return Ok(record),
            TransferPreflight::Proceed {
                key,
                bucket,
                record,
                from_home,
                accept_home,
                max_inflight,
            } => (key, bucket, record, from_home, accept_home, max_inflight),
        };
    let auth_guard = AuthGuard::acquire(key, max_inflight)?;
    // One call checks both authorizations when a single home holds both accounts.
    let auth_res: HandleResult<()> = if from_home == accept_home {
        match stable::call::<_, HandleResult<()>>(
            from_home,
            "consume_handle_transfer_authorizations",
            (&from, &accept),
        )
        .await
        {
            Ok(inner) => inner,
            Err(err) => Err(err),
        }
    } else {
        match consume(from_home, &from).await {
            Ok(()) => {
                let at = now();
                with_cached(|cached| {
                    check_transfer_state(cached, &from, &r, bucket, from_home, accept_home, at)?;
                    check_auth_failure_budget(at, cached.config.limits.auth_failures_per_minute)
                })?;
                consume(accept_home, &accept).await
            }
            Err(err) => Err(err),
        }
    };
    drop(auth_guard);
    let at = now();
    if let Err(err) = auth_res {
        if is_caller_auth_failure(&err) {
            record_auth_failure(at);
        }
        return Err(err);
    }
    let fingerprint = digest("dmsg/transfer/v1", &(&from, &accept));
    if let Some(record) = ownership_replay(&key, &fingerprint)? {
        return Ok(record);
    }
    let (ownership_retention, max_events, cooldown_ms, snapshot_id) = with_cached(|cached| {
        check_transfer_state(cached, &from, &r, bucket, from_home, accept_home, at)
    })?;
    let mut h = hot();
    let result = commit_name(
        &mut h,
        snapshot_id,
        bucket,
        &from.handle,
        r.display_handle.clone(),
        Some(from.account_id),
        accept.account_id,
        r.version + 1,
        at,
    );
    save_ownership(
        &key,
        fingerprint,
        result.clone(),
        at.saturating_add(ownership_retention),
    );
    save_hot(h);
    record_transfer(at, &from.account_id);
    record_handle_transfer(at, &from.handle, cooldown_ms);
    piggyback_prune(at, max_events);
    Ok(result)
}

#[ic_cdk::query(guard = "guard_batch_query_arg", manual_reply = true)]
fn resolve_handle_certified(handles: Vec<String>) -> PreEncoded<HandleResult<CertifiedBatch>> {
    let result = (|| {
        ensure(
            !handles.is_empty() && handles.len() <= MAX_BATCH,
            Error::QuotaExceeded,
        )?;
        let keys: HandleResult<Vec<_>> = handles
            .iter()
            .map(|h| normalize_handle(h).map(String::into_bytes))
            .collect();
        let keys = keys?;
        let certificate = stable::query_certificate()?;
        let canister_id = ic_cdk::api::canister_self();
        // Prepare each non-empty bucket at most once (O(k + m log k) for same-bucket queries)
        // and reuse encoded witnesses when the same canonical handle repeats in one batch.
        let mut buckets: BTreeMap<u32, Option<dmsg_runtime::name_tree::PreparedBucket>> =
            BTreeMap::new();
        type CachedEntry = (Option<Vec<u8>>, Vec<u8>);
        let mut entry_cache: BTreeMap<Vec<u8>, CachedEntry> = BTreeMap::new();
        with_cached(|cached| {
            TREE.with_borrow(|tree| {
                let names_empty = tree.is_empty();
                let empty_tree_witness = names_empty.then(|| {
                    cbor2::to_vec(&wrap_handle_witness(
                        true,
                        ic_certification::empty(),
                        cached,
                    ))
                    .expect("empty witness")
                });
                stable::certified_batch_encoded(canister_id, keys, certificate, |key| {
                    if let Some(witness) = &empty_tree_witness {
                        return (None, witness.clone());
                    }
                    if let Some(hit) = entry_cache.get(key) {
                        return hit.clone();
                    }
                    let name = std::str::from_utf8(key).expect("canonical handle");
                    let bucket = bucket_of(name);
                    let prepared = buckets.entry(bucket).or_insert_with(|| {
                        if tree.bucket_is_empty(bucket) {
                            None
                        } else {
                            Some(prepare_bucket(bucket))
                        }
                    });
                    let (value, raw_witness) = match prepared {
                        None => (None, tree.witness_empty_bucket(bucket)),
                        Some(p) => match p.binary_search(key) {
                            Ok(i) => {
                                let value = canonical_record_in_bucket(bucket, key)
                                    .expect("present certified handle");
                                let witness =
                                    tree.witness_prepared(bucket, p, Ok((i, value.clone())));
                                (Some(value), witness)
                            }
                            Err(i) => (None, tree.witness_prepared(bucket, p, Err(i))),
                        },
                    };
                    let witness = cbor2::to_vec(&wrap_handle_witness(false, raw_witness, cached))
                        .expect("witness");
                    let pair = (value, witness);
                    entry_cache.insert(key.to_vec(), pair.clone());
                    pair
                })
            })
        })
    })();
    PreEncoded::<HandleResult<CertifiedBatch>>::reply_result(result)
}

/// The account's names in byte order after `after`, at most `take` (1–64).
/// Uncertified: a client proves each with `resolve_handle_certified`.
#[ic_cdk::query(guard = "guard_small_arg")]
fn account_handles(
    account_id: AccountId,
    after: Option<String>,
    take: u16,
) -> HandleResult<Vec<HandleRecord>> {
    ensure(
        take > 0 && usize::from(take) <= MAX_BATCH,
        Error::QuotaExceeded,
    )?;
    let after = after.as_deref().map(normalize_handle).transpose()?;
    list_account_handles(&account_id, after.as_deref(), usize::from(take))
}

#[ic_cdk::query(guard = "guard_small_arg")]
fn get_handle_operation(account_id: AccountId, op_id: Hash) -> HandleResult<HandleOperation> {
    op(&op_key(&account_id, op_id))
}

// Uncertified by design: a claim rechecks the exact frozen record on chain, so
// a forged reply can only make the claim fail.
#[ic_cdk::query(guard = "guard_small_arg")]
fn get_legacy_reservation(handle: String) -> HandleResult<Option<LegacyReservation>> {
    let name = normalize_handle(&handle)?;
    Ok(LEGACY.with_borrow(|t| t.load(name.as_bytes())))
}

/// Whether `handle` is reserved by system or brand policy and cannot be newly
/// registered. Existing active names and frozen legacy reservations are
/// unaffected.
#[ic_cdk::query(guard = "guard_small_arg")]
fn is_handle_reserved(handle: String) -> HandleResult<bool> {
    let name = normalize_handle(&handle)?;
    Ok(is_reserved_handle(&name))
}

#[ic_cdk::query(guard = "guard_empty_arg")]
fn snapshot_progress() -> SnapshotProgress {
    with_cfg(|c| c.progress.clone())
}

#[ic_cdk::query(guard = "guard_small_arg")]
fn get_handle_event(sequence: u64) -> Option<HandleEvent> {
    get_event(sequence)
}

/// Bounded batch read of retained ownership events starting at `start` (at most `take`, 1–64).
#[ic_cdk::query(guard = "guard_small_arg")]
fn get_handle_events(start: u64, take: u16) -> HandleResult<Vec<HandleEvent>> {
    ensure(
        take > 0 && usize::from(take) <= MAX_BATCH,
        Error::QuotaExceeded,
    )?;
    Ok(list_events(start, usize::from(take)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmsg_types::DAY;

    fn principal(n: u8) -> Principal {
        Principal::from_slice(&[n, 1])
    }

    #[test]
    fn production_rejects_governance_default_revenue_subaccount() {
        let self_id = principal(1);
        let gov = principal(2);
        let default_gov = Account {
            owner: gov,
            subaccount: None,
        };
        let zero_sub_gov = Account {
            owner: gov,
            subaccount: Some([0; 32]),
        };
        let treasury_sub_gov = Account {
            owner: gov,
            subaccount: Some([7; 32]),
        };
        assert!(check_revenue(&default_gov, self_id, gov, &Environment::Production).is_err());
        assert!(check_revenue(&zero_sub_gov, self_id, gov, &Environment::Production).is_err());
        assert!(check_revenue(&treasury_sub_gov, self_id, gov, &Environment::Production).is_ok());
        assert!(check_revenue(&default_gov, self_id, gov, &Environment::Local).is_ok());
        assert!(
            check_revenue(
                &Account {
                    owner: self_id,
                    subaccount: None,
                },
                self_id,
                gov,
                &Environment::Local,
            )
            .is_err()
        );
    }

    #[test]
    fn handle_limits_validation_checks_bounds() {
        let mut limits = HandleLimits::default();
        assert!(validate_handle_limits(&limits).is_ok());
        limits.unknown_retire_after_ms = DAY; // 24h < 25h min
        assert!(validate_handle_limits(&limits).is_err());
        limits.unknown_retire_after_ms = MIN_HANDLE_UNKNOWN_RETIRE_AFTER_MS;
        limits.max_bucket_names = 16;
        assert!(validate_handle_limits(&limits).is_err());
        limits.max_bucket_names = 0;
        assert!(validate_handle_limits(&limits).is_ok());
        limits.max_active_names = MAX_HANDLE_ACTIVE_NAMES_LIMIT + 1;
        assert!(validate_handle_limits(&limits).is_err());
    }
}
