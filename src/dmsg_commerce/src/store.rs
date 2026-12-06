use crate::model::Subject;
use candid::Principal;
use dmsg_protocol::billing::*;
use dmsg_runtime::{
    cert_map::{CertMap, CompactCertMap, leaf_hash},
    storage::{CompactStored, MapExt, Stored},
};
use dmsg_types::{billing::*, membership::*, *};
use ic_stable_structures::{
    DefaultMemoryImpl, Memory as StableMemory, StableBTreeMap, StableCell, Storable,
    memory_manager::{MemoryId, MemoryManager, VirtualMemory},
    storable::Bound,
};
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, cell::RefCell, collections::BTreeMap};

type Memory = VirtualMemory<DefaultMemoryImpl>;

/// Fixed-size inline key for new stable B-tree tables, avoiding variable-length `Vec<u8>` framing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct FixedKey<const N: usize>(pub [u8; N]);

impl<const N: usize> Storable for FixedKey<N> {
    const BOUND: Bound = Bound::Bounded {
        max_size: N as u32,
        is_fixed_size: true,
    };

    fn to_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Borrowed(&self.0)
    }

    fn into_bytes(self) -> Vec<u8> {
        self.0.to_vec()
    }

    fn from_bytes(bytes: Cow<'_, [u8]>) -> Self {
        Self(bytes.as_ref().try_into().expect("fixed key length"))
    }
}

/// Persisted state of the zero-downtime migration from legacy [`CertMap`] (`memory(28..=29)`)
/// to 32-byte-key [`CompactCertMap`] (`memory(44..=45)`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CertMigration {
    /// Pre-schema-9 canister before compact certification tree migration starts.
    #[default]
    Legacy,
    /// Dual-writing keys `<= cursor` while copying legacy leaves into `CompactCertMap`.
    Migrating { cursor: Option<Vec<u8>> },
    /// Fully served from `CompactCertMap::new_32` (`memory(44..=45)`).
    Ready,
}

fn cert_migration_budget_exceeded() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        ic_cdk::api::performance_counter(0) >= 1_500_000_000
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        false
    }
}

/// Certification tree facade supporting zero-downtime incremental migration
/// from legacy [`CertMap`] to two-memory 32-byte [`CompactCertMap`].
pub struct MigratingCertMap<M: StableMemory> {
    legacy: Option<CertMap<M>>,
    compact: CompactCertMap<M>,
    mode: CertMigration,
}

impl<M: StableMemory> MigratingCertMap<M> {
    pub fn new(compact_nodes: M, compact_leaves: M) -> Self {
        Self {
            legacy: None,
            compact: CompactCertMap::new_32(compact_nodes, compact_leaves),
            mode: CertMigration::Ready,
        }
    }

    pub fn resume(&mut self, mode: CertMigration, legacy_leaves: M, legacy_nodes: M) {
        self.legacy =
            (mode != CertMigration::Ready).then(|| CertMap::new(legacy_leaves, legacy_nodes));
        self.mode = mode;
    }

    #[cfg(test)]
    pub fn mode(&self) -> &CertMigration {
        &self.mode
    }

    fn legacy(&self) -> &CertMap<M> {
        self.legacy.as_ref().expect("legacy migration active")
    }

    fn legacy_mut(&mut self) -> &mut CertMap<M> {
        self.legacy.as_mut().expect("legacy migration active")
    }

    pub fn len(&self) -> u64 {
        match self.mode {
            CertMigration::Ready => self.compact.len(),
            CertMigration::Legacy | CertMigration::Migrating { .. } => self.legacy().len(),
        }
    }

    #[cfg(test)]
    pub fn root_hash(&self) -> [u8; 32] {
        match self.mode {
            CertMigration::Ready => self.compact.root_hash(),
            CertMigration::Legacy | CertMigration::Migrating { .. } => self.legacy().root_hash(),
        }
    }

    pub fn get(&self, key: &[u8]) -> Option<[u8; 32]> {
        match self.mode {
            CertMigration::Ready => self.compact.get(key),
            CertMigration::Legacy | CertMigration::Migrating { .. } => self.legacy().get(key),
        }
    }

    pub fn publish(&self) {
        match self.mode {
            CertMigration::Ready => self.compact.publish(),
            CertMigration::Legacy | CertMigration::Migrating { .. } => self.legacy().publish(),
        }
    }

