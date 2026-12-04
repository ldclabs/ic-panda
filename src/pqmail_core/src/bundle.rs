//! `PQMailKeyBundle`, `rollover_chain` (`-65541`), pluggable `trust-proof`
//! entries (`-65540`), and update pinning/verification (PQMail/1 Section 3 & 4).

use crate::{
    AAD_KEY_BUNDLE, CONTENT_TYPE_KEY_BUNDLE, EXT_URI_AI_V1, Error, HEADER_ROLLOVER_CHAIN,
    HEADER_TIMESTAMP_3161, HEADER_TRUST_PROOFS, MAX_CLOCK_SKEW_SECS, MAX_ROLLOVER_CHAIN_LEN,
    MAX_TIMESTAMP_LEN, MAX_TRUST_PROOF_LEN, PQMAIL_VERSION, Result, TYP_KEY_BUNDLE,
    ai::{SIGNING_KEY_ALLOWED_SUBJECT_KIND, SubjectKind},
    akp::{AkpPublicKey, EncryptionAlg, SigningAlg},
    cbor::{CborValue, encode_deterministic, validate_extensible_map_keys},
    identity::{MailboxIdentity, parse_wire_mailto},
    sign::{SigningPrivateKey, encode_sign1, parse_sign1, verify_raw_signature},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

/// A signing key entry published in `key-bundle-payload[7]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SigningKeyEntry {
    /// Validated signing AKP public key (`1`).
    pub public_key: AkpPublicKey,
    /// Signing algorithm matching `public_key.alg`.
    pub alg: SigningAlg,
    /// 32-byte thumbprint `kid = SHA-256(CanonicalCBOR(public_key))`.
    pub kid: [u8; 32],
    /// Key activation time in Unix seconds (`2`).
    pub valid_from: i64,
    /// Optional revocation time in Unix seconds (`3`).
    pub revoked_at: Option<i64>,
    /// Optional extension URI restricting this key (`4`). Keys with this field
    /// MUST NOT sign a key bundle and are rejected by verifiers that do not
    /// implement the extension.
    pub restricted_to_extension: Option<String>,
    /// Optional `PQMail-AI/1` `allowed_subject_kind` (`65536`) when restricted
    /// to `urn:pqmail:ext:ai-v1`.
    pub allowed_subject_kind: Option<SubjectKind>,
}

impl SigningKeyEntry {
    /// Construct an unrestricted signing key entry.
    pub fn unrestricted(
        public_key: AkpPublicKey,
        valid_from: i64,
        revoked_at: Option<i64>,
    ) -> Result<Self> {
        let alg = SigningAlg::from_cose(public_key.alg)?;
        let kid = public_key.kid();
        Ok(Self {
            public_key,
            alg,
            kid,
            valid_from,
            revoked_at,
            restricted_to_extension: None,
            allowed_subject_kind: None,
        })
    }

    /// Construct a `PQMail-AI/1` restricted signing key entry (`allowed_subject_kind`
    /// must be `DelegatedAgent` or `Automated`).
    pub fn ai_restricted(
        public_key: AkpPublicKey,
        valid_from: i64,
        revoked_at: Option<i64>,
        allowed_subject_kind: SubjectKind,
    ) -> Result<Self> {
        if !matches!(
            allowed_subject_kind,
            SubjectKind::DelegatedAgent | SubjectKind::Automated
        ) {
            return Err(Error::Bundle(
                "AI-restricted signing key requires DelegatedAgent or Automated".into(),
            ));
        }
        let alg = SigningAlg::from_cose(public_key.alg)?;
        let kid = public_key.kid();
        Ok(Self {
            public_key,
            alg,
            kid,
            valid_from,
            revoked_at,
            restricted_to_extension: Some(EXT_URI_AI_V1.to_owned()),
            allowed_subject_kind: Some(allowed_subject_kind),
        })
    }

    /// Check whether this signing key is active at `time` allowing `skew` seconds
    /// on `valid_from`.
    pub fn is_valid_at(&self, time: i64, skew: i64) -> bool {
        let lower_ok = self.valid_from <= time.saturating_add(skew);
        let upper_ok = match self.revoked_at {
            None => true,
            Some(rev) => time < rev,
        };
        lower_ok && upper_ok
    }

    /// Encode to deterministic CBOR value.
    pub fn to_cbor_value(&self) -> Result<CborValue> {
        let mut entries = vec![
            (CborValue::from_i64(1), self.public_key.to_cbor_value()),
            (CborValue::from_i64(2), CborValue::from_i64(self.valid_from)),
        ];
        if let Some(rev) = self.revoked_at {
            entries.push((CborValue::from_i64(3), CborValue::from_i64(rev)));
        }
        if let Some(ext) = &self.restricted_to_extension {
            if ext.is_empty() || ext.len() > 2048 {
                return Err(Error::Bundle(
                    "invalid restricted_to_extension URI length".into(),
                ));
            }
            entries.push((CborValue::from_i64(4), CborValue::Text(ext.clone())));
        }
        if let Some(kind) = self.allowed_subject_kind {
            entries.push((
                CborValue::from_i64(SIGNING_KEY_ALLOWED_SUBJECT_KIND),
                CborValue::from_u64(kind.as_u64()),
            ));
        }
        Ok(CborValue::Map(entries))
    }

