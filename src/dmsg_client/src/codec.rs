//! Canonical CBOR and base64url for client records.
//!
//! Encoding is [`canonical`] (RFC 8949 core deterministic). Every incoming
//! record is decoded with [`decode`] or [`decode_value`]: the bytes are scanned
//! via [`cbor2::validate_slice_with`] before any allocation, so hostile input
//! cannot exhaust memory or recursion, and must re-encode to themselves.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use candid::Principal;
use cbor2::{SimplePolicy, TagPolicy, ValidateErrorKind, ValidateOptions, Value};
use dmsg_types::{Error, Result, ensure};
use serde::{Serialize, de::DeserializeOwned};
use zeroize::Zeroizing;

pub use dmsg_protocol::{canonical, canonical_into, digest, sha256};

/// Default size bound of one decoded record.
pub const MAX_RECORD: usize = 262_144;

const MAX_DEPTH: usize = 24;
/// Most CBOR items, map keys included, that one decoded record may hold.
pub(crate) const MAX_NODES: usize = 50_000;
const MAX_ITEMS: u64 = 25_000;

/// Canonical CBOR profile enforced on every client record and COSE envelope.
pub(crate) const CLIENT_CBOR: ValidateOptions = ValidateOptions::canonical()
    .with_max_depth(MAX_DEPTH)
    .with_max_nodes(MAX_NODES)
    .with_max_container_len(MAX_ITEMS)
    .with_i64_negative_range(true)
    .with_tags(TagPolicy::PositiveBignum128)
    .with_simples(SimplePolicy::BoolAndNull);

/// SHA-256 of `bytes` as lowercase hex.
pub fn hex_sha256(bytes: &[u8]) -> String {
    hex::encode(*sha256(bytes))
}

/// A Principal in its canonical text, as records carry it.
///
/// # Errors
/// Returns `Error::IntegrityFailed` for any other text.
pub fn principal(text: &str) -> Result<Principal> {
    let value = Principal::from_text(text).map_err(|_| Error::IntegrityFailed)?;
    ensure(value.to_text() == text, Error::IntegrityFailed)?;
    Ok(value)
}

/// A Principal a person or a client typed, in any text `from_text` takes.
///
/// # Errors
/// Returns `Error::InvalidInput` for anything else.
pub fn principal_input(text: &str) -> Result<Principal> {
    Principal::from_text(text).map_err(|_| dmsg_types::invalid("principal"))
}

/// Base64url without padding.
pub fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Decode canonical base64url: no padding, no whitespace, zero trailing bits.
///
/// # Errors
/// Any other spelling returns `Error::InvalidInput`.
pub fn unb64(text: &str) -> Result<Vec<u8>> {
    URL_SAFE_NO_PAD
        .decode(text)
        .map_err(|_| Error::InvalidInput("base64url".into()))
}

/// Serde adapter for byte fields carried as base64url text.
pub mod base64url {
    use serde::{Deserialize, Deserializer, Serializer, de::Error as _};

    /// Serialize bytes as base64url text.
    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&super::b64(bytes))
    }

    /// Deserialize canonical base64url text into bytes.
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        super::unb64(&String::deserialize(deserializer)?)
            .map_err(|_| D::Error::custom("invalid base64url"))
    }
}

/// Validate that `bytes` is a single canonical CBOR item within the client
/// data model and at most `max` bytes, without heap allocation.
pub(crate) fn validate(bytes: &[u8], max: usize) -> Result<()> {
    cbor2::validate_slice_with(bytes, &CLIENT_CBOR.with_max_bytes(max)).map_err(|err| {
        match err.kind() {
            ValidateErrorKind::EmptyInput
            | ValidateErrorKind::InputTooLarge
            | ValidateErrorKind::ContainerTooLong => Error::QuotaExceeded,
            ValidateErrorKind::DepthLimitExceeded | ValidateErrorKind::NodeLimitExceeded => {
                dmsg_types::invalid("cbor nesting")
            }
            ValidateErrorKind::IntegerRange => dmsg_types::invalid("cbor integer range"),
            ValidateErrorKind::InvalidBignum => dmsg_types::invalid("cbor bignum"),
            ValidateErrorKind::IndefiniteLength
            | ValidateErrorKind::UnsupportedTag(_)
            | ValidateErrorKind::UnsupportedSimple => Error::UnsupportedProtocol,
            _ => Error::IntegrityFailed,
        }
    })
}

