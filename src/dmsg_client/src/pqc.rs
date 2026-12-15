//! Post-quantum primitives for Phase 0/1: X-Wing HPKE (`0x647a`, HKDF-SHA256,
//! AES-256-GCM, Base mode) and the offline asymmetric `PQ Recovery Kit` card
//! format (`DMSG-PQK1-...`).
//!
//! X-Wing secret keys are stored and exchanged directly as the 32-byte raw
//! X-Wing seed (`draft-connolly-cfrg-xwing-kem`), matching `@noble/post-quantum`
//! `ml_kem768_x25519.keygen(seed)` without an extra HPKE `DeriveKeyPair` layer.

use crate::{
    codec::{canonical, digest},
    crypto::{Key, random_key},
};
pub use dmsg_protocol::{
    pq_kem_key_digest, pq_keys_root, pq_leaf_key, pq_recovery_kit_digest, pq_sig_key_digest,
    pq_signing_key_message, root_recipients_digest_v3, validate_pq_sig_public, verify_mldsa65,
};
pub use dmsg_types::user::{
    CLASSIC_HPKE_SUITE, MLDSA65_PUBLIC_LEN, MLDSA65_SEED_LEN, MLDSA65_SIGNATURE_LEN, MLDSA65_SUITE,
    PQ_RECOVERY_KIT_ID_LEN, PQ_SNAPSHOT_SCHEMA, ROOT_SUITE_V4, XWING_PUBLIC_LEN, XWING_SUITE,
};
use dmsg_types::{Error, Hash, Result, ensure};
use hpke::{
    Deserializable, Kem, OpModeR, OpModeS, Serializable,
    aead::AesGcm256,
    kdf::HkdfSha256,
    kem::XWing,
    rand_core::{CryptoRng, UnwrapErr},
};
use serde::{Deserialize, Serialize};
use serde_bytes::Bytes;
use std::fmt;
use zeroize::Zeroizing;

/// IANA / HPKE KEM identifier for X-Wing (`MLKEM768-X25519`).
pub const XWING_KEM_ID: u16 = 0x647a;

/// Byte length of an X-Wing raw private seed.
pub const XWING_SEED_LEN: usize = 32;

/// Byte length of an X-Wing encapsulated key (`enc` / ciphertext).
pub const XWING_ENC_LEN: usize = 1120;

/// Maximum HPKE `info` length accepted without hitting RFC 9180 / crate bounds.
pub const MAX_HPKE_INFO_LEN: usize = 65_530;

/// Format version byte embedded inside a `PQ Recovery Kit` v1 paper card.
pub const PQ_RECOVERY_KIT_VERSION: u8 = 1;

/// Canonical human-readable prefix of a `PQ Recovery Kit` v1 paper card.
pub const PQ_RECOVERY_KIT_PREFIX: &str = "DMSG-PQK1-";

const PQ_RECOVERY_KIT_CHECKSUM_LEN: usize = 6;
const PQ_RECOVERY_KIT_RAW_LEN: usize =
    1 + PQ_RECOVERY_KIT_ID_LEN + XWING_SEED_LEN + PQ_RECOVERY_KIT_CHECKSUM_LEN;
const PQ_RECOVERY_KIT_CROCKFORD_LEN: usize = (PQ_RECOVERY_KIT_RAW_LEN * 8) / 5;
const CROCKFORD_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// An X-Wing HPKE base-mode envelope carrying raw binary bytes (`bstr` in CBOR).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct XWingEnvelope {
    /// The 1,120-byte X-Wing encapsulated key (`enc`).
    #[serde(with = "serde_bytes")]
    pub enc: Vec<u8>,
    /// AES-256-GCM ciphertext and 16-byte authentication tag.
    #[serde(with = "serde_bytes")]
    pub ciphertext: Vec<u8>,
}

