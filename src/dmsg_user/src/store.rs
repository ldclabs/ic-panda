use crate::pqc::{AccountPqState, StoredDevicePqKey};
use crate::state::*;
use candid::Principal;
use dmsg_protocol::{canonical, digest, execution_receipt_key, pq_leaf_key};
use dmsg_runtime::cert_map::{CertMap, leaf_hash};
use dmsg_runtime::storage::{CompactStored, MapExt, Stored};
use dmsg_types::{user::*, *};
use ic_auth_types::XidGenerator;
use ic_stable_structures::{
    DefaultMemoryImpl, StableBTreeMap, StableCell,
    memory_manager::{MemoryId, MemoryManager, VirtualMemory},
};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::BTreeMap;

// Stable layout: config=0, accounts=1, permanent auth routes=2, retired
// hourly-calls memory=3, retired memory=4, execution records=5, monthly
// usage=6, external approvals=7, principals=8, certified leaf hashes=9,
// certification nodes=10, pq account state=11, device pq keys=12, consumed
// admission tickets=13.
type Memory = VirtualMemory<DefaultMemoryImpl>;

#[derive(Default)]
struct HourlyCallTracker {
    hour: u64,
    counts: BTreeMap<AccountId, u32>,
}

// Instructions after which a public/maintenance cleanup page stops at an account boundary.
#[cfg(target_arch = "wasm32")]
pub(crate) const PRUNE_INSTRUCTIONS: u64 = 20_000_000_000;
const ADMISSION_PRUNE_LIMIT: usize = 16;

pub(crate) fn memory(id: u8) -> Memory {
    MEMORY.with_borrow(|m| m.get(MemoryId::new(id)))
}

thread_local! {
    // Stable memory itself; on the host a shared vector the capacity image exports.
    pub(crate) static RAW: DefaultMemoryImpl = DefaultMemoryImpl::default();
    pub(crate) static MEMORY: RefCell<MemoryManager<DefaultMemoryImpl>> =
        RefCell::new(MemoryManager::init(RAW.with(Clone::clone)));
    pub(crate) static CONFIG: RefCell<StableCell<CompactStored<Option<Config>>, Memory>> =
        RefCell::new(StableCell::init(memory(0), CompactStored::new(&None)));
    // Heap cache of the decoded Config; cleared/updated on every save_config.
    static CONFIG_CACHE: RefCell<Option<Config>> = const { RefCell::new(None) };
    pub(crate) static ACCOUNTS: RefCell<
        StableBTreeMap<Vec<u8>, CompactStored<AccountState>, Memory>,
    > = RefCell::new(StableBTreeMap::init(memory(1)));
    pub(crate) static AUTH: RefCell<StableBTreeMap<Vec<u8>, Stored<AccountId>, Memory>> =
        RefCell::new(StableBTreeMap::init(memory(2)));
    // Transient per-UTC-hour remote-call counter; resets on hour rollover so
    // inactive accounts never leak permanent stable memory.
    static CALLS: RefCell<HourlyCallTracker> = RefCell::new(HourlyCallTracker::default());
    pub(crate) static EXECUTIONS: RefCell<
        StableBTreeMap<Vec<u8>, CompactStored<AuthorizedExecution>, Memory>,
    > = RefCell::new(StableBTreeMap::init(memory(5)));
    // Hashes only: each certified value is rebuilt from its record for a witness.
    pub(crate) static CERT: RefCell<CertMap<Memory>> =
        RefCell::new(CertMap::new(memory(9), memory(10)));
    pub(crate) static PQ_ACCOUNTS: RefCell<
        StableBTreeMap<Vec<u8>, CompactStored<AccountPqState>, Memory>,
    > = RefCell::new(StableBTreeMap::init(memory(11)));
    pub(crate) static DEVICE_PQ_KEYS: RefCell<
        StableBTreeMap<Vec<u8>, CompactStored<StoredDevicePqKey>, Memory>,
    > = RefCell::new(StableBTreeMap::init(memory(12)));
    // Consumed admission tickets keyed by `expires_at_ms[8] || digest[32]`,
    // lazily evicted once expired so a ticket cannot be replayed after RemoveAuth.
    static ADMISSION_TICKETS: RefCell<StableBTreeMap<[u8; 40], (), Memory>> =
        RefCell::new(StableBTreeMap::init(memory(13)));
}

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct Config {
    pub(crate) schema: u16,
    pub(crate) init: UserInit,
    pub(crate) allocator: XidGenerator,
    pub(crate) allocator_namespace_digest: Hash,
    pub(crate) day: u64,
    pub(crate) created_today: u32,
    // Random secret behind every device unlock secret; generated once from
    // `raw_rand` after installation and never rotated by upgrades.
    pub(crate) master_secret: Option<Hash>,
    // Public totals of the latest charged months, newest first.
    pub(crate) execution_months: Vec<ExecutionMonthStats>,
}

