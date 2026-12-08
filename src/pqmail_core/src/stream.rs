//! Chunked AEAD blob streams and RFC 9162 Section 2.1 binary ciphertext
//! Merkle trees (PQMail/1 Section 2.5).

use crate::{
    Error, Result,
    akp::AeadAlg,
    cbor::{CborValue, encode_deterministic},
    crypto::{aead_open, aead_seal, hkdf_expand_sha256},
    envelope::{BlobSource, EncryptedBlobRef},
};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// Allowed chunk sizes: power-of-two in `64 KiB ..= 4 MiB`.
pub const MIN_CHUNK_SIZE: u32 = 65_536;
pub const MAX_CHUNK_SIZE: u32 = 4_194_304;

/// Validate chunk size (`64 KiB ..= 4 MiB`, power of two) and `plaintext_size`
/// (`count = max(1, ceil(plaintext_size / chunk_size)) <= 2^32`), returning
/// the chunk count.
pub fn validate_stream_params(chunk_size: u32, plaintext_size: u64) -> Result<u64> {
    if !(MIN_CHUNK_SIZE..=MAX_CHUNK_SIZE).contains(&chunk_size) || !chunk_size.is_power_of_two() {
        return Err(Error::Stream(format!("invalid chunk size: {chunk_size}")));
    }
    let cs = u64::from(chunk_size);
    let count = if plaintext_size == 0 {
        1
    } else {
        (plaintext_size - 1) / cs + 1
    };
    if count > (1u64 << 32) {
        return Err(Error::Stream("chunk index overflow (> 2^32 chunks)".into()));
    }
    Ok(count)
}

/// Derive `(chunk_key: 32 B, chunk_nonce_prefix: 8 B)` from `(blob_key, stream_id)`.
pub fn derive_chunk_secrets(
    blob_key: &[u8; 32],
    stream_id: &[u8; 16],
) -> Result<(Zeroizing<[u8; 32]>, [u8; 8])> {
    let key_vec = hkdf_expand_sha256(blob_key, b"pqmail/v1/chunk-key", stream_id, 32)?;
    let prefix_vec = hkdf_expand_sha256(blob_key, b"pqmail/v1/chunk-nonce", stream_id, 8)?;
    let mut key = Zeroizing::new([0u8; 32]);
    key.copy_from_slice(&key_vec);
    let mut prefix = [0u8; 8];
    prefix.copy_from_slice(&prefix_vec);
    Ok((key, prefix))
}

/// Compute the 12-byte nonce for chunk `chunk_index`.
pub fn chunk_nonce(nonce_prefix: &[u8; 8], chunk_index: u32) -> [u8; 12] {
    let mut out = [0u8; 12];
    out[..8].copy_from_slice(nonce_prefix);
    out[8..12].copy_from_slice(&chunk_index.to_be_bytes());
    out
}

/// Compute the canonical AAD for chunk `chunk_index`.
pub fn chunk_aad(
    aead_alg: AeadAlg,
    stream_id: &[u8; 16],
    chunk_index: u32,
    is_final: bool,
) -> Result<Vec<u8>> {
    encode_deterministic(&CborValue::Array(vec![
        CborValue::Text("pqmail/v1/chunk".into()),
        CborValue::from_i64(aead_alg.as_cose()),
        CborValue::Bytes(stream_id.to_vec()),
        CborValue::from_u64(u64::from(chunk_index)),
        CborValue::Bool(is_final),
    ]))
}

/// RFC 9162 Section 2.1 leaf hash `SHA-256(0x00 || chunk_ciphertext)`.
pub fn merkle_leaf_hash(chunk_ciphertext: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update([0x00]);
    h.update(chunk_ciphertext);
    h.finalize().into()
}

/// RFC 9162 Section 2.1 interior node hash `SHA-256(0x01 || left || right)`.
pub fn merkle_node_hash(left: &[u8; 32], right: &[u8; 32]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update([0x01]);
    h.update(left);
    h.update(right);
    h.finalize().into()
}

/// Compute the RFC 9162 Section 2.1 binary Merkle tree root over ciphertext chunks.
pub fn chunk_merkle_root(chunks: &[&[u8]]) -> Result<[u8; 32]> {
    if chunks.is_empty() {
        return Err(Error::Stream(
            "cannot compute Merkle root of 0 chunks".into(),
        ));
    }
    let leaves: Vec<[u8; 32]> = chunks.iter().map(|c| merkle_leaf_hash(c)).collect();
    Ok(reduce_merkle_tree(&leaves))
}

fn largest_power_of_two_less_than(n: usize) -> usize {
    debug_assert!(n >= 2);
    1usize << (usize::BITS - 1 - (n - 1).leading_zeros())
}

fn reduce_merkle_tree(leaves: &[[u8; 32]]) -> [u8; 32] {
    if leaves.len() == 1 {
        return leaves[0];
    }
    let k = largest_power_of_two_less_than(leaves.len());
    let left = reduce_merkle_tree(&leaves[..k]);
    let right = reduce_merkle_tree(&leaves[k..]);
    merkle_node_hash(&left, &right)
}

