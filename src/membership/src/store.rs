//! Stable claim state (schema 5), compact indexes, certification, incremental migration,
//! on-demand background timers, and service admission budgets.
use crate::{
    claim::Claim,
    migration::{Raw, decode_legacy_claim},
    rate,
    stable_codec::{
        ArchivedPolicy, ClaimCold, Config, FixedClaimHot, FixedHotState, FixedNeuronRefs,
        FixedTombstone, MigrationState, ReaderKey, time_key, time_key_claim_id,
    },
};
use candid::Principal;
use dmsg_protocol::{commerce_v2::*, *};
use dmsg_runtime::{
    cert_map::{CertMap, CompactCertMap},
    storage::{CompactStored, MapExt, Stored},
};
use dmsg_types::{
    DAY, Error, Hash, MINUTE, Result as DmsgResult, ensure, ensure_valid,
    integration::{COMMERCE_VERSION, PandaRatePolicy},
    integration_membership::*,
    membership::{Eligibility, MembershipInit, MembershipLimits, MembershipStats},
    nanos_to_millis,
};
#[cfg(test)]
use ic_stable_structures::Memory as StableMemory;
use ic_stable_structures::{
    DefaultMemoryImpl, RestrictedMemory, StableBTreeMap, StableCell,
    memory_manager::{MemoryId, MemoryManager, VirtualMemory},
};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    ops::Bound::{Excluded, Included, Unbounded},
};

pub(crate) type Memory = VirtualMemory<DefaultMemoryImpl>;
type SubMemory = RestrictedMemory<Memory>;

/// 256 Wasm pages (16 MiB) per bucket gives fresh canisters a 512 GiB ceiling
/// (32,768 buckets). Existing schema 4 canisters retain their persisted 128-page header.
const MEMORY_BUCKET_PAGES: u16 = 256;
/// Last page of the first 128-page bucket holds fixed 64-byte hot global counters.
const HOT_PAGE: u64 = 127;

/// Legacy schema 4 version migrated incrementally in place on upgrade.
pub const LEGACY_STABLE_SCHEMA: u16 = 4;
/// Compact schema 5 layout: split hot/cold claims, fixed/bounded indexes, `CompactCertMap::new_32`,
/// immutable policy archive, and TTL-expirable pre-`Applying` tombstones.
pub const STABLE_SCHEMA: u16 = 5;
/// Version of the claim record semantics written by this build.
pub const CLAIM_SCHEMA: u16 = 4;

/// A successful SNS verification is reused for one hour.
pub const SNS_FRESH_MS: u64 = 60 * MINUTE;
/// Proactively renew SNS verification when less than this remains before expiry.
pub const SNS_PROACTIVE_RENEW_MS: u64 = MINUTE;
/// Hard ceiling allowed for governed `MembershipLimits::max_full_claims`.
pub const MAX_ALLOWED_FULL_CLAIMS: u64 = 50_000_000;
/// Hard ceiling allowed for governed `MembershipLimits::max_operations`.
pub const MAX_ALLOWED_OPERATIONS: u64 = 500_000_000;
/// Minimum pre-`Applying` tombstone retention after 30-day full-record retention.
pub const MIN_PRE_APPLY_TOMBSTONE_TTL_MS: u64 = 30 * DAY;
/// Maximum pre-`Applying` tombstone retention (10 years).
pub const MAX_PRE_APPLY_TOMBSTONE_TTL_MS: u64 = 10 * 365 * DAY;
/// Terminal full-record retention before compaction into a tombstone.
pub const HISTORY_RETENTION_MS: u64 = 30 * DAY;
/// Cooldown between owner-triggered `refresh_neuron_claim` calls on the same neuron.
pub const OWNER_REFRESH_COOLDOWN_MS: u64 = 5 * MINUTE;
/// Maximum entries kept in the heap per-neuron owner-refresh cooldown map.
const MAX_OWNER_COOLDOWN_ENTRIES: usize = 4_096;
/// Empty `sweep_panda_commitments` ingress calls are rejected in `inspect_message` for this long.
pub const EMPTY_SWEEP_COOLDOWN_MS: u64 = MINUTE;
/// Inline migration slice instruction cap inside `post_upgrade` / timer callbacks.
#[cfg(target_arch = "wasm32")]
const MIGRATION_INSTRUCTION_BUDGET: u64 = 1_500_000_000;
const MIGRATION_CLAIM_BATCH: usize = 128;
const MIGRATION_TOMBSTONE_BATCH: usize = 512;

#[inline]
pub(crate) fn self_id() -> Option<Principal> {
    #[cfg(target_arch = "wasm32")]
    {
        Some(ic_cdk::api::canister_self())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        None
    }
}

#[cfg(target_arch = "wasm32")]
#[inline]
pub(crate) fn now_ms() -> u64 {
    nanos_to_millis(ic_cdk::api::time())
}

#[inline]
pub(crate) fn total_instructions() -> u64 {
    #[cfg(target_arch = "wasm32")]
    {
        ic_cdk::api::performance_counter(1)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        0
    }
}

/// Heap-only per-minute window; an upgrade starts a fresh window.
#[derive(Default)]
struct Limits {
    minute: u64,
    qualifications: u32,
    non_active_qualifications: u32,
    qualification_actors: BTreeMap<Principal, u32>,
    refreshes: u32,
    authorizations: Shared,
    activations: Shared,
    products: Shared,
    owner_cooldowns: BTreeMap<[u8; 32], u64>,
    last_empty_sweep_ms: Option<u64>,
    sns_failed_at_ms: Option<u64>,
}

/// One minute of a global budget, of which each non-adapter actor has a governed share.
#[derive(Default)]
struct Shared {
    used: u32,
    actors: BTreeMap<Principal, u32>,
}

impl Shared {
    fn take(&mut self, actor: Principal, limit: u32, per_actor: u32) -> DmsgResult<()> {
        ensure(self.used < limit, Error::QuotaExceeded)?;
        take(self.actors.entry(actor).or_default(), per_actor)?;
        self.used += 1;
        Ok(())
    }

    fn take_global_only(&mut self, limit: u32) -> DmsgResult<()> {
        ensure(self.used < limit, Error::QuotaExceeded)?;
        self.used += 1;
        Ok(())
    }
}

struct Budgets {
    sns_reads: u32,
    authorizations: u32,
    product_calls: u32,
    actor_calls: u32,
    actor_qualifications: u32,
    reserved_active: u32,
}

#[derive(Default)]
struct Inflight {
    authorizations: usize,
    auth_claims: BTreeSet<Hash>,
    qualifications: BTreeSet<Hash>,
    product_calls: BTreeSet<Hash>,
}