    pub fn set(&mut self, key: Vec<u8>, child: [u8; 32]) -> bool {
        match &self.mode {
            CertMigration::Ready => self.compact.set(key, child),
            CertMigration::Legacy => self.legacy_mut().set(key, child),
            CertMigration::Migrating { cursor } => {
                let mirror = cursor
                    .as_ref()
                    .is_some_and(|bound| key.as_slice() <= bound.as_slice());
                let changed = self.legacy_mut().set(key.clone(), child);
                if changed && mirror {
                    self.compact.set(key, child);
                }
                changed
            }
        }
    }

    pub fn insert(&mut self, key: Vec<u8>, value: &[u8]) {
        if self.set(key, leaf_hash(value)) {
            self.publish();
        }
    }

    pub fn batch(
        &self,
        canister: Principal,
        keys: Vec<Vec<u8>>,
        value: impl FnMut(&[u8]) -> Option<Vec<u8>>,
    ) -> Result<CertifiedBatch> {
        match self.mode {
            CertMigration::Ready => self.compact.batch(canister, keys, value),
            CertMigration::Legacy | CertMigration::Migrating { .. } => {
                self.legacy().batch(canister, keys, value)
            }
        }
    }

    /// Copy up to `max_leaves` legacy certified entries into `CompactCertMap::new_32`,
    /// stopping early if the instruction budget is reached. Once all legacy entries
    /// match `len()` and `root_hash()`, clears the legacy map in O(1) and switches
    /// atomically to [`CertMigration::Ready`].
    pub fn step_migration(&mut self, max_leaves: usize) -> CertMigration {
        let mut cursor = match &self.mode {
            CertMigration::Ready => return CertMigration::Ready,
            CertMigration::Legacy => None,
            CertMigration::Migrating { cursor } => cursor.clone(),
        };
        if cursor.is_none() && self.legacy().is_empty() {
            self.legacy = None;
            self.mode = CertMigration::Ready;
            return CertMigration::Ready;
        }
        let page = self
            .legacy()
            .leaves_page(cursor.as_deref(), max_leaves.saturating_add(1));
        let mut has_more = page.len() > max_leaves;
        for (processed, (key, child_hash)) in page.into_iter().take(max_leaves).enumerate() {
            if processed > 0 && cert_migration_budget_exceeded() {
                has_more = true;
                break;
            }
            self.compact.set(key.clone(), child_hash);
            cursor = Some(key);
        }
        if has_more {
            self.mode = CertMigration::Migrating { cursor };
        } else {
            assert_eq!(
                self.compact.len(),
                self.legacy().len(),
                "compact cert count mismatch"
            );
            assert_eq!(
                self.compact.root_hash(),
                self.legacy().root_hash(),
                "compact cert root mismatch"
            );
            self.legacy_mut().clear_fast();
            self.legacy = None;
            self.mode = CertMigration::Ready;
        }
        self.mode.clone()
    }
}

pub(crate) fn memory(id: u8) -> Memory {
    MEMORY.with_borrow(|m| m.get(MemoryId::new(id)))
}

/// Calls admitted in the current minute, in total and per caller.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Budget {
    pub calls: u32,
    pub callers: BTreeMap<Principal, u32>,
}

/// Service configuration and per-period call budgets. The initial catalog lives in CATALOGS.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    pub environment: Environment,
    pub governance: Principal,
    pub membership_canister: Principal,
    pub user_homes: Vec<Principal>,
    pub limits: CommerceLimits,
    pub paused: bool,
    pub day: u64,
    pub orders: u32,
    pub minute: u64,
    pub reads: Budget,
    pub refreshes: Budget,
    pub authorizations: Budget,
    #[serde(default)]
    pub cert_migration: CertMigration,
}

impl Config {
    pub fn new(init: CommerceInit) -> Self {
        Self {
            environment: init.environment,
            governance: init.governance,
            membership_canister: init.membership_canister,
            user_homes: init.user_homes,
            limits: init.limits,
            paused: false,
            day: 0,
            orders: 0,
            minute: 0,
            reads: Budget::default(),
            refreshes: Budget::default(),
            authorizations: Budget::default(),
            cert_migration: CertMigration::Ready,
        }
    }
}

