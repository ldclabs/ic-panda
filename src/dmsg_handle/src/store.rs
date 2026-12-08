use crate::stable_codec::{
    CompactEvent, EXPIRY_KEY_BYTES, EXPIRY_KIND_OP, EXPIRY_KIND_OWNERSHIP, FixedHandleRecord,
    HotState, NameKey, OwnerKey, expiry_key, expiry_parts, handle_bucket_fast,
};
use candid::Principal;
use dmsg_protocol::{agent::account_allocator_digest, canonical, digest};
use dmsg_runtime::name_tree::{NameTree, PreparedBucket, PreparedEntry};
use dmsg_runtime::storage::{CompactStored, MapExt};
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
        StableBTreeMap<[u8; 32], CompactStored<HandleOperation>, Memory>,
    > = RefCell::new(StableBTreeMap::init(memory(3)));
    // Name -> operation key of the Charging/ChargeUnknown registration holding it.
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

fn with_expiry_if_present<R>(default: R, f: impl FnOnce(&ExpirySet) -> R) -> R {
    EXPIRY.with_borrow_mut(|slot| {
        if slot.is_none() {
            if memory(14).size() == 0 {
                return default;
            }
            *slot = Some(StableBTreeSet::init(memory(14)));
        }
        f(slot.as_ref().expect("expiry initialized"))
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

pub(crate) fn legacy_names_len() -> u64 {
    if names_migrated() || memory(1).size() == 0 {
        return 0;
    }
    with_legacy_names(StableBTreeMap::len)
}

pub(crate) fn active_names_len() -> u64 {
    NAMES_V2.with_borrow(StableBTreeMap::len) + legacy_names_len()
}

pub(crate) fn owners_len() -> u64 {
    let v2 = OWNERS_V2.with_borrow(StableBTreeSet::len);
    let legacy = with_cfg(|c| !c.migration.legacy_owners_done && memory(10).size() > 0);
    if legacy {
        v2 + with_legacy_owners(StableBTreeSet::len)
    } else {
        v2
    }
}

pub(crate) fn expiry_len() -> u64 {
    with_expiry_if_present(0, StableBTreeSet::len)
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

pub(crate) fn bucket_count(bucket: u32) -> u32 {
    let start = NameKey::bucket_start(bucket);
    let mut count = NAMES_V2.with_borrow(|t| {
        t.range(start..)
            .take_while(|e| e.key().bucket() == bucket)
            .count()
    });
    if !names_migrated() {
        let prefix = bucket.to_be_bytes();
        count += with_legacy_names(|t| {
            t.range(prefix.to_vec()..)
                .take_while(|e| e.key().starts_with(&prefix))
                .count()
        });
    }
    u32::try_from(count).unwrap_or(u32::MAX)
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
    }
    if remove_legacy_owner {
        with_legacy_owners_mut(|t| {
            if let Some(prev) = from {
                t.remove(&[prev.as_slice(), name.as_bytes()].concat());
            }
            t.remove(&[record.owner_account.as_slice(), name.as_bytes()].concat());
        });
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
            .map(CompactStored::into_inner)
            .ok_or(Error::NotFound)
    })
}

pub(crate) fn save_op(key: &Hash, o: &HandleOperation) {
    OPS.with_borrow_mut(|t| t.insert(key.into_array(), CompactStored::new(o)));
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
    let mut expiry_keys = Vec::new();
    if max_items > 0 {
        with_expiry_if_present((), |set| {
            for key in set.iter() {
                if expiry_keys.len() >= max_items || !within_budget() {
                    break;
                }
                let (retire_at, _, _) = expiry_parts(&key);
                if retire_at > now {
                    break;
                }
                expiry_keys.push(key);
            }
        });
    }
    if !expiry_keys.is_empty() {
        with_expiry_mut(|set| {
            for key in expiry_keys {
                set.remove(&key);
                let (_, kind, op_key) = expiry_parts(&key);
                match kind {
                    EXPIRY_KIND_OP => {
                        let removable = OPS.with_borrow(|t| {
                            t.get(&op_key).is_some_and(|v| {
                                matches!(
                                    v.into_inner().phase,
                                    HandlePhase::Committed | HandlePhase::Rejected { .. }
                                )
                            })
                        });
                        if removable {
                            OPS.with_borrow_mut(|t| {
                                t.remove(&op_key);
                            });
                            pruned_ops += 1;
                        }
                    }
                    EXPIRY_KIND_OWNERSHIP => {
                        let removed = OWNERSHIP.with_borrow_mut(|t| t.remove(&op_key).is_some());
                        if removed {
                            pruned_ownership += 1;
                        }
                    }
                    _ => {}
                }
            }
        });
    }

    let mut h = hot();
    if max_retained_events > 0 && max_items > 0 {
        let excess = h
            .events_len
            .saturating_sub(h.events_floor)
            .saturating_sub(max_retained_events);
        let to_drop = excess.min(max_items as u64);
        if to_drop > 0 {
            let legacy_end = with_cfg(|c| c.legacy_events_end);
            let mut floor = h.events_floor;
            let limit_end = floor + to_drop;
            while floor < limit_end && floor < legacy_end && within_budget() {
                floor += 1;
                pruned_events += 1;
            }
            if floor < limit_end && within_budget() {
                EVENTS_V2.with_borrow_mut(|t| {
                    while floor < limit_end && within_budget() {
                        t.remove(&floor);
                        floor += 1;
                        pruned_events += 1;
                    }
                });
            }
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
/// Returns `true` when `c.migration` changed and should be persisted.
pub(crate) fn step_migration(
    c: &mut Config,
    batch: usize,
    within_budget: impl Fn() -> bool,
) -> bool {
    let mut dirty = false;

    // 1. Move legacy `NAMES` (memory 1) into `NAMES_V2` (11) + `OWNERS_V2` (12),
    // keeping `LEGACY_NAMES` and `NAMES_V2` strictly disjoint.
    if !c.migration.names_done && within_budget() {
        if memory(1).size() == 0 {
            c.migration.names_done = true;
            dirty = true;
        } else {
            let mut moved = Vec::with_capacity(batch);
            with_legacy_names(|t| {
                for entry in t.iter() {
                    if moved.len() >= batch || !within_budget() {
                        break;
                    }
                    moved.push((entry.key().clone(), entry.value().into_inner()));
                }
            });
            if moved.is_empty() {
                c.migration.names_done = true;
                dirty = true;
            } else {
                NAMES_V2.with_borrow_mut(|names| {
                    OWNERS_V2.with_borrow_mut(|owners| {
                        with_legacy_names_mut(|legacy| {
                            for (raw_key, record) in moved {
                                let bucket = u32::from_be_bytes([
                                    raw_key[0], raw_key[1], raw_key[2], raw_key[3],
                                ]);
                                let nk = NameKey::new(bucket, record.handle.as_bytes());
                                names.insert(nk, FixedHandleRecord::from_record(&record));
                                owners.insert(OwnerKey::new(
                                    &record.owner_account,
                                    record.handle.as_bytes(),
                                ));
                                legacy.remove(&raw_key);
                            }
                        });
                    });
                });
                if with_legacy_names(StableBTreeMap::is_empty) {
                    c.migration.names_done = true;
                }
                dirty = true;
            }
        }
    }

    // 2. Drain obsolete schema 11 `LEGACY_OWNERS` (memory 10) once `NAMES` finished.
    if c.migration.names_done && !c.migration.legacy_owners_done && within_budget() {
        if memory(10).size() == 0 {
            c.migration.legacy_owners_done = true;
            dirty = true;
        } else {
            let mut keys = Vec::with_capacity(batch);
            with_legacy_owners(|t| {
                for key in t.iter() {
                    if keys.len() >= batch || !within_budget() {
                        break;
                    }
                    keys.push(key);
                }
            });
            if keys.is_empty() {
                c.migration.legacy_owners_done = true;
                dirty = true;
            } else {
                with_legacy_owners_mut(|t| {
                    for key in keys {
                        t.remove(&key);
                    }
                });
                if with_legacy_owners(StableBTreeSet::is_empty) {
                    c.migration.legacy_owners_done = true;
                }
                dirty = true;
            }
        }
    }

    // 3. Index pre-upgrade terminal `OPS` entries into `EXPIRY`.
    if !c.migration.ops_done && within_budget() {
        let start = match c.migration.ops_cursor {
            Some(last) => Bound::Excluded(last.into_array()),
            None => Bound::Unbounded,
        };
        let mut last_seen = None;
        let mut to_index = Vec::new();
        let mut scanned = 0usize;
        OPS.with_borrow(|t| {
            for entry in t.range((start, Bound::Unbounded)) {
                if scanned >= batch || !within_budget() {
                    break;
                }
                let key = *entry.key();
                let o = entry.value().into_inner();
                scanned += 1;
                last_seen = Some(key);
                if o.created_at <= c.migration.upgrade_at_ms {
                    let retention = match o.phase {
                        HandlePhase::Committed => Some(c.limits.op_retention_ms),
                        HandlePhase::Rejected { .. } => Some(c.limits.rejected_op_retention_ms),
                        HandlePhase::Charging | HandlePhase::ChargeUnknown => None,
                    };
                    if let Some(retention) = retention {
                        let retire_at = c.migration.upgrade_at_ms.saturating_add(retention);
                        to_index.push(expiry_key(retire_at, EXPIRY_KIND_OP, &key));
                    }
                }
            }
        });
        if !to_index.is_empty() {
            with_expiry_mut(|set| {
                for key in to_index {
                    set.insert(key);
                }
            });
        }
        if scanned == 0 {
            c.migration.ops_done = true;
            c.migration.ops_cursor = None;
            dirty = true;
        } else {
            c.migration.ops_cursor = last_seen.map(Hash::new);
            if scanned < batch && within_budget() {
                c.migration.ops_done = true;
                c.migration.ops_cursor = None;
            }
            dirty = true;
        }
    }

    // 4. Index existing `OWNERSHIP` replay receipts into `EXPIRY`.
    if !c.migration.ownership_done && within_budget() {
        let start = match c.migration.ownership_cursor {
            Some(last) => Bound::Excluded(last.into_array()),
            None => Bound::Unbounded,
        };
        let mut last_seen = None;
        let mut to_index = Vec::new();
        let mut scanned = 0usize;
        let retire_at = c
            .migration
            .upgrade_at_ms
            .saturating_add(c.limits.ownership_retention_ms);
        OWNERSHIP.with_borrow(|t| {
            for entry in t.range((start, Bound::Unbounded)) {
                if scanned >= batch || !within_budget() {
                    break;
                }
                let key = *entry.key();
                scanned += 1;
                last_seen = Some(key);
                to_index.push(expiry_key(retire_at, EXPIRY_KIND_OWNERSHIP, &key));
            }
        });
        if !to_index.is_empty() {
            with_expiry_mut(|set| {
                for key in to_index {
                    set.insert(key);
                }
            });
        }
        if scanned == 0 {
            c.migration.ownership_done = true;
            c.migration.ownership_cursor = None;
            dirty = true;
        } else {
            c.migration.ownership_cursor = last_seen.map(Hash::new);
            if scanned < batch && within_budget() {
                c.migration.ownership_done = true;
                c.migration.ownership_cursor = None;
            }
            dirty = true;
        }
    }

    dirty
}