thread_local! {
    // Stable memory itself; on the host a shared vector the capacity image exports.
    pub(crate) static RAW: DefaultMemoryImpl = DefaultMemoryImpl::default();
    static MEMORY: RefCell<MemoryManager<DefaultMemoryImpl>> = RefCell::new(
        MemoryManager::init_with_bucket_size(RAW.with(Clone::clone), MEMORY_BUCKET_PAGES),
    );
    // Memory 0 split: cold Config on pages 0..127, fixed 64-byte hot counters on page 127.
    static STABLE_CONFIG: RefCell<StableCell<Stored<Option<Config>>, SubMemory>> = RefCell::new(
        StableCell::init(RestrictedMemory::new(memory(0), 0..HOT_PAGE), Stored(None)),
    );
    static STABLE_HOT: RefCell<StableCell<FixedHotState, SubMemory>> = RefCell::new(
        StableCell::init(
            RestrictedMemory::new(memory(0), HOT_PAGE..(HOT_PAGE + 1)),
            FixedHotState::default(),
        ),
    );
    static CONFIG_CACHE: RefCell<Option<Config>> = const { RefCell::new(None) };
    static HOT_CACHE: Cell<Option<FixedHotState>> = const { Cell::new(None) };

    // Legacy schema 4 memories (1..=11) — untouched on fresh schema 5 installs.
    static LEGACY_CLAIMS: RefCell<StableBTreeMap<Vec<u8>, Raw, Memory>> =
        RefCell::new(StableBTreeMap::init(memory(1)));
    static LEGACY_POLICIES: RefCell<StableBTreeMap<Vec<u8>, Stored<PandaRatePolicy>, Memory>> =
        RefCell::new(StableBTreeMap::init(memory(2)));
    static LEGACY_NEURONS: RefCell<StableBTreeMap<Vec<u8>, Stored<Vec<Hash>>, Memory>> =
        RefCell::new(StableBTreeMap::init(memory(3)));
    static LEGACY_EXPIRATIONS: RefCell<StableBTreeMap<Vec<u8>, Stored<Hash>, Memory>> =
        RefCell::new(StableBTreeMap::init(memory(4)));
    static LEGACY_LAST_VERSION: RefCell<StableCell<u64, Memory>> =
        RefCell::new(StableCell::init(memory(5), 0));
    static LEGACY_RETENTION: RefCell<StableBTreeMap<Vec<u8>, Stored<Hash>, Memory>> =
        RefCell::new(StableBTreeMap::init(memory(6)));
    static LEGACY_TOMBSTONES: RefCell<StableBTreeMap<Vec<u8>, Stored<Hash>, Memory>> =
        RefCell::new(StableBTreeMap::init(memory(7)));
    static LEGACY_READERS: RefCell<StableBTreeMap<Vec<u8>, (), Memory>> =
        RefCell::new(StableBTreeMap::init(memory(8)));
    static LEGACY_CERT: RefCell<CertMap<Memory>> =
        RefCell::new(CertMap::new(memory(9), memory(10)));
    static LEGACY_LIVE_CLAIMS: RefCell<StableCell<u64, Memory>> =
        RefCell::new(StableCell::init(memory(11), 0));

    // Schema 5 compact v2 memories (12..=22).
    static CLAIM_HOT: RefCell<StableBTreeMap<[u8; 32], FixedClaimHot, Memory>> =
        RefCell::new(StableBTreeMap::init(memory(12)));
    static CLAIM_COLD: RefCell<StableBTreeMap<[u8; 32], CompactStored<ClaimCold>, Memory>> =
        RefCell::new(StableBTreeMap::init(memory(13)));
    pub(crate) static POLICY_ARCHIVE: RefCell<StableBTreeMap<u64, CompactStored<ArchivedPolicy>, Memory>> =
        RefCell::new(StableBTreeMap::init(memory(14)));
    static NEURONS_V2: RefCell<StableBTreeMap<[u8; 32], FixedNeuronRefs, Memory>> =
        RefCell::new(StableBTreeMap::init(memory(15)));
    static EXPIRATIONS_V2: RefCell<StableBTreeMap<[u8; 40], (), Memory>> =
        RefCell::new(StableBTreeMap::init(memory(16)));
    static RETENTION_V2: RefCell<StableBTreeMap<[u8; 40], (), Memory>> =
        RefCell::new(StableBTreeMap::init(memory(17)));
    static TOMBSTONES_V2: RefCell<StableBTreeMap<[u8; 32], FixedTombstone, Memory>> =
        RefCell::new(StableBTreeMap::init(memory(18)));
    static TOMBSTONE_EXPIRY: RefCell<StableBTreeMap<[u8; 40], (), Memory>> =
        RefCell::new(StableBTreeMap::init(memory(19)));
    static READERS_V2: RefCell<StableBTreeMap<ReaderKey, (), Memory>> =
        RefCell::new(StableBTreeMap::init(memory(20)));
    pub(crate) static CERT_V2: RefCell<CompactCertMap<Memory>> =
        RefCell::new(CompactCertMap::new_32(memory(21), memory(22)));

    // Ephemeral heap-only state.
    static LIMITS: RefCell<Limits> = RefCell::new(Limits::default());
    static INFLIGHT: RefCell<Inflight> = RefCell::new(Inflight::default());
    #[cfg(target_arch = "wasm32")]
    static BG_TIMER: Cell<Option<(ic_cdk_timers::TimerId, u64)>> = const { Cell::new(None) };
}

pub(crate) fn memory(id: u8) -> Memory {
    MEMORY.with_borrow(|m| m.get(MemoryId::new(id)))
}

fn ensure_config_cache() {
    if CONFIG_CACHE.with_borrow(Option::is_none) {
        let config = STABLE_CONFIG.with_borrow(|c| c.get().0.clone());
        CONFIG_CACHE.with_borrow_mut(|slot| *slot = config);
    }
}

pub(crate) fn with_config<R>(f: impl FnOnce(&Config) -> R) -> R {
    ensure_config_cache();
    CONFIG_CACHE.with_borrow(|slot| f(slot.as_ref().expect("membership initialized")))
}

pub(crate) fn try_with_config<R>(f: impl FnOnce(&Config) -> R) -> Option<R> {
    ensure_config_cache();
    CONFIG_CACHE.with_borrow(|slot| slot.as_ref().map(f))
}

pub(crate) fn config() -> Config {
    with_config(Clone::clone)
}

pub(crate) fn save_config(c: &Config) {
    STABLE_CONFIG.with_borrow_mut(|m| m.set(Stored(Some(c.clone()))));
    CONFIG_CACHE.with_borrow_mut(|slot| *slot = Some(c.clone()));
}

pub(crate) fn hot_state() -> FixedHotState {
    if let Some(h) = HOT_CACHE.get() {
        return h;
    }
    let h = STABLE_HOT.with_borrow(|c| *c.get());
    HOT_CACHE.set(Some(h));
    h
}

pub(crate) fn save_hot_state(h: FixedHotState) {
    STABLE_HOT.with_borrow_mut(|c| c.set(h));
    HOT_CACHE.set(Some(h));
}

pub(crate) fn mutate_hot_state<R>(f: impl FnOnce(&mut FixedHotState) -> R) -> R {
    let mut h = hot_state();
    let result = f(&mut h);
    save_hot_state(h);
    result
}

pub(crate) fn clear_caches() {
    CONFIG_CACHE.with_borrow_mut(|s| *s = None);
    HOT_CACHE.set(None);
    rate::clear_cache();
}

pub(crate) fn init_fresh(args: MembershipInit) {
    let c = Config::fresh(STABLE_SCHEMA, CLAIM_SCHEMA, args);
    save_config(&c);
    save_hot_state(FixedHotState::default());
    rate::clear_cache();
    publish();
}

/// Upgrade entry handling schema 4 -> schema 5 transition and bounded inline migration.
pub(crate) fn init_upgrade() {
    clear_caches();
    let mut c = STABLE_CONFIG
        .with_borrow(|s| s.get().0.clone())
        .expect("membership initialized");
    assert!(
        c.schema == LEGACY_STABLE_SCHEMA || c.schema == STABLE_SCHEMA,
        "unsupported stable schema {}",
        c.schema
    );
    if c.schema == STABLE_SCHEMA {
        assert!(
            c.claim_schema <= CLAIM_SCHEMA,
            "cannot downgrade claim schema {} -> {}",
            c.claim_schema,
            CLAIM_SCHEMA
        );
        if c.claim_schema < CLAIM_SCHEMA {
            c.claim_schema = CLAIM_SCHEMA;
            save_config(&c);
        } else {
            CONFIG_CACHE.with_borrow_mut(|slot| *slot = Some(c));
        }
    } else {
        assert!(
            c.claim_schema <= 3,
            "unsupported legacy claim schema {}",
            c.claim_schema
        );
        // Transition the bounded schema 4 rate schedule along with its metadata.
        let legacy_live = LEGACY_LIVE_CLAIMS.with_borrow(|v| *v.get());
        let legacy_last_ver = LEGACY_LAST_VERSION.with_borrow(|v| *v.get());
        let legacy_policies: Vec<PandaRatePolicy> =
            LEGACY_POLICIES.with_borrow(|t| t.iter().map(|e| e.value().0).collect());
        c.active_policy_versions = Some(legacy_policies.iter().map(|p| p.policy_version).collect());
        POLICY_ARCHIVE.with_borrow_mut(|archive| {
            for p in &legacy_policies {
                let entry = ArchivedPolicy::new(p.clone(), true);
                archive.insert(p.policy_version, CompactStored::new(&entry));
            }
        });
        let mut h = FixedHotState {
            live_claims: legacy_live,
            last_policy_version: legacy_last_ver,
            sns_verified_at_ms: c.sns_verified_at_ms,
            application_hour: c.application_hour,
            applications: c.applications,
            permanent_tombstones: 0,
            expirable_tombstones: 0,
            flags: 0,
        };
        h.set_sns_verified(c.sns_verified);
        h.set_paused(c.paused);
        save_hot_state(h);

        let has_legacy_claims = LEGACY_CLAIMS.with_borrow(|t| !t.is_empty());
        let has_legacy_tombstones = LEGACY_TOMBSTONES.with_borrow(|t| !t.is_empty());
        c.schema = STABLE_SCHEMA;
        c.claim_schema = CLAIM_SCHEMA;
        c.limits = MembershipLimits::default();
        c.paused_homes.clear();
        c.migration = MigrationState {
            claims_done: !has_legacy_claims,
            tombstones_done: !has_legacy_tombstones,
        };
        save_config(&c);
        if !c.migration.pending() {
            clear_legacy_tables();
        }
    }

    // Revalidate basic persisted pins on upgrade.
    with_config(|cfg| {
        for id in [
            cfg.init.governance,
            cfg.init.sns_root,
            cfg.init.panda_ledger,
        ] {
            authenticated(id).expect("persisted service pin");
        }
    });

    if migration_pending() {
        run_migration_slice();
    }
    publish();
    schedule_background_timer();
}

pub(crate) fn sns_verified() -> bool {
    hot_state().sns_verified()
}

pub(crate) fn sns_fresh(at: u64) -> bool {
    let h = hot_state();
    h.sns_verified() && at < h.sns_verified_at_ms.saturating_add(SNS_FRESH_MS)
}

pub(crate) fn sns_needs_proactive_renew(at: u64) -> bool {
    let h = hot_state();
    !h.sns_verified()
        || at.saturating_add(SNS_PROACTIVE_RENEW_MS)
            >= h.sns_verified_at_ms.saturating_add(SNS_FRESH_MS)
}

pub(crate) fn paused() -> bool {
    hot_state().paused()
}

pub(crate) fn migration_pending() -> bool {
    with_config(|c| c.migration.pending())
}