/// Offline asymmetric X-Wing recovery kit (`kit_id` + 32-byte raw `rk_seed`).
///
/// The seed is zeroized on drop and redacted from `Debug` output; devices must
/// never persist `seed` after paper-card readback verification completes.
#[derive(Clone, PartialEq, Eq)]
pub struct PqRecoveryKit {
    /// 16-byte random identifier tying the paper card to the on-chain commitment.
    pub kit_id: [u8; PQ_RECOVERY_KIT_ID_LEN],
    /// 32-byte raw X-Wing decapsulation seed (`rk_seed`).
    pub seed: Zeroizing<Key>,
}

impl fmt::Debug for PqRecoveryKit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PqRecoveryKit")
            .field("kit_id", &hex::encode(self.kit_id))
            .field("seed", &"[REDACTED]")
            .finish()
    }
}

impl PqRecoveryKit {
    /// Generate a fresh random recovery kit from the operating system CSPRNG.
    ///
    /// # Panics
    /// Panics if the operating system random source fails.
    pub fn generate() -> Self {
        let mut kit_id = [0u8; PQ_RECOVERY_KIT_ID_LEN];
        getrandom::fill(&mut kit_id).expect("operating system random source");
        Self {
            kit_id,
            seed: Zeroizing::new(random_key()),
        }
    }

    /// Construct a recovery kit from an explicit `kit_id` and raw 32-byte seed.
    pub fn from_parts(kit_id: [u8; PQ_RECOVERY_KIT_ID_LEN], seed: Key) -> Self {
        Self {
            kit_id,
            seed: Zeroizing::new(seed),
        }
    }

    /// Derive the 1,216-byte X-Wing public key (`rk_pub`) from `self.seed`.
    pub fn public_key(&self) -> [u8; XWING_PUBLIC_LEN] {
        xwing_public(&self.seed)
    }

    /// Compute the on-chain commitment digest binding `(kit_id, XWING_SUITE, rk_pub)`.
    pub fn public_digest(&self) -> Hash {
        pq_recovery_kit_digest(&self.kit_id, XWING_SUITE, &self.public_key())
    }

    /// Format the paper card text (`DMSG-PQK1-XXXX-...`, 22 groups of 4 chars).
    pub fn to_card_text(&self) -> Zeroizing<String> {
        let mut raw = Zeroizing::new([0u8; PQ_RECOVERY_KIT_RAW_LEN]);
        raw[0] = PQ_RECOVERY_KIT_VERSION;
        raw[1..1 + PQ_RECOVERY_KIT_ID_LEN].copy_from_slice(&self.kit_id);
        raw[1 + PQ_RECOVERY_KIT_ID_LEN..1 + PQ_RECOVERY_KIT_ID_LEN + XWING_SEED_LEN]
            .copy_from_slice(self.seed.as_ref());
        let checksum = recovery_kit_card_checksum(&self.kit_id, &self.seed);
        raw[1 + PQ_RECOVERY_KIT_ID_LEN + XWING_SEED_LEN..].copy_from_slice(&checksum);

        let encoded = encode_crockford_55(&raw);
        let mut text = String::with_capacity(
            PQ_RECOVERY_KIT_PREFIX.len()
                + PQ_RECOVERY_KIT_CROCKFORD_LEN
                + (PQ_RECOVERY_KIT_CROCKFORD_LEN / 4)
                - 1,
        );
        text.push_str(PQ_RECOVERY_KIT_PREFIX);
        for (index, chunk) in encoded.as_chunks::<4>().0.iter().enumerate() {
            if index > 0 {
                text.push('-');
            }
            text.push_str(std::str::from_utf8(chunk).expect("ASCII Crockford Base32"));
        }
        Zeroizing::new(text)
    }

