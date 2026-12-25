//! Cryptographic signing, verification, and generic `COSE_Sign1` (Tag 18)
//! encoding/decoding for PQMail/1 (Draft v0.5), backed by [`cose2`].

use crate::{
    Error, Result,
    akp::{
        AkpPublicKey, COMPOSITE_PUBLIC_LEN, COMPOSITE_SIGNATURE_LEN, MLDSA65_PUBLIC_LEN,
        MLDSA65_SIGNATURE_LEN, SigningAlg, validate_signing_public_key,
    },
    cbor::{CborValue, PQMAIL_CBOR, decode_deterministic, encode_deterministic, from_cbor2_value},
};
use cose2::{
    ContentType, Label, Sign1Message, Signer as _, Verifier as _,
    ed25519::{Ed25519Signer, Ed25519Verifier},
    iana,
    ml_dsa::{MlDsaSigner, MlDsaVerifier},
};
use sha2::{Digest, Sha512};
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
                let pq = MlDsaSigner::from_seed(iana::AlgorithmML_DSA_65, mldsa65_seed, None)
                    .expect("32-byte ML-DSA-65 seed");
                let ed = Ed25519Signer::from_secret_key(ed25519_seed, None)
                    .expect("32-byte Ed25519 seed");
                let mut pub_bytes = Vec::with_capacity(COMPOSITE_PUBLIC_LEN);
                pub_bytes.extend_from_slice(&pq.public_key());
                pub_bytes.extend_from_slice(&ed.public_key());
                AkpPublicKey::new_signing(SigningAlg::CompositeMlDsa65Ed25519, pub_bytes)
                    .expect("derived composite public key is valid")
            }
            Self::MlDsa65(seed) => {
                let pq = MlDsaSigner::from_seed(iana::AlgorithmML_DSA_65, seed, None)
                    .expect("32-byte ML-DSA-65 seed");
                AkpPublicKey::new_signing(SigningAlg::MlDsa65, pq.public_key())
                    .expect("derived ML-DSA-65 public key is valid")
            }
            Self::MlDsa87(seed) => {
                let pq = MlDsaSigner::from_seed(iana::AlgorithmML_DSA_87, seed, None)
                    .expect("32-byte ML-DSA-87 seed");
                AkpPublicKey::new_signing(SigningAlg::MlDsa87, pq.public_key())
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
                let pq = MlDsaSigner::from_seed(iana::AlgorithmML_DSA_65, mldsa65_seed, None)
                    .map_err(|e| Error::Crypto(e.to_string()))?;
                let pq_sig = if deterministic {
                    pq.sign_deterministic_with_context(&m_prime, COMPOSITE_LABEL)
                } else {
                    pq.sign_hedged_with_context(&m_prime, COMPOSITE_LABEL)
                }
                .map_err(|_| Error::Crypto("ML-DSA-65 composite signing failed".into()))?;
                let ed = Ed25519Signer::from_secret_key(ed25519_seed, None)
                    .map_err(|e| Error::Crypto(e.to_string()))?;
                let ed_sig = ed
                    .sign(&m_prime)
                    .map_err(|e| Error::Crypto(e.to_string()))?;
                let mut out = Vec::with_capacity(COMPOSITE_SIGNATURE_LEN);
                out.extend_from_slice(&pq_sig);
                out.extend_from_slice(&ed_sig);
                Ok(out)
            }
            Self::MlDsa65(seed) => {
                sign_pure_ml_dsa(iana::AlgorithmML_DSA_65, seed, message, deterministic)
            }
            Self::MlDsa87(seed) => {
                sign_pure_ml_dsa(iana::AlgorithmML_DSA_87, seed, message, deterministic)
            }
        }
    }
}

