//! Compact fixed-size and integer-keyed CBOR codecs for schema 5 stable memory.
//!
//! Integer CBOR keys are permanent schema identifiers: key 0 is reserved, existing
//! keys must never be reused, and new fields receive new positive keys.
use crate::claim::{Claim, decision_id_for};
use candid::Principal;
use cbor2::Cbor;
use dmsg_protocol::{commerce_v2::panda_application_hash, integration::panda_quote_hash};
use dmsg_runtime::storage::StableCodec;
use dmsg_types::{
    integration::*,
    integration_billing::{ProductApproval, ProductAuthorizationRequest},
    integration_membership::*,
    membership::{Beneficiary, Eligibility, MembershipInit, MembershipLimits},
    *,
};
use ic_stable_structures::{Storable, storable::Bound};
use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;
use std::borrow::Cow;

pub const HOT_FLAG_SNS_VERIFIED: u64 = 1 << 0;
pub const HOT_FLAG_PAUSED: u64 = 1 << 1;

const CLAIM_FLAG_PRODUCT_RESERVED: u8 = 1 << 0;
const CLAIM_FLAG_RESERVATION_RELEASED: u8 = 1 << 1;
const CLAIM_FLAG_HAD_DECISION: u8 = 1 << 2;
const CLAIM_FLAG_HAS_RECEIPT: u8 = 1 << 3;
const CLAIM_FLAG_HAS_RETAIN: u8 = 1 << 4;

pub const TOMBSTONE_PERMANENT: u8 = 0;
pub const TOMBSTONE_PRE_APPLY: u8 = 1;

/// Fixed 64-byte hot global counters persisted on page 127 of `memory(0)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FixedHotState {
    pub live_claims: u64,
    pub last_policy_version: u64,
    pub sns_verified_at_ms: u64,
    pub application_hour: u64,
    pub applications: u64,
    pub permanent_tombstones: u64,
    pub expirable_tombstones: u64,
    pub flags: u64,
}

impl FixedHotState {
    pub const SIZE: usize = 64;

    pub fn sns_verified(&self) -> bool {
        self.flags & HOT_FLAG_SNS_VERIFIED != 0
    }

    pub fn set_sns_verified(&mut self, verified: bool) {
        if verified {
            self.flags |= HOT_FLAG_SNS_VERIFIED;
        } else {
            self.flags &= !HOT_FLAG_SNS_VERIFIED;
        }
    }

    pub fn paused(&self) -> bool {
        self.flags & HOT_FLAG_PAUSED != 0
    }

    pub fn set_paused(&mut self, paused: bool) {
        if paused {
            self.flags |= HOT_FLAG_PAUSED;
        } else {
            self.flags &= !HOT_FLAG_PAUSED;
        }
    }
}

impl Storable for FixedHotState {
    const BOUND: Bound = Bound::Bounded {
        max_size: Self::SIZE as u32,
        is_fixed_size: true,
    };

    fn to_bytes(&self) -> Cow<'_, [u8]> {
        let mut out = [0u8; Self::SIZE];
        out[0..8].copy_from_slice(&self.live_claims.to_be_bytes());
        out[8..16].copy_from_slice(&self.last_policy_version.to_be_bytes());
        out[16..24].copy_from_slice(&self.sns_verified_at_ms.to_be_bytes());
        out[24..32].copy_from_slice(&self.application_hour.to_be_bytes());
        out[32..40].copy_from_slice(&self.applications.to_be_bytes());
        out[40..48].copy_from_slice(&self.permanent_tombstones.to_be_bytes());
        out[48..56].copy_from_slice(&self.expirable_tombstones.to_be_bytes());
        out[56..64].copy_from_slice(&self.flags.to_be_bytes());
        Cow::Owned(out.to_vec())
    }

    fn into_bytes(self) -> Vec<u8> {
        self.to_bytes().into_owned()
    }

    fn from_bytes(bytes: Cow<'_, [u8]>) -> Self {
        let b: &[u8; Self::SIZE] = bytes.as_ref().try_into().expect("hot state bytes");
        Self {
            live_claims: u64::from_be_bytes(b[0..8].try_into().unwrap()),
            last_policy_version: u64::from_be_bytes(b[8..16].try_into().unwrap()),
            sns_verified_at_ms: u64::from_be_bytes(b[16..24].try_into().unwrap()),
            application_hour: u64::from_be_bytes(b[24..32].try_into().unwrap()),
            applications: u64::from_be_bytes(b[32..40].try_into().unwrap()),
            permanent_tombstones: u64::from_be_bytes(b[40..48].try_into().unwrap()),
            expirable_tombstones: u64::from_be_bytes(b[48..56].try_into().unwrap()),
            flags: u64::from_be_bytes(b[56..64].try_into().unwrap()),
        }
    }
}

fn status_to_u8(s: &PandaClaimStatus) -> u8 {
    match s {
        PandaClaimStatus::Checking => 0,
        PandaClaimStatus::Applying => 1,
        PandaClaimStatus::Active => 2,
        PandaClaimStatus::Terminated => 3,
        PandaClaimStatus::Cancelled => 4,
        PandaClaimStatus::Rejected => 5,
        PandaClaimStatus::Released => 6,
    }
}

fn u8_to_status(v: u8) -> PandaClaimStatus {
    match v {
        0 => PandaClaimStatus::Checking,
        1 => PandaClaimStatus::Applying,
        2 => PandaClaimStatus::Active,
        3 => PandaClaimStatus::Terminated,
        4 => PandaClaimStatus::Cancelled,
        5 => PandaClaimStatus::Rejected,
        6 => PandaClaimStatus::Released,
        _ => panic!("invalid claim status tag {v}"),
    }
}

fn eligibility_to_u8(e: &Eligibility) -> u8 {
    match e {
        Eligibility::Unverifiable => 0,
        Eligibility::Ineligible => 1,
        Eligibility::Eligible => 2,
    }
}

fn u8_to_eligibility(v: u8) -> Eligibility {
    match v {
        0 => Eligibility::Unverifiable,
        1 => Eligibility::Ineligible,
        2 => Eligibility::Eligible,
        _ => panic!("invalid eligibility tag {v}"),
    }
}

fn pack_principal(p: Principal) -> (u8, [u8; 29]) {
    let slice = p.as_slice();
    let mut buf = [0u8; 29];
    buf[..slice.len()].copy_from_slice(slice);
    (slice.len() as u8, buf)
}