    /// Decode and validate a signing key entry from CBOR.
    pub fn from_cbor_value(value: &CborValue) -> Result<Self> {
        let entries = value
            .as_map()
            .ok_or_else(|| Error::Bundle("signing-key-entry must be a CBOR map".into()))?;
        validate_extensible_map_keys(entries, &[1, 2, 3, 4])?;
        let key_val = value
            .map_get_int(1)
            .ok_or_else(|| Error::Bundle("signing-key-entry missing public_key (1)".into()))?;
        let (alg, public_key) = AkpPublicKey::from_cbor_signing(key_val)?;
        let kid = public_key.kid();
        let valid_from = value
            .map_get_int(2)
            .and_then(CborValue::as_i64)
            .ok_or_else(|| Error::Bundle("signing-key-entry missing valid_from (2)".into()))?;
        let revoked_at = match value.map_get_int(3) {
            None => None,
            Some(v) => Some(
                v.as_i64()
                    .ok_or_else(|| Error::Bundle("invalid signing key revoked_at (3)".into()))?,
            ),
        };
        let restricted_to_extension = match value.map_get_int(4) {
            None => None,
            Some(v) => {
                let s = v
                    .as_text()
                    .filter(|s| !s.is_empty() && s.len() <= 2048)
                    .ok_or_else(|| {
                        Error::Bundle("invalid restricted_to_extension URI (4)".into())
                    })?;
                Some(s.to_owned())
            }
        };
        let allowed_subject_kind = match value.map_get_int(SIGNING_KEY_ALLOWED_SUBJECT_KIND) {
            None => None,
            Some(v) => {
                let raw = v
                    .as_u64()
                    .ok_or_else(|| Error::Bundle("invalid allowed_subject_kind (65536)".into()))?;
                Some(SubjectKind::from_u64(raw)?)
            }
        };
        Ok(Self {
            public_key,
            alg,
            kid,
            valid_from,
            revoked_at,
            restricted_to_extension,
            allowed_subject_kind,
        })
    }
}

/// Pluggable directory / KT / certified-state trust proof (`unprotected[-65540]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustProof {
    /// Profile identifier string, e.g. `"pqmail-kt/1"`, `"pqmail-state/1"`,
    /// or a locally configured consensus proof type (key `1`).
    pub proof_type: String,
    /// Opaque profile-specific verifiable proof bytes (`1..=131072`, key `2`).
    pub proof_bytes: Vec<u8>,
    /// Optional verifier origin URI hint (key `3`).
    pub verifier_hint: Option<String>,
}

impl TrustProof {
    /// Encode to CBOR map.
    pub fn to_cbor_value(&self) -> Result<CborValue> {
        if self.proof_type.is_empty() || self.proof_type.len() > 64 {
            return Err(Error::Bundle("invalid trust-proof type length".into()));
        }
        if self.proof_bytes.is_empty() || self.proof_bytes.len() > MAX_TRUST_PROOF_LEN {
            return Err(Error::Bundle("invalid trust-proof bytes length".into()));
        }
        let mut entries = vec![
            (CborValue::from_i64(1), CborValue::Text(self.proof_type.clone())),
            (
                CborValue::from_i64(2),
                CborValue::Bytes(self.proof_bytes.clone()),
            ),
        ];
        if let Some(hint) = &self.verifier_hint {
            if hint.is_empty() || hint.len() > 2048 {
                return Err(Error::Bundle("invalid trust-proof verifier_hint length".into()));
            }
            entries.push((CborValue::from_i64(3), CborValue::Text(hint.clone())));
        }
        Ok(CborValue::Map(entries))
    }

    /// Decode from CBOR map.
    pub fn from_cbor_value(value: &CborValue) -> Result<Self> {
        let entries = value
            .as_map()
            .ok_or_else(|| Error::Bundle("trust-proof must be a CBOR map".into()))?;
        validate_extensible_map_keys(entries, &[1, 2, 3])?;
        let proof_type = value
            .map_get_int(1)
            .and_then(CborValue::as_text)
            .filter(|s| !s.is_empty() && s.len() <= 64)
            .ok_or_else(|| Error::Bundle("invalid trust-proof type (1)".into()))?
            .to_owned();
        let proof_bytes = value
            .map_get_int(2)
            .and_then(CborValue::as_bytes)
            .filter(|b| !b.is_empty() && b.len() <= MAX_TRUST_PROOF_LEN)
            .ok_or_else(|| Error::Bundle("invalid trust-proof bytes (2)".into()))?
            .to_vec();
        let verifier_hint = match value.map_get_int(3) {
            None => None,
            Some(v) => {
                let s = v
                    .as_text()
                    .filter(|s| !s.is_empty() && s.len() <= 2048)
                    .ok_or_else(|| Error::Bundle("invalid trust-proof verifier_hint (3)".into()))?;
                Some(s.to_owned())
            }
        };
        Ok(Self {
            proof_type,
            proof_bytes,
            verifier_hint,
        })
    }
}

