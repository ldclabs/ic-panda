//! Optional Profile B (`pqmail-kt/1`) and Profile C (`pqmail-state/1`)
//! directory-proof verifiers and builders (Draft v0.5).
//!
//! Both profiles authenticate a domain-wide 256-level bitmap-compressed sparse
//! state tree (`O(1)` witness/quorum signing per epoch/height, zero plaintext
//! local-part exposure to witnesses).

use crate::{
    Error, MAX_CLOCK_SKEW_SECS, MAX_TRUST_PROOF_LEN, PROOF_TYPE_KT_V1, PROOF_TYPE_STATE_V1,
    Result,
    akp::{MLDSA65_PUBLIC_LEN, MLDSA65_SIGNATURE_LEN, SigningAlg},
    bundle::{
        BundlePin, BundleVerifyOptions, DirectoryProofStatus, VerifiedKeyBundle,
        check_bundle_update, verify_key_bundle,
    },
    cbor::{CborValue, decode_deterministic, encode_deterministic},
    identity::{canonicalize_domain, normalize_smtp},
    sign::verify_raw_signature,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

/// Maximum freshness age of a directory proof relative to `now` (`3600s`).
pub const MAX_PROOF_AGE_SECS: i64 = 3600;

fn sha256_parts(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

fn parent_hash(left: &[u8; 32], right: &[u8; 32]) -> [u8; 32] {
    sha256_parts(&[&[0x01], left, right])
}

/// Precomputed 256-level default empty hashes for the sparse state tree:
/// `EMPTY[0] = SHA-256(0x02)`, `EMPTY[i] = parent(EMPTY[i-1], EMPTY[i-1])`.
pub fn sparse_empty_hashes() -> &'static [[u8; 32]; 256] {
    static EMPTY: OnceLock<[[u8; 32]; 256]> = OnceLock::new();
    EMPTY.get_or_init(|| {
        let mut out = [[0u8; 32]; 256];
        out[0] = sha256_parts(&[&[0x02]]);
        for i in 1..256 {
            out[i] = parent_hash(&out[i - 1], &out[i - 1]);
        }
        out
    })
}

/// Evaluate a 256-level bitmap-compressed sparse state tree root from `leaf`
/// at `slot`, rejecting redundant default empty siblings and mismatched popcounts.
pub fn eval_sparse_root(
    leaf: &[u8; 32],
    slot: &[u8; 32],
    bitmap: &[u8; 32],
    siblings: &[[u8; 32]],
) -> Result<[u8; 32]> {
    let empty = sparse_empty_hashes();
    let mut root = *leaf;
    let mut s_idx = 0usize;
    for (i, empty_hash) in empty.iter().enumerate() {
        let byte_idx = 31 - (i / 8);
        let bit_mask = 1u8 << (i % 8);
        let has_non_empty = (bitmap[byte_idx] & bit_mask) != 0;
        let sib = if has_non_empty {
            if s_idx >= siblings.len() {
                return Err(Error::proof("encoding", "sparse bitmap exceeds sibling count"));
            }
            let s = siblings[s_idx];
            s_idx += 1;
            if &s == empty_hash {
                return Err(Error::proof(
                    "encoding",
                    "redundant default empty sibling in sparse proof",
                ));
            }
            s
        } else {
            *empty_hash
        };
        let right = (slot[byte_idx] & bit_mask) != 0;
        root = if right {
            parent_hash(&sib, &root)
        } else {
            parent_hash(&root, &sib)
        };
    }
    if s_idx != siblings.len() {
        return Err(Error::proof("encoding", "extra unused sparse siblings"));
    }
    Ok(root)
}

/// Verify an RFC 9162 Section 2.1.4.2 log consistency proof from `(old_size, old_root)`
/// to `(new_size, new_root)`.
pub fn verify_rfc9162_consistency(
    old_size: u64,
    old_root: &[u8; 32],
    new_size: u64,
    new_root: &[u8; 32],
    path: &[[u8; 32]],
) -> bool {
    if old_size == 0 || new_size <= old_size || path.is_empty() {
        return false;
    }
    let mut fn_idx = old_size - 1;
    let mut sn = new_size - 1;
    let mut nodes: Vec<[u8; 32]> = Vec::with_capacity(path.len() + 1);
    if (old_size & fn_idx) == 0 {
        nodes.push(*old_root);
    }
    nodes.extend_from_slice(path);
    while (fn_idx & 1) == 1 {
        fn_idx >>= 1;
        sn >>= 1;
    }
    let mut first = nodes[0];
    let mut second = nodes[0];
    for sibling in &nodes[1..] {
        if sn == 0 {
            return false;
        }
        if (fn_idx & 1) == 1 || fn_idx == sn {
            first = parent_hash(sibling, &first);
            second = parent_hash(sibling, &second);
            while fn_idx != 0 && (fn_idx & 1) == 0 {
                fn_idx >>= 1;
                sn >>= 1;
            }
        } else {
            second = parent_hash(&second, sibling);
        }
        fn_idx >>= 1;
        sn >>= 1;
    }
    sn == 0 && &first == old_root && &second == new_root
}

/// Configured trust root for Profile B (`pqmail-kt/1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileBTrustRoot {
    /// Canonical lowercase ASCII domain.
    pub domain: String,
    /// Log operator raw ML-DSA-65 public key (`1,952 B`).
    pub log_key: Vec<u8>,
    /// Independent witness raw ML-DSA-65 public key (`1,952 B`, distinct from `log_key`).
    pub witness_key: Vec<u8>,
    /// Derived 32-byte anchor `SHA-256(CanonicalCBOR(["pqmail/b/anchor/1", domain, log_key, witness_key]))`.
    pub anchor: [u8; 32],
}