fn unpack_principal(len: u8, buf: &[u8; 29]) -> Principal {
    let n = usize::from(len);
    assert!(n <= 29, "invalid principal length {n}");
    Principal::from_slice(&buf[..n])
}

/// Fixed 204-byte hot claim record stored in `CLAIM_HOT` (`memory(12)`).
/// Allows `inspect_message`, caller authorization, SNS qualification, expiry,
/// and routine lease renewal without CBOR decoding or rewriting `CLAIM_COLD`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FixedClaimHot {
    pub status: u8,
    pub eligibility: u8,
    pub flags: u8,
    pub actor_len: u8,
    pub adapter_len: u8,
    pub home_idx: u16,
    pub unverifiable_streak: u16,
    pub actor: [u8; 29],
    pub adapter: [u8; 29],
    pub neuron_id: [u8; 32],
    pub required_stake_e8s: u128,
    pub expires_at_ms: u64,
    pub application_deadline_ms: u64,
    pub observed_at_ms: u64,
    pub valid_until_ms: u64,
    pub lease_revision: u64,
    pub max_issued_lease_ms: u64,
    pub committed_until_ms: u64,
    pub generation: u64,
    pub retain_until_ms: u64,
    pub cert_observed_at_ms: u64,
    pub cert_valid_until_ms: u64,
    pub cert_lease_revision: u64,
}

impl FixedClaimHot {
    pub const SIZE: usize = 211;
    pub const UNKNOWN_HOME_IDX: u16 = u16::MAX;

    pub fn from_claim(c: &Claim, home_idx: Option<u16>) -> Self {
        let mut flags = 0u8;
        if c.product_reserved {
            flags |= CLAIM_FLAG_PRODUCT_RESERVED;
        }
        if c.reservation_released {
            flags |= CLAIM_FLAG_RESERVATION_RELEASED;
        }
        if c.had_decision {
            flags |= CLAIM_FLAG_HAD_DECISION;
        }
        if c.view.receipt.is_some() {
            flags |= CLAIM_FLAG_HAS_RECEIPT;
        }
        if c.retain_until_ms.is_some() {
            flags |= CLAIM_FLAG_HAS_RETAIN;
        }
        let (actor_len, actor) = pack_principal(c.view.terms.actor);
        let (adapter_len, adapter) = pack_principal(c.view.terms.offer.adapter);
        Self {
            status: status_to_u8(&c.view.status),
            eligibility: eligibility_to_u8(&c.view.eligibility),
            flags,
            actor_len,
            adapter_len,
            home_idx: home_idx.unwrap_or(Self::UNKNOWN_HOME_IDX),
            unverifiable_streak: c.unverifiable_streak,
            actor,
            adapter,
            neuron_id: c.view.terms.neuron_id.into_array(),
            required_stake_e8s: c.view.terms.quote.required_stake_e8s,
            expires_at_ms: c.view.terms.offer.expires_at_ms,
            application_deadline_ms: c.view.terms.quote.application_deadline_ms,
            observed_at_ms: c.view.observed_at_ms,
            valid_until_ms: c.view.valid_until_ms,
            lease_revision: c.view.lease_revision,
            max_issued_lease_ms: c.max_issued_lease_ms,
            committed_until_ms: c.view.committed_until_ms,
            generation: c.generation,
            retain_until_ms: c.retain_until_ms.unwrap_or(0),
            cert_observed_at_ms: c.cert_observed_at_ms,
            cert_valid_until_ms: c.cert_valid_until_ms,
            cert_lease_revision: c.cert_lease_revision,
        }
    }

    pub fn status(&self) -> PandaClaimStatus {
        u8_to_status(self.status)
    }

    pub fn set_status(&mut self, s: &PandaClaimStatus) {
        self.status = status_to_u8(s);
    }

    pub fn eligibility(&self) -> Eligibility {
        u8_to_eligibility(self.eligibility)
    }

    pub fn set_eligibility(&mut self, e: &Eligibility) {
        self.eligibility = eligibility_to_u8(e);
    }

    pub fn actor_principal(&self) -> Principal {
        unpack_principal(self.actor_len, &self.actor)
    }

    pub fn adapter_principal(&self) -> Principal {
        unpack_principal(self.adapter_len, &self.adapter)
    }

    pub fn product_reserved(&self) -> bool {
        self.flags & CLAIM_FLAG_PRODUCT_RESERVED != 0
    }

    pub fn reservation_released(&self) -> bool {
        self.flags & CLAIM_FLAG_RESERVATION_RELEASED != 0
    }

    pub fn had_decision(&self) -> bool {
        self.flags & CLAIM_FLAG_HAD_DECISION != 0
    }

    pub fn retain_until(&self) -> Option<u64> {
        (self.flags & CLAIM_FLAG_HAS_RETAIN != 0).then_some(self.retain_until_ms)
    }

    pub fn set_retain_until(&mut self, until: u64) {
        self.flags |= CLAIM_FLAG_HAS_RETAIN;
        self.retain_until_ms = until;
    }

    pub fn holds(&self) -> bool {
        crate::claim::status_holds(&self.status())
    }

    pub fn release_at(&self) -> Option<u64> {
        crate::claim::release_deadline(
            &self.status(),
            self.application_deadline_ms,
            self.committed_until_ms,
            self.max_issued_lease_ms,
            self.observed_at_ms,
        )
    }

    pub fn sync_cert_snapshot(&mut self) {
        self.cert_observed_at_ms = self.observed_at_ms;
        self.cert_valid_until_ms = self.valid_until_ms;
        self.cert_lease_revision = self.lease_revision;
    }
}

impl Storable for FixedClaimHot {
    const BOUND: Bound = Bound::Bounded {
        max_size: Self::SIZE as u32,
        is_fixed_size: true,
    };