pub(crate) fn claims_migrated() -> bool {
    with_config(|c| c.migration.claims_done)
}

pub(crate) fn tombstones_migrated() -> bool {
    with_config(|c| c.migration.tombstones_done)
}

pub(crate) fn sns_failure_cooldown_active(at: u64) -> bool {
    let cooldown = with_config(|c| c.limits.sns_failure_cooldown_ms);
    if cooldown == 0 {
        return false;
    }
    LIMITS.with_borrow(|l| {
        l.sns_failed_at_ms
            .is_some_and(|failed| at < failed.saturating_add(cooldown))
    })
}

pub(crate) fn record_sns_failure(at: u64) {
    LIMITS.with_borrow_mut(|l| l.sns_failed_at_ms = Some(at));
}

pub(crate) fn clear_sns_failure() {
    LIMITS.with_borrow_mut(|l| l.sns_failed_at_ms = None);
}

pub(crate) fn empty_sweep_throttled(at: u64) -> bool {
    !has_due_sweep(at)
        && LIMITS.with_borrow(|l| {
            l.last_empty_sweep_ms
                .is_some_and(|last| at < last.saturating_add(EMPTY_SWEEP_COOLDOWN_MS))
        })
}

/// Configuration guard for a call made by a controller or the pinned governance canister.
pub(crate) fn check_admin(caller: Principal) -> DmsgResult<()> {
    let gov = with_config(|c| c.init.governance);
    dmsg_runtime::admin::check_admin(caller, gov)
}

pub enum CallBudget {
    /// Quotes and new applications.
    Authorization(Principal),
    /// Activation of an accepted application, apart from quotes so they cannot crowd it out.
    Activation(Principal),
    /// SNS `get_neuron` read, reserving capacity for `Active` renewals and bounding direct actors.
    Qualification {
        caller: Principal,
        is_adapter: bool,
        is_active_renewal: bool,
    },
    /// SNS configuration verification (`list_sns_canisters` + `icrc1_decimals`).
    Refresh,
    /// Product adapter calls; adapter-initiated calls bypass per-actor sharing so an actor cannot stall reconciliation.
    Product { actor: Principal, is_adapter: bool },
}

fn take(used: &mut u32, limit: u32) -> DmsgResult<()> {
    ensure(*used < limit, Error::QuotaExceeded)?;
    *used += 1;
    Ok(())
}

fn budgets() -> Budgets {
    let limit = |v: u64| u32::try_from(v).unwrap_or(u32::MAX);
    with_config(|c| {
        let (sns_reads, authorizations, product_calls) =
            c.service.as_ref().map_or((200, 200, 200), |s| {
                (
                    limit(s.qualifications_per_minute),
                    limit(s.authorizations_per_minute),
                    limit(s.product_calls_per_minute),
                )
            });
        Budgets {
            sns_reads,
            authorizations,
            product_calls,
            actor_calls: c.limits.actor_calls_per_minute,
            actor_qualifications: c.limits.actor_qualifications_per_minute,
            reserved_active: c
                .limits
                .reserved_active_qualifications
                .min(sns_reads.saturating_sub(1)),
        }
    })
}

fn roll_minute(l: &mut Limits, at: u64) {
    let minute = at / MINUTE;
    if minute > l.minute {
        l.minute = minute;
        l.qualifications = 0;
        l.non_active_qualifications = 0;
        l.qualification_actors.clear();
        l.refreshes = 0;
        l.authorizations = Shared::default();
        l.activations = Shared::default();
        l.products = Shared::default();
    }
}

pub fn reserve_call(at: u64, kind: CallBudget) -> DmsgResult<()> {
    let b = budgets();
    LIMITS.with_borrow_mut(|l| {
        roll_minute(l, at);
        match kind {
            CallBudget::Authorization(actor) => {
                l.authorizations
                    .take(actor, b.authorizations, b.actor_calls)
            }
            CallBudget::Activation(actor) => {
                l.activations.take(actor, b.authorizations, b.actor_calls)
            }
            CallBudget::Qualification {
                caller,
                is_adapter,
                is_active_renewal,
            } => {
                ensure(l.qualifications < b.sns_reads, Error::QuotaExceeded)?;
                if !is_active_renewal {
                    let non_active_cap = b.sns_reads.saturating_sub(b.reserved_active);
                    ensure(
                        l.non_active_qualifications < non_active_cap,
                        Error::QuotaExceeded,
                    )?;
                }
                if !is_adapter {
                    take(
                        l.qualification_actors.entry(caller).or_default(),
                        b.actor_qualifications,
                    )?;
                }
                l.qualifications += 1;
                if !is_active_renewal {
                    l.non_active_qualifications += 1;
                }
                Ok(())
            }
            CallBudget::Refresh => take(&mut l.refreshes, b.sns_reads),
            CallBudget::Product { actor, is_adapter } => {
                if is_adapter {
                    l.products.take_global_only(b.product_calls)
                } else {
                    l.products.take(actor, b.product_calls, b.actor_calls)
                }
            }
        }
    })
}

/// Check before spending an SNS read. Only a verified owner starts the cooldown.
pub(crate) fn check_owner_refresh_cooldown(neuron_id: [u8; 32], at: u64) -> DmsgResult<()> {
    LIMITS.with_borrow_mut(|l| {
        if let Some(&until) = l.owner_cooldowns.get(&neuron_id) {
            ensure(at >= until, Error::Pending)?;
        }
        if l.owner_cooldowns.len() >= MAX_OWNER_COOLDOWN_ENTRIES {
            l.owner_cooldowns.retain(|_, &mut until| until > at);
            ensure(
                l.owner_cooldowns.len() < MAX_OWNER_COOLDOWN_ENTRIES,
                Error::QuotaExceeded,
            )?;
        }
        Ok(())
    })
}

/// Record the per-neuron cooldown after `has_permission` succeeded.
/// Evicts the earliest-expiring entry if full so an already-verified observation is kept.
pub(crate) fn record_owner_refresh(neuron_id: [u8; 32], at: u64) {
    LIMITS.with_borrow_mut(|l| {
        if !l.owner_cooldowns.contains_key(&neuron_id)
            && l.owner_cooldowns.len() >= MAX_OWNER_COOLDOWN_ENTRIES
        {
            l.owner_cooldowns.retain(|_, &mut until| until > at);
            if l.owner_cooldowns.len() >= MAX_OWNER_COOLDOWN_ENTRIES
                && let Some(oldest) = l
                    .owner_cooldowns
                    .iter()
                    .min_by_key(|(_, until)| **until)
                    .map(|(&id, _)| id)
            {
                l.owner_cooldowns.remove(&oldest);
            }
        }
        l.owner_cooldowns
            .insert(neuron_id, at.saturating_add(OWNER_REFRESH_COOLDOWN_MS));
    });
}

/// Heap RAII guard capping global concurrent authorization calls and deduplicating per `claim_id`.
pub struct AuthGuard(Option<Hash>);

impl Drop for AuthGuard {
    fn drop(&mut self) {
        INFLIGHT.with_borrow_mut(|i| {
            i.authorizations = i.authorizations.saturating_sub(1);
            if let Some(id) = self.0 {
                i.auth_claims.remove(&id);
            }
        });
    }
}

pub fn begin_auth(claim_id: Option<Hash>) -> DmsgResult<AuthGuard> {
    let cap = with_config(|c| c.limits.max_inflight_authorizations as usize);
    INFLIGHT.with_borrow_mut(|i| {
        if let Some(id) = claim_id {
            ensure(!i.auth_claims.contains(&id), Error::Pending)?;
        }
        ensure(i.authorizations < cap, Error::QuotaExceeded)?;
        i.authorizations += 1;
        if let Some(id) = claim_id {
            i.auth_claims.insert(id);
        }
        Ok(AuthGuard(claim_id))
    })
}

/// Heap RAII guard replacing stable `busy_until_ms` writes for in-flight `get_neuron` reads.
pub struct QualificationGuard(Hash);

impl Drop for QualificationGuard {
    fn drop(&mut self) {
        INFLIGHT.with_borrow_mut(|i| {
            i.qualifications.remove(&self.0);
        });
    }
}

pub fn begin_qualification(neuron_id: Hash) -> DmsgResult<QualificationGuard> {
    let cap = with_config(|c| c.limits.max_inflight_qualifications as usize);
    INFLIGHT.with_borrow_mut(|i| {
        ensure(!i.qualifications.contains(&neuron_id), Error::Pending)?;
        ensure(i.qualifications.len() < cap, Error::QuotaExceeded)?;
        i.qualifications.insert(neuron_id);
        Ok(QualificationGuard(neuron_id))
    })
}

/// Heap guard: coalesce retries until the original adapter callback completes; upgrades drop it.
pub struct ProductCall(Hash);

impl Drop for ProductCall {
    fn drop(&mut self) {
        INFLIGHT.with_borrow_mut(|i| {
            i.product_calls.remove(&self.0);
        });
    }
}

