//! Certification tree for a large name map, with node hashes in stable memory.
//!
//! Names fall into `2^HANDLE_BUCKET_BITS` buckets by `handle_bucket`. The bucket
//! bits form a binary label trie: a node is `Empty` when no name lies below it,
//! otherwise `fork(labeled([0], left), labeled([1], right))`. A bucket holds its
//! names as a balanced fork tree of `labeled(name, leaf(value))` in byte order.
//! Every node hash sits in a dense stable array, so an upgrade restores the root
//! without visiting names, and a write rehashes one bucket and one path.
use dmsg_protocol::HANDLE_BUCKET_BITS;
use ic_certification::hash_tree::{fork_hash, labeled_hash, leaf_hash};
use ic_certification::{Hash, HashTree, empty, fork, labeled, leaf, pruned};
use ic_stable_structures::Memory;
use std::cell::RefCell;
use std::sync::LazyLock;

const BITS: u32 = HANDLE_BUCKET_BITS;
// Heap-ordered node indices 1..2^(BITS + 1); bucket b is node 2^BITS + b.
const PAGES: u64 = (2u64 << BITS) * 32 / 65_536;
// Cache depths 0..=10 (indices 0..2048, exactly one 64 KiB Wasm page) in heap
// so queries and writes load the upper half of every path without syscalls.
const TOP_NODES: usize = 1 << 11;
const TOP_BYTES: usize = TOP_NODES * 32;

static EMPTY_HASH: LazyLock<Hash> = LazyLock::new(|| empty().digest());
static EMPTY_LABEL_0: LazyLock<Hash> = LazyLock::new(|| labeled_hash(&[0], &EMPTY_HASH));
static EMPTY_LABEL_1: LazyLock<Hash> = LazyLock::new(|| labeled_hash(&[1], &EMPTY_HASH));

/// A bucket's names in byte order, each with the value bytes it certifies.
pub type Bucket = [(Vec<u8>, Vec<u8>)];

/// Pre-hashed canonical entry inside a certification bucket.
#[derive(Clone, Debug)]
pub struct PreparedEntry {
    pub name: Vec<u8>,
    pub leaf_hash: Hash,
    pub labeled_hash: Hash,
}

/// Precomputed balanced-fork internal hashes for one non-empty bucket.
///
/// Building this once costs `k - 1` `fork_hash` calls; generating each witness
/// in the same bucket then visits only `O(log k)` nodes with zero SHA-256 calls.
#[derive(Clone, Debug)]
pub struct PreparedBucket {
    entries: Vec<PreparedEntry>,
    /// Pre-order internal fork nodes: `(hash, right_child_node_index)`.
    /// The left child of `id` is always `id + 1` when `mid - lo >= 2`.
    nodes: Vec<(Hash, u32)>,
}