    fn to_bytes(&self) -> Cow<'_, [u8]> {
        let mut out = [0u8; Self::SIZE];
        out[0] = self.status;
        out[1] = self.eligibility;
        out[2] = self.flags;
        out[3] = self.actor_len;
        out[4] = self.adapter_len;
        out[5..7].copy_from_slice(&self.home_idx.to_be_bytes());
        out[7..9].copy_from_slice(&self.unverifiable_streak.to_be_bytes());
        out[9..38].copy_from_slice(&self.actor);
        out[38..67].copy_from_slice(&self.adapter);
        out[67..99].copy_from_slice(&self.neuron_id);
        out[99..115].copy_from_slice(&self.required_stake_e8s.to_be_bytes());
        out[115..123].copy_from_slice(&self.expires_at_ms.to_be_bytes());
        out[123..131].copy_from_slice(&self.application_deadline_ms.to_be_bytes());
        out[131..139].copy_from_slice(&self.observed_at_ms.to_be_bytes());
        out[139..147].copy_from_slice(&self.valid_until_ms.to_be_bytes());
        out[147..155].copy_from_slice(&self.lease_revision.to_be_bytes());
        out[155..163].copy_from_slice(&self.max_issued_lease_ms.to_be_bytes());
        out[163..171].copy_from_slice(&self.committed_until_ms.to_be_bytes());
        out[171..179].copy_from_slice(&self.generation.to_be_bytes());
        out[179..187].copy_from_slice(&self.retain_until_ms.to_be_bytes());
        out[187..195].copy_from_slice(&self.cert_observed_at_ms.to_be_bytes());
        out[195..203].copy_from_slice(&self.cert_valid_until_ms.to_be_bytes());
        out[203..211].copy_from_slice(&self.cert_lease_revision.to_be_bytes());
        Cow::Owned(out.to_vec())
    }

    fn into_bytes(self) -> Vec<u8> {
        self.to_bytes().into_owned()
    }

    fn from_bytes(bytes: Cow<'_, [u8]>) -> Self {
        let b: &[u8; Self::SIZE] = bytes.as_ref().try_into().expect("claim hot bytes");
        Self {
            status: b[0],
            eligibility: b[1],
            flags: b[2],
            actor_len: b[3],
            adapter_len: b[4],
            home_idx: u16::from_be_bytes(b[5..7].try_into().unwrap()),
            unverifiable_streak: u16::from_be_bytes(b[7..9].try_into().unwrap()),
            actor: b[9..38].try_into().unwrap(),
            adapter: b[38..67].try_into().unwrap(),
            neuron_id: b[67..99].try_into().unwrap(),
            required_stake_e8s: u128::from_be_bytes(b[99..115].try_into().unwrap()),
            expires_at_ms: u64::from_be_bytes(b[115..123].try_into().unwrap()),
            application_deadline_ms: u64::from_be_bytes(b[123..131].try_into().unwrap()),
            observed_at_ms: u64::from_be_bytes(b[131..139].try_into().unwrap()),
            valid_until_ms: u64::from_be_bytes(b[139..147].try_into().unwrap()),
            lease_revision: u64::from_be_bytes(b[147..155].try_into().unwrap()),
            max_issued_lease_ms: u64::from_be_bytes(b[155..163].try_into().unwrap()),
            committed_until_ms: u64::from_be_bytes(b[163..171].try_into().unwrap()),
            generation: u64::from_be_bytes(b[171..179].try_into().unwrap()),
            retain_until_ms: u64::from_be_bytes(b[179..187].try_into().unwrap()),
            cert_observed_at_ms: u64::from_be_bytes(b[187..195].try_into().unwrap()),
            cert_valid_until_ms: u64::from_be_bytes(b[195..203].try_into().unwrap()),
            cert_lease_revision: u64::from_be_bytes(b[203..211].try_into().unwrap()),
        }
    }
}

/// Fixed 65-byte neuron occupancy list holding at most two claims (current + contiguous next).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FixedNeuronRefs {
    pub count: u8,
    pub ids: [[u8; 32]; 2],
}

impl FixedNeuronRefs {
    pub const SIZE: usize = 65;

    pub fn as_slice(&self) -> &[[u8; 32]] {
        &self.ids[..usize::from(self.count)]
    }

    pub fn push(&mut self, id: [u8; 32]) {
        if self.as_slice().contains(&id) {
            return;
        }
        assert!(self.count < 2, "neuron occupancy exceeds two claims");
        self.ids[usize::from(self.count)] = id;
        self.count += 1;
    }

    pub fn retain_not(&mut self, id: [u8; 32]) {
        let mut out = [[0u8; 32]; 2];
        let mut n = 0u8;
        for &existing in self.as_slice() {
            if existing != id {
                out[usize::from(n)] = existing;
                n += 1;
            }
        }
        self.ids = out;
        self.count = n;
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }
}

impl Storable for FixedNeuronRefs {
    const BOUND: Bound = Bound::Bounded {
        max_size: Self::SIZE as u32,
        is_fixed_size: true,
    };

    fn to_bytes(&self) -> Cow<'_, [u8]> {
        let mut out = [0u8; Self::SIZE];
        out[0] = self.count;
        out[1..33].copy_from_slice(&self.ids[0]);
        out[33..65].copy_from_slice(&self.ids[1]);
        Cow::Owned(out.to_vec())
    }

    fn into_bytes(self) -> Vec<u8> {
        self.to_bytes().into_owned()
    }

    fn from_bytes(bytes: Cow<'_, [u8]>) -> Self {
        let b: &[u8; Self::SIZE] = bytes.as_ref().try_into().expect("neuron refs bytes");
        assert!(b[0] <= 2, "corrupt neuron refs count {}", b[0]);
        Self {
            count: b[0],
            ids: [b[1..33].try_into().unwrap(), b[33..65].try_into().unwrap()],
        }
    }
}

/// Fixed 41-byte tombstone entry in `TOMBSTONES_V2` (`memory(18)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FixedTombstone {
    pub app_hash: [u8; 32],
    /// `0` for permanent post-`Applying` tombstones; Unix ms expiry for pre-`Applying`.
    pub expires_at_ms: u64,
    pub kind: u8,
}

impl FixedTombstone {
    pub const SIZE: usize = 41;

    pub fn permanent(app_hash: Hash) -> Self {
        Self {
            app_hash: app_hash.into_array(),
            expires_at_ms: 0,
            kind: TOMBSTONE_PERMANENT,
        }
    }

    pub fn pre_apply(app_hash: Hash, expires_at_ms: u64) -> Self {
        Self {
            app_hash: app_hash.into_array(),
            expires_at_ms,
            kind: TOMBSTONE_PRE_APPLY,
        }
    }

