//! Cryptographic signing, verification, and generic `COSE_Sign1` (Tag 18)
//! encoding/decoding for PQMail/1 (Draft v0.5).

use crate::{
    Error, Result,
    akp::{
        AkpPublicKey, COMPOSITE_PUBLIC_LEN, COMPOSITE_SIGNATURE_LEN, MLDSA65_PUBLIC_LEN,
        MLDSA65_SIGNATURE_LEN, MLDSA87_PUBLIC_LEN, MLDSA87_SIGNATURE_LEN, SigningAlg,
        validate_signing_public_key,
    },
    cbor::{CborValue, decode_deterministic, encode_deterministic},
};
use ed25519_dalek::{Signature as EdSignature, Signer as _, Verifier as _};
use ml_dsa::{
    ExpandedSigningKey as MlDsaSk, MlDsa65, MlDsa87, Signature as MlDsaSig, VerifyingKey as MlDsaVk,
};
use sha2::{Digest, Sha512};
use std::collections::HashSet;
use zeroize::{Zeroize, ZeroizeOnDrop};

/// RFC 10073 composite signature domain prefix.
pub const COMPOSITE_PREFIX: &[u8] = b"CompositeAlgorithmSignatures2025";

/// RFC 10073 composite signature label and ML-DSA-65 context string.
pub const COMPOSITE_LABEL: &[u8] = b"COMPSIG-MLDSA65-Ed25519-SHA512";

/// Private signing key material for any mandatory PQMail/1 signing algorithm.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub enum SigningPrivateKey {
    /// Default composite `MLDSA65-Ed25519-SHA512` (`-65550`).
    Composite {
        /// 32-byte FIPS 204 ML-DSA-65 seed.
        mldsa65_seed: [u8; 32],
        /// 32-byte RFC 8032 Ed25519 seed.
        ed25519_seed: [u8; 32],
    },
    /// Pure `ML-DSA-65` (`-49`) 32-byte seed.
    MlDsa65([u8; 32]),
    /// Pure `ML-DSA-87` (`-50`) 32-byte seed.
    MlDsa87([u8; 32]),
}

impl std::fmt::Debug for SigningPrivateKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SigningPrivateKey")
            .field("alg", &self.alg())
            .field("secret", &"[REDACTED]")
            .finish()
    }
}

impl SigningPrivateKey {
    /// Generate a fresh random signing key using the operating system CSPRNG.
    pub fn generate(alg: SigningAlg) -> Result<Self> {
        match alg {
            SigningAlg::CompositeMlDsa65Ed25519 => {
                let mut mldsa65_seed = [0u8; 32];
                let mut ed25519_seed = [0u8; 32];
                getrandom::fill(&mut mldsa65_seed)
                    .map_err(|e| Error::Crypto(format!("OS RNG failure: {e}")))?;
                getrandom::fill(&mut ed25519_seed)
                    .map_err(|e| Error::Crypto(format!("OS RNG failure: {e}")))?;
                Ok(Self::Composite {
                    mldsa65_seed,
                    ed25519_seed,
                })
            }
            SigningAlg::MlDsa65 => {
                let mut seed = [0u8; 32];
                getrandom::fill(&mut seed)
                    .map_err(|e| Error::Crypto(format!("OS RNG failure: {e}")))?;
                Ok(Self::MlDsa65(seed))
            }
            SigningAlg::MlDsa87 => {
                let mut seed = [0u8; 32];
                getrandom::fill(&mut seed)
                    .map_err(|e| Error::Crypto(format!("OS RNG failure: {e}")))?;
                Ok(Self::MlDsa87(seed))
            }
        }
    }

    /// Algorithm of this private key.
    pub fn alg(&self) -> SigningAlg {
        match self {
            Self::Composite { .. } => SigningAlg::CompositeMlDsa65Ed25519,
            Self::MlDsa65(_) => SigningAlg::MlDsa65,
            Self::MlDsa87(_) => SigningAlg::MlDsa87,
        }
    }

