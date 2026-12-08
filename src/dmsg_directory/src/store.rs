use crate::blob_store::{
    BlobChain, BlobCounters, BlobStore, CODEC_DEFLATE, decode_document, encode_document,
};
use crate::http::{self, CertMigration, DomainsCert};
use candid::Principal;
use dmsg_protocol::agent;
use dmsg_runtime::storage::{CompactStored, MapExt};
use dmsg_types::{agent::*, *};
use ic_stable_structures::{
    DefaultMemoryImpl, Memory as StableMemory, StableBTreeMap, StableCell, Storable,
    memory_manager::{MemoryId, MemoryManager, VirtualMemory},
    storable::Bound,
};
use serde_bytes::ByteBuf;
use std::borrow::Cow;
use std::cell::RefCell;

// Stable layout:
// - 0: StableCell<Config>
// - 1: legacy schema 6/7 RECORDS StableBTreeMap<Vec<u8>, CompactStored<Record>>
// - 2: legacy HTTP cert map leaves
// - 3: legacy HTTP cert map internal nodes (201 B slots)
// - 4: legacy document cert map leaves
// - 5: legacy document cert map internal nodes (201 B slots)
// - 6: v2 fixed-size metadata INDEX StableBTreeMap<[u8; 12], FixedMeta> (100 B/entry)
// - 7: v2 chunked BLOBS arena (256 B chunks, raw or raw deflate + live counters in slot 0)
// - 8: v2 compact HTTP cert map nodes (85 B slots)
// - 9: v2 compact HTTP cert map leaves (65 B slots, <= 32 B keys)
// - 10: v2 compact document cert map nodes (85 B slots)
// - 11: v2 compact document cert map leaves (48 B slots, <= 15 B keys)
pub(crate) type Memory = VirtualMemory<DefaultMemoryImpl>;

// 256 Wasm pages (16 MiB) per bucket gives fresh canisters a 512 GiB ceiling
// (32,768 buckets), matching IC's 500 GiB canister limit. Existing schema 6/7
// canisters keep loading their persisted 128-page bucket header transparently.
const MEMORY_BUCKET_PAGES: u16 = 256;

pub(crate) const STABLE_SCHEMA: u16 = 8;

const FIXED_META_SIZE: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Config {
    pub(crate) schema: u16,
    pub(crate) init: DirectoryInit,
    pub(crate) limits: DirectoryLimits,
    pub(crate) paused_homes: Vec<Principal>,
    pub(crate) records_migrated: bool,
    pub(crate) http_cert_migration: CertMigration,
    pub(crate) doc_cert_migration: CertMigration,
    pub(crate) doc_backfill_active: bool,
    pub(crate) doc_backfill_cursor: Option<[u8; 12]>,
    pub(crate) http_recertify_active: bool,
    pub(crate) http_recertify_cursor: Option<[u8; 12]>,
}

impl Config {
    pub(crate) fn fresh(init: DirectoryInit) -> Self {
        Self {
            schema: STABLE_SCHEMA,
            init,
            limits: DirectoryLimits::default(),
            paused_homes: Vec::new(),
            records_migrated: true,
            http_cert_migration: CertMigration::Ready,
            doc_cert_migration: CertMigration::Ready,
            doc_backfill_active: false,
            doc_backfill_cursor: None,
            http_recertify_active: false,
            http_recertify_cursor: None,
        }
    }

    pub(crate) fn migration_pending(&self) -> bool {
        !self.records_migrated
            || self.http_cert_migration != CertMigration::Ready
            || self.doc_cert_migration != CertMigration::Ready
            || self.doc_backfill_active
    }

    pub(crate) fn background_pending(&self) -> bool {
        self.migration_pending() || self.http_recertify_active
    }
}

/// Heap-cached view of [`Config`] with precomputed home allocator fingerprints
/// and certified `/.well-known/ic-domains` hashes.
pub(crate) struct CachedConfig {
    pub(crate) config: Config,
    home_fingerprints: Vec<[u8; 5]>,
    pub(crate) domains_cert: DomainsCert,
}

impl CachedConfig {
    fn from_config(config: Config) -> Self {
        let home_fingerprints = config
            .init
            .user_homes
            .iter()
            .copied()
            .map(|home| {
                let digest = agent::account_allocator_digest(
                    &config.init.environment,
                    &config.init.issuer_namespace,
                    home,
                );
                digest[..5].try_into().expect("5-byte fingerprint")
            })
            .collect();
        let domains_cert = http::build_domains_cert(&config.init.custom_domains);
        Self {
            config,
            home_fingerprints,
            domains_cert,
        }
    }

