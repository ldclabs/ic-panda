use crate::store::{Config, MigrationState, OwnershipReceipt};
use candid::Principal;
use cbor2::Cbor;
use dmsg_runtime::{stable_types::*, storage::StableCodec};
use dmsg_types::{handle::*, *};
use ic_certification::Hash as CertHash;
use ic_certification::hash_tree::{labeled_hash, leaf_hash};
use ic_stable_structures::{Storable, storable::Bound};
use std::borrow::Cow;
use std::cmp::Ordering;

pub(crate) const MAX_ERROR_BYTES: usize = 256;
pub(crate) const HOT_STATE_BYTES: usize = 88;
pub(crate) const FIXED_HANDLE_BYTES: usize = 55;
pub(crate) const MAX_NAME_KEY_BYTES: usize = 4 + 19;
pub(crate) const MAX_OWNER_KEY_BYTES: usize = 12 + 19;
pub(crate) const MAX_COMPACT_EVENT_BYTES: usize = 32 + 12 + 8 + 1 + 12 + 10 + 19;
pub(crate) const EXPIRY_KEY_BYTES: usize = 8 + 1 + 32;

pub(crate) const EXPIRY_KIND_OP: u8 = 1;
pub(crate) const EXPIRY_KIND_OWNERSHIP: u8 = 2;

const DISPLAY_PRESENT_BIT: u32 = 1 << 19;

/// Truncate an error message to at most `max_bytes` UTF-8 bytes on a char boundary.
pub(crate) fn truncate_utf8(mut text: String, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text
}

