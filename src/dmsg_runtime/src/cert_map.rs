//! Certified map whose Merkle structure lives in stable memory.
//!
//! Every key is certified as `labeled(key, child)` in byte order, so a witness
//! answers `lookup_path([key])` exactly like a heap `RbTree` map and clients
//! need no bucket labels. The structure is a crit-bit trie: an internal node is
//! `fork(left, right)`, split at the first bit where its keys differ. Each key
//! byte contributes a presence bit and then its eight bits, so a key sorts
//! before its extensions. The shape depends only on the key set: a write
//! rehashes one root-to-leaf path, an upgrade only republishes the root, and a
//! witness nests about log2(n) + 2 levels for well-spread keys.
//!
//! Internal nodes live in fixed-size slots addressed by node id, so walking a
//! path reads one slot per level instead of searching a B-tree. Slots of deleted
//! nodes form a free list and are reused. Keys are at most `MAX_KEY` bytes.
//!
//! The map stores hashes only. Callers keep the certified values in their own
//! records and supply them again when building a witness, which traps when a
//! value no longer matches its hash. Upgrades do not recertify leaves, so a
//! change to how a caller encodes a certified value must recertify every
//! affected leaf or come with a new stable schema.
use crate::certified::{certified_batch, query_certificate};
use dmsg_types::*;
use ic_certification::hash_tree::{fork_hash, labeled_hash};
use ic_certification::{Hash, HashTree, empty, fork, labeled, leaf, pruned};
use ic_stable_structures::{Memory, StableBTreeMap};

pub use ic_certification::hash_tree::leaf_hash;

/// Longest certified key, stored inline in its parent's slot.
pub const MAX_KEY: usize = 64;
// A child is its kind, key length, key or node id, and hash.
const CHILD: usize = 1 + 1 + MAX_KEY + 32;
// A slot is a tag, a crit bit and two children; the meta record fits too.
const SLOT: usize = 1 + 4 + 2 * CHILD;
const PAGE: u64 = 65_536;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Ref {
    Leaf(Vec<u8>),
    Node(u64),
}

/// A subtree reference with the hash of the subtree it names.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Child {
    at: Ref,
    hash: Hash,
}

/// Slot 0: the root, the next unused slot and the head of the free list.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Meta {
    root: Option<Child>,
    next: u64,
    free: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Slot {
    Meta(Meta),
    Node { crit: u32, children: [Child; 2] },
    Free { next: u64 },
}

// Zeroed memory reads as an empty map.
const EMPTY: u8 = 0;
const META: u8 = 1;
const NODE: u8 = 2;
const FREE: u8 = 3;

fn put_child(out: &mut [u8], c: &Child) {
    match &c.at {
        Ref::Leaf(key) => {
            out[1] = key.len() as u8;
            out[2..2 + key.len()].copy_from_slice(key);
        }
        Ref::Node(id) => {
            out[0] = 1;
            out[2..10].copy_from_slice(&id.to_be_bytes());
        }
    }
    out[CHILD - 32..CHILD].copy_from_slice(&c.hash);
}

fn take_child(bytes: &[u8]) -> Child {
    let at = match bytes[0] {
        0 => Ref::Leaf(bytes[2..2 + usize::from(bytes[1])].to_vec()),
        _ => Ref::Node(u64::from_be_bytes(bytes[2..10].try_into().expect("id"))),
    };
    let hash = bytes[CHILD - 32..CHILD].try_into().expect("hash");
    Child { at, hash }
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_be_bytes(bytes[at..at + 8].try_into().expect("u64"))
}

fn encode(slot: &Slot) -> [u8; SLOT] {
    let mut out = [0; SLOT];
    match slot {
        Slot::Meta(m) => {
            out[0] = META;
            out[1..9].copy_from_slice(&m.next.to_be_bytes());
            out[9..17].copy_from_slice(&m.free.to_be_bytes());
            if let Some(root) = &m.root {
                out[17] = 1;
                put_child(&mut out[18..18 + CHILD], root);
            }
        }
        Slot::Node { crit, children } => {
            out[0] = NODE;
            out[1..5].copy_from_slice(&crit.to_be_bytes());
            put_child(&mut out[5..5 + CHILD], &children[0]);
            put_child(&mut out[5 + CHILD..SLOT], &children[1]);
        }
        Slot::Free { next } => {
            out[0] = FREE;
            out[1..9].copy_from_slice(&next.to_be_bytes());
        }
    }
    out
}

fn decode(bytes: &[u8; SLOT]) -> Slot {
    match bytes[0] {
        EMPTY => Slot::Meta(Meta {
            root: None,
            next: 1,
            free: 0,
        }),
        META => Slot::Meta(Meta {
            next: u64_at(bytes, 1),
            free: u64_at(bytes, 9),
            root: (bytes[17] == 1).then(|| take_child(&bytes[18..18 + CHILD])),
        }),
        NODE => Slot::Node {
            crit: u32::from_be_bytes(bytes[1..5].try_into().expect("crit")),
            children: [
                take_child(&bytes[5..5 + CHILD]),
                take_child(&bytes[5 + CHILD..SLOT]),
            ],
        },
        _ => Slot::Free {
            next: u64_at(bytes, 1),
        },
    }
}

// Bit `i` of a key: bit 9p is 1 while byte p exists, bits 9p+1..=9p+8 are
// that byte's bits from the most significant. Absent bytes read as zero.
fn bit(key: &[u8], i: u32) -> usize {
    let (byte, offset) = ((i / 9) as usize, i % 9);
    match key.get(byte) {
        None => 0,
        Some(_) if offset == 0 => 1,
        Some(b) => usize::from((b >> (8 - offset)) & 1),
    }
}

// The first bit where two distinct keys differ.
fn first_diff(a: &[u8], b: &[u8]) -> u32 {
    let p = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    match (a.get(p), b.get(p)) {
        (Some(x), Some(y)) => 9 * p as u32 + (x ^ y).leading_zeros() + 1,
        _ => 9 * p as u32,
    }
}

/// What a witness shows of one revealed key.
enum Show {
    Child(HashTree),
    Label,
}

/// An internal node on a key's path, as read, with the side the key takes.
struct Step {
    id: u64,
    crit: u32,
    side: usize,
    children: [Child; 2],
}

pub struct CertMap<M: Memory> {
    /// Key -> hash of its labeled child, in byte order.
    leaves: StableBTreeMap<Vec<u8>, [u8; 32], M>,
    /// Slot 0 holds the meta record; other slots hold internal nodes by id.
    nodes: M,
}

impl<M: Memory> CertMap<M> {
    pub fn new(leaves: M, nodes: M) -> Self {
        Self {
            leaves: StableBTreeMap::init(leaves),
            nodes,
        }
    }

    fn read(&self, id: u64) -> Slot {
        let offset = id * SLOT as u64;
        let mut bytes = [0; SLOT];
        if offset + SLOT as u64 <= self.nodes.size() * PAGE {
            self.nodes.read(offset, &mut bytes);
        }
        decode(&bytes)
    }

    fn write(&mut self, id: u64, slot: &Slot) {
        let end = (id + 1) * SLOT as u64;
        let pages = end.div_ceil(PAGE);
        if pages > self.nodes.size() {
            assert!(
                self.nodes.grow(pages - self.nodes.size()) >= 0,
                "certified map memory"
            );
        }
        self.nodes.write(id * SLOT as u64, &encode(slot));
    }