    /// Parse and verify a `DMSG-PQK1-...` paper card string.
    ///
    /// Accepts case-insensitive Crockford Base32 (`I`/`L` -> `1`, `O` -> `0`)
    /// with arbitrary ASCII whitespace or hyphen grouping after the prefix.
    ///
    /// # Errors
    /// Returns `Error::InvalidInput` for syntax or alphabet errors,
    /// `Error::UnsupportedProtocol` for an unknown version prefix/byte, and
    /// `Error::IntegrityFailed` if the 48-bit card checksum does not match.
    pub fn parse_card_text(text: &str) -> Result<Self> {
        let trimmed = text.trim();
        let upper = Zeroizing::new(trimmed.to_ascii_uppercase());
        let rest = if let Some(rest) = upper.strip_prefix(PQ_RECOVERY_KIT_PREFIX) {
            rest
        } else if upper.starts_with("DMSG-PQK") {
            return Err(Error::UnsupportedProtocol);
        } else {
            return Err(Error::InvalidInput("pq recovery kit prefix".into()));
        };

        let mut values = Zeroizing::new(Vec::with_capacity(PQ_RECOVERY_KIT_CROCKFORD_LEN));
        for byte in rest.bytes() {
            if byte == b'-' || byte.is_ascii_whitespace() {
                continue;
            }
            let val = decode_crockford_byte(byte)
                .ok_or_else(|| Error::InvalidInput("pq recovery kit character".into()))?;
            values.push(val);
        }
        ensure(
            values.len() == PQ_RECOVERY_KIT_CROCKFORD_LEN,
            Error::InvalidInput("pq recovery kit length".into()),
        )?;

        let mut raw = Zeroizing::new([0u8; PQ_RECOVERY_KIT_RAW_LEN]);
        decode_crockford_88(&values, &mut raw);
        ensure(
            raw[0] == PQ_RECOVERY_KIT_VERSION,
            Error::UnsupportedProtocol,
        )?;

        let mut kit_id = [0u8; PQ_RECOVERY_KIT_ID_LEN];
        kit_id.copy_from_slice(&raw[1..1 + PQ_RECOVERY_KIT_ID_LEN]);
        let mut seed = Zeroizing::new([0u8; XWING_SEED_LEN]);
        seed.copy_from_slice(
            &raw[1 + PQ_RECOVERY_KIT_ID_LEN..1 + PQ_RECOVERY_KIT_ID_LEN + XWING_SEED_LEN],
        );
        let expected = recovery_kit_card_checksum(&kit_id, &seed);
        let actual = &raw[1 + PQ_RECOVERY_KIT_ID_LEN + XWING_SEED_LEN..];
        ensure(ct_eq(actual, &expected), Error::IntegrityFailed)?;

        Ok(Self { kit_id, seed })
    }
}

/// Derive the 1,216-byte X-Wing public key from a raw 32-byte X-Wing seed.
pub fn xwing_public(seed: &Key) -> [u8; XWING_PUBLIC_LEN] {
    let secret =
        <XWing as Kem>::PrivateKey::from_bytes(seed).expect("32-byte X-Wing seed is always valid");
    let public = XWing::sk_to_pk(&secret);
    let mut out = [0u8; XWING_PUBLIC_LEN];
    public.write_exact(&mut out);
    out
}

/// Validate that `public_key` is a syntactically valid 1,216-byte X-Wing key.
///
/// # Errors
/// Returns `Error::IntegrityFailed` for any wrong length or malformed ML-KEM
/// encapsulation key.
pub fn xwing_validate_public(public_key: &[u8]) -> Result<()> {
    dmsg_protocol::validate_xwing_public_key(public_key)?;
    pqmail_core::akp::validate_x25519_public(&public_key[1184..1216])
        .map_err(|_| Error::IntegrityFailed)?;
    <XWing as Kem>::PublicKey::from_bytes(public_key).map_err(|_| Error::IntegrityFailed)?;
    Ok(())
}

/// Perform standard X-Wing KEM encapsulation (`draft-connolly-cfrg-xwing-kem`),
/// returning `(ct: 1120 B, shared_secret: 32 B)`.
///
/// # Errors
/// Returns `Error::IntegrityFailed` if `public_key` is malformed.
pub fn xwing_encaps(public_key: &[u8]) -> Result<([u8; XWING_ENC_LEN], Zeroizing<Key>)> {
    xwing_validate_public(public_key)?;
    let recipient =
        <XWing as Kem>::PublicKey::from_bytes(public_key).map_err(|_| Error::IntegrityFailed)?;
    let (shared, enc) =
        <XWing as Kem>::encap_with_rng(&recipient, None, &mut UnwrapErr(getrandom::SysRng))
            .map_err(|_| Error::IntegrityFailed)?;
    let mut ct = [0u8; XWING_ENC_LEN];
    enc.write_exact(&mut ct);
    let mut secret = Zeroizing::new([0u8; 32]);
    secret.copy_from_slice(shared.0.as_slice());
    Ok((ct, secret))
}