pub fn product_call(
    id: Hash,
    actor: Principal,
    is_adapter: bool,
    at: u64,
) -> DmsgResult<ProductCall> {
    let cap = with_config(|c| c.limits.max_inflight_product_calls as usize);
    INFLIGHT.with_borrow_mut(|i| {
        ensure(!i.product_calls.contains(&id), Error::Pending)?;
        ensure(i.product_calls.len() < cap, Error::QuotaExceeded)?;
        reserve_call(at, CallBudget::Product { actor, is_adapter })?;
        i.product_calls.insert(id);
        Ok(ProductCall(id))
    })
}

pub fn key(id: Hash) -> Vec<u8> {
    digest("dmsg/panda/claim-certificate/v2", &id).to_vec()
}

fn legacy_neuron_key(terms: &PandaApplicationTerms) -> Hash {
    digest(
        "dmsg/panda/occupancy/v2",
        &(terms.sns_governance, terms.neuron_id),
    )
}

#[cfg(test)]
fn legacy_expiry_key(at: u64, id: Hash) -> Vec<u8> {
    [&at.to_be_bytes(), id.as_slice()].concat()
}

fn legacy_reader_key(reader: Principal, id: Hash) -> Vec<u8> {
    [
        &[reader.as_slice().len() as u8],
        reader.as_slice(),
        id.as_slice(),
    ]
    .concat()
}

pub fn actor(c: &Claim, caller: Principal) -> DmsgResult<()> {
    ensure(
        caller == c.view.terms.actor || caller == c.view.terms.offer.adapter,
        Error::Forbidden,
    )
}

pub fn actor_hot(hot: &FixedClaimHot, caller: Principal) -> DmsgResult<bool> {
    let is_adapter = caller == hot.adapter_principal();
    ensure(
        is_adapter || caller == hot.actor_principal(),
        Error::Forbidden,
    )?;
    Ok(is_adapter)
}

fn tombstone_exists(id: &[u8; 32]) -> bool {
    if TOMBSTONES_V2.with_borrow(|t| t.contains_key(id)) {
        return true;
    }
    !tombstones_migrated() && LEGACY_TOMBSTONES.with_borrow(|t| t.contains(id))
}

fn tombstone_hash(id: &[u8; 32]) -> Option<Hash> {
    if let Some(entry) = TOMBSTONES_V2.with_borrow(|t| t.get(id)) {
        return Some(Hash::new(entry.app_hash));
    }
    if !tombstones_migrated() {
        return LEGACY_TOMBSTONES.with_borrow(|t| t.load(id));
    }
    None
}

/// Fast 211-byte fixed-size metadata lookup with zero CBOR decoding on schema 5 records.
pub(crate) fn load_hot(id: Hash) -> DmsgResult<FixedClaimHot> {
    let raw = id.into_array();
    if let Some(hot) = CLAIM_HOT.with_borrow(|t| t.get(&raw)) {
        return Ok(hot);
    }
    if !claims_migrated()
        && let Some(bytes) = LEGACY_CLAIMS.with_borrow(|t| t.get(&raw.to_vec()))
    {
        let claim = decode_legacy_claim(&bytes.0);
        let home_idx = with_config(|c| c.home_index(claim.view.terms.user_home));
        return Ok(FixedClaimHot::from_claim(&claim, home_idx));
    }
    if tombstone_exists(&raw) {
        Err(Error::ResultExpired)
    } else {
        Err(Error::NotFound)
    }
}

/// Read only `home_membership` and `beneficiary` from `CLAIM_COLD` to build `PandaClaimLease`.
pub(crate) fn load_lease(id: Hash, hot: &FixedClaimHot) -> DmsgResult<PandaClaimLease> {
    let raw = id.into_array();
    if let Some(cold) = CLAIM_COLD.with_borrow(|t| t.get(&raw)) {
        let cold = cold.into_inner();
        return Ok(PandaClaimLease {
            version: COMMERCE_VERSION,
            claim_id: id,
            home_membership: cold.home_membership(self_id()),
            beneficiary: cold.beneficiary(),
            status: hot.status(),
            eligibility: hot.eligibility(),
            observed_at_ms: hot.observed_at_ms,
            valid_until_ms: hot.valid_until_ms,
            lease_revision: hot.lease_revision,
            committed_until_ms: hot.committed_until_ms,
        });
    }
    Ok(load(id)?.view.into())
}

pub fn load(id: Hash) -> DmsgResult<Claim> {
    let raw = id.into_array();
    if let Some(hot) = CLAIM_HOT.with_borrow(|t| t.get(&raw)) {
        let cold = CLAIM_COLD
            .with_borrow(|t| t.get(&raw))
            .expect("claim cold row")
            .into_inner();
        return Ok(with_config(|cfg| {
            let homes = cfg
                .service
                .as_ref()
                .map_or(&[][..], |s| s.commerce_homes.as_slice());
            cold.into_claim(id, &hot, self_id(), &cfg.init, homes, rate::lookup_archived)
        }));
    }
    if !claims_migrated()
        && let Some(bytes) = LEGACY_CLAIMS.with_borrow(|t| t.get(&raw.to_vec()))
    {
        return Ok(decode_legacy_claim(&bytes.0));
    }
    if tombstone_exists(&raw) {
        Err(Error::ResultExpired)
    } else {
        Err(Error::NotFound)
    }
}

/// Promote a single legacy schema 4 claim into schema 5 tables before mutating it.
pub(crate) fn ensure_promoted(id: Hash) {
    if claims_migrated() {
        return;
    }
    let raw = id.into_array();
    if CLAIM_HOT.with_borrow(|t| t.contains_key(&raw)) {
        return;
    }
    if let Some(bytes) = LEGACY_CLAIMS.with_borrow_mut(|t| t.remove(&raw.to_vec()))
        && move_legacy_claim(&decode_legacy_claim(&bytes.0))
    {
        publish();
    }
}

/// Archived identities cannot be reused with either the original or different terms.
pub fn replay(id: Hash, terms: &PandaApplicationTerms) -> DmsgResult<Option<Claim>> {
    let raw = id.into_array();
    if let Some(hash) = tombstone_hash(&raw) {
        ensure(
            hash == panda_application_hash(terms),
            Error::IdempotencyConflict,
        )?;
        return Err(Error::ResultExpired);
    }
    match load(id) {
        Ok(c) => {
            ensure(c.view.terms == *terms, Error::IdempotencyConflict)?;
            Ok(Some(c))
        }
        Err(Error::NotFound) => Ok(None),
        Err(err) => Err(err),
    }
}

pub fn full_claims() -> u64 {
    let v2 = CLAIM_HOT.with_borrow(|t| t.len());
    if claims_migrated() {
        v2
    } else {
        v2 + LEGACY_CLAIMS.with_borrow(|t| t.len())
    }
}

pub fn tombstones() -> u64 {
    let v2 = TOMBSTONES_V2.with_borrow(|t| t.len());
    if tombstones_migrated() {
        v2
    } else {
        v2 + LEGACY_TOMBSTONES.with_borrow(|t| t.len())
    }
}

pub fn check_capacity() -> DmsgResult<()> {
    let (max_full, max_ops) = with_config(|c| (c.limits.max_full_claims, c.limits.max_operations));
    let full = full_claims();
    ensure(
        full < max_full && full.saturating_add(tombstones()) < max_ops,
        Error::QuotaExceeded,
    )
}

pub fn needs_aggressive_sweep() -> bool {
    let (max_claims, max_full, max_ops) = with_config(|c| {
        (
            c.service.as_ref().map_or(u64::MAX, |s| s.max_claims),
            c.limits.max_full_claims,
            c.limits.max_operations,
        )
    });
    let full = full_claims();
    live_claims() >= max_claims || full >= max_full || full.saturating_add(tombstones()) >= max_ops
}

fn cert_set_raw(id: Hash, encoded_view: &[u8], publish_now: bool) -> bool {
    let k = key(id);
    let leaf = dmsg_runtime::cert_map::leaf_hash(encoded_view);
    let mut changed = CERT_V2.with_borrow_mut(|t| t.set(k.clone(), leaf));
    if !claims_migrated() {
        changed |= LEGACY_CERT.with_borrow_mut(|t| t.set(k, leaf));
    }
    if changed && publish_now {
        publish();
    }
    changed
}

fn cert_delete_raw(id: Hash, publish_now: bool) -> bool {
    let k = key(id);
    let mut changed = CERT_V2.with_borrow_mut(|t| t.delete(&k));
    if !claims_migrated() {
        changed |= LEGACY_CERT.with_borrow_mut(|t| t.delete(&k));
    }
    if changed && publish_now {
        publish();
    }
    changed
}

fn update_live_and_neuron(id: [u8; 32], neuron_id: [u8; 32], now_holds: bool) {
    mutate_hot_state(|h| {
        h.live_claims = if now_holds {
            h.live_claims.checked_add(1)
        } else {
            h.live_claims.checked_sub(1)
        }
        .expect("live claim count");
    });
    NEURONS_V2.with_borrow_mut(|t| {
        let mut refs = t.get(&neuron_id).unwrap_or_default();
        if now_holds {
            refs.push(id);
        } else {
            refs.retain_not(id);
        }
        if refs.is_empty() {
            t.remove(&neuron_id);
        } else {
            t.insert(neuron_id, refs);
        }
    });
}