/// One transition endorsement inside `unprotected[-65541]` (`rollover_chain`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RolloverLink {
    /// Previous bundle version (`>= 1`).
    pub prev_version: u64,
    /// `SHA-256(prev_payload_bytes)`.
    pub prev_payload_sha256: [u8; 32],
    /// Next bundle version (`> prev_version`, `>= 2`).
    pub next_version: u64,
    /// `SHA-256(next_payload_bytes)`.
    pub next_payload_sha256: [u8; 32],
    /// `kid` of the signing key authorized to sign `next_version`.
    pub next_signer_kid: [u8; 32],
    /// Endorsement timestamp in Unix seconds.
    pub endorsed_at: i64,
    /// Unrestricted signing public key active in `prev_version`.
    pub prev_signer: AkpPublicKey,
    /// Signature by `prev_signer` over the canonical rollover message.
    pub signature: Vec<u8>,
}

impl RolloverLink {
    /// Build the canonical rollover endorsement signing message.
    pub fn signing_message(
        address: &str,
        prev_version: u64,
        prev_payload_sha256: &[u8; 32],
        next_version: u64,
        next_payload_sha256: &[u8; 32],
        next_signer_kid: &[u8; 32],
        endorsed_at: i64,
    ) -> Result<Vec<u8>> {
        encode_deterministic(&CborValue::Array(vec![
            CborValue::Text("pqmail/v1/bundle-rollover".into()),
            CborValue::Text(address.to_owned()),
            CborValue::from_u64(prev_version),
            CborValue::Bytes(prev_payload_sha256.to_vec()),
            CborValue::from_u64(next_version),
            CborValue::Bytes(next_payload_sha256.to_vec()),
            CborValue::Bytes(next_signer_kid.to_vec()),
            CborValue::from_i64(endorsed_at),
        ]))
    }

    /// Create and sign a [`RolloverLink`].
    #[allow(clippy::too_many_arguments)]
    pub fn sign(
        address: &str,
        prev_version: u64,
        prev_payload_sha256: [u8; 32],
        next_version: u64,
        next_payload_sha256: [u8; 32],
        next_signer_kid: [u8; 32],
        endorsed_at: i64,
        prev_signer: &SigningPrivateKey,
        deterministic: bool,
    ) -> Result<Self> {
        if prev_version < 1 || next_version <= prev_version {
            return Err(Error::Bundle("invalid rollover version progression".into()));
        }
        let msg = Self::signing_message(
            address,
            prev_version,
            &prev_payload_sha256,
            next_version,
            &next_payload_sha256,
            &next_signer_kid,
            endorsed_at,
        )?;
        let signature = if deterministic {
            prev_signer.sign_deterministic(&msg)?
        } else {
            prev_signer.sign(&msg)?
        };
        Ok(Self {
            prev_version,
            prev_payload_sha256,
            next_version,
            next_payload_sha256,
            next_signer_kid,
            endorsed_at,
            prev_signer: prev_signer.public_key(),
            signature,
        })
    }

    /// Encode to the 8-element CBOR array defined in `pqmail-v1.cddl`.
    pub fn to_cbor_value(&self) -> CborValue {
        CborValue::Array(vec![
            CborValue::from_u64(self.prev_version),
            CborValue::Bytes(self.prev_payload_sha256.to_vec()),
            CborValue::from_u64(self.next_version),
            CborValue::Bytes(self.next_payload_sha256.to_vec()),
            CborValue::Bytes(self.next_signer_kid.to_vec()),
            CborValue::from_i64(self.endorsed_at),
            self.prev_signer.to_cbor_value(),
            CborValue::Bytes(self.signature.clone()),
        ])
    }

