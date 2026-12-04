//! Symmetric AEAD, HKDF-Expand-SHA256, HPKE Base mode (`X-Wing` & `ML-KEM-1024`),
//! and ISO/IEC 7816-4 bucket padding for PQMail/1 (Draft v0.5).

use crate::{
    Error, MAX_PADDED_MANIFEST_LEN, Result,
    akp::{
        AeadAlg, AkpPublicKey, EncryptionAlg, MLKEM1024_PUBLIC_LEN, XWING_PUBLIC_LEN,
        validate_encryption_public_key, validate_x25519_public,
    },
};
use aes_gcm::{Aes256Gcm, KeyInit as _, aead::AeadInOut as _};
use chacha20poly1305::ChaCha20Poly1305;
use hkdf::Hkdf;
use hpke::{
    Deserializable, Kem, OpModeR, OpModeS, Serializable,
    aead::AesGcm256,
    kdf::{HkdfSha256, HkdfSha384},
    kem::{MlKem1024, XWingRejectNonContrib},
    rand_core::{TryCryptoRng, TryRng, UnwrapErr},
};

/// Minimal RNG adapter delegating directly to `getrandom::fill` so `pqmail_core`
/// compiles on both native targets and `wasm32` targets with custom backends.
pub(crate) struct OsRng;

impl TryRng for OsRng {
    type Error = getrandom::Error;

    fn try_next_u32(&mut self) -> std::result::Result<u32, Self::Error> {
        let mut buf = [0u8; 4];
        getrandom::fill(&mut buf)?;
        Ok(u32::from_le_bytes(buf))
    }

    fn try_next_u64(&mut self) -> std::result::Result<u64, Self::Error> {
        let mut buf = [0u8; 8];
        getrandom::fill(&mut buf)?;
        Ok(u64::from_le_bytes(buf))
    }

    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> std::result::Result<(), Self::Error> {
        getrandom::fill(dst)
    }
}

impl TryCryptoRng for OsRng {}
use sha2::Sha256;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

/// Private encryption key material for HPKE decapsulation.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub enum EncryptionPrivateKey {
    /// Raw 32-byte X-Wing seed (`-65551`).
    XWing([u8; 32]),
    /// Raw 64-byte FIPS 203 ML-KEM-1024 seed `(d || z)` (`-65552`).
    MlKem1024([u8; 64]),
}

impl std::fmt::Debug for EncryptionPrivateKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EncryptionPrivateKey")
            .field("alg", &self.alg())
            .field("secret", &"[REDACTED]")
            .finish()
    }
}

impl EncryptionPrivateKey {
    /// Generate a fresh random encryption private key using the OS CSPRNG.
    pub fn generate(alg: EncryptionAlg) -> Result<Self> {
        match alg {
            EncryptionAlg::XWing => {
                let mut seed = [0u8; 32];
                getrandom::fill(&mut seed)
                    .map_err(|e| Error::Crypto(format!("OS RNG failure: {e}")))?;
                Ok(Self::XWing(seed))
            }
            EncryptionAlg::MlKem1024 => {
                let mut seed = [0u8; 64];
                getrandom::fill(&mut seed)
                    .map_err(|e| Error::Crypto(format!("OS RNG failure: {e}")))?;
                Ok(Self::MlKem1024(seed))
            }
        }
    }

    /// Algorithm of this encryption key.
    pub fn alg(&self) -> EncryptionAlg {
        match self {
            Self::XWing(_) => EncryptionAlg::XWing,
            Self::MlKem1024(_) => EncryptionAlg::MlKem1024,
        }
    }

    /// Derive the corresponding validated closed AKP public key.
    pub fn public_key(&self) -> AkpPublicKey {
        match self {
            Self::XWing(seed) => {
                let sk = <XWingRejectNonContrib as Kem>::PrivateKey::from_bytes(seed)
                    .expect("32-byte X-Wing seed is valid");
                let pk = XWingRejectNonContrib::sk_to_pk(&sk);
                let mut out = vec![0u8; XWING_PUBLIC_LEN];
                pk.write_exact(&mut out);
                AkpPublicKey::new_encryption(EncryptionAlg::XWing, out)
                    .expect("derived X-Wing public key is valid")
            }
            Self::MlKem1024(seed) => {
                let sk = <MlKem1024 as Kem>::PrivateKey::from_bytes(seed)
                    .expect("64-byte ML-KEM-1024 seed is valid");
                let pk = MlKem1024::sk_to_pk(&sk);
                let mut out = vec![0u8; MLKEM1024_PUBLIC_LEN];
                pk.write_exact(&mut out);
                AkpPublicKey::new_encryption(EncryptionAlg::MlKem1024, out)
                    .expect("derived ML-KEM-1024 public key is valid")
            }
        }
    }
}