/// Build an RFC 9162 inclusion proof (audit path, leaf-to-root) for chunk `index`
/// in a tree of `chunks.len()` leaves.
pub fn chunk_merkle_proof(chunks: &[&[u8]], index: usize) -> Result<Vec<[u8; 32]>> {
    if index >= chunks.len() {
        return Err(Error::Stream("chunk index out of range".into()));
    }
    let leaves: Vec<[u8; 32]> = chunks.iter().map(|c| merkle_leaf_hash(c)).collect();
    let mut path = Vec::new();
    build_inclusion_path(&leaves, index, &mut path);
    Ok(path)
}

fn build_inclusion_path(leaves: &[[u8; 32]], index: usize, path: &mut Vec<[u8; 32]>) {
    if leaves.len() == 1 {
        return;
    }
    let k = largest_power_of_two_less_than(leaves.len());
    if index < k {
        build_inclusion_path(&leaves[..k], index, path);
        path.push(reduce_merkle_tree(&leaves[k..]));
    } else {
        build_inclusion_path(&leaves[k..], index - k, path);
        path.push(reduce_merkle_tree(&leaves[..k]));
    }
}

/// Verify an RFC 9162 inclusion proof for a single ciphertext chunk against
/// `expected_root` without downloading the rest of the blob.
pub fn verify_chunk_merkle_proof(
    chunk_ciphertext: &[u8],
    index: u64,
    total_chunks: u64,
    proof: &[[u8; 32]],
    expected_root: &[u8; 32],
) -> Result<()> {
    if total_chunks == 0 || index >= total_chunks {
        return Err(Error::Stream("invalid chunk index or total_chunks".into()));
    }
    let mut hash = merkle_leaf_hash(chunk_ciphertext);
    let mut fn_idx = index;
    let mut sn = total_chunks - 1;
    for sibling in proof {
        if sn == 0 {
            return Err(Error::Stream("excess Merkle proof nodes".into()));
        }
        if (fn_idx & 1) == 1 || fn_idx == sn {
            hash = merkle_node_hash(sibling, &hash);
            while fn_idx != 0 && (fn_idx & 1) == 0 {
                fn_idx >>= 1;
                sn >>= 1;
            }
        } else {
            hash = merkle_node_hash(&hash, sibling);
        }
        fn_idx >>= 1;
        sn >>= 1;
    }
    if sn != 0 || &hash != expected_root {
        return Err(Error::Stream(
            "chunk Merkle inclusion proof verification failed".into(),
        ));
    }
    Ok(())
}

/// Encrypt `plaintext` into a fixed-offset chunked AEAD ciphertext stream and
/// produce its [`EncryptedBlobRef`].
pub fn seal_blob(
    plaintext: &[u8],
    aead_alg: AeadAlg,
    chunk_size: u32,
    source: BlobSource,
) -> Result<(Vec<u8>, EncryptedBlobRef)> {
    let mut stream_id = [0u8; 16];
    let mut blob_key = [0u8; 32];
    getrandom::fill(&mut stream_id).map_err(|e| Error::Crypto(format!("OS RNG failure: {e}")))?;
    getrandom::fill(&mut blob_key).map_err(|e| Error::Crypto(format!("OS RNG failure: {e}")))?;
    seal_blob_with_keys(plaintext, stream_id, blob_key, aead_alg, chunk_size, source)
}

/// Encrypt `plaintext` with explicit `stream_id` and `blob_key`.
pub fn seal_blob_with_keys(
    plaintext: &[u8],
    stream_id: [u8; 16],
    blob_key: [u8; 32],
    aead_alg: AeadAlg,
    chunk_size: u32,
    source: BlobSource,
) -> Result<(Vec<u8>, EncryptedBlobRef)> {
    let plaintext_size = plaintext.len() as u64;
    let count = validate_stream_params(chunk_size, plaintext_size)?;
    let (key, nonce_prefix) = derive_chunk_secrets(&blob_key, &stream_id)?;
    let cs = chunk_size as usize;

    let mut ciphertext = Vec::with_capacity(plaintext.len() + (count as usize) * 16);
    let mut offsets = Vec::with_capacity(count as usize);

    for i in 0..(count as usize) {
        let start = i * cs;
        let end = ((i + 1) * cs).min(plaintext.len());
        let pt_slice = if plaintext.is_empty() {
            &[][..]
        } else {
            &plaintext[start..end]
        };
        let is_final = i + 1 == count as usize;
        let nonce = chunk_nonce(&nonce_prefix, i as u32);
        let aad = chunk_aad(aead_alg, &stream_id, i as u32, is_final)?;
        let ct = aead_seal(aead_alg, &key, &nonce, &aad, pt_slice)?;
        let ct_start = ciphertext.len();
        ciphertext.extend_from_slice(&ct);
        offsets.push((ct_start, ciphertext.len()));
    }

    let chunk_slices: Vec<&[u8]> = offsets.iter().map(|&(s, e)| &ciphertext[s..e]).collect();
    let merkle_root = chunk_merkle_root(&chunk_slices)?;

    let blob_ref = EncryptedBlobRef {
        stream_id,
        aead_alg,
        blob_key,
        chunk_size,
        plaintext_size,
        ciphertext_merkle_root: merkle_root,
        source,
    };
    Ok((ciphertext, blob_ref))
}