/// Validate a bounded legacy CBOR item (definite lengths, no tags or floats,
/// unique map keys without requiring canonical sorting or minimal integers).
#[cfg(feature = "desktop")]
pub(crate) fn validate_legacy(
    bytes: &[u8],
    max: usize,
    max_depth: usize,
    max_nodes: usize,
    max_items: u64,
) -> Result<()> {
    let options = ValidateOptions::well_formed()
        .with_indefinite(false)
        .with_unique_map_keys(true)
        .with_utf8(false)
        .with_max_bytes(max)
        .with_max_depth(max_depth)
        .with_max_nodes(max_nodes)
        .with_max_container_len(max_items)
        .with_tags(TagPolicy::Forbid)
        .with_simples(SimplePolicy::BoolAndNull);
    cbor2::validate_slice_with(bytes, &options).map_err(|err| match err.kind() {
        ValidateErrorKind::InputTooLarge
        | ValidateErrorKind::ContainerTooLong
        | ValidateErrorKind::DepthLimitExceeded
        | ValidateErrorKind::NodeLimitExceeded => Error::QuotaExceeded,
        ValidateErrorKind::IndefiniteLength
        | ValidateErrorKind::UnsupportedTag(_)
        | ValidateErrorKind::UnsupportedSimple => Error::UnsupportedProtocol,
        _ => Error::IntegrityFailed,
    })
}

/// Decode one canonical CBOR item of at most `max` bytes into a dynamic value.
///
/// Besides canonical form this enforces the client data model: at most 24
/// levels, 50,000 items and 25,000 entries per container; strictly ascending
/// map keys; integers in `[-2^63, 2^64)` or a tag 2 bignum of 9 to 16 bytes;
/// no floats, undefined, other simple values or other tags.
///
/// # Errors
/// Empty or oversized input returns `Error::QuotaExceeded`; anything outside
/// the model returns `InvalidInput`, `UnsupportedProtocol` or `IntegrityFailed`.
pub fn decode_value(bytes: &[u8], max: usize) -> Result<Value> {
    decode_local(bytes, max)
}

/// Decode one canonical CBOR item without a re-encoding round-trip.
///
/// For authenticated local records and dynamic values. Typed wire records
/// need [`decode`] because serde can accept multiple CBOR representations.
pub(crate) fn decode_local<T: DeserializeOwned>(bytes: &[u8], max: usize) -> Result<T> {
    validate(bytes, max)?;
    cbor2::from_slice(bytes).map_err(|_| Error::IntegrityFailed)
}

/// Decode one canonical CBOR item of at most `max` bytes into `T`.
///
/// The bounds are those of [`decode_value`]. `T` must keep every entry of
/// the item unchanged: unknown or altered fields fail. A field the item
/// leaves out may be filled by `T`'s default, so a record written before
/// the field existed still reads.
///
/// # Errors
/// As [`decode_value`], and `IntegrityFailed` when `T` cannot hold the item.
pub fn decode<T: DeserializeOwned + Serialize>(bytes: &[u8], max: usize) -> Result<T> {
    validate(bytes, max)?;
    let value: T = cbor2::from_slice(bytes).map_err(|_| Error::IntegrityFailed)?;
    let mut encoded = Zeroizing::new(Vec::with_capacity(bytes.len()));
    cbor2::to_canonical_vec_into(&value, &mut encoded).map_err(|_| Error::IntegrityFailed)?;
    if encoded.as_slice() != bytes {
        ensure(
            cbor2::canonical_superset(&encoded, bytes, MAX_DEPTH),
            Error::IntegrityFailed,
        )?;
    }
    Ok(value)
}

#[cfg(test)]
mod tests;