impl PreparedBucket {
    /// Precompute balanced-fork hashes for `entries` sorted strictly by `name`.
    pub fn new(entries: Vec<PreparedEntry>) -> Self {
        let mut nodes = Vec::with_capacity(entries.len().saturating_sub(1));
        if entries.len() >= 2 {
            build_prepared(&entries, 0, entries.len(), &mut nodes);
        }
        Self { entries, nodes }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn binary_search(&self, name: &[u8]) -> Result<usize, usize> {
        self.entries
            .binary_search_by(|entry| entry.name.as_slice().cmp(name))
    }

    pub fn root_hash(&self) -> Option<Hash> {
        match self.entries.len() {
            0 => None,
            1 => Some(self.entries[0].labeled_hash),
            _ => Some(self.nodes[0].0),
        }
    }

    fn witness_present(&self, index: usize, value: Vec<u8>) -> HashTree {
        debug_assert!(index < self.entries.len());
        self.build_witness(0, self.entries.len(), 0, index, index + 1, Some(value))
    }

    fn witness_absent(&self, insert_at: usize) -> HashTree {
        if self.entries.is_empty() {
            return empty();
        }
        let show_lo = insert_at.saturating_sub(1);
        let show_hi = (insert_at + 1).min(self.entries.len());
        self.build_witness(0, self.entries.len(), 0, show_lo, show_hi, None)
    }

    fn build_witness(
        &self,
        lo: usize,
        hi: usize,
        node_id: u32,
        show_lo: usize,
        show_hi: usize,
        present_value: Option<Vec<u8>>,
    ) -> HashTree {
        match hi - lo {
            0 => empty(),
            1 => {
                let entry = &self.entries[lo];
                if lo >= show_lo && lo < show_hi {
                    if let Some(value) = present_value {
                        labeled(entry.name.clone(), leaf(value))
                    } else {
                        labeled(entry.name.clone(), pruned(entry.leaf_hash))
                    }
                } else {
                    pruned(entry.labeled_hash)
                }
            }
            n => {
                let (hash, right_id) = self.nodes[node_id as usize];
                if hi <= show_lo || lo >= show_hi {
                    return pruned(hash);
                }
                let mid = lo + n / 2;
                let (left_val, right_val) = match present_value {
                    Some(v) if show_lo < mid => (Some(v), None),
                    Some(v) => (None, Some(v)),
                    None => (None, None),
                };
                let left = self.build_witness(lo, mid, node_id + 1, show_lo, show_hi, left_val);
                let right = self.build_witness(mid, hi, right_id, show_lo, show_hi, right_val);
                fork(left, right)
            }
        }
    }
}

fn build_prepared(
    entries: &[PreparedEntry],
    lo: usize,
    hi: usize,
    nodes: &mut Vec<(Hash, u32)>,
) -> Hash {
    match hi - lo {
        1 => entries[lo].labeled_hash,
        n => {
            let id = nodes.len();
            nodes.push(([0; 32], 0));
            let mid = lo + n / 2;
            let left = build_prepared(entries, lo, mid, nodes);
            let right_id = nodes.len() as u32;
            let right = build_prepared(entries, mid, hi, nodes);
            let hash = fork_hash(&left, &right);
            nodes[id] = (hash, right_id);
            hash
        }
    }
}

/// Fold sorted leaf `labeled_hash` values into their balanced-fork root without allocating.
fn fold_labeled_hashes(hashes: &[Hash]) -> Hash {
    match hashes.len() {
        1 => hashes[0],
        n => {
            let mid = n / 2;
            fork_hash(
                &fold_labeled_hashes(&hashes[..mid]),
                &fold_labeled_hashes(&hashes[mid..]),
            )
        }
    }
}

/// Canonical empty hash-tree digest.
pub fn empty_tree_hash() -> Hash {
    *EMPTY_HASH
}

fn branch_hash_opt(left: Option<Hash>, right: Option<Hash>) -> Option<Hash> {
    match (left, right) {
        (None, None) => None,
        (Some(l), None) => Some(fork_hash(&labeled_hash(&[0], &l), &EMPTY_LABEL_1)),
        (None, Some(r)) => Some(fork_hash(&EMPTY_LABEL_0, &labeled_hash(&[1], &r))),
        (Some(l), Some(r)) => Some(fork_hash(&labeled_hash(&[0], &l), &labeled_hash(&[1], &r))),
    }
}

fn sibling_labeled_hash(sibling_bit: u8, sibling: Option<Hash>) -> Hash {
    match sibling {
        Some(h) => labeled_hash(&[sibling_bit], &h),
        None if sibling_bit == 0 => *EMPTY_LABEL_0,
        None => *EMPTY_LABEL_1,
    }
}

pub struct NameTree<M: Memory> {
    nodes: M,
    /// Lazily loaded copy of stable bytes `0..TOP_BYTES` (indices `0..TOP_NODES`).
    top: RefCell<Option<Box<[u8]>>>,
}

impl<M: Memory> NameTree<M> {
    pub fn new(nodes: M) -> Self {
        Self {
            nodes,
            top: RefCell::new(None),
        }
    }

    fn ensure_top_loaded(&self) -> bool {
        if self.top.borrow().is_some() {
            return true;
        }
        if self.nodes.size() == 0 {
            return false;
        }
        debug_assert!(self.nodes.size() * 65_536 >= TOP_BYTES as u64);
        let mut buf = vec![0u8; TOP_BYTES].into_boxed_slice();
        self.nodes.read(0, &mut buf);
        *self.top.borrow_mut() = Some(buf);
        true
    }

    // None is an Empty subtree, stored as zero bytes.
    fn get(&self, index: u64) -> Option<Hash> {
        let idx = index as usize;
        if idx < TOP_NODES {
            if !self.ensure_top_loaded() {
                return None;
            }
            let top = self.top.borrow();
            let slice = top.as_ref().expect("top cache loaded");
            let off = idx * 32;
            let hash: Hash = slice[off..off + 32].try_into().expect("32-byte hash");
            return (hash != [0; 32]).then_some(hash);
        }
        let offset = index * 32;
        if offset + 32 > self.nodes.size() * 65_536 {
            return None;
        }
        let mut hash = [0; 32];
        self.nodes.read(offset, &mut hash);
        (hash != [0; 32]).then_some(hash)
    }