/// Verify total length, verify RFC 9162 `ciphertext_merkle_root`, and decrypt
/// all chunks of an encrypted blob stream.
pub fn open_blob(ciphertext: &[u8], blob_ref: &EncryptedBlobRef) -> Result<Vec<u8>> {
    let count = validate_stream_params(blob_ref.chunk_size, blob_ref.plaintext_size)?;
    let expected_ct_len = blob_ref
        .plaintext_size
        .checked_add(16u64.saturating_mul(count))
        .ok_or_else(|| Error::Stream("ciphertext length overflow".into()))?;
    if ciphertext.len() as u64 != expected_ct_len {
        return Err(Error::Stream(format!(
            "blob ciphertext length mismatch: expected {expected_ct_len}, got {}",
            ciphertext.len()
        )));
    }
    let step = (blob_ref.chunk_size as usize) + 16;
    let n = count as usize;
    let mut ct_chunks = Vec::with_capacity(n);
    for i in 0..n {
        let start = i * step;
        let end = ((i + 1) * step).min(ciphertext.len());
        ct_chunks.push(&ciphertext[start..end]);
    }
    let actual_root = chunk_merkle_root(&ct_chunks)?;
    if actual_root != blob_ref.ciphertext_merkle_root {
        return Err(Error::Stream("blob ciphertext_merkle_root mismatch".into()));
    }

    let (key, nonce_prefix) = derive_chunk_secrets(&blob_ref.blob_key, &blob_ref.stream_id)?;
    let mut out = Vec::with_capacity(blob_ref.plaintext_size as usize);
    for (i, ct) in ct_chunks.iter().enumerate() {
        let nonce = chunk_nonce(&nonce_prefix, i as u32);
        let aad = chunk_aad(blob_ref.aead_alg, &blob_ref.stream_id, i as u32, i + 1 == n)?;
        let pt = aead_open(blob_ref.aead_alg, &key, &nonce, &aad, ct)?;
        out.extend_from_slice(&pt);
    }
    Ok(out)
}

/// Decrypt a single chunk after verifying its RFC 9162 Merkle inclusion proof
/// against `blob_ref.ciphertext_merkle_root` (for random-access HTTP `Range` streaming).
pub fn open_blob_chunk(
    chunk_ciphertext: &[u8],
    chunk_index: u32,
    blob_ref: &EncryptedBlobRef,
    merkle_proof: &[[u8; 32]],
) -> Result<Vec<u8>> {
    open_blob_chunk_inner(chunk_ciphertext, chunk_index, blob_ref, Some(merkle_proof))
}

/// Decrypt a single chunk **without** verifying a Merkle inclusion proof.
///
/// The per-chunk AEAD still prevents modification, reordering, or truncation by parties that
/// do not know `blob_key`, but it does **not** prevent equivocation by the sender or another
/// co-recipient of the same message who also knows `blob_key`. Prefer [`open_blob_chunk`] or
/// [`open_blob`] whenever full sender authenticity is required.
pub fn open_blob_chunk_unverified_merkle(
    chunk_ciphertext: &[u8],
    chunk_index: u32,
    blob_ref: &EncryptedBlobRef,
) -> Result<Vec<u8>> {
    open_blob_chunk_inner(chunk_ciphertext, chunk_index, blob_ref, None)
}

fn open_blob_chunk_inner(
    chunk_ciphertext: &[u8],
    chunk_index: u32,
    blob_ref: &EncryptedBlobRef,
    merkle_proof: Option<&[[u8; 32]]>,
) -> Result<Vec<u8>> {
    let count = validate_stream_params(blob_ref.chunk_size, blob_ref.plaintext_size)?;
    if u64::from(chunk_index) >= count {
        return Err(Error::Stream("chunk index out of range".into()));
    }
    let start = u64::from(chunk_index) * u64::from(blob_ref.chunk_size);
    let size = (blob_ref.plaintext_size - start).min(u64::from(blob_ref.chunk_size));
    if chunk_ciphertext.len() as u64 != size + 16 {
        return Err(Error::Stream("incorrect ciphertext chunk length".into()));
    }
    if let Some(proof) = merkle_proof {
        verify_chunk_merkle_proof(
            chunk_ciphertext,
            u64::from(chunk_index),
            count,
            proof,
            &blob_ref.ciphertext_merkle_root,
        )?;
    }
    let (key, nonce_prefix) = derive_chunk_secrets(&blob_ref.blob_key, &blob_ref.stream_id)?;
    let nonce = chunk_nonce(&nonce_prefix, chunk_index);
    let is_final = u64::from(chunk_index) + 1 == count;
    let aad = chunk_aad(
        blob_ref.aead_alg,
        &blob_ref.stream_id,
        chunk_index,
        is_final,
    )?;
    aead_open(blob_ref.aead_alg, &key, &nonce, &aad, chunk_ciphertext)
}
