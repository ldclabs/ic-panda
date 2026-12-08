use crate::stable_codec::{
    CompactEvent, EXPIRY_KEY_BYTES, EXPIRY_KIND_OP, EXPIRY_KIND_OWNERSHIP, FixedHandleRecord,
    HotState, NameKey, OwnerKey, expiry_key, expiry_parts, handle_bucket_fast,
};
use candid::Principal;
use dmsg_protocol::{agent::account_allocator_digest, canonical, digest};
use dmsg_runtime::name_tree::{NameTree, PreparedBucket, PreparedEntry};
use dmsg_runtime::stable_types::HandleOperationRepr;
use dmsg_runtime::storage::{CompactStored, MapExt, StableCodec, Stored};
use dmsg_types::{handle::*, *};
#[cfg(target_arch = "wasm32")]
use ic_certification::hash_tree::fork_hash;
use ic_certification::hash_tree::{labeled_hash, leaf_hash};
use ic_certification::{Hash as CertHash, HashTree, fork, labeled, leaf, pruned};
use ic_stable_structures::{
    DefaultMemoryImpl, Memory as StableMemory, RestrictedMemory, StableBTreeMap, StableBTreeSet,
    StableCell, StableLog,
    memory_manager::{MemoryId, MemoryManager, VirtualMemory},
};
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::ops::Bound;

pub(crate) const STABLE_SCHEMA: u16 = 12;
// 256 Wasm pages (16 MiB) per bucket gives fresh canisters a 512 GiB ceiling
// (matching IC's 500 GiB canister limit). Existing schema 10/11 canisters load
// their persisted 128-page bucket header transparently.
const MEMORY_BUCKET_PAGES: u16 = 256;
// Page 127 is the last page of the very first 128-page bucket, so both existing
// schema 10/11 canisters and fresh schema 12 canisters share `memory(0)` with
// zero additional bucket allocation.
const HOT_PAGE: u64 = 127;

pub(crate) const CONFIG_CERT_LABEL: &[u8] = b"config";
pub(crate) const PIGGYBACK_PRUNE_BATCH: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MigrationState {
    pub(crate) names_done: bool,
    pub(crate) legacy_owners_done: bool,
    pub(crate) ops_done: bool,
    pub(crate) ops_cursor: Option<Hash>,
    pub(crate) ownership_done: bool,
    pub(crate) ownership_cursor: Option<Hash>,
    pub(crate) upgrade_at_ms: u64,
    pub(crate) from_schema: u16,
}

impl MigrationState {
    pub(crate) fn done() -> Self {
        Self {
            names_done: true,
            legacy_owners_done: true,
            ops_done: true,
            ops_cursor: None,
            ownership_done: true,
            ownership_cursor: None,
            upgrade_at_ms: 0,
            from_schema: STABLE_SCHEMA,
        }
    }

    pub(crate) fn from_legacy(from_schema: u16, upgrade_at_ms: u64) -> Self {
        Self {
            names_done: false,
            legacy_owners_done: from_schema == 10,
            ops_done: false,
            ops_cursor: None,
            ownership_done: false,
            ownership_cursor: None,
            upgrade_at_ms,
            from_schema,
        }
    }