struct CertifiedCatalog {
    version: u64,
    bytes: Vec<u8>,
    hash: [u8; 32],
}

thread_local! {
    // Stable memory itself; on the host a shared vector the capacity image exports.
    pub(crate) static RAW: DefaultMemoryImpl = DefaultMemoryImpl::default();
    static MEMORY: RefCell<MemoryManager<DefaultMemoryImpl>> =
        // 8 MiB buckets; 32,768 buckets address up to 256 GiB of stable data.
        RefCell::new(MemoryManager::init(RAW.with(Clone::clone)));
    static STABLE_CONFIG: RefCell<StableCell<CompactStored<Option<Config>>, Memory>> =
        RefCell::new(StableCell::init(memory(0), CompactStored::new(&None)));
    static CONFIG: RefCell<Option<Config>> = RefCell::new(STABLE_CONFIG.with_borrow(|t| t.get().value()));
    static CATALOG_CACHE: RefCell<Vec<Catalog>> = const { RefCell::new(Vec::new()) };
    static CERTIFIED_CATALOG: RefCell<Option<CertifiedCatalog>> = const { RefCell::new(None) };
    static SETTLEMENT_BUDGET: RefCell<(u64, u32)> = const { RefCell::new((0, 0)) };
    pub static SUBJECTS: RefCell<StableBTreeMap<Vec<u8>, CompactStored<Subject>, Memory>> =
        RefCell::new(StableBTreeMap::init(memory(1)));
    pub static CATALOGS: RefCell<StableBTreeMap<Vec<u8>, Stored<Catalog>, Memory>> =
        RefCell::new(StableBTreeMap::init(memory(6)));
    // Hashes only: each certified value is rebuilt from its record for a witness.
    // New canisters run directly on `CompactCertMap::new_32` (`memory(44..=45)`); upgraded
    // schema-8 canisters migrate incrementally from legacy `CertMap` (`memory(28..=29)`).
    pub static CERT: RefCell<MigratingCertMap<Memory>> =
        RefCell::new(MigratingCertMap::new(memory(44), memory(45)));
}

/// Non-panicking index lookup into the append-only `user_homes` table for compact codecs.
pub(crate) fn try_user_home_index(home: Principal) -> Option<u8> {
    CONFIG.with_borrow(|c| {
        let idx = c.as_ref()?.user_homes.iter().position(|p| *p == home)?;
        u8::try_from(idx).ok()
    })
}

/// Resolve a compact `user_homes` index back to its authoritative principal.
pub(crate) fn try_user_home(idx: u8) -> Option<Principal> {
    CONFIG.with_borrow(|c| c.as_ref()?.user_homes.get(usize::from(idx)).copied())
}

/// Look up an exact plan snapshot from `CATALOG_CACHE` without panicking in standalone tests.
pub(crate) fn try_catalog_plan(catalog_version: u64, plan_id: &PlanId) -> Option<PlanVersion> {
    CATALOG_CACHE.with_borrow(|cache| {
        cache
            .iter()
            .find(|c| c.version == catalog_version)
            .and_then(|c| c.plans.iter().find(|p| p.plan_id == *plan_id))
            .cloned()
    })
}

/// Resume (and advance inline up to `1_024` leaves) the compact certification tree migration.
pub fn resume_cert_migration() {
    let mode = config(|c| c.cert_migration.clone());
    if mode == CertMigration::Ready {
        return;
    }
    CERT.with_borrow_mut(|c| c.resume(mode, memory(28), memory(29)));
    step_cert_migration(1_024);
}

/// Advance compact certification tree migration by at most `max_leaves` entries.
pub fn step_cert_migration(max_leaves: usize) {
    if !cert_migration_pending() {
        return;
    }
    let next = CERT.with_borrow_mut(|c| c.step_migration(max_leaves));
    config_mut(|c| c.cert_migration = next);
    persist_config();
}

/// True while legacy `CertMap` leaves are still being copied into `CompactCertMap`.
pub fn cert_migration_pending() -> bool {
    CONFIG.with_borrow(|c| {
        c.as_ref()
            .is_some_and(|cfg| cfg.cert_migration != CertMigration::Ready)
    })
}

