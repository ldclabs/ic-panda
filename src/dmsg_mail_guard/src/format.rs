//! `DMG1` compact binary model container format, deflate compression, SHA-256 integrity verification,
//! lossless `f64 -> floor_to_f32` GBDT split threshold quantization, and structural bounds validation.

use flate2::{Compression, read::DeflateDecoder, write::DeflateEncoder};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};

/// 4-byte magic header of uncompressed `DMG1` containers.
pub const DMG1_MAGIC: [u8; 4] = *b"DMG1";

/// 4-byte magic header of deflate-compressed `DMG1` containers.
pub const DMG1_DEFLATE_MAGIC: [u8; 4] = *b"DMGZ";

/// Fixed header byte size.
pub const DMG1_HEADER_LEN: usize = 64;

/// Maximum supported tree depth (guards against malformed cyclic/deep node jumps).
pub const MAX_TREE_DEPTH: usize = 64;

/// Maximum uncompressed `DMG1` image size accepted (`8 MiB`).
pub const MAX_DMG1_UNCOMPRESSED_BYTES: usize = 8 * 1024 * 1024;

/// Leaf marker stored in [`PackedNode::feature`].
pub const LEAF_FEATURE: u8 = 255;

/// Errors returned when decoding or validating a `DMG1` binary model image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelFormatError {
    /// Image truncated or exceeds size limits.
    InvalidLength,
    /// Unknown magic or format version.
    BadMagicOrVersion,
    /// Deflate decompression failed.
    DecompressFailed,
    /// Trailing SHA-256 digest did not match header + payload.
    ChecksumMismatch,
    /// Header parameters (`hash_bits`, `dense_dim`, `trees`, `nodes`) out of range.
    InvalidHeader,
    /// Sparse `kind` entries are unsorted or reference out-of-bounds slots.
    InvalidSparseTable,
    /// Tree root, node jump offset, feature index, or depth exceeds safety bounds.
    InvalidTreeTopology,
}

/// 8-byte cache-aligned GBDT node (`2 * u8 + u16 + f32 = 8 bytes`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PackedNode {
    /// `0..dense_dim + 1` for internal split nodes, or [`LEAF_FEATURE`] (`255`) for leaf nodes.
    pub feature: u8,
    /// Bit 0: `1` if `NaN` missing values branch left (`idx + 1`), `0` if right (`idx + right_rel`).
    pub flags: u8,
    /// Relative forward offset (`>= 2`) from this node to its right child (`0` for leaves).
    pub right_rel: u16,
    /// Split threshold (`floor_to_f32(t_f64)`) for internal nodes, or leaf gain value for leaves.
    pub value: f32,
}

impl PackedNode {
    /// Construct a leaf node with `gain`.
    pub const fn leaf(gain: f32) -> Self {
        Self {
            feature: LEAF_FEATURE,
            flags: 0,
            right_rel: 0,
            value: gain,
        }
    }

    /// Construct an internal split node using lossless `f64 -> f32` threshold rounding.
    pub fn split(feature: u8, threshold_f64: f64, missing_left: bool, right_rel: u16) -> Self {
        Self {
            feature,
            flags: u8::from(missing_left),
            right_rel,
            value: floor_to_f32(threshold_f64),
        }
    }

    /// True if `NaN` missing values branch to the left child (`idx + 1`).
    pub const fn missing_left(self) -> bool {
        (self.flags & 1) != 0
    }
}

/// Losslessly convert an `f64` GBDT split threshold `t` into an `f32` threshold `t32` such that
/// for EVERY finite `f32` feature value `v`, `((v as f64) <= t) == (v <= t32)` holds identically.
pub fn floor_to_f32(t: f64) -> f32 {
    if t.is_nan() {
        return 0.0;
    }
    if t >= f64::from(f32::MAX) {
        return f32::INFINITY;
    }
    if t < f64::from(f32::MIN) {
        return f32::NEG_INFINITY;
    }
    let approx = t as f32;
    if f64::from(approx) > t {
        approx.next_down()
    } else {
        approx
    }
}