fn update_retention(id: [u8; 32], old: Option<u64>, new: Option<u64>) -> bool {
    if old == new {
        return false;
    }
    RETENTION_V2.with_borrow_mut(|t| {
        if let Some(prev) = old {
            t.remove(&time_key(prev, id));
        }
        if let Some(next) = new {
            t.insert(time_key(next, id), ());
        }
    });
    new.is_some()
}

fn update_expiration(id: [u8; 32], old: Option<u64>, new: Option<u64>) -> bool {
    if old == new {
        return false;
    }
    EXPIRATIONS_V2.with_borrow_mut(|t| {
        if let Some(prev) = old {
            t.remove(&time_key(prev, id));
        }
        if let Some(next) = new {
            t.insert(time_key(next, id), ());
        }
    });
    new.is_some()
}

/// Insert a brand-new claim without a redundant lookup in `CLAIMS` or `TOMBSTONES`.
pub(crate) fn insert_new_claim(c: &mut Claim, at: u64, publish_now: bool) -> bool {
    let id = c.view.claim_id;
    let raw = id.into_array();
    if !c.holds() && c.retain_until_ms.is_none() {
        c.retain_until_ms = Some(
            at.max(c.view.terms.quote.application_deadline_ms)
                .saturating_add(HISTORY_RETENTION_MS),
        );
    }
    c.sync_cert_snapshot();
    let policy_matches = rate::ensure_archived(&c.view.terms.quote.policy);
    let (home_idx, cold) = with_config(|cfg| {
        let idx = cfg.home_index(c.view.terms.user_home);
        let cold = ClaimCold::from_claim(c, self_id(), &cfg.init, idx, policy_matches);
        (idx, cold)
    });
    let hot = FixedClaimHot::from_claim(c, home_idx);

    READERS_V2.with_borrow_mut(|t| {
        t.insert(ReaderKey::new(c.view.terms.actor, raw), ());
        t.insert(ReaderKey::new(c.view.terms.offer.adapter, raw), ());
    });
    let mut timer_dirty = update_retention(raw, None, c.retain_until_ms);
    timer_dirty |= update_expiration(raw, None, c.release_at());
    if c.holds() {
        update_live_and_neuron(raw, hot.neuron_id, true);
    }
    CLAIM_HOT.with_borrow_mut(|t| t.insert(raw, hot));
    CLAIM_COLD.with_borrow_mut(|t| t.insert(raw, CompactStored::new(&cold)));
    let cert_changed = cert_set_raw(id, &canonical(&c.view), publish_now);
    if timer_dirty {
        schedule_background_timer();
    }
    cert_changed
}

/// Persist changes to an existing claim using the already-loaded `old` snapshot.
/// Returns `true` when the certified Merkle leaf was modified.
pub(crate) fn update_claim(c: &mut Claim, old: &Claim, at: u64, publish_now: bool) -> bool {
    let id = c.view.claim_id;
    ensure_promoted(id);
    let raw = id.into_array();
    if !c.holds() && c.reservation_released {
        c.authorization = None;
    }
    if !c.holds() && c.retain_until_ms.is_none() {
        c.retain_until_ms = Some(
            at.max(c.view.terms.quote.application_deadline_ms)
                .saturating_add(HISTORY_RETENTION_MS),
        );
    }
    if old == c {
        return false;
    }
    let mut timer_dirty = update_retention(raw, old.retain_until_ms, c.retain_until_ms);
    timer_dirty |= update_expiration(raw, old.release_at(), c.release_at());
    if old.holds() != c.holds() {
        update_live_and_neuron(raw, c.view.terms.neuron_id.into_array(), c.holds());
    }
    let mut cert_changed = false;
    if old.view != c.view {
        c.view.lease_revision = old
            .view
            .lease_revision
            .checked_add(1)
            .expect("view revision");
        let certify =
            !c.is_pure_lease_renewal(old) || with_config(|cfg| cfg.limits.certify_lease_renewals);
        if certify {
            c.sync_cert_snapshot();
            cert_changed = cert_set_raw(id, &canonical(&c.view), publish_now);
        }
    }
    let cold_changed = old.view.receipt != c.view.receipt
        || old.authorization != c.authorization
        || old.decision != c.decision
        || old.view.terms != c.view.terms;
    let home_idx = with_config(|cfg| cfg.home_index(c.view.terms.user_home));
    let hot = FixedClaimHot::from_claim(c, home_idx);
    CLAIM_HOT.with_borrow_mut(|t| t.insert(raw, hot));
    if cold_changed {
        let policy_matches = rate::ensure_archived(&c.view.terms.quote.policy);
        let cold = with_config(|cfg| {
            ClaimCold::from_claim(c, self_id(), &cfg.init, home_idx, policy_matches)
        });
        CLAIM_COLD.with_borrow_mut(|t| t.insert(raw, CompactStored::new(&cold)));
    }
    if timer_dirty {
        schedule_background_timer();
    }
    cert_changed
}

/// Fast hot-only commit for qualification updates and expiry on schema 5 records.
/// Routine `Active`/`Eligible` renewals write ONLY the 211-byte `FixedClaimHot` entry
/// with zero `CLAIM_COLD` reads/writes and zero `CERT` Merkle updates when `certify_lease_renewals` is false.
pub(crate) fn save_hot_only(
    id: Hash,
    old: &FixedClaimHot,
    next: &mut FixedClaimHot,
    at: u64,
    publish_now: bool,
) -> bool {
    ensure_promoted(id);
    let raw = id.into_array();
    if !next.holds() && next.retain_until().is_none() {
        next.set_retain_until(
            at.max(next.application_deadline_ms)
                .saturating_add(HISTORY_RETENTION_MS),
        );
    }
    if old == next {
        return false;
    }
    let mut timer_dirty = update_retention(raw, old.retain_until(), next.retain_until());
    timer_dirty |= update_expiration(raw, old.release_at(), next.release_at());
    if old.holds() != next.holds() {
        update_live_and_neuron(raw, next.neuron_id, next.holds());
    }
    let view_changed = old.status != next.status
        || old.eligibility != next.eligibility
        || old.observed_at_ms != next.observed_at_ms
        || old.valid_until_ms != next.valid_until_ms
        || old.committed_until_ms != next.committed_until_ms;
    let mut cert_changed = false;
    if view_changed {
        next.lease_revision = old.lease_revision.checked_add(1).expect("view revision");
        let pure_renewal = old.status() == PandaClaimStatus::Active
            && next.status() == PandaClaimStatus::Active
            && old.eligibility() == Eligibility::Eligible
            && next.eligibility() == Eligibility::Eligible
            && old.committed_until_ms == next.committed_until_ms;
        let certify = !pure_renewal || with_config(|cfg| cfg.limits.certify_lease_renewals);
        if certify {
            next.sync_cert_snapshot();
            CLAIM_HOT.with_borrow_mut(|t| t.insert(raw, *next));
            let claim = load(id).expect("saved claim");
            cert_changed = cert_set_raw(id, &canonical(&claim.view), publish_now);
        } else {
            CLAIM_HOT.with_borrow_mut(|t| t.insert(raw, *next));
        }
    } else {
        CLAIM_HOT.with_borrow_mut(|t| t.insert(raw, *next));
    }
    if timer_dirty {
        schedule_background_timer();
    }
    cert_changed
}

/// Force-sync a claim's certified Merkle leaf to its latest observation/lease triple.
pub(crate) fn recertify_claim(id: Hash) -> DmsgResult<PandaClaimView> {
    ensure_promoted(id);
    let mut hot = load_hot(id)?;
    let claim = load(id)?;
    if hot.cert_observed_at_ms != hot.observed_at_ms
        || hot.cert_valid_until_ms != hot.valid_until_ms
        || hot.cert_lease_revision != hot.lease_revision
    {
        hot.sync_cert_snapshot();
        CLAIM_HOT.with_borrow_mut(|t| t.insert(id.into_array(), hot));
        cert_set_raw(id, &canonical(&claim.view), true);
    }
    Ok(claim.view)
}

/// Convenience helper for tests and host capacity images.
#[cfg(test)]
pub fn save(c: &mut Claim, at: u64) {
    let id = c.view.claim_id;
    match load(id) {
        Ok(old) => {
            update_claim(c, &old, at, true);
        }
        Err(_) => {
            insert_new_claim(c, at, true);
        }
    }
}

/// All claims occupying a neuron, including unresolved Apply decisions.
pub(crate) fn live_claims() -> u64 {
    hot_state().live_claims
}

