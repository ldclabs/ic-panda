//! Closed RFC 9964 AKP (`kty = 7`) public keys and cryptographic public-key
//! validation (PQMail/1 Section 2.2 & 3.1).

use crate::{
    ALG_AES_256_GCM, ALG_CHACHA20_POLY1305, ALG_COMPOSITE_MLDSA65_ED25519, ALG_HPKE_MLKEM1024,
    ALG_HPKE_XWING, ALG_ML_DSA_65, ALG_ML_DSA_87, Error, Result,
    cbor::{CborValue, encode_deterministic},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Byte length of an X-Wing public key (`ML-KEM-768[1184] || X25519[32]`).
pub const XWING_PUBLIC_LEN: usize = 1216;

/// Byte length of an X-Wing encapsulated key (`ML-KEM-768 ct[1088] || X25519 epk[32]`).
pub const XWING_ENC_LEN: usize = 1120;

/// Byte length of an ML-KEM-1024 public key.
pub const MLKEM1024_PUBLIC_LEN: usize = 1568;

/// Byte length of an ML-KEM-1024 encapsulated key.
pub const MLKEM1024_ENC_LEN: usize = 1568;

/// Byte length of a `MLDSA65-Ed25519-SHA512` composite public key (`1952 || 32`).
pub const COMPOSITE_PUBLIC_LEN: usize = 1984;

/// Byte length of a `MLDSA65-Ed25519-SHA512` composite signature (`3309 || 64`).
pub const COMPOSITE_SIGNATURE_LEN: usize = 3373;

/// Byte length of an `ML-DSA-65` public key.
pub const MLDSA65_PUBLIC_LEN: usize = 1952;

/// Byte length of an `ML-DSA-65` signature.
pub const MLDSA65_SIGNATURE_LEN: usize = 3309;

/// Byte length of an `ML-DSA-87` public key.
pub const MLDSA87_PUBLIC_LEN: usize = 2592;

/// Byte length of an `ML-DSA-87` signature.
pub const MLDSA87_SIGNATURE_LEN: usize = 4627;

/// COSE key type for RFC 9964 Algorithm Key Pair (`AKP`).
pub const COSE_KTY_AKP: i64 = 7;

/// Supported symmetric AEAD algorithms for manifests and blob chunks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(i64)]
pub enum AeadAlg {
    /// AES-256-GCM (COSE `3`, default).
    Aes256Gcm = ALG_AES_256_GCM,
    /// ChaCha20/Poly1305 (COSE `24`).
    ChaCha20Poly1305 = ALG_CHACHA20_POLY1305,
}

impl AeadAlg {
    /// Parse from a COSE integer algorithm identifier.
    pub fn from_cose(alg: i64) -> Result<Self> {
        match alg {
            ALG_AES_256_GCM => Ok(Self::Aes256Gcm),
            ALG_CHACHA20_POLY1305 => Ok(Self::ChaCha20Poly1305),
            _ => Err(Error::Crypto(format!("unsupported AEAD algorithm: {alg}"))),
        }
    }

    /// Return the COSE integer algorithm identifier.
    pub fn as_cose(self) -> i64 {
        self as i64
    }
}

/// Supported HPKE recipient encryption key algorithms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(i64)]
pub enum EncryptionAlg {
    /// X-Wing (`0x647a` / HKDF-SHA256 / AES-256-GCM, COSE `-65551`, default).
    XWing = ALG_HPKE_XWING,
    /// ML-KEM-1024 (`0x0042` / HKDF-SHA384 / AES-256-GCM, COSE `-65552`).
    MlKem1024 = ALG_HPKE_MLKEM1024,
}

impl EncryptionAlg {
    /// Parse from a COSE integer algorithm identifier.
    pub fn from_cose(alg: i64) -> Result<Self> {
        match alg {
            ALG_HPKE_XWING => Ok(Self::XWing),
            ALG_HPKE_MLKEM1024 => Ok(Self::MlKem1024),
            _ => Err(Error::Key(format!("unsupported encryption algorithm: {alg}"))),
        }
    }

    /// Return the COSE integer algorithm identifier.
    pub fn as_cose(self) -> i64 {
        self as i64
    }

    /// Expected public key byte length.
    pub fn public_key_len(self) -> usize {
        match self {
            Self::XWing => XWING_PUBLIC_LEN,
            Self::MlKem1024 => MLKEM1024_PUBLIC_LEN,
        }
    }

    /// Expected HPKE encapsulated key (`enc`) byte length.
    pub fn enc_len(self) -> usize {
        match self {
            Self::XWing => XWING_ENC_LEN,
            Self::MlKem1024 => MLKEM1024_ENC_LEN,
        }
    }
}

/// Supported `COSE_Sign1` signing algorithms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(i64)]
pub enum SigningAlg {
    /// `MLDSA65-Ed25519-SHA512` (RFC 10073 construction, COSE `-65550`, default).
    CompositeMlDsa65Ed25519 = ALG_COMPOSITE_MLDSA65_ED25519,
    /// Pure `ML-DSA-65` (RFC 9964, COSE `-49`).
    MlDsa65 = ALG_ML_DSA_65,
    /// Pure `ML-DSA-87` (RFC 9964, COSE `-50`).
    MlDsa87 = ALG_ML_DSA_87,
}

impl SigningAlg {
    /// Parse from a COSE integer algorithm identifier.
    pub fn from_cose(alg: i64) -> Result<Self> {
        match alg {
            ALG_COMPOSITE_MLDSA65_ED25519 => Ok(Self::CompositeMlDsa65Ed25519),
            ALG_ML_DSA_65 => Ok(Self::MlDsa65),
            ALG_ML_DSA_87 => Ok(Self::MlDsa87),
            _ => Err(Error::Key(format!("unsupported signing algorithm: {alg}"))),
        }
    }

    /// Return the COSE integer algorithm identifier.
    pub fn as_cose(self) -> i64 {
        self as i64
    }

    /// Expected public key byte length.
    pub fn public_key_len(self) -> usize {
        match self {
            Self::CompositeMlDsa65Ed25519 => COMPOSITE_PUBLIC_LEN,
            Self::MlDsa65 => MLDSA65_PUBLIC_LEN,
            Self::MlDsa87 => MLDSA87_PUBLIC_LEN,
        }
    }

    /// Expected signature byte length.
    pub fn signature_len(self) -> usize {
        match self {
            Self::CompositeMlDsa65Ed25519 => COMPOSITE_SIGNATURE_LEN,
            Self::MlDsa65 => MLDSA65_SIGNATURE_LEN,
            Self::MlDsa87 => MLDSA87_SIGNATURE_LEN,
        }
    }
}

/// A validated closed RFC 9964 AKP public key (`{1: 7, 3: alg, -1: pub}`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AkpPublicKey {
    /// COSE algorithm identifier (`3`).
    pub alg: i64,
    /// Raw public key bytes (`-1`).
    pub pub_bytes: Vec<u8>,
}

