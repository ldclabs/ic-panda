//! Strict RFC 8949 Section 4.2.1 Core Deterministic CBOR codec backed by [`cbor2`].
//!
//! Enforces every deterministic wire invariant required by PQMail/1:
//! - Shortest-form integer and length encodings (rejects overlong `ai = 24..27`).
//! - Definite lengths only (rejects indefinite-length items and break codes).
//! - Rejects floats (`ai = 25..27` in major 7), `null`, `undefined`, and all
//!   simple values except `false` (`20`) and `true` (`21`).
//! - Strictly increasing raw encoded key byte order in maps (rejects duplicate
//!   and out-of-order keys).
//! - Valid UTF-8 text strings (preserving U+FEFF BOM as ordinary text).
//! - Bounded nesting depth and zero unconsumed trailing bytes.

use crate::{Error, MAX_CBOR_DEPTH, MAX_CBOR_NODES, Result};
use cbor2::{SimplePolicy, ValidateOptions, Value, value::Integer};
use serde::Deserialize;

/// Base deterministic CBOR validation options for PQMail/1.
pub(crate) const PQMAIL_CBOR: ValidateOptions = ValidateOptions::canonical()
    .with_max_depth(MAX_CBOR_DEPTH)
    .with_max_nodes(MAX_CBOR_NODES)
    .with_simples(SimplePolicy::BoolOnly);

/// A deterministic CBOR data item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CborValue {
    /// Major 0 unsigned integer (`0..=u64::MAX`).
    Unsigned(u64),
    /// Major 1 negative integer (`-1 - n`, supporting full CBOR negative range).
    /// Stored as the raw CBOR argument `n` representing `-1 - n`, or via
    /// [`CborValue::from_i64`] helper for `i64`.
    Negative(u64),
    /// Major 2 byte string.
    Bytes(Vec<u8>),
    /// Major 3 UTF-8 text string.
    Text(String),
    /// Major 4 array.
    Array(Vec<CborValue>),
    /// Major 5 map stored as `(key, value)` pairs.
    ///
    /// When decoded via [`decode_deterministic`], pairs are guaranteed to be in
    /// strictly ascending canonical key-byte order with no duplicates. When
    /// encoded via [`encode_deterministic`], pairs are sorted canonically and
    /// duplicate keys are rejected.
    Map(Vec<(CborValue, CborValue)>),
    /// Major 6 semantic tag wrapping a value.
    Tag(u64, Box<CborValue>),
    /// Major 7 boolean (`false` / `true`).
    Bool(bool),
}

impl CborValue {
    /// Construct a CBOR integer from an `i64`.
    pub fn from_i64(value: i64) -> Self {
        if value >= 0 {
            Self::Unsigned(value as u64)
        } else {
            // `-1 - value` fits in `u64` even for `i64::MIN` (`-(i64::MIN + 1) = 2^63 - 1`).
            Self::Negative((-(value + 1)) as u64)
        }
    }

    /// Construct a CBOR unsigned integer from a `u64`.
    pub fn from_u64(value: u64) -> Self {
        Self::Unsigned(value)
    }

    /// Extract as `u64` if this is a non-negative integer.
    pub fn as_u64(&self) -> Option<u64> {
        match *self {
            Self::Unsigned(v) => Some(v),
            _ => None,
        }
    }

    /// Extract as `i64` if this integer fits in `i64::MIN..=i64::MAX`.
    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Self::Unsigned(v) => i64::try_from(v).ok(),
            Self::Negative(n) => {
                if n <= i64::MAX as u64 {
                    Some(-1 - (n as i64))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Extract as a byte slice if this is a byte string.
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Bytes(b) => Some(b.as_slice()),
            _ => None,
        }
    }