    fn set(&mut self, index: u64, hash: Option<Hash>) {
        let size = self.nodes.size();
        if size < PAGES {
            assert!(self.nodes.grow(PAGES - size) >= 0, "name tree memory");
        }
        let bytes = hash.unwrap_or([0; 32]);
        self.nodes.write(index * 32, &bytes);
        let idx = index as usize;
        if idx < TOP_NODES
            && let Some(buf) = self.top.borrow_mut().as_deref_mut()
        {
            let off = idx * 32;
            buf[off..off + 32].copy_from_slice(&bytes);
        }
    }

    /// The raw root hash, or `None` when the tree contains no names.
    pub fn raw_root_hash(&self) -> Option<Hash> {
        self.get(1)
    }

    /// Whether the tree contains no names.
    pub fn is_empty(&self) -> bool {
        self.get(1).is_none()
    }

    /// Whether `bucket` currently contains no names.
    pub fn bucket_is_empty(&self, bucket: u32) -> bool {
        self.get((1 << BITS) | u64::from(bucket)).is_none()
    }

    pub fn root_hash(&self) -> Hash {
        self.get(1).unwrap_or(*EMPTY_HASH)
    }

    /// Rehash `bucket` from precomputed sorted `labeled_hash` entries, then every
    /// ancestor up to the root, without allocating intermediate `HashTree` nodes.
    pub fn update_hashes(&mut self, bucket: u32, labeled_hashes: &[Hash]) {
        let mut index = (1 << BITS) | u64::from(bucket);
        let mut node = (!labeled_hashes.is_empty()).then(|| fold_labeled_hashes(labeled_hashes));
        self.set(index, node);
        while index > 1 {
            let sibling = self.get(index ^ 1);
            node = if index & 1 == 0 {
                branch_hash_opt(node, sibling)
            } else {
                branch_hash_opt(sibling, node)
            };
            index >>= 1;
            self.set(index, node);
        }
    }

    /// Rehash `bucket` from all of its names, then every node above it.
    pub fn update(&mut self, bucket: u32, names: &Bucket) {
        let hashes: Vec<Hash> = names
            .iter()
            .map(|(name, value)| labeled_hash(name, &leaf_hash(value)))
            .collect();
        self.update_hashes(bucket, &hashes);
    }

    /// Absence witness for any name in an empty bucket without touching the name map.
    pub fn witness_empty_bucket(&self, bucket: u32) -> HashTree {
        let target = (1 << BITS) | u64::from(bucket);
        let mut depth = 0;
        let mut index = 1;
        while self.get(index).is_some() && depth < BITS {
            depth += 1;
            index = target >> (BITS - depth);
        }
        self.wrap_path(index, empty())
    }

    /// Witness for a name in a non-empty bucket using a precomputed [`PreparedBucket`].
    pub fn witness_prepared(
        &self,
        bucket: u32,
        prepared: &PreparedBucket,
        search: Result<(usize, Vec<u8>), usize>,
    ) -> HashTree {
        let target = (1 << BITS) | u64::from(bucket);
        let mut depth = 0;
        let mut index = 1;
        let tree = loop {
            if self.get(index).is_none() {
                break empty();
            }
            if depth == BITS {
                break match search {
                    Ok((i, value)) => prepared.witness_present(i, value),
                    Err(i) => prepared.witness_absent(i),
                };
            }
            depth += 1;
            index = target >> (BITS - depth);
        };
        self.wrap_path(index, tree)
    }

    /// Witness for `name`, given all names of its bucket: the leaf when present,
    /// otherwise the neighbouring labels or the Empty subtree that proves absence.
    pub fn witness(&self, bucket: u32, names: &Bucket, name: &[u8]) -> HashTree {
        if names.is_empty() || self.bucket_is_empty(bucket) {
            return self.witness_empty_bucket(bucket);
        }
        let entries = names
            .iter()
            .map(|(n, v)| {
                let lh = leaf_hash(v);
                PreparedEntry {
                    name: n.clone(),
                    leaf_hash: lh,
                    labeled_hash: labeled_hash(n, &lh),
                }
            })
            .collect();
        let prepared = PreparedBucket::new(entries);
        let search = match prepared.binary_search(name) {
            Ok(i) => Ok((i, names[i].1.clone())),
            Err(i) => Err(i),
        };
        self.witness_prepared(bucket, &prepared, search)
    }