/// Validated, in-memory `DMG1` model data ready for zero-allocation inference.
#[derive(Clone, Debug)]
pub struct Dmg1Image {
    /// Feature profile identifier (`1` = native `dmsg_mail_guard` v1).
    pub feature_profile: u16,
    /// Monotonic model revision number.
    pub model_revision: u32,
    /// Word hash bit width (e.g. `19` -> `524,288` slots, or smaller in compact test models).
    pub hash_bits: u8,
    /// Number of dense structural features expected before the final `word_score` feature.
    pub dense_dim: u8,
    /// Scale and bias mapping `word_sum / sqrt(|slots|)` into `word_score`.
    pub word_scale: f32,
    /// Word linear model bias.
    pub word_bias: f32,
    /// Scale and bias for secondary `kind` linear head (`> 0` => phishing-leaning).
    pub kind_scale: f32,
    /// Secondary `kind` bias.
    pub kind_bias: f32,
    /// Platt sigmoid slope `a` in `sigma(a * raw + b)`.
    pub platt_a: f32,
    /// Platt sigmoid intercept `b`.
    pub platt_b: f32,
    /// Base GBDT margin added to tree leaf sums.
    pub base_score: f32,
    /// Shipped probability cut-off (`0.0..=1.0`).
    pub default_threshold: f32,
    /// Dense `i8` linear word weights (`len == 1 << hash_bits`).
    pub words: Vec<i8>,
    /// Sorted sparse `(slot_u32, weight_i8)` entries packed as `(slot << 8) | (weight as u8 as u32)`.
    pub sparse_kind: Vec<u32>,
    /// Root node indices into `nodes` for each tree.
    pub tree_roots: Vec<u32>,
    /// Contiguous 8-byte GBDT nodes.
    pub nodes: Vec<PackedNode>,
}