/// RFC 5869 `HKDF-Expand-SHA256(prk, label || ctx, len)`.
pub fn hkdf_expand_sha256(prk: &[u8], label: &[u8], ctx: &[u8], len: usize) -> Result<Vec<u8>> {
    let hk = Hkdf::<Sha256>::from_prk(prk)
        .map_err(|_| Error::Crypto("invalid HKDF-SHA256 PRK length".into()))?;
    let mut info = Vec::with_capacity(label.len() + ctx.len());
    info.extend_from_slice(label);
    info.extend_from_slice(ctx);
    let mut out = vec![0u8; len];
    hk.expand(&info, &mut out)
        .map_err(|_| Error::Crypto("HKDF-Expand-SHA256 output length too large".into()))?;
    Ok(out)
}

/// Seal `plaintext` with `AES-256-GCM` (`3`) or `ChaCha20-Poly1305` (`24`),
/// returning `ciphertext || 16-byte tag`.
pub fn aead_seal(
    alg: AeadAlg,
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>> {
    let mut buf = plaintext.to_vec();
    match alg {
        AeadAlg::Aes256Gcm => {
            let cipher = Aes256Gcm::new(key.into());
            let tag = cipher
                .encrypt_inout_detached(nonce.into(), aad, buf.as_mut_slice().into())
                .map_err(|_| Error::Crypto("AES-256-GCM encryption failed".into()))?;
            buf.extend_from_slice(tag.as_slice());
        }
        AeadAlg::ChaCha20Poly1305 => {
            let cipher = ChaCha20Poly1305::new(key.into());
            let tag = cipher
                .encrypt_inout_detached(nonce.into(), aad, buf.as_mut_slice().into())
                .map_err(|_| Error::Crypto("ChaCha20-Poly1305 encryption failed".into()))?;
            buf.extend_from_slice(tag.as_slice());
        }
    }
    Ok(buf)
}

/// Open `ciphertext || 16-byte tag` with `AES-256-GCM` (`3`) or `ChaCha20-Poly1305` (`24`).
pub fn aead_open(
    alg: AeadAlg,
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    ct_with_tag: &[u8],
) -> Result<Vec<u8>> {
    if ct_with_tag.len() < 16 {
        return Err(Error::Crypto("AEAD ciphertext shorter than 16-byte tag".into()));
    }
    let split = ct_with_tag.len() - 16;
    let mut buf = ct_with_tag[..split].to_vec();
    let tag_bytes: [u8; 16] = ct_with_tag[split..]
        .try_into()
        .map_err(|_| Error::Crypto("invalid AEAD tag length".into()))?;
    match alg {
        AeadAlg::Aes256Gcm => {
            let cipher = Aes256Gcm::new(key.into());
            cipher
                .decrypt_inout_detached(
                    nonce.into(),
                    aad,
                    buf.as_mut_slice().into(),
                    (&tag_bytes).into(),
                )
                .map_err(|_| Error::Crypto("AES-256-GCM authentication failed".into()))?;
        }
        AeadAlg::ChaCha20Poly1305 => {
            let cipher = ChaCha20Poly1305::new(key.into());
            cipher
                .decrypt_inout_detached(
                    nonce.into(),
                    aad,
                    buf.as_mut_slice().into(),
                    (&tag_bytes).into(),
                )
                .map_err(|_| Error::Crypto("ChaCha20-Poly1305 authentication failed".into()))?;
        }
    }
    Ok(buf)
}

/// HPKE Base mode single-shot seal (`aad = b""`) sealing the 32-byte `MEK`
/// directly to a recipient's encryption AKP public key.
pub fn hpke_seal_mek(
    recipient_key: &AkpPublicKey,
    info: &[u8],
    mek: &[u8; 32],
) -> Result<(Vec<u8>, [u8; 48])> {
    let alg = EncryptionAlg::from_cose(recipient_key.alg)?;
    validate_encryption_public_key(alg, &recipient_key.pub_bytes)?;
    let mut rng = UnwrapErr(OsRng);
    let (enc_bytes, ct_vec) = match alg {
        EncryptionAlg::XWing => {
            let pk = <XWingRejectNonContrib as Kem>::PublicKey::from_bytes(
                &recipient_key.pub_bytes,
            )
            .map_err(|_| Error::Key("invalid X-Wing recipient key".into()))?;
            let (enc, ct) = hpke::single_shot_seal_with_rng::<
                AesGcm256,
                HkdfSha256,
                XWingRejectNonContrib,
            >(&OpModeS::Base, &pk, info, mek, &[], &mut rng)
            .map_err(|_| Error::Crypto("X-Wing HPKE seal failed".into()))?;
            (enc.to_bytes().to_vec(), ct)
        }
        EncryptionAlg::MlKem1024 => {
            let pk = <MlKem1024 as Kem>::PublicKey::from_bytes(&recipient_key.pub_bytes)
                .map_err(|_| Error::Key("invalid ML-KEM-1024 recipient key".into()))?;
            let (enc, ct) = hpke::single_shot_seal_with_rng::<AesGcm256, HkdfSha384, MlKem1024>(
                &OpModeS::Base,
                &pk,
                info,
                mek,
                &[],
                &mut rng,
            )
            .map_err(|_| Error::Crypto("ML-KEM-1024 HPKE seal failed".into()))?;
            (enc.to_bytes().to_vec(), ct)
        }
    };
    let ct: [u8; 48] = ct_vec
        .try_into()
        .map_err(|_| Error::Crypto("HPKE MEK ciphertext must be 48 bytes".into()))?;
    Ok((enc_bytes, ct))
}

/// HPKE Base mode single-shot open (`aad = b""`) recovering a 32-byte `MEK`.
pub fn hpke_open_mek(
    private_key: &EncryptionPrivateKey,
    enc: &[u8],
    info: &[u8],
    ciphertext: &[u8; 48],
) -> Result<Zeroizing<[u8; 32]>> {
    let alg = private_key.alg();
    if enc.len() != alg.enc_len() {
        return Err(Error::Crypto(format!(
            "invalid {:?} enc length: expected {}, got {}",
            alg,
            alg.enc_len(),
            enc.len()
        )));
    }
    let pt = match private_key {
        EncryptionPrivateKey::XWing(seed) => {
            validate_x25519_public(&enc[1088..1120])?;
            let sk = <XWingRejectNonContrib as Kem>::PrivateKey::from_bytes(seed)
                .map_err(|_| Error::Key("invalid X-Wing private seed".into()))?;
            let encapped = <XWingRejectNonContrib as Kem>::EncappedKey::from_bytes(enc)
                .map_err(|_| Error::Crypto("invalid X-Wing encapped key".into()))?;
            hpke::single_shot_open::<AesGcm256, HkdfSha256, XWingRejectNonContrib>(
                &OpModeR::Base,
                &sk,
                &encapped,
                info,
                ciphertext,
                &[],
            )
            .map_err(|_| Error::Crypto("X-Wing HPKE open failed".into()))?
        }
        EncryptionPrivateKey::MlKem1024(seed) => {
            let sk = <MlKem1024 as Kem>::PrivateKey::from_bytes(seed)
                .map_err(|_| Error::Key("invalid ML-KEM-1024 private seed".into()))?;
            let encapped = <MlKem1024 as Kem>::EncappedKey::from_bytes(enc)
                .map_err(|_| Error::Crypto("invalid ML-KEM-1024 encapped key".into()))?;
            hpke::single_shot_open::<AesGcm256, HkdfSha384, MlKem1024>(
                &OpModeR::Base,
                &sk,
                &encapped,
                info,
                ciphertext,
                &[],
            )
            .map_err(|_| Error::Crypto("ML-KEM-1024 HPKE open failed".into()))?
        }
    };
    let mut mek = Zeroizing::new([0u8; 32]);
    if pt.len() != 32 {
        return Err(Error::Crypto("HPKE decrypted MEK is not 32 bytes".into()));
    }
    mek.copy_from_slice(&pt);
    Ok(mek)
}

/// Apply ISO/IEC 7816-4 padding (`data || 0x80 || 0x00*`) up to the smallest
/// power-of-two bucket `B` satisfying `max(32, data.len() + 1) <= B <= 2 MiB`.
pub fn pad_iso7816_bucket(data: &[u8]) -> Result<Vec<u8>> {
    let min_len = data
        .len()
        .checked_add(1)
        .ok_or_else(|| Error::Envelope("padding length overflow".into()))?;
    if min_len > MAX_PADDED_MANIFEST_LEN {
        return Err(Error::Envelope(format!(
            "signed manifest exceeds max padded capacity ({MAX_PADDED_MANIFEST_LEN} bytes)"
        )));
    }
    let bucket = min_len.next_power_of_two().max(32);
    let mut out = Vec::with_capacity(bucket);
    out.extend_from_slice(data);
    out.push(0x80);
    out.resize(bucket, 0x00);
    Ok(out)
}

/// Remove ISO/IEC 7816-4 padding (`0x80 || 0x00*`), rejecting buffers without
/// a `0x80` delimiter.
pub fn unpad_iso7816(padded: &[u8]) -> Result<&[u8]> {
    if padded.is_empty() || padded.len() > MAX_PADDED_MANIFEST_LEN {
        return Err(Error::Envelope("invalid padded manifest length".into()));
    }
    let mut idx = padded.len();
    while idx > 0 && padded[idx - 1] == 0x00 {
        idx -= 1;
    }
    if idx == 0 || padded[idx - 1] != 0x80 {
        return Err(Error::Envelope(
            "missing 0x80 ISO/IEC 7816-4 padding delimiter".into(),
        ));
    }
    Ok(&padded[..idx - 1])
}

/// Constant-time byte slice equality comparison.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}