    pub(crate) fn home_index(&self, home: Principal) -> Option<u8> {
        self.config
            .init
            .user_homes
            .iter()
            .position(|h| *h == home)
            .map(|idx| u8::try_from(idx).expect("home index fits u8"))
    }

    pub(crate) fn is_registered_home(&self, home: Principal) -> bool {
        self.config.init.user_homes.contains(&home)
    }

    pub(crate) fn is_home_paused(&self, home: Principal) -> bool {
        self.config.paused_homes.binary_search(&home).is_ok()
    }

    pub(crate) fn is_account_home(&self, home_idx: u8, id: &AccountId) -> bool {
        !id.is_empty() && id.as_slice()[4..9] == self.home_fingerprints[usize::from(home_idx)]
    }
}

/// Legacy schema 6/7 record decoded from `memory(1)` during migration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Record {
    pub(crate) home_user: Principal,
    pub(crate) version: u64,
    pub(crate) updated_at: u64,
    pub(crate) state_digest: Hash,
    pub(crate) document_digest: Hash,
    pub(crate) document: ByteBuf,
}

/// Fixed 100-byte v2 metadata entry stored in `INDEX` (`memory(6)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FixedMeta {
    pub(crate) codec: u8,
    pub(crate) home_idx: u8,
    pub(crate) raw_len: u32,
    pub(crate) stored_len: u32,
    pub(crate) blob: BlobChain,
    pub(crate) version: u64,
    pub(crate) updated_at: u64,
    pub(crate) state_digest: Hash,
    pub(crate) document_digest: Hash,
}

impl Storable for FixedMeta {
    const BOUND: Bound = Bound::Bounded {
        max_size: FIXED_META_SIZE as u32,
        is_fixed_size: true,
    };

    fn to_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Owned(self.into_bytes())
    }

    fn into_bytes(self) -> Vec<u8> {
        let mut out = [0u8; FIXED_META_SIZE];
        out[0] = self.codec;
        out[1] = self.home_idx;
        out[4..8].copy_from_slice(&self.raw_len.to_be_bytes());
        out[8..12].copy_from_slice(&self.stored_len.to_be_bytes());
        out[12..16].copy_from_slice(&self.blob.head.to_be_bytes());
        out[16..20].copy_from_slice(&self.blob.tail.to_be_bytes());
        out[20..28].copy_from_slice(&self.version.to_be_bytes());
        out[28..36].copy_from_slice(&self.updated_at.to_be_bytes());
        out[36..68].copy_from_slice(self.state_digest.as_slice());
        out[68..100].copy_from_slice(self.document_digest.as_slice());
        out.to_vec()
    }

    fn from_bytes(bytes: Cow<'_, [u8]>) -> Self {
        assert_eq!(bytes.len(), FIXED_META_SIZE, "fixed meta length");
        let b = bytes.as_ref();
        Self {
            codec: b[0],
            home_idx: b[1],
            raw_len: u32::from_be_bytes(b[4..8].try_into().expect("raw_len")),
            stored_len: u32::from_be_bytes(b[8..12].try_into().expect("stored_len")),
            blob: BlobChain {
                head: u32::from_be_bytes(b[12..16].try_into().expect("blob_head")),
                tail: u32::from_be_bytes(b[16..20].try_into().expect("blob_tail")),
            },
            version: u64::from_be_bytes(b[20..28].try_into().expect("version")),
            updated_at: u64::from_be_bytes(b[28..36].try_into().expect("updated_at")),
            state_digest: Hash::new(b[36..68].try_into().expect("state_digest")),
            document_digest: Hash::new(b[68..100].try_into().expect("document_digest")),
        }
    }
}

/// Lightweight publication metadata retrieved without loading or inflating the document body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RecordMeta {
    pub(crate) home_user: Principal,
    pub(crate) version: u64,
    pub(crate) updated_at: u64,
    pub(crate) state_digest: Hash,
    pub(crate) document_digest: Hash,
}

pub(crate) fn memory(id: u8) -> Memory {
    MEMORY.with_borrow(|m| m.get(MemoryId::new(id)))
}