    pub fn is_expirable(&self) -> bool {
        self.kind == TOMBSTONE_PRE_APPLY
    }
}

impl Storable for FixedTombstone {
    const BOUND: Bound = Bound::Bounded {
        max_size: Self::SIZE as u32,
        is_fixed_size: true,
    };

    fn to_bytes(&self) -> Cow<'_, [u8]> {
        let mut out = [0u8; Self::SIZE];
        out[0..32].copy_from_slice(&self.app_hash);
        out[32..40].copy_from_slice(&self.expires_at_ms.to_be_bytes());
        out[40] = self.kind;
        Cow::Owned(out.to_vec())
    }

    fn into_bytes(self) -> Vec<u8> {
        self.to_bytes().into_owned()
    }

    fn from_bytes(bytes: Cow<'_, [u8]>) -> Self {
        let b: &[u8; Self::SIZE] = bytes.as_ref().try_into().expect("tombstone bytes");
        Self {
            app_hash: b[0..32].try_into().unwrap(),
            expires_at_ms: u64::from_be_bytes(b[32..40].try_into().unwrap()),
            kind: b[40],
        }
    }
}

/// Bounded stack-backed key `[principal_len: u8, principal_bytes.., claim_id: 32]` (max 62 B).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReaderKey {
    len: u8,
    bytes: [u8; 62],
}

impl ReaderKey {
    pub const MAX_SIZE: usize = 62;

    pub fn new(reader: Principal, claim_id: [u8; 32]) -> Self {
        let p = reader.as_slice();
        let total = 1 + p.len() + 32;
        let mut bytes = [0u8; Self::MAX_SIZE];
        bytes[0] = p.len() as u8;
        bytes[1..1 + p.len()].copy_from_slice(p);
        bytes[1 + p.len()..total].copy_from_slice(&claim_id);
        Self {
            len: total as u8,
            bytes,
        }
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.bytes[..usize::from(self.len)]
    }

    pub fn claim_id(&self) -> Hash {
        let s = self.as_slice();
        Hash::new(s[s.len() - 32..].try_into().expect("reader claim id"))
    }
}

impl Ord for ReaderKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.as_slice().cmp(other.as_slice())
    }
}

impl PartialOrd for ReaderKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Storable for ReaderKey {
    const BOUND: Bound = Bound::Bounded {
        max_size: Self::MAX_SIZE as u32,
        is_fixed_size: false,
    };

    fn to_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Borrowed(self.as_slice())
    }

    fn into_bytes(self) -> Vec<u8> {
        self.as_slice().to_vec()
    }

    fn from_bytes(bytes: Cow<'_, [u8]>) -> Self {
        assert!(
            bytes.len() >= 33 && bytes.len() <= Self::MAX_SIZE,
            "invalid reader key len {}",
            bytes.len()
        );
        let mut buf = [0u8; Self::MAX_SIZE];
        buf[..bytes.len()].copy_from_slice(&bytes);
        Self {
            len: bytes.len() as u8,
            bytes: buf,
        }
    }
}

/// Packed `(timestamp_ms, claim_id)` key for `EXPIRATIONS_V2`, `RETENTION_V2`, and `TOMBSTONE_EXPIRY`.
pub fn time_key(at: u64, id: [u8; 32]) -> [u8; 40] {
    let mut out = [0u8; 40];
    out[0..8].copy_from_slice(&at.to_be_bytes());
    out[8..40].copy_from_slice(&id);
    out
}

pub fn time_key_claim_id(key: &[u8; 40]) -> Hash {
    Hash::new(key[8..40].try_into().unwrap())
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct CompactProductApproval {
    #[cbor(key = 1)]
    pub approval_id: Hash,
    #[cbor(key = 2)]
    pub operator: Principal,
    #[cbor(key = 3)]
    pub approved_at_ms: u64,
    #[cbor(key = 4)]
    pub expires_at_ms: u64,
    /// Only encoded when deviating from default (`COMMERCE_VERSION`).
    #[cbor(key = 5)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u16>,
    /// Only encoded when deviating from `offer_hash`.
    #[cbor(key = 6)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offer_hash: Option<Hash>,
    /// Only encoded when deviating from `SettlementMethod::Panda`.
    #[cbor(key = 7)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<SettlementMethod>,
}

/// Deduplicated authorization payload stored only while reservation/release is pending.
/// Fields equal to `terms` / `offer` are omitted and reconstructed on read.
#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct CompactAuthorization {
    #[cbor(key = 1)]
    pub app_config_version: u64,
    #[cbor(key = 2)]
    pub origin: String,
    #[cbor(key = 3)]
    pub nonce: Hash,
    #[cbor(key = 4)]
    pub expires_at_ms: u64,
    #[cbor(key = 5)]
    pub approval_id: Hash,
    #[cbor(key = 6)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product_approval: Option<CompactProductApproval>,
    /// Populated only for legacy/test fixtures where `action_digest != panda_application_hash(terms)`.
    #[cbor(key = 7)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_digest_override: Option<Hash>,
    /// Populated only for legacy/test fixtures where `account_approval.service != terms.home_membership`.
    #[cbor(key = 8)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_override: Option<Principal>,
    /// Populated only for legacy/test fixtures where `account_approval.actor != terms.actor`.
    #[cbor(key = 9)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_override: Option<Principal>,
    /// Populated only for legacy/test fixtures where `account_approval.operation_id != offer.operation_id`.
    #[cbor(key = 10)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id_override: Option<Hash>,
    /// Populated only when `authorization.offer != terms.offer` (defensive for arbitrary unit fixtures).
    #[cbor(key = 11)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_override: Option<ByteBuf>,
}

/// Deduplicated pending `ProductDecision` stored only while `status == Applying`.
#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct CompactPendingDecision {
    #[cbor(key = 1)]
    pub decided_at_ms: u64,
    #[cbor(key = 2)]
    pub apply_by_ms: u64,
    #[cbor(key = 3)]
    pub lease_until_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct CompactReceipt {
    #[cbor(key = 1)]
    pub decision_hash: Hash,
    #[cbor(key = 2)]
    pub applied_at_ms: u64,
    /// `Some((business_revision, contract_id))` for `Applied`; `None` for `Rejected`.
    #[cbor(key = 3)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub business_revision: Option<u64>,
    #[cbor(key = 4)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_id: Option<Hash>,
    #[cbor(key = 5)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection: Option<ProductRejection>,
}