/// Perform standard X-Wing KEM decapsulation using a raw 32-byte X-Wing seed.
///
/// # Errors
/// Returns `Error::IntegrityFailed` if `ct` is not a valid 1,120-byte X-Wing ciphertext.
pub fn xwing_decaps(seed: &Key, ct: &[u8]) -> Result<Zeroizing<Key>> {
    ensure(ct.len() == XWING_ENC_LEN, Error::IntegrityFailed)?;
    pqmail_core::akp::validate_x25519_public(&ct[1088..1120])
        .map_err(|_| Error::IntegrityFailed)?;
    let secret_key =
        <XWing as Kem>::PrivateKey::from_bytes(seed).expect("32-byte X-Wing seed is always valid");
    let encapped =
        <XWing as Kem>::EncappedKey::from_bytes(ct).map_err(|_| Error::IntegrityFailed)?;
    let shared =
        <XWing as Kem>::decap(&secret_key, None, &encapped).map_err(|_| Error::IntegrityFailed)?;
    let mut secret = Zeroizing::new([0u8; 32]);
    secret.copy_from_slice(shared.0.as_slice());
    Ok(secret)
}

/// Seal `plaintext` to a 1,216-byte X-Wing public key; `context` is encoded as
/// canonical CBOR and used as both HPKE `info` and AEAD `aad`.
///
/// # Errors
/// Returns `Error::IntegrityFailed` for a malformed public key and
/// `Error::QuotaExceeded` if the encoded context exceeds [`MAX_HPKE_INFO_LEN`].
pub fn xwing_seal<C: Serialize>(
    recipient: &[u8],
    plaintext: &[u8],
    context: &C,
) -> Result<XWingEnvelope> {
    xwing_seal_info(recipient, plaintext, &canonical(context))
}

/// Seal `plaintext` with explicit raw `info`, also bound as AEAD `aad`.
///
/// # Errors
/// Returns `Error::IntegrityFailed` for a malformed public key and
/// `Error::QuotaExceeded` if `info` exceeds [`MAX_HPKE_INFO_LEN`].
pub fn xwing_seal_info(recipient: &[u8], plaintext: &[u8], info: &[u8]) -> Result<XWingEnvelope> {
    xwing_seal_aad(recipient, plaintext, info, info)
}

/// Seal `plaintext` with separate HPKE `info` and AEAD `aad`.
///
/// # Errors
/// Returns `Error::IntegrityFailed` for a malformed public key and
/// `Error::QuotaExceeded` if `info` exceeds [`MAX_HPKE_INFO_LEN`].
pub fn xwing_seal_aad(
    recipient: &[u8],
    plaintext: &[u8],
    info: &[u8],
    aad: &[u8],
) -> Result<XWingEnvelope> {
    xwing_seal_with(
        recipient,
        plaintext,
        info,
        aad,
        &mut UnwrapErr(getrandom::SysRng),
    )
}

pub(crate) fn xwing_seal_with(
    recipient: &[u8],
    plaintext: &[u8],
    info: &[u8],
    aad: &[u8],
    rng: &mut impl CryptoRng,
) -> Result<XWingEnvelope> {
    ensure(info.len() <= MAX_HPKE_INFO_LEN, Error::QuotaExceeded)?;
    ensure(recipient.len() == XWING_PUBLIC_LEN, Error::IntegrityFailed)?;
    let recipient =
        <XWing as Kem>::PublicKey::from_bytes(recipient).map_err(|_| Error::IntegrityFailed)?;
    let (enc, ciphertext) = hpke::single_shot_seal_with_rng::<AesGcm256, HkdfSha256, XWing>(
        &OpModeS::Base,
        &recipient,
        info,
        plaintext,
        aad,
        rng,
    )
    .map_err(|_| Error::IntegrityFailed)?;
    Ok(XWingEnvelope {
        enc: enc.to_bytes().to_vec(),
        ciphertext,
    })
}