    /// Decode from an 8-element CBOR array.
    pub fn from_cbor_value(value: &CborValue) -> Result<Self> {
        let arr = value
            .as_array()
            .filter(|a| a.len() == 8)
            .ok_or_else(|| Error::Bundle("malformed rollover link".into()))?;
        let prev_version = arr[0]
            .as_u64()
            .filter(|&v| v >= 1)
            .ok_or_else(|| Error::Bundle("invalid rollover prev_version".into()))?;
        let prev_payload_sha256: [u8; 32] = arr[1]
            .as_bytes()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| Error::Bundle("invalid rollover prev_payload_sha256".into()))?;
        let next_version = arr[2]
            .as_u64()
            .filter(|&v| v > prev_version)
            .ok_or_else(|| Error::Bundle("invalid rollover next_version".into()))?;
        let next_payload_sha256: [u8; 32] = arr[3]
            .as_bytes()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| Error::Bundle("invalid rollover next_payload_sha256".into()))?;
        let next_signer_kid: [u8; 32] = arr[4]
            .as_bytes()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| Error::Bundle("invalid rollover next_signer_kid".into()))?;
        let endorsed_at = arr[5]
            .as_i64()
            .ok_or_else(|| Error::Bundle("invalid rollover endorsed_at".into()))?;
        let (_alg, prev_signer) = AkpPublicKey::from_cbor_signing(&arr[6])?;
        let signature = arr[7]
            .as_bytes()
            .ok_or_else(|| Error::Bundle("invalid rollover signature".into()))?
            .to_vec();
        Ok(Self {
            prev_version,
            prev_payload_sha256,
            next_version,
            next_payload_sha256,
            next_signer_kid,
            endorsed_at,
            prev_signer,
            signature,
        })
    }
}

/// Payload fields of a `PQMailKeyBundle`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyBundlePayload {
    /// Canonical wire `mailto:` URI (`2`).
    pub address: String,
    /// Strictly increasing bundle version `>= 1` (`3`).
    pub bundle_version: u64,
    /// Issuance timestamp in Unix seconds (`4`, equals protected `iat`).
    pub issued_at: i64,
    /// Expiry timestamp in Unix seconds (`5`, strictly `> issued_at`).
    pub expires_at: i64,
    /// Current encryption keys, most preferred first (`6`).
    pub encryption_keys: Vec<AkpPublicKey>,
    /// Signing key entries (`7`, active + recently revoked keys for LTV).
    pub signing_keys: Vec<SigningKeyEntry>,
    /// Optional `SHA-256` of `version - 1` payload bytes (`8`).
    pub prev_bundle_hash: Option<[u8; 32]>,
    /// Optional immutable identity anchor URI (`9`).
    pub stable_subject_uri: Option<String>,
}

impl KeyBundlePayload {
    /// Encode to canonical CBOR bytes.
    pub fn to_cbor_bytes(&self) -> Result<Vec<u8>> {
        parse_wire_mailto(&self.address)?;
        if self.bundle_version < 1 {
            return Err(Error::Bundle("bundle_version must be >= 1".into()));
        }
        if self.expires_at <= self.issued_at {
            return Err(Error::Bundle("expires_at must be > issued_at".into()));
        }
        if self.encryption_keys.is_empty() || self.signing_keys.is_empty() {
            return Err(Error::Bundle("empty key list in key bundle".into()));
        }
        let mut seen_kids = HashSet::new();
        let mut enc_vals = Vec::with_capacity(self.encryption_keys.len());
        for k in &self.encryption_keys {
            let alg = EncryptionAlg::from_cose(k.alg)?;
            crate::akp::validate_encryption_public_key(alg, &k.pub_bytes)?;
            if !seen_kids.insert(k.kid()) {
                return Err(Error::Bundle("duplicate bundle kid".into()));
            }
            enc_vals.push(k.to_cbor_value());
        }
        let mut sig_vals = Vec::with_capacity(self.signing_keys.len());
        for entry in &self.signing_keys {
            if !seen_kids.insert(entry.kid) {
                return Err(Error::Bundle("duplicate bundle kid".into()));
            }
            sig_vals.push(entry.to_cbor_value()?);
        }
        let mut entries = vec![
            (CborValue::from_i64(1), CborValue::from_u64(PQMAIL_VERSION)),
            (CborValue::from_i64(2), CborValue::Text(self.address.clone())),
            (
                CborValue::from_i64(3),
                CborValue::from_u64(self.bundle_version),
            ),
            (CborValue::from_i64(4), CborValue::from_i64(self.issued_at)),
            (CborValue::from_i64(5), CborValue::from_i64(self.expires_at)),
            (CborValue::from_i64(6), CborValue::Array(enc_vals)),
            (CborValue::from_i64(7), CborValue::Array(sig_vals)),
        ];
        if let Some(prev) = self.prev_bundle_hash {
            entries.push((CborValue::from_i64(8), CborValue::Bytes(prev.to_vec())));
        }
        if let Some(sub) = &self.stable_subject_uri {
            if sub.is_empty() || sub.len() > 2048 {
                return Err(Error::Bundle("invalid stable_subject_uri length".into()));
            }
            entries.push((CborValue::from_i64(9), CborValue::Text(sub.clone())));
        }
        encode_deterministic(&CborValue::Map(entries))
    }