    fn meta(&self) -> Meta {
        match self.read(0) {
            Slot::Meta(m) => m,
            _ => panic!("certified map meta"),
        }
    }

    fn node(&self, id: u64) -> (u32, [Child; 2]) {
        match self.read(id) {
            Slot::Node { crit, children } => (crit, children),
            _ => panic!("certified map node {id}"),
        }
    }

    // Take a free slot, or the next unused one.
    fn allocate(&self, meta: &mut Meta) -> u64 {
        if meta.free == 0 {
            meta.next += 1;
            return meta.next - 1;
        }
        let id = meta.free;
        match self.read(id) {
            Slot::Free { next } => meta.free = next,
            _ => panic!("certified map free slot {id}"),
        }
        id
    }

    pub fn root_hash(&self) -> Hash {
        self.meta()
            .root
            .map_or_else(|| empty().digest(), |root| root.hash)
    }

    pub fn len(&self) -> u64 {
        self.leaves.len()
    }

    pub fn is_empty(&self) -> bool {
        self.leaves.is_empty()
    }

    /// Hash of the child certified under `key`.
    pub fn get(&self, key: &[u8]) -> Option<Hash> {
        self.leaves.get(&key.to_vec())
    }

    /// Publish the root as this canister's certified data.
    pub fn publish(&self) {
        #[cfg(target_arch = "wasm32")]
        ic_cdk::api::certified_data_set(self.root_hash());
    }

    /// Certify `leaf(value)` under `key` and publish the root.
    pub fn insert(&mut self, key: Vec<u8>, value: &[u8]) {
        if self.set(key, leaf_hash(value)) {
            self.publish();
        }
    }

    /// Remove `key` and publish the root.
    pub fn remove(&mut self, key: &[u8]) {
        if self.delete(key) {
            self.publish();
        }
    }

    // Internal nodes from `root` along `key`'s bits, read once, and the child
    // reached at the bottom. Crit bits increase along the path.
    fn walk(&self, root: Option<Child>, key: &[u8]) -> (Vec<Step>, Option<Child>) {
        let mut steps = vec![];
        let mut at = root;
        while let Some(Child {
            at: Ref::Node(id), ..
        }) = at
        {
            let (crit, children) = self.node(id);
            let side = bit(key, crit);
            at = Some(children[side].clone());
            steps.push(Step {
                id,
                crit,
                side,
                children,
            });
        }
        (steps, at)
    }

    // Store `child` below the last of `steps`, rehash every node above it and
    // record the new root in `meta`.
    fn rehash(&mut self, steps: Vec<Step>, mut child: Option<Child>, mut meta: Meta) {
        for Step {
            id,
            crit,
            side,
            mut children,
        } in steps.into_iter().rev()
        {
            children[side] = child.expect("a node keeps both children");
            let hash = fork_hash(&children[0].hash, &children[1].hash);
            self.write(id, &Slot::Node { crit, children });
            child = Some(Child {
                at: Ref::Node(id),
                hash,
            });
        }
        meta.root = child;
        self.write(0, &Slot::Meta(meta));
    }

    /// Certify a child with hash `child` under `key`, without publishing.
    /// Returns false when the key already certifies the same hash.
    pub fn set(&mut self, key: Vec<u8>, child: Hash) -> bool {
        assert!(key.len() <= MAX_KEY, "certified key longer than {MAX_KEY}");
        let old = self.leaves.get(&key);
        if old == Some(child) {
            return false;
        }
        self.leaves.insert(key.clone(), child);
        let leaf = Child {
            at: Ref::Leaf(key.clone()),
            hash: labeled_hash(&key, &child),
        };
        let mut meta = self.meta();
        let (mut steps, bottom) = self.walk(meta.root.clone(), &key);
        let closest = match (old, bottom) {
            // A changed key keeps its place; the first key becomes the root.
            (Some(_), _) | (None, None) => {
                self.rehash(steps, Some(leaf), meta);
                return true;
            }
            (None, Some(closest)) => closest,
        };
        // A new key splits off at the first bit where it differs from the
        // closest key, above the first node on its path that splits later.
        let Ref::Leaf(closest) = &closest.at else {
            unreachable!()
        };
        let d = first_diff(&key, closest);
        let kept = steps.partition_point(|step| step.crit < d);
        let below = match kept.checked_sub(1) {
            Some(i) => steps[i].children[steps[i].side].clone(),
            None => meta.root.clone().expect("a non-empty map"),
        };
        steps.truncate(kept);
        let mut children = [below.clone(), below];
        children[bit(&key, d)] = leaf;
        let hash = fork_hash(&children[0].hash, &children[1].hash);
        let id = self.allocate(&mut meta);
        self.write(id, &Slot::Node { crit: d, children });
        let node = Child {
            at: Ref::Node(id),
            hash,
        };
        self.rehash(steps, Some(node), meta);
        true
    }

    /// Remove `key` without publishing; false when it is not certified.
    pub fn delete(&mut self, key: &[u8]) -> bool {
        if self.leaves.remove(&key.to_vec()).is_none() {
            return false;
        }
        let mut meta = self.meta();
        let (mut steps, _) = self.walk(meta.root.clone(), key);
        // The leaf's parent is replaced by the leaf's sibling; its slot is freed.
        let sibling = steps.pop().map(|parent| {
            self.write(parent.id, &Slot::Free { next: meta.free });
            meta.free = parent.id;
            parent.children[1 - parent.side].clone()
        });
        self.rehash(steps, sibling, meta);
        true
    }

    fn reveal(&self, at: &Child, targets: Vec<(Vec<u8>, Show)>) -> HashTree {
        if targets.is_empty() {
            return pruned(at.hash);
        }
        match &at.at {
            Ref::Leaf(key) => {
                let (_, show) = targets.into_iter().next().expect("one target");
                match show {
                    Show::Child(child) => labeled(key.clone(), child),
                    Show::Label => {
                        labeled(key.clone(), pruned(self.get(key).expect("certified leaf")))
                    }
                }
            }
            Ref::Node(id) => {
                let (crit, children) = self.node(*id);
                let (right, left): (Vec<_>, Vec<_>) =
                    targets.into_iter().partition(|(k, _)| bit(k, crit) == 1);
                fork(
                    self.reveal(&children[0], left),
                    self.reveal(&children[1], right),
                )
            }
        }
    }

    /// Witness revealing each of `keys`: its child when certified, built by
    /// `child` and checked against the certified hash, otherwise the
    /// neighbouring labels that prove its absence.
    pub fn witness(&self, keys: &[&[u8]], mut child: impl FnMut(&[u8]) -> HashTree) -> HashTree {
        let Some(root) = self.meta().root else {
            return empty();
        };
        let mut seen = (keys.len() > 1).then(std::collections::BTreeSet::<&[u8]>::new);
        let mut targets = std::collections::BTreeMap::new();
        for key in keys {
            if let Some(seen) = seen.as_mut()
                && !seen.insert(*key)
            {
                continue;
            }
            if let Some(hash) = self.get(key) {
                let child = child(key);
                assert_eq!(child.digest(), hash, "certified value changed");
                targets.insert(key.to_vec(), Show::Child(child));
                continue;
            }
            let key = key.to_vec();
            let before = self.leaves.range(..key.clone()).next_back();
            let after = self.leaves.range(key..).next();
            for neighbour in before.into_iter().chain(after) {
                targets
                    .entry(neighbour.key().clone())
                    .or_insert(Show::Label);
            }
        }
        self.reveal(&root, targets.into_iter().collect())
    }