/// Open an [`xwing_seal`] envelope with the recipient's raw 32-byte X-Wing seed.
///
/// # Errors
/// Returns `Error::IntegrityFailed` on malformed envelopes, wrong seed, or
/// mismatched context, and `Error::QuotaExceeded` if the encoded context
/// exceeds [`MAX_HPKE_INFO_LEN`].
pub fn xwing_open<C: Serialize>(
    seed: &Key,
    envelope: &XWingEnvelope,
    context: &C,
) -> Result<Zeroizing<Vec<u8>>> {
    xwing_open_info(seed, envelope, &canonical(context))
}

/// Open an [`xwing_seal_info`] envelope with raw `info` (also used as `aad`).
///
/// # Errors
/// Returns `Error::IntegrityFailed` on malformed envelopes, wrong seed, or
/// mismatched `info`, and `Error::QuotaExceeded` if `info` exceeds
/// [`MAX_HPKE_INFO_LEN`].
pub fn xwing_open_info(
    seed: &Key,
    envelope: &XWingEnvelope,
    info: &[u8],
) -> Result<Zeroizing<Vec<u8>>> {
    xwing_open_aad(seed, envelope, info, info)
}

/// Open an [`xwing_seal_aad`] envelope with separate HPKE `info` and AEAD `aad`.
///
/// # Errors
/// Returns `Error::IntegrityFailed` on malformed envelopes, wrong seed, or
/// mismatched `info`/`aad`, and `Error::QuotaExceeded` if `info` exceeds
/// [`MAX_HPKE_INFO_LEN`].
pub fn xwing_open_aad(
    seed: &Key,
    envelope: &XWingEnvelope,
    info: &[u8],
    aad: &[u8],
) -> Result<Zeroizing<Vec<u8>>> {
    ensure(info.len() <= MAX_HPKE_INFO_LEN, Error::QuotaExceeded)?;
    ensure(
        envelope.enc.len() == XWING_ENC_LEN && envelope.ciphertext.len() >= 16,
        Error::IntegrityFailed,
    )?;
    pqmail_core::akp::validate_x25519_public(&envelope.enc[1088..1120])
        .map_err(|_| Error::IntegrityFailed)?;
    let secret =
        <XWing as Kem>::PrivateKey::from_bytes(seed).expect("32-byte X-Wing seed is always valid");
    let enc = <XWing as Kem>::EncappedKey::from_bytes(&envelope.enc)
        .map_err(|_| Error::IntegrityFailed)?;
    hpke::single_shot_open::<AesGcm256, HkdfSha256, XWing>(
        &OpModeR::Base,
        &secret,
        &enc,
        info,
        &envelope.ciphertext,
        aad,
    )
    .map(Zeroizing::new)
    .map_err(|_| Error::IntegrityFailed)
}

fn recovery_kit_card_checksum(
    kit_id: &[u8; PQ_RECOVERY_KIT_ID_LEN],
    seed: &Key,
) -> [u8; PQ_RECOVERY_KIT_CHECKSUM_LEN] {
    let hash = digest(
        "dmsg/pq-recovery-kit-card/1",
        &(
            PQ_RECOVERY_KIT_VERSION,
            Bytes::new(kit_id),
            Bytes::new(seed),
        ),
    );
    let mut out = [0u8; PQ_RECOVERY_KIT_CHECKSUM_LEN];
    out.copy_from_slice(&hash[..PQ_RECOVERY_KIT_CHECKSUM_LEN]);
    out
}