/// Compact cold claim record persisted in `CLAIM_COLD` (`memory(13)`).
/// Never rewritten during routine `Active`/`Eligible` lease renewals.
#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct ClaimCold {
    #[cbor(key = 1)]
    pub approving_account: AccountId,
    #[cbor(key = 2)]
    pub app_id: String,
    #[cbor(key = 3)]
    pub product_id: String,
    #[cbor(key = 4)]
    pub offer_id: Hash,
    #[cbor(key = 5)]
    pub operation_id: Hash,
    #[cbor(key = 6)]
    pub authority_canister: Principal,
    #[cbor(key = 7)]
    pub subject_schema: String,
    #[cbor(key = 8)]
    pub subject_bytes: ByteBuf,
    #[cbor(key = 9)]
    pub quote_authority: Principal,
    #[cbor(key = 10)]
    pub sku: String,
    #[cbor(key = 11)]
    pub product_terms_hash: Hash,
    #[cbor(key = 12)]
    pub expected_business_revision: u64,
    #[cbor(key = 13)]
    pub amount_usd_micros: u128,
    #[cbor(key = 14)]
    pub starts_at_ms: u64,
    #[cbor(key = 15)]
    pub issued_at_ms: u64,
    #[cbor(key = 16)]
    pub accept_by_ms: u64,
    /// Bitmask: bit 0 = Cash, bit 1 = Panda; order tag bit 2 = Panda before Cash.
    #[cbor(key = 17)]
    pub methods_mask: u8,
    #[cbor(key = 18)]
    pub quoted_at_ms: u64,
    #[cbor(key = 19)]
    pub offer_hash: Hash,
    #[cbor(key = 20)]
    pub policy_version: u64,
    #[cbor(key = 21)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<CompactReceipt>,
    #[cbor(key = 22)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorization: Option<CompactAuthorization>,
    #[cbor(key = 23)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_decision: Option<CompactPendingDecision>,
    /// Only encoded when `user_home` was not indexed in `commerce_homes` (e.g. unit fixtures).
    #[cbor(key = 24)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_home_override: Option<Principal>,
    /// Only encoded when `terms.home_membership != canister_self()` (e.g. host unit fixtures).
    #[cbor(key = 25)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_membership_override: Option<Principal>,
    /// Only encoded when `terms.sns_governance != config.init.governance` (e.g. unit fixtures).
    #[cbor(key = 26)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sns_governance_override: Option<Principal>,
    /// Only encoded when `offer.environment != config.init.environment` (e.g. unit fixtures).
    #[cbor(key = 27)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_override: Option<Environment>,
    /// Fallback inline policy only when archive lookup doesn't match (never used on live writes).
    #[cbor(key = 28)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_override: Option<ArchivedPolicyRepr>,
}

impl StableCodec for ClaimCold {
    type Repr = Self;

    fn to_repr(&self) -> Self::Repr {
        self.clone()
    }

    fn from_repr(repr: Self::Repr) -> Self {
        repr
    }
}

fn encode_methods(methods: &[SettlementMethod]) -> u8 {
    match methods {
        [SettlementMethod::Cash] => 1,
        [SettlementMethod::Panda] => 2,
        [SettlementMethod::Cash, SettlementMethod::Panda] => 3,
        [SettlementMethod::Panda, SettlementMethod::Cash] => 7,
        _ => panic!("unsupported settlement methods {methods:?}"),
    }
}

fn decode_methods(mask: u8) -> Vec<SettlementMethod> {
    match mask {
        1 => vec![SettlementMethod::Cash],
        2 => vec![SettlementMethod::Panda],
        3 => vec![SettlementMethod::Cash, SettlementMethod::Panda],
        7 => vec![SettlementMethod::Panda, SettlementMethod::Cash],
        _ => panic!("invalid settlement methods mask {mask}"),
    }
}