/// Return all claim IDs currently indexed under `neuron_id` (including legacy during migration).
pub(crate) fn neuron_claim_ids(neuron_id: Hash) -> Vec<Hash> {
    let mut ids: Vec<Hash> = NEURONS_V2
        .with_borrow(|t| t.get(neuron_id.as_slice().try_into().unwrap()))
        .map(|refs| refs.as_slice().iter().copied().map(Hash::new).collect())
        .unwrap_or_default();
    if !claims_migrated() {
        let gov = with_config(|c| c.init.governance);
        let legacy_key = digest("dmsg/panda/occupancy/v2", &(gov, neuron_id));
        if let Some(legacy_refs) = LEGACY_NEURONS.with_borrow(|t| t.load(legacy_key.as_slice())) {
            for id in legacy_refs {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
    }
    ids
}

/// Read-only occupancy preflight (does not mutate expired entries).
pub(crate) fn preflight_occupancy(terms: &PandaApplicationTerms, at: u64) -> DmsgResult<()> {
    let ids = neuron_claim_ids(terms.neuron_id);
    let mut held = 0usize;
    for id in ids {
        let hot = load_hot(id)?;
        if hot.release_at().is_some_and(|end| at >= end) {
            continue;
        }
        held += 1;
        ensure(
            held < 2
                && hot.status() == PandaClaimStatus::Active
                && hot.committed_until_ms > 0
                && hot.expires_at_ms == terms.offer.starts_at_ms,
            Error::NeuronOccupied,
        )?;
        let lease = load_lease(id, &hot)?;
        ensure(
            lease.beneficiary == terms.offer.beneficiary,
            Error::NeuronOccupied,
        )?;
    }
    Ok(())
}

/// Expire due references, then allow only the same beneficiary's `Active` contiguous term.
pub fn check_occupancy(terms: &PandaApplicationTerms, at: u64) -> DmsgResult<()> {
    let ids = neuron_claim_ids(terms.neuron_id);
    let mut held = Vec::with_capacity(ids.len());
    let mut cert_dirty = false;
    for id in ids {
        ensure_promoted(id);
        let mut hot = load_hot(id)?;
        if hot.release_at().is_some_and(|end| at >= end) {
            let old = hot;
            expire_hot(&mut hot, at)?;
            cert_dirty |= save_hot_only(id, &old, &mut hot, at, false);
            clear_unused_authorization(id, &hot, at);
        } else {
            held.push((id, hot));
        }
    }
    if cert_dirty {
        publish();
    }
    ensure(held.len() < 2, Error::NeuronOccupied)?;
    for (id, hot) in held {
        ensure(
            hot.status() == PandaClaimStatus::Active
                && hot.committed_until_ms > 0
                && hot.expires_at_ms == terms.offer.starts_at_ms,
            Error::NeuronOccupied,
        )?;
        let lease = load_lease(id, &hot)?;
        ensure(
            lease.beneficiary == terms.offer.beneficiary,
            Error::NeuronOccupied,
        )?;
    }
    Ok(())
}

pub(crate) fn expire_hot(hot: &mut FixedClaimHot, at: u64) -> DmsgResult<()> {
    if !hot.holds() {
        return Ok(());
    }
    let deadline = hot.release_at().ok_or(Error::ExecutionUnknown)?;
    ensure(at >= deadline, Error::Forbidden)?;
    hot.generation = hot.generation.checked_add(1).ok_or(Error::QuotaExceeded)?;
    let next_status = if hot.committed_until_ms > 0 {
        PandaClaimStatus::Released
    } else {
        PandaClaimStatus::Cancelled
    };
    hot.set_status(&next_status);
    hot.valid_until_ms = 0;
    Ok(())
}

pub(crate) fn clear_unused_authorization(id: Hash, hot: &FixedClaimHot, at: u64) {
    if !hot.holds() && (hot.reservation_released() || at >= hot.application_deadline_ms) {
        let raw = id.into_array();
        if let Some(entry) = CLAIM_COLD.with_borrow(|t| t.get(&raw)) {
            let mut cold = entry.into_inner();
            if cold.authorization.is_some() {
                cold.authorization = None;
                CLAIM_COLD.with_borrow_mut(|t| t.insert(raw, CompactStored::new(&cold)));
            }
        }
    }
}

/// Earliest pending timestamp across expirations, retention compactions, and tombstone TTLs.
pub(crate) fn next_sweep_at_ms() -> Option<u64> {
    let first_time = |key: [u8; 40]| u64::from_be_bytes(key[0..8].try_into().unwrap());
    let e = EXPIRATIONS_V2.with_borrow(|t| t.first_key_value().map(|(k, _)| first_time(k)));
    let r = RETENTION_V2.with_borrow(|t| t.first_key_value().map(|(k, _)| first_time(k)));
    let m = TOMBSTONE_EXPIRY.with_borrow(|t| t.first_key_value().map(|(k, _)| first_time(k)));
    [e, r, m].into_iter().flatten().min()
}

pub(crate) fn has_due_sweep(at: u64) -> bool {
    migration_pending() || next_sweep_at_ms().is_some_and(|next| next <= at)
}

/// Release up to 32 due commitments, compact up to 32 terminal records, and drop up to 64
/// expired pre-`Applying` tombstones; publishes the certified root at most once.
pub fn sweep(at: u64) -> DmsgResult<u32> {
    sweep_bounded(at, 32, 32, 64)
}

pub(crate) fn sweep_bounded(
    at: u64,
    max_release: usize,
    max_compact: usize,
    max_tombstones: usize,
) -> DmsgResult<u32> {
    if migration_pending() {
        run_migration_slice();
    }
    let upper = time_key(at, [255; 32]);
    let mut cert_dirty = false;

    let due_exp: Vec<[u8; 40]> = EXPIRATIONS_V2.with_borrow(|t| {
        t.range(..=upper)
            .take(max_release)
            .map(|e| *e.key())
            .collect()
    });
    let mut released = 0u32;
    for k in due_exp {
        let id = time_key_claim_id(&k);
        let Ok(mut hot) = load_hot(id) else {
            EXPIRATIONS_V2.with_borrow_mut(|t| t.remove(&k));
            continue;
        };
        if !hot.holds() || hot.release_at().is_none_or(|d| at < d) {
            EXPIRATIONS_V2.with_borrow_mut(|t| t.remove(&k));
            continue;
        }
        let old = hot;
        if expire_hot(&mut hot, at).is_ok() {
            cert_dirty |= save_hot_only(id, &old, &mut hot, at, false);
            clear_unused_authorization(id, &hot, at);
            released += 1;
        } else {
            EXPIRATIONS_V2.with_borrow_mut(|t| t.remove(&k));
        }
    }

    let (compacted, prune_cert_dirty) = prune_history_bounded(at, max_compact);
    cert_dirty |= prune_cert_dirty;
    let expired_tombstones = prune_expired_tombstones(at, max_tombstones);

    if cert_dirty {
        publish();
    }
    let total = released + compacted + expired_tombstones;
    if total > 0 || migration_pending() {
        LIMITS.with_borrow_mut(|l| l.last_empty_sweep_ms = None);
    }
    schedule_background_timer();
    Ok(total)
}

/// Compact a bounded batch of terminal claims into permanent (post-Apply) or TTL-expirable
/// (pre-Apply) tombstones without publishing per row.
fn prune_history_bounded(at: u64, limit: usize) -> (u32, bool) {
    let upper = time_key(at, [255; 32]);
    let due: Vec<[u8; 40]> =
        RETENTION_V2.with_borrow(|t| t.range(..=upper).take(limit).map(|e| *e.key()).collect());
    if due.is_empty() {
        return (0, false);
    }
    let pre_apply_ttl = with_config(|c| c.limits.pre_apply_tombstone_ttl_ms);
    let mut perm_added = 0u64;
    let mut exp_added = 0u64;
    let mut cert_dirty = false;
    let mut count = 0u32;

    for retention_key in due {
        let id = time_key_claim_id(&retention_key);
        let raw = id.into_array();
        let Ok(c) = load(id) else {
            RETENTION_V2.with_borrow_mut(|t| t.remove(&retention_key));
            continue;
        };
        if c.holds() || !c.retain_until_ms.is_some_and(|until| until <= at) {
            RETENTION_V2.with_borrow_mut(|t| t.remove(&retention_key));
            continue;
        }
        let app_hash = panda_application_hash(&c.view.terms);
        let tomb = if c.had_decision {
            perm_added += 1;
            FixedTombstone::permanent(app_hash)
        } else {
            exp_added += 1;
            let expires_at = at.saturating_add(pre_apply_ttl);
            TOMBSTONE_EXPIRY.with_borrow_mut(|t| t.insert(time_key(expires_at, raw), ()));
            FixedTombstone::pre_apply(app_hash, expires_at)
        };
        TOMBSTONES_V2.with_borrow_mut(|t| t.insert(raw, tomb));
        READERS_V2.with_borrow_mut(|t| {
            t.remove(&ReaderKey::new(c.view.terms.actor, raw));
            t.remove(&ReaderKey::new(c.view.terms.offer.adapter, raw));
        });
        CLAIM_HOT.with_borrow_mut(|t| t.remove(&raw));
        CLAIM_COLD.with_borrow_mut(|t| t.remove(&raw));
        RETENTION_V2.with_borrow_mut(|t| t.remove(&retention_key));
        cert_dirty |= cert_delete_raw(id, false);
        count += 1;
    }

    if perm_added > 0 || exp_added > 0 {
        mutate_hot_state(|h| {
            h.permanent_tombstones = h.permanent_tombstones.saturating_add(perm_added);
            h.expirable_tombstones = h.expirable_tombstones.saturating_add(exp_added);
        });
    }
    (count, cert_dirty)
}

#[cfg(test)]
pub(crate) fn prune_history(at: u64) -> u32 {
    let (n, dirty) = prune_history_bounded(at, 32);
    if dirty {
        publish();
    }
    n
}

pub(crate) fn prune_expired_tombstones(at: u64, limit: usize) -> u32 {
    let upper = time_key(at, [255; 32]);
    let due: Vec<[u8; 40]> =
        TOMBSTONE_EXPIRY.with_borrow(|t| t.range(..=upper).take(limit).map(|e| *e.key()).collect());
    if due.is_empty() {
        return 0;
    }
    let mut removed = 0u64;
    for k in due {
        let id = time_key_claim_id(&k).into_array();
        TOMBSTONE_EXPIRY.with_borrow_mut(|t| t.remove(&k));
        let should_remove = TOMBSTONES_V2
            .with_borrow(|t| t.get(&id))
            .is_some_and(|e| e.is_expirable() && e.expires_at_ms <= at);
        if should_remove {
            TOMBSTONES_V2.with_borrow_mut(|t| t.remove(&id));
            removed += 1;
        }
    }
    if removed > 0 {
        mutate_hot_state(|h| {
            h.expirable_tombstones = h.expirable_tombstones.saturating_sub(removed);
        });
    }
    removed as u32
}

// Readers and occupancy consult both sets of indexes until the last claim moves.
fn move_legacy_claim(c: &Claim) -> bool {
    let id = c.view.claim_id;
    LEGACY_READERS.with_borrow_mut(|t| {
        t.remove(&legacy_reader_key(c.view.terms.actor, id));
        t.remove(&legacy_reader_key(c.view.terms.offer.adapter, id));
    });
    if c.holds() {
        let nk = legacy_neuron_key(&c.view.terms);
        LEGACY_NEURONS.with_borrow_mut(|t| {
            if let Some(mut refs) = t.load(nk.as_slice()) {
                refs.retain(|v| *v != id);
                if refs.is_empty() {
                    t.delete(nk.as_slice());
                } else {
                    t.put(nk.as_slice(), &refs);
                }
            }
        });
    }
    let raw = id.into_array();
    let policy_matches = rate::ensure_archived(&c.view.terms.quote.policy);
    let (home_idx, cold) = with_config(|cfg| {
        let idx = cfg.home_index(c.view.terms.user_home);
        let cold = ClaimCold::from_claim(c, self_id(), &cfg.init, idx, policy_matches);
        (idx, cold)
    });
    let hot = FixedClaimHot::from_claim(c, home_idx);
    CLAIM_HOT.with_borrow_mut(|t| t.insert(raw, hot));
    CLAIM_COLD.with_borrow_mut(|t| t.insert(raw, CompactStored::new(&cold)));
    READERS_V2.with_borrow_mut(|t| {
        t.insert(ReaderKey::new(c.view.terms.actor, raw), ());
        t.insert(ReaderKey::new(c.view.terms.offer.adapter, raw), ());
    });
    if let Some(until) = c.retain_until_ms {
        RETENTION_V2.with_borrow_mut(|t| t.insert(time_key(until, raw), ()));
    }
    if let Some(rel) = c.release_at() {
        EXPIRATIONS_V2.with_borrow_mut(|t| t.insert(time_key(rel, raw), ()));
    }
    if c.holds() {
        NEURONS_V2.with_borrow_mut(|t| {
            let mut refs = t.get(&hot.neuron_id).unwrap_or_default();
            refs.push(raw);
            t.insert(hot.neuron_id, refs);
        });
    }
    let cert_view = c.certified_view();
    let leaf = dmsg_runtime::cert_map::leaf_hash(&canonical(&cert_view));
    let k = key(id);
    CERT_V2.with_borrow_mut(|t| t.set(k.clone(), leaf));
    // Pre-v3 views changed shape. Their new bytes must also verify against
    // the still-published legacy tree until every claim has moved.
    LEGACY_CERT.with_borrow_mut(|t| t.set(k, leaf))
}

fn clear_legacy_tables() {
    LEGACY_CLAIMS.with_borrow_mut(|t| t.clear_new());
    LEGACY_POLICIES.with_borrow_mut(|t| t.clear_new());
    LEGACY_NEURONS.with_borrow_mut(|t| t.clear_new());
    LEGACY_EXPIRATIONS.with_borrow_mut(|t| t.clear_new());
    LEGACY_RETENTION.with_borrow_mut(|t| t.clear_new());
    LEGACY_TOMBSTONES.with_borrow_mut(|t| t.clear_new());
    LEGACY_READERS.with_borrow_mut(|t| t.clear_new());
    LEGACY_CERT.with_borrow_mut(|t| t.clear_fast());
}

fn within_migration_budget(_start: u64) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        total_instructions().saturating_sub(_start) < MIGRATION_INSTRUCTION_BUDGET
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        true
    }
}