/// Fast zero-allocation computation of `dmsg_protocol::handle_bucket(name)` for
/// canonical ASCII handles (`1..=19` bytes).
pub(crate) fn handle_bucket_fast(name: &str) -> u32 {
    let bytes = name.as_bytes();
    debug_assert!(!bytes.is_empty() && bytes.len() <= 19);
    // Deterministic CBOR encoding of `(1u8, "dmsg/handle-bucket/v1", name)`:
    // 0x83 (array of 3), 0x01 (uint 1), 0x75 (text of 21 bytes) + domain, 0x60|len + name.
    const PREFIX: [u8; 24] = [
        0x83, 0x01, 0x75, b'd', b'm', b's', b'g', b'/', b'h', b'a', b'n', b'd', b'l', b'e', b'-',
        b'b', b'u', b'c', b'k', b'e', b't', b'/', b'v', b'1',
    ];
    let mut buf = [0u8; 24 + 1 + 19];
    buf[..24].copy_from_slice(&PREFIX);
    buf[24] = 0x60 | (bytes.len() as u8);
    let end = 25 + bytes.len();
    buf[25..end].copy_from_slice(bytes);
    let d = dmsg_protocol::sha256(&buf[..end]);
    u32::from_be_bytes([d[0], d[1], d[2], d[3]]) >> (32 - dmsg_protocol::HANDLE_BUCKET_BITS)
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct HandleLimitsRepr {
    #[cbor(key = 1)]
    pub max_active_names: u64,
    #[cbor(key = 2)]
    pub max_pending: u32,
    #[cbor(key = 3)]
    pub min_liquid_cycles: u128,
    #[cbor(key = 4)]
    pub paused: bool,
    #[cbor(key = 5)]
    pub op_retention_ms: u64,
    #[cbor(key = 6)]
    pub rejected_op_retention_ms: u64,
    #[cbor(key = 7)]
    pub ownership_retention_ms: u64,
    #[cbor(key = 8)]
    pub unknown_retire_after_ms: u64,
    #[cbor(key = 9)]
    pub max_retained_events: u64,
    #[cbor(key = 10)]
    pub max_inflight_auth: u32,
    #[cbor(key = 11)]
    pub auth_failures_per_minute: u32,
    #[cbor(key = 12)]
    pub account_daily_registration_failures: u32,
    #[cbor(key = 13)]
    pub account_daily_transfers: u32,
    #[cbor(key = 14)]
    pub handle_transfer_cooldown_ms: u64,
    #[cbor(key = 15)]
    pub op_retry_cooldown_ms: u64,
    #[cbor(key = 16)]
    pub max_bucket_names: u32,
}

impl HandleLimitsRepr {
    fn from_limits(limits: &HandleLimits) -> Self {
        Self {
            max_active_names: limits.max_active_names,
            max_pending: limits.max_pending,
            min_liquid_cycles: limits.min_liquid_cycles,
            paused: limits.paused,
            op_retention_ms: limits.op_retention_ms,
            rejected_op_retention_ms: limits.rejected_op_retention_ms,
            ownership_retention_ms: limits.ownership_retention_ms,
            unknown_retire_after_ms: limits.unknown_retire_after_ms,
            max_retained_events: limits.max_retained_events,
            max_inflight_auth: limits.max_inflight_auth,
            auth_failures_per_minute: limits.auth_failures_per_minute,
            account_daily_registration_failures: limits.account_daily_registration_failures,
            account_daily_transfers: limits.account_daily_transfers,
            handle_transfer_cooldown_ms: limits.handle_transfer_cooldown_ms,
            op_retry_cooldown_ms: limits.op_retry_cooldown_ms,
            max_bucket_names: limits.max_bucket_names,
        }
    }

    fn into_limits(self) -> HandleLimits {
        HandleLimits {
            max_active_names: self.max_active_names,
            max_pending: self.max_pending,
            min_liquid_cycles: self.min_liquid_cycles,
            paused: self.paused,
            op_retention_ms: self.op_retention_ms,
            rejected_op_retention_ms: self.rejected_op_retention_ms,
            ownership_retention_ms: self.ownership_retention_ms,
            unknown_retire_after_ms: self.unknown_retire_after_ms,
            max_retained_events: self.max_retained_events,
            max_inflight_auth: self.max_inflight_auth,
            auth_failures_per_minute: self.auth_failures_per_minute,
            account_daily_registration_failures: self.account_daily_registration_failures,
            account_daily_transfers: self.account_daily_transfers,
            handle_transfer_cooldown_ms: self.handle_transfer_cooldown_ms,
            op_retry_cooldown_ms: self.op_retry_cooldown_ms,
            max_bucket_names: self.max_bucket_names,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct MigrationStateRepr {
    #[cbor(key = 1)]
    pub names_done: bool,
    #[cbor(key = 2)]
    pub legacy_owners_done: bool,
    #[cbor(key = 3)]
    pub ops_done: bool,
    #[cbor(key = 4)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ops_cursor: Option<Hash>,
    #[cbor(key = 5)]
    pub ownership_done: bool,
    #[cbor(key = 6)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ownership_cursor: Option<Hash>,
    #[cbor(key = 7)]
    pub upgrade_at_ms: u64,
    #[cbor(key = 8)]
    pub from_schema: u16,
}

impl StableCodec for MigrationState {
    type Repr = MigrationStateRepr;

    fn to_repr(&self) -> Self::Repr {
        MigrationStateRepr {
            names_done: self.names_done,
            legacy_owners_done: self.legacy_owners_done,
            ops_done: self.ops_done,
            ops_cursor: self.ops_cursor,
            ownership_done: self.ownership_done,
            ownership_cursor: self.ownership_cursor,
            upgrade_at_ms: self.upgrade_at_ms,
            from_schema: self.from_schema,
        }
    }

    fn from_repr(repr: Self::Repr) -> Self {
        Self {
            names_done: repr.names_done,
            legacy_owners_done: repr.legacy_owners_done,
            ops_done: repr.ops_done,
            ops_cursor: repr.ops_cursor,
            ownership_done: repr.ownership_done,
            ownership_cursor: repr.ownership_cursor,
            upgrade_at_ms: repr.upgrade_at_ms,
            from_schema: repr.from_schema,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct ConfigRepr {
    #[cbor(key = 1)]
    pub schema: u16,
    #[cbor(key = 2)]
    pub init: HandleInitRepr,
    #[cbor(key = 3)]
    pub progress: SnapshotProgressRepr,
    // Kept for lossless deserialization of schema 10/11 configs; live counters sit in HotState.
    #[cbor(key = 5)]
    pub event_tip: Hash,
    #[cbor(key = 6)]
    pub pending: u32,
    #[cbor(key = 7)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<HandleLimitsRepr>,
    #[cbor(key = 8)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paused_homes: Vec<Principal>,
    #[cbor(key = 9)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub migration: Option<MigrationStateRepr>,
    #[cbor(key = 10)]
    #[serde(default)]
    pub legacy_events_end: u64,
}

impl StableCodec for Config {
    type Repr = ConfigRepr;

    fn to_repr(&self) -> Self::Repr {
        ConfigRepr {
            schema: self.schema,
            init: self.init.to_repr(),
            progress: self.progress.to_repr(),
            event_tip: self.legacy_event_tip,
            pending: self.legacy_pending,
            limits: Some(HandleLimitsRepr::from_limits(&self.limits)),
            paused_homes: self.paused_homes.clone(),
            migration: self
                .migration
                .is_pending()
                .then(|| self.migration.to_repr()),
            legacy_events_end: self.legacy_events_end,
        }
    }

    fn from_repr(repr: Self::Repr) -> Self {
        let init = HandleInit::from_repr(repr.init);
        let limits = repr
            .limits
            .map(HandleLimitsRepr::into_limits)
            .unwrap_or_else(|| HandleLimits {
                max_pending: init.max_pending,
                ..HandleLimits::default()
            });
        Self {
            schema: repr.schema,
            init,
            progress: SnapshotProgress::from_repr(repr.progress),
            legacy_event_tip: repr.event_tip,
            legacy_pending: repr.pending,
            limits,
            paused_homes: repr.paused_homes,
            migration: repr
                .migration
                .map(MigrationState::from_repr)
                .unwrap_or_else(MigrationState::done),
            legacy_events_end: repr.legacy_events_end,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct OwnershipReceiptRepr {
    #[cbor(key = 1)]
    pub digest: Hash,
    #[cbor(key = 2)]
    pub record: HandleRecordRepr,
    #[cbor(key = 3)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retire_at: Option<u64>,
}

impl StableCodec for OwnershipReceipt {
    type Repr = OwnershipReceiptRepr;

    fn to_repr(&self) -> Self::Repr {
        OwnershipReceiptRepr {
            digest: self.digest,
            record: self.record.to_repr(),
            retire_at: self.retire_at,
        }
    }

    fn from_repr(repr: Self::Repr) -> Self {
        Self {
            digest: repr.digest,
            record: HandleRecord::from_repr(repr.record),
            retire_at: repr.retire_at,
        }
    }
}

/// Fixed 88-byte hot mutable counters persisted on page 127 of `memory(0)`.
/// Keeps high-frequency writes free of cloning and encoding `HandleInit`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) struct HotState {
    pub(crate) initialized: bool,
    pub(crate) pending: u32,
    pub(crate) event_tip: Hash,
    pub(crate) events_len: u64,
    pub(crate) events_floor: u64,
    pub(crate) pruned_ops: u64,
    pub(crate) pruned_ownership: u64,
    pub(crate) pruned_events: u64,
    pub(crate) retired_unknown: u64,
}

impl Storable for HotState {
    const BOUND: Bound = Bound::Bounded {
        max_size: HOT_STATE_BYTES as u32,
        is_fixed_size: true,
    };

    fn to_bytes(&self) -> Cow<'_, [u8]> {
        let mut out = [0u8; HOT_STATE_BYTES];
        out[0] = u8::from(self.initialized);
        out[4..8].copy_from_slice(&self.pending.to_be_bytes());
        out[8..40].copy_from_slice(self.event_tip.as_slice());
        out[40..48].copy_from_slice(&self.events_len.to_be_bytes());
        out[48..56].copy_from_slice(&self.events_floor.to_be_bytes());
        out[56..64].copy_from_slice(&self.pruned_ops.to_be_bytes());
        out[64..72].copy_from_slice(&self.pruned_ownership.to_be_bytes());
        out[72..80].copy_from_slice(&self.pruned_events.to_be_bytes());
        out[80..88].copy_from_slice(&self.retired_unknown.to_be_bytes());
        Cow::Owned(out.to_vec())
    }

    fn into_bytes(self) -> Vec<u8> {
        self.to_bytes().into_owned()
    }

    fn from_bytes(bytes: Cow<'_, [u8]>) -> Self {
        assert_eq!(bytes.len(), HOT_STATE_BYTES, "hot state size");
        Self {
            initialized: bytes[0] == 1,
            pending: u32::from_be_bytes(bytes[4..8].try_into().expect("pending")),
            event_tip: Hash::new(bytes[8..40].try_into().expect("event_tip")),
            events_len: u64::from_be_bytes(bytes[40..48].try_into().expect("events_len")),
            events_floor: u64::from_be_bytes(bytes[48..56].try_into().expect("events_floor")),
            pruned_ops: u64::from_be_bytes(bytes[56..64].try_into().expect("pruned_ops")),
            pruned_ownership: u64::from_be_bytes(
                bytes[64..72].try_into().expect("pruned_ownership"),
            ),
            pruned_events: u64::from_be_bytes(bytes[72..80].try_into().expect("pruned_events")),
            retired_unknown: u64::from_be_bytes(bytes[80..88].try_into().expect("retired_unknown")),
        }
    }
}

/// Stack-allocated bounded key `[bucket_be: 4B | handle_ascii: 0..=19B]` for `NAMES_V2`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NameKey {
    len: u8,
    bytes: [u8; MAX_NAME_KEY_BYTES],
}

impl NameKey {
    pub(crate) fn bucket_start(bucket: u32) -> Self {
        let mut bytes = [0u8; MAX_NAME_KEY_BYTES];
        bytes[..4].copy_from_slice(&bucket.to_be_bytes());
        Self { len: 4, bytes }
    }

    pub(crate) fn new(bucket: u32, handle: &[u8]) -> Self {
        assert!(handle.len() <= 19, "handle length");
        let mut bytes = [0u8; MAX_NAME_KEY_BYTES];
        bytes[..4].copy_from_slice(&bucket.to_be_bytes());
        bytes[4..4 + handle.len()].copy_from_slice(handle);
        Self {
            len: (4 + handle.len()) as u8,
            bytes,
        }
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        &self.bytes[..usize::from(self.len)]
    }

    pub(crate) fn bucket(&self) -> u32 {
        u32::from_be_bytes([self.bytes[0], self.bytes[1], self.bytes[2], self.bytes[3]])
    }

    pub(crate) fn handle_bytes(&self) -> &[u8] {
        &self.bytes[4..usize::from(self.len)]
    }

    #[cfg(test)]
    pub(crate) fn handle_str(&self) -> &str {
        std::str::from_utf8(self.handle_bytes()).expect("canonical handle")
    }
}

impl PartialEq for NameKey {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl Eq for NameKey {}

impl PartialOrd for NameKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for NameKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.as_slice().cmp(other.as_slice())
    }
}

impl Storable for NameKey {
    const BOUND: Bound = Bound::Bounded {
        max_size: MAX_NAME_KEY_BYTES as u32,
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
            bytes.len() >= 4 && bytes.len() <= MAX_NAME_KEY_BYTES,
            "name key size"
        );
        let mut out = [0u8; MAX_NAME_KEY_BYTES];
        out[..bytes.len()].copy_from_slice(&bytes);
        Self {
            len: bytes.len() as u8,
            bytes: out,
        }
    }
}

/// Stack-allocated bounded key `[account_id: 12B | handle_ascii: 0..=19B]` for `OWNERS_V2`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct OwnerKey {
    len: u8,
    bytes: [u8; MAX_OWNER_KEY_BYTES],
}

impl OwnerKey {
    pub(crate) fn prefix(account: &AccountId) -> Self {
        let mut bytes = [0u8; MAX_OWNER_KEY_BYTES];
        bytes[..12].copy_from_slice(account.as_slice());
        Self { len: 12, bytes }
    }

    pub(crate) fn new(account: &AccountId, handle: &[u8]) -> Self {
        assert!(handle.len() <= 19, "handle length");
        let mut bytes = [0u8; MAX_OWNER_KEY_BYTES];
        bytes[..12].copy_from_slice(account.as_slice());
        bytes[12..12 + handle.len()].copy_from_slice(handle);
        Self {
            len: (12 + handle.len()) as u8,
            bytes,
        }
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        &self.bytes[..usize::from(self.len)]
    }

    pub(crate) fn account_bytes(&self) -> &[u8] {
        &self.bytes[..12]
    }

    pub(crate) fn handle_bytes(&self) -> &[u8] {
        &self.bytes[12..usize::from(self.len)]
    }
}

impl PartialEq for OwnerKey {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl Eq for OwnerKey {}

impl PartialOrd for OwnerKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for OwnerKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.as_slice().cmp(other.as_slice())
    }
}

impl Storable for OwnerKey {
    const BOUND: Bound = Bound::Bounded {
        max_size: MAX_OWNER_KEY_BYTES as u32,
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
            bytes.len() >= 12 && bytes.len() <= MAX_OWNER_KEY_BYTES,
            "owner key size"
        );
        let mut out = [0u8; MAX_OWNER_KEY_BYTES];
        out[..bytes.len()].copy_from_slice(&bytes);
        Self {
            len: bytes.len() as u8,
            bytes: out,
        }
    }
}

/// Compact 55-byte fixed-size representation of [`HandleRecord`] in `NAMES_V2`.
///
/// The canonical lowercase handle already lives in `NameKey`; `display_handle`
/// differs only by ASCII letter case over `1..=19` bytes and is packed losslessly
/// into 20 bits (bit 19 = presence, bits `0..19` = uppercase positions).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FixedHandleRecord {
    pub(crate) owner_account: AccountId,
    pub(crate) version: u64,
    pub(crate) event_tip: Hash,
    /// Bit 19 set iff `display_handle` is `Some`; bit `i` set iff byte `i` is uppercase.
    pub(crate) display_mask: u32,
}

impl FixedHandleRecord {
    pub(crate) fn from_record(r: &HandleRecord) -> Self {
        let handle = r.handle.as_bytes();
        assert!(!handle.is_empty() && handle.len() <= 19, "handle length");
        let display_mask = match &r.display_handle {
            None => 0,
            Some(display) => {
                let d = display.as_bytes();
                assert_eq!(d.len(), handle.len(), "display handle length");
                let mut mask = DISPLAY_PRESENT_BIT;
                for (i, (&h, &c)) in handle.iter().zip(d.iter()).enumerate() {
                    if c.is_ascii_uppercase() {
                        assert_eq!(c.to_ascii_lowercase(), h, "display handle mismatch");
                        mask |= 1u32 << i;
                    } else {
                        assert_eq!(c, h, "display handle mismatch");
                    }
                }
                mask
            }
        };
        Self {
            owner_account: r.owner_account,
            version: r.version,
            event_tip: r.event_tip,
            display_mask,
        }
    }

    pub(crate) fn to_record(self, handle: &str) -> HandleRecord {
        let display_handle = if self.display_mask & DISPLAY_PRESENT_BIT != 0 {
            let mut bytes = handle.as_bytes().to_vec();
            for (i, b) in bytes.iter_mut().enumerate() {
                if (self.display_mask >> i) & 1 != 0 {
                    *b = b.to_ascii_uppercase();
                }
            }
            Some(String::from_utf8(bytes).expect("ascii display handle"))
        } else {
            None
        };
        HandleRecord {
            handle: handle.into(),
            display_handle,
            owner_account: self.owner_account,
            version: self.version,
            event_tip: self.event_tip,
        }
    }

    /// Encode the RFC 8949 core deterministic CBOR of [`HandleRecord`] into a
    /// stack buffer (`<= 151` bytes), avoiding `cbor2` and heap allocation.
    pub(crate) fn write_canonical_cbor(&self, handle: &[u8], out: &mut [u8; 160]) -> usize {
        // Keys sorted by RFC 8949 core deterministic CBOR (strictly increasing length):
        // "handle" (6), "version" (7), "event_tip" (9), "owner_account" (13),
        // optional "display_handle" (14).
        let has_display = self.display_mask & DISPLAY_PRESENT_BIT != 0;
        let mut pos = 0;
        out[pos] = if has_display { 0xa5 } else { 0xa4 };
        pos += 1;

        const K_HANDLE: &[u8] = b"\x66handle";
        out[pos..pos + K_HANDLE.len()].copy_from_slice(K_HANDLE);
        pos += K_HANDLE.len();
        out[pos] = 0x60 | (handle.len() as u8);
        pos += 1;
        out[pos..pos + handle.len()].copy_from_slice(handle);
        pos += handle.len();

        const K_VERSION: &[u8] = b"\x67version";
        out[pos..pos + K_VERSION.len()].copy_from_slice(K_VERSION);
        pos += K_VERSION.len();
        pos += write_cbor_uint(self.version, &mut out[pos..]);

        const K_EVENT_TIP: &[u8] = b"\x69event_tip\x58\x20";
        out[pos..pos + K_EVENT_TIP.len()].copy_from_slice(K_EVENT_TIP);
        pos += K_EVENT_TIP.len();
        out[pos..pos + 32].copy_from_slice(self.event_tip.as_slice());
        pos += 32;

        const K_OWNER: &[u8] = b"\x6downer_account\x4c";
        out[pos..pos + K_OWNER.len()].copy_from_slice(K_OWNER);
        pos += K_OWNER.len();
        out[pos..pos + 12].copy_from_slice(self.owner_account.as_slice());
        pos += 12;

        if has_display {
            const K_DISPLAY: &[u8] = b"\x6edisplay_handle";
            out[pos..pos + K_DISPLAY.len()].copy_from_slice(K_DISPLAY);
            pos += K_DISPLAY.len();
            out[pos] = 0x60 | (handle.len() as u8);
            pos += 1;
            for (i, &b) in handle.iter().enumerate() {
                out[pos + i] = if (self.display_mask >> i) & 1 != 0 {
                    b.to_ascii_uppercase()
                } else {
                    b
                };
            }
            pos += handle.len();
        }
        pos
    }

    pub(crate) fn canonical_cbor(&self, handle: &[u8]) -> Vec<u8> {
        let mut buf = [0u8; 160];
        let len = self.write_canonical_cbor(handle, &mut buf);
        buf[..len].to_vec()
    }

    pub(crate) fn leaf_and_labeled_hash(&self, handle: &[u8]) -> (CertHash, CertHash) {
        let mut buf = [0u8; 160];
        let len = self.write_canonical_cbor(handle, &mut buf);
        let lh = leaf_hash(&buf[..len]);
        (lh, labeled_hash(handle, &lh))
    }
}

fn write_cbor_uint(v: u64, out: &mut [u8]) -> usize {
    if v < 24 {
        out[0] = v as u8;
        1
    } else if v <= u64::from(u8::MAX) {
        out[0] = 0x18;
        out[1] = v as u8;
        2
    } else if v <= u64::from(u16::MAX) {
        out[0] = 0x19;
        out[1..3].copy_from_slice(&(v as u16).to_be_bytes());
        3
    } else if v <= u64::from(u32::MAX) {
        out[0] = 0x1a;
        out[1..5].copy_from_slice(&(v as u32).to_be_bytes());
        5
    } else {
        out[0] = 0x1b;
        out[1..9].copy_from_slice(&v.to_be_bytes());
        9
    }
}

impl Storable for FixedHandleRecord {
    const BOUND: Bound = Bound::Bounded {
        max_size: FIXED_HANDLE_BYTES as u32,
        is_fixed_size: true,
    };

    fn to_bytes(&self) -> Cow<'_, [u8]> {
        let mut out = [0u8; FIXED_HANDLE_BYTES];
        out[..12].copy_from_slice(self.owner_account.as_slice());
        out[12..20].copy_from_slice(&self.version.to_be_bytes());
        out[20..52].copy_from_slice(self.event_tip.as_slice());
        let mask = self.display_mask.to_be_bytes();
        debug_assert_eq!(mask[0], 0);
        out[52..55].copy_from_slice(&mask[1..4]);
        Cow::Owned(out.to_vec())
    }

    fn into_bytes(self) -> Vec<u8> {
        self.to_bytes().into_owned()
    }

    fn from_bytes(bytes: Cow<'_, [u8]>) -> Self {
        assert_eq!(bytes.len(), FIXED_HANDLE_BYTES, "fixed handle size");
        Self {
            owner_account: AccountId(bytes[..12].try_into().expect("owner_account")),
            version: u64::from_be_bytes(bytes[12..20].try_into().expect("version")),
            event_tip: Hash::new(bytes[20..52].try_into().expect("event_tip")),
            display_mask: u32::from_be_bytes([0, bytes[52], bytes[53], bytes[54]]),
        }
    }
}