impl ClaimCold {
    pub fn from_claim(
        c: &Claim,
        self_id: Option<Principal>,
        init: &MembershipInit,
        home_idx: Option<u16>,
        policy_matches_archive: bool,
    ) -> Self {
        let t = &c.view.terms;
        let o = &t.offer;
        let receipt = c.view.receipt.as_ref().map(|r| match &r.outcome {
            ProductOutcome::Applied {
                business_revision,
                contract_id,
                ..
            } => CompactReceipt {
                decision_hash: r.decision_hash,
                applied_at_ms: r.applied_at_ms,
                business_revision: Some(*business_revision),
                contract_id: Some(*contract_id),
                rejection: None,
            },
            ProductOutcome::Rejected { reason } => CompactReceipt {
                decision_hash: r.decision_hash,
                applied_at_ms: r.applied_at_ms,
                business_revision: None,
                contract_id: None,
                rejection: Some(reason.clone()),
            },
        });
        let authorization = c.authorization.as_ref().map(|a| {
            let ap = &a.account_approval;
            let exact_common = a.offer == *o
                && a.user_home == t.user_home
                && ap.version == INTEGRATION_VERSION
                && ap.environment == o.environment
                && ap.app_id == o.app_id
                && ap.approving_account == t.approving_account
                && ap.beneficiary == o.beneficiary
                && ap.purpose == ApprovalPurpose::PandaSubscription;
            if !exact_common {
                return CompactAuthorization {
                    app_config_version: ap.app_config_version,
                    origin: String::new(),
                    nonce: Hash::new([0; 32]),
                    expires_at_ms: 0,
                    approval_id: a.approval_id,
                    product_approval: None,
                    action_digest_override: None,
                    service_override: None,
                    actor_override: None,
                    operation_id_override: None,
                    raw_override: Some(cbor2::to_vec(a).expect("auth encoding").into()),
                };
            }
            let expected_digest = panda_application_hash(t);
            CompactAuthorization {
                app_config_version: ap.app_config_version,
                origin: ap.origin.clone(),
                nonce: ap.nonce,
                expires_at_ms: ap.expires_at_ms,
                approval_id: a.approval_id,
                product_approval: a
                    .product_approval
                    .as_ref()
                    .map(|pa| CompactProductApproval {
                        approval_id: pa.approval_id,
                        operator: pa.operator,
                        approved_at_ms: pa.approved_at_ms,
                        expires_at_ms: pa.expires_at_ms,
                        version: (pa.version != COMMERCE_VERSION).then_some(pa.version),
                        offer_hash: (pa.offer_hash != t.quote.offer_hash).then_some(pa.offer_hash),
                        method: (pa.method != SettlementMethod::Panda).then(|| pa.method.clone()),
                    }),
                action_digest_override: (ap.action_digest != expected_digest)
                    .then_some(ap.action_digest),
                service_override: (ap.service != t.home_membership).then_some(ap.service),
                actor_override: (ap.actor != t.actor).then_some(ap.actor),
                operation_id_override: (ap.operation_id != o.operation_id)
                    .then_some(ap.operation_id),
                raw_override: None,
            }
        });
        let pending_decision = c.decision.as_ref().map(|d| {
            let SettlementSource::Panda { lease_until_ms, .. } = d.source else {
                panic!("non-panda decision stored in membership");
            };
            CompactPendingDecision {
                decided_at_ms: d.decided_at_ms,
                apply_by_ms: d.apply_by_ms,
                lease_until_ms,
            }
        });
        Self {
            approving_account: t.approving_account,
            app_id: o.app_id.clone(),
            product_id: o.product_id.clone(),
            offer_id: o.offer_id,
            operation_id: o.operation_id,
            authority_canister: o.beneficiary.authority_canister,
            subject_schema: o.beneficiary.subject_schema.clone(),
            subject_bytes: o.beneficiary.subject_bytes.clone(),
            quote_authority: o.quote_authority,
            sku: o.sku.clone(),
            product_terms_hash: o.product_terms_hash,
            expected_business_revision: o.expected_business_revision,
            amount_usd_micros: o.amount_usd_micros,
            starts_at_ms: o.starts_at_ms,
            issued_at_ms: o.issued_at_ms,
            accept_by_ms: o.accept_by_ms,
            methods_mask: encode_methods(&o.allowed_settlement_methods),
            quoted_at_ms: t.quote.quoted_at_ms,
            offer_hash: t.quote.offer_hash,
            policy_version: t.quote.policy.policy_version,
            receipt,
            authorization,
            pending_decision,
            user_home_override: home_idx.is_none().then_some(t.user_home),
            home_membership_override: (self_id != Some(t.home_membership))
                .then_some(t.home_membership),
            sns_governance_override: (t.sns_governance != init.governance)
                .then_some(t.sns_governance),
            environment_override: (o.environment != init.environment)
                .then(|| o.environment.clone()),
            policy_override: (!policy_matches_archive)
                .then(|| ArchivedPolicy::new(t.quote.policy.clone(), false).to_repr()),
        }
    }

    pub fn beneficiary(&self) -> Beneficiary {
        Beneficiary {
            product_id: self.product_id.clone(),
            authority_canister: self.authority_canister,
            subject_schema: self.subject_schema.clone(),
            subject_bytes: self.subject_bytes.clone(),
        }
    }

    pub fn home_membership(&self, self_id: Option<Principal>) -> Principal {
        self.home_membership_override
            .or(self_id)
            .expect("home_membership")
    }

    pub fn into_claim(
        self,
        claim_id: Hash,
        hot: &FixedClaimHot,
        self_id: Option<Principal>,
        init: &MembershipInit,
        homes: &[CommerceHome],
        lookup_policy: impl FnOnce(u64) -> Option<PandaRatePolicy>,
    ) -> Claim {
        let user_home = self.user_home_override.unwrap_or_else(|| {
            homes
                .get(usize::from(hot.home_idx))
                .expect("indexed commerce home")
                .user_home
        });
        let home_membership = self
            .home_membership_override
            .or(self_id)
            .expect("home_membership");
        let sns_governance = self.sns_governance_override.unwrap_or(init.governance);
        let environment = self
            .environment_override
            .unwrap_or_else(|| init.environment.clone());
        let adapter = hot.adapter_principal();
        let actor = hot.actor_principal();
        let policy = self
            .policy_override
            .map(|p| ArchivedPolicy::from_repr(p).policy)
            .or_else(|| lookup_policy(self.policy_version))
            .expect("archived rate policy");
        let offer = BillingOffer {
            version: COMMERCE_VERSION,
            environment: environment.clone(),
            app_id: self.app_id,
            product_id: self.product_id.clone(),
            offer_id: self.offer_id,
            operation_id: self.operation_id,
            beneficiary: Beneficiary {
                product_id: self.product_id,
                authority_canister: self.authority_canister,
                subject_schema: self.subject_schema,
                subject_bytes: self.subject_bytes,
            },
            quote_authority: self.quote_authority,
            adapter,
            sku: self.sku,
            product_terms_hash: self.product_terms_hash,
            expected_business_revision: self.expected_business_revision,
            amount_usd_micros: self.amount_usd_micros,
            starts_at_ms: self.starts_at_ms,
            expires_at_ms: hot.expires_at_ms,
            issued_at_ms: self.issued_at_ms,
            accept_by_ms: self.accept_by_ms,
            allowed_settlement_methods: decode_methods(self.methods_mask),
        };
        let quote = PandaQuote {
            version: COMMERCE_VERSION,
            offer_hash: self.offer_hash,
            policy,
            required_stake_e8s: hot.required_stake_e8s,
            quoted_at_ms: self.quoted_at_ms,
            application_deadline_ms: hot.application_deadline_ms,
            committed_until_ms: hot.expires_at_ms,
        };
        let terms = PandaApplicationTerms {
            home_membership,
            user_home,
            approving_account: self.approving_account,
            actor,
            sns_governance,
            neuron_id: Hash::new(hot.neuron_id),
            offer,
            quote,
        };
        let decision_id = decision_id_for(claim_id);
        let receipt = self.receipt.map(|r| ProductReceipt {
            version: COMMERCE_VERSION,
            decision_id,
            decision_hash: r.decision_hash,
            adapter,
            outcome: match (r.business_revision, r.contract_id, r.rejection) {
                (Some(business_revision), Some(contract_id), None) => ProductOutcome::Applied {
                    business_revision,
                    contract_id,
                    committed_until_ms: hot.expires_at_ms,
                },
                (None, None, Some(reason)) => ProductOutcome::Rejected { reason },
                _ => panic!("corrupt compact receipt"),
            },
            applied_at_ms: r.applied_at_ms,
        });
        let authorization = self.authorization.map(|a| {
            if let Some(raw) = a.raw_override {
                return cbor2::from_slice(&raw).expect("raw authorization");
            }
            let action_digest = a
                .action_digest_override
                .unwrap_or_else(|| panda_application_hash(&terms));
            ProductAuthorizationRequest {
                offer: terms.offer.clone(),
                account_approval: ApplicationApproval {
                    version: INTEGRATION_VERSION,
                    environment: terms.offer.environment.clone(),
                    app_id: terms.offer.app_id.clone(),
                    app_config_version: a.app_config_version,
                    origin: a.origin,
                    approving_account: terms.approving_account,
                    service: a.service_override.unwrap_or(terms.home_membership),
                    beneficiary: terms.offer.beneficiary.clone(),
                    actor: a.actor_override.unwrap_or(terms.actor),
                    purpose: ApprovalPurpose::PandaSubscription,
                    action_digest,
                    operation_id: a.operation_id_override.unwrap_or(terms.offer.operation_id),
                    nonce: a.nonce,
                    expires_at_ms: a.expires_at_ms,
                },
                user_home: terms.user_home,
                approval_id: a.approval_id,
                product_approval: a.product_approval.map(|pa| ProductApproval {
                    version: pa.version.unwrap_or(COMMERCE_VERSION),
                    approval_id: pa.approval_id,
                    offer_hash: pa.offer_hash.unwrap_or(terms.quote.offer_hash),
                    operator: pa.operator,
                    method: pa.method.unwrap_or(SettlementMethod::Panda),
                    approved_at_ms: pa.approved_at_ms,
                    expires_at_ms: pa.expires_at_ms,
                }),
            }
        });
        let decision = self.pending_decision.map(|d| ProductDecision {
            version: COMMERCE_VERSION,
            offer: terms.offer.clone(),
            decision_id,
            source: SettlementSource::Panda {
                claim_id,
                quote_hash: panda_quote_hash(&terms.quote),
                committed_until_ms: terms.quote.committed_until_ms,
                lease_until_ms: d.lease_until_ms,
            },
            decided_at_ms: d.decided_at_ms,
            apply_by_ms: d.apply_by_ms,
        });
        Claim {
            view: PandaClaimView {
                version: COMMERCE_VERSION,
                claim_id,
                terms,
                status: hot.status(),
                eligibility: hot.eligibility(),
                observed_at_ms: hot.observed_at_ms,
                valid_until_ms: hot.valid_until_ms,
                lease_revision: hot.lease_revision,
                cooling_until_ms: None,
                committed_until_ms: hot.committed_until_ms,
                repair_elapsed_ms: 0,
                receipt,
            },
            authorization,
            decision,
            had_decision: hot.had_decision(),
            product_reserved: hot.product_reserved(),
            reservation_released: hot.reservation_released(),
            generation: hot.generation,
            retain_until_ms: hot.retain_until(),
            max_issued_lease_ms: hot.max_issued_lease_ms,
            unverifiable_streak: hot.unverifiable_streak,
            cert_observed_at_ms: hot.cert_observed_at_ms,
            cert_valid_until_ms: hot.cert_valid_until_ms,
            cert_lease_revision: hot.cert_lease_revision,
        }
    }
}