pub(crate) fn with_config<R>(f: impl FnOnce(&Config) -> R) -> R {
    CONFIG_CACHE.with_borrow_mut(|cache| {
        let cfg =
            cache.get_or_insert_with(|| CONFIG.with_borrow(|t| t.get().value().expect("initialized")));
        f(cfg)
    })
}

pub(crate) fn config() -> Config {
    with_config(Clone::clone)
}

pub(crate) fn save_config(cfg: &Config) {
    CONFIG.with_borrow_mut(|t| t.set(CompactStored::some(cfg)));
    CONFIG_CACHE.with_borrow_mut(|cache| *cache = Some(cfg.clone()));
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn invalidate_config_cache() {
    CONFIG_CACHE.with_borrow_mut(|cache| *cache = None);
}

fn admission_ticket_key(admission_key: &Hash, caller: Principal, expires_at: u64) -> [u8; 40] {
    let mut key = [0u8; 40];
    key[..8].copy_from_slice(&expires_at.to_be_bytes());
    let tag = digest(
        "dmsg/consumed-admission/v1",
        &(admission_key, caller, expires_at),
    );
    key[8..].copy_from_slice(tag.as_slice());
    key
}

pub(crate) fn is_admission_consumed(
    admission_key: &Hash,
    caller: Principal,
    expires_at: u64,
) -> bool {
    let key = admission_ticket_key(admission_key, caller, expires_at);
    ADMISSION_TICKETS.with_borrow(|t| t.contains_key(&key))
}

pub(crate) fn record_admission_consumed(
    admission_key: &Hash,
    caller: Principal,
    expires_at: u64,
    now: u64,
) {
    let mut upper = [0xffu8; 40];
    upper[..8].copy_from_slice(&now.to_be_bytes());
    let key = admission_ticket_key(admission_key, caller, expires_at);
    ADMISSION_TICKETS.with_borrow_mut(|t| {
        let expired: Vec<[u8; 40]> = t.keys_range(..=upper).take(ADMISSION_PRUNE_LIMIT).collect();
        for old in expired {
            t.remove(&old);
        }
        t.insert(key, ());
    });
}

/// The 32-byte secret a bound login Principal fetches to unlock one device's
/// local store. It is a function of the home's master secret, so nothing is
/// stored per device, and a revoked device is refused at the query.
pub(crate) fn unlock_secret(
    cfg: &Config,
    account_id: &AccountId,
    device_id: &Hash,
) -> Result<Hash> {
    let master = cfg
        .master_secret
        .ok_or_else(|| Error::Unavailable("unlock secret is not ready".into()))?;
    Ok(digest(
        "dmsg/unlock-secret/v1",
        &(master, account_id, device_id),
    ))
}

pub(crate) fn load(id: &AccountId) -> Result<AccountState> {
    ACCOUNTS.with_borrow(|t| t.load(id.as_slice()).ok_or(Error::NotFound))
}

/// Persist internal bookkeeping without changing the public security snapshot.
pub(crate) fn save_account(s: &AccountState) {
    ACCOUNTS.with_borrow_mut(|t| t.put(s.account_id.as_slice(), s));
}

/// Persist `s`, update its security leaf and optionally its `pq/<account>` leaf,
/// and publish the certified root at most once (including any prior unpublished
/// `cert_dirty` mutations in the same message).
pub(crate) fn save_with_cert(
    s: &AccountState,
    mut cert_dirty: bool,
    pq_snapshot: Option<&PqSnapshot>,
) {
    save_account(s);
    let snapshot = with_config(|cfg| canonical(&s.snapshot(&cfg.init.issuer_namespace)));
    let pq_bytes = pq_snapshot.map(canonical);
    CERT.with_borrow_mut(|c| {
        cert_dirty |= c.set(s.account_id.to_vec(), leaf_hash(&snapshot));
        if let Some(pq_bytes) = pq_bytes {
            cert_dirty |= c.set(pq_leaf_key(&s.account_id), leaf_hash(&pq_bytes));
        }
        if cert_dirty {
            c.publish();
        }
    });
}

pub(crate) fn save(s: &AccountState) {
    let pq_snapshot = crate::pqc::snapshot_for_stored(s);
    save_with_cert(s, false, pq_snapshot.as_ref());
}

fn execution_key(account_id: &AccountId, request_id: &OpId) -> Vec<u8> {
    [account_id.as_slice(), request_id.as_slice()].concat()
}

pub(crate) fn load_execution(
    account_id: &AccountId,
    request_id: &OpId,
) -> Option<AuthorizedExecution> {
    EXECUTIONS.with_borrow(|t| t.load(&execution_key(account_id, request_id)))
}

/// Persist an execution and stage its certified receipt leaf without publishing.
/// Returns true if the certification tree changed.
pub(crate) fn save_execution_only(execution: &AuthorizedExecution) -> bool {
    EXECUTIONS.with_borrow_mut(|t| {
        t.put(
            &execution_key(&execution.account_id, &execution.request_id),
            execution,
        )
    });
    let receipt =
        with_config(|cfg| crate::execution::receipt(execution, &cfg.init.issuer_namespace));
    if let Ok(receipt) = receipt {
        let bytes = canonical(&receipt);
        CERT.with_borrow_mut(|c| {
            c.set(
                execution_receipt_key(&receipt.account_id, receipt.request_id),
                leaf_hash(&bytes),
            )
        })
    } else {
        false
    }
}

/// Persist an execution and, for an attestation, publish its certified receipt leaf.
pub(crate) fn save_execution(execution: &AuthorizedExecution) {
    if save_execution_only(execution) {
        CERT.with_borrow(|c| c.publish());
    }
}

pub(crate) fn remove_execution_only(account_id: &AccountId, request_id: &OpId) -> bool {
    EXECUTIONS.with_borrow_mut(|t| t.delete(&execution_key(account_id, request_id)));
    CERT.with_borrow_mut(|c| c.delete(&execution_receipt_key(account_id, *request_id)))
}

/// Count a remote call an account's login starts, at most
/// `MAX_HOURLY_ACCOUNT_CALLS` per UTC hour. The count commits before the call,
/// so concurrent and failed calls are counted too.
pub(crate) fn admit_call(id: &AccountId, at: u64) -> Result<()> {
    let hour = at / (60 * MINUTE);
    CALLS.with_borrow_mut(|tracker| {
        if hour > tracker.hour {
            tracker.hour = hour;
            tracker.counts.clear();
        }
        let used = tracker.counts.get(id).copied().unwrap_or(0);
        ensure(used < MAX_HOURLY_ACCOUNT_CALLS, Error::QuotaExceeded)?;
        tracker.counts.insert(*id, used + 1);
        Ok(())
    })
}

/// Only terminal results whose retention deadline passed may be evicted.
/// Sequences, receipts and monthly settlement counters remain unchanged.
/// Does not publish the certified root; returns `(removed, cert_dirty)`.
pub(crate) fn prune_account_executions_only(s: &mut AccountState, now: u64) -> (u32, bool) {
    let expired: Vec<_> = s
        .execution_expirations
        .iter()
        .filter_map(|(id, deadline)| deadline.filter(|at| *at <= now).map(|_| *id))
        .collect();
    let mut cert_dirty = false;
    for id in &expired {
        cert_dirty |= remove_execution_only(&s.account_id, id);
        s.execution_expirations.remove(id);
    }
    (expired.len() as u32, cert_dirty)
}

/// Prune the expired results of the accounts holding the 64 execution records
/// after `after`, stopping at an account boundary once the page has used
/// `PRUNE_INSTRUCTIONS`. Publishes the certified root at most once per page.
/// Returns the last key visited; None when none remain.
#[cfg(target_arch = "wasm32")]
pub(crate) fn prune_budget_exceeded() -> bool {
    ic_cdk::api::instruction_counter() > PRUNE_INSTRUCTIONS
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn prune_budget_exceeded() -> bool {
    false
}

pub(crate) fn prune_executions(after: Vec<u8>, now: u64) -> Option<Vec<u8>> {
    use std::ops::Bound::{Excluded, Unbounded};
    let keys: Vec<Vec<u8>> = EXECUTIONS.with_borrow(|t| {
        t.keys_range((Excluded(after), Unbounded))
            .take(64)
            .collect()
    });
    let mut cursor = None;
    let mut visited: Option<AccountId> = None;
    let mut cert_dirty = false;
    for key in keys {
        let id = AccountId(key[..12].try_into().expect("execution key"));
        if visited != Some(id) {
            if visited.is_some() && prune_budget_exceeded() {
                break;
            }
            if let Ok(mut s) = load(&id) {
                let (removed, dirty) = prune_account_executions_only(&mut s, now);
                cert_dirty |= dirty;
                if removed > 0 {
                    save_account(&s);
                }
            }
            visited = Some(id);
        }
        cursor = Some(key);
    }
    if cert_dirty {
        CERT.with_borrow(|c| c.publish());
    }
    cursor
}

pub(crate) const STABLE_SCHEMA: u16 = 21;
