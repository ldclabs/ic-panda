use crate::{
    model,
    stable_codec::{
        decode_home, decode_result, encode_home, encode_result, rewrite_abandoned_result,
    },
};
use candid::Principal;
use dmsg_protocol::agent::account_allocator_digest;
use dmsg_runtime::storage::CompactStored;
use dmsg_types::{cose::*, *};
use ic_stable_structures::{
    DefaultMemoryImpl, Memory as StableMemory, RestrictedMemory, StableBTreeMap, StableCell,
    memory_manager::{MemoryId, MemoryManager, VirtualMemory},
};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    ops::Bound as RangeBound,
};

#[derive(Clone)]
pub(crate) struct Config {
    pub(crate) schema: u16,
    pub(crate) state: KeyState,
    /// The derived content-root vetKD public key, once initialized.
    pub(crate) public_key: Option<Vec<u8>>,
    /// Per-account limits, active-account cap, retention windows, and skew tolerance.
    pub(crate) account_limits: CoseAccountLimits,
    /// Registered user homes temporarily paused by governance.
    pub(crate) paused_homes: Vec<Principal>,
    /// Exclusive cursor when an in-place schema 10 -> 11 migration needs multiple pages.
    pub(crate) legacy_migration_cursor: Option<AccountId>,
}

/// Heap-resident snapshot avoiding repeated `Config` clones, CBOR context
/// encoding, and SHA-256 allocator-fingerprint hashing on hot paths.
#[derive(Clone)]
pub(crate) struct CachedConfig {
    pub(crate) config: Config,
    pub(crate) context: Vec<u8>,
    pub(crate) home_fingerprints: Vec<(Principal, [u8; 5])>,
    pub(crate) paused_homes: BTreeSet<Principal>,
    pub(crate) fingerprint: Option<Hash>,
}

impl CachedConfig {
    pub(crate) fn from_config(config: Config) -> Self {
        let init = &config.state.config;
        let context = model::context(init);
        let mut home_fingerprints: Vec<(Principal, [u8; 5])> = init
            .user_homes
            .iter()
            .copied()
            .map(|home| {
                let digest =
                    account_allocator_digest(&init.environment, &init.issuer_namespace, home);
                let mut fp = [0u8; 5];
                fp.copy_from_slice(&digest[..5]);
                (home, fp)
            })
            .collect();
        home_fingerprints.sort_by_key(|(principal, _)| *principal);
        let paused_homes = config.paused_homes.iter().copied().collect();
        let fingerprint = config.state.fingerprint;
        Self {
            config,
            context,
            home_fingerprints,
            paused_homes,
            fingerprint,
        }
    }

    /// Whether `caller` is a registered user home.
    pub(crate) fn is_registered_home(&self, caller: Principal) -> bool {
        self.home_fingerprints
            .binary_search_by_key(&caller, |(p, _)| *p)
            .is_ok()
    }

    /// Whether `caller` is temporarily paused by governance.
    pub(crate) fn is_home_paused(&self, caller: Principal) -> bool {
        self.paused_homes.contains(&caller)
    }

    /// Zero-allocation check that `caller` is registered and allocated `account_id`.
    pub(crate) fn is_account_home(&self, caller: Principal, account_id: &AccountId) -> bool {
        let Ok(idx) = self
            .home_fingerprints
            .binary_search_by_key(&caller, |(p, _)| *p)
        else {
            return false;
        };
        !account_id.is_empty() && account_id.as_slice()[4..9] == self.home_fingerprints[idx].1
    }
}

type Memory = VirtualMemory<DefaultMemoryImpl>;
type CellMemory = RestrictedMemory<Memory>;
type ExpiryMap = StableBTreeMap<[u8; 28], (), Memory>;

// Share one default 128-page bucket: keep the small global cell (budget and
// operational counters) in its last page, without another 8 MiB bucket.
const BUDGET_PAGE: u64 = 127;
const EXPIRY_MEMORY_ID: u8 = 3;
pub(crate) const CLEANUP_BATCH: usize = 256;
pub(crate) const PIGGYBACK_PRUNE_BATCH: usize = 8;
pub(crate) const LEGACY_MIGRATION_BATCH: usize = 64;
pub(crate) const LEGACY_SCHEMA: u16 = 10;
pub(crate) const STABLE_SCHEMA: u16 = 11;