/// Migrate a bounded slice of legacy schema 4 claims and tombstones into schema 5 tables.
pub(crate) fn step_migration(max_claims: usize, max_tombstones: usize) -> bool {
    let start = total_instructions();
    let mut cfg = config();
    if !cfg.migration.pending() {
        return true;
    }
    let mut changed = false;
    let mut cert_dirty = false;

    if !cfg.migration.claims_done {
        for _ in 0..max_claims {
            if !within_migration_budget(start) {
                break;
            }
            let next = LEGACY_CLAIMS.with_borrow_mut(|t| t.pop_first());
            let Some((_, raw_val)) = next else {
                cfg.migration.claims_done = true;
                changed = true;
                break;
            };
            cert_dirty |= move_legacy_claim(&decode_legacy_claim(&raw_val.0));
        }
        if !cfg.migration.claims_done && LEGACY_CLAIMS.with_borrow(|t| t.is_empty()) {
            cfg.migration.claims_done = true;
            changed = true;
        }
    }

    if cfg.migration.claims_done && !cfg.migration.tombstones_done {
        let mut moved = 0u64;
        for _ in 0..max_tombstones {
            if !within_migration_budget(start) {
                break;
            }
            let next = LEGACY_TOMBSTONES.with_borrow_mut(|t| t.pop_first());
            let Some((k, app_hash)) = next else {
                cfg.migration.tombstones_done = true;
                changed = true;
                break;
            };
            let id: [u8; 32] = k.try_into().expect("legacy tombstone key");
            if !TOMBSTONES_V2.with_borrow(|t| t.contains_key(&id)) {
                TOMBSTONES_V2
                    .with_borrow_mut(|t| t.insert(id, FixedTombstone::permanent(app_hash.0)));
                moved += 1;
            }
        }
        if moved > 0 {
            mutate_hot_state(|h| {
                h.permanent_tombstones = h.permanent_tombstones.saturating_add(moved);
            });
        }
        if !cfg.migration.tombstones_done && LEGACY_TOMBSTONES.with_borrow(|t| t.is_empty()) {
            cfg.migration.tombstones_done = true;
            changed = true;
        }
    }

    if changed {
        save_config(&cfg);
        if !cfg.migration.pending() {
            clear_legacy_tables();
        }
    }
    if cert_dirty || (changed && cfg.migration.claims_done) {
        publish();
    }
    !cfg.migration.pending()
}

pub(crate) fn run_migration_slice() {
    step_migration(MIGRATION_CLAIM_BATCH, MIGRATION_TOMBSTONE_BATCH);
}

/// Arm a single-shot background timer for the next migration slice or earliest due sweep.
pub(crate) fn schedule_background_timer() {
    #[cfg(target_arch = "wasm32")]
    {
        let now = now_ms();
        let target = if migration_pending() {
            Some(now)
        } else {
            next_sweep_at_ms()
        };
        let Some(target_ms) = target else {
            if let Some((old_id, _)) = BG_TIMER.take() {
                ic_cdk_timers::clear_timer(old_id);
            }
            return;
        };
        if let Some((_, existing_ms)) = BG_TIMER.get()
            && existing_ms <= target_ms
        {
            return;
        }
        if let Some((old_id, _)) = BG_TIMER.take() {
            ic_cdk_timers::clear_timer(old_id);
        }
        let delay = std::time::Duration::from_millis(target_ms.saturating_sub(now));
        let timer_id = ic_cdk_timers::set_timer(delay, async {
            BG_TIMER.set(None);
            if migration_pending() {
                run_migration_slice();
                schedule_background_timer();
            } else {
                let _ = sweep(now_ms());
            }
        });
        BG_TIMER.set(Some((timer_id, target_ms)));
    }
}

/// Release due commitments, compact due history, and prune expired pre-`Applying` tombstones;
/// returns how many items were processed, so a maintenance job repeats until zero.
#[ic_cdk::update(guard = "crate::api::guard_empty")]
fn sweep_panda_commitments() -> DmsgResult<u32> {
    authenticated(ic_cdk::api::msg_caller())?;
    let at = nanos_to_millis(ic_cdk::api::time());
    let total = sweep(at)?;
    if total == 0 && !migration_pending() {
        LIMITS.with_borrow_mut(|l| l.last_empty_sweep_ms = Some(at));
    }
    Ok(total)
}

/// Record counts against the service limits, with the stable size and cycle balance.
#[ic_cdk::query(guard = "crate::api::guard_empty")]
fn membership_stats() -> MembershipStats {
    MembershipStats {
        live_claims: live_claims(),
        full_claims: full_claims(),
        tombstones: tombstones(),
        stable_pages: ic_cdk::api::stable_size(),
        cycles: ic_cdk::api::canister_cycle_balance(),
    }
}