    /// Compute `SHA-256(CanonicalCBOR(payload))`.
    pub fn payload_sha256(&self) -> Result<[u8; 32]> {
        let bytes = self.to_cbor_bytes()?;
        let digest = Sha256::digest(&bytes);
        let mut out = [0u8; 32];
        out.copy_from_slice(&digest);
        Ok(out)
    }
}

/// Verified `PQMailKeyBundle` with its raw canonical payload bytes and optional
/// unprotected headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedKeyBundle {
    /// Parsed canonical identity of `payload.address`.
    pub identity: MailboxIdentity,
    /// Decoded key bundle payload.
    pub payload: KeyBundlePayload,
    /// Exact canonical CBOR payload bytes signed by the bundle.
    pub payload_bytes: Vec<u8>,
    /// `SHA-256(payload_bytes)`.
    pub payload_sha256: [u8; 32],
    /// The active unrestricted signing key entry that signed this bundle.
    pub owner: SigningKeyEntry,
    /// Optional RFC 9921 `3161-ctt` timestamp bytes (`unprotected[270]`).
    pub timestamp_3161: Option<Vec<u8>>,
    /// Pluggable trust proofs (`unprotected[-65540]`).
    pub trust_proofs: Vec<TrustProof>,
    /// Optional rollover endorsement chain (`unprotected[-65541]`).
    pub rollover_chain: Vec<RolloverLink>,
}

impl VerifiedKeyBundle {
    /// Convert this verified bundle into a [`BundlePin`] for future update checks.
    pub fn to_pin(&self, verified: bool) -> BundlePin {
        BundlePin {
            address: self.payload.address.clone(),
            version: self.payload.bundle_version,
            payload_sha256: self.payload_sha256,
            stable_subject_uri: self.payload.stable_subject_uri.clone(),
            signing_keys: self.payload.signing_keys.clone(),
            verified,
        }
    }

    /// Find a signing key entry by `kid`.
    pub fn find_signing_key(&self, kid: &[u8; 32]) -> Option<&SigningKeyEntry> {
        self.payload.signing_keys.iter().find(|e| &e.kid == kid)
    }
}

/// Cached key-bundle pin retained by a sender or recipient for rollback,
/// rotation, and proof-downgrade protection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundlePin {
    /// Canonical `mailto:` address.
    pub address: String,
    /// Last accepted `bundle_version`.
    pub version: u64,
    /// `SHA-256` of last accepted `payload_bytes`.
    pub payload_sha256: [u8; 32],
    /// Optional immutable `stable_subject_uri` if previously bound.
    pub stable_subject_uri: Option<String>,
    /// Signing key entries from the pinned bundle.
    pub signing_keys: Vec<SigningKeyEntry>,
    /// Whether the pinned binding was verified by a configured trust proof
    /// (prevents downgrade back to TOFU).
    pub verified: bool,
}

/// Result of checking a bundle's attached directory/consensus proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectoryProofStatus {
    /// No configured directory proof applies (TOFU / self-signed chain only).
    None,
    /// Configured directory or consensus proof verified cleanly.
    Verified,
    /// Configured directory or consensus proof failed verification.
    Invalid,
}

/// Options controlling [`verify_key_bundle`].
#[derive(Debug, Clone, Copy)]
pub struct BundleVerifyOptions {
    /// Current Unix timestamp in seconds.
    pub now: i64,
    /// Whether to enforce live bundle validity (`issued_at <= now + 300 && now < expires_at`)
    /// and signer active status at `now`. Set to `false` only when loading an
    /// archived historical bundle for RFC 9921 LTV message verification.
    pub check_expiry: bool,
}

impl BundleVerifyOptions {
    /// Standard live bundle verification at `now`.
    pub fn live(now: i64) -> Self {
        Self {
            now,
            check_expiry: true,
        }
    }

    /// Historical bundle loading for RFC 9921 LTV verification (still verifies
    /// self-signature and issuance validity).
    pub fn historical(now: i64) -> Self {
        Self {
            now,
            check_expiry: false,
        }
    }
}

