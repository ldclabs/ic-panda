//! Strict RFC 8949 Section 4.2.1 Core Deterministic CBOR codec.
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

/// A deterministic CBOR data item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CborValue {
    /// Major 0 unsigned integer (`0..=u64::MAX`).
    Unsigned(u64),
    /// Major 1 negative integer (`-1 - n`, supporting full CBOR negative range).
    /// Stored as the raw CBOR argument `n` representing `-1 - n`, or via
    /// [`CborValue::Int`] helper for `i64`.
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
    let mut out = Vec::new();
    encode_item(value, &mut out, 0)?;
    Ok(out)
}

/// Decode bytes as strict RFC 8949 Section 4.2.1 Core Deterministic CBOR using
/// the standard maximum depth ([`MAX_CBOR_DEPTH`]).
pub fn decode_deterministic(bytes: &[u8]) -> Result<CborValue> {
    decode_deterministic_with_depth(bytes, MAX_CBOR_DEPTH)
}

/// Decode bytes as strict Core Deterministic CBOR with an explicit depth limit.
pub fn decode_deterministic_with_depth(bytes: &[u8], max_depth: usize) -> Result<CborValue> {
    let mut cursor = 0usize;
    let mut nodes = 0usize;
    let value = decode_item(bytes, &mut cursor, 0, max_depth, &mut nodes)?;
    if cursor != bytes.len() {
        return Err(Error::Cbor(format!(
            "trailing unconsumed bytes after CBOR root: {} extra bytes",
            bytes.len() - cursor
        )));
    }
    Ok(value)
}

fn write_head(out: &mut Vec<u8>, major: u8, n: u64) {
    let prefix = major << 5;
    if n < 24 {
        out.push(prefix | (n as u8));
    } else if n <= u8::MAX as u64 {
        out.push(prefix | 24);
        out.push(n as u8);
    } else if n <= u16::MAX as u64 {
        out.push(prefix | 25);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    } else if n <= u32::MAX as u64 {
        out.push(prefix | 26);
        out.extend_from_slice(&(n as u32).to_be_bytes());
    } else {
        out.push(prefix | 27);
        out.extend_from_slice(&n.to_be_bytes());
    }
}

fn encode_item(value: &CborValue, out: &mut Vec<u8>, depth: usize) -> Result<()> {
    if depth > MAX_CBOR_DEPTH {
        return Err(Error::Cbor("CBOR max depth exceeded".into()));
    }
    match value {
        CborValue::Unsigned(v) => write_head(out, 0, *v),
        CborValue::Negative(n) => write_head(out, 1, *n),
        CborValue::Bytes(bytes) => {
            write_head(out, 2, bytes.len() as u64);
            out.extend_from_slice(bytes);
        }
        CborValue::Text(text) => {
            let b = text.as_bytes();
            write_head(out, 3, b.len() as u64);
            out.extend_from_slice(b);
        }
        CborValue::Array(items) => {
            write_head(out, 4, items.len() as u64);
            for item in items {
                encode_item(item, out, depth + 1)?;
            }
        }
        CborValue::Map(entries) => {
            let mut encoded_pairs = Vec::with_capacity(entries.len());
            for (k, v) in entries {
                let mut kb = Vec::new();
                encode_item(k, &mut kb, depth + 1)?;
                let mut vb = Vec::new();
                encode_item(v, &mut vb, depth + 1)?;
                encoded_pairs.push((kb, vb));
            }
            encoded_pairs.sort_by(|a, b| a.0.cmp(&b.0));
            for pair in encoded_pairs.windows(2) {
                if pair[0].0 == pair[1].0 {
                    return Err(Error::Cbor("duplicate CBOR map key".into()));
                }
            }
            write_head(out, 5, encoded_pairs.len() as u64);
            for (kb, vb) in encoded_pairs {
                out.extend_from_slice(&kb);
                out.extend_from_slice(&vb);
            }
        }
        CborValue::Tag(tag, inner) => {
            write_head(out, 6, *tag);
            encode_item(inner, out, depth + 1)?;
        }
        CborValue::Bool(b) => out.push(if *b { 0xf5 } else { 0xf4 }),
    }
    Ok(())
}

fn read_uint_arg(bytes: &[u8], cursor: &mut usize, ai: u8) -> Result<u64> {
    match ai {
        0..=23 => Ok(u64::from(ai)),
        24 => {
            if *cursor + 1 > bytes.len() {
                return Err(Error::Cbor("truncated CBOR 1-byte uint".into()));
            }
            let v = u64::from(bytes[*cursor]);
            *cursor += 1;
            if v < 24 {
                return Err(Error::Cbor("non-shortest 1-byte CBOR integer encoding".into()));
            }
            Ok(v)
        }
        25 => {
            if *cursor + 2 > bytes.len() {
                return Err(Error::Cbor("truncated CBOR 2-byte uint".into()));
            }
            let v = u64::from(u16::from_be_bytes([bytes[*cursor], bytes[*cursor + 1]]));
            *cursor += 2;
            if v <= u8::MAX as u64 {
                return Err(Error::Cbor("non-shortest 2-byte CBOR integer encoding".into()));
            }
            Ok(v)
        }
        26 => {
            if *cursor + 4 > bytes.len() {
                return Err(Error::Cbor("truncated CBOR 4-byte uint".into()));
            }
            let v = u64::from(u32::from_be_bytes([
                bytes[*cursor],
                bytes[*cursor + 1],
                bytes[*cursor + 2],
                bytes[*cursor + 3],
            ]));
            *cursor += 4;
            if v <= u16::MAX as u64 {
                return Err(Error::Cbor("non-shortest 4-byte CBOR integer encoding".into()));
            }
            Ok(v)
        }
        27 => {
            if *cursor + 8 > bytes.len() {
                return Err(Error::Cbor("truncated CBOR 8-byte uint".into()));
            }
            let mut arr = [0u8; 8];
            arr.copy_from_slice(&bytes[*cursor..*cursor + 8]);
            *cursor += 8;
            let v = u64::from_be_bytes(arr);
            if v <= u32::MAX as u64 {
                return Err(Error::Cbor("non-shortest 8-byte CBOR integer encoding".into()));
            }
            Ok(v)
        }
        _ => Err(Error::Cbor(format!(
            "indefinite or invalid CBOR additional info: {ai}"
        ))),
    }
}