#[ic_cdk::query(guard = "crate::api::guard_operations")]
fn panda_operations(after: Option<Hash>, take: u16) -> DmsgResult<PandaOperationsPage> {
    let caller = ic_cdk::api::msg_caller();
    authenticated(caller)?;
    ensure_valid((1..=32).contains(&take), "page size")?;
    let gov = with_config(|c| c.init.governance);
    operations(caller, caller == gov, after, take)
}

/// Read only this reader's indexed claims; governance can page all retained records.
fn operations(
    caller: Principal,
    governance: bool,
    after: Option<Hash>,
    take: u16,
) -> DmsgResult<PandaOperationsPage> {
    let limit = usize::from(take) + 1;
    let migrated = claims_migrated();
    let ids: Vec<Hash> = if governance {
        let mut set: BTreeSet<[u8; 32]> = CLAIM_HOT.with_borrow(|t| {
            let start = after.map_or(Unbounded, |id| Excluded(id.into_array()));
            t.range((start, Unbounded))
                .take(limit)
                .map(|r| *r.key())
                .collect()
        });
        if !migrated {
            LEGACY_CLAIMS.with_borrow(|t| {
                let start = after.map_or(Unbounded, |id| Excluded(id.to_vec()));
                for r in t.range((start, Unbounded)).take(limit) {
                    if let Ok(arr) = <[u8; 32]>::try_from(r.key().as_slice()) {
                        set.insert(arr);
                    }
                }
            });
        }
        set.into_iter().take(limit).map(Hash::new).collect()
    } else {
        let mut set: BTreeSet<[u8; 32]> = READERS_V2.with_borrow(|t| {
            let start = after.map_or_else(
                || Included(ReaderKey::new(caller, [0; 32])),
                |id| Excluded(ReaderKey::new(caller, id.into_array())),
            );
            t.range((start, Included(ReaderKey::new(caller, [255; 32]))))
                .take(limit)
                .map(|r| r.key().claim_id().into_array())
                .collect()
        });
        if !migrated {
            LEGACY_READERS.with_borrow(|t| {
                let start = after.map_or_else(
                    || Included(legacy_reader_key(caller, Hash::new([0; 32]))),
                    |id| Excluded(legacy_reader_key(caller, id)),
                );
                for r in t
                    .range((
                        start,
                        Included(legacy_reader_key(caller, Hash::new([255; 32]))),
                    ))
                    .take(limit)
                {
                    let k = r.key();
                    if let Ok(arr) = <[u8; 32]>::try_from(&k[k.len() - 32..]) {
                        set.insert(arr);
                    }
                }
            });
        }
        set.into_iter().take(limit).map(Hash::new).collect()
    };
    let mut claims: Vec<PandaClaimView> = ids
        .into_iter()
        .map(|id| load(id).map(|c| c.view))
        .collect::<DmsgResult<_>>()?;
    let next = if claims.len() > usize::from(take) {
        claims.pop();
        claims.last().map(|c| c.claim_id)
    } else {
        None
    };
    Ok(PandaOperationsPage { claims, next })
}

fn certified_claim_bytes(id: Hash, caller: Principal) -> DmsgResult<Vec<u8>> {
    if !claims_migrated()
        && let Some(raw) = LEGACY_CLAIMS.with_borrow(|t| t.get(&id.to_vec()))
    {
        actor(&decode_legacy_claim(&raw.0), caller)?;
        // Preserve the exact historical view, including older status and field layouts.
        #[derive(serde::Deserialize)]
        struct Record {
            view: cbor2::RawValue,
        }
        let record: Record = cbor2::from_slice(&raw.0).expect("legacy certified view");
        return Ok(canonical(&record.view));
    }
    let claim = load(id)?;
    actor(&claim, caller)?;
    Ok(canonical(&claim.certified_view()))
}

/// Build an already-Candid-encoded `Result<CertifiedBatch>` once, using the active cert tree.
pub(crate) fn encode_claim_certificate(
    canister: Principal,
    id: Hash,
    caller: Principal,
) -> DmsgResult<Vec<u8>> {
    let encoded_leaf = certified_claim_bytes(id, caller)?;
    let cert_bytes = dmsg_runtime::query_certificate()?;
    let k = key(id);
    dmsg_runtime::certified_batch_encoded(canister, vec![k], cert_bytes, |leaf_key| {
        let mut out_val = None;
        let witness = if claims_migrated() {
            CERT_V2.with_borrow(|t| {
                t.witness(&[leaf_key], |_| {
                    out_val = Some(encoded_leaf.clone());
                    ic_certification::leaf(encoded_leaf.clone())
                })
            })
        } else {
            LEGACY_CERT.with_borrow(|t| {
                t.witness(&[leaf_key], |_| {
                    out_val = Some(encoded_leaf.clone());
                    ic_certification::leaf(encoded_leaf.clone())
                })
            })
        };
        let witness_cbor = cbor2::to_vec(&witness).expect("witness");
        (out_val, witness_cbor)
    })
}

/// Certification nodes persist in stable memory; only the root is republished.
pub fn publish() {
    if try_with_config(|c| c.migration.claims_done).unwrap_or(true) {
        CERT_V2.with_borrow(|c| c.publish());
    } else {
        LEGACY_CERT.with_borrow(|c| c.publish());
    }
}

/// Total pages occupied by a specific virtual memory (for diagnostics/tests).
#[cfg(test)]
pub(crate) fn memory_pages(id: u8) -> u64 {
    memory(id).size()
}

/// Seed a legacy schema 4 state on host for incremental 4 -> 5 migration unit tests.
#[cfg(test)]
pub(crate) fn seed_legacy_schema4_for_test(
    init: MembershipInit,
    policies: Vec<PandaRatePolicy>,
    claims: Vec<crate::migration::Schema4Claim>,
    tombstones: Vec<(Hash, Hash)>,
) {
    let mut cfg = Config::fresh(LEGACY_STABLE_SCHEMA, 3, init);
    cfg.sns_verified = true;
    cfg.sns_verified_at_ms = 1_000;
    cfg.paused = false;
    cfg.application_hour = 42;
    cfg.applications = 7;
    cfg.migration = MigrationState::default();
    // Write raw legacy-shaped config bytes directly into STABLE_CONFIG.
    #[derive(serde::Serialize)]
    struct LegacyCfg<'a> {
        schema: u16,
        init: &'a MembershipInit,
        service: &'a Option<PandaServiceConfig>,
        sns_verified: bool,
        sns_verified_at_ms: u64,
        paused: bool,
        application_hour: u64,
        applications: u64,
        claim_schema: u16,
    }
    let raw_cfg = cbor2::to_vec(&Some(LegacyCfg {
        schema: LEGACY_STABLE_SCHEMA,
        init: &cfg.init,
        service: &cfg.service,
        sns_verified: true,
        sns_verified_at_ms: 1_000,
        paused: false,
        application_hour: 42,
        applications: 7,
        claim_schema: 3,
    }))
    .unwrap();
    let decoded: Option<Config> = cbor2::from_slice(&raw_cfg).unwrap();
    STABLE_CONFIG.with_borrow_mut(|s| s.set(Stored(decoded)));
    let mut max_ver = 0u64;
    LEGACY_POLICIES.with_borrow_mut(|t| {
        for p in policies {
            max_ver = max_ver.max(p.policy_version);
            t.put(&p.policy_version.to_be_bytes(), &p);
        }
    });
    LEGACY_LAST_VERSION.with_borrow_mut(|v| v.set(max_ver));
    let mut live = 0u64;
    for c in claims {
        let id = c.view.claim_id;
        let holds = crate::claim::status_holds(&c.view.status);
        if holds {
            live += 1;
            let nk = legacy_neuron_key(&c.view.terms);
            LEGACY_NEURONS.with_borrow_mut(|t| {
                let mut refs = t.load(nk.as_slice()).unwrap_or_default();
                refs.push(id);
                t.put(nk.as_slice(), &refs);
            });
        }
        LEGACY_READERS.with_borrow_mut(|t| {
            t.insert(legacy_reader_key(c.view.terms.actor, id), ());
            t.insert(legacy_reader_key(c.view.terms.offer.adapter, id), ());
        });
        if let Some(until) = c.retain_until_ms {
            LEGACY_RETENTION.with_borrow_mut(|t| t.put(&legacy_expiry_key(until, id), &id));
        }
        LEGACY_CERT.with_borrow_mut(|t| {
            t.set(
                key(id),
                dmsg_runtime::cert_map::leaf_hash(&canonical(&c.view)),
            )
        });
        let bytes = cbor2::to_vec(&c).unwrap();
        LEGACY_CLAIMS.with_borrow_mut(|t| t.insert(id.as_slice().to_vec(), Raw(bytes)));
    }
    LEGACY_LIVE_CLAIMS.with_borrow_mut(|v| v.set(live));
    LEGACY_TOMBSTONES.with_borrow_mut(|t| {
        for (id, hash) in tombstones {
            t.put(id.as_slice(), &hash);
        }
    });
    clear_caches();
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