impl AkpPublicKey {
    /// Construct a closed AKP public key for an encryption algorithm, validating
    /// all cryptographic invariants immediately.
    pub fn new_encryption(alg: EncryptionAlg, pub_bytes: Vec<u8>) -> Result<Self> {
        validate_encryption_public_key(alg, &pub_bytes)?;
        Ok(Self {
            alg: alg.as_cose(),
            pub_bytes,
        })
    }

    /// Construct a closed AKP public key for a signing algorithm, validating
    /// all cryptographic invariants immediately.
    pub fn new_signing(alg: SigningAlg, pub_bytes: Vec<u8>) -> Result<Self> {
        validate_signing_public_key(alg, &pub_bytes)?;
        Ok(Self {
            alg: alg.as_cose(),
            pub_bytes,
        })
    }

    /// Convert into the exact 3-entry closed CBOR map `{1: 7, 3: alg, -1: pub}`.
    pub fn to_cbor_value(&self) -> CborValue {
        CborValue::Map(vec![
            (CborValue::from_i64(1), CborValue::from_i64(COSE_KTY_AKP)),
            (CborValue::from_i64(3), CborValue::from_i64(self.alg)),
            (
                CborValue::from_i64(-1),
                CborValue::Bytes(self.pub_bytes.clone()),
            ),
        ])
    }

    /// Encode this closed AKP key to deterministic CBOR.
    pub fn to_cbor_bytes(&self) -> Result<Vec<u8>> {
        encode_deterministic(&self.to_cbor_value())
    }

    /// Compute the 32-byte RFC 9964 Section 6 thumbprint `kid = SHA-256(CanonicalCBOR(AKP))`.
    pub fn kid(&self) -> [u8; 32] {
        let encoded = self
            .to_cbor_bytes()
            .expect("closed 3-entry AKP map always encodes");
        let digest = Sha256::digest(&encoded);
        let mut out = [0u8; 32];
        out.copy_from_slice(&digest);
        out
    }