    /// Derive the corresponding closed AKP public key.
    pub fn public_key(&self) -> AkpPublicKey {
        match self {
            Self::Composite {
                mldsa65_seed,
                ed25519_seed,
            } => {
                let pq_vk = MlDsaSk::<MlDsa65>::from_seed(&(*mldsa65_seed).into()).verifying_key();
                let ed_vk = ed25519_dalek::SigningKey::from_bytes(ed25519_seed).verifying_key();
                let mut pub_bytes = Vec::with_capacity(COMPOSITE_PUBLIC_LEN);
                pub_bytes.extend_from_slice(&pq_vk.encode());
                pub_bytes.extend_from_slice(ed_vk.as_bytes());
                AkpPublicKey::new_signing(SigningAlg::CompositeMlDsa65Ed25519, pub_bytes)
                    .expect("derived composite public key is valid")
            }
            Self::MlDsa65(seed) => {
                let vk = MlDsaSk::<MlDsa65>::from_seed(&(*seed).into()).verifying_key();
                AkpPublicKey::new_signing(SigningAlg::MlDsa65, vk.encode().to_vec())
                    .expect("derived ML-DSA-65 public key is valid")
            }
            Self::MlDsa87(seed) => {
                let vk = MlDsaSk::<MlDsa87>::from_seed(&(*seed).into()).verifying_key();
                AkpPublicKey::new_signing(SigningAlg::MlDsa87, vk.encode().to_vec())
                    .expect("derived ML-DSA-87 public key is valid")
            }
        }
    }

    /// Produce a hedged (randomized) signature over `message`.
    pub fn sign(&self, message: &[u8]) -> Result<Vec<u8>> {
        self.sign_internal(message, false)
    }

    /// Produce a deterministic signature over `message` (for reproducible test vectors).
    pub fn sign_deterministic(&self, message: &[u8]) -> Result<Vec<u8>> {
        self.sign_internal(message, true)
    }

    fn sign_internal(&self, message: &[u8], deterministic: bool) -> Result<Vec<u8>> {
        match self {
            Self::Composite {
                mldsa65_seed,
                ed25519_seed,
            } => {
                let m_prime = composite_prehash(message);
                let pq_sk = MlDsaSk::<MlDsa65>::from_seed(&(*mldsa65_seed).into());
                let pq_sig = if deterministic {
                    pq_sk.sign_deterministic(&m_prime, COMPOSITE_LABEL)
                } else {
                    pq_sk.sign_randomized(&m_prime, COMPOSITE_LABEL, &mut crate::crypto::OsRng)
                }
                .map_err(|_| Error::Crypto("ML-DSA-65 composite signing failed".into()))?;
                let ed_sk = ed25519_dalek::SigningKey::from_bytes(ed25519_seed);
                let ed_sig = ed_sk.sign(&m_prime);
                let mut out = Vec::with_capacity(COMPOSITE_SIGNATURE_LEN);
                out.extend_from_slice(&pq_sig.encode());
                out.extend_from_slice(&ed_sig.to_bytes());
                Ok(out)
            }
            Self::MlDsa65(seed) => {
                let sk = MlDsaSk::<MlDsa65>::from_seed(&(*seed).into());
                let sig = if deterministic {
                    sk.sign_deterministic(message, &[])
                } else {
                    sk.sign_randomized(message, &[], &mut crate::crypto::OsRng)
                }
                .map_err(|_| Error::Crypto("ML-DSA-65 signing failed".into()))?;
                Ok(sig.encode().to_vec())
            }
            Self::MlDsa87(seed) => {
                let sk = MlDsaSk::<MlDsa87>::from_seed(&(*seed).into());
                let sig = if deterministic {
                    sk.sign_deterministic(message, &[])
                } else {
                    sk.sign_randomized(message, &[], &mut crate::crypto::OsRng)
                }
                .map_err(|_| Error::Crypto("ML-DSA-87 signing failed".into()))?;
                Ok(sig.encode().to_vec())
            }
        }
    }
}

/// Compute `M' = Prefix || Label || 0x00 || SHA-512(message)` for RFC 10073
/// `MLDSA65-Ed25519-SHA512` (empty external context).
pub fn composite_prehash(message: &[u8]) -> Vec<u8> {
    let digest = Sha512::digest(message);
    let mut m_prime = Vec::with_capacity(COMPOSITE_PREFIX.len() + COMPOSITE_LABEL.len() + 1 + 64);
    m_prime.extend_from_slice(COMPOSITE_PREFIX);
    m_prime.extend_from_slice(COMPOSITE_LABEL);
    m_prime.push(0x00);
    m_prime.extend_from_slice(&digest);
    m_prime
}