thread_local! {
    static MEMORY: RefCell<MemoryManager<DefaultMemoryImpl>> = RefCell::new(
        MemoryManager::init_with_bucket_size(DefaultMemoryImpl::default(), MEMORY_BUCKET_PAGES),
    );
    static STABLE_CONFIG: RefCell<StableCell<CompactStored<Option<Config>>, Memory>> =
        RefCell::new(StableCell::init(memory(0), CompactStored::new(&None)));
    static CONFIG_CACHE: RefCell<Option<CachedConfig>> = const { RefCell::new(None) };
    static LEGACY_RECORDS: RefCell<StableBTreeMap<Vec<u8>, CompactStored<Record>, Memory>> =
        RefCell::new(StableBTreeMap::init(memory(1)));
    static INDEX: RefCell<StableBTreeMap<[u8; 12], FixedMeta, Memory>> =
        RefCell::new(StableBTreeMap::init(memory(6)));
    static BLOBS: RefCell<BlobStore<Memory>> = RefCell::new(BlobStore::new(memory(7)));
}

pub(crate) fn load_stable_config() -> Config {
    STABLE_CONFIG.with_borrow(|t| t.get().value().expect("initialized"))
}

pub(crate) fn refresh_cache(config: Config) {
    CONFIG_CACHE.with_borrow_mut(|slot| {
        *slot = Some(CachedConfig::from_config(config));
    });
}

pub(crate) fn with_config<R>(f: impl FnOnce(&CachedConfig) -> R) -> R {
    CONFIG_CACHE.with_borrow_mut(|slot| {
        if slot.is_none() {
            *slot = Some(CachedConfig::from_config(load_stable_config()));
        }
        f(slot.as_ref().expect("cached config"))
    })
}

pub(crate) fn config() -> Config {
    with_config(|cached| cached.config.clone())
}

pub(crate) fn save_config(c: &Config) {
    STABLE_CONFIG.with_borrow_mut(|t| t.set(CompactStored::some(c)));
    refresh_cache(c.clone());
}

fn account_key(id: &AccountId) -> [u8; 12] {
    id.as_slice().try_into().expect("12-byte account id")
}

/// Read publication metadata without touching the blob arena on v2 records.
pub(crate) fn load_meta(
    id: &AccountId,
    homes: &[Principal],
    records_migrated: bool,
) -> Option<RecordMeta> {
    let key = account_key(id);
    if let Some(meta) = INDEX.with_borrow(|t| t.get(&key)) {
        return Some(RecordMeta {
            home_user: homes[usize::from(meta.home_idx)],
            version: meta.version,
            updated_at: meta.updated_at,
            state_digest: meta.state_digest,
            document_digest: meta.document_digest,
        });
    }
    if records_migrated {
        return None;
    }
    LEGACY_RECORDS.with_borrow(|t| {
        t.load(id.as_slice()).map(|record| RecordMeta {
            home_user: record.home_user,
            version: record.version,
            updated_at: record.updated_at,
            state_digest: record.state_digest,
            document_digest: record.document_digest,
        })
    })
}

/// Read only the 32-byte `document_digest` without inflating the document body.
pub(crate) fn load_document_digest(id: &AccountId, records_migrated: bool) -> Option<Hash> {
    let key = account_key(id);
    if let Some(meta) = INDEX.with_borrow(|t| t.get(&key)) {
        return Some(meta.document_digest);
    }
    if records_migrated {
        return None;
    }
    LEGACY_RECORDS.with_borrow(|t| t.load(id.as_slice()).map(|record| record.document_digest))
}

/// Read and decode the exact published JSON document bytes and its SHA-256 digest.
pub(crate) fn load_document(id: &AccountId, records_migrated: bool) -> Option<(Vec<u8>, Hash)> {
    let key = account_key(id);
    if let Some(meta) = INDEX.with_borrow(|t| t.get(&key)) {
        let stored = BLOBS.with_borrow(|b| b.read(meta.blob.head, meta.stored_len as usize));
        let raw = decode_document(meta.codec, stored, meta.raw_len as usize);
        return Some((raw, meta.document_digest));
    }
    if records_migrated {
        return None;
    }
    LEGACY_RECORDS.with_borrow(|t| {
        t.load(id.as_slice())
            .map(|record| (record.document.into_vec(), record.document_digest))
    })
}

pub(crate) fn legacy_record_count(records_migrated: bool) -> u64 {
    if records_migrated {
        0
    } else {
        LEGACY_RECORDS.with_borrow(StableBTreeMap::len)
    }
}