/// Packed binary representation of [`HandleEvent`] in `EVENTS_V2`.
///
/// Omits `sequence` (the map key) and `legacy_snapshot` (constant across every
/// event in one canister instance), shaving ~40–45% off on-chain event size
/// while reconstructing identical [`HandleEvent`] values and digest chains.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CompactEvent {
    pub(crate) previous: Hash,
    pub(crate) to: AccountId,
    pub(crate) from: Option<AccountId>,
    pub(crate) version: u64,
    pub(crate) at: u64,
    pub(crate) handle: String,
}

impl CompactEvent {
    pub(crate) fn from_event(e: &HandleEvent) -> Self {
        assert!(!e.handle.is_empty() && e.handle.len() <= 19, "event handle");
        Self {
            previous: e.previous,
            to: e.to,
            from: e.from,
            version: e.version,
            at: e.at,
            handle: e.handle.clone(),
        }
    }

    pub(crate) fn into_event(self, sequence: u64, legacy_snapshot: Hash) -> HandleEvent {
        HandleEvent {
            sequence,
            previous: self.previous,
            handle: self.handle,
            from: self.from,
            to: self.to,
            version: self.version,
            at: self.at,
            legacy_snapshot,
        }
    }
}

impl Storable for CompactEvent {
    const BOUND: Bound = Bound::Bounded {
        max_size: MAX_COMPACT_EVENT_BYTES as u32,
        is_fixed_size: false,
    };