    /// Extract as a string slice if this is a text string.
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(s) => Some(s.as_str()),
            _ => None,
        }
    }

    /// Extract as a slice of items if this is an array.
    pub fn as_array(&self) -> Option<&[CborValue]> {
        match self {
            Self::Array(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    /// Extract as map entries if this is a map.
    pub fn as_map(&self) -> Option<&[(CborValue, CborValue)]> {
        match self {
            Self::Map(entries) => Some(entries.as_slice()),
            _ => None,
        }
    }

    /// Extract as a boolean if this is a boolean.
    pub fn as_bool(&self) -> Option<bool> {
        match *self {
            Self::Bool(b) => Some(b),
            _ => None,
        }
    }

    /// Extract `(tag, inner)` if this is a tagged item.
    pub fn as_tag(&self) -> Option<(u64, &CborValue)> {
        match self {
            Self::Tag(tag, inner) => Some((*tag, inner.as_ref())),
            _ => None,
        }
    }

    /// Look up an integer-keyed entry in a CBOR map.
    pub fn map_get_int(&self, key: i64) -> Option<&CborValue> {
        let entries = self.as_map()?;
        let target = Self::from_i64(key);
        entries.iter().find(|(k, _)| k == &target).map(|(_, v)| v)
    }

    /// Look up a text-keyed entry in a CBOR map.
    pub fn map_get_text(&self, key: &str) -> Option<&CborValue> {
        let entries = self.as_map()?;
        entries
            .iter()
            .find(|(k, _)| matches!(k, Self::Text(s) if s == key))
            .map(|(_, v)| v)
    }
}

/// Encode `value` into strict RFC 8949 Section 4.2.1 Core Deterministic CBOR.
///
/// Map entries are canonically sorted by their encoded key bytes; duplicate
/// map keys return [`Error::Cbor`].
pub fn encode_deterministic(value: &CborValue) -> Result<Vec<u8>> {
    let raw = to_cbor2_value(value, 0)?;
    cbor2::to_canonical_vec(&raw).map_err(|e| Error::Cbor(e.to_string()))
}

/// Decode bytes as strict RFC 8949 Section 4.2.1 Core Deterministic CBOR using
/// the standard maximum depth ([`MAX_CBOR_DEPTH`]).
pub fn decode_deterministic(bytes: &[u8]) -> Result<CborValue> {
    decode_deterministic_with_depth(bytes, MAX_CBOR_DEPTH)
}

/// Decode bytes as strict Core Deterministic CBOR with an explicit depth limit.
pub fn decode_deterministic_with_depth(bytes: &[u8], max_depth: usize) -> Result<CborValue> {
    let options = PQMAIL_CBOR.with_max_depth(max_depth);
    cbor2::validate_slice_with(bytes, &options).map_err(|e| Error::Cbor(e.to_string()))?;
    let mut de = cbor2::de::Deserializer::from_slice_with_recursion_limit(
        bytes,
        max_depth.saturating_add(1),
    );
    let raw = Value::deserialize(&mut de).map_err(|e| Error::Cbor(e.to_string()))?;
    from_cbor2_value(raw)
}

fn to_cbor2_value(value: &CborValue, depth: usize) -> Result<Value> {
    if depth > MAX_CBOR_DEPTH {
        return Err(Error::Cbor("CBOR max depth exceeded".into()));
    }
    Ok(match value {
        CborValue::Unsigned(v) => Value::Integer(Integer::from(*v)),
        CborValue::Negative(n) => {
            let signed = -1i128 - i128::from(*n);
            Value::Integer(Integer::try_from(signed).expect("CBOR negative range"))
        }
        CborValue::Bytes(bytes) => Value::Bytes(bytes.clone()),
        CborValue::Text(text) => Value::Text(text.clone()),
        CborValue::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| to_cbor2_value(item, depth + 1))
                .collect::<Result<Vec<_>>>()?,
        ),
        CborValue::Map(entries) => Value::Map(
            entries
                .iter()
                .map(|(k, v)| Ok((to_cbor2_value(k, depth + 1)?, to_cbor2_value(v, depth + 1)?)))
                .collect::<Result<Vec<_>>>()?,
        ),
        CborValue::Tag(tag, inner) => Value::Tag(*tag, Box::new(to_cbor2_value(inner, depth + 1)?)),
        CborValue::Bool(b) => Value::Bool(*b),
    })
}

pub(crate) fn from_cbor2_value(value: Value) -> Result<CborValue> {
    Ok(match value {
        Value::Integer(i) => {
            let n = i128::from(i);
            if n >= 0 {
                CborValue::Unsigned(n as u64)
            } else {
                CborValue::Negative((-1 - n) as u64)
            }
        }
        Value::Bytes(bytes) => CborValue::Bytes(bytes),
        Value::Text(text) => CborValue::Text(text),
        Value::Array(items) => CborValue::Array(
            items
                .into_iter()
                .map(from_cbor2_value)
                .collect::<Result<Vec<_>>>()?,
        ),
        Value::Map(entries) => CborValue::Map(
            entries
                .into_iter()
                .map(|(k, v)| Ok((from_cbor2_value(k)?, from_cbor2_value(v)?)))
                .collect::<Result<Vec<_>>>()?,
        ),
        Value::Tag(tag, inner) => CborValue::Tag(tag, Box::new(from_cbor2_value(*inner)?)),
        Value::Bool(b) => CborValue::Bool(b),
        Value::Float(_) | Value::Null | Value::Simple(_) => {
            return Err(Error::Cbor(
                "floating-point, null, or simple value forbidden".into(),
            ));
        }
        _ => return Err(Error::Cbor("unsupported CBOR value".into())),
    })
}

/// Validate that `key` is a valid PQMail `ext-key` (`int >= 65536` or
/// `tstr` of length `1..=64`).
pub fn is_valid_ext_key(key: &CborValue) -> bool {
    match key {
        CborValue::Unsigned(v) => *v >= 65_536,
        CborValue::Text(s) => !s.is_empty() && s.len() <= 64,
        _ => false,
    }
}

/// Validate that every key in `entries` is either in `known_int_keys` or is a
/// valid `ext-key`.
pub fn validate_extensible_map_keys(
    entries: &[(CborValue, CborValue)],
    known_int_keys: &[i64],
) -> Result<()> {
    for (k, _) in entries {
        if let Some(i) = k.as_i64()
            && known_int_keys.contains(&i)
        {
            continue;
        }
        if is_valid_ext_key(k) {
            continue;
        }
        return Err(Error::Cbor(format!("disallowed map key: {k:?}")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_cbor_node_amplification_bomb() {
        // Array header for MAX_CBOR_NODES + 1 single-byte `true` items.
        let count = (MAX_CBOR_NODES + 1) as u32;
        let mut bytes = Vec::with_capacity(5 + count as usize);
        bytes.push(0x9a); // major 4, 4-byte uint length
        bytes.extend_from_slice(&count.to_be_bytes());
        bytes.resize(bytes.len() + count as usize, 0xf5);
        assert!(decode_deterministic(&bytes).is_err());
    }
}