fn encode_crockford_55(
    input: &[u8; PQ_RECOVERY_KIT_RAW_LEN],
) -> Zeroizing<[u8; PQ_RECOVERY_KIT_CROCKFORD_LEN]> {
    let mut out = Zeroizing::new([0u8; PQ_RECOVERY_KIT_CROCKFORD_LEN]);
    for (&[b0, b1, b2, b3, b4], dst) in input
        .as_chunks::<5>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<8>().0.iter_mut())
    {
        dst[0] = CROCKFORD_ALPHABET[usize::from(b0 >> 3)];
        dst[1] = CROCKFORD_ALPHABET[usize::from(((b0 & 0x07) << 2) | (b1 >> 6))];
        dst[2] = CROCKFORD_ALPHABET[usize::from((b1 >> 1) & 0x1f)];
        dst[3] = CROCKFORD_ALPHABET[usize::from(((b1 & 0x01) << 4) | (b2 >> 4))];
        dst[4] = CROCKFORD_ALPHABET[usize::from(((b2 & 0x0f) << 1) | (b3 >> 7))];
        dst[5] = CROCKFORD_ALPHABET[usize::from((b3 >> 2) & 0x1f)];
        dst[6] = CROCKFORD_ALPHABET[usize::from(((b3 & 0x03) << 3) | (b4 >> 5))];
        dst[7] = CROCKFORD_ALPHABET[usize::from(b4 & 0x1f)];
    }
    out
}

fn decode_crockford_88(values: &[u8], out: &mut [u8; PQ_RECOVERY_KIT_RAW_LEN]) {
    for (&[v0, v1, v2, v3, v4, v5, v6, v7], dst) in values
        .as_chunks::<8>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<5>().0.iter_mut())
    {
        dst[0] = (v0 << 3) | (v1 >> 2);
        dst[1] = (v1 << 6) | (v2 << 1) | (v3 >> 4);
        dst[2] = (v3 << 4) | (v4 >> 1);
        dst[3] = (v4 << 7) | (v5 << 2) | (v6 >> 3);
        dst[4] = (v6 << 5) | v7;
    }
}

fn decode_crockford_byte(byte: u8) -> Option<u8> {
    match byte {
        b'0' | b'O' => Some(0),
        b'1' | b'I' | b'L' => Some(1),
        b'2'..=b'9' => Some(byte - b'0'),
        b'A'..=b'H' => Some(10 + (byte - b'A')),
        b'J'..=b'K' => Some(18 + (byte - b'J')),
        b'M'..=b'N' => Some(20 + (byte - b'M')),
        b'P'..=b'T' => Some(22 + (byte - b'P')),
        b'V'..=b'Z' => Some(27 + (byte - b'V')),
        _ => None,
    }
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    use subtle::ConstantTimeEq;
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

/// Derive the 1,952-byte FIPS 204 ML-DSA-65 public (verifying) key from a
/// 32-byte private seed.
pub fn mldsa65_public(seed: &Key) -> [u8; MLDSA65_PUBLIC_LEN] {
    let signer = cose2::ml_dsa::MlDsaSigner::from_seed(cose2::iana::AlgorithmML_DSA_65, seed, None)
        .expect("valid 32-byte ML-DSA-65 seed");
    signer
        .public_key()
        .try_into()
        .expect("ML-DSA-65 public key is 1,952 bytes")
}

/// Produce a FIPS 204 / RFC 9964 hedged (randomized) ML-DSA-65 signature
/// (3,309 bytes, empty context) over `message`.
///
/// # Errors
/// Returns `Error::Unavailable` if OS randomness fails.
pub fn mldsa65_sign(seed: &Key, message: &[u8]) -> Result<Vec<u8>> {
    let signer = cose2::ml_dsa::MlDsaSigner::from_seed(cose2::iana::AlgorithmML_DSA_65, seed, None)
        .map_err(|_| Error::IntegrityFailed)?;
    signer
        .sign_hedged(message)
        .map_err(|e| Error::Unavailable(e.to_string()))
}

/// Produce a FIPS 204 / RFC 9964 deterministic ML-DSA-65 signature (3,309
/// bytes, empty context) over `message` for reproducible test vectors.
///
/// # Errors
/// Returns `Error::IntegrityFailed` if signing fails.
pub fn mldsa65_sign_deterministic(seed: &Key, message: &[u8]) -> Result<Vec<u8>> {
    let signer = cose2::ml_dsa::MlDsaSigner::from_seed(cose2::iana::AlgorithmML_DSA_65, seed, None)
        .map_err(|_| Error::IntegrityFailed)?;
    signer
        .sign_deterministic(message)
        .map_err(|_| Error::IntegrityFailed)
}

/// Generate a fresh ephemeral PQ Recovery Kit paper card for user backup.
///
/// The 32-byte seed is never persisted; it exists only in the returned
/// `card_text` and QR image so the user can record it offline and confirm via
/// [`verify_pq_recovery_kit_readback`] before registering `(kit_id, rk_pub)`.
///
/// # Errors
/// Returns `Error::Unavailable` if QR generation fails.
pub fn generate_pq_recovery_kit_card() -> Result<serde_json::Value> {
    let kit = PqRecoveryKit::generate();
    let card_text = kit.to_card_text();
    let rk_pub = kit.public_key();
    let qr = crate::qr::png_data(&card_text).ok();
    Ok(serde_json::json!({
        "kit_id": hex::encode(kit.kit_id),
        "suite": XWING_SUITE,
        "rk_pub": crate::codec::b64(&rk_pub),
        "digest": hex::encode(*kit.public_digest()),
        "card_text": card_text.as_str(),
        "qr": qr,
    }))
}

/// Verify that a re-entered or scanned paper card string matches the expected
/// `(kit_id, rk_pub)` pair before allowing `SetPqRecoveryPolicy` submission.
///
/// The decoded seed is zeroized on drop and never leaves this function.
///
/// # Errors
/// Returns `Error::InvalidInput`, `Error::UnsupportedProtocol`, or
/// `Error::IntegrityFailed` if the card text is malformed or does not match.
pub fn verify_pq_recovery_kit_readback(
    card_text: &str,
    expected_kit_id_hex: &str,
    expected_rk_pub_b64: &str,
) -> Result<()> {
    let expected_kit_id: [u8; PQ_RECOVERY_KIT_ID_LEN] = hex::decode(expected_kit_id_hex.trim())
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| dmsg_types::invalid("kit_id"))?;
    let expected_rk_pub = crate::codec::unb64(expected_rk_pub_b64.trim())?;
    xwing_validate_public(&expected_rk_pub)?;
    let parsed = PqRecoveryKit::parse_card_text(card_text)?;
    let actual_rk_pub = parsed.public_key();
    ensure(
        ct_eq(&parsed.kit_id, &expected_kit_id) && ct_eq(&actual_rk_pub, &expected_rk_pub),
        Error::IntegrityFailed,
    )
}