impl ProfileBTrustRoot {
    /// Construct and validate a Profile B trust root.
    pub fn new(domain: &str, log_key: Vec<u8>, witness_key: Vec<u8>) -> Result<Self> {
        let domain = canonicalize_domain(domain)
            .map_err(|_| Error::proof("trust root", "invalid domain"))?;
        if log_key.len() != MLDSA65_PUBLIC_LEN
            || witness_key.len() != MLDSA65_PUBLIC_LEN
            || log_key == witness_key
        {
            return Err(Error::proof(
                "trust root",
                "Profile B requires two distinct 1952-byte ML-DSA-65 keys",
            ));
        }
        let anchor_preimage = encode_deterministic(&CborValue::Array(vec![
            CborValue::Text("pqmail/b/anchor/1".into()),
            CborValue::Text(domain.clone()),
            CborValue::Bytes(log_key.clone()),
            CborValue::Bytes(witness_key.clone()),
        ]))?;
        let anchor = sha256_parts(&[&anchor_preimage]);
        Ok(Self {
            domain,
            log_key,
            witness_key,
            anchor,
        })
    }
}

/// Configured trust root for Profile C (`pqmail-state/1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileCTrustRoot {
    /// Canonical lowercase ASCII domain.
    pub domain: String,
    /// Quorum threshold `1 <= threshold <= validator_keys.len()`.
    pub threshold: usize,
    /// Lexicographically sorted, unique raw ML-DSA-65 validator keys (`1..=64`).
    pub validator_keys: Vec<Vec<u8>>,
    /// Derived 32-byte anchor `SHA-256(CanonicalCBOR(["pqmail/c/anchor/1", domain, threshold, sorted_keys]))`.
    pub anchor: [u8; 32],
}

impl ProfileCTrustRoot {
    /// Construct and validate a Profile C trust root (automatically sorts keys
    /// in lexicographic byte order and rejects duplicates).
    pub fn new(domain: &str, threshold: usize, mut validator_keys: Vec<Vec<u8>>) -> Result<Self> {
        let domain = canonicalize_domain(domain)
            .map_err(|_| Error::proof("trust root", "invalid domain"))?;
        if validator_keys.is_empty()
            || validator_keys.len() > 64
            || threshold == 0
            || threshold > validator_keys.len()
        {
            return Err(Error::proof(
                "trust root",
                "invalid Profile C validator set size or threshold",
            ));
        }
        for key in &validator_keys {
            if key.len() != MLDSA65_PUBLIC_LEN {
                return Err(Error::proof(
                    "trust root",
                    "Profile C validator key must be 1952-byte ML-DSA-65",
                ));
            }
        }
        validator_keys.sort();
        for pair in validator_keys.windows(2) {
            if pair[0] == pair[1] {
                return Err(Error::proof("trust root", "duplicate Profile C validator key"));
            }
        }
        let anchor_preimage = encode_deterministic(&CborValue::Array(vec![
            CborValue::Text("pqmail/c/anchor/1".into()),
            CborValue::Text(domain.clone()),
            CborValue::from_u64(threshold as u64),
            CborValue::Array(
                validator_keys
                    .iter()
                    .map(|k| CborValue::Bytes(k.clone()))
                    .collect(),
            ),
        ]))?;
        let anchor = sha256_parts(&[&anchor_preimage]);
        Ok(Self {
            domain,
            threshold,
            validator_keys,
            anchor,
        })
    }
}