/// Read configuration fields without cloning the whole record.
pub fn config<R>(f: impl FnOnce(&Config) -> R) -> R {
    CONFIG.with_borrow(|c| f(c.as_ref().expect("initialized")))
}

fn config_mut<R>(f: impl FnOnce(&mut Config) -> R) -> R {
    CONFIG.with_borrow_mut(|c| f(c.as_mut().expect("initialized")))
}

pub fn set_config(c: Config) {
    CONFIG.with_borrow_mut(|value| *value = Some(c));
}

/// Clear per-minute call budgets once their UTC minute has elapsed.
fn prune_budgets(c: &mut Config, at: u64) {
    let minute = at / MINUTE;
    if c.minute != minute {
        c.minute = minute;
        c.reads = Budget::default();
        c.refreshes = Budget::default();
        c.authorizations = Budget::default();
    }
}

/// Budgets commit at ordinary message boundaries; governance changes and upgrades persist.
/// Transient per-caller maps remain heap-only so high call-rate limits cannot bloat the
/// `StableCell` during upgrades or emergency `set_admission_pause`.
pub fn persist_config() {
    CONFIG.with_borrow(|c| {
        let compact = c.as_ref().map(|cfg| {
            let mut copy = cfg.clone();
            copy.reads.callers.clear();
            copy.refreshes.callers.clear();
            copy.authorizations.callers.clear();
            copy
        });
        STABLE_CONFIG.with_borrow_mut(|t| t.set(CompactStored::new(&compact)));
    });
}

/// Prune expired minute budgets before persisting configuration.
pub fn persist_config_at(at: u64) {
    config_mut(|c| prune_budgets(c, at));
    persist_config();
}

pub fn set_paused(paused: bool, at: u64) {
    config_mut(|c| {
        prune_budgets(c, at);
        c.paused = paused;
    });
    persist_config();
}

pub fn check_admin(caller: Principal) -> Result<()> {
    dmsg_runtime::admin::check_admin(caller, config(|c| c.governance))
}

/// Returns false when the home is already listed. Beneficiary subjects name
/// their home as authority, so homes need no account-ID routing here.
pub fn check_user_home(homes: &[Principal], home: Principal) -> Result<bool> {
    if homes.contains(&home) {
        return Ok(false);
    }
    dmsg_protocol::authenticated(home)?;
    ensure(
        homes.len() < dmsg_protocol::agent::MAX_USER_HOMES,
        Error::QuotaExceeded,
    )?;
    Ok(true)
}

pub fn add_user_home(home: Principal, at: u64) {
    config_mut(|c| {
        prune_budgets(c, at);
        c.user_homes.push(home);
    });
    persist_config();
}

/// Upper bounds a governance limit may take; decoupled so high lifetime order
/// history (including archived renewals and rejections) does not cap subjects or vice versa.
pub const MAX_SUBJECTS: u64 = 50_000_000;
pub const MAX_ORDERS: u64 = 100_000_000;
pub const MAX_DAILY_ORDERS: u32 = 1_000_000;
pub const MAX_CALLS_PER_MINUTE: u32 = 100_000;

pub fn check_limits(l: &CommerceLimits) -> Result<()> {
    ensure_valid(
        (1..=MAX_SUBJECTS).contains(&l.max_subjects)
            && (1..=MAX_ORDERS).contains(&l.max_orders)
            && (1..=l.max_orders).contains(&l.max_hot_orders)
            && (1..=MAX_DAILY_ORDERS).contains(&l.daily_orders)
            && [
                l.calls_per_minute,
                l.authorizations_per_minute,
                l.refreshes_per_minute,
            ]
            .iter()
            .all(|n| (1..=MAX_CALLS_PER_MINUTE).contains(n))
            && (1..=l.calls_per_minute).contains(&l.calls_per_caller),
        "commerce limits",
    )
}

pub fn set_limits(limits: CommerceLimits, at: u64) {
    config_mut(|c| {
        prune_budgets(c, at);
        c.limits = limits;
    });
    persist_config();
}

pub enum CallBudget {
    Funds(Principal),
    Settlement,
    Refresh(Principal),
    Authorization(Principal),
}