    /// Read up to `limit` certified `(key, child_hash)` entries strictly after `after`.
    pub fn leaves_page(&self, after: Option<&[u8]>, limit: usize) -> Vec<(Vec<u8>, Hash)> {
        use std::ops::Bound::{Excluded, Unbounded};
        let start = match after {
            Some(key) => Excluded(key.to_vec()),
            None => Unbounded,
        };
        self.leaves
            .range((start, Unbounded))
            .take(limit)
            .map(|entry| (entry.key().clone(), entry.value()))
            .collect()
    }

    /// Reset the map to empty in O(1) instructions without reclaiming VirtualMemory buckets.
    pub fn clear_fast(&mut self) {
        self.leaves.clear_new();
        if self.nodes.size() > 0 {
            self.nodes.write(0, &[0u8; SLOT]);
        }
    }

    /// Certified batch of leaf values. `value` returns the current value of a
    /// certified key; keys it does not certify get absence proofs.
    pub fn batch(
        &self,
        canister: candid::Principal,
        keys: Vec<Vec<u8>>,
        mut value: impl FnMut(&[u8]) -> Option<Vec<u8>>,
    ) -> Result<CertifiedBatch> {
        certified_batch(canister, keys, query_certificate()?, |key| {
            // The witness asks for the value only when the key is certified.
            let mut bytes = None;
            let witness = self.witness(&[key], |key| {
                let certified = value(key).expect("certified record");
                bytes = Some(certified.clone());
                leaf(certified)
            });
            (bytes, witness)
        })
    }
}

/// Longest key stored in [`CompactCertMap`]'s 48-byte small-leaf slab
/// (covers 12-byte account IDs and 15-byte `pq/<account>` keys).
pub const COMPACT_SMALL_KEY: usize = 15;
/// Longest key stored in [`CompactCertMap::new_32`]'s 65-byte single leaf slab
/// (covers 32-byte SHA-256 hash keys).
pub const COMPACT_MEDIUM_KEY: usize = 32;
const SMALL_LEAF_SLOT: usize = 1 + COMPACT_SMALL_KEY + 32;
const MEDIUM_LEAF_SLOT: usize = 1 + COMPACT_MEDIUM_KEY + 32;
const LARGE_LEAF_SLOT: usize = 1 + MAX_KEY + 32;
const LEAF_FREE: u8 = 0xff;
const KIND_SMALL_LEAF: u8 = 0;
const KIND_LARGE_LEAF: u8 = 1;
const KIND_NODE: u8 = 2;
const KIND_MEDIUM_LEAF: u8 = 3;
const COMPACT_CHILD: usize = 1 + 8 + 32;
const COMPACT_NODE_SLOT: usize = 1 + 2 + 2 * COMPACT_CHILD;

fn grow_to<M: Memory>(mem: &M, end: u64) {
    let pages = end.div_ceil(PAGE);
    if pages > mem.size() {
        assert!(mem.grow(pages - mem.size()) >= 0, "certified map memory");
    }
}

struct LeafSlab<M: Memory, const SLOT_SIZE: usize> {
    mem: M,
}

impl<M: Memory, const SLOT_SIZE: usize> LeafSlab<M, SLOT_SIZE> {
    fn new(mem: M) -> Self {
        Self { mem }
    }

    fn read_raw(&self, id: u64) -> [u8; SLOT_SIZE] {
        let offset = id * SLOT_SIZE as u64;
        let mut bytes = [0u8; SLOT_SIZE];
        if offset + SLOT_SIZE as u64 <= self.mem.size() * PAGE {
            self.mem.read(offset, &mut bytes);
        }
        bytes
    }

    fn write_raw(&self, id: u64, bytes: &[u8; SLOT_SIZE]) {
        let end = (id + 1) * SLOT_SIZE as u64;
        grow_to(&self.mem, end);
        self.mem.write(id * SLOT_SIZE as u64, bytes);
    }

    fn header(&self) -> (u64, u64) {
        let bytes = self.read_raw(0);
        match bytes[0] {
            EMPTY => (1, 0),
            META => (u64_at(&bytes, 1), u64_at(&bytes, 9)),
            _ => panic!("compact cert leaf slab meta"),
        }
    }

    fn save_header(&self, next: u64, free: u64) {
        let mut bytes = [0u8; SLOT_SIZE];
        bytes[0] = META;
        bytes[1..9].copy_from_slice(&next.to_be_bytes());
        bytes[9..17].copy_from_slice(&free.to_be_bytes());
        self.write_raw(0, &bytes);
    }

    fn read_leaf(&self, id: u64) -> (Vec<u8>, Hash) {
        let bytes = self.read_raw(id);
        let len = usize::from(bytes[0]);
        assert!(len <= SLOT_SIZE - 33, "compact cert leaf {id} corrupt");
        let hash = bytes[SLOT_SIZE - 32..SLOT_SIZE]
            .try_into()
            .expect("leaf hash");
        (bytes[1..1 + len].to_vec(), hash)
    }

    fn write_leaf(&self, id: u64, key: &[u8], child_hash: &Hash) {
        debug_assert!(key.len() <= SLOT_SIZE - 33);
        let mut bytes = [0u8; SLOT_SIZE];
        bytes[0] = key.len() as u8;
        bytes[1..1 + key.len()].copy_from_slice(key);
        bytes[SLOT_SIZE - 32..SLOT_SIZE].copy_from_slice(child_hash);
        self.write_raw(id, &bytes);
    }

    fn allocate(&self, key: &[u8], child_hash: &Hash) -> u64 {
        let (mut next, mut free) = self.header();
        let id = if free == 0 {
            let allocated = next;
            next += 1;
            allocated
        } else {
            let allocated = free;
            let bytes = self.read_raw(allocated);
            assert_eq!(bytes[0], LEAF_FREE, "compact cert free leaf {allocated}");
            free = u64_at(&bytes, 1);
            allocated
        };
        self.write_leaf(id, key, child_hash);
        self.save_header(next, free);
        id
    }