/// Verify a raw signature under `alg` and raw `pub_bytes`.
pub fn verify_raw_signature(
    alg: SigningAlg,
    pub_bytes: &[u8],
    message: &[u8],
    signature: &[u8],
) -> Result<()> {
    validate_signing_public_key(alg, pub_bytes)?;
    if signature.len() != alg.signature_len() {
        return Err(Error::Crypto(format!(
            "invalid {:?} signature length: expected {}, got {}",
            alg,
            alg.signature_len(),
            signature.len()
        )));
    }
    match alg {
        SigningAlg::CompositeMlDsa65Ed25519 => {
            let m_prime = composite_prehash(message);
            let pq_pk_arr: [u8; MLDSA65_PUBLIC_LEN] = pub_bytes[..MLDSA65_PUBLIC_LEN]
                .try_into()
                .map_err(|_| Error::Key("ML-DSA-65 public key length".into()))?;
            let pq_vk = MlDsaVk::<MlDsa65>::decode(&pq_pk_arr.into());
            let pq_sig_arr: [u8; MLDSA65_SIGNATURE_LEN] = signature[..MLDSA65_SIGNATURE_LEN]
                .try_into()
                .map_err(|_| Error::Crypto("ML-DSA-65 signature length".into()))?;
            let pq_sig = MlDsaSig::<MlDsa65>::decode(&pq_sig_arr.into())
                .ok_or_else(|| Error::Crypto("malformed ML-DSA-65 signature".into()))?;
            let pq_ok = pq_vk.verify_with_context(&m_prime, COMPOSITE_LABEL, &pq_sig);

            let ed_pk_arr: [u8; 32] = pub_bytes[MLDSA65_PUBLIC_LEN..COMPOSITE_PUBLIC_LEN]
                .try_into()
                .map_err(|_| Error::Key("Ed25519 public key length".into()))?;
            let ed_vk = ed25519_dalek::VerifyingKey::from_bytes(&ed_pk_arr)
                .map_err(|_| Error::Key("invalid Ed25519 public key".into()))?;
            let ed_sig_arr: [u8; 64] = signature[MLDSA65_SIGNATURE_LEN..COMPOSITE_SIGNATURE_LEN]
                .try_into()
                .map_err(|_| Error::Crypto("Ed25519 signature length".into()))?;
            let ed_sig = EdSignature::from_bytes(&ed_sig_arr);
            let ed_ok = ed_vk.verify(&m_prime, &ed_sig).is_ok();

            if !(pq_ok && ed_ok) {
                return Err(Error::Crypto(
                    "composite signature verification failed".into(),
                ));
            }
            Ok(())
        }
        SigningAlg::MlDsa65 => {
            let pk_arr: [u8; MLDSA65_PUBLIC_LEN] = pub_bytes
                .try_into()
                .map_err(|_| Error::Key("ML-DSA-65 public key length".into()))?;
            let vk = MlDsaVk::<MlDsa65>::decode(&pk_arr.into());
            let sig_arr: [u8; MLDSA65_SIGNATURE_LEN] = signature
                .try_into()
                .map_err(|_| Error::Crypto("ML-DSA-65 signature length".into()))?;
            let sig = MlDsaSig::<MlDsa65>::decode(&sig_arr.into())
                .ok_or_else(|| Error::Crypto("malformed ML-DSA-65 signature".into()))?;
            if !vk.verify_with_context(message, &[], &sig) {
                return Err(Error::Crypto(
                    "ML-DSA-65 signature verification failed".into(),
                ));
            }
            Ok(())
        }
        SigningAlg::MlDsa87 => {
            let pk_arr: [u8; MLDSA87_PUBLIC_LEN] = pub_bytes
                .try_into()
                .map_err(|_| Error::Key("ML-DSA-87 public key length".into()))?;
            let vk = MlDsaVk::<MlDsa87>::decode(&pk_arr.into());
            let sig_arr: [u8; MLDSA87_SIGNATURE_LEN] = signature
                .try_into()
                .map_err(|_| Error::Crypto("ML-DSA-87 signature length".into()))?;
            let sig = MlDsaSig::<MlDsa87>::decode(&sig_arr.into())
                .ok_or_else(|| Error::Crypto("malformed ML-DSA-87 signature".into()))?;
            if !vk.verify_with_context(message, &[], &sig) {
                return Err(Error::Crypto(
                    "ML-DSA-87 signature verification failed".into(),
                ));
            }
            Ok(())
        }
    }
}