pub fn reserve_call(at: u64, kind: CallBudget) -> Result<()> {
    if matches!(kind, CallBudget::Settlement) {
        let minute = at / MINUTE;
        // Internal automatic settlement has its own dedicated per-minute allowance
        // so external `check_checkout_funding` traffic cannot starve payouts past TooOld.
        let limit = config(|c| c.limits.calls_per_caller.max(64));
        return SETTLEMENT_BUDGET.with_borrow_mut(|(m, used)| {
            if *m != minute {
                *m = minute;
                *used = 0;
            }
            ensure(*used < limit, Error::QuotaExceeded)?;
            *used += 1;
            Ok(())
        });
    }
    config_mut(|c| {
        prune_budgets(c, at);
        let l = c.limits.clone();
        // A user home serves all of its accounts, so it may use the whole refresh budget.
        let (budget, caller, global, per_caller) = match kind {
            CallBudget::Funds(caller) => {
                (&mut c.reads, caller, l.calls_per_minute, l.calls_per_caller)
            }
            CallBudget::Settlement => unreachable!(),
            CallBudget::Refresh(caller) if c.user_homes.contains(&caller) => (
                &mut c.refreshes,
                caller,
                l.refreshes_per_minute,
                l.refreshes_per_minute,
            ),
            CallBudget::Refresh(caller) => (&mut c.refreshes, caller, l.refreshes_per_minute, 20),
            CallBudget::Authorization(caller) => (
                &mut c.authorizations,
                caller,
                l.authorizations_per_minute,
                10,
            ),
        };
        ensure(budget.calls < global, Error::QuotaExceeded)?;
        let used = budget.callers.entry(caller).or_default();
        ensure(*used < per_caller.min(global), Error::QuotaExceeded)?;
        *used += 1;
        budget.calls += 1;
        Ok(())
    })
}

pub fn reserve_order(at: u64) -> Result<()> {
    config_mut(|c| {
        if c.day != at / DAY {
            c.day = at / DAY;
            c.orders = 0;
        }
        ensure(c.orders < c.limits.daily_orders, Error::QuotaExceeded)?;
        c.orders += 1;
        Ok(())
    })
}

pub fn load(b: &Beneficiary) -> Result<Subject> {
    let mut s =
        SUBJECTS.with_borrow(|t| t.load(entitlement_key(b).as_slice()).ok_or(Error::NotFound))?;
    for contract in &mut s.contracts {
        if let dmsg_types::billing::ContractSource::AppStore {
            transaction_id,
            environment,
        } = &mut contract.source
            && environment.is_none()
        {
            // NotFound would read as "no subject" and let a fresh record replace this one.
            *environment = Some(
                crate::app_store::transaction_environment(transaction_id)
                    .ok_or(Error::IntegrityFailed)?,
            );
        }
    }
    Ok(s)
}

pub fn save_subject(s: &Subject) {
    SUBJECTS.with_borrow_mut(|t| t.put(entitlement_key(&s.beneficiary).as_slice(), s));
}

pub fn save(s: &Subject) {
    save_subject(s);
    if let Some(v) = &s.view {
        certify(entitlement_key(&s.beneficiary).to_vec(), v);
    }
}

/// Persist `s` and update its certified leaf hash without publishing the canister root yet.
/// Returns `true` if the root hash changed; callers batching multiple updates call `CERT.publish()` once.
pub fn save_unpub(s: &Subject) -> bool {
    save_subject(s);
    s.view.as_ref().is_some_and(|v| {
        let bytes = dmsg_protocol::canonical(v);
        CERT.with_borrow_mut(|c| c.set(entitlement_key(&s.beneficiary).to_vec(), leaf_hash(&bytes)))
    })
}

pub fn save_catalog(c: &Catalog) {
    CATALOGS.with_borrow_mut(|t| t.put(&c.version.to_be_bytes(), c));
    CATALOG_CACHE.with_borrow_mut(|cache| cache.push(c.clone()));
}

pub fn load_catalogs() {
    CATALOG_CACHE.with_borrow_mut(|cache| {
        *cache =
            CATALOGS.with_borrow(|t| t.page(vec![], 256).into_iter().map(|(_, c)| c).collect());
    });
}

pub fn latest_catalog() -> Catalog {
    CATALOG_CACHE.with_borrow(|cache| cache.last().expect("initial catalog").clone())
}