/// Verified domain-wide checkpoint persisted by a verifier across updates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryCheckpoint {
    /// 32-byte trust-root anchor.
    pub anchor: [u8; 32],
    /// Monotonic log size (Profile B) or state height (Profile C).
    pub position: u64,
    /// Authenticated log root (Profile B) or state root (Profile C).
    pub root: [u8; 32],
    /// Optional domain-wide sparse state root (populated for Profile B).
    pub state_root: Option<[u8; 32]>,
    /// Issued-at timestamp in Unix seconds.
    pub issued_at: i64,
    /// Computed slot hash for the verified mailbox.
    pub slot: [u8; 32],
    /// Canonical signed head CBOR bytes.
    pub head_cbor: Vec<u8>,
}

/// Outcome of verifying a bundle with an attached Profile B or Profile C proof.
#[derive(Debug, Clone)]
pub struct VerifiedDirectoryAttachment {
    /// Verified `PQMailKeyBundle`.
    pub bundle: VerifiedKeyBundle,
    /// Updated domain-wide checkpoint.
    pub checkpoint: DirectoryCheckpoint,
    /// Updated mailbox bundle pin (`verified = true`).
    pub bundle_pin: BundlePin,
}

fn verify_common_attached(
    wire: &[u8],
    expected_domain: &str,
    expected_proof_type: &str,
    target_smtp: &str,
    now: i64,
) -> Result<(VerifiedKeyBundle, Vec<CborValue>, i64, [u8; 32])> {
    let bundle = verify_key_bundle(wire, BundleVerifyOptions::live(now))?;
    let goal = normalize_smtp(target_smtp).map_err(|_| Error::proof("mailbox", "invalid target"))?;
    if expected_domain != goal.domain
        || bundle.identity.domain != goal.domain
        || bundle.identity.lookup_local != goal.lookup_local
    {
        return Err(Error::proof(
            "mailbox",
            "bundle mailbox does not match target or trust-root domain",
        ));
    }
    let matching: Vec<_> = bundle
        .trust_proofs
        .iter()
        .filter(|p| p.proof_type == expected_proof_type)
        .collect();
    if matching.len() != 1 {
        return Err(Error::proof(
            "profile",
            format!("expected exactly 1 {expected_proof_type} proof"),
        ));
    }
    let raw = &matching[0].proof_bytes;
    if raw.is_empty() || raw.len() > MAX_TRUST_PROOF_LEN {
        return Err(Error::proof("encoding", "invalid trust-proof length"));
    }
    let decoded = decode_deterministic(raw)
        .map_err(|e| Error::proof("encoding", format!("invalid proof CBOR: {e}")))?;
    let arr = decoded
        .as_array()
        .ok_or_else(|| Error::proof("encoding", "proof must be CBOR array"))?
        .to_vec();
    if arr.len() < 2 {
        return Err(Error::proof("encoding", "proof array too short"));
    }
    let pos = arr[0]
        .as_u64()
        .filter(|&v| v >= 1)
        .ok_or_else(|| Error::proof("encoding", "invalid proof position/height"))?;
    let _ = pos;
    let issued = arr[1]
        .as_i64()
        .filter(|&v| v >= 0)
        .ok_or_else(|| Error::proof("encoding", "invalid proof issued_at"))?;
    if issued < bundle.payload.issued_at
        || issued > now.saturating_add(MAX_CLOCK_SKEW_SECS)
        || now.saturating_sub(issued) >= MAX_PROOF_AGE_SECS
    {
        return Err(Error::proof(
            "freshness",
            "directory proof outside freshness window",
        ));
    }

    let leaf_preimage = encode_deterministic(&CborValue::Array(vec![
        CborValue::Text(bundle.payload.address.clone()),
        CborValue::from_u64(bundle.payload.bundle_version),
        CborValue::Bytes(bundle.payload_sha256.to_vec()),
    ]))?;
    let leaf = sha256_parts(&[&[0x00], &leaf_preimage]);

    Ok((bundle, arr, issued, leaf))
}

fn parse_hash_list(val: &CborValue, max_len: usize) -> Result<Vec<[u8; 32]>> {
    let arr = val
        .as_array()
        .filter(|a| a.len() <= max_len)
        .ok_or_else(|| Error::proof("encoding", "invalid hash list"))?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let h: [u8; 32] = item
            .as_bytes()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| Error::proof("encoding", "invalid 32-byte hash in list"))?;
        out.push(h);
    }
    Ok(out)
}