/// Parse an [`dmsg_types::user::ContentRecoveryMode`] from RPC/FFI strings.
///
/// # Errors
/// Returns `Error::InvalidInput` for unknown modes or malformed kit parameters.
pub fn parse_content_recovery_mode(
    mode: &str,
    kit_id_hex: Option<&str>,
    rk_pub_b64: Option<&str>,
) -> Result<dmsg_types::user::ContentRecoveryMode> {
    match mode {
        "none" => Ok(dmsg_types::user::ContentRecoveryMode::None),
        "vetkd_classic" => Ok(dmsg_types::user::ContentRecoveryMode::VetKdClassic),
        "offline_pq_kit" => {
            let kit_id_hex = kit_id_hex.ok_or_else(|| dmsg_types::invalid("kit_id"))?;
            let rk_pub_b64 = rk_pub_b64.ok_or_else(|| dmsg_types::invalid("rk_pub"))?;
            let kit_id: [u8; PQ_RECOVERY_KIT_ID_LEN] = hex::decode(kit_id_hex.trim())
                .ok()
                .and_then(|bytes| bytes.try_into().ok())
                .ok_or_else(|| dmsg_types::invalid("kit_id"))?;
            let rk_pub = crate::codec::unb64(rk_pub_b64.trim())?;
            xwing_validate_public(&rk_pub)?;
            Ok(dmsg_types::user::ContentRecoveryMode::OfflinePqKit {
                kit_id: serde_bytes::ByteArray::new(kit_id),
                suite: XWING_SUITE.into(),
                rk_pub: serde_bytes::ByteBuf::from(rk_pub),
            })
        }
        _ => Err(dmsg_types::invalid("content_recovery")),
    }
}

#[cfg(test)]
mod tests;
