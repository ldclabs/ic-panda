use crate::model::Subject;
use candid::Principal;
use dmsg_protocol::billing::*;
use dmsg_runtime::{
    cert_map::{CertMap, leaf_hash},
    storage::{CompactStored, MapExt, Stored},
};
use dmsg_types::{billing::*, membership::*, *};
use ic_stable_structures::{
    DefaultMemoryImpl, StableBTreeMap, StableCell,
    memory_manager::{MemoryId, MemoryManager, VirtualMemory},
};
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, collections::BTreeMap};

type Memory = VirtualMemory<DefaultMemoryImpl>;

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
    pub static CERT: RefCell<CertMap<Memory>> = RefCell::new(CertMap::new(memory(28), memory(29)));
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

/// Upper bounds a governance limit may take; they bound stable memory and
/// per-minute work to what the capacity profile has measured.
pub const MAX_SUBJECTS: u64 = 10_000_000;
pub const MAX_ORDERS: u64 = 10_000_000;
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