/// Verify a `PQMailKeyBundle` with an attached Profile B (`pqmail-kt/1`) proof.
pub fn verify_profile_b_attached(
    wire: &[u8],
    trust: &ProfileBTrustRoot,
    target_smtp: &str,
    now: i64,
    prior_checkpoint: Option<&DirectoryCheckpoint>,
    prior_pin: Option<&BundlePin>,
) -> Result<VerifiedDirectoryAttachment> {
    let (bundle, proof, issued, leaf) =
        verify_common_attached(wire, &trust.domain, PROOF_TYPE_KT_V1, target_smtp, now)?;
    if proof.len() != 8 {
        return Err(Error::proof("encoding", "b-proof must have 8 elements"));
    }
    let log_size = proof[0]
        .as_u64()
        .filter(|&v| v >= 1)
        .ok_or_else(|| Error::proof("encoding", "invalid log_size"))?;
    let bitmap: [u8; 32] = proof[2]
        .as_bytes()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| Error::proof("encoding", "invalid 32-byte bitmap"))?;
    let state_siblings = parse_hash_list(&proof[3], 256)?;
    let log_inclusion = parse_hash_list(&proof[4], 64)?;
    let log_consistency = parse_hash_list(&proof[5], 65)?;
    let log_sig = proof[6]
        .as_bytes()
        .filter(|b| b.len() == MLDSA65_SIGNATURE_LEN)
        .ok_or_else(|| Error::proof("signature", "invalid log_signature length"))?;
    let witness_sig = proof[7]
        .as_bytes()
        .filter(|b| b.len() == MLDSA65_SIGNATURE_LEN)
        .ok_or_else(|| Error::proof("signature", "invalid witness_signature length"))?;

    let slot_preimage = encode_deterministic(&CborValue::Array(vec![
        CborValue::Text("pqmail/b/slot/1".into()),
        CborValue::Bytes(trust.anchor.to_vec()),
        CborValue::Text(bundle.identity.lookup_local.clone()),
    ]))?;
    let slot = sha256_parts(&[&slot_preimage]);
    let state_root = eval_sparse_root(&leaf, &slot, &bitmap, &state_siblings)?;

    let mut log_root = sha256_parts(&[&[0x00], &state_root]);
    let mut i = 0usize;
    let mut index = log_size - 1;
    while index > 0 {
        if (index & 1) == 1 {
            if i >= log_inclusion.len() {
                return Err(Error::proof("inclusion", "truncated RFC 9162 inclusion path"));
            }
            log_root = parent_hash(&log_inclusion[i], &log_root);
            i += 1;
        }
        index >>= 1;
    }
    if i != log_inclusion.len() {
        return Err(Error::proof("inclusion", "extra RFC 9162 inclusion nodes"));
    }

    let head_cbor = encode_deterministic(&CborValue::Array(vec![
        CborValue::Text("pqmail/b/head/1".into()),
        CborValue::Bytes(trust.anchor.to_vec()),
        CborValue::from_u64(log_size),
        CborValue::Bytes(log_root.to_vec()),
        CborValue::from_i64(issued),
    ]))?;

    verify_raw_signature(SigningAlg::MlDsa65, &trust.log_key, &head_cbor, log_sig)
        .map_err(|_| Error::proof("signature", "invalid Profile B log signature"))?;
    verify_raw_signature(
        SigningAlg::MlDsa65,
        &trust.witness_key,
        &head_cbor,
        witness_sig,
    )
    .map_err(|_| Error::proof("signature", "invalid Profile B witness signature"))?;

    if let Some(prior) = prior_checkpoint {
        if prior.anchor != trust.anchor || log_size < prior.position || issued < prior.issued_at {
            return Err(Error::proof("checkpoint", "Profile B checkpoint regression"));
        }
        if log_size == prior.position && (log_root != prior.root || issued != prior.issued_at) {
            return Err(Error::proof(
                "checkpoint",
                "Profile B conflicting checkpoint at same log size",
            ));
        }
        if log_size == prior.position {
            if !log_consistency.is_empty() {
                return Err(Error::proof(
                    "consistency",
                    "unexpected consistency path for unchanged log size",
                ));
            }
        } else if !verify_rfc9162_consistency(
            prior.position,
            &prior.root,
            log_size,
            &log_root,
            &log_consistency,
        ) {
            return Err(Error::proof(
                "consistency",
                "RFC 9162 consistency proof verification failed",
            ));
        }
    } else if !log_consistency.is_empty() {
        return Err(Error::proof(
            "consistency",
            "unexpected consistency path without prior checkpoint",
        ));
    }

    if let Some(pin) = prior_pin {
        check_bundle_update(pin, &bundle, now, DirectoryProofStatus::Verified)?;
    }
    let bundle_pin = bundle.to_pin(true);
    let checkpoint = DirectoryCheckpoint {
        anchor: trust.anchor,
        position: log_size,
        root: log_root,
        state_root: Some(state_root),
        issued_at: issued,
        slot,
        head_cbor,
    };
    Ok(VerifiedDirectoryAttachment {
        bundle,
        checkpoint,
        bundle_pin,
    })
}