pub fn with_catalog<R>(at: u64, f: impl FnOnce(&Catalog) -> R) -> R {
    CATALOG_CACHE.with_borrow(|cache| {
        let i = cache.partition_point(|c| c.effective_at_ms <= at);
        f(&cache[i.saturating_sub(1)])
    })
}

pub fn catalog(at: u64) -> Catalog {
    with_catalog(at, Clone::clone)
}

pub fn list_cached_catalogs(after_version: Option<u64>, limit: usize) -> Vec<Catalog> {
    CATALOG_CACHE.with_borrow(|cache| {
        let start = after_version.map_or(0, |v| cache.partition_point(|c| c.version <= v));
        cache[start..].iter().take(limit).cloned().collect()
    })
}

pub fn next_catalog_at(at: u64) -> Option<u64> {
    CATALOG_CACHE.with_borrow(|cache| {
        cache
            .iter()
            .find(|c| c.effective_at_ms > at)
            .map(|c| c.effective_at_ms)
    })
}

pub fn same_catalog(a: u64, b: u64) -> bool {
    CATALOG_CACHE.with_borrow(|cache| {
        let current = cache.partition_point(|c| c.effective_at_ms <= b);
        cache.partition_point(|c| c.effective_at_ms <= a) == current
            // An immediate publication may share a timestamp with an older view.
            && cache[current.saturating_sub(1)].effective_at_ms < a
    })
}

/// Quota history through the current observation. A scheduled future policy
/// does not rewrite an already issued month until that policy actually takes effect.
pub fn month_catalogs(month: u32, at: u64) -> Result<Vec<Catalog>> {
    let start = month_bounds(month)?.0;
    Ok(CATALOG_CACHE.with_borrow(|cache| {
        let first = cache
            .partition_point(|c| c.effective_at_ms <= start)
            .saturating_sub(1);
        let end = cache.partition_point(|c| c.effective_at_ms <= at);
        cache[first..end].to_vec()
    }))
}

/// Certify a public view; an unchanged leaf leaves the root untouched.
pub fn certify<T: Serialize>(key: Vec<u8>, value: &T) {
    CERT.with_borrow_mut(|c| c.insert(key, &dmsg_protocol::canonical(value)));
}

/// Certify the catalog effective at `at`, skipping CBOR encoding and stable
/// writes when that version is already cached as certified.
pub fn certify_catalog(at: u64) -> Catalog {
    with_catalog(at, |c| {
        let already = CERTIFIED_CATALOG.with_borrow(|cached| {
            cached.as_ref().is_some_and(|entry| entry.version == c.version)
        });
        if !already {
            let bytes = dmsg_protocol::canonical(c);
            let hash = leaf_hash(&bytes);
            CERT.with_borrow_mut(|tree| tree.insert(catalog_key().to_vec(), &bytes));
            CERTIFIED_CATALOG.with_borrow_mut(|cached| {
                *cached = Some(CertifiedCatalog {
                    version: c.version,
                    bytes,
                    hash,
                });
            });
        }
        c.clone()
    })
}

/// The catalog the certified leaf holds: the one effective at its last refresh.
pub fn certified_catalog() -> Option<Vec<u8>> {
    let hash = CERT.with_borrow(|c| c.get(catalog_key().as_slice()))?;
    if let Some(bytes) = CERTIFIED_CATALOG.with_borrow(|cached| {
        cached
            .as_ref()
            .filter(|entry| entry.hash == hash)
            .map(|entry| entry.bytes.clone())
    }) {
        return Some(bytes);
    }
    CATALOG_CACHE.with_borrow(|cache| {
        cache
            .iter()
            .rev()
            .find_map(|c| {
                let bytes = dmsg_protocol::canonical(c);
                (leaf_hash(&bytes) == hash).then(|| {
                    CERTIFIED_CATALOG.with_borrow_mut(|cached| {
                        *cached = Some(CertifiedCatalog {
                            version: c.version,
                            bytes: bytes.clone(),
                            hash,
                        });
                    });
                    bytes
                })
            })
    })
}

/// Certification nodes persist in stable memory. Only the catalog leaf, which
/// follows time, is refreshed before the root is republished.
pub fn publish_certification(at: u64) {
    CERTIFIED_CATALOG.with_borrow_mut(|cached| *cached = None);
    let _ = certify_catalog(at);
    CERT.with_borrow(|c| c.publish());
}