fn read_len(bytes: &[u8], cursor: &mut usize, ai: u8) -> Result<usize> {
    let raw = read_uint_arg(bytes, cursor, ai)?;
    usize::try_from(raw).map_err(|_| Error::Cbor("CBOR length exceeds platform usize".into()))
}

fn decode_item(
    bytes: &[u8],
    cursor: &mut usize,
    depth: usize,
    max_depth: usize,
    nodes: &mut usize,
) -> Result<CborValue> {
    *nodes += 1;
    if *nodes > MAX_CBOR_NODES {
        return Err(Error::Cbor("CBOR max item count exceeded".into()));
    }
    if depth > max_depth {
        return Err(Error::Cbor("CBOR max depth exceeded".into()));
    }
    if *cursor >= bytes.len() {
        return Err(Error::Cbor("unexpected end of CBOR input".into()));
    }
    let ib = bytes[*cursor];
    *cursor += 1;
    let major = ib >> 5;
    let ai = ib & 0x1f;

    match major {
        0 => Ok(CborValue::Unsigned(read_uint_arg(bytes, cursor, ai)?)),
        1 => Ok(CborValue::Negative(read_uint_arg(bytes, cursor, ai)?)),
        2 => {
            let len = read_len(bytes, cursor, ai)?;
            let end = cursor
                .checked_add(len)
                .ok_or_else(|| Error::Cbor("CBOR bstr length overflow".into()))?;
            if end > bytes.len() {
                return Err(Error::Cbor("truncated CBOR bstr".into()));
            }
            let out = bytes[*cursor..end].to_vec();
            *cursor = end;
            Ok(CborValue::Bytes(out))
        }
        3 => {
            let len = read_len(bytes, cursor, ai)?;
            let end = cursor
                .checked_add(len)
                .ok_or_else(|| Error::Cbor("CBOR tstr length overflow".into()))?;
            if end > bytes.len() {
                return Err(Error::Cbor("truncated CBOR tstr".into()));
            }
            let text = std::str::from_utf8(&bytes[*cursor..end])
                .map_err(|_| Error::Cbor("invalid UTF-8 in CBOR tstr".into()))?
                .to_owned();
            *cursor = end;
            Ok(CborValue::Text(text))
        }
        4 => {
            let len = read_len(bytes, cursor, ai)?;
            if len > bytes.len().saturating_sub(*cursor) {
                return Err(Error::Cbor("truncated CBOR array".into()));
            }
            let mut items = Vec::with_capacity(len.min(MAX_CBOR_NODES.saturating_sub(*nodes)));
            for _ in 0..len {
                items.push(decode_item(bytes, cursor, depth + 1, max_depth, nodes)?);
            }
            Ok(CborValue::Array(items))
        }
        5 => {
            let len = read_len(bytes, cursor, ai)?;
            if len.saturating_mul(2) > bytes.len().saturating_sub(*cursor) {
                return Err(Error::Cbor("truncated CBOR map".into()));
            }
            let mut entries =
                Vec::with_capacity(len.min(MAX_CBOR_NODES.saturating_sub(*nodes) / 2));
            let mut prev_key_bytes: Option<&[u8]> = None;
            for _ in 0..len {
                let key_start = *cursor;
                let key = decode_item(bytes, cursor, depth + 1, max_depth, nodes)?;
                let key_bytes = &bytes[key_start..*cursor];
                if let Some(prev) = prev_key_bytes
                    && prev >= key_bytes
                {
                    return Err(Error::Cbor(
                        "non-canonical or duplicate CBOR map key order".into(),
                    ));
                }
                prev_key_bytes = Some(key_bytes);
                let val = decode_item(bytes, cursor, depth + 1, max_depth, nodes)?;
                entries.push((key, val));
            }
            Ok(CborValue::Map(entries))
        }
        6 => {
            let tag = read_uint_arg(bytes, cursor, ai)?;
            let inner = decode_item(bytes, cursor, depth + 1, max_depth, nodes)?;
            Ok(CborValue::Tag(tag, Box::new(inner)))
        }
        7 => match ai {
            20 => Ok(CborValue::Bool(false)),
            21 => Ok(CborValue::Bool(true)),
            _ => Err(Error::Cbor(format!(
                "floating-point, null, or simple value forbidden: ai={ai}"
            ))),
        },
        _ => unreachable!(),
    }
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