/// Verify a `PQMailKeyBundle` with an attached Profile C (`pqmail-state/1`) proof.
pub fn verify_profile_c_attached(
    wire: &[u8],
    trust: &ProfileCTrustRoot,
    target_smtp: &str,
    now: i64,
    prior_checkpoint: Option<&DirectoryCheckpoint>,
    prior_pin: Option<&BundlePin>,
) -> Result<VerifiedDirectoryAttachment> {
    let (bundle, proof, issued, leaf) =
        verify_common_attached(wire, &trust.domain, PROOF_TYPE_STATE_V1, target_smtp, now)?;
    if proof.len() != 5 {
        return Err(Error::proof("encoding", "c-proof must have 5 elements"));
    }
    let height = proof[0]
        .as_u64()
        .filter(|&v| v >= 1)
        .ok_or_else(|| Error::proof("encoding", "invalid height"))?;
    let bitmap: [u8; 32] = proof[2]
        .as_bytes()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| Error::proof("encoding", "invalid 32-byte bitmap"))?;
    let siblings = parse_hash_list(&proof[3], 256)?;
    let sig_arr = proof[4]
        .as_array()
        .ok_or_else(|| Error::proof("quorum", "missing validator signatures"))?;
    if sig_arr.len() < trust.threshold || sig_arr.len() > trust.validator_keys.len() {
        return Err(Error::proof(
            "quorum",
            "validator signature count does not meet threshold",
        ));
    }

    let slot_preimage = encode_deterministic(&CborValue::Array(vec![
        CborValue::Text("pqmail/c/slot/1".into()),
        CborValue::Text(trust.domain.clone()),
        CborValue::Text(bundle.identity.lookup_local.clone()),
    ]))?;
    let slot = sha256_parts(&[&slot_preimage]);
    let root = eval_sparse_root(&leaf, &slot, &bitmap, &siblings)?;

    let head_cbor = encode_deterministic(&CborValue::Array(vec![
        CborValue::Text("pqmail/c/head/1".into()),
        CborValue::Bytes(trust.anchor.to_vec()),
        CborValue::from_u64(height),
        CborValue::Bytes(root.to_vec()),
        CborValue::from_i64(issued),
    ]))?;

    let mut prev_idx: Option<usize> = None;
    for vote in sig_arr {
        let pair = vote
            .as_array()
            .filter(|a| a.len() == 2)
            .ok_or_else(|| Error::proof("encoding", "malformed c-vote"))?;
        let idx = pair[0]
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(|| Error::proof("quorum", "invalid validator index"))?;
        if idx >= trust.validator_keys.len() {
            return Err(Error::proof("quorum", "validator index out of range"));
        }
        if let Some(prev) = prev_idx
            && idx <= prev
        {
            return Err(Error::proof(
                "quorum",
                "validator indices must be strictly increasing",
            ));
        }
        prev_idx = Some(idx);
        let sig = pair[1]
            .as_bytes()
            .filter(|b| b.len() == MLDSA65_SIGNATURE_LEN)
            .ok_or_else(|| Error::proof("signature", "invalid validator signature length"))?;
        verify_raw_signature(
            SigningAlg::MlDsa65,
            &trust.validator_keys[idx],
            &head_cbor,
            sig,
        )
        .map_err(|_| Error::proof("signature", "invalid Profile C validator signature"))?;
    }

    if let Some(prior) = prior_checkpoint {
        if prior.anchor != trust.anchor || height < prior.position || issued < prior.issued_at {
            return Err(Error::proof("checkpoint", "Profile C checkpoint regression"));
        }
        if height == prior.position && (root != prior.root || issued != prior.issued_at) {
            return Err(Error::proof(
                "checkpoint",
                "Profile C conflicting checkpoint at same height",
            ));
        }
    }

    if let Some(pin) = prior_pin {
        check_bundle_update(pin, &bundle, now, DirectoryProofStatus::Verified)?;
    }
    let bundle_pin = bundle.to_pin(true);
    let checkpoint = DirectoryCheckpoint {
        anchor: trust.anchor,
        position: height,
        root,
        state_root: None,
        issued_at: issued,
        slot,
        head_cbor,
    };
    Ok(VerifiedDirectoryAttachment {
        bundle,
        checkpoint,
        bundle_pin,
    })
}
