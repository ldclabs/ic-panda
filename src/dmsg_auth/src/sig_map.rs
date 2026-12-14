//! Lightweight certified canister-signature map using `ic-certification` 4 and `cbor2`.
use candid::Principal;
use dmsg_types::{MINUTE, NANOS_PER_MILLISECOND};
use ic_certification::{
    AsHashTree, Hash as CertHash, HashTree, RbTree, labeled, labeled_hash, leaf, leaf_hash,
};
use serde::Serialize;
use serde_bytes::Bytes;
use sha2::{Digest, Sha256};
use std::{cmp::Ordering, collections::BinaryHeap};

/// Top-level certified-data subtree label for IC canister signatures.
pub(crate) const LABEL_SIG: &[u8] = b"sig";
/// Short-lived retention window for certified delegation witnesses (2 minutes).
pub(crate) const SIGNATURE_TTL_MS: u64 = 2 * MINUTE;
/// Short-lived retention window in IC nanoseconds.
pub(crate) const SIGNATURE_TTL_NS: u64 = SIGNATURE_TTL_MS * NANOS_PER_MILLISECOND;
/// Incremental pruning budget per `add_signature` to avoid latency spikes.
const MAX_PRUNE_PER_WRITE: usize = 8;
/// Bounded cleanup budget per scheduled idle sweep.
pub(crate) const MAX_PRUNE_PER_SWEEP: usize = 256;
const DELEGATION_SIG_DOMAIN: &[u8] = b"ic-request-auth-delegation";
const CANISTER_SIG_PK_DER_OID: &[u8; 14] =
    b"\x30\x0C\x06\x0A\x2B\x06\x01\x04\x01\x83\xB8\x43\x01\x02";
const SELF_DESCRIBED_CBOR: [u8; 3] = [0xd9, 0xd9, 0xf7];
/// `SHA-256("expiration")`, which sorts lexicographically before `PUBKEY_KEY_HASH`.
const EXPIRATION_KEY_HASH: [u8; 32] = [
    0x2e, 0xea, 0x88, 0xac, 0x2b, 0xaa, 0x11, 0xe3, 0xa7, 0x46, 0x81, 0x26, 0x87, 0x96, 0x09, 0x10,
    0x5e, 0x6d, 0xb7, 0x8f, 0x21, 0x09, 0x78, 0xee, 0x00, 0xbd, 0xdb, 0x13, 0xfc, 0xd8, 0xcc, 0x4c,
];
/// `SHA-256("pubkey")`.
const PUBKEY_KEY_HASH: [u8; 32] = [
    0xb8, 0x4b, 0x25, 0x62, 0x8f, 0x80, 0x0e, 0x36, 0x92, 0x58, 0x11, 0xaa, 0x24, 0xaa, 0xf2, 0x8c,
    0x9f, 0x82, 0x73, 0x33, 0xd2, 0xdf, 0x99, 0x07, 0x62, 0xb5, 0xc3, 0xa8, 0x6e, 0xff, 0x7c, 0x9b,
];

/// Empty certified leaf carrying its latest expiration timestamp so refreshed
/// duplicates are never removed prematurely by an earlier queue entry.
#[derive(Default)]
struct SigLeaf(u64);

impl AsHashTree for SigLeaf {
    fn root_hash(&self) -> CertHash {
        leaf_hash(b"")
    }

    fn as_hash_tree(&self) -> HashTree {
        leaf(b"".as_slice())
    }
}

#[derive(PartialEq, Eq)]
struct SigExpiration {
    expires_at: u64,
    seed_hash: CertHash,
    msg_hash: CertHash,
}

impl Ord for SigExpiration {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .expires_at
            .cmp(&self.expires_at)
            .then_with(|| self.seed_hash.cmp(&other.seed_hash))
            .then_with(|| self.msg_hash.cmp(&other.msg_hash))
    }
}

impl PartialOrd for SigExpiration {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Serialize)]
struct CanisterSig<'a> {
    certificate: &'a Bytes,
    tree: HashTree,
}

#[derive(Default)]
pub(crate) struct SignatureMap {
    certified_map: RbTree<CertHash, RbTree<CertHash, SigLeaf>>,
    expiration_queue: BinaryHeap<SigExpiration>,
    live_count: usize,
}

impl SignatureMap {
    /// Insert or refresh a signature witness and prune a small batch of expired entries.
    pub(crate) fn add_signature(
        &mut self,
        seed_hash: CertHash,
        msg_hash: CertHash,
        now_ns: u64,
    ) -> u64 {
        self.prune_expired(now_ns, MAX_PRUNE_PER_WRITE);
        let expires_at = now_ns.saturating_add(SIGNATURE_TTL_NS);
        if let Some(submap) = self.certified_map.get(seed_hash.as_slice()) {
            if let Some(existing) = submap.get(msg_hash.as_slice()) {
                if existing.0 >= expires_at {
                    return existing.0;
                }
                self.certified_map.modify(seed_hash.as_slice(), |m| {
                    m.insert(msg_hash, SigLeaf(expires_at));
                });
            } else {
                self.certified_map.modify(seed_hash.as_slice(), |m| {
                    m.insert(msg_hash, SigLeaf(expires_at));
                });
                self.live_count += 1;
            }
        } else {
            let mut submap = RbTree::new();
            submap.insert(msg_hash, SigLeaf(expires_at));
            self.certified_map.insert(seed_hash, submap);
            self.live_count += 1;
        }
        self.expiration_queue.push(SigExpiration {
            expires_at,
            seed_hash,
            msg_hash,
        });
        expires_at
    }