/// Sign and encode a `PQMailKeyBundle` (`COSE_Sign1` Tag 18).
pub fn sign_key_bundle(
    payload: &KeyBundlePayload,
    signer: &SigningPrivateKey,
    trust_proofs: &[TrustProof],
    rollover_chain: &[RolloverLink],
    timestamp_3161: Option<&[u8]>,
    deterministic: bool,
) -> Result<Vec<u8>> {
    let payload_bytes = payload.to_cbor_bytes()?;
    let signer_pub = signer.public_key();
    let signer_kid = signer_pub.kid();
    let owner = payload
        .signing_keys
        .iter()
        .find(|e| e.kid == signer_kid)
        .ok_or_else(|| Error::Bundle("bundle signer not present in signing_keys".into()))?;
    if owner.restricted_to_extension.is_some() {
        return Err(Error::Bundle(
            "key bundle MUST be signed by an unrestricted signing key".into(),
        ));
    }
    if rollover_chain.len() > MAX_ROLLOVER_CHAIN_LEN {
        return Err(Error::Bundle("rollover_chain exceeds 16 links".into()));
    }

    let protected = CborValue::Map(vec![
        (CborValue::from_i64(1), CborValue::from_i64(signer.alg().as_cose())),
        (
            CborValue::from_i64(2),
            CborValue::Array(vec![CborValue::from_i64(15), CborValue::from_i64(16)]),
        ),
        (
            CborValue::from_i64(3),
            CborValue::Text(CONTENT_TYPE_KEY_BUNDLE.into()),
        ),
        (CborValue::from_i64(4), CborValue::Bytes(signer_kid.to_vec())),
        (
            CborValue::from_i64(15),
            CborValue::Map(vec![
                (CborValue::from_i64(1), CborValue::Text(payload.address.clone())),
                (CborValue::from_i64(6), CborValue::from_i64(payload.issued_at)),
            ]),
        ),
        (
            CborValue::from_i64(16),
            CborValue::Text(TYP_KEY_BUNDLE.into()),
        ),
    ]);

    let mut unprot_entries = Vec::new();
    if let Some(ts) = timestamp_3161 {
        if ts.is_empty() || ts.len() > MAX_TIMESTAMP_LEN {
            return Err(Error::Bundle("invalid 3161-ctt timestamp length".into()));
        }
        unprot_entries.push((
            CborValue::from_i64(HEADER_TIMESTAMP_3161),
            CborValue::Bytes(ts.to_vec()),
        ));
    }
    if !trust_proofs.is_empty() {
        let vals = trust_proofs
            .iter()
            .map(TrustProof::to_cbor_value)
            .collect::<Result<Vec<_>>>()?;
        unprot_entries.push((
            CborValue::from_i64(HEADER_TRUST_PROOFS),
            CborValue::Array(vals),
        ));
    }
    if !rollover_chain.is_empty() {
        let vals = rollover_chain
            .iter()
            .map(RolloverLink::to_cbor_value)
            .collect();
        unprot_entries.push((
            CborValue::from_i64(HEADER_ROLLOVER_CHAIN),
            CborValue::Array(vals),
        ));
    }
    let unprotected = CborValue::Map(unprot_entries);

    encode_sign1(
        signer,
        &protected,
        &unprotected,
        &payload_bytes,
        AAD_KEY_BUNDLE,
        deterministic,
    )
}