/// Parsed and header-validated `COSE_Sign1` (Tag 18) envelope.
#[derive(Debug, Clone)]
pub struct ParsedSign1 {
    /// Raw canonical bytes of the protected header bstr.
    pub protected_bytes: Vec<u8>,
    /// Decoded protected header map.
    pub protected: CborValue,
    /// Decoded unprotected header map.
    pub unprotected: CborValue,
    /// Raw canonical bytes of the payload bstr.
    pub payload_bytes: Vec<u8>,
    /// Decoded payload CBOR map (already verified `v == 1`).
    pub payload: CborValue,
    /// Raw signature bytes.
    pub signature: Vec<u8>,
    /// Signer algorithm from protected header `1`.
    pub alg: SigningAlg,
    /// Signer 32-byte `kid` from protected header `4`.
    pub kid: [u8; 32],
    /// Critical header labels from protected header `2`.
    pub crit: Vec<i64>,
    /// `iss` claim (`15[1]`).
    pub iss: String,
    /// `iat` claim (`15[6]`).
    pub iat: i64,
}

impl ParsedSign1 {
    /// Build the RFC 9052 `Sig_structure` bytes for `external_aad`.
    pub fn sig_structure(&self, external_aad: &[u8]) -> Result<Vec<u8>> {
        encode_sig_structure(&self.protected_bytes, external_aad, &self.payload_bytes)
    }
}

/// Construct RFC 9052 `Sig_structure = CanonicalCBOR(["Signature1", protected, external_aad, payload])`.
pub fn encode_sig_structure(
    protected_bytes: &[u8],
    external_aad: &[u8],
    payload_bytes: &[u8],
) -> Result<Vec<u8>> {
    encode_deterministic(&CborValue::Array(vec![
        CborValue::Text("Signature1".into()),
        CborValue::Bytes(protected_bytes.to_vec()),
        CborValue::Bytes(external_aad.to_vec()),
        CborValue::Bytes(payload_bytes.to_vec()),
    ]))
}

/// Encode and sign a `COSE_Sign1` (Tag 18) object.
pub fn encode_sign1(
    signer: &SigningPrivateKey,
    protected: &CborValue,
    unprotected: &CborValue,
    payload_bytes: &[u8],
    external_aad: &[u8],
    deterministic: bool,
) -> Result<Vec<u8>> {
    let protected_bytes = encode_deterministic(protected)?;
    let tbs = encode_sig_structure(&protected_bytes, external_aad, payload_bytes)?;
    let signature = if deterministic {
        signer.sign_deterministic(&tbs)?
    } else {
        signer.sign(&tbs)?
    };
    encode_deterministic(&CborValue::Tag(
        18,
        Box::new(CborValue::Array(vec![
            CborValue::Bytes(protected_bytes),
            unprotected.clone(),
            CborValue::Bytes(payload_bytes.to_vec()),
            CborValue::Bytes(signature),
        ])),
    ))
}