impl Dmg1Image {
    /// Encode this validated image into an uncompressed `DMG1` binary buffer with SHA-256 trailer.
    pub fn encode_raw(&self) -> Result<Vec<u8>, ModelFormatError> {
        self.validate()?;
        let slots = 1usize << self.hash_bits;
        let payload_len = DMG1_HEADER_LEN
            + slots
            + self.sparse_kind.len() * 4
            + self.tree_roots.len() * 4
            + self.nodes.len() * 8;
        let mut out = Vec::with_capacity(payload_len + 32);

        // 64-byte header
        out.extend_from_slice(&DMG1_MAGIC);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&self.feature_profile.to_le_bytes());
        out.extend_from_slice(&self.model_revision.to_le_bytes());
        out.push(self.hash_bits);
        out.push(self.dense_dim);
        out.push(1u8); // sparse kind encoding
        out.push(0u8); // reserved flags
        out.extend_from_slice(&(self.tree_roots.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // alignment padding
        out.extend_from_slice(&(self.nodes.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.sparse_kind.len() as u32).to_le_bytes());
        for f in [
            self.word_scale,
            self.word_bias,
            self.kind_scale,
            self.kind_bias,
            self.platt_a,
            self.platt_b,
            self.base_score,
            self.default_threshold,
        ] {
            out.extend_from_slice(&f.to_le_bytes());
        }
        out.extend_from_slice(&[0u8; 4]); // pad header to exact 64 bytes
        debug_assert_eq!(out.len(), DMG1_HEADER_LEN);

        // Section 1: words
        for &w in &self.words {
            out.push(w as u8);
        }
        // Section 2: sparse_kind
        for &entry in &self.sparse_kind {
            out.extend_from_slice(&entry.to_le_bytes());
        }
        // Section 3: tree_roots
        for &root in &self.tree_roots {
            out.extend_from_slice(&root.to_le_bytes());
        }
        // Section 4: nodes
        for node in &self.nodes {
            out.push(node.feature);
            out.push(node.flags);
            out.extend_from_slice(&node.right_rel.to_le_bytes());
            out.extend_from_slice(&node.value.to_le_bytes());
        }

        let digest = Sha256::digest(&out);
        out.extend_from_slice(&digest);
        Ok(out)
    }

    /// Encode this image as a deflate-compressed `DMGZ` binary container.
    pub fn encode_deflate(&self) -> Result<Vec<u8>, ModelFormatError> {
        let raw = self.encode_raw()?;
        let mut out = Vec::with_capacity(raw.len() / 2 + 16);
        out.extend_from_slice(&DMG1_DEFLATE_MAGIC);
        out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        let mut enc = DeflateEncoder::new(&mut out, Compression::best());
        enc.write_all(&raw)
            .map_err(|_| ModelFormatError::DecompressFailed)?;
        enc.finish()
            .map_err(|_| ModelFormatError::DecompressFailed)?;
        Ok(out)
    }

    /// Decode and strictly validate either a raw `DMG1` or deflate-compressed `DMGZ` image.
    pub fn decode(bytes: &[u8]) -> Result<Self, ModelFormatError> {
        if bytes.len() < 12 {
            return Err(ModelFormatError::InvalidLength);
        }
        if bytes[..4] == DMG1_DEFLATE_MAGIC {
            let expected_len =
                u32::from_le_bytes(bytes[4..8].try_into().expect("4 bytes")) as usize;
            if !(DMG1_HEADER_LEN + 32..=MAX_DMG1_UNCOMPRESSED_BYTES).contains(&expected_len) {
                return Err(ModelFormatError::InvalidLength);
            }
            let mut dec = DeflateDecoder::new(&bytes[8..]).take((expected_len + 1) as u64);
            let mut raw = Vec::with_capacity(expected_len);
            dec.read_to_end(&mut raw)
                .map_err(|_| ModelFormatError::DecompressFailed)?;
            if raw.len() != expected_len {
                return Err(ModelFormatError::InvalidLength);
            }
            return Self::decode_raw(&raw);
        }
        Self::decode_raw(bytes)
    }

    fn decode_raw(bytes: &[u8]) -> Result<Self, ModelFormatError> {
        if bytes.len() < DMG1_HEADER_LEN + 32 || bytes.len() > MAX_DMG1_UNCOMPRESSED_BYTES {
            return Err(ModelFormatError::InvalidLength);
        }
        if bytes[..4] != DMG1_MAGIC {
            return Err(ModelFormatError::BadMagicOrVersion);
        }
        let format_version = u16::from_le_bytes([bytes[4], bytes[5]]);
        if format_version != 1 {
            return Err(ModelFormatError::BadMagicOrVersion);
        }

        let body_end = bytes.len() - 32;
        let expected_hash = &bytes[body_end..];
        let actual_hash = Sha256::digest(&bytes[..body_end]);
        if actual_hash.as_slice() != expected_hash {
            return Err(ModelFormatError::ChecksumMismatch);
        }

        let feature_profile = u16::from_le_bytes([bytes[6], bytes[7]]);
        let model_revision = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        let hash_bits = bytes[12];
        let dense_dim = bytes[13];
        let kind_encoding = bytes[14];
        if !(8..=20).contains(&hash_bits) || dense_dim > 250 || kind_encoding != 1 {
            return Err(ModelFormatError::InvalidHeader);
        }

        let trees_count = u16::from_le_bytes([bytes[16], bytes[17]]) as usize;
        let total_nodes = u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]) as usize;
        let kind_nnz = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]) as usize;

        let read_f32 = |off: usize| -> Result<f32, ModelFormatError> {
            let v =
                f32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]]);
            if v.is_nan() || v.is_infinite() {
                Err(ModelFormatError::InvalidHeader)
            } else {
                Ok(v)
            }
        };

        let word_scale = read_f32(28)?;
        let word_bias = read_f32(32)?;
        let kind_scale = read_f32(36)?;
        let kind_bias = read_f32(40)?;
        let platt_a = read_f32(44)?;
        let platt_b = read_f32(48)?;
        let base_score = read_f32(52)?;
        let default_threshold = read_f32(56)?;
        if !(0.0..=1.0).contains(&default_threshold) {
            return Err(ModelFormatError::InvalidHeader);
        }

        let slots = 1usize << hash_bits;
        let expected_body = DMG1_HEADER_LEN
            .checked_add(slots)
            .and_then(|n| n.checked_add(kind_nnz.checked_mul(4)?))
            .and_then(|n| n.checked_add(trees_count.checked_mul(4)?))
            .and_then(|n| n.checked_add(total_nodes.checked_mul(8)?))
            .ok_or(ModelFormatError::InvalidLength)?;
        if expected_body != body_end {
            return Err(ModelFormatError::InvalidLength);
        }

        let mut off = DMG1_HEADER_LEN;
        let words: Vec<i8> = bytes[off..off + slots].iter().map(|&b| b as i8).collect();
        off += slots;

        let mut sparse_kind = Vec::with_capacity(kind_nnz);
        for _ in 0..kind_nnz {
            sparse_kind.push(u32::from_le_bytes([
                bytes[off],
                bytes[off + 1],
                bytes[off + 2],
                bytes[off + 3],
            ]));
            off += 4;
        }

        let mut tree_roots = Vec::with_capacity(trees_count);
        for _ in 0..trees_count {
            tree_roots.push(u32::from_le_bytes([
                bytes[off],
                bytes[off + 1],
                bytes[off + 2],
                bytes[off + 3],
            ]));
            off += 4;
        }

        let mut nodes = Vec::with_capacity(total_nodes);
        for _ in 0..total_nodes {
            let feature = bytes[off];
            let flags = bytes[off + 1];
            let right_rel = u16::from_le_bytes([bytes[off + 2], bytes[off + 3]]);
            let value = f32::from_le_bytes([
                bytes[off + 4],
                bytes[off + 5],
                bytes[off + 6],
                bytes[off + 7],
            ]);
            if value.is_nan() {
                return Err(ModelFormatError::InvalidTreeTopology);
            }
            nodes.push(PackedNode {
                feature,
                flags,
                right_rel,
                value,
            });
            off += 8;
        }

        let img = Self {
            feature_profile,
            model_revision,
            hash_bits,
            dense_dim,
            word_scale,
            word_bias,
            kind_scale,
            kind_bias,
            platt_a,
            platt_b,
            base_score,
            default_threshold,
            words,
            sparse_kind,
            tree_roots,
            nodes,
        };
        img.validate()?;
        Ok(img)
    }

    /// Validate all structural, sparse-ordering, and DAG/depth invariants of the model image.
    pub fn validate(&self) -> Result<(), ModelFormatError> {
        if !(8..=20).contains(&self.hash_bits) || self.dense_dim > 250 {
            return Err(ModelFormatError::InvalidHeader);
        }
        let slots = 1usize << self.hash_bits;
        if self.words.len() != slots {
            return Err(ModelFormatError::InvalidLength);
        }

        let mut prev_slot: Option<u32> = None;
        for &entry in &self.sparse_kind {
            let slot = entry >> 8;
            if (slot as usize) >= slots || prev_slot.is_some_and(|p| slot <= p) {
                return Err(ModelFormatError::InvalidSparseTable);
            }
            prev_slot = Some(slot);
        }

        let max_feature_idx = self.dense_dim; // `0..dense_dim` + `dense_dim` (`word_score`)
        for &root in &self.tree_roots {
            self.validate_subtree(root as usize, 0, max_feature_idx)?;
        }
        Ok(())
    }

    fn validate_subtree(
        &self,
        idx: usize,
        depth: usize,
        max_feature_idx: u8,
    ) -> Result<(), ModelFormatError> {
        if depth > MAX_TREE_DEPTH || idx >= self.nodes.len() {
            return Err(ModelFormatError::InvalidTreeTopology);
        }
        let node = self.nodes[idx];
        if node.feature == LEAF_FEATURE {
            if !node.value.is_finite() {
                return Err(ModelFormatError::InvalidTreeTopology);
            }
            return Ok(());
        }
        if node.feature > max_feature_idx || node.right_rel < 2 {
            return Err(ModelFormatError::InvalidTreeTopology);
        }
        let left = idx + 1;
        let right = idx + usize::from(node.right_rel);
        if right >= self.nodes.len() {
            return Err(ModelFormatError::InvalidTreeTopology);
        }
        self.validate_subtree(left, depth + 1, max_feature_idx)?;
        self.validate_subtree(right, depth + 1, max_feature_idx)
    }
}

/// Pack `(slot, i8_weight)` into the `u32` representation used by [`Dmg1Image::sparse_kind`].
pub const fn pack_sparse_kind(slot: u32, weight: i8) -> u32 {
    (slot << 8) | (weight as u8 as u32)
}