/// Decode and cryptographically verify a `PQMailKeyBundle`.
pub fn verify_key_bundle(
    cose_bytes: &[u8],
    opts: BundleVerifyOptions,
) -> Result<VerifiedKeyBundle> {
    let parsed = parse_sign1(cose_bytes, CONTENT_TYPE_KEY_BUNDLE, TYP_KEY_BUNDLE, &[])?;
    let entries = parsed
        .payload
        .as_map()
        .ok_or_else(|| Error::Bundle("key-bundle payload must be a CBOR map".into()))?;
    validate_extensible_map_keys(entries, &[1, 2, 3, 4, 5, 6, 7, 8, 9])?;

    let address = parsed
        .payload
        .map_get_int(2)
        .and_then(CborValue::as_text)
        .ok_or_else(|| Error::Bundle("key-bundle missing address (2)".into()))?
        .to_owned();
    let identity = parse_wire_mailto(&address)?;
    if parsed.iss != address {
        return Err(Error::Bundle("bundle iss != address".into()));
    }

    let bundle_version = parsed
        .payload
        .map_get_int(3)
        .and_then(CborValue::as_u64)
        .filter(|&v| v >= 1)
        .ok_or_else(|| Error::Bundle("invalid bundle_version (3)".into()))?;
    let issued_at = parsed
        .payload
        .map_get_int(4)
        .and_then(CborValue::as_i64)
        .ok_or_else(|| Error::Bundle("invalid bundle issued_at (4)".into()))?;
    if parsed.iat != issued_at {
        return Err(Error::Bundle("bundle iat != issued_at".into()));
    }
    let expires_at = parsed
        .payload
        .map_get_int(5)
        .and_then(CborValue::as_i64)
        .filter(|&e| e > issued_at)
        .ok_or_else(|| Error::Bundle("invalid bundle expires_at (5)".into()))?;

    if opts.check_expiry
        && (issued_at > opts.now.saturating_add(MAX_CLOCK_SKEW_SECS) || opts.now >= expires_at)
    {
        return Err(Error::Bundle("bundle outside validity window".into()));
    }

    let enc_arr = parsed
        .payload
        .map_get_int(6)
        .and_then(CborValue::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| Error::Bundle("empty or missing encryption_keys (6)".into()))?;
    let sig_arr = parsed
        .payload
        .map_get_int(7)
        .and_then(CborValue::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| Error::Bundle("empty or missing signing_keys (7)".into()))?;

    let mut seen_kids = HashSet::new();
    let mut encryption_keys = Vec::with_capacity(enc_arr.len());
    for key_val in enc_arr {
        let (_alg, key) = AkpPublicKey::from_cbor_encryption(key_val)?;
        if !seen_kids.insert(key.kid()) {
            return Err(Error::Bundle("duplicate bundle kid".into()));
        }
        encryption_keys.push(key);
    }

    let mut signing_keys = Vec::with_capacity(sig_arr.len());
    for entry_val in sig_arr {
        let entry = SigningKeyEntry::from_cbor_value(entry_val)?;
        if !seen_kids.insert(entry.kid) {
            return Err(Error::Bundle("duplicate bundle kid".into()));
        }
        signing_keys.push(entry);
    }

    let prev_bundle_hash = match parsed.payload.map_get_int(8) {
        None => None,
        Some(v) => {
            let h: [u8; 32] = v
                .as_bytes()
                .and_then(|b| b.try_into().ok())
                .ok_or_else(|| Error::Bundle("invalid prev_bundle_hash (8)".into()))?;
            Some(h)
        }
    };
    let stable_subject_uri = match parsed.payload.map_get_int(9) {
        None => None,
        Some(v) => {
            let s = v
                .as_text()
                .filter(|s| !s.is_empty() && s.len() <= 2048)
                .ok_or_else(|| Error::Bundle("invalid stable_subject_uri (9)".into()))?;
            Some(s.to_owned())
        }
    };

    let owner = signing_keys
        .iter()
        .find(|e| e.kid == parsed.kid)
        .cloned()
        .ok_or_else(|| Error::Bundle("bundle signer kid not listed in signing_keys".into()))?;
    if owner.restricted_to_extension.is_some() {
        return Err(Error::Bundle(
            "key bundle MUST be signed by an unrestricted signing key".into(),
        ));
    }
    if !owner.is_valid_at(issued_at, MAX_CLOCK_SKEW_SECS) {
        return Err(Error::Bundle("inactive bundle signer at issuance".into()));
    }
    if opts.check_expiry && !owner.is_valid_at(opts.now, MAX_CLOCK_SKEW_SECS) {
        return Err(Error::Bundle("inactive bundle signer at now".into()));
    }
    if parsed.alg != owner.alg {
        return Err(Error::Bundle("bundle signer algorithm mismatch".into()));
    }

    let tbs = parsed.sig_structure(AAD_KEY_BUNDLE)?;
    verify_raw_signature(
        owner.alg,
        &owner.public_key.pub_bytes,
        &tbs,
        &parsed.signature,
    )?;

    let timestamp_3161 = match parsed.unprotected.map_get_int(HEADER_TIMESTAMP_3161) {
        None => None,
        Some(v) => {
            let b = v
                .as_bytes()
                .filter(|b| !b.is_empty() && b.len() <= MAX_TIMESTAMP_LEN)
                .ok_or_else(|| Error::Bundle("invalid 3161-ctt timestamp header (270)".into()))?;
            Some(b.to_vec())
        }
    };

    let trust_proofs = match parsed.unprotected.map_get_int(HEADER_TRUST_PROOFS) {
        None => Vec::new(),
        Some(v) => {
            let arr = v
                .as_array()
                .filter(|a| !a.is_empty())
                .ok_or_else(|| Error::Bundle("trust-proofs (-65540) must be non-empty array".into()))?;
            arr.iter()
                .map(TrustProof::from_cbor_value)
                .collect::<Result<Vec<_>>>()?
        }
    };

    let rollover_chain = match parsed.unprotected.map_get_int(HEADER_ROLLOVER_CHAIN) {
        None => Vec::new(),
        Some(v) => {
            let arr = v
                .as_array()
                .filter(|a| !a.is_empty() && a.len() <= MAX_ROLLOVER_CHAIN_LEN)
                .ok_or_else(|| {
                    Error::Bundle("rollover_chain (-65541) must have 1..=16 entries".into())
                })?;
            arr.iter()
                .map(RolloverLink::from_cbor_value)
                .collect::<Result<Vec<_>>>()?
        }
    };

    let payload_digest = Sha256::digest(&parsed.payload_bytes);
    let mut payload_sha256 = [0u8; 32];
    payload_sha256.copy_from_slice(&payload_digest);

    Ok(VerifiedKeyBundle {
        identity,
        payload: KeyBundlePayload {
            address,
            bundle_version,
            issued_at,
            expires_at,
            encryption_keys,
            signing_keys,
            prev_bundle_hash,
            stable_subject_uri,
        },
        payload_bytes: parsed.payload_bytes,
        payload_sha256,
        owner,
        timestamp_3161,
        trust_proofs,
        rollover_chain,
    })
}