    fn to_bytes(&self) -> Cow<'_, [u8]> {
        let handle = self.handle.as_bytes();
        assert!(!handle.is_empty() && handle.len() <= 19, "event handle");
        let mut out = Vec::with_capacity(53 + if self.from.is_some() { 12 } else { 0 } + 10 + 19);
        out.extend_from_slice(self.previous.as_slice());
        out.extend_from_slice(self.to.as_slice());
        out.extend_from_slice(&self.at.to_be_bytes());
        let flags = u8::from(self.from.is_some()) | ((handle.len() as u8) << 1);
        out.push(flags);
        if let Some(from) = &self.from {
            out.extend_from_slice(from.as_slice());
        }
        let mut v = self.version;
        loop {
            let mut byte = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if v == 0 {
                break;
            }
        }
        out.extend_from_slice(handle);
        Cow::Owned(out)
    }

    fn into_bytes(self) -> Vec<u8> {
        self.to_bytes().into_owned()
    }

    fn from_bytes(bytes: Cow<'_, [u8]>) -> Self {
        assert!(bytes.len() >= 55, "compact event size");
        let previous = Hash::new(bytes[..32].try_into().expect("previous"));
        let to = AccountId(bytes[32..44].try_into().expect("to"));
        let at = u64::from_be_bytes(bytes[44..52].try_into().expect("at"));
        let flags = bytes[52];
        let has_from = flags & 1 != 0;
        let handle_len = usize::from(flags >> 1);
        assert!((1..=19).contains(&handle_len), "compact event handle len");
        let mut pos = 53;
        let from = if has_from {
            let acc = AccountId(bytes[pos..pos + 12].try_into().expect("from"));
            pos += 12;
            Some(acc)
        } else {
            None
        };
        let mut version = 0u64;
        let mut shift = 0u32;
        loop {
            let byte = bytes[pos];
            pos += 1;
            version |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                break;
            }
            shift += 7;
            assert!(shift < 64, "compact event version varint");
        }
        assert_eq!(
            pos + handle_len,
            bytes.len(),
            "compact event trailing bytes"
        );
        let handle =
            std::str::from_utf8(&bytes[pos..pos + handle_len]).expect("compact event handle");
        Self {
            previous,
            to,
            from,
            version,
            at,
            handle: handle.into(),
        }
    }
}