/// Immutable rate policy entry in `POLICY_ARCHIVE` (`memory(14)`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchivedPolicy {
    pub policy: PandaRatePolicy,
    pub active: bool,
}

impl ArchivedPolicy {
    pub fn new(policy: PandaRatePolicy, active: bool) -> Self {
        Self { policy, active }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct ArchivedPolicyRepr {
    #[cbor(key = 1)]
    pub version: u16,
    #[cbor(key = 2)]
    pub policy_version: u64,
    #[cbor(key = 3)]
    pub environment: Environment,
    #[cbor(key = 4)]
    pub product_ids: Vec<String>,
    #[cbor(key = 5)]
    pub r_num: u128,
    #[cbor(key = 6)]
    pub r_den: u128,
    #[cbor(key = 7)]
    pub published_at_ms: u64,
    #[cbor(key = 8)]
    pub effective_at_ms: u64,
    #[cbor(key = 9)]
    #[serde(default)]
    pub active: bool,
}

impl StableCodec for ArchivedPolicy {
    type Repr = ArchivedPolicyRepr;

    fn to_repr(&self) -> Self::Repr {
        ArchivedPolicyRepr {
            version: self.policy.version,
            policy_version: self.policy.policy_version,
            environment: self.policy.environment.clone(),
            product_ids: self.policy.product_ids.clone(),
            r_num: self.policy.r_num,
            r_den: self.policy.r_den,
            published_at_ms: self.policy.published_at_ms,
            effective_at_ms: self.policy.effective_at_ms,
            active: self.active,
        }
    }

    fn from_repr(repr: Self::Repr) -> Self {
        Self {
            policy: PandaRatePolicy {
                version: repr.version,
                policy_version: repr.policy_version,
                environment: repr.environment,
                product_ids: repr.product_ids,
                r_num: repr.r_num,
                r_den: repr.r_den,
                published_at_ms: repr.published_at_ms,
                effective_at_ms: repr.effective_at_ms,
            },
            active: repr.active,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationState {
    pub claims_done: bool,
    pub tombstones_done: bool,
}

impl MigrationState {
    pub fn ready() -> Self {
        Self {
            claims_done: true,
            tombstones_done: true,
        }
    }

    pub fn pending(&self) -> bool {
        !self.claims_done || !self.tombstones_done
    }
}

/// Cold governance/configuration record persisted in `memory(0)` pages `0..127`.
/// Hot runtime counters (`live_claims`, `sns_verified*`, `paused`, `applications`,
/// `last_policy_version`, tombstone splits) live in `FixedHotState` on page 127.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub schema: u16,
    #[serde(default)]
    pub claim_schema: u16,
    pub init: MembershipInit,
    pub service: Option<PandaServiceConfig>,
    /// Bounded set still considered by the rate schedule. Older schema 5 images have no index.
    #[serde(default)]
    pub active_policy_versions: Option<Vec<u64>>,
    #[serde(default)]
    pub limits: MembershipLimits,
    #[serde(default)]
    pub paused_homes: Vec<Principal>,
    #[serde(default)]
    pub migration: MigrationState,
    // Legacy schema 4 fields read only during 4 -> 5 upgrade.
    #[serde(default, skip_serializing)]
    pub sns_verified: bool,
    #[serde(default, skip_serializing)]
    pub sns_verified_at_ms: u64,
    #[serde(default, skip_serializing)]
    pub paused: bool,
    #[serde(default, skip_serializing)]
    pub application_hour: u64,
    #[serde(default, skip_serializing)]
    pub applications: u64,
}

impl Config {
    pub fn fresh(schema: u16, claim_schema: u16, init: MembershipInit) -> Self {
        Self {
            schema,
            claim_schema,
            init,
            service: None,
            active_policy_versions: Some(Vec::new()),
            limits: MembershipLimits::default(),
            paused_homes: Vec::new(),
            migration: MigrationState::ready(),
            sns_verified: false,
            sns_verified_at_ms: 0,
            paused: false,
            application_hour: 0,
            applications: 0,
        }
    }

    pub fn service(&self) -> Result<&PandaServiceConfig> {
        self.service
            .as_ref()
            .ok_or_else(|| Error::Unavailable("PANDA service unconfigured".into()))
    }

    pub fn is_home_paused(&self, home: Principal) -> bool {
        self.paused_homes.binary_search(&home).is_ok()
    }

    pub fn home_index(&self, home: Principal) -> Option<u16> {
        self.service.as_ref().and_then(|s| {
            s.commerce_homes
                .iter()
                .position(|h| h.user_home == home)
                .map(|i| u16::try_from(i).expect("home index fits u16"))
        })
    }

    pub fn commerce(&self, home: Principal) -> Result<Principal> {
        self.service()?
            .commerce_homes
            .iter()
            .find(|h| h.user_home == home)
            .map(|h| h.commerce_canister)
            .ok_or(Error::Forbidden)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{self, base::*};
    use dmsg_protocol::{commerce_v2::panda_claim_id, integration::product_decision_hash};

    #[test]
    fn compact_active_claim_roundtrips_and_shrinks_dramatically() {
        let req = fixture::claim();
        let id = panda_claim_id(&req.terms);
        let init = MembershipInit {
            environment: req.terms.offer.environment.clone(),
            governance: req.terms.sns_governance,
            sns_root: req.terms.sns_governance,
            panda_ledger: req.terms.sns_governance,
        };
        let homes = vec![CommerceHome {
            user_home: req.terms.user_home,
            commerce_canister: req.terms.offer.adapter,
        }];
        let self_id = Some(req.terms.home_membership);
        let policy = req.terms.quote.policy.clone();

        // Checking state (with authorization)
        let mut c = Claim::new(id, req);
        let hot = FixedClaimHot::from_claim(&c, Some(0));
        let cold = ClaimCold::from_claim(&c, self_id, &init, Some(0), true);
        let restored = cold.into_claim(id, &hot, self_id, &init, &homes, |v| {
            (v == policy.policy_version).then(|| policy.clone())
        });
        assert_eq!(restored, c);

        // Applying state (authorization cleared, pending decision compact)
        c.product_reserved = true;
        c.observe(Eligibility::Eligible, NOW, NOW).unwrap();
        c.preparing_apply(NOW).unwrap();
        let d = c.decision.clone().unwrap();
        let hot = FixedClaimHot::from_claim(&c, Some(0));
        let cold = ClaimCold::from_claim(&c, self_id, &init, Some(0), true);
        let restored = cold.into_claim(id, &hot, self_id, &init, &homes, |v| {
            (v == policy.policy_version).then(|| policy.clone())
        });
        assert_eq!(restored, c);

        // Active state (authorization & decision both cleared)
        c.accept(ProductReceipt {
            version: COMMERCE_VERSION,
            decision_id: d.decision_id,
            decision_hash: product_decision_hash(&d),
            adapter: d.offer.adapter,
            outcome: ProductOutcome::Applied {
                business_revision: 1,
                contract_id: Hash::new([9; 32]),
                committed_until_ms: d.offer.expires_at_ms,
            },
            applied_at_ms: NOW,
        })
        .unwrap();
        c.sync_cert_snapshot();
        let hot = FixedClaimHot::from_claim(&c, Some(0));
        let cold = ClaimCold::from_claim(&c, self_id, &init, Some(0), true);
        let cold_bytes = cbor2::to_vec(&cold).unwrap();
        let total = FixedClaimHot::SIZE + cold_bytes.len();
        assert!(
            total < 700,
            "expected compact Active claim < 700 B, got {total} B (cold={} B)",
            cold_bytes.len()
        );
        let restored = cold.into_claim(id, &hot, self_id, &init, &homes, |v| {
            (v == policy.policy_version).then(|| policy.clone())
        });
        assert_eq!(restored, c);
    }

    #[test]
    fn fixed_storables_roundtrip() {
        let mut hot = FixedHotState {
            live_claims: 12,
            last_policy_version: 34,
            sns_verified_at_ms: 56,
            application_hour: 78,
            applications: 90,
            permanent_tombstones: 111,
            expirable_tombstones: 222,
            flags: 0,
        };
        hot.set_sns_verified(true);
        hot.set_paused(true);
        let raw = hot.to_bytes();
        assert_eq!(raw.len(), FixedHotState::SIZE);
        assert_eq!(FixedHotState::from_bytes(raw), hot);

        let mut refs = FixedNeuronRefs::default();
        refs.push([1; 32]);
        refs.push([1; 32]);
        refs.push([2; 32]);
        assert_eq!(refs.as_slice(), &[[1; 32], [2; 32]]);
        let raw = refs.to_bytes();
        assert_eq!(raw.len(), FixedNeuronRefs::SIZE);
        assert_eq!(FixedNeuronRefs::from_bytes(raw), refs);
        refs.retain_not([1; 32]);
        assert_eq!(refs.as_slice(), &[[2; 32]]);

        let tomb = FixedTombstone::pre_apply(Hash::new([7; 32]), 999);
        assert!(tomb.is_expirable());
        assert_eq!(FixedTombstone::from_bytes(tomb.to_bytes()), tomb);

        let p = Principal::from_slice(&[1, 2, 3, 4]);
        let rk = ReaderKey::new(p, [42; 32]);
        assert_eq!(ReaderKey::from_bytes(rk.to_bytes()), rk);
        assert_eq!(rk.claim_id(), Hash::new([42; 32]));
    }
}