/// Verify a `rollover_chain` (`unprotected[-65541]`) bridging from `pin` to `next`.
pub fn verify_rollover_chain(pin: &BundlePin, next: &VerifiedKeyBundle, now: i64) -> Result<()> {
    let chain = &next.rollover_chain;
    if chain.is_empty() || chain.len() > MAX_ROLLOVER_CHAIN_LEN {
        return Err(Error::Bundle("missing rollover chain".into()));
    }
    let start_idx = chain
        .iter()
        .position(|l| l.prev_version == pin.version)
        .ok_or_else(|| Error::Bundle("broken bundle chain: pin version not in rollover chain".into()))?;
    let sub = &chain[start_idx..];

    let mut expected_ver = pin.version;
    let mut expected_hash = pin.payload_sha256;
    let mut expected_signer_kid: Option<[u8; 32]> = None;

    for (idx, link) in sub.iter().enumerate() {
        if link.prev_version != expected_ver || link.prev_payload_sha256 != expected_hash {
            return Err(Error::Bundle("broken bundle chain".into()));
        }
        if link.next_version <= link.prev_version {
            return Err(Error::Bundle("invalid rollover version step".into()));
        }
        if link.endorsed_at > now.saturating_add(MAX_CLOCK_SKEW_SECS) {
            return Err(Error::Bundle("future rollover endorsement".into()));
        }
        let prev_alg = SigningAlg::from_cose(link.prev_signer.alg)?;
        let prev_kid = link.prev_signer.kid();

        if idx == 0 {
            let pinned_key = pin.signing_keys.iter().find(|k| k.kid == prev_kid);
            match pinned_key {
                Some(k)
                    if k.restricted_to_extension.is_none()
                        && k.is_valid_at(link.endorsed_at, MAX_CLOCK_SKEW_SECS) => {}
                _ => {
                    return Err(Error::Bundle("unauthorized rotation signer".into()));
                }
            }
        } else if expected_signer_kid != Some(prev_kid) {
            return Err(Error::Bundle("rollover chain signer mismatch".into()));
        }

        let msg = RolloverLink::signing_message(
            &pin.address,
            link.prev_version,
            &link.prev_payload_sha256,
            link.next_version,
            &link.next_payload_sha256,
            &link.next_signer_kid,
            link.endorsed_at,
        )?;
        verify_raw_signature(
            prev_alg,
            &link.prev_signer.pub_bytes,
            &msg,
            &link.signature,
        )?;

        expected_ver = link.next_version;
        expected_hash = link.next_payload_sha256;
        expected_signer_kid = Some(link.next_signer_kid);
    }

    if expected_ver != next.payload.bundle_version {
        return Err(Error::Bundle("rollover target version mismatch".into()));
    }
    if expected_hash != next.payload_sha256 {
        return Err(Error::Bundle("rollover target payload mismatch".into()));
    }
    if expected_signer_kid != Some(next.owner.kid) {
        return Err(Error::Bundle("rollover target signer mismatch".into()));
    }
    Ok(())
}

/// Check whether `next` is a legitimate update to an existing [`BundlePin`].
pub fn check_bundle_update(
    pin: &BundlePin,
    next: &VerifiedKeyBundle,
    now: i64,
    proof: DirectoryProofStatus,
) -> Result<()> {
    if next.payload.address != pin.address {
        return Err(Error::Bundle("changed published mailbox spelling".into()));
    }
    if proof == DirectoryProofStatus::Invalid {
        return Err(Error::Bundle("invalid directory proof".into()));
    }
    if let Some(pinned_sub) = &pin.stable_subject_uri
        && next.payload.stable_subject_uri.as_deref() != Some(pinned_sub.as_str())
    {
        return Err(Error::Bundle("changed stable subject".into()));
    }
    if next.payload.bundle_version < pin.version {
        return Err(Error::Bundle("bundle rollback detected".into()));
    }
    if next.payload.bundle_version == pin.version {
        if next.payload_sha256 != pin.payload_sha256 {
            return Err(Error::Bundle("conflicting bundle at same version".into()));
        }
        return Ok(());
    }
    if proof == DirectoryProofStatus::Verified {
        return Ok(());
    }
    if pin.verified {
        return Err(Error::Bundle("missing required directory proof".into()));
    }
    if next.payload.prev_bundle_hash == Some(pin.payload_sha256)
        && let Some(signer) = pin.signing_keys.iter().find(|k| k.kid == next.owner.kid)
        && signer.restricted_to_extension.is_none()
        && signer.is_valid_at(next.payload.issued_at, MAX_CLOCK_SKEW_SECS)
    {
        return Ok(());
    }
    verify_rollover_chain(pin, next, now)
}