const IN_FLIGHT_MAX_KEY: [u8; 28] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
];
const FIRST_RETIRE_KEY: [u8; 28] = [
    0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

fn memory(id: u8) -> Memory {
    MEMORY.with_borrow(|m| m.get(MemoryId::new(id)))
}

thread_local! {
    static MEMORY: RefCell<MemoryManager<DefaultMemoryImpl>> =
        RefCell::new(MemoryManager::init(DefaultMemoryImpl::default()));
    static CONFIG: RefCell<StableCell<CompactStored<Option<Config>>, CellMemory>> =
        RefCell::new(StableCell::init(
            RestrictedMemory::new(memory(0), 0..BUDGET_PAGE),
            CompactStored::new(&None),
        ));
    // Raw CBOR bytes keep overwrite/removal free of old-value decoding while
    // preserving 100% binary compatibility with live schema 10 MemoryId(1).
    static HOMES: RefCell<StableBTreeMap<Vec<u8>, Vec<u8>, Memory>> =
        RefCell::new(StableBTreeMap::init(memory(1)));
    // Keep compact encoded results so replacement/cleanup discards bytes without decoding.
    static EXECUTIONS: RefCell<StableBTreeMap<Vec<u8>, Vec<u8>, Memory>> =
        RefCell::new(StableBTreeMap::init(memory(2)));
    // Lazy fixed-size expiry and in-flight index:
    // `[retire_at_be: 8B | account_id: 12B | seq_be: 8B] -> ()`.
    // `retire_at == 0` marks InFlight; `seq == 0` marks midnight budget eviction.
    static EXPIRY: RefCell<Option<ExpiryMap>> = const { RefCell::new(None) };
    static GLOBAL: RefCell<StableCell<CompactStored<model::Global>, CellMemory>> =
        RefCell::new(StableCell::init(
            RestrictedMemory::new(memory(0), BUDGET_PAGE..BUDGET_PAGE + 1),
            CompactStored::new(&model::Global::default()),
        ));
    static CACHED_CONFIG: RefCell<Option<CachedConfig>> = const { RefCell::new(None) };
    // Executions whose management call this module instance awaits. An upgrade
    // empties it and a trapped callback drops its entry, so an InFlight record
    // absent here lost its callback.
    static AWAITING: RefCell<BTreeSet<([u8; 12], u64)>> = const { RefCell::new(BTreeSet::new()) };
    // Inclusive next key in the in-flight prefix after an upgrade or callback trap.
    static ABANDONED_CURSOR: Cell<Option<[u8; 28]>> = const { Cell::new(None) };
    // Heap RAII marker preventing `initialize_keys` from locking in `Initializing` after a trap.
    static INITIALIZING: Cell<bool> = const { Cell::new(false) };
    #[cfg(target_arch = "wasm32")]
    static NEXT_CLEANUP: Cell<Option<(ic_cdk_timers::TimerId, u64)>> = const { Cell::new(None) };
    #[cfg(not(target_arch = "wasm32"))]
    static NEXT_CLEANUP_AT: Cell<Option<u64>> = const { Cell::new(None) };
}

fn ensure_cached_config() {
    let needs_load = CACHED_CONFIG.with_borrow(Option::is_none);
    if needs_load {
        let config = CONFIG.with_borrow(|t| t.get().value().expect("initialized"));
        CACHED_CONFIG.with_borrow_mut(|slot| *slot = Some(CachedConfig::from_config(config)));
    }
}

/// Borrow the heap-cached configuration without cloning `ConfigRepr`.
pub(crate) fn with_config<R>(f: impl FnOnce(&CachedConfig) -> R) -> R {
    ensure_cached_config();
    CACHED_CONFIG.with_borrow(|slot| f(slot.as_ref().expect("cached config")))
}

/// Return a cloned `Config` for administrative mutations and upgrade checks.
pub(crate) fn cfg() -> Config {
    with_config(|cached| cached.config.clone())
}

/// Persist `Config`, refresh the heap cache, and sync IC certified data.
pub(crate) fn save_cfg(c: &Config) {
    CONFIG.with_borrow_mut(|t| t.set(CompactStored::some(c)));
    CACHED_CONFIG.with_borrow_mut(|slot| *slot = Some(CachedConfig::from_config(c.clone())));
    sync_certified_data(c);
}

/// Load `Config` directly from stable storage (used on `post_upgrade` to bypass stale cache).
pub(crate) fn load_stable_cfg() -> Config {
    CONFIG.with_borrow(|t| t.get().value().expect("initialized"))
}

/// Publish the verified 32-byte derived public-key fingerprint as `certified_data`.
pub(crate) fn sync_certified_data(c: &Config) {
    #[cfg(target_arch = "wasm32")]
    if c.state.initialization == Initialization::Ready
        && let Some(fp) = c.state.fingerprint
    {
        ic_cdk::api::certified_data_set(fp.as_slice());
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = c;
}

/// Refresh only the heap cache without writing `CONFIG` back to stable memory.
pub(crate) fn refresh_cache(c: Config) {
    sync_certified_data(&c);
    CACHED_CONFIG.with_borrow_mut(|slot| *slot = Some(CachedConfig::from_config(c)));
}

fn with_expiry<R>(f: impl FnOnce(Option<&ExpiryMap>) -> R) -> R {
    EXPIRY.with_borrow_mut(|slot| {
        if slot.is_none() {
            let mem = memory(EXPIRY_MEMORY_ID);
            if mem.size() > 0 {
                *slot = Some(StableBTreeMap::init(mem));
            }
        }
        f(slot.as_ref())
    })
}

fn with_expiry_mut<R>(f: impl FnOnce(&mut ExpiryMap) -> R) -> R {
    EXPIRY.with_borrow_mut(|slot| {
        let map = slot.get_or_insert_with(|| StableBTreeMap::init(memory(EXPIRY_MEMORY_ID)));
        f(map)
    })
}

pub(crate) fn accounts() -> u64 {
    HOMES.with_borrow(|t| t.len())
}

pub(crate) fn expiry_len() -> u64 {
    with_expiry(|m| m.map_or(0, StableBTreeMap::len))
}

pub(crate) fn home(account_id: &AccountId) -> Option<model::Home> {
    HOMES.with_borrow(|t| t.get(&account_id.to_vec()).map(|b| decode_home(&b)))
}

fn put_home(account: &AccountId, h: &mut model::Home, now: u64) {
    h.compact_budgets(now);
    let key = account.to_vec();
    if h.is_idle(now) {
        HOMES.with_borrow_mut(|t| {
            t.remove(&key);
        });
        return;
    }
    let encoded = encode_home(h);
    HOMES.with_borrow_mut(|t| {
        t.insert(key, encoded);
    });
    if let Some(reset_at) = h.next_budget_reset_ms(now) {
        with_expiry_mut(|e| {
            e.insert(expiry_key(reset_at, account.0, 0), ());
        });
    }
}

/// Load an active account's home if present, resolving any upgrade-abandoned
/// in-flight executions to `Unknown`. Returns `(home, existed)`.
pub(crate) fn load_or_default_home(
    account_id: &AccountId,
    now: u64,
    unknown_retention_ms: u64,
) -> (model::Home, bool) {
    let key = account_id.to_vec();
    let existing = HOMES.with_borrow(|t| t.get(&key).map(|b| decode_home(&b)));
    match existing {
        Some(mut h) => {
            if resolve_abandoned(account_id, &mut h, unknown_retention_ms) {
                put_home(account_id, &mut h, now);
            }
            (h, true)
        }
        None => (model::Home::default(), false),
    }
}

/// An in-flight `initialize_keys` call guarded against callback traps.
pub(crate) struct InitializingGuard;

impl InitializingGuard {
    pub(crate) fn try_begin() -> Result<Self> {
        ensure(!INITIALIZING.get(), Error::Pending)?;
        INITIALIZING.set(true);
        Ok(Self)
    }
}

impl Drop for InitializingGuard {
    fn drop(&mut self) {
        INITIALIZING.set(false);
    }
}

pub(crate) fn is_initializing() -> bool {
    INITIALIZING.get()
}

/// An execution awaiting its management call. Dropping it ends the wait, also
/// when a trap after the await makes ic-cdk cancel the call's task; only an
/// upgrade empties the set without a drop.
pub(crate) struct AwaitingCall(([u8; 12], u64));

impl AwaitingCall {
    pub(crate) fn begin(account_id: &AccountId, sequence: u64) -> Self {
        let key = (account_id.0, sequence);
        AWAITING.with_borrow_mut(|s| s.insert(key));
        Self(key)
    }
}

impl Drop for AwaitingCall {
    fn drop(&mut self) {
        AWAITING.with_borrow_mut(|s| s.remove(&self.0));
        #[cfg(target_arch = "wasm32")]
        if ic_cdk::futures::is_recovering_from_trap() {
            let (account, sequence) = self.0;
            let key = expiry_key(0, account, sequence);
            ABANDONED_CURSOR.set(Some(
                ABANDONED_CURSOR.get().map_or(key, |cursor| cursor.min(key)),
            ));
            sync_cleanup_timer(nanos_to_millis(ic_cdk::api::time()), 0);
        }
    }
}

pub(crate) fn awaiting(account: [u8; 12], sequence: u64) -> bool {
    AWAITING.with_borrow(|s| s.contains(&(account, sequence)))
}

/// Mark as `Unknown` the `InFlight` executions this module instance does not
/// await, rewriting their stored results and shifting their `EXPIRY` keys from
/// `0` to `unknown_retire_at`.
fn resolve_abandoned(
    account_id: &AccountId,
    h: &mut model::Home,
    unknown_retention_ms: u64,
) -> bool {
    let abandoned = h.abandon(|seq| awaiting(account_id.0, seq), unknown_retention_ms);
    if abandoned.is_empty() {
        return false;
    }
    EXECUTIONS.with_borrow_mut(|t| {
        for (sequence, _) in &abandoned {
            let key = execution_key(account_id.as_slice(), *sequence);
            let old = t.get(&key).expect("result");
            t.insert(key, rewrite_abandoned_result(&old));
        }
    });
    with_expiry_mut(|e| {
        for (sequence, retire_at) in &abandoned {
            e.remove(&expiry_key(0, account_id.0, *sequence));
            e.insert(expiry_key(*retire_at, account_id.0, *sequence), ());
        }
    });
    count_unknown(abandoned.len() as u64, abandoned.len() as u64);
    true
}

/// Commit the active account metadata, one execution result, and expiry index updates.
pub(crate) fn save_execution(
    account_id: &AccountId,
    h: &mut model::Home,
    sequence: u64,
    result: &ExecutionResult,
    new_retire_at: u64,
    removed: &[model::PrunedEntry],
    now: u64,
) {
    remove_pruned_entries(account_id, removed);
    EXECUTIONS.with_borrow_mut(|t| {
        t.insert(
            execution_key(account_id.as_slice(), sequence),
            encode_result(result),
        );
    });
    with_expiry_mut(|e| {
        if new_retire_at > 0 {
            e.remove(&expiry_key(0, account_id.0, sequence));
        }
        e.insert(expiry_key(new_retire_at, account_id.0, sequence), ());
    });
    put_home(account_id, h, now);
}

fn remove_pruned_entries(account: &AccountId, removed: &[model::PrunedEntry]) {
    if removed.is_empty() {
        return;
    }
    let mut unknown_removed = 0;
    EXECUTIONS.with_borrow_mut(|t| {
        for entry in removed {
            t.remove(&execution_key(account.as_slice(), entry.sequence));
            // Unmigrated schema 10 results have no index entry or active gauge yet.
            if entry.retire_at != 0 {
                with_expiry_mut(|index| {
                    index.remove(&expiry_key(entry.retire_at, account.0, entry.sequence))
                });
                unknown_removed += u64::from(entry.was_unknown);
            }
        }
    });
    record_pruned(removed.len() as u64, unknown_removed);
}

/// Close an Unknown without turning a later replay into a zero-cost Failed(Expired).
pub(crate) fn retire_unknown(account_id: &AccountId, h: &mut model::Home, sequence: u64, now: u64) {
    let entry = h.executions.get_mut(&sequence).expect("checked unknown");
    let retire_at = entry.retire_at;
    let keep_until = entry.expires_at.saturating_add(model::MIN_RETENTION_MS);
    if now < keep_until {
        let mut result = execution(account_id, sequence, entry.request_id).expect("unknown result");
        result.outcome = ExecutionOutcome::ResultExpired;
        entry.state = model::ExecutionState::Terminal;
        entry.retire_at = keep_until;
        if retire_at != 0 {
            with_expiry_mut(|e| e.remove(&expiry_key(retire_at, account_id.0, sequence)));
        }
        save_execution(account_id, h, sequence, &result, keep_until, &[], now);
        if retire_at != 0 {
            record_pruned(0, 1);
        }
    } else {
        h.executions.remove(&sequence);
        remove_pruned_entries(
            account_id,
            &[model::PrunedEntry {
                sequence,
                retire_at,
                was_unknown: true,
            }],
        );
        put_home(account_id, h, now);
    }
}

pub(crate) fn execution(
    account_id: &AccountId,
    sequence: u64,
    request_id: Hash,
) -> Result<ExecutionResult> {
    let bytes = EXECUTIONS.with_borrow(|t| t.get(&execution_key(account_id.as_slice(), sequence)));
    let bytes = bytes.ok_or(Error::NotFound)?;
    Ok(with_config(|cached| {
        decode_result(&bytes, account_id, request_id, cached)
    }))
}

fn update_global(f: impl FnOnce(&mut model::Global) -> Result<()>) -> Result<()> {
    GLOBAL.with_borrow_mut(|t| {
        let mut global = t.get().value();
        f(&mut global)?;
        t.set(CompactStored::new(&global));
        Ok(())
    })
}

pub(crate) fn reserve_budget(now: u64, cycles: u128, config: &CoseInit) -> Result<()> {
    update_global(|g| {
        g.budget
            .reserve(now, cycles, config.daily_executions, config.daily_cycles)
    })
}

/// Settle a global reservation; see [`dmsg_runtime::Budget::settle`].
pub(crate) fn settle_budget(reserved_at: u64, reserved: u128, charged: u128, executed: bool) {
    update_global(|g| {
        g.budget.settle(reserved_at, reserved, charged, executed);
        Ok(())
    })
    .expect("settlement");
}

pub(crate) fn record_failure(now: u64) {
    update_global(|g| {
        g.record_failure(now);
        Ok(())
    })
    .expect("failure count");
}

pub(crate) fn count_unknown(total_delta: u64, active_delta: u64) {
    update_global(|g| {
        g.unknown = g.unknown.saturating_add(total_delta);
        g.active_unknown = g.active_unknown.saturating_add(active_delta);
        Ok(())
    })
    .expect("unknown count");
}

fn record_pruned(total_removed: u64, unknown_removed: u64) {
    update_global(|g| {
        g.pruned_total = g.pruned_total.saturating_add(total_removed);
        g.active_unknown = g.active_unknown.saturating_sub(unknown_removed);
        Ok(())
    })
    .expect("pruned count");
}

pub(crate) fn wasm_memory_bytes() -> u64 {
    #[cfg(target_arch = "wasm32")]
    {
        (core::arch::wasm32::memory_size(0) as u64).saturating_mul(65_536)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        0
    }
}

pub(crate) fn liquid_cycle_balance() -> u128 {
    #[cfg(target_arch = "wasm32")]
    {
        ic_cdk::api::canister_liquid_cycle_balance()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        u128::MAX
    }
}

pub(crate) fn next_cleanup_at() -> Option<u64> {
    #[cfg(target_arch = "wasm32")]
    {
        NEXT_CLEANUP.get().map(|(_, at)| at)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        NEXT_CLEANUP_AT.get()
    }
}

pub(crate) fn stats(now: u64) -> CoseStats {
    let global = GLOBAL.with_borrow(|t| t.get().value());
    let day = now / DAY;
    let (executions_today, cycles_today) = if global.budget.day == day {
        (global.budget.executions, global.budget.cycles)
    } else {
        (0, 0)
    };
    let max_accounts = with_config(|c| c.config.account_limits.max_active_accounts);
    CoseStats {
        accounts: accounts(),
        max_accounts,
        results: EXECUTIONS.with_borrow(|t| t.len()),
        in_flight: AWAITING.with_borrow(|s| s.len() as u64),
        unknown: global.unknown,
        budget_day: day,
        executions_today,
        cycles_today,
        stable_pages: ic_cdk::api::stable_size(),
        cycles: ic_cdk::api::canister_cycle_balance(),
    }
}

pub(crate) fn runtime_stats(now: u64) -> CoseRuntimeStats {
    let global = GLOBAL.with_borrow(|t| t.get().value());
    let day = now / DAY;
    let (executions_today, cycles_today) = if global.budget.day == day {
        (global.budget.executions, global.budget.cycles)
    } else {
        (0, 0)
    };
    let (user_homes, paused_homes, account_limits, legacy_migration_pending) = with_config(|c| {
        (
            c.config.state.config.user_homes.len() as u32,
            c.config.paused_homes.clone(),
            c.config.account_limits.clone(),
            c.config.legacy_migration_cursor.is_some(),
        )
    });
    CoseRuntimeStats {
        active_accounts: accounts(),
        max_active_accounts: account_limits.max_active_accounts,
        results: EXECUTIONS.with_borrow(|t| t.len()),
        expiry_entries: expiry_len(),
        in_flight: AWAITING.with_borrow(|s| s.len() as u64),
        unknown_total: global.unknown,
        active_unknown: global.active_unknown,
        budget_day: day,
        executions_today,
        cycles_today,
        failed_today: global.failures_today(day),
        pruned_total: global.pruned_total,
        user_homes,
        paused_homes,
        account_limits,
        next_cleanup_at: next_cleanup_at(),
        legacy_migration_pending,
        stable_pages: ic_cdk::api::stable_size(),
        wasm_memory_bytes: wasm_memory_bytes(),
        cycles: ic_cdk::api::canister_cycle_balance(),
        liquid_cycles: liquid_cycle_balance(),
    }
}

/// Migrate up to `max_homes` legacy schema 10 rows from `MemoryId(1)` into the
/// Option C expiry index, dropping idle tombstones and rewriting abandoned
/// `InFlight` entries as `Unknown`. Returns `(scanned, removed_results, next_cursor)`.
pub(crate) fn migrate_legacy_homes(
    after: Option<AccountId>,
    now: u64,
    limits: &CoseAccountLimits,
    max_homes: usize,
    within_budget: impl Fn() -> bool,
) -> (u32, u32, Option<AccountId>) {
    let start = after.map_or_else(Vec::new, |id| id.to_vec());
    let mut keys: Vec<Vec<u8>> = Vec::new();
    let mut has_more = false;
    HOMES.with_borrow(|t| {
        for key in t.keys_range((RangeBound::Excluded(start), RangeBound::Unbounded)) {
            if keys.len() == max_homes {
                has_more = true;
                break;
            }
            keys.push(key);
        }
    });
    let mut scanned = 0u32;
    let mut results_removed = 0u32;
    let mut last = None;
    let mut stopped_early = false;
    let mut active_unknown_added = 0u64;
    for raw_key in keys {
        if scanned > 0 && !within_budget() {
            stopped_early = true;
            break;
        }
        let account_id = AccountId::try_from(raw_key.as_slice()).expect("account key");
        let Some(raw_home) = HOMES.with_borrow(|t| t.get(&raw_key)) else {
            last = Some(account_id);
            scanned += 1;
            continue;
        };
        let mut h = decode_home(&raw_home);
        resolve_abandoned(&account_id, &mut h, limits.unknown_retention_ms);
        let removed = h.prune(now, limits);
        remove_pruned_entries(&account_id, &removed);
        results_removed += removed.len() as u32;
        if !h.executions.is_empty() {
            with_expiry_mut(|e| {
                for (&seq, exec) in &mut h.executions {
                    // Live writes may have already migrated this entry ahead of the cursor.
                    if exec.retire_at == 0 && exec.state != model::ExecutionState::InFlight {
                        exec.retire_at = exec.effective_retire_at(limits);
                        e.insert(expiry_key(exec.retire_at, account_id.0, seq), ());
                        active_unknown_added +=
                            u64::from(exec.state == model::ExecutionState::Unknown);
                    }
                }
            });
        }
        put_home(&account_id, &mut h, now);
        scanned += 1;
        last = Some(account_id);
    }
    if active_unknown_added != 0 {
        count_unknown(0, active_unknown_added);
    }
    let next = if has_more || stopped_early {
        last
    } else {
        None
    };
    (scanned, results_removed, next)
}

pub(crate) fn start_abandoned_scan() {
    ABANDONED_CURSOR.set(with_expiry(|map| {
        map?.keys_range(..=IN_FLIGHT_MAX_KEY).next()
    }));
}

fn resolve_abandoned_from_index(
    now: u64,
    unknown_retention_ms: u64,
    max_entries: usize,
    within_budget: impl Fn() -> bool,
) -> (u32, Option<AccountId>, bool) {
    let Some(start) = ABANDONED_CURSOR.take() else {
        return (0, None, false);
    };
    let keys: Vec<_> = with_expiry(|map| {
        map.into_iter()
            .flat_map(|m| m.keys_range(start..=IN_FLIGHT_MAX_KEY))
            .take(max_entries + 1)
            .collect()
    });
    let mut touched = 0u32;
    let mut last = None;
    let mut exhausted = false;
    for (i, key) in keys.into_iter().enumerate() {
        if i == max_entries || (i > 0 && !within_budget()) {
            ABANDONED_CURSOR.set(Some(key));
            exhausted = i < max_entries;
            break;
        }
        let (_, account_id, seq) = parse_expiry_key(&key);
        if awaiting(account_id.0, seq) {
            continue;
        }
        if last == Some(account_id) {
            // All non-awaiting InFlight records for this account were already handled above;
            // drop any extra stale index marker without reloading the Home row.
            with_expiry_mut(|e| {
                e.remove(&key);
            });
            continue;
        }
        if let Some(mut h) = home(&account_id) {
            if resolve_abandoned(&account_id, &mut h, unknown_retention_ms) {
                put_home(&account_id, &mut h, now);
            } else {
                // Stale index marker left behind if the record was already resolved.
                with_expiry_mut(|e| {
                    e.remove(&key);
                });
            }
        } else {
            with_expiry_mut(|e| {
                e.remove(&key);
            });
        }
        touched += 1;
        last = Some(account_id);
    }
    (touched, last, exhausted)
}

/// Remove up to `max_entries` expired results and idle accounts in `O(expired)`,
/// never scanning active non-expired or unrelated historical accounts.
pub(crate) fn prune_executions(
    now: u64,
    max_entries: usize,
    within_budget: impl Fn() -> bool,
) -> ExecutionCleanup {
    let (limits, migration_cursor) = with_config(|c| {
        (
            c.config.account_limits.clone(),
            c.config.legacy_migration_cursor,
        )
    });
    let mut homes_scanned = 0u32;
    let mut results_removed = 0u32;
    let mut last = None;

    if let Some(cursor) = migration_cursor {
        let (scanned, removed, next) = migrate_legacy_homes(
            Some(cursor),
            now,
            &limits,
            LEGACY_MIGRATION_BATCH,
            &within_budget,
        );
        homes_scanned += scanned;
        results_removed += removed;
        let mut c = cfg();
        c.legacy_migration_cursor = next;
        save_cfg(&c);
        if next.is_some() {
            return ExecutionCleanup {
                next_after: next,
                homes_scanned,
                results_removed,
            };
        }
    }

    let mut abandoned_exhausted = false;
    if homes_scanned == 0 || within_budget() {
        let (abandoned_homes, abandoned_last, exhausted) = resolve_abandoned_from_index(
            now,
            limits.unknown_retention_ms,
            max_entries,
            &within_budget,
        );
        homes_scanned += abandoned_homes;
        abandoned_exhausted = exhausted;
        if abandoned_last.is_some() {
            last = abandoned_last;
        }
    }

    if !abandoned_exhausted && (homes_scanned == 0 || within_budget()) {
        let (scanned, removed, expired_last) = prune_expired(now, max_entries, within_budget);
        homes_scanned += scanned;
        results_removed += removed;
        last = expired_last.or(last);
    }
    let more_due =
        ABANDONED_CURSOR.get().is_some() || earliest_retire_at().is_some_and(|at| at <= now);
    ExecutionCleanup {
        next_after: more_due.then_some(last.unwrap_or(AccountId([0; 12]))),
        homes_scanned,
        results_removed,
    }
}

fn prune_expired(
    now: u64,
    max_entries: usize,
    within_budget: impl Fn() -> bool,
) -> (u32, u32, Option<AccountId>) {
    if now == 0 {
        return (0, 0, None);
    }
    let end_key = expiry_key(now, [0xff; 12], u64::MAX);
    let mut grouped: BTreeMap<AccountId, Vec<[u8; 28]>> = BTreeMap::new();
    with_expiry(|opt| {
        let Some(map) = opt else {
            return;
        };
        for key in map.keys_range(FIRST_RETIRE_KEY..=end_key).take(max_entries) {
            let (_, account_id, _) = parse_expiry_key(&key);
            grouped.entry(account_id).or_default().push(key);
        }
    });

    let mut homes_scanned = 0;
    let mut last = None;
    let mut total_removed = 0u32;
    let mut unknown_removed = 0u64;
    for (account_id, keys) in grouped {
        if homes_scanned > 0 && !within_budget() {
            break;
        }
        homes_scanned += 1;
        last = Some(account_id);
        if let Some(mut h) = home(&account_id) {
            let mut changed = false;
            for key in &keys {
                let (retire_at, _, seq) = parse_expiry_key(key);
                if seq == 0 {
                    // Midnight budget eviction sentinel: re-evaluate idleness below.
                    changed = true;
                    continue;
                }
                if h.executions.get(&seq).is_some_and(|e| {
                    e.state != model::ExecutionState::InFlight && e.retire_at == retire_at
                }) {
                    let entry = h.executions.remove(&seq).expect("checked entry");
                    EXECUTIONS.with_borrow_mut(|t| {
                        t.remove(&execution_key(account_id.as_slice(), seq));
                    });
                    total_removed += 1;
                    if entry.state == model::ExecutionState::Unknown {
                        unknown_removed += 1;
                    }
                    changed = true;
                }
            }
            if changed {
                put_home(&account_id, &mut h, now);
            }
        }
        with_expiry_mut(|e| {
            for key in &keys {
                e.remove(key);
            }
        });
    }
    if total_removed > 0 {
        record_pruned(u64::from(total_removed), unknown_removed);
    }
    (homes_scanned, total_removed, last)
}

/// Opportunistically reclaim a small bounded batch of due entries before
/// saving a new active account, keeping the canister self-cleaning under load.
pub(crate) fn piggyback_prune(now: u64) {
    prune_expired(now, PIGGYBACK_PRUNE_BATCH, || true);
}

pub(crate) fn earliest_retire_at() -> Option<u64> {
    with_expiry(|opt| {
        let map = opt?;
        let key = map
            .keys_range((
                RangeBound::Included(FIRST_RETIRE_KEY),
                RangeBound::Unbounded,
            ))
            .next()?;
        Some(parse_expiry_key(&key).0)
    })
}

/// Desired timestamp (Unix ms) for the next on-demand cleanup timer, or `None` when idle.
pub(crate) fn desired_cleanup_at(now: u64) -> Option<u64> {
    if with_config(|c| c.config.legacy_migration_cursor.is_some())
        || ABANDONED_CURSOR.get().is_some()
    {
        return Some(now);
    }
    earliest_retire_at()
}

/// Arm or clear the single-shot background cleanup timer. Zero ticks run when idle.
pub(crate) fn sync_cleanup_timer(now: u64, min_delay_ms: u64) {
    let desired = desired_cleanup_at(now).map(|at| at.max(now.saturating_add(min_delay_ms)));
    #[cfg(target_arch = "wasm32")]
    {
        match (NEXT_CLEANUP.get(), desired) {
            (Some((id, _)), None) => {
                ic_cdk_timers::clear_timer(id);
                NEXT_CLEANUP.set(None);
            }
            (None, None) => {}
            (Some((_, armed)), Some(target)) if armed <= target && armed >= now => {}
            (prev, Some(target)) => {
                if let Some((id, _)) = prev {
                    ic_cdk_timers::clear_timer(id);
                }
                let delay = std::time::Duration::from_millis(target.saturating_sub(now));
                let id = ic_cdk_timers::set_timer(delay, async {
                    NEXT_CLEANUP.set(None);
                    let at = nanos_to_millis(ic_cdk::api::time());
                    const TIMER_INSTRUCTIONS: u64 = 5_000_000_000;
                    let page = prune_executions(at, CLEANUP_BATCH, || {
                        ic_cdk::api::instruction_counter() < TIMER_INSTRUCTIONS
                    });
                    let spacing = if page.next_after.is_some() { 1_000 } else { 0 };
                    sync_cleanup_timer(at, spacing);
                });
                NEXT_CLEANUP.set(Some((id, target)));
            }
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        NEXT_CLEANUP_AT.set(desired);
    }
}

fn execution_key(account: &[u8], sequence: u64) -> Vec<u8> {
    let mut key = Vec::with_capacity(20);
    key.extend_from_slice(account);
    key.extend_from_slice(&sequence.to_be_bytes());
    key
}

pub(crate) fn expiry_key(retire_at: u64, account: [u8; 12], sequence: u64) -> [u8; 28] {
    let mut key = [0u8; 28];
    key[..8].copy_from_slice(&retire_at.to_be_bytes());
    key[8..20].copy_from_slice(&account);
    key[20..28].copy_from_slice(&sequence.to_be_bytes());
    key
}

fn parse_expiry_key(key: &[u8; 28]) -> (u64, AccountId, u64) {
    let retire_at = u64::from_be_bytes(key[..8].try_into().expect("retire_at"));
    let account = AccountId(key[8..20].try_into().expect("account"));
    let seq = u64::from_be_bytes(key[20..28].try_into().expect("sequence"));
    (retire_at, account, seq)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmsg_protocol::sha256;

    fn init_test_config() {
        let pk = vec![9u8; 96];
        let fp = sha256(&pk);
        save_cfg(&Config {
            schema: STABLE_SCHEMA,
            state: KeyState {
                config: CoseInit {
                    issuer_namespace: "https://dmsg.test/u/".into(),
                    environment: Environment::Local,
                    executing_canister: Principal::from_slice(&[2, 1]),
                    user_homes: vec![Principal::from_slice(&[1, 1])],
                    derivation_version: 2,
                    master: MasterKey {
                        key_name: "key_1".into(),
                        expected_fingerprint: Hash::new([0; 32]),
                    },
                    daily_executions: 100,
                    daily_cycles: 1_000_000_000_000,
                    governance: Principal::from_slice(&[3, 1]),
                },
                initialization: Initialization::Ready,
                fingerprint: Some(fp),
                error: None,
            },
            public_key: Some(pk),
            account_limits: CoseAccountLimits::default(),
            paused_homes: vec![],
            legacy_migration_cursor: None,
        });
    }

    #[test]
    fn cleanup_discards_encoded_bodies_evicts_idle_homes_and_retires_unknown_after_ttl() {
        init_test_config();
        let limits = CoseAccountLimits::default();
        let account = AccountId([71; 12]);
        let mut h = model::Home::default();
        let unknown_retire = MINUTE + limits.unknown_retention_ms;
        let term_retire = MINUTE + limits.result_retention_ms;
        h.executions.insert(
            1,
            model::Execution {
                request_id: Hash::new([1; 32]),
                digest: Hash::new([7; 32]),
                expires_at: MINUTE,
                retire_at: unknown_retire,
                state: model::ExecutionState::Unknown,
            },
        );
        h.executions.insert(
            2,
            model::Execution {
                request_id: Hash::new([2; 32]),
                digest: Hash::new([7; 32]),
                expires_at: MINUTE,
                retire_at: term_retire,
                state: model::ExecutionState::Terminal,
            },
        );
        let unknown = ExecutionResult {
            request_id: Hash::new([1; 32]),
            cycles_cost_upper_bound: 5,
            cycles_charged: 0,
            outcome: ExecutionOutcome::Unknown(Error::ExecutionUnknown),
        };
        save_execution(&account, &mut h, 1, &unknown, unknown_retire, &[], 2);
        count_unknown(1, 1);
        // Cleanup must not parse retired bodies: invalid CBOR must not trap.
        EXECUTIONS.with_borrow_mut(|t| {
            t.insert(execution_key(account.as_slice(), 2), vec![0xff; 4096]);
        });
        with_expiry_mut(|e| {
            e.insert(expiry_key(term_retire, account.0, 2), ());
        });

        let cleaned = prune_executions(2 * DAY, CLEANUP_BATCH, || true);
        assert_eq!(cleaned.results_removed, 1);
        assert_eq!(cleaned.next_after, None);
        assert_eq!(execution(&account, 1, Hash::new([1; 32])), Ok(unknown));
        assert_eq!(
            execution(&account, 2, Hash::new([2; 32])),
            Err(Error::NotFound)
        );
        assert_eq!(home(&account).unwrap().executions.len(), 1);
        assert_eq!(GLOBAL.with_borrow(|t| t.get().value().active_unknown), 1);

        // Once unknown_retention_ms passes, Unknown retires and the idle Home is deleted.
        let cleaned = prune_executions(8 * DAY, CLEANUP_BATCH, || true);
        assert_eq!(cleaned.results_removed, 1);
        assert_eq!(home(&account), None);
        assert_eq!(accounts(), 0);
        assert_eq!(expiry_len(), 0);
        assert_eq!(GLOBAL.with_borrow(|t| t.get().value().active_unknown), 0);
        assert_eq!(GLOBAL.with_borrow(|t| t.get().value().unknown), 1);
    }

    #[test]
    fn cleanup_resolves_abandoned_in_flight_calls_from_expiry_index() {
        init_test_config();
        let account = AccountId([72; 12]);
        let mut h = model::Home::default();
        let executing = |sequence: u64| ExecutionResult {
            request_id: Hash::new([sequence as u8; 32]),
            cycles_cost_upper_bound: 5,
            cycles_charged: 0,
            outcome: ExecutionOutcome::Executing,
        };
        for sequence in 1..=2 {
            h.executions.insert(
                sequence,
                model::Execution {
                    request_id: executing(sequence).request_id,
                    digest: Hash::new([7; 32]),
                    expires_at: MINUTE,
                    retire_at: 0,
                    state: model::ExecutionState::InFlight,
                },
            );
            save_execution(&account, &mut h, sequence, &executing(sequence), 0, &[], 2);
        }
        let unknown = |sequence| ExecutionResult {
            outcome: ExecutionOutcome::Unknown(Error::ExecutionUnknown),
            ..executing(sequence)
        };
        let call = AwaitingCall::begin(&account, 1);
        // Steady-state scheduling does not traverse the in-flight prefix. A sweep
        // started by an upgrade must make progress even across live entries.
        assert_eq!(desired_cleanup_at(2), None);
        start_abandoned_scan();
        let skipped = prune_executions(2, 1, || true);
        assert_eq!(skipped.homes_scanned, 0);
        assert!(skipped.next_after.is_some());
        let cleaned = prune_executions(2, 1, || true);
        assert_eq!((cleaned.homes_scanned, cleaned.results_removed), (1, 0));
        assert_eq!(cleaned.next_after, None);
        assert_eq!(execution(&account, 1, Hash::new([1; 32])), Ok(executing(1)));
        assert_eq!(execution(&account, 2, Hash::new([2; 32])), Ok(unknown(2)));
        assert_eq!(GLOBAL.with_borrow(|t| t.get().value().unknown), 1);
        assert_eq!(GLOBAL.with_borrow(|t| t.get().value().active_unknown), 1);

        drop(call);
        start_abandoned_scan();
        prune_executions(2, CLEANUP_BATCH, || true);
        assert_eq!(execution(&account, 1, Hash::new([1; 32])), Ok(unknown(1)));
        assert_eq!(GLOBAL.with_borrow(|t| t.get().value().unknown), 2);
        assert_eq!(GLOBAL.with_borrow(|t| t.get().value().active_unknown), 2);
    }

    #[test]
    fn legacy_migration_counts_unknowns_once_across_live_writes_and_expiry() {
        init_test_config();
        let limits = CoseAccountLimits::default();
        let account = AccountId([73; 12]);
        let mut h = model::Home::default();
        for (seq, state) in [
            (1, model::ExecutionState::InFlight),
            (2, model::ExecutionState::Unknown),
        ] {
            let request_id = Hash::new([seq as u8; 32]);
            h.executions.insert(
                seq,
                model::Execution {
                    request_id,
                    digest: request_id,
                    expires_at: MINUTE,
                    retire_at: 0,
                    state,
                },
            );
            let result = ExecutionResult {
                request_id,
                cycles_cost_upper_bound: 5,
                cycles_charged: 0,
                outcome: if seq == 1 {
                    ExecutionOutcome::Executing
                } else {
                    ExecutionOutcome::Unknown(Error::ExecutionUnknown)
                },
            };
            EXECUTIONS.with_borrow_mut(|t| {
                t.insert(
                    execution_key(account.as_slice(), seq),
                    encode_result(&result),
                )
            });
        }
        put_home(&account, &mut h, 2);
        count_unknown(1, 0); // Schema 10 tracked only the lifetime Unknown count.
        let mut config = cfg();
        config.legacy_migration_cursor = Some(AccountId([72; 12]));
        save_cfg(&config);
        piggyback_prune(2);
        assert_eq!(
            cfg().legacy_migration_cursor,
            config.legacy_migration_cursor
        );
        assert_eq!(expiry_len(), 0);
        let (mut h, _) = load_or_default_home(&account, 2, limits.unknown_retention_ms);
        retire_unknown(&account, &mut h, 2, MINUTE);
        assert_eq!(GLOBAL.with_borrow(|t| t.get().value().active_unknown), 1);
        migrate_legacy_homes(None, MINUTE, &limits, 1, || true);
        let global = GLOBAL.with_borrow(|t| t.get().value());
        assert_eq!((global.unknown, global.active_unknown), (2, 1));
        assert_eq!(expiry_len(), 2);
        // A resumed migration can encounter these same indexed rows after their TTL.
        migrate_legacy_homes(
            None,
            MINUTE + limits.unknown_retention_ms,
            &limits,
            1,
            || true,
        );
        assert_eq!(expiry_len(), 0);
        assert_eq!(accounts(), 0);
        let global = GLOBAL.with_borrow(|t| t.get().value());
        assert_eq!(
            (global.unknown, global.active_unknown, global.pruned_total),
            (2, 0, 2)
        );
    }

    #[test]
    fn cleanup_never_scans_unexpired_homes_and_resumes_when_out_of_budget() {
        init_test_config();
        let limits = CoseAccountLimits::default();
        // Insert 4 expired accounts and 10 unexpired accounts.
        for n in 1..=14u8 {
            let account = AccountId([n; 12]);
            let expires_at = if n <= 4 { MINUTE } else { 10 * DAY };
            let retire_at = expires_at + limits.result_retention_ms;
            let mut h = model::Home::default();
            let req = Hash::new([n; 32]);
            h.executions.insert(
                1,
                model::Execution {
                    request_id: req,
                    digest: Hash::new([7; 32]),
                    expires_at,
                    retire_at,
                    state: model::ExecutionState::Terminal,
                },
            );
            let res = ExecutionResult {
                request_id: req,
                outcome: ExecutionOutcome::Failed(Error::Expired),
                cycles_cost_upper_bound: 0,
                cycles_charged: 0,
            };
            save_execution(&account, &mut h, 1, &res, retire_at, &[], 2);
        }
        assert_eq!(accounts(), 14);
        // Stopping after the first account still leaves 3 due accounts.
        let stopped = prune_executions(2 * DAY, CLEANUP_BATCH, || false);
        assert_eq!((stopped.homes_scanned, stopped.results_removed), (1, 1));
        assert!(stopped.next_after.is_some());
        // Draining the rest touches only the remaining 3 expired accounts, never the 10 future ones.
        let rest = prune_executions(2 * DAY, CLEANUP_BATCH, || true);
        assert_eq!((rest.homes_scanned, rest.results_removed), (3, 3));
        assert_eq!(rest.next_after, None);
        assert_eq!(accounts(), 10);
    }

    #[test]
    fn cleanup_removes_multiple_stale_in_flight_markers_and_stops_on_budget() {
        init_test_config();
        let limits = CoseAccountLimits::default();
        let missing = AccountId([80; 12]);
        let active = AccountId([81; 12]);
        let expired = AccountId([82; 12]);

        // Two stale markers for an evicted account with no Home row.
        with_expiry_mut(|e| {
            e.insert(expiry_key(0, missing.0, 1), ());
            e.insert(expiry_key(0, missing.0, 2), ());
        });

        // Active account: seq 1 abandoned InFlight, seq 2 live awaiting, seq 3 & 4 stale markers.
        let mut h = model::Home::default();
        for seq in 1..=2 {
            let req = Hash::new([seq as u8; 32]);
            h.executions.insert(
                seq,
                model::Execution {
                    request_id: req,
                    digest: req,
                    expires_at: MINUTE,
                    retire_at: 0,
                    state: model::ExecutionState::InFlight,
                },
            );
            let res = ExecutionResult {
                request_id: req,
                cycles_cost_upper_bound: 5,
                cycles_charged: 0,
                outcome: ExecutionOutcome::Executing,
            };
            save_execution(&active, &mut h, seq, &res, 0, &[], 2);
        }
        with_expiry_mut(|e| {
            e.insert(expiry_key(0, active.0, 3), ());
            e.insert(expiry_key(0, active.0, 4), ());
        });
        let live = AwaitingCall::begin(&active, 2);

        start_abandoned_scan();
        let cleaned = prune_executions(2, CLEANUP_BATCH, || true);
        assert_eq!(cleaned.next_after, None);
        assert_eq!(cleaned.homes_scanned, 2);
        assert_eq!(
            execution(&active, 1, Hash::new([1; 32])).unwrap().outcome,
            ExecutionOutcome::Unknown(Error::ExecutionUnknown)
        );
        // Only seq 1's Unknown expiry key and seq 2's live InFlight key remain.
        assert_eq!(expiry_len(), 2);
        assert!(with_expiry(|m| m
            .unwrap()
            .contains_key(&expiry_key(0, active.0, 2))));
        assert!(with_expiry(|m| {
            m.unwrap().contains_key(&expiry_key(
                MINUTE + limits.unknown_retention_ms,
                active.0,
                1,
            ))
        }));

        // When the abandoned sweep stops early for budget after skipping only live
        // awaiting keys, prune_executions must not spill over into prune_expired.
        let live2 = AwaitingCall::begin(&active, 5);
        with_expiry_mut(|e| {
            e.insert(expiry_key(0, active.0, 5), ());
        });
        let mut eh = model::Home::default();
        let ereq = Hash::new([9; 32]);
        let retire_at = MINUTE + limits.result_retention_ms;
        eh.executions.insert(
            1,
            model::Execution {
                request_id: ereq,
                digest: ereq,
                expires_at: MINUTE,
                retire_at,
                state: model::ExecutionState::Terminal,
            },
        );
        let eres = ExecutionResult {
            request_id: ereq,
            cycles_cost_upper_bound: 0,
            cycles_charged: 0,
            outcome: ExecutionOutcome::Failed(Error::Expired),
        };
        save_execution(&expired, &mut eh, 1, &eres, retire_at, &[], 2);

        start_abandoned_scan();
        let paused = prune_executions(2 * DAY, CLEANUP_BATCH, || false);
        assert_eq!((paused.homes_scanned, paused.results_removed), (0, 0));
        assert!(paused.next_after.is_some());
        assert!(home(&expired).is_some());

        drop(live2);
        drop(live);
    }
}