    /// Parse a closed AKP public key map `{1: 7, 3: alg, -1: pub}` without yet
    /// binding it to encryption vs signing.
    ///
    /// Rejects any presence of `-2` (private key) or any extra/missing key.
    pub fn from_cbor_value(value: &CborValue) -> Result<Self> {
        let entries = value
            .as_map()
            .ok_or_else(|| Error::Key("AKP public key must be a CBOR map".into()))?;
        if value.map_get_int(-2).is_some() {
            return Err(Error::Key(
                "private parameter -2 (priv) MUST be rejected in public AKP key".into(),
            ));
        }
        if entries.len() != 3 {
            return Err(Error::Key(
                "AKP public key MUST be closed map {1, 3, -1}".into(),
            ));
        }
        let kty = value
            .map_get_int(1)
            .and_then(CborValue::as_i64)
            .ok_or_else(|| Error::Key("AKP key missing kty (1)".into()))?;
        if kty != COSE_KTY_AKP {
            return Err(Error::Key(format!("expected AKP kty=7, got {kty}")));
        }
        let alg = value
            .map_get_int(3)
            .and_then(CborValue::as_i64)
            .ok_or_else(|| Error::Key("AKP key missing alg (3)".into()))?;
        let pub_bytes = value
            .map_get_int(-1)
            .and_then(CborValue::as_bytes)
            .ok_or_else(|| Error::Key("AKP key missing pub (-1)".into()))?
            .to_vec();
        Ok(Self { alg, pub_bytes })
    }

    /// Parse and validate as an encryption AKP public key.
    pub fn from_cbor_encryption(value: &CborValue) -> Result<(EncryptionAlg, Self)> {
        let key = Self::from_cbor_value(value)?;
        let alg = EncryptionAlg::from_cose(key.alg)?;
        validate_encryption_public_key(alg, &key.pub_bytes)?;
        Ok((alg, key))
    }

    /// Parse and validate as a signing AKP public key.
    pub fn from_cbor_signing(value: &CborValue) -> Result<(SigningAlg, Self)> {
        let key = Self::from_cbor_value(value)?;
        let alg = SigningAlg::from_cose(key.alg)?;
        validate_signing_public_key(alg, &key.pub_bytes)?;
        Ok((alg, key))
    }
}

/// Validate FIPS 203 Section 7.2 12-bit polynomial coefficients (`< 3329`).
pub fn validate_mlkem_coefficients(poly_bytes: &[u8]) -> Result<()> {
    if !poly_bytes.len().is_multiple_of(3) {
        return Err(Error::Key(
            "ML-KEM polynomial byte length must be a multiple of 3".into(),
        ));
    }
    for &[b0, b1, b2] in poly_bytes.as_chunks::<3>().0 {
        let c0 = u16::from(b0) | (u16::from(b1 & 0x0f) << 8);
        let c1 = u16::from(b1 >> 4) | (u16::from(b2) << 4);
        if c0 >= 3329 || c1 >= 3329 {
            return Err(Error::Key(
                "FIPS 203 modulus check failed: coefficient >= 3329".into(),
            ));
        }
    }
    Ok(())
}

// All 5 canonical Curve25519 u-coordinates (mod 2^255 - 19, little-endian) of
// order <= 8 that yield an all-zero X25519 shared secret (RFC 7748 §6.1).
const SMALL_ORDER_X25519_LE: [[u8; 32]; 5] = [
    // 0
    [0u8; 32],
    // 1
    [
        1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0,
    ],
    // 325606250916557431795983626356110631294008115727848805560023387167927233504
    [
        0xe0, 0xeb, 0x7a, 0x7c, 0x3b, 0x41, 0xb8, 0xae, 0x16, 0x56, 0xe3, 0xfa, 0xf1, 0x9f, 0xc4,
        0x6a, 0xda, 0x09, 0x8d, 0xeb, 0x9c, 0x32, 0xb1, 0xfd, 0x86, 0x62, 0x05, 0x16, 0x5f, 0x49,
        0xb8, 0x00,
    ],
    // 39382357235489614581723060781553021112529911719440698176882885853963445705823
    [
        0x5f, 0x9c, 0x95, 0xbc, 0xa3, 0x50, 0x8c, 0x24, 0xb1, 0xd0, 0xb1, 0x55, 0x9c, 0x83, 0xef,
        0x5b, 0x04, 0x44, 0x5c, 0xc4, 0x58, 0x1c, 0x8e, 0x86, 0xd8, 0x22, 0x4e, 0xdd, 0xd0, 0x9f,
        0x11, 0x57,
    ],
    // p - 1 = 2^255 - 20
    [
        0xec, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0x7f,
    ],
];