    fn wrap_path(&self, mut index: u64, mut tree: HashTree) -> HashTree {
        while index > 1 {
            let bit = (index & 1) as u8;
            let here = labeled(vec![bit], tree);
            let there = pruned(sibling_labeled_hash(bit ^ 1, self.get(index ^ 1)));
            tree = if bit == 0 {
                fork(here, there)
            } else {
                fork(there, here)
            };
            index >>= 1;
        }
        tree
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ic_certification::LookupResult;
    use ic_stable_structures::VectorMemory;
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct Fixture {
        tree: Option<NameTree<VectorMemory>>,
        names: BTreeMap<(u32, Vec<u8>), Vec<u8>>,
    }

    impl Fixture {
        fn tree(&mut self) -> &mut NameTree<VectorMemory> {
            self.tree
                .get_or_insert_with(|| NameTree::new(VectorMemory::default()))
        }

        fn bucket(&self, bucket: u32) -> Vec<(Vec<u8>, Vec<u8>)> {
            let end = (bucket + 1, vec![]);
            self.names
                .range((bucket, vec![])..end)
                .map(|((_, name), value)| (name.clone(), value.clone()))
                .collect()
        }

        fn put(&mut self, bucket: u32, name: &str, value: &[u8]) {
            self.names
                .insert((bucket, name.as_bytes().to_vec()), value.to_vec());
            let names = self.bucket(bucket);
            self.tree().update(bucket, &names);
        }

        // Some(value) when found, None when proven absent.
        fn prove(&mut self, bucket: u32, name: &str) -> Option<Vec<u8>> {
            let names = self.bucket(bucket);
            let tree = self.tree();
            let witness = tree.witness(bucket, &names, name.as_bytes());
            assert_eq!(witness.digest(), tree.root_hash(), "{name}");
            // The witness must survive the CBOR encoding of CertifiedBatch.
            let witness: HashTree = cbor2::from_slice(&cbor2::to_vec(&witness).unwrap()).unwrap();
            let path: Vec<Vec<u8>> = (0..BITS)
                .map(|i| vec![((bucket >> (BITS - 1 - i)) & 1) as u8])
                .chain([name.as_bytes().to_vec()])
                .collect();
            match witness.lookup_path(path) {
                LookupResult::Found(value) => Some(value.to_vec()),
                LookupResult::Absent => None,
                other => panic!("{name}: {other:?}"),
            }
        }
    }

    #[test]
    fn witnesses_prove_values_and_absence_against_the_root() {
        let mut f = Fixture::default();
        // An unused tree is the Empty tree and proves every name absent.
        assert!(f.tree().is_empty());
        assert_eq!(f.tree().root_hash(), empty().digest());
        assert_eq!(f.prove(7, "alice"), None);
        let last = (1 << BITS) - 1;
        for (bucket, name) in [(7, "b"), (7, "d"), (7, "f"), (8, "x"), (last, "z")] {
            f.put(bucket, name, name.as_bytes());
        }
        assert!(!f.tree().is_empty());
        assert!(!f.tree().bucket_is_empty(7));
        assert!(f.tree().bucket_is_empty(9));
        for (bucket, name) in [(7, "b"), (7, "d"), (7, "f"), (8, "x"), (last, "z")] {
            assert_eq!(f.prove(bucket, name), Some(name.as_bytes().to_vec()));
        }
        // Absent before, between and after a bucket's names, in an empty bucket
        // beside a used one, and in an empty subtree.
        for (bucket, name) in [
            (7, "a"),
            (7, "c"),
            (7, "e"),
            (7, "g"),
            (9, "x"),
            (1 << 19, "y"),
        ] {
            assert_eq!(f.prove(bucket, name), None, "{bucket} {name}");
        }
        // A rewrite changes the root; rehashing an unchanged bucket keeps it.
        let root = f.tree().root_hash();
        f.put(7, "d", b"moved");
        assert_ne!(f.tree().root_hash(), root);
        assert_eq!(f.prove(7, "d"), Some(b"moved".to_vec()));
        let root = f.tree().root_hash();
        let names = f.bucket(8);
        f.tree().update(8, &names);
        assert_eq!(f.tree().root_hash(), root);
    }

    #[test]
    fn prepared_bucket_and_top_cache_match_fresh_instance_across_sizes() {
        let memory = VectorMemory::default();
        let mut tree = NameTree::new(memory.clone());
        let bucket = 42u32;
        for count in 1..=19usize {
            let names: Vec<(Vec<u8>, Vec<u8>)> = (0..count)
                .map(|i| {
                    let k = format!("k{i:02}_b").into_bytes();
                    let v = format!("val-{count}-{i}").into_bytes();
                    (k, v)
                })
                .collect();
            let entries: Vec<PreparedEntry> = names
                .iter()
                .map(|(n, v)| {
                    let lh = leaf_hash(v);
                    PreparedEntry {
                        name: n.clone(),
                        leaf_hash: lh,
                        labeled_hash: labeled_hash(n, &lh),
                    }
                })
                .collect();
            let hashes: Vec<Hash> = entries.iter().map(|e| e.labeled_hash).collect();
            tree.update_hashes(bucket, &hashes);
            let prepared = PreparedBucket::new(entries);
            assert_eq!(prepared.root_hash(), Some(fold_labeled_hashes(&hashes)));
            // Compare against a freshly initialized NameTree (cold top cache, post-upgrade).
            let reloaded = NameTree::new(memory.clone());
            assert_eq!(reloaded.root_hash(), tree.root_hash());
            for (i, (k, v)) in names.iter().enumerate() {
                let w1 = tree.witness_prepared(bucket, &prepared, Ok((i, v.clone())));
                let w2 = reloaded.witness(bucket, &names, k);
                assert_eq!(w1.digest(), tree.root_hash());
                assert_eq!(cbor2::to_vec(&w1).unwrap(), cbor2::to_vec(&w2).unwrap());
            }
            for probe in ["k00_a", "k00_c", "k05_c", "k18_c", "zzz"] {
                let err = prepared.binary_search(probe.as_bytes()).unwrap_err();
                let w1 = tree.witness_prepared(bucket, &prepared, Err(err));
                let w2 = reloaded.witness(bucket, &names, probe.as_bytes());
                assert_eq!(w1.digest(), tree.root_hash());
                assert_eq!(cbor2::to_vec(&w1).unwrap(), cbor2::to_vec(&w2).unwrap());
            }
        }
        // Empty bucket fast path matches reloaded witness.
        let reloaded = NameTree::new(memory);
        let w_empty = reloaded.witness_empty_bucket(43);
        assert_eq!(w_empty.digest(), reloaded.root_hash());
        let path: Vec<Vec<u8>> = (0..BITS)
            .map(|i| vec![((43u32 >> (BITS - 1 - i)) & 1) as u8])
            .chain([b"any".to_vec()])
            .collect();
        assert_eq!(w_empty.lookup_path(path), LookupResult::Absent);
    }

    #[test]
    fn top_level_config_fork_preserves_empty_and_nonempty_handle_lookups() {
        let cfg_bytes = b"canonical-config";
        let cfg_leaf = leaf_hash(cfg_bytes);
        let cfg_labeled = labeled_hash(b"config", &cfg_leaf);

        // Empty tree: top-level tree is `labeled("config", ...)` (no degenerate `fork(empty(), _)`).
        let empty_root = cfg_labeled;
        let handle_witness_empty = labeled(b"config", pruned(cfg_leaf));
        assert_eq!(handle_witness_empty.digest(), empty_root);
        for bit in [0u8, 1u8] {
            assert_eq!(
                handle_witness_empty.lookup_path([&[bit][..], b"alice"]),
                LookupResult::Absent
            );
        }
        let cfg_witness_empty = labeled(b"config", leaf(cfg_bytes));
        assert_eq!(cfg_witness_empty.digest(), empty_root);
        assert_eq!(
            cfg_witness_empty.lookup_path([b"config".as_slice()]),
            LookupResult::Found(cfg_bytes.as_slice())
        );

        // Non-empty tree: both handle proof and config proof verify under the same root.
        let mut f = Fixture::default();
        f.put(7, "alice", b"record");
        let names_root = f.tree().root_hash();
        let combined_root = fork_hash(&names_root, &cfg_labeled);
        let names = f.bucket(7);
        let raw_w = f.tree().witness(7, &names, b"alice");
        let combined_w = fork(raw_w, pruned(cfg_labeled));
        assert_eq!(combined_w.digest(), combined_root);
        let path: Vec<Vec<u8>> = (0..BITS)
            .map(|i| vec![((7u32 >> (BITS - 1 - i)) & 1) as u8])
            .chain([b"alice".to_vec()])
            .collect();
        assert_eq!(
            combined_w.lookup_path(path),
            LookupResult::Found(b"record".as_slice())
        );
        let cfg_w = fork(pruned(names_root), labeled(b"config", leaf(cfg_bytes)));
        assert_eq!(cfg_w.digest(), combined_root);
        assert_eq!(
            cfg_w.lookup_path([b"config".as_slice()]),
            LookupResult::Found(cfg_bytes.as_slice())
        );
    }
}