    /// Delete one signature leaf if present; returns `true` when the certified root changed.
    pub(crate) fn delete(&mut self, seed_hash: &CertHash, msg_hash: &CertHash) -> bool {
        let mut removed = false;
        let mut is_empty = false;
        self.certified_map.modify(seed_hash.as_slice(), |m| {
            if m.get(msg_hash.as_slice()).is_some() {
                m.delete(msg_hash.as_slice());
                removed = true;
            }
            is_empty = m.is_empty();
        });
        if removed {
            self.live_count -= 1;
            if is_empty {
                self.certified_map.delete(seed_hash.as_slice());
            }
        }
        removed
    }

    /// Prune up to `max_steps` expired queue entries; returns how many leaves were removed.
    pub(crate) fn prune_expired(&mut self, now_ns: u64, max_steps: usize) -> usize {
        let mut removed = 0;
        for _ in 0..max_steps {
            let Some(next) = self.expiration_queue.peek() else {
                break;
            };
            if next.expires_at > now_ns {
                break;
            }
            let entry = self.expiration_queue.pop().expect("peeked entry");
            let matches_latest = self
                .certified_map
                .get(entry.seed_hash.as_slice())
                .and_then(|m| m.get(entry.msg_hash.as_slice()))
                .is_some_and(|leaf| leaf.0 == entry.expires_at);
            if matches_latest && self.delete(&entry.seed_hash, &entry.msg_hash) {
                removed += 1;
            }
        }
        if self.expiration_queue.is_empty() && self.expiration_queue.capacity() > 64 {
            self.expiration_queue.shrink_to_fit();
        }
        removed
    }

    /// Zero-allocation liveness test matching `cbor_signature` expiry semantics.
    pub(crate) fn contains(&self, seed_hash: &CertHash, msg_hash: &CertHash, now_ns: u64) -> bool {
        self.certified_map
            .get(seed_hash.as_slice())
            .and_then(|m| m.get(msg_hash.as_slice()))
            .is_some_and(|entry| now_ns < entry.0)
    }

    /// Encode a self-described CBOR `CanisterSig` while the witness is live.
    pub(crate) fn cbor_signature(
        &self,
        seed_hash: &CertHash,
        msg_hash: &CertHash,
        certificate: &[u8],
        now_ns: u64,
    ) -> Option<Vec<u8>> {
        let entry = self.certified_map.get(seed_hash)?.get(msg_hash)?;
        if now_ns >= entry.0 {
            return None;
        }
        let witness = self
            .certified_map
            .nested_witness(seed_hash.as_slice(), |nested| {
                nested.witness(msg_hash.as_slice())
            });
        let sig = CanisterSig {
            certificate: Bytes::new(certificate),
            tree: labeled(LABEL_SIG, witness),
        };
        // Reserve headroom for CBOR headers and the Merkle witness tree to avoid resizing once.
        let mut out = Vec::with_capacity(SELF_DESCRIBED_CBOR.len() + certificate.len() + 512);
        out.extend_from_slice(&SELF_DESCRIBED_CBOR);
        cbor2::to_vec_into(&sig, &mut out).expect("canister signature CBOR encoding");
        Some(out)
    }

    pub(crate) fn certified_root(&self) -> CertHash {
        labeled_hash(LABEL_SIG, &self.certified_map.root_hash())
    }

    pub(crate) fn len(&self) -> usize {
        self.live_count
    }

    pub(crate) fn next_expiration(&self) -> Option<u64> {
        self.expiration_queue.peek().map(|e| e.expires_at)
    }
}

pub(crate) fn hash_seed(seed: &[u8; 32]) -> CertHash {
    Sha256::digest(seed).into()
}

/// Allocation-free equivalent of domain-separated `delegation_signature_msg(pubkey, expiration, None)`.
pub(crate) fn delegation_message_hash(pubkey: &[u8], expiration: u64) -> CertHash {
    let mut leb = [0u8; 10];
    let mut len = 0;
    let mut value = expiration;
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        leb[len] = if value == 0 { byte } else { byte | 0x80 };
        len += 1;
        if value == 0 {
            break;
        }
    }
    let exp_hash: [u8; 32] = Sha256::digest(&leb[..len]).into();
    let pk_hash: [u8; 32] = Sha256::digest(pubkey).into();

    let mut rih = Sha256::new();
    rih.update(EXPIRATION_KEY_HASH);
    rih.update(exp_hash);
    rih.update(PUBKEY_KEY_HASH);
    rih.update(pk_hash);
    let message: [u8; 32] = rih.finalize().into();

    let mut domain = Sha256::new();
    domain.update([DELEGATION_SIG_DOMAIN.len() as u8]);
    domain.update(DELEGATION_SIG_DOMAIN);
    domain.update(message);
    domain.finalize().into()
}

/// DER-encoded IC canister-signature public key for a 32-byte seed.
pub(crate) fn canister_sig_public_key_der(canister: Principal, seed: &[u8; 32]) -> Vec<u8> {
    let id = canister.as_slice();
    let raw_len = 1 + id.len() + seed.len();
    debug_assert!(17 + raw_len < 128);
    let mut der = Vec::with_capacity(2 + 17 + raw_len);
    der.push(0x30);
    der.push((17 + raw_len) as u8);
    der.extend_from_slice(CANISTER_SIG_PK_DER_OID);
    der.push(0x03);
    der.push((1 + raw_len) as u8);
    der.push(0x00);
    der.push(id.len() as u8);
    der.extend_from_slice(id);
    der.extend_from_slice(seed);
    der
}