fn sign_pure_ml_dsa(
    alg: i64,
    seed: &[u8; 32],
    message: &[u8],
    deterministic: bool,
) -> Result<Vec<u8>> {
    let signer = MlDsaSigner::from_seed(alg, seed, None)
        .map_err(|e| Error::Crypto(e.to_string()))?
        .with_deterministic(deterministic);
    signer
        .sign(message)
        .map_err(|e| Error::Crypto(e.to_string()))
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
            let pq_vk = MlDsaVerifier::from_public_key(
                iana::AlgorithmML_DSA_65,
                &pub_bytes[..MLDSA65_PUBLIC_LEN],
                None,
            )
            .map_err(|e| Error::Key(e.to_string()))?;
            let pq_ok = pq_vk
                .verify_with_context(
                    &m_prime,
                    COMPOSITE_LABEL,
                    &signature[..MLDSA65_SIGNATURE_LEN],
                )
                .is_ok();

            let ed_vk = Ed25519Verifier::from_public_key(
                &pub_bytes[MLDSA65_PUBLIC_LEN..COMPOSITE_PUBLIC_LEN],
                None,
            )
            .map_err(|e| Error::Key(e.to_string()))?;
            let ed_ok = ed_vk
                .verify(
                    &m_prime,
                    &signature[MLDSA65_SIGNATURE_LEN..COMPOSITE_SIGNATURE_LEN],
                )
                .is_ok();

            if !(pq_ok && ed_ok) {
                return Err(Error::Crypto(
                    "composite signature verification failed".into(),
                ));
            }
            Ok(())
        }
        SigningAlg::MlDsa65 => {
            let vk = MlDsaVerifier::from_public_key(iana::AlgorithmML_DSA_65, pub_bytes, None)
                .map_err(|e| Error::Key(e.to_string()))?;
            vk.verify(message, signature)
                .map_err(|_| Error::Crypto("ML-DSA-65 signature verification failed".into()))
        }
        SigningAlg::MlDsa87 => {
            let vk = MlDsaVerifier::from_public_key(iana::AlgorithmML_DSA_87, pub_bytes, None)
                .map_err(|e| Error::Key(e.to_string()))?;
            vk.verify(message, signature)
                .map_err(|_| Error::Crypto("ML-DSA-87 signature verification failed".into()))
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
    Sign1Message::to_be_signed(protected_bytes, external_aad, payload_bytes)
        .map_err(|e| Error::Cose(e.to_string()))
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
        iana::CBORTagCOSESign1,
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
    let msg = Sign1Message::from_tagged_canonical_slice_with_options(cose_bytes, &PQMAIL_CBOR)
        .map_err(|err| {
            let text = err.to_string();
            if text.contains("crit header parameter must not reference itself") {
                Error::Cose("crit MUST NOT include itself (2)".into())
            } else {
                Error::Cose(text)
            }
        })?;

    if msg
        .protected
        .iter()
        .any(|(label, _)| !matches!(label, Label::Int(_)))
    {
        return Err(Error::Cose(
            "COSE protected header label must be integer".into(),
        ));
    }
    if msg
        .unprotected
        .iter()
        .any(|(label, _)| !matches!(label, Label::Int(_)))
    {
        return Err(Error::Cose(
            "COSE unprotected header label must be integer".into(),
        ));
    }

    let alg_raw = match msg
        .protected
        .alg()
        .map_err(|e| Error::Cose(e.to_string()))?
    {
        Some(Label::Int(alg)) => alg,
        _ => return Err(Error::Cose("missing protected header alg (1)".into())),
    };
    let alg = SigningAlg::from_cose(alg_raw)?;

    let content_type = match msg
        .protected
        .content_type()
        .map_err(|e| Error::Cose(e.to_string()))?
    {
        Some(ContentType::Text(ct)) => ct,
        _ => {
            return Err(Error::Cose(
                "missing protected header content type (3)".into(),
            ));
        }
    };
    if content_type != expected_content_type {
        return Err(Error::Cose(format!(
            "wrong COSE content type: expected {expected_content_type}, got {content_type}"
        )));
    }

    let typ = match msg
        .protected
        .typ()
        .map_err(|e| Error::Cose(e.to_string()))?
    {
        Some(ContentType::Text(t)) => t,
        _ => return Err(Error::Cose("missing protected header typ (16)".into())),
    };
    if typ != expected_typ {
        return Err(Error::Cose(format!(
            "wrong COSE typ: expected {expected_typ}, got {typ}"
        )));
    }

    let kid_slice = msg
        .protected
        .kid()
        .map_err(|e| Error::Cose(e.to_string()))?
        .ok_or_else(|| Error::Cose("missing protected header kid (4)".into()))?;
    let kid: [u8; 32] = kid_slice
        .try_into()
        .map_err(|_| Error::Cose("invalid signer kid length (expected 32 bytes)".into()))?;

    let crit_labels = msg
        .protected
        .crit()
        .map_err(|e| Error::Cose(e.to_string()))?
        .ok_or_else(|| Error::Cose("missing protected header crit (2)".into()))?;
    let mut crit = Vec::with_capacity(crit_labels.len());
    let mut has_15 = false;
    let mut has_16 = false;
    for item in &crit_labels {
        let Label::Int(label) = *item else {
            return Err(Error::Cose("crit entry must be integer".into()));
        };
        if label == iana::HeaderParameterCwtClaims {
            has_15 = true;
        } else if label == iana::HeaderParameterTyp {
            has_16 = true;
        }
        crit.push(label);
    }
    if !has_15 || !has_16 {
        return Err(Error::Cose("crit MUST include 15 and 16".into()));
    }
    // PQMail/1 allows only 1, 3, 4, 15, 16 plus caller-declared extension labels in `crit`.
    for &label in &crit {
        if !matches!(label, 1 | 3 | 4 | 15 | 16) && !understood_extensions.contains(&label) {
            return Err(Error::Cose(format!(
                "unknown critical COSE header: {label}"
            )));
        }
    }

    let claims_map = msg
        .protected
        .cwt_claims_map()
        .map_err(|e| Error::Cose(e.to_string()))?
        .ok_or_else(|| Error::Cose("missing cwt-claims (15)".into()))?;
    if claims_map
        .iter()
        .any(|(label, _)| !matches!(label, Label::Int(_)))
    {
        return Err(Error::Cose("cwt-claims key must be integer".into()));
    }
    let iss = claims_map
        .get_text(iana::CWTClaimIss)
        .ok()
        .flatten()
        .ok_or_else(|| Error::Cose("invalid or missing cwt-claims iss (1)".into()))?
        .to_owned();
    let iat = claims_map
        .get_i64(iana::CWTClaimIat)
        .ok()
        .flatten()
        .ok_or_else(|| Error::Cose("invalid or missing cwt-claims iat (6)".into()))?;

    let protected_bytes = msg.protected_raw().to_vec();
    let signature = msg.signature().to_vec();
    let payload_bytes = msg
        .payload
        .ok_or_else(|| Error::Cose("COSE_Sign1 payload must be bstr".into()))?;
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

    let protected = if protected_bytes.is_empty() {
        CborValue::Map(Vec::new())
    } else {
        from_cbor2_value(cose2::Value::from(msg.protected.into_map()))?
    };
    let unprotected = from_cbor2_value(cose2::Value::from(msg.unprotected.into_map()))?;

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