/// Decode a `COSE_Sign1` (Tag 18) object and enforce every structural, header,
/// `typ`, overlap, `crit`, and `cwt-claims` invariant from PQMail/1.
pub fn parse_sign1(
    cose_bytes: &[u8],
    expected_content_type: &str,
    expected_typ: &str,
    understood_extensions: &[i64],
) -> Result<ParsedSign1> {
    let root = decode_deterministic(cose_bytes)?;
    let (tag, inner) = root
        .as_tag()
        .ok_or_else(|| Error::Cose("expected CBOR Tag 18 COSE_Sign1".into()))?;
    if tag != 18 {
        return Err(Error::Cose(format!("expected CBOR Tag 18, got {tag}")));
    }
    let items = inner
        .as_array()
        .ok_or_else(|| Error::Cose("COSE_Sign1 body must be 4-element array".into()))?;
    if items.len() != 4 {
        return Err(Error::Cose("COSE_Sign1 array must have 4 elements".into()));
    }
    let protected_bytes = items[0]
        .as_bytes()
        .ok_or_else(|| Error::Cose("COSE_Sign1 protected must be bstr".into()))?
        .to_vec();
    let unprotected = items[1].clone();
    let payload_bytes = items[2]
        .as_bytes()
        .ok_or_else(|| Error::Cose("COSE_Sign1 payload must be bstr".into()))?
        .to_vec();
    let signature = items[3]
        .as_bytes()
        .ok_or_else(|| Error::Cose("COSE_Sign1 signature must be bstr".into()))?
        .to_vec();

    let protected = decode_deterministic(&protected_bytes)?;
    let prot_entries = protected
        .as_map()
        .ok_or_else(|| Error::Cose("protected header must be a CBOR map".into()))?;
    let unprot_entries = unprotected
        .as_map()
        .ok_or_else(|| Error::Cose("unprotected header must be a CBOR map".into()))?;

    let mut prot_labels = HashSet::with_capacity(prot_entries.len());
    for (k, _) in prot_entries {
        let label = k
            .as_i64()
            .ok_or_else(|| Error::Cose("COSE protected header label must be integer".into()))?;
        prot_labels.insert(label);
    }
    for (k, _) in unprot_entries {
        let label = k
            .as_i64()
            .ok_or_else(|| Error::Cose("COSE unprotected header label must be integer".into()))?;
        if prot_labels.contains(&label) {
            return Err(Error::Cose(format!(
                "overlapping COSE header label: {label}"
            )));
        }
    }

    let alg_raw = protected
        .map_get_int(1)
        .and_then(CborValue::as_i64)
        .ok_or_else(|| Error::Cose("missing protected header alg (1)".into()))?;
    let alg = SigningAlg::from_cose(alg_raw)?;

    let content_type = protected
        .map_get_int(3)
        .and_then(CborValue::as_text)
        .ok_or_else(|| Error::Cose("missing protected header content type (3)".into()))?;
    if content_type != expected_content_type {
        return Err(Error::Cose(format!(
            "wrong COSE content type: expected {expected_content_type}, got {content_type}"
        )));
    }

    let typ = protected
        .map_get_int(16)
        .and_then(CborValue::as_text)
        .ok_or_else(|| Error::Cose("missing protected header typ (16)".into()))?;
    if typ != expected_typ {
        return Err(Error::Cose(format!(
            "wrong COSE typ: expected {expected_typ}, got {typ}"
        )));
    }

    let kid_slice = protected
        .map_get_int(4)
        .and_then(CborValue::as_bytes)
        .ok_or_else(|| Error::Cose("missing protected header kid (4)".into()))?;
    let kid: [u8; 32] = kid_slice
        .try_into()
        .map_err(|_| Error::Cose("invalid signer kid length (expected 32 bytes)".into()))?;

    let crit_items = protected
        .map_get_int(2)
        .and_then(CborValue::as_array)
        .ok_or_else(|| Error::Cose("missing protected header crit (2)".into()))?;
    let mut crit = Vec::with_capacity(crit_items.len());
    let mut seen_crit = HashSet::with_capacity(crit_items.len());
    for item in crit_items {
        let label = item
            .as_i64()
            .ok_or_else(|| Error::Cose("crit entry must be integer".into()))?;
        if label == 2 {
            return Err(Error::Cose("crit MUST NOT include itself (2)".into()));
        }
        if !seen_crit.insert(label) {
            return Err(Error::Cose(format!("duplicate crit label: {label}")));
        }
        crit.push(label);
    }
    if !seen_crit.contains(&15) || !seen_crit.contains(&16) {
        return Err(Error::Cose("crit MUST include 15 and 16".into()));
    }
    let mut understood: HashSet<i64> = [1, 3, 4, 15, 16].into_iter().collect();
    understood.extend(understood_extensions.iter().copied());
    for &label in &crit {
        if !understood.contains(&label) {
            return Err(Error::Cose(format!(
                "unknown critical COSE header: {label}"
            )));
        }
        if !prot_labels.contains(&label) {
            return Err(Error::Cose(format!(
                "critical header missing from protected map: {label}"
            )));
        }
    }

    let claims = protected
        .map_get_int(15)
        .ok_or_else(|| Error::Cose("missing cwt-claims (15)".into()))?;
    let claims_entries = claims
        .as_map()
        .ok_or_else(|| Error::Cose("cwt-claims (15) must be a CBOR map".into()))?;
    for (k, _) in claims_entries {
        if k.as_i64().is_none() {
            return Err(Error::Cose("cwt-claims key must be integer".into()));
        }
    }
    let iss = claims
        .map_get_int(1)
        .and_then(CborValue::as_text)
        .ok_or_else(|| Error::Cose("invalid or missing cwt-claims iss (1)".into()))?
        .to_owned();
    let iat = claims
        .map_get_int(6)
        .and_then(CborValue::as_i64)
        .ok_or_else(|| Error::Cose("invalid or missing cwt-claims iat (6)".into()))?;

    let payload = decode_deterministic(&payload_bytes)?;
    let version = payload
        .map_get_int(1)
        .and_then(CborValue::as_u64)
        .ok_or_else(|| Error::Cose("payload missing version field (1)".into()))?;
    if version != crate::PQMAIL_VERSION {
        return Err(Error::Cose(format!(
            "unsupported payload version: {version}"
        )));
    }

    Ok(ParsedSign1 {
        protected_bytes,
        protected,
        unprotected,
        payload_bytes,
        payload,
        signature,
        alg,
        kid,
        crit,
        iss,
        iat,
    })
}