    pub(crate) fn is_pending(&self) -> bool {
        !self.names_done || !self.legacy_owners_done || !self.ops_done || !self.ownership_done
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Config {
    pub(crate) schema: u16,
    pub(crate) init: HandleInit,
    pub(crate) progress: SnapshotProgress,
    // Legacy schema 10/11 fields retained only for migration decoding.
    pub(crate) legacy_event_tip: Hash,
    pub(crate) legacy_pending: u32,
    pub(crate) limits: HandleLimits,
    pub(crate) paused_homes: Vec<Principal>,
    pub(crate) migration: MigrationState,
    pub(crate) legacy_events_end: u64,
}

/// Heap-cached view of [`Config`] with precomputed allocator fingerprints and
/// certified `config` leaf hashes.
pub(crate) struct CachedConfig {
    pub(crate) config: Config,
    home_fingerprints: Vec<([u8; 5], Principal)>,
    paused_homes: BTreeSet<Principal>,
    pub(crate) config_cbor: Vec<u8>,
    pub(crate) config_leaf_hash: CertHash,
    pub(crate) config_labeled_hash: CertHash,
}

impl CachedConfig {
    fn from_config(config: Config) -> Self {
        let mut home_fingerprints: Vec<([u8; 5], Principal)> = config
            .init
            .user_homes
            .iter()
            .copied()
            .map(|home| {
                let d = account_allocator_digest(
                    &config.init.environment,
                    &config.init.issuer_namespace,
                    home,
                );
                ([d[0], d[1], d[2], d[3], d[4]], home)
            })
            .collect();
        home_fingerprints.sort_by_key(|(fp, _)| *fp);
        let paused_homes = config.paused_homes.iter().copied().collect();
        let config_cbor = canonical(&config.init);
        let config_leaf_hash = leaf_hash(&config_cbor);
        let config_labeled_hash = labeled_hash(CONFIG_CERT_LABEL, &config_leaf_hash);
        Self {
            config,
            home_fingerprints,
            paused_homes,
            config_cbor,
            config_leaf_hash,
            config_labeled_hash,
        }
    }

    /// O(log H) lookup of the user home whose 5-byte allocator fingerprint `account` carries.
    pub(crate) fn user_home(&self, account: &AccountId) -> Option<Principal> {
        let fp: [u8; 5] = account.as_slice()[4..9].try_into().ok()?;
        let idx = self
            .home_fingerprints
            .binary_search_by_key(&fp, |(k, _)| *k)
            .ok()?;
        Some(self.home_fingerprints[idx].1)
    }

    pub(crate) fn is_home_paused(&self, home: Principal) -> bool {
        self.paused_homes.contains(&home)
    }

    pub(crate) fn snapshot_id(&self) -> Hash {
        self.config
            .progress
            .snapshot
            .as_ref()
            .expect("sealed snapshot")
            .snapshot_id
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OwnershipReceipt {
    pub(crate) digest: Hash,
    pub(crate) record: HandleRecord,
    pub(crate) retire_at: Option<u64>,
}

type Memory = VirtualMemory<DefaultMemoryImpl>;
type CellMemory = RestrictedMemory<Memory>;
type LegacyNamesMap = StableBTreeMap<Vec<u8>, CompactStored<HandleRecord>, Memory>;
type LegacyEventsLog = StableLog<CompactStored<HandleEvent>, Memory, Memory>;
type LegacyOwnersSet = StableBTreeSet<Vec<u8>, Memory>;
type ExpirySet = StableBTreeSet<[u8; EXPIRY_KEY_BYTES], Memory>;

pub(crate) fn memory(id: u8) -> Memory {
    MEMORY.with_borrow(|m| m.get(MemoryId::new(id)))
}

// Stable layout (schema 12):
// - 0 (pages 0..127): cold `Config` `StableCell`
// - 0 (page 127..128): hot 88-byte fixed `HotState` `StableCell`
// - 1: legacy schema 10/11 `NAMES` (lazy, drained to 11 + 12 on upgrade)
// - 2: `LEGACY` frozen reservations
// - 3: `OPS` registration charge operations (terminal entries TTL-pruned via 14)
// - 4: `LOCKS` active pending name locks
// - 5, 8: legacy schema 10/11 `EVENTS` `StableLog` (lazy, read-only for `< legacy_events_end`)
// - 6: `ACTIVE_ACCOUNTS` accounts with an unresolved registration charge
// - 7: `OWNERSHIP` claim/transfer replay receipts (TTL-pruned via 14)
// - 9: `TREE` certification tree (2^21 fixed 32-byte hashes, 64 MiB)
// - 10: legacy schema 11 `OWNERS` (lazy, cleared after migration completes)
// - 11: v2 `NAMES_V2` (`NameKey` <= 23 B -> `FixedHandleRecord` 55 B)
// - 12: v2 `OWNERS_V2` (`OwnerKey` <= 31 B)
// - 13: v2 `EVENTS_V2` (`u64` -> `CompactEvent` <= 94 B, rolling cap)
// - 14: v2 `EXPIRY` (`[retire_at_be: 8B | kind: 1B | op_key: 32B]`, lazy)
thread_local! {
    pub(crate) static MEMORY: RefCell<MemoryManager<DefaultMemoryImpl>> = RefCell::new(
        MemoryManager::init_with_bucket_size(DefaultMemoryImpl::default(), MEMORY_BUCKET_PAGES),
    );
    static STABLE_CONFIG: RefCell<StableCell<CompactStored<Option<Config>>, CellMemory>> =
        RefCell::new(StableCell::init(
            RestrictedMemory::new(memory(0), 0..HOT_PAGE),
            CompactStored::new(&None),
        ));
    static STABLE_HOT: RefCell<StableCell<HotState, CellMemory>> =
        RefCell::new(StableCell::init(
            RestrictedMemory::new(memory(0), HOT_PAGE..HOT_PAGE + 1),
            HotState::default(),
        ));
    static CACHED_CONFIG: RefCell<Option<CachedConfig>> = const { RefCell::new(None) };
    static CACHED_HOT: Cell<Option<HotState>> = const { Cell::new(None) };

    static LEGACY_NAMES: RefCell<Option<LegacyNamesMap>> = const { RefCell::new(None) };
    pub(crate) static LEGACY: RefCell<
        StableBTreeMap<Vec<u8>, CompactStored<LegacyReservation>, Memory>,
    > = RefCell::new(StableBTreeMap::init(memory(2)));
    pub(crate) static OPS: RefCell<
        StableBTreeMap<[u8; 32], Stored<HandleOperationRepr>, Memory>,
    > = RefCell::new(StableBTreeMap::init(memory(3)));
    // Bucket-prefixed name -> operation key. Older locks use the bare ASCII name.
    pub(crate) static LOCKS: RefCell<StableBTreeMap<Vec<u8>, [u8; 32], Memory>> =
        RefCell::new(StableBTreeMap::init(memory(4)));
    static LEGACY_EVENTS: RefCell<Option<LegacyEventsLog>> = const { RefCell::new(None) };
    // Accounts with one unresolved registration charge.
    pub(crate) static ACTIVE_ACCOUNTS: RefCell<StableBTreeSet<[u8; 12], Memory>> =
        RefCell::new(StableBTreeSet::init(memory(6)));
    pub(crate) static OWNERSHIP: RefCell<
        StableBTreeMap<[u8; 32], CompactStored<OwnershipReceipt>, Memory>,
    > = RefCell::new(StableBTreeMap::init(memory(7)));
    pub(crate) static TREE: RefCell<NameTree<Memory>> = RefCell::new(NameTree::new(memory(9)));
    static LEGACY_OWNERS: RefCell<Option<LegacyOwnersSet>> = const { RefCell::new(None) };

    pub(crate) static NAMES_V2: RefCell<StableBTreeMap<NameKey, FixedHandleRecord, Memory>> =
        RefCell::new(StableBTreeMap::init(memory(11)));
    pub(crate) static OWNERS_V2: RefCell<StableBTreeSet<OwnerKey, Memory>> =
        RefCell::new(StableBTreeSet::init(memory(12)));
    pub(crate) static EVENTS_V2: RefCell<StableBTreeMap<u64, CompactEvent, Memory>> =
        RefCell::new(StableBTreeMap::init(memory(13)));
    static EXPIRY: RefCell<Option<ExpirySet>> = const { RefCell::new(None) };
}

fn with_legacy_names<R>(f: impl FnOnce(&LegacyNamesMap) -> R) -> R {
    LEGACY_NAMES.with_borrow_mut(|slot| {
        let map = slot.get_or_insert_with(|| StableBTreeMap::init(memory(1)));
        f(map)
    })
}

fn with_legacy_names_mut<R>(f: impl FnOnce(&mut LegacyNamesMap) -> R) -> R {
    LEGACY_NAMES.with_borrow_mut(|slot| {
        let map = slot.get_or_insert_with(|| StableBTreeMap::init(memory(1)));
        f(map)
    })
}

fn with_legacy_owners<R>(f: impl FnOnce(&LegacyOwnersSet) -> R) -> R {
    LEGACY_OWNERS.with_borrow_mut(|slot| {
        let set = slot.get_or_insert_with(|| StableBTreeSet::init(memory(10)));
        f(set)
    })
}

fn with_legacy_owners_mut<R>(f: impl FnOnce(&mut LegacyOwnersSet) -> R) -> R {
    LEGACY_OWNERS.with_borrow_mut(|slot| {
        let set = slot.get_or_insert_with(|| StableBTreeSet::init(memory(10)));
        f(set)
    })
}

pub(crate) fn legacy_events_len() -> u64 {
    if memory(5).size() == 0 {
        return 0;
    }
    LEGACY_EVENTS.with_borrow_mut(|slot| {
        let log = slot.get_or_insert_with(|| StableLog::init(memory(5), memory(8)));
        log.len()
    })
}

fn get_legacy_event(sequence: u64) -> Option<HandleEvent> {
    if memory(5).size() == 0 {
        return None;
    }
    LEGACY_EVENTS.with_borrow_mut(|slot| {
        let log = slot.get_or_insert_with(|| StableLog::init(memory(5), memory(8)));
        log.get(sequence).map(CompactStored::into_inner)
    })
}

fn with_expiry_if_present<R>(default: R, f: impl FnOnce(&mut ExpirySet) -> R) -> R {
    EXPIRY.with_borrow_mut(|slot| {
        if slot.is_none() {
            if memory(14).size() == 0 {
                return default;
            }
            *slot = Some(StableBTreeSet::init(memory(14)));
        }
        f(slot.as_mut().expect("expiry initialized"))
    })
}

fn with_expiry_mut<R>(f: impl FnOnce(&mut ExpirySet) -> R) -> R {
    EXPIRY.with_borrow_mut(|slot| {
        let set = slot.get_or_insert_with(|| StableBTreeSet::init(memory(14)));
        f(set)
    })
}

fn ensure_cached_config() {
    if CACHED_CONFIG.with_borrow(Option::is_none) {
        let config = STABLE_CONFIG.with_borrow(|t| t.get().value().expect("initialized"));
        CACHED_CONFIG.with_borrow_mut(|slot| *slot = Some(CachedConfig::from_config(config)));
    }
}

pub(crate) fn load_stable_config() -> Config {
    STABLE_CONFIG.with_borrow(|t| t.get().value().expect("initialized"))
}

pub(crate) fn with_cached<R>(f: impl FnOnce(&CachedConfig) -> R) -> R {
    ensure_cached_config();
    CACHED_CONFIG.with_borrow(|slot| f(slot.as_ref().expect("cached config")))
}

pub(crate) fn with_cfg<R>(f: impl FnOnce(&Config) -> R) -> R {
    with_cached(|cached| f(&cached.config))
}

pub(crate) fn cfg() -> Config {
    with_cached(|cached| cached.config.clone())
}

pub(crate) fn save_cfg(c: Config) {
    STABLE_CONFIG.with_borrow_mut(|t| t.set(CompactStored::some(&c)));
    CACHED_CONFIG.with_borrow_mut(|slot| *slot = Some(CachedConfig::from_config(c)));
}

pub(crate) fn hot() -> HotState {
    if let Some(state) = CACHED_HOT.get() {
        return state;
    }
    let state = STABLE_HOT.with_borrow(|t| *t.get());
    CACHED_HOT.set(Some(state));
    state
}

pub(crate) fn save_hot(state: HotState) {
    STABLE_HOT.with_borrow_mut(|t| t.set(state));
    CACHED_HOT.set(Some(state));
}

pub(crate) fn bucket_of(name: &str) -> u32 {
    handle_bucket_fast(name)
}

pub(crate) fn names_migrated() -> bool {
    with_cfg(|c| c.migration.names_done)
}

// Initializing an empty stable B-tree allocates a memory-manager bucket. Stats
// should observe the allocated tables without growing them, even transiently.
pub(crate) fn allocated_len(id: u8, len: impl FnOnce() -> u64) -> u64 {
    if memory(id).size() == 0 { 0 } else { len() }
}

pub(crate) fn legacy_names_len() -> u64 {
    if names_migrated() || memory(1).size() == 0 {
        return 0;
    }
    with_legacy_names(StableBTreeMap::len)
}

pub(crate) fn active_names_len() -> u64 {
    allocated_len(11, || NAMES_V2.with_borrow(StableBTreeMap::len)) + legacy_names_len()
}

pub(crate) fn owners_len() -> u64 {
    let v2 = allocated_len(12, || OWNERS_V2.with_borrow(StableBTreeSet::len));
    if with_cfg(|c| c.migration.from_schema == 11) {
        // Each unmigrated schema 11 name already has an owner index entry.
        // The old index also retains copies of moved names until it is drained.
        v2 + legacy_names_len()
    } else {
        v2
    }
}

pub(crate) fn expiry_len() -> u64 {
    with_expiry_if_present(0, |set| set.len())
}

pub(crate) fn next_expiry_ms() -> Option<u64> {
    with_expiry_if_present(None, |set| set.first().map(|key| expiry_parts(&key).0))
}

pub(crate) fn schedule_expiry(retire_at: u64, kind: u8, key: &Hash) {
    let entry = expiry_key(retire_at, kind, key.as_slice().try_into().expect("32B"));
    with_expiry_mut(|set| {
        set.insert(entry);
    });
}

pub(crate) fn record_in_bucket(bucket: u32, name: &str) -> Option<HandleRecord> {
    let key = NameKey::new(bucket, name.as_bytes());
    if let Some(fixed) = NAMES_V2.with_borrow(|t| t.get(&key)) {
        return Some(fixed.to_record(name));
    }
    if !names_migrated() {
        return with_legacy_names(|t| t.load(key.as_slice()));
    }
    None
}

pub(crate) fn record(name: &str) -> Option<HandleRecord> {
    record_in_bucket(bucket_of(name), name)
}

pub(crate) fn contains_name_in_bucket(bucket: u32, name: &str) -> bool {
    let key = NameKey::new(bucket, name.as_bytes());
    if NAMES_V2.with_borrow(|t| t.contains_key(&key)) {
        return true;
    }
    if !names_migrated() {
        return with_legacy_names(|t| t.contains(key.as_slice()));
    }
    false
}

pub(crate) fn canonical_record_in_bucket(bucket: u32, handle: &[u8]) -> Option<Vec<u8>> {
    let key = NameKey::new(bucket, handle);
    if let Some(fixed) = NAMES_V2.with_borrow(|t| t.get(&key)) {
        return Some(fixed.canonical_cbor(handle));
    }
    if !names_migrated() {
        return with_legacy_names(|t| t.load(key.as_slice()).map(|r| canonical(&r)));
    }
    None
}

pub(crate) fn bucket_has_room(bucket: u32, limit: u32) -> bool {
    if limit == 0 {
        return true;
    }
    let limit = limit as usize;
    let start = NameKey::bucket_start(bucket);
    let mut count = NAMES_V2.with_borrow(|t| {
        t.keys_range(start..)
            .take_while(|key| key.bucket() == bucket)
            .take(limit)
            .count()
    });
    let prefix = bucket.to_be_bytes();
    if count < limit && !names_migrated() {
        count += with_legacy_names(|t| {
            t.keys_range(prefix.to_vec()..)
                .take_while(|key| key.starts_with(&prefix))
                .take(limit - count)
                .count()
        });
    }
    if count == limit {
        return false;
    }
    let remaining = limit - count;
    if (hot().pending as usize) < remaining {
        return true;
    }
    LOCKS.with_borrow(|locks| {
        let reserved = locks
            .keys_range(prefix.to_vec()..)
            .take_while(|key| key.starts_with(&prefix))
            .take(remaining)
            .count();
        // All bucket prefixes start with zero. Only bare locks surviving an
        // upgrade need their bucket computed, until the charge settles.
        reserved < remaining
            && locks
                .keys_range(vec![b'0']..)
                .filter(|key| {
                    bucket_of(std::str::from_utf8(key).expect("legacy lock name")) == bucket
                })
                .take(remaining - reserved)
                .count()
                < remaining - reserved
    })
}

pub(crate) fn name_lock(bucket: u32, name: &str) -> Option<[u8; 32]> {
    if hot().pending == 0 {
        return None;
    }
    let key = NameKey::new(bucket, name.as_bytes());
    LOCKS.with_borrow(|t| {
        t.get(&key.as_slice().to_vec())
            .or_else(|| t.get(&name.as_bytes().to_vec()))
    })
}

pub(crate) fn lock_name(bucket: u32, name: &str, op_key: &Hash) {
    let key = NameKey::new(bucket, name.as_bytes());
    LOCKS.with_borrow_mut(|t| t.insert(key.as_slice().to_vec(), op_key.into_array()));
}

pub(crate) fn unlock_name(bucket: u32, name: &str) {
    let key = NameKey::new(bucket, name.as_bytes());
    LOCKS.with_borrow_mut(|t| {
        if t.remove(&key.as_slice().to_vec()).is_none() {
            t.remove(&name.as_bytes().to_vec());
        }
    });
}

pub(crate) fn prepare_bucket(bucket: u32) -> PreparedBucket {
    let start = NameKey::bucket_start(bucket);
    let mut entries: Vec<PreparedEntry> = NAMES_V2.with_borrow(|t| {
        t.range(start..)
            .take_while(|e| e.key().bucket() == bucket)
            .map(|e| {
                let handle = e.key().handle_bytes();
                let (lh, lbl) = e.value().leaf_and_labeled_hash(handle);
                PreparedEntry {
                    name: handle.to_vec(),
                    leaf_hash: lh,
                    labeled_hash: lbl,
                }
            })
            .collect()
    });
    if !names_migrated() {
        let prefix = bucket.to_be_bytes();
        let legacy: Vec<PreparedEntry> = with_legacy_names(|t| {
            t.range(prefix.to_vec()..)
                .take_while(|e| e.key().starts_with(&prefix))
                .map(|e| {
                    let handle = &e.key()[4..];
                    let fixed = FixedHandleRecord::from_record(&e.value().into_inner());
                    let (lh, lbl) = fixed.leaf_and_labeled_hash(handle);
                    PreparedEntry {
                        name: handle.to_vec(),
                        leaf_hash: lh,
                        labeled_hash: lbl,
                    }
                })
                .collect()
        });
        if !legacy.is_empty() {
            entries.extend(legacy);
            entries.sort_by(|a, b| a.name.cmp(&b.name));
            entries.dedup_by(|a, b| a.name == b.name);
        }
    }
    PreparedBucket::new(entries)
}

fn bucket_labeled_hashes(bucket: u32) -> Vec<CertHash> {
    if names_migrated() {
        let start = NameKey::bucket_start(bucket);
        return NAMES_V2.with_borrow(|t| {
            t.range(start..)
                .take_while(|e| e.key().bucket() == bucket)
                .map(|e| e.value().leaf_and_labeled_hash(e.key().handle_bytes()).1)
                .collect()
        });
    }
    let start = NameKey::bucket_start(bucket);
    let mut rows: Vec<(Vec<u8>, CertHash)> = NAMES_V2.with_borrow(|t| {
        t.range(start..)
            .take_while(|e| e.key().bucket() == bucket)
            .map(|e| {
                let handle = e.key().handle_bytes();
                (handle.to_vec(), e.value().leaf_and_labeled_hash(handle).1)
            })
            .collect()
    });
    let prefix = bucket.to_be_bytes();
    with_legacy_names(|t| {
        for e in t
            .range(prefix.to_vec()..)
            .take_while(|e| e.key().starts_with(&prefix))
        {
            let handle = &e.key()[4..];
            let fixed = FixedHandleRecord::from_record(&e.value().into_inner());
            rows.push((handle.to_vec(), fixed.leaf_and_labeled_hash(handle).1));
        }
    });
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows.dedup_by(|a, b| a.0 == b.0);
    rows.into_iter().map(|(_, h)| h).collect()
}

pub(crate) fn put_name_and_owner(
    bucket: u32,
    name: &str,
    record: &HandleRecord,
    from: Option<&AccountId>,
) {
    let key = NameKey::new(bucket, name.as_bytes());
    let fixed = FixedHandleRecord::from_record(record);
    NAMES_V2.with_borrow_mut(|t| {
        t.insert(key, fixed);
    });
    OWNERS_V2.with_borrow_mut(|t| {
        if let Some(prev) = from {
            t.remove(&OwnerKey::new(prev, name.as_bytes()));
        }
        t.insert(OwnerKey::new(&record.owner_account, name.as_bytes()));
    });
    let (remove_legacy_name, remove_legacy_owner) =
        with_cfg(|c| (!c.migration.names_done, !c.migration.legacy_owners_done));
    if remove_legacy_name {
        with_legacy_names_mut(|t| {
            t.remove(&key.as_slice().to_vec());
        });
        if remove_legacy_owner && let Some(prev) = from {
            with_legacy_owners_mut(|t| {
                t.remove(&[prev.as_slice(), name.as_bytes()].concat());
            });
        }
    }
}

pub(crate) fn list_account_handles(
    account_id: &AccountId,
    after: Option<&str>,
    take: usize,
) -> Result<Vec<HandleRecord>> {
    let (migrated, from_schema) = with_cfg(|c| (c.migration.names_done, c.migration.from_schema));
    if !migrated && from_schema == 10 {
        return Err(Error::Unavailable(
            "owner index migration in progress".into(),
        ));
    }
    let start_v2 = match after {
        Some(name) => Bound::Excluded(OwnerKey::new(account_id, name.as_bytes())),
        None => Bound::Included(OwnerKey::prefix(account_id)),
    };
    if migrated {
        return OWNERS_V2.with_borrow(|t| {
            t.range((start_v2, Bound::Unbounded))
                .take_while(|key| key.account_bytes() == account_id.as_slice())
                .take(take)
                .map(|key| {
                    let name = std::str::from_utf8(key.handle_bytes())
                        .map_err(|_| Error::IntegrityFailed)?;
                    record(name).ok_or(Error::IntegrityFailed)
                })
                .collect()
        });
    }
    // Dual-read union during schema 11 -> 12 background migration.
    let mut names = BTreeSet::new();
    OWNERS_V2.with_borrow(|t| {
        for key in t
            .range((start_v2, Bound::Unbounded))
            .take_while(|key| key.account_bytes() == account_id.as_slice())
            .take(take)
        {
            if let Ok(name) = std::str::from_utf8(key.handle_bytes()) {
                names.insert(name.to_string());
            }
        }
    });
    let prefix = account_id.as_slice().to_vec();
    let start_legacy = match after {
        Some(name) => Bound::Excluded([account_id.as_slice(), name.as_bytes()].concat()),
        None => Bound::Included(prefix.clone()),
    };
    with_legacy_owners(|t| {
        for key in t
            .range((start_legacy, Bound::Unbounded))
            .take_while(|key| key.starts_with(&prefix))
            .take(take)
        {
            if let Ok(name) = std::str::from_utf8(&key[12..]) {
                names.insert(name.to_string());
            }
        }
    });
    names
        .into_iter()
        .take(take)
        .map(|name| record(&name).ok_or(Error::IntegrityFailed))
        .collect()
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn combined_root_hash() -> CertHash {
    let names_root = TREE.with_borrow(NameTree::raw_root_hash);
    with_cached(|cached| match names_root {
        None => cached.config_labeled_hash,
        Some(root) => fork_hash(&root, &cached.config_labeled_hash),
    })
}

/// Publish the certified root: `labeled("config", leaf(config_cbor))` when the
/// name tree is empty, otherwise `fork(names_tree, labeled("config", leaf(config_cbor)))`.
pub(crate) fn publish_root() {
    #[cfg(target_arch = "wasm32")]
    ic_cdk::api::certified_data_set(combined_root_hash());
}

/// Wrap a raw `NameTree` witness under the combined top-level root without changing
/// any `[0]`/`[1]` bucket lookup path (both empty and non-empty trees remain valid).
pub(crate) fn wrap_handle_witness(
    names_empty: bool,
    raw: HashTree,
    cached: &CachedConfig,
) -> HashTree {
    if names_empty {
        labeled(CONFIG_CERT_LABEL, pruned(cached.config_leaf_hash))
    } else {
        fork(raw, pruned(cached.config_labeled_hash))
    }
}

/// Witness proving `labeled("config", leaf(config_cbor))` under `combined_root_hash()`.
pub(crate) fn config_witness(cached: &CachedConfig) -> HashTree {
    let leaf_node = labeled(CONFIG_CERT_LABEL, leaf(cached.config_cbor.clone()));
    match TREE.with_borrow(NameTree::raw_root_hash) {
        None => leaf_node,
        Some(names_root) => fork(pruned(names_root), leaf_node),
    }
}

/// Rehash `bucket` and publish the new combined certification root.
pub(crate) fn certify_bucket(bucket: u32) {
    let hashes = bucket_labeled_hashes(bucket);
    TREE.with_borrow_mut(|t| t.update_hashes(bucket, &hashes));
    publish_root();
}

pub(crate) fn append_event(hot_state: &mut HotState, event: &HandleEvent) {
    let packed = CompactEvent::from_event(event);
    EVENTS_V2.with_borrow_mut(|t| {
        t.insert(event.sequence, packed);
    });
    hot_state.events_len = event.sequence + 1;
}

pub(crate) fn get_event(sequence: u64) -> Option<HandleEvent> {
    let h = hot();
    if sequence < h.events_floor || sequence >= h.events_len {
        return None;
    }
    let legacy_end = with_cfg(|c| c.legacy_events_end);
    if sequence < legacy_end {
        return get_legacy_event(sequence);
    }
    let snapshot_id = with_cached(CachedConfig::snapshot_id);
    EVENTS_V2.with_borrow(|t| {
        t.get(&sequence)
            .map(|packed| packed.into_event(sequence, snapshot_id))
    })
}

pub(crate) fn list_events(start: u64, take: usize) -> Vec<HandleEvent> {
    let h = hot();
    let from = start.max(h.events_floor);
    if from >= h.events_len || take == 0 {
        return Vec::new();
    }
    let end = from.saturating_add(take as u64).min(h.events_len);
    let legacy_end = with_cfg(|c| c.legacy_events_end);
    let mut out = Vec::with_capacity((end - from) as usize);
    let mut seq = from;
    while seq < end && seq < legacy_end {
        if let Some(ev) = get_legacy_event(seq) {
            out.push(ev);
        }
        seq += 1;
    }
    if seq < end {
        let snapshot_id = with_cached(CachedConfig::snapshot_id);
        EVENTS_V2.with_borrow(|t| {
            for entry in t.range(seq..end) {
                out.push(entry.value().into_event(*entry.key(), snapshot_id));
            }
        });
    }
    out
}

pub(crate) fn op(key: &Hash) -> Result<HandleOperation> {
    OPS.with_borrow(|t| {
        t.get(&key.into_array())
            .map(|value| HandleOperation::from_repr(value.0))
            .ok_or(Error::NotFound)
    })
}

pub(crate) fn save_op(key: &Hash, o: &HandleOperation, retire_at: Option<u64>) {
    let mut repr = o.to_repr();
    repr.retire_at = retire_at;
    OPS.with_borrow_mut(|t| t.insert(key.into_array(), Stored(repr)));
    if let Some(at) = retire_at {
        schedule_expiry(at, EXPIRY_KIND_OP, key);
    }
}

pub(crate) fn has_ownership(key: &Hash) -> bool {
    OWNERSHIP.with_borrow(|t| t.contains_key(&key.into_array()))
}

pub(crate) fn ownership_replay(key: &Hash, fingerprint: &Hash) -> Result<Option<HandleRecord>> {
    OWNERSHIP.with_borrow(|t| {
        let Some(receipt) = t.get(&key.into_array()).map(CompactStored::into_inner) else {
            return Ok(None);
        };
        ensure(receipt.digest == *fingerprint, Error::IdempotencyConflict)?;
        Ok(Some(receipt.record))
    })
}

pub(crate) fn save_ownership(key: &Hash, fingerprint: Hash, record: HandleRecord, retire_at: u64) {
    OWNERSHIP.with_borrow_mut(|t| {
        t.insert(
            key.into_array(),
            CompactStored::new(&OwnershipReceipt {
                digest: fingerprint,
                record,
                retire_at: Some(retire_at),
            }),
        )
    });
    schedule_expiry(retire_at, EXPIRY_KIND_OWNERSHIP, key);
}

pub(crate) fn op_key(account_id: &AccountId, op: Hash) -> Hash {
    digest("dmsg/handle-operation/v1", &(account_id, op))
}

/// Remove up to `max_items` expired terminal `OPS` / `OWNERSHIP` entries and
/// up to `max_items` oldest ownership events above `max_retained_events`.
pub(crate) fn prune_expired(
    now: u64,
    max_items: usize,
    max_retained_events: u64,
    within_budget: impl Fn() -> bool,
) -> (u64, u64, u64) {
    let mut pruned_ops = 0u64;
    let mut pruned_ownership = 0u64;
    let mut pruned_events = 0u64;
    with_expiry_if_present((), |set| {
        for _ in 0..max_items {
            if !within_budget() {
                break;
            }
            let Some(key) = set.first() else { break };
            let (retire_at, kind, op_key) = expiry_parts(&key);
            if retire_at > now {
                break;
            }
            set.remove(&key);
            match kind {
                EXPIRY_KIND_OP => OPS.with_borrow_mut(|t| {
                    if let Some(Stored(o)) = t.get(&op_key)
                        && o.retire_at.is_none_or(|at| at == retire_at)
                        && matches!(
                            o.phase,
                            HandlePhase::Committed | HandlePhase::Rejected { .. }
                        )
                    {
                        t.remove(&op_key);
                        pruned_ops += 1;
                    }
                }),
                EXPIRY_KIND_OWNERSHIP => OWNERSHIP.with_borrow_mut(|t| {
                    if t.get(&op_key).is_some_and(|receipt| {
                        receipt
                            .into_inner()
                            .retire_at
                            .is_none_or(|at| at == retire_at)
                    }) {
                        t.remove(&op_key);
                        pruned_ownership += 1;
                    }
                }),
                _ => {}
            }
        }
    });

    let mut h = hot();
    if max_retained_events > 0 && max_items > 0 {
        let target_floor = h.events_len.saturating_sub(max_retained_events);
        if target_floor > h.events_floor {
            let legacy_end = with_cfg(|c| c.legacy_events_end);
            // Legacy log entries are hidden in O(1) by advancing the floor; only
            // v2 entries require individual stable-map removals capped by `max_items`.
            let mut floor = h.events_floor.max(legacy_end.min(target_floor));
            let v2_end = floor + target_floor.saturating_sub(floor).min(max_items as u64);
            if floor < v2_end && within_budget() {
                EVENTS_V2.with_borrow_mut(|t| {
                    while floor < v2_end && within_budget() {
                        t.remove(&floor);
                        floor += 1;
                    }
                });
            }
            pruned_events = floor - h.events_floor;
            h.events_floor = floor;
        }
    }

    if pruned_ops > 0 || pruned_ownership > 0 || pruned_events > 0 {
        h.pruned_ops = h.pruned_ops.saturating_add(pruned_ops);
        h.pruned_ownership = h.pruned_ownership.saturating_add(pruned_ownership);
        h.pruned_events = h.pruned_events.saturating_add(pruned_events);
        save_hot(h);
    }
    (pruned_ops, pruned_ownership, pruned_events)
}

/// Run one instruction-bounded incremental step of schema 10/11 -> 12 migration.
/// Returns `true` when a row was processed or the migration state advanced.
pub(crate) fn step_migration(
    c: &mut Config,
    batch: usize,
    within_budget: impl Fn() -> bool,
) -> bool {
    if batch == 0 || !within_budget() {
        return false;
    }

    // Move one row and both of its indexes in the same budgeted step. Only a
    // drained source allows readers to stop consulting the legacy table.
    if !c.migration.names_done {
        if memory(1).size() == 0 {
            c.migration.names_done = true;
            return true;
        }
        return with_legacy_names_mut(|legacy| {
            let before = legacy.len();
            for _ in 0..batch {
                if !within_budget() {
                    break;
                }
                let Some((raw_key, value)) = legacy.pop_first() else {
                    break;
                };
                let record = value.into_inner();
                let bucket = u32::from_be_bytes(raw_key[..4].try_into().expect("legacy bucket"));
                let handle = record.handle.as_bytes();
                NAMES_V2.with_borrow_mut(|t| {
                    t.insert(
                        NameKey::new(bucket, handle),
                        FixedHandleRecord::from_record(&record),
                    );
                });
                OWNERS_V2.with_borrow_mut(|t| {
                    t.insert(OwnerKey::new(&record.owner_account, handle));
                });
            }
            c.migration.names_done = legacy.is_empty();
            c.migration.names_done || legacy.len() < before
        });
    }
    if !c.migration.legacy_owners_done {
        // Once every name has its v2 owner, reset the obsolete index header
        // and allocator in O(1), regardless of the number of old owners.
        if memory(10).size() != 0 {
            with_legacy_owners_mut(StableBTreeSet::clear);
        }
        c.migration.legacy_owners_done = true;
        return true;
    }
    if hot().pending > 0 && memory(4).size() != 0 {
        let (moved, has_more) = migrate_legacy_locks(batch, &within_budget);
        if moved {
            return true;
        }
        if has_more {
            return false;
        }
    }

    let upgraded_at = c.migration.upgrade_at_ms;
    if !c.migration.ops_done {
        if memory(3).size() == 0 {
            c.migration.ops_done = true;
            return true;
        }
        let previous = c.migration.ops_cursor;
        c.migration.ops_done = OPS.with_borrow(|ops| {
            backfill_expiry(
                ops,
                &mut c.migration.ops_cursor,
                batch,
                within_budget,
                EXPIRY_KIND_OP,
                |Stored(o)| {
                    if o.retire_at.is_some() || o.created_at > upgraded_at {
                        return None;
                    }
                    let ttl = match o.phase {
                        HandlePhase::Committed => c.limits.op_retention_ms,
                        HandlePhase::Rejected { .. } => c.limits.rejected_op_retention_ms,
                        _ => return None,
                    };
                    Some(upgraded_at.saturating_add(ttl))
                },
            )
        });
        return c.migration.ops_done || c.migration.ops_cursor != previous;
    }
    if !c.migration.ownership_done {
        if memory(7).size() == 0 {
            c.migration.ownership_done = true;
            return true;
        }
        let previous = c.migration.ownership_cursor;
        let retire_at = upgraded_at.saturating_add(c.limits.ownership_retention_ms);
        c.migration.ownership_done = OWNERSHIP.with_borrow(|receipts| {
            backfill_expiry(
                receipts,
                &mut c.migration.ownership_cursor,
                batch,
                within_budget,
                EXPIRY_KIND_OWNERSHIP,
                |receipt| {
                    receipt
                        .into_inner()
                        .retire_at
                        .is_none()
                        .then_some(retire_at)
                },
            )
        });
        return c.migration.ownership_done || c.migration.ownership_cursor != previous;
    }
    false
}

// Rewrite pre-upgrade bare ASCII name locks to bucket-prefixed keys so
// `bucket_has_room` avoids linear SHA-256 scans while unresolved charges linger.
fn migrate_legacy_locks(batch: usize, within_budget: impl Fn() -> bool) -> (bool, bool) {
    LOCKS.with_borrow_mut(|locks| {
        let mut moved = false;
        for _ in 0..batch {
            let Some(bare) = locks.keys_range(vec![b'0']..).next() else {
                return (moved, false);
            };
            if !within_budget() {
                return (moved, true);
            }
            let op_key = locks.remove(&bare).expect("bare lock present");
            let name = std::str::from_utf8(&bare).expect("legacy lock name");
            let prefixed = NameKey::new(bucket_of(name), &bare);
            locks.insert(prefixed.as_slice().to_vec(), op_key);
            moved = true;
        }
        (moved, locks.keys_range(vec![b'0']..).next().is_some())
    })
}

// Advance the cursor only after writing the marker. Rows finalized since the
// upgrade already carry their own deadline and marker.
fn backfill_expiry<V: ic_stable_structures::Storable>(
    records: &StableBTreeMap<[u8; 32], V, Memory>,
    cursor: &mut Option<Hash>,
    batch: usize,
    within_budget: impl Fn() -> bool,
    kind: u8,
    deadline: impl Fn(V) -> Option<u64>,
) -> bool {
    let start = cursor.map_or(Bound::Unbounded, |key| Bound::Excluded(key.into_array()));
    for (processed, entry) in records.range((start, Bound::Unbounded)).enumerate() {
        if processed == batch || !within_budget() {
            return false;
        }
        let key = Hash::new(*entry.key());
        if let Some(at) = deadline(entry.value()) {
            schedule_expiry(at, kind, &key);
        }
        *cursor = Some(key);
    }
    *cursor = None;
    true
}

#[cfg(test)]
mod tests;