    fn free(&self, id: u64) {
        let (next, free) = self.header();
        let mut bytes = [0u8; SLOT_SIZE];
        bytes[0] = LEAF_FREE;
        bytes[1..9].copy_from_slice(&free.to_be_bytes());
        self.write_raw(id, &bytes);
        self.save_header(next, id);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CompactRef {
    SmallLeaf(u64),
    MediumLeaf(u64),
    LargeLeaf(u64),
    Node(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CompactChild {
    at: CompactRef,
    hash: Hash,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CompactMeta {
    root: Option<CompactChild>,
    next: u64,
    free: u64,
    count: u64,
}

enum CompactSlot {
    Meta(CompactMeta),
    Node {
        crit: u16,
        children: [CompactChild; 2],
    },
    Free {
        next: u64,
    },
}

struct CompactStep {
    id: u64,
    crit: u16,
    side: usize,
    children: [CompactChild; 2],
}

enum CompactShow {
    Child(HashTree),
    Label(Hash),
}

fn put_compact_child(out: &mut [u8], c: &CompactChild) {
    let (kind, id) = match c.at {
        CompactRef::SmallLeaf(id) => (KIND_SMALL_LEAF, id),
        CompactRef::MediumLeaf(id) => (KIND_MEDIUM_LEAF, id),
        CompactRef::LargeLeaf(id) => (KIND_LARGE_LEAF, id),
        CompactRef::Node(id) => (KIND_NODE, id),
    };
    out[0] = kind;
    out[1..9].copy_from_slice(&id.to_be_bytes());
    out[9..COMPACT_CHILD].copy_from_slice(&c.hash);
}

fn take_compact_child(bytes: &[u8]) -> CompactChild {
    let id = u64_at(bytes, 1);
    let at = match bytes[0] {
        KIND_SMALL_LEAF => CompactRef::SmallLeaf(id),
        KIND_MEDIUM_LEAF => CompactRef::MediumLeaf(id),
        KIND_LARGE_LEAF => CompactRef::LargeLeaf(id),
        KIND_NODE => CompactRef::Node(id),
        kind => panic!("compact cert child kind {kind}"),
    };
    let hash = bytes[9..COMPACT_CHILD].try_into().expect("hash");
    CompactChild { at, hash }
}

fn encode_compact_node(slot: &CompactSlot) -> [u8; COMPACT_NODE_SLOT] {
    let mut out = [0u8; COMPACT_NODE_SLOT];
    match slot {
        CompactSlot::Meta(m) => {
            out[0] = META;
            out[1..9].copy_from_slice(&m.next.to_be_bytes());
            out[9..17].copy_from_slice(&m.free.to_be_bytes());
            out[17..25].copy_from_slice(&m.count.to_be_bytes());
            if let Some(root) = &m.root {
                out[25] = 1;
                put_compact_child(&mut out[26..26 + COMPACT_CHILD], root);
            }
        }
        CompactSlot::Node { crit, children } => {
            out[0] = NODE;
            out[1..3].copy_from_slice(&crit.to_be_bytes());
            put_compact_child(&mut out[3..3 + COMPACT_CHILD], &children[0]);
            put_compact_child(&mut out[3 + COMPACT_CHILD..COMPACT_NODE_SLOT], &children[1]);
        }
        CompactSlot::Free { next } => {
            out[0] = FREE;
            out[1..9].copy_from_slice(&next.to_be_bytes());
        }
    }
    out
}

fn decode_compact_node(bytes: &[u8; COMPACT_NODE_SLOT]) -> CompactSlot {
    match bytes[0] {
        EMPTY => CompactSlot::Meta(CompactMeta {
            root: None,
            next: 1,
            free: 0,
            count: 0,
        }),
        META => CompactSlot::Meta(CompactMeta {
            next: u64_at(bytes, 1),
            free: u64_at(bytes, 9),
            count: u64_at(bytes, 17),
            root: (bytes[25] == 1).then(|| take_compact_child(&bytes[26..26 + COMPACT_CHILD])),
        }),
        NODE => CompactSlot::Node {
            crit: u16::from_be_bytes(bytes[1..3].try_into().expect("crit")),
            children: [
                take_compact_child(&bytes[3..3 + COMPACT_CHILD]),
                take_compact_child(&bytes[3 + COMPACT_CHILD..COMPACT_NODE_SLOT]),
            ],
        },
        _ => CompactSlot::Free {
            next: u64_at(bytes, 1),
        },
    }
}

enum LeafSlabs<M: Memory> {
    Dual {
        small: LeafSlab<M, SMALL_LEAF_SLOT>,
        large: LeafSlab<M, LARGE_LEAF_SLOT>,
    },
    Fixed15(LeafSlab<M, SMALL_LEAF_SLOT>),
    Fixed32(LeafSlab<M, MEDIUM_LEAF_SLOT>),
}

/// Certified crit-bit trie without a duplicate `leaves` B-tree.
///
/// Produces byte-identical root hashes and Merkle witnesses to [`CertMap`]
/// while storing internal nodes in 85-byte fixed slots and leaves in either
/// dedicated 48-byte (`<= 15` B) and 97-byte (`16..=64` B) slabs ([`Self::new`]),
/// a single 48-byte slab for `<= 15`-byte keys ([`Self::new_15`]), or a single
/// 65-byte slab for `<= 32`-byte keys ([`Self::new_32`]) with O(1) free-list
/// reuse. Absence-proof neighbors are found directly in the trie.
pub struct CompactCertMap<M: Memory> {
    nodes: M,
    leaves: LeafSlabs<M>,
}

impl<M: Memory> CompactCertMap<M> {
    pub fn new(nodes: M, small_leaves: M, large_leaves: M) -> Self {
        Self {
            nodes,
            leaves: LeafSlabs::Dual {
                small: LeafSlab::new(small_leaves),
                large: LeafSlab::new(large_leaves),
            },
        }
    }

    /// Construct a two-memory trie whose single 48-byte leaf slab holds keys up to 15 bytes.
    pub fn new_15(nodes: M, leaves: M) -> Self {
        Self {
            nodes,
            leaves: LeafSlabs::Fixed15(LeafSlab::new(leaves)),
        }
    }

    /// Construct a two-memory trie whose single 65-byte leaf slab holds keys up to 32 bytes.
    pub fn new_32(nodes: M, leaves: M) -> Self {
        Self {
            nodes,
            leaves: LeafSlabs::Fixed32(LeafSlab::new(leaves)),
        }
    }

    fn read_node_slot(&self, id: u64) -> CompactSlot {
        let offset = id * COMPACT_NODE_SLOT as u64;
        let mut bytes = [0u8; COMPACT_NODE_SLOT];
        if offset + COMPACT_NODE_SLOT as u64 <= self.nodes.size() * PAGE {
            self.nodes.read(offset, &mut bytes);
        }
        decode_compact_node(&bytes)
    }

    fn write_node_slot(&mut self, id: u64, slot: &CompactSlot) {
        let end = (id + 1) * COMPACT_NODE_SLOT as u64;
        grow_to(&self.nodes, end);
        self.nodes
            .write(id * COMPACT_NODE_SLOT as u64, &encode_compact_node(slot));
    }

    fn meta(&self) -> CompactMeta {
        match self.read_node_slot(0) {
            CompactSlot::Meta(m) => m,
            _ => panic!("compact certified map meta"),
        }
    }

    fn node(&self, id: u64) -> (u16, [CompactChild; 2]) {
        match self.read_node_slot(id) {
            CompactSlot::Node { crit, children } => (crit, children),
            _ => panic!("compact certified map node {id}"),
        }
    }

    fn read_leaf(&self, at: CompactRef) -> (Vec<u8>, Hash) {
        match (at, &self.leaves) {
            (CompactRef::SmallLeaf(id), LeafSlabs::Dual { small, .. })
            | (CompactRef::SmallLeaf(id), LeafSlabs::Fixed15(small)) => small.read_leaf(id),
            (CompactRef::LargeLeaf(id), LeafSlabs::Dual { large, .. }) => large.read_leaf(id),
            (CompactRef::MediumLeaf(id), LeafSlabs::Fixed32(slab)) => slab.read_leaf(id),
            (CompactRef::Node(id), _) => panic!("expected leaf, got node {id}"),
            _ => panic!("compact cert leaf slab mismatch"),
        }
    }

    fn update_leaf(&mut self, at: CompactRef, key: &[u8], child_hash: &Hash) {
        match (at, &self.leaves) {
            (CompactRef::SmallLeaf(id), LeafSlabs::Dual { small, .. })
            | (CompactRef::SmallLeaf(id), LeafSlabs::Fixed15(small)) => {
                small.write_leaf(id, key, child_hash)
            }
            (CompactRef::LargeLeaf(id), LeafSlabs::Dual { large, .. }) => {
                large.write_leaf(id, key, child_hash)
            }
            (CompactRef::MediumLeaf(id), LeafSlabs::Fixed32(slab)) => {
                slab.write_leaf(id, key, child_hash)
            }
            (CompactRef::Node(id), _) => panic!("expected leaf, got node {id}"),
            _ => panic!("compact cert leaf slab mismatch"),
        }
    }

    fn alloc_leaf(&mut self, key: &[u8], child_hash: &Hash) -> CompactRef {
        match &self.leaves {
            LeafSlabs::Dual { small, large } => {
                if key.len() <= COMPACT_SMALL_KEY {
                    CompactRef::SmallLeaf(small.allocate(key, child_hash))
                } else {
                    CompactRef::LargeLeaf(large.allocate(key, child_hash))
                }
            }
            LeafSlabs::Fixed15(slab) => {
                assert!(
                    key.len() <= COMPACT_SMALL_KEY,
                    "certified key longer than {COMPACT_SMALL_KEY}"
                );
                CompactRef::SmallLeaf(slab.allocate(key, child_hash))
            }
            LeafSlabs::Fixed32(slab) => {
                assert!(
                    key.len() <= COMPACT_MEDIUM_KEY,
                    "certified key longer than {COMPACT_MEDIUM_KEY}"
                );
                CompactRef::MediumLeaf(slab.allocate(key, child_hash))
            }
        }
    }

    fn free_leaf(&mut self, at: CompactRef) {
        match (at, &self.leaves) {
            (CompactRef::SmallLeaf(id), LeafSlabs::Dual { small, .. })
            | (CompactRef::SmallLeaf(id), LeafSlabs::Fixed15(small)) => small.free(id),
            (CompactRef::LargeLeaf(id), LeafSlabs::Dual { large, .. }) => large.free(id),
            (CompactRef::MediumLeaf(id), LeafSlabs::Fixed32(slab)) => slab.free(id),
            (CompactRef::Node(id), _) => panic!("expected leaf, got node {id}"),
            _ => panic!("compact cert leaf slab mismatch"),
        }
    }

    fn allocate_node(&self, meta: &mut CompactMeta) -> u64 {
        if meta.free == 0 {
            meta.next += 1;
            return meta.next - 1;
        }
        let id = meta.free;
        match self.read_node_slot(id) {
            CompactSlot::Free { next } => meta.free = next,
            _ => panic!("compact certified map free node {id}"),
        }
        id
    }

    pub fn root_hash(&self) -> Hash {
        self.meta()
            .root
            .map_or_else(|| empty().digest(), |root| root.hash)
    }

    pub fn len(&self) -> u64 {
        self.meta().count
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Hash of the child certified under `key`.
    pub fn get(&self, key: &[u8]) -> Option<Hash> {
        let (_, bottom) = self.walk(self.meta().root, key);
        let bottom = bottom?;
        let (leaf_key, child_hash) = self.read_leaf(bottom.at);
        (leaf_key.as_slice() == key).then_some(child_hash)
    }

    /// Publish the root as this canister's certified data.
    pub fn publish(&self) {
        #[cfg(target_arch = "wasm32")]
        ic_cdk::api::certified_data_set(self.root_hash());
    }

    /// Certify `leaf(value)` under `key` and publish the root.
    pub fn insert(&mut self, key: Vec<u8>, value: &[u8]) {
        if self.set(key, leaf_hash(value)) {
            self.publish();
        }
    }

    /// Remove `key` and publish the root.
    pub fn remove(&mut self, key: &[u8]) {
        if self.delete(key) {
            self.publish();
        }
    }

    fn walk(
        &self,
        root: Option<CompactChild>,
        key: &[u8],
    ) -> (Vec<CompactStep>, Option<CompactChild>) {
        let mut steps = Vec::new();
        let mut at = root;
        while let Some(CompactChild {
            at: CompactRef::Node(id),
            ..
        }) = at
        {
            let (crit, children) = self.node(id);
            let side = bit(key, u32::from(crit));
            at = Some(children[side]);
            steps.push(CompactStep {
                id,
                crit,
                side,
                children,
            });
        }
        (steps, at)
    }

    fn extreme_leaf(&self, mut at: CompactChild, side: usize) -> (Vec<u8>, Hash) {
        while let CompactRef::Node(id) = at.at {
            let (_, children) = self.node(id);
            at = children[side];
        }
        self.read_leaf(at.at)
    }

    fn rehash(
        &mut self,
        steps: Vec<CompactStep>,
        mut child: Option<CompactChild>,
        mut meta: CompactMeta,
    ) {
        for CompactStep {
            id,
            crit,
            side,
            mut children,
        } in steps.into_iter().rev()
        {
            children[side] = child.expect("a node keeps both children");
            let hash = fork_hash(&children[0].hash, &children[1].hash);
            self.write_node_slot(id, &CompactSlot::Node { crit, children });
            child = Some(CompactChild {
                at: CompactRef::Node(id),
                hash,
            });
        }
        meta.root = child;
        self.write_node_slot(0, &CompactSlot::Meta(meta));
    }

    /// Certify a child with hash `child` under `key`, without publishing.
    /// Returns false when the key already certifies the same hash.
    pub fn set(&mut self, key: Vec<u8>, child: Hash) -> bool {
        assert!(key.len() <= MAX_KEY, "certified key longer than {MAX_KEY}");
        let mut meta = self.meta();
        let (mut steps, bottom) = self.walk(meta.root, &key);
        let Some(bottom) = bottom else {
            let leaf_ref = self.alloc_leaf(&key, &child);
            let leaf = CompactChild {
                at: leaf_ref,
                hash: labeled_hash(&key, &child),
            };
            meta.count = 1;
            self.rehash(steps, Some(leaf), meta);
            return true;
        };
        let (closest_key, closest_hash) = self.read_leaf(bottom.at);
        if closest_key == key {
            if closest_hash == child {
                return false;
            }
            self.update_leaf(bottom.at, &key, &child);
            let leaf = CompactChild {
                at: bottom.at,
                hash: labeled_hash(&key, &child),
            };
            self.rehash(steps, Some(leaf), meta);
            return true;
        }
        let d = u16::try_from(first_diff(&key, &closest_key)).expect("crit bit fits u16");
        let leaf_ref = self.alloc_leaf(&key, &child);
        let leaf = CompactChild {
            at: leaf_ref,
            hash: labeled_hash(&key, &child),
        };
        let kept = steps.partition_point(|step| step.crit < d);
        let below = match kept.checked_sub(1) {
            Some(i) => steps[i].children[steps[i].side],
            None => meta.root.expect("a non-empty map"),
        };
        steps.truncate(kept);
        let mut children = [below, below];
        children[bit(&key, u32::from(d))] = leaf;
        let hash = fork_hash(&children[0].hash, &children[1].hash);
        let id = self.allocate_node(&mut meta);
        self.write_node_slot(id, &CompactSlot::Node { crit: d, children });
        let node = CompactChild {
            at: CompactRef::Node(id),
            hash,
        };
        meta.count += 1;
        self.rehash(steps, Some(node), meta);
        true
    }

    /// Remove `key` without publishing; false when it is not certified.
    pub fn delete(&mut self, key: &[u8]) -> bool {
        let mut meta = self.meta();
        let (mut steps, bottom) = self.walk(meta.root, key);
        let Some(bottom) = bottom else {
            return false;
        };
        let (leaf_key, _) = self.read_leaf(bottom.at);
        if leaf_key.as_slice() != key {
            return false;
        }
        self.free_leaf(bottom.at);
        let sibling = steps.pop().map(|parent| {
            self.write_node_slot(parent.id, &CompactSlot::Free { next: meta.free });
            meta.free = parent.id;
            parent.children[1 - parent.side]
        });
        meta.count -= 1;
        self.rehash(steps, sibling, meta);
        true
    }

    fn reveal(&self, at: CompactChild, targets: Vec<(Vec<u8>, CompactShow)>) -> HashTree {
        if targets.is_empty() {
            return pruned(at.hash);
        }
        match at.at {
            CompactRef::SmallLeaf(_) | CompactRef::MediumLeaf(_) | CompactRef::LargeLeaf(_) => {
                let (key, show) = targets.into_iter().next().expect("one target");
                match show {
                    CompactShow::Child(child) => labeled(key, child),
                    CompactShow::Label(hash) => labeled(key, pruned(hash)),
                }
            }
            CompactRef::Node(id) => {
                let (crit, children) = self.node(id);
                let (right, left): (Vec<_>, Vec<_>) = targets
                    .into_iter()
                    .partition(|(k, _)| bit(k, u32::from(crit)) == 1);
                fork(
                    self.reveal(children[0], left),
                    self.reveal(children[1], right),
                )
            }
        }
    }

    /// Witness revealing each of `keys`: its child when certified, built by
    /// `child` and checked against the certified hash, otherwise the
    /// neighbouring labels that prove its absence.
    pub fn witness(&self, keys: &[&[u8]], mut child: impl FnMut(&[u8]) -> HashTree) -> HashTree {
        let Some(root) = self.meta().root else {
            return empty();
        };
        let mut seen = (keys.len() > 1).then(std::collections::BTreeSet::<&[u8]>::new);
        let mut targets = std::collections::BTreeMap::new();
        for key in keys {
            if let Some(seen) = seen.as_mut()
                && !seen.insert(*key)
            {
                continue;
            }
            let (steps, bottom) = self.walk(Some(root), key);
            let bottom = bottom.expect("non-empty map");
            let (closest_key, closest_hash) = self.read_leaf(bottom.at);
            if closest_key.as_slice() == *key {
                let tree = child(key);
                assert_eq!(tree.digest(), closest_hash, "certified value changed");
                targets.insert(closest_key, CompactShow::Child(tree));
                continue;
            }
            let d = first_diff(key, &closest_key);
            let kept = steps.partition_point(|step| u32::from(step.crit) < d);
            let sub = match kept.checked_sub(1) {
                Some(i) => steps[i].children[steps[i].side],
                None => root,
            };
            let (before, after) = if bit(key, d) == 0 {
                let after = Some(self.extreme_leaf(sub, 0));
                let before = steps[..kept]
                    .iter()
                    .rev()
                    .find(|step| step.side == 1)
                    .map(|step| self.extreme_leaf(step.children[0], 1));
                (before, after)
            } else {
                let before = Some(self.extreme_leaf(sub, 1));
                let after = steps[..kept]
                    .iter()
                    .rev()
                    .find(|step| step.side == 0)
                    .map(|step| self.extreme_leaf(step.children[1], 0));
                (before, after)
            };
            for (neighbor_key, neighbor_hash) in before.into_iter().chain(after) {
                targets
                    .entry(neighbor_key)
                    .or_insert(CompactShow::Label(neighbor_hash));
            }
        }
        self.reveal(root, targets.into_iter().collect())
    }

    /// Certified batch of leaf values. `value` returns the current value of a
    /// certified key; keys it does not certify get absence proofs.
    pub fn batch(
        &self,
        canister: candid::Principal,
        keys: Vec<Vec<u8>>,
        mut value: impl FnMut(&[u8]) -> Option<Vec<u8>>,
    ) -> Result<CertifiedBatch> {
        certified_batch(canister, keys, query_certificate()?, |key| {
            let mut bytes = None;
            let witness = self.witness(&[key], |key| {
                let certified = value(key).expect("certified record");
                bytes = Some(certified.clone());
                leaf(certified)
            });
            (bytes, witness)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ic_certification::LookupResult;
    use ic_stable_structures::VectorMemory;
    use std::collections::BTreeMap;

    fn map() -> CertMap<VectorMemory> {
        CertMap::new(VectorMemory::default(), VectorMemory::default())
    }

    // Independent hash of the crit-bit tree over sorted (key, value) pairs.
    fn reference(entries: &[(Vec<u8>, Vec<u8>)]) -> Hash {
        match entries {
            [] => empty().digest(),
            [(k, v)] => labeled_hash(k, &leaf_hash(v)),
            _ => {
                let d = first_diff(&entries[0].0, &entries[entries.len() - 1].0);
                let split = entries.partition_point(|(k, _)| bit(k, d) == 0);
                fork_hash(&reference(&entries[..split]), &reference(&entries[split..]))
            }
        }
    }

    fn depth(node: &ic_certification::hash_tree::HashTreeNode<Vec<u8>>) -> usize {
        use ic_certification::hash_tree::HashTreeNode::*;
        match node {
            Fork(f) => 1 + depth(&f.0).max(depth(&f.1)),
            Labeled(_, t) => 1 + depth(t),
            _ => 1,
        }
    }

    fn check(m: &CertMap<VectorMemory>, expected: &BTreeMap<Vec<u8>, Vec<u8>>, probes: &[Vec<u8>]) {
        let entries: Vec<_> = expected.clone().into_iter().collect();
        assert_eq!(m.root_hash(), reference(&entries));
        assert_eq!(m.len(), entries.len() as u64);
        for key in probes.iter().chain(expected.keys()) {
            let value = expected.get(key);
            let witness = m.witness(&[key.as_slice()], |_| leaf(value.unwrap().clone()));
            // Witnesses must survive the CBOR encoding of CertifiedBatch.
            let witness: HashTree = cbor2::from_slice(&cbor2::to_vec(&witness).unwrap()).unwrap();
            assert_eq!(witness.digest(), m.root_hash());
            match (witness.lookup_path([key.as_slice()]), value) {
                (LookupResult::Found(found), Some(v)) => assert_eq!(found, v.as_slice()),
                (LookupResult::Absent, None) => {}
                (other, _) => panic!("{key:?}: {other:?}"),
            }
        }
    }

    #[test]
    fn witnesses_prove_values_and_absence_in_byte_order() {
        let mut m = map();
        let mut expected = BTreeMap::new();
        let probes: Vec<Vec<u8>> = [
            &b""[..],
            b"\0",
            b"a",
            b"ab",
            b"abc",
            b"abd",
            b"b",
            b"\xff\xff",
        ]
        .iter()
        .map(|k| k.to_vec())
        .collect();
        check(&m, &expected, &probes);
        // Prefixes sort before their extensions; zero bytes are not padding.
        for key in [&b"ab"[..], b"a", b"abc", b"a\0", b"b", b"", b"\x80", b"abd"] {
            m.insert(key.to_vec(), key);
            expected.insert(key.to_vec(), key.to_vec());
            check(&m, &expected, &probes);
        }
        m.insert(b"ab".to_vec(), b"changed");
        expected.insert(b"ab".to_vec(), b"changed".to_vec());
        check(&m, &expected, &probes);
        let root = m.root_hash();
        assert!(!m.set(b"ab".to_vec(), leaf_hash(b"changed")));
        assert_eq!(m.root_hash(), root);
        for key in [
            &b"a"[..],
            b"abd",
            b"",
            b"zz",
            b"b",
            b"ab",
            b"abc",
            b"a\0",
            b"\x80",
        ] {
            m.remove(key);
            expected.remove(key);
            check(&m, &expected, &probes);
        }
        assert!(m.is_empty());
        assert_eq!(m.root_hash(), empty().digest());
    }

    #[test]
    #[should_panic(expected = "certified key longer than 64")]
    fn keys_longer_than_a_slot_are_refused() {
        map().insert(vec![1; MAX_KEY + 1], b"value");
    }

    #[test]
    fn longest_keys_survive_their_slot_encoding() {
        let mut m = map();
        let mut expected = BTreeMap::new();
        for n in 0u8..8 {
            let key = [vec![n; 1], vec![255; MAX_KEY - 1]].concat();
            m.insert(key.clone(), &key);
            expected.insert(key.clone(), key);
        }
        check(&m, &expected, &[vec![255; MAX_KEY]]);
    }

    #[test]
    fn one_witness_reveals_several_keys() {
        let mut m = map();
        for key in [&b"b"[..], b"d", b"f", b"h"] {
            m.insert(key.to_vec(), key);
        }
        let keys: [&[u8]; 4] = [b"d", b"e", b"a", b"h"];
        let witness = m.witness(&keys, |k| leaf(k.to_vec()));
        assert_eq!(witness.digest(), m.root_hash());
        for (key, expected) in [
            (&b"d"[..], LookupResult::Found(&b"d"[..])),
            (b"h", LookupResult::Found(b"h")),
            (b"e", LookupResult::Absent),
            (b"a", LookupResult::Absent),
        ] {
            assert_eq!(witness.lookup_path([key]), expected);
        }
        // Neighbours stay pruned values; unrevealed keys stay unknown.
        assert_eq!(witness.lookup_path([b"f"]), LookupResult::Unknown);
    }

    #[test]
    fn shape_depends_only_on_the_keys_and_stays_shallow() {
        let keys: Vec<Vec<u8>> = (0u32..2_000)
            .map(|i| dmsg_protocol::sha256(&i.to_be_bytes())[..12].to_vec())
            .collect();
        let mut forward = map();
        let mut backward = map();
        for key in &keys {
            forward.insert(key.clone(), key);
        }
        for key in keys.iter().rev() {
            backward.insert(key.clone(), key);
        }
        assert_eq!(forward.root_hash(), backward.root_hash());
        let deepest = keys
            .iter()
            .map(|k| {
                depth(
                    forward
                        .witness(&[k.as_slice()], |_| leaf(k.clone()))
                        .as_ref(),
                )
            })
            .max()
            .unwrap();
        assert!(deepest <= 32, "witness depth {deepest}");
        // Removing half the keys leaves the tree of the other half.
        let mut half = map();
        for (i, key) in keys.iter().enumerate() {
            if i % 2 == 0 {
                forward.remove(key);
            } else {
                half.insert(key.clone(), key);
            }
        }
        assert_eq!(forward.root_hash(), half.root_hash());
        // Freed slots are reused: adding the removed keys back allocates none.
        let next = forward.meta().next;
        for (i, key) in keys.iter().enumerate() {
            if i % 2 == 0 {
                forward.insert(key.clone(), key);
            }
        }
        assert_eq!(forward.meta().next, next);
        assert_eq!(forward.meta().free, 0);
        assert_eq!(forward.root_hash(), backward.root_hash());
    }

    #[test]
    fn compact_cert_map_matches_legacy_root_and_witnesses_across_key_sizes() {
        let mut legacy = map();
        let nodes = VectorMemory::default();
        let small = VectorMemory::default();
        let large = VectorMemory::default();
        let mut compact = CompactCertMap::new(nodes.clone(), small.clone(), large.clone());

        let mut keys: Vec<Vec<u8>> = vec![
            b"".to_vec(),
            b"\0".to_vec(),
            b"a".to_vec(),
            b"a\0".to_vec(),
            b"ab".to_vec(),
            b"abc".to_vec(),
            b"abd".to_vec(),
            b"b".to_vec(),
            vec![0xaa; 12],
            [&b"pq/"[..], &[0xaa; 12]].concat(),
            vec![0xab; 16],
            [&b"r/"[..], &[0xaa; 12], &[0x55; 32]].concat(),
            vec![0xff; MAX_KEY],
        ];
        for i in 0u32..40 {
            let h = leaf_hash(&i.to_be_bytes());
            keys.push(h[..12].to_vec());
            keys.push([&b"pq/"[..], &h[..12]].concat());
            if i % 5 == 0 {
                keys.push([&b"r/"[..], &h[..12], &h].concat());
            }
        }
        let probes: Vec<Vec<u8>> = vec![
            b"".to_vec(),
            b"\0\0".to_vec(),
            b"a\x01".to_vec(),
            b"aba".to_vec(),
            b"ac".to_vec(),
            b"z".to_vec(),
            vec![0x00; 12],
            vec![0xaa; 13],
            vec![0xff; 64],
            [&b"pq/"[..], &[0x00; 12]].concat(),
            [&b"pq/"[..], &[0xff; 12]].concat(),
        ];

        let mut expected = BTreeMap::new();
        let assert_same = |legacy: &CertMap<VectorMemory>,
                           compact: &CompactCertMap<VectorMemory>,
                           expected: &BTreeMap<Vec<u8>, Vec<u8>>| {
            assert_eq!(compact.len(), legacy.len());
            assert_eq!(compact.root_hash(), legacy.root_hash());
            for k in probes.iter().chain(expected.keys()) {
                assert_eq!(compact.get(k), legacy.get(k));
                let w_legacy = legacy.witness(&[k.as_slice()], |key| leaf(expected[key].clone()));
                let w_compact = compact.witness(&[k.as_slice()], |key| leaf(expected[key].clone()));
                assert_eq!(
                    cbor2::to_vec(&w_compact).unwrap(),
                    cbor2::to_vec(&w_legacy).unwrap(),
                    "witness mismatch for {k:?}"
                );
            }
            // Multi-key mixed present/absent witness must also match byte-for-byte.
            let sample: Vec<&[u8]> = probes
                .iter()
                .take(4)
                .chain(expected.keys().take(4))
                .map(Vec::as_slice)
                .collect();
            let w_legacy = legacy.witness(&sample, |key| leaf(expected[key].clone()));
            let w_compact = compact.witness(&sample, |key| leaf(expected[key].clone()));
            assert_eq!(
                cbor2::to_vec(&w_compact).unwrap(),
                cbor2::to_vec(&w_legacy).unwrap()
            );
        };

        assert_same(&legacy, &compact, &expected);
        for (i, k) in keys.iter().enumerate() {
            let val = format!("v-{i}").into_bytes();
            let h = leaf_hash(&val);
            assert_eq!(compact.set(k.clone(), h), legacy.set(k.clone(), h));
            expected.insert(k.clone(), val);
            if i < 20 || i % 15 == 0 {
                assert_same(&legacy, &compact, &expected);
            }
        }
        assert_same(&legacy, &compact, &expected);

        // No-op rewrite returns false; overwrite updates in place.
        let first = keys[8].clone();
        assert!(!compact.set(first.clone(), leaf_hash(&expected[&first])));
        let updated = b"updated-value".to_vec();
        assert!(compact.set(first.clone(), leaf_hash(&updated)));
        assert!(legacy.set(first.clone(), leaf_hash(&updated)));
        expected.insert(first, updated);
        assert_same(&legacy, &compact, &expected);

        // Delete half, check equivalence, re-insert and verify slab & node free lists reuse every slot.
        let node_next = compact.meta().next;
        let LeafSlabs::Dual { small, large } = &compact.leaves else {
            panic!("dual slabs")
        };
        let (small_next, _) = small.header();
        let (large_next, _) = large.header();
        let mut removed = Vec::new();
        for (i, k) in keys.iter().enumerate() {
            if i % 2 == 0 {
                let d_legacy = legacy.delete(k);
                let d_compact = compact.delete(k);
                assert_eq!(d_compact, d_legacy);
                if d_compact {
                    removed.push((k.clone(), expected.remove(k).unwrap()));
                }
            }
        }
        assert!(!compact.delete(b"never-inserted"));
        assert_same(&legacy, &compact, &expected);
        for (k, v) in removed {
            assert!(compact.set(k.clone(), leaf_hash(&v)));
            assert!(legacy.set(k.clone(), leaf_hash(&v)));
            expected.insert(k, v);
        }
        assert_eq!(compact.meta().next, node_next);
        assert_eq!(compact.meta().free, 0);
        let LeafSlabs::Dual { small, large } = &compact.leaves else {
            panic!("dual slabs")
        };
        assert_eq!(small.header(), (small_next, 0));
        assert_eq!(large.header(), (large_next, 0));
        assert_same(&legacy, &compact, &expected);

        // leaves_page + clear_fast support resumable migration from legacy CertMap.
        let mut drained = Vec::new();
        let mut cursor: Option<Vec<u8>> = None;
        loop {
            let page = legacy.leaves_page(cursor.as_deref(), 17);
            if page.is_empty() {
                break;
            }
            cursor = Some(page.last().unwrap().0.clone());
            drained.extend(page);
        }
        assert_eq!(drained.len() as u64, legacy.len());
        legacy.clear_fast();
        assert!(legacy.is_empty());
        assert_eq!(legacy.root_hash(), empty().digest());
    }

    #[test]
    fn compact_cert_map_cuts_stable_memory_by_over_half() {
        let legacy_leaves = VectorMemory::default();
        let legacy_nodes = VectorMemory::default();
        let mut legacy = CertMap::new(legacy_leaves.clone(), legacy_nodes.clone());
        let c_nodes = VectorMemory::default();
        let c_small = VectorMemory::default();
        let c_large = VectorMemory::default();
        let mut compact = CompactCertMap::new(c_nodes.clone(), c_small.clone(), c_large.clone());
        for i in 0u32..4_000 {
            let h = leaf_hash(&i.to_be_bytes());
            let id = h[..12].to_vec();
            let pq = [&b"pq/"[..], &h[..12]].concat();
            legacy.set(id.clone(), h);
            legacy.set(pq.clone(), h);
            compact.set(id, h);
            compact.set(pq, h);
        }
        assert_eq!(compact.root_hash(), legacy.root_hash());
        let legacy_bytes = legacy_leaves.borrow().len() + legacy_nodes.borrow().len();
        let compact_bytes =
            c_nodes.borrow().len() + c_small.borrow().len() + c_large.borrow().len();
        println!(
            "[cert_map] 8000 leaves: legacy={} B ({} B/leaf), compact={} B ({} B/leaf, -{}%)",
            legacy_bytes,
            legacy_bytes / 8_000,
            compact_bytes,
            compact_bytes / 8_000,
            (legacy_bytes - compact_bytes) * 100 / legacy_bytes
        );
        assert!(
            compact_bytes * 100 <= legacy_bytes * 50,
            "compact {compact_bytes} B is not <= 50% of legacy {legacy_bytes} B"
        );
    }

    #[test]
    fn compact_cert_map_32_matches_legacy_and_saves_over_half() {
        let legacy_leaves = VectorMemory::default();
        let legacy_nodes = VectorMemory::default();
        let mut legacy = CertMap::new(legacy_leaves.clone(), legacy_nodes.clone());
        let c_nodes = VectorMemory::default();
        let c_leaves = VectorMemory::default();
        let mut compact = CompactCertMap::new_32(c_nodes.clone(), c_leaves.clone());
        for i in 0u32..4_000 {
            let k = leaf_hash(&i.to_be_bytes()).to_vec();
            let v = leaf_hash(&(i + 10_000).to_be_bytes());
            legacy.set(k.clone(), v);
            compact.set(k, v);
        }
        assert_eq!(compact.len(), 4_000);
        assert_eq!(compact.root_hash(), legacy.root_hash());
        let present = leaf_hash(&42u32.to_be_bytes());
        let absent = leaf_hash(&99_999u32.to_be_bytes());
        let val = leaf_hash(&(42u32 + 10_000).to_be_bytes());
        let lw = legacy.witness(&[&present[..], &absent[..]], |_| pruned(val));
        let cw = compact.witness(&[&present[..], &absent[..]], |_| pruned(val));
        assert_eq!(cw.digest(), lw.digest());
        assert_eq!(cbor2::to_vec(&cw).unwrap(), cbor2::to_vec(&lw).unwrap());
        let legacy_bytes = legacy_leaves.borrow().len() + legacy_nodes.borrow().len();
        let compact_bytes = c_nodes.borrow().len() + c_leaves.borrow().len();
        assert!(
            compact_bytes * 100 <= legacy_bytes * 50,
            "compact32 {compact_bytes} B is not <= 50% of legacy {legacy_bytes} B"
        );
        // Update & delete keep root identical.
        let updated = leaf_hash(b"updated");
        assert!(legacy.set(present.to_vec(), updated));
        assert!(compact.set(present.to_vec(), updated));
        assert!(!compact.set(present.to_vec(), updated));
        assert_eq!(compact.root_hash(), legacy.root_hash());
        assert!(legacy.delete(&present));
        assert!(compact.delete(&present));
        assert_eq!(compact.len(), 3_999);
        assert_eq!(compact.root_hash(), legacy.root_hash());
    }

    #[test]
    fn compact_cert_map_15_matches_legacy_and_witness_deduplicates_keys() {
        let mut legacy = map();
        let mut compact = CompactCertMap::new_15(VectorMemory::default(), VectorMemory::default());
        for i in 0u32..512 {
            let mut key = [0u8; 12];
            key[8..].copy_from_slice(&i.to_be_bytes());
            let val = leaf_hash(&i.to_le_bytes());
            legacy.set(key.to_vec(), val);
            compact.set(key.to_vec(), val);
        }
        assert_eq!(compact.len(), 512);
        assert_eq!(compact.root_hash(), legacy.root_hash());

        let mut present = [0u8; 12];
        present[8..].copy_from_slice(&7u32.to_be_bytes());
        let absent = [0xffu8; 12];
        let val = leaf_hash(&7u32.to_le_bytes());
        let dup_keys = vec![&present[..]; 64]
            .into_iter()
            .chain(std::iter::repeat_n(&absent[..], 64))
            .collect::<Vec<_>>();

        let mut legacy_calls = 0usize;
        let lw = legacy.witness(&dup_keys, |_| {
            legacy_calls += 1;
            pruned(val)
        });
        let mut compact_calls = 0usize;
        let cw = compact.witness(&dup_keys, |_| {
            compact_calls += 1;
            pruned(val)
        });
        assert_eq!(legacy_calls, 1);
        assert_eq!(compact_calls, 1);
        assert_eq!(cw.digest(), lw.digest());
        assert_eq!(cbor2::to_vec(&cw).unwrap(), cbor2::to_vec(&lw).unwrap());
    }
}