pub(crate) fn count(records_migrated: bool) -> u64 {
    INDEX.with_borrow(StableBTreeMap::len) + legacy_record_count(records_migrated)
}

pub(crate) fn blob_counters() -> BlobCounters {
    BLOBS.with_borrow(BlobStore::counters)
}

pub(crate) fn v2_record_pages() -> u64 {
    memory(6).size() + BLOBS.with_borrow(BlobStore::pages)
}

fn write_v2_record(
    key: [u8; 12],
    home_idx: u8,
    version: u64,
    updated_at: u64,
    state_digest: Hash,
    document_digest: Hash,
    document: &[u8],
) {
    let (codec, encoded) = encode_document(document);
    let old = INDEX.with_borrow(|t| t.get(&key)).map(|prev| {
        (
            prev.blob,
            prev.stored_len as usize,
            prev.raw_len as usize,
            prev.codec == CODEC_DEFLATE,
        )
    });
    let blob = BLOBS.with_borrow_mut(|b| {
        b.replace(
            encoded.as_ref(),
            document.len(),
            codec == CODEC_DEFLATE,
            old,
        )
    });
    let meta = FixedMeta {
        codec,
        home_idx,
        raw_len: u32::try_from(document.len()).expect("document length fits u32"),
        stored_len: u32::try_from(encoded.len()).expect("stored length fits u32"),
        blob,
        version,
        updated_at,
        state_digest,
        document_digest,
    };
    INDEX.with_borrow_mut(|t| {
        t.insert(key, meta);
    });
}

/// Persist a publication in the v2 index/blob arena, remove any stale legacy
/// schema 6/7 entry so `INDEX` and `LEGACY_RECORDS` stay strictly disjoint,
/// and update both certification trees in the same message.
#[allow(clippy::too_many_arguments)]
pub(crate) fn save(
    id: &AccountId,
    home_idx: u8,
    version: u64,
    updated_at: u64,
    state_digest: Hash,
    document_digest: Hash,
    document: &[u8],
    records_migrated: bool,
) {
    let key = account_key(id);
    write_v2_record(
        key,
        home_idx,
        version,
        updated_at,
        state_digest,
        document_digest,
        document,
    );
    if !records_migrated {
        LEGACY_RECORDS.with_borrow_mut(|t| t.delete(id.as_slice()));
    }
    http::certify_document(id, document_digest, document);
}

fn backfill_schema6_from<M: StableMemory>(
    records: &StableBTreeMap<Vec<u8>, CompactStored<Record>, M>,
    mut cursor: Option<[u8; 12]>,
    max_records: usize,
    within_budget: impl Fn() -> bool,
    mut certify: impl FnMut(&[u8], &[u8]),
) -> (Option<[u8; 12]>, bool) {
    use std::ops::Bound::{Excluded, Unbounded};
    let start = cursor.map_or(Unbounded, |key| Excluded(key.to_vec()));
    for (processed, entry) in records.range((start, Unbounded)).enumerate() {
        if processed == max_records || (processed > 0 && !within_budget()) {
            return (cursor, false);
        }
        let record = entry.value().into_inner();
        assert_eq!(
            dmsg_protocol::sha256(&record.document),
            record.document_digest,
            "stored principal document digest",
        );
        let key = entry.key().as_slice();
        certify(key, &record.document);
        cursor = Some(key.try_into().expect("12-byte legacy key"));
    }
    (None, true)
}

/// One-time incremental schema 6 -> 8 backfill: read legacy records after `cursor`,
/// verify each SHA-256 against `document_digest`, and populate the compact
/// `DOCUMENTS` certification tree directly without allocating legacy `memory(4..=5)`.
/// Returns `(next_cursor, finished)`.
pub(crate) fn step_schema6_doc_backfill(
    cursor: Option<[u8; 12]>,
    max_records: usize,
    within_budget: impl Fn() -> bool,
) -> (Option<[u8; 12]>, bool) {
    LEGACY_RECORDS.with_borrow(|records| {
        backfill_schema6_from(
            records,
            cursor,
            max_records,
            within_budget,
            http::certify_document_body,
        )
    })
}