// p = 2^255 - 19 in little-endian.
const P25519_LE: [u8; 32] = [
    0xed, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f,
];

fn cmp_le_256(a: &[u8; 32], b: &[u8; 32]) -> std::cmp::Ordering {
    for i in (0..32).rev() {
        match a[i].cmp(&b[i]) {
            std::cmp::Ordering::Equal => continue,
            ord => return ord,
        }
    }
    std::cmp::Ordering::Equal
}

fn sub_le_256(a: &[u8; 32], b: &[u8; 32]) -> [u8; 32] {
    let mut out = [0u8; 32];
    let mut borrow = 0u16;
    for i in 0..32 {
        let av = u16::from(a[i]);
        let bv = u16::from(b[i]) + borrow;
        if av >= bv {
            out[i] = (av - bv) as u8;
            borrow = 0;
        } else {
            out[i] = (av + 256 - bv) as u8;
            borrow = 1;
        }
    }
    out
}

/// Reject zero or small-order Curve25519 `u`-coordinates (RFC 7748 Section 6.1).
pub fn validate_x25519_public(raw: &[u8]) -> Result<()> {
    if raw.len() != 32 {
        return Err(Error::Key("X25519 public key must be 32 bytes".into()));
    }
    let mut u = [0u8; 32];
    u.copy_from_slice(raw);
    u[31] &= 0x7f;
    // Since u < 2^255 and p = 2^255 - 19, at most one subtraction of p reduces mod p.
    if cmp_le_256(&u, &P25519_LE) != std::cmp::Ordering::Less {
        u = sub_le_256(&u, &P25519_LE);
    }
    if SMALL_ORDER_X25519_LE.contains(&u) {
        return Err(Error::Key(
            "zero or low-order X25519 public key component".into(),
        ));
    }
    Ok(())
}

/// Validate an encryption public key (X-Wing or ML-KEM-1024).
pub fn validate_encryption_public_key(alg: EncryptionAlg, pub_bytes: &[u8]) -> Result<()> {
    if pub_bytes.len() != alg.public_key_len() {
        return Err(Error::Key(format!(
            "invalid {:?} public key length: expected {}, got {}",
            alg,
            alg.public_key_len(),
            pub_bytes.len()
        )));
    }
    match alg {
        EncryptionAlg::XWing => {
            validate_mlkem_coefficients(&pub_bytes[..1152])?;
            validate_x25519_public(&pub_bytes[1184..1216])?;
        }
        EncryptionAlg::MlKem1024 => {
            validate_mlkem_coefficients(&pub_bytes[..1536])?;
        }
    }
    Ok(())
}

/// Validate a signing public key (`MLDSA65-Ed25519-SHA512`, `ML-DSA-65`, or `ML-DSA-87`).
pub fn validate_signing_public_key(alg: SigningAlg, pub_bytes: &[u8]) -> Result<()> {
    if pub_bytes.len() != alg.public_key_len() {
        return Err(Error::Key(format!(
            "invalid {:?} signing public key length: expected {}, got {}",
            alg,
            alg.public_key_len(),
            pub_bytes.len()
        )));
    }
    if alg == SigningAlg::CompositeMlDsa65Ed25519 {
        validate_ed25519_public(&pub_bytes[MLDSA65_PUBLIC_LEN..COMPOSITE_PUBLIC_LEN])?;
    }
    Ok(())
}

/// Reject non-canonical (`y >= p`), invalid-curve, or small-order Ed25519 points.
pub fn validate_ed25519_public(raw: &[u8]) -> Result<()> {
    if raw.len() != 32 {
        return Err(Error::Key("Ed25519 public key must be 32 bytes".into()));
    }
    let mut y = [0u8; 32];
    y.copy_from_slice(raw);
    y[31] &= 0x7f;
    if cmp_le_256(&y, &P25519_LE) != std::cmp::Ordering::Less {
        return Err(Error::Key(
            "non-canonical Ed25519 public key encoding (y >= p)".into(),
        ));
    }
    let arr: [u8; 32] = raw
        .try_into()
        .map_err(|_| Error::Key("Ed25519 public key must be 32 bytes".into()))?;
    let vk = ed25519_dalek::VerifyingKey::from_bytes(&arr)
        .map_err(|_| Error::Key("invalid Ed25519 point".into()))?;
    if vk.is_weak() {
        return Err(Error::Key("small-order Ed25519 public key".into()));
    }
    Ok(())
}