pub(crate) fn expiry_key(retire_at: u64, kind: u8, op_key: &[u8; 32]) -> [u8; EXPIRY_KEY_BYTES] {
    let mut out = [0u8; EXPIRY_KEY_BYTES];
    out[..8].copy_from_slice(&retire_at.to_be_bytes());
    out[8] = kind;
    out[9..41].copy_from_slice(op_key);
    out
}

pub(crate) fn expiry_parts(key: &[u8; EXPIRY_KEY_BYTES]) -> (u64, u8, [u8; 32]) {
    let retire_at = u64::from_be_bytes(key[..8].try_into().expect("retire_at"));
    let kind = key[8];
    let op_key: [u8; 32] = key[9..41].try_into().expect("op_key");
    (retire_at, kind, op_key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use candid::Principal;
    use dmsg_protocol::{canonical, handle_bucket};
    use dmsg_runtime::storage::{compact_bytes, compact_from_bytes};
    use icrc_ledger_types::icrc1::account::Account;

    fn p(n: u8) -> Principal {
        Principal::from_slice(&[n, 1])
    }

    fn assert_integer_top_keys(bytes: &[u8], count: usize) {
        let cbor2::Value::Map(entries) = cbor2::from_slice(bytes).unwrap() else {
            panic!("stable record must be a map")
        };
        assert_eq!(entries.len(), count);
        assert!(
            entries
                .iter()
                .all(|(key, _)| matches!(key, cbor2::Value::Integer(_)))
        );
    }

    fn assert_public_text_keys<T: serde::Serialize>(value: &T) {
        let cbor2::Value::Map(entries) = cbor2::from_slice(&cbor2::to_vec(value).unwrap()).unwrap()
        else {
            panic!("public record must be a map")
        };
        assert!(
            entries
                .iter()
                .all(|(key, _)| matches!(key, cbor2::Value::Text(_)))
        );
    }

    #[test]
    fn fast_bucket_matches_protocol_handle_bucket() {
        for name in [
            "a",
            "ab",
            "alice",
            "panda",
            "a_1_b_2_c_3_d_4_e_5",
            "0123456789abcdefghi",
        ] {
            assert_eq!(handle_bucket_fast(name), handle_bucket(name), "{name}");
        }
    }

    #[test]
    fn fixed_handle_record_matches_canonical_cbor_and_round_trips() {
        let versions = [
            0u64,
            1,
            23,
            24,
            255,
            256,
            65_535,
            65_536,
            u32::MAX as u64,
            u32::MAX as u64 + 1,
            u64::MAX,
        ];
        let cases = [
            ("a", None),
            ("a", Some("a")),
            ("a", Some("A")),
            ("alice_42", None),
            ("alice_42", Some("alice_42")),
            ("alice_42", Some("Alice_42")),
            ("a1b2c3d4e5f6g7h8i9j", Some("A1b2C3d4E5f6G7h8I9J")),
        ];
        for (handle, display) in cases {
            for version in versions {
                let record = HandleRecord {
                    handle: handle.into(),
                    display_handle: display.map(str::to_string),
                    owner_account: AccountId([0x42; 12]),
                    version,
                    event_tip: Hash::new([0x99; 32]),
                };
                let fixed = FixedHandleRecord::from_record(&record);
                let bytes = fixed.to_bytes();
                assert_eq!(bytes.len(), FIXED_HANDLE_BYTES);
                let decoded = FixedHandleRecord::from_bytes(bytes);
                assert_eq!(decoded.to_record(handle), record);
                let expected_cbor = canonical(&record);
                assert_eq!(decoded.canonical_cbor(handle.as_bytes()), expected_cbor);
                let (lh, lbl) = decoded.leaf_and_labeled_hash(handle.as_bytes());
                assert_eq!(lh, leaf_hash(&expected_cbor));
                assert_eq!(lbl, labeled_hash(handle.as_bytes(), &lh));
            }
        }
    }

    #[test]
    fn compact_event_round_trips_and_shrinks_encoding() {
        let snap = Hash::new([10; 32]);
        for (from, version, handle) in [
            (None, 1u64, "a"),
            (Some(AccountId([1; 12])), 42, "example_user"),
            (Some(AccountId([2; 12])), u64::MAX, "a1b2c3d4e5f6g7h8i9j"),
        ] {
            let event = HandleEvent {
                sequence: 99,
                previous: Hash::new([9; 32]),
                handle: handle.into(),
                from,
                to: AccountId([3; 12]),
                version,
                at: 1_700_000_000_000,
                legacy_snapshot: snap,
            };
            let packed = CompactEvent::from_event(&event).to_bytes().into_owned();
            assert!(packed.len() <= MAX_COMPACT_EVENT_BYTES);
            assert!(packed.len() < compact_bytes(&event).len());
            let decoded = CompactEvent::from_bytes(Cow::Borrowed(&packed)).into_event(99, snap);
            assert_eq!(decoded, event);
        }
    }

    #[test]
    fn hot_state_and_keys_round_trip() {
        let hot = HotState {
            initialized: true,
            pending: 7,
            event_tip: Hash::new([5; 32]),
            events_len: 1_234,
            events_floor: 234,
            pruned_ops: 10,
            pruned_ownership: 20,
            pruned_events: 234,
            retired_unknown: 1,
        };
        let raw = hot.to_bytes();
        assert_eq!(raw.len(), HOT_STATE_BYTES);
        assert_eq!(HotState::from_bytes(raw), hot);

        let nk = NameKey::new(768_019, b"alice");
        assert_eq!(NameKey::from_bytes(nk.to_bytes()), nk);
        assert_eq!(nk.bucket(), 768_019);
        assert_eq!(nk.handle_str(), "alice");

        let ok = OwnerKey::new(&AccountId([4; 12]), b"alice");
        assert_eq!(OwnerKey::from_bytes(ok.to_bytes()), ok);
        assert_eq!(ok.handle_bytes(), b"alice");
    }

    #[test]
    fn truncate_utf8_respects_char_boundaries() {
        let s = "err: 你好世界".repeat(40);
        let t = truncate_utf8(s, MAX_ERROR_BYTES);
        assert!(t.len() <= MAX_ERROR_BYTES);
        assert!(std::str::from_utf8(t.as_bytes()).is_ok());
    }

    #[test]
    fn every_handle_record_round_trips_with_integer_keys() {
        let intent = HandleIntent {
            handle_canister: p(7),
            action: HandleAction::Transfer,
            account_id: AccountId([1; 12]),
            target_account: Some(AccountId([2; 12])),
            handle: "example-user".into(),
            expected_version: 42,
            op_id: Hash::new([3; 32]),
            terms_digest: Hash::new([4; 32]),
        };
        let operation = HandleOperation {
            registration: Registration {
                display_handle: None,
                intent,
                payer: Account {
                    owner: p(1),
                    subaccount: Some([5; 32]),
                },
                fee: 1_000_000,
            },
            digest: Hash::new([6; 32]),
            phase: HandlePhase::Charging,
            amount: 1_000_000,
            payee: Account {
                owner: p(8),
                subaccount: Some([9; 32]),
            },
            created_at: 1_700_000_000_000,
            memo: Hash::new([7; 32]),
            ledger_block: Some(99),
        };
        let record = HandleRecord {
            display_handle: None,
            handle: "example-user".into(),
            owner_account: AccountId([1; 12]),
            version: 42,
            event_tip: Hash::new([8; 32]),
        };
        let legacy = LegacyReservation {
            handle: "example-user".into(),
            legacy_owner: p(1),
            legacy_name_principal: Some(p(2)),
            frozen_admins: vec![p(3), p(4), p(5)],
            quarantined: false,
        };
        let event = HandleEvent {
            sequence: 42,
            previous: Hash::new([9; 32]),
            handle: "example-user".into(),
            from: Some(AccountId([1; 12])),
            to: AccountId([2; 12]),
            version: 43,
            at: 1_700_000_000_000,
            legacy_snapshot: Hash::new([10; 32]),
        };

        let record_bytes = compact_bytes(&record);
        assert_public_text_keys(&record);
        assert_integer_top_keys(&record_bytes, 4);
        assert_eq!(compact_from_bytes::<HandleRecord>(&record_bytes), record);
        assert!(record_bytes.len() * 100 <= cbor2::to_vec(&record).unwrap().len() * 70);

        let legacy_bytes = compact_bytes(&legacy);
        assert_integer_top_keys(&legacy_bytes, 5);
        assert_eq!(
            compact_from_bytes::<LegacyReservation>(&legacy_bytes),
            legacy
        );

        let operation_bytes = compact_bytes(&operation);
        assert_eq!(operation_bytes.len(), 321);
        assert_eq!(
            hex(&operation_bytes),
            "363dea8732a1dcb56863737592f1ceb923acce0b6373273b683797f159ecb212"
        );
        assert_integer_top_keys(&operation_bytes, 8);
        assert_eq!(
            compact_from_bytes::<HandleOperation>(&operation_bytes),
            operation
        );
        assert!(operation_bytes.len() * 100 <= cbor2::to_vec(&operation).unwrap().len() * 65);

        let event_bytes = compact_bytes(&event);
        assert_integer_top_keys(&event_bytes, 8);
        assert_eq!(compact_from_bytes::<HandleEvent>(&event_bytes), event);

        let receipt = OwnershipReceipt {
            digest: Hash::new([11; 32]),
            record,
            retire_at: Some(1234),
        };
        assert_eq!(
            compact_from_bytes::<OwnershipReceipt>(&compact_bytes(&receipt)),
            receipt
        );
    }

    fn hex(bytes: &[u8]) -> String {
        let digest = dmsg_protocol::sha256(bytes);
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn handle_config_round_trips_and_decodes_schema_11_bytes() {
        let config = Config {
            schema: crate::store::STABLE_SCHEMA,
            init: HandleInit {
                environment: Environment::Production,
                issuer_namespace: "https://dmsg.example/u/".into(),
                user_homes: vec![p(1), p(7)],
                registration_homes: vec![p(7)],
                ledger: p(2),
                ledger_fee: 10_000,
                revenue: Account {
                    owner: p(8),
                    subaccount: None,
                },
                max_pending: 1_000,
                governance: p(6),
            },
            progress: SnapshotProgress {
                snapshot: Some(LegacySnapshot {
                    source_canister: p(3),
                    snapshot_id: Hash::new([1; 32]),
                    freeze_version: 2,
                    event_tip: Hash::new([2; 32]),
                    count: 100,
                    entries_digest: Hash::new([3; 32]),
                }),
                imported: 50,
                rolling_digest: Hash::new([4; 32]),
                last_handle: Some("halfway".into()),
                sealed: false,
            },
            legacy_event_tip: Hash::new([5; 32]),
            legacy_pending: 2,
            limits: HandleLimits::default(),
            paused_homes: vec![p(7)],
            migration: MigrationState::done(),
            legacy_events_end: 12,
        };
        assert_eq!(
            compact_from_bytes::<Config>(&compact_bytes(&config)),
            config
        );

        // Simulate a legacy schema 11 map containing only keys 1, 2, 3, 5, 6.
        let mut legacy_val: cbor2::Value = cbor2::from_slice(&compact_bytes(&config)).unwrap();
        let cbor2::Value::Map(entries) = &mut legacy_val else {
            panic!("map")
        };
        entries.retain(|(k, _)| matches!(k, cbor2::Value::Integer(n) if *n <= 6u64.into()));
        let legacy_bytes = cbor2::to_vec(&legacy_val).unwrap();
        let decoded: Config = compact_from_bytes(&legacy_bytes);
        assert_eq!(decoded.limits.max_pending, 1_000);
        assert!(decoded.paused_homes.is_empty());
        assert!(!decoded.migration.is_pending());
        assert_eq!(decoded.legacy_events_end, 0);
    }
}