/// Move up to `max_records` legacy schema 6/7 entries from `memory(1)` into
/// the fixed-size `INDEX` (`memory(6)`) and compressed `BLOBS` arena (`memory(7)`).
/// Returns `true` once `LEGACY_RECORDS` is empty and cleared.
pub(crate) fn step_record_migration(
    homes: &[Principal],
    max_records: usize,
    within_budget: impl Fn() -> bool,
) -> bool {
    let mut processed = 0usize;
    while processed < max_records {
        if processed > 0 && !within_budget() {
            return false;
        }
        let next = LEGACY_RECORDS
            .with_borrow_mut(|records| records.pop_first().map(|(k, v)| (k, v.into_inner())));
        let Some((raw_key, record)) = next else {
            LEGACY_RECORDS.with_borrow_mut(StableBTreeMap::clear_new);
            return true;
        };
        let key: [u8; 12] = raw_key.try_into().expect("12-byte legacy account key");
        let home_idx = homes
            .iter()
            .position(|h| *h == record.home_user)
            .map(|idx| u8::try_from(idx).expect("home index fits u8"))
            .expect("legacy record home_user is listed");
        if !INDEX.with_borrow(|t| t.contains_key(&key)) {
            write_v2_record(
                key,
                home_idx,
                record.version,
                record.updated_at,
                record.state_digest,
                record.document_digest,
                &record.document,
            );
        }
        processed += 1;
    }
    let empty = LEGACY_RECORDS.with_borrow(StableBTreeMap::is_empty);
    if empty {
        LEGACY_RECORDS.with_borrow_mut(StableBTreeMap::clear_new);
    }
    empty
}

/// Incrementally recertify HTTP document response hashes across `INDEX`
/// without reading or decompressing `BLOBS`. Returns `(next_cursor, finished)`.
pub(crate) fn step_http_recertify(
    mut cursor: Option<[u8; 12]>,
    max_records: usize,
    within_budget: impl Fn() -> bool,
) -> (Option<[u8; 12]>, bool) {
    use std::ops::Bound::{Excluded, Unbounded};
    let start = cursor.map_or(Unbounded, Excluded);
    let mut changed = false;
    let progress = INDEX.with_borrow(|index| {
        for (processed, entry) in index.range((start, Unbounded)).enumerate() {
            if processed == max_records || (processed > 0 && !within_budget()) {
                return (cursor, false);
            }
            let key = *entry.key();
            changed |=
                http::recertify_document_http(&AccountId(key), entry.value().document_digest);
            cursor = Some(key);
        }
        (None, true)
    });
    if changed {
        http::publish();
    }
    progress
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_meta_roundtrip_is_exact_100_bytes() {
        let meta = FixedMeta {
            codec: CODEC_DEFLATE,
            home_idx: 17,
            raw_len: 42_000,
            stored_len: 9_123,
            blob: BlobChain {
                head: 777,
                tail: 800,
            },
            version: 9,
            updated_at: 1_790_000_000_123,
            state_digest: Hash::new([3; 32]),
            document_digest: Hash::new([8; 32]),
        };
        let bytes = meta.to_bytes();
        assert_eq!(bytes.len(), FIXED_META_SIZE);
        assert_eq!(FixedMeta::from_bytes(bytes), meta);
    }

    #[test]
    fn schema6_backfill_checks_budget_before_decoding_the_next_body() {
        let first = [1; 12];
        let mem = ic_stable_structures::VectorMemory::default();
        let mut raw_records = StableBTreeMap::init(mem.clone());
        raw_records.insert(
            first.to_vec(),
            dmsg_runtime::storage::compact_bytes(&Record {
                home_user: Principal::from_slice(&[1]),
                version: 1,
                updated_at: 1,
                state_digest: Hash::new([0; 32]),
                document_digest: dmsg_protocol::sha256(b"{}"),
                document: b"{}".to_vec().into(),
            }),
        );
        // An invalid CBOR sentinel makes an eager read beyond the budget observable.
        raw_records.insert(vec![2; 12], vec![0xff]);
        drop(raw_records);

        let typed_records: StableBTreeMap<Vec<u8>, CompactStored<Record>, _> =
            StableBTreeMap::init(mem);
        let mut certified = Vec::new();
        assert_eq!(
            backfill_schema6_from(
                &typed_records,
                None,
                512,
                || false,
                |key, body| certified.push((key.to_vec(), body.to_vec())),
            ),
            (Some(first), false)
        );
        assert_eq!(certified, vec![(first.to_vec(), b"{}".to_vec())]);
    }
}
