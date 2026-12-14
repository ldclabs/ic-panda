//! `dmsg-email/1` post-quantum end-to-end encrypted email wire primitives,
//! root-administrator hybrid-signed `EmailKeyDescriptor`, daily sender
//! `dmsg/email-sig/1` signatures, and deterministic CBOR commitments.

pub mod inbound;

use crate::{
    canonical, canonical_into, decode_canonical, digest, pq_sig_key_digest,
    validate_xwing_public_key, verify, verify_mldsa65,
};
use cbor2::Value;
use dmsg_types::{user::*, *};
use ed25519_dalek::{Signer, SigningKey};
use serde::{Deserialize, Serialize};
use serde_bytes::{ByteBuf, Bytes};
use std::collections::BTreeMap;

/// Native dMsg post-quantum email format identifier.
pub const EMAIL_FORMAT: &str = "dmsg-email/1";

/// COSE header 16 profile for root-administrator signed `EmailKeyDescriptor` (`COSE_Sign` Tag 98).
pub const EMAIL_KEY_DESCRIPTOR_PROFILE: &str = "application/vnd.dmsg.email-key-descriptor+cose;v=1";

/// External AAD separating `EmailKeyDescriptor` signatures from every other COSE domain.
pub const EMAIL_KEY_DESCRIPTOR_AAD: &str = "dmsg/email-key-descriptor/1";

/// COSE header 16 profile for daily sender `ContentSign` email signatures (`COSE_Sign` Tag 98).
pub const EMAIL_SIG_PROFILE: &str = "application/vnd.dmsg.email-sig+cose;v=1";

/// External AAD strictly isolating daily email signatures from `FormalApprove`.
pub const EMAIL_SIG_AAD: &str = "dmsg/email-sig/1";

/// COSE header 16 profile for root-administrator signed BYOD `DomainRoutingManifest` (`COSE_Sign` Tag 98).
pub const EMAIL_DOMAIN_MANIFEST_PROFILE: &str =
    "application/vnd.dmsg.email-domain-manifest+cose;v=1";

/// External AAD strictly isolating BYOD `DomainRoutingManifest` signatures.
pub const EMAIL_DOMAIN_MANIFEST_AAD: &str = "dmsg/email-domain-manifest/1";

/// Maximum encoded size of a Tag 98 `COSE_Sign` `DomainRoutingManifest` (32 KiB).
pub const MAX_EMAIL_DOMAIN_MANIFEST_BYTES: usize = 32 * 1024;

/// Maximum explicit prefix routes permitted inside a single `DomainRoutingManifest`.
pub const MAX_DOMAIN_MANIFEST_ROUTES: usize = 300;

/// Maximum native email payload + attachments size before `ShareDO` cloud attachments (25 MiB).
pub const MAX_EMAIL_NATIVE_BYTES: usize = 25 * 1024 * 1024;

/// Inline SQLite storage threshold for small emails (16 KiB); larger emails use `ContentDO` R2 chunks.
pub const MAX_EMAIL_INLINE_BYTES: usize = 16 * 1024;

/// Maximum recipients in a single internal `dmsg-email/1` fan-out delivery.
pub const MAX_EMAIL_RECIPIENTS: usize = 20;

/// Deduplication window for email delivery keys (72 hours in ms).
pub const EMAIL_DEDUP_WINDOW_MS: u64 = 72 * 60 * 60 * 1000;

/// Screener retention window before automatic cleanup (14 days in ms).
pub const SCREENER_TTL_MS: u64 = 14 * 24 * 60 * 60 * 1000;

/// Maximum encoded size of a Tag 98 `COSE_Sign` email descriptor or signature (32 KiB).
pub const MAX_EMAIL_COSE_BYTES: usize = 32 * 1024;

/// Canonical CBOR payload of a root-administrator signed `EmailKeyDescriptor`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmailKeyDescriptorPayload {
    /// Wire schema version (must be `1`).
    pub v: u8,
    /// Canonical 20-character Xid account identifier.
    pub account_id: String,
    /// Strictly monotonic email encryption key generation (`>= 1`).
    pub email_key_gen: u64,
    /// Account `content_root_generation` when this `EmailKey` was originally created.
    pub created_root_generation: u64,
    /// Account `content_root_generation` bound by this descriptor (must equal current root gen).
    pub bound_root_generation: u64,
    /// 1,216-byte X-Wing encapsulation public key.
    pub email_xwing_pub: ByteBuf,
    /// Optional 32-byte SHA-256 digest of the account's M2 OpenPGP certificate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pgp_cert_digest: Option<ByteBuf>,
    /// Optional previous `email_key_gen` still accepted during a rotation grace window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grace_prev_gen: Option<u64>,
    /// Optional Unix-ms deadline of the grace window (required iff `grace_prev_gen` is `Some`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grace_until_ms: Option<u64>,
    /// Descriptor issuance timestamp in Unix milliseconds.
    pub issued_at_ms: u64,
}

/// Verified `EmailKeyDescriptor` checked against certified account security and PQ state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedEmailKeyDescriptor {
    /// Validated descriptor payload.
    pub payload: EmailKeyDescriptorPayload,
    /// Signer issuer URI from protected CWT claims header 15.
    pub issuer: String,
    /// 32-byte device ID of the signing `root_administrator` device.
    pub device_id: Hash,
    /// Whether the verified ML-DSA-65 key is committed by the certified device.
    pub post_quantum_signed: bool,
    /// Whether `created_root_generation >= pq_since_generation` on the certified `PqSnapshot`.
    pub pq_effective: bool,
    /// Domain-separated commitment (`dmsg/email-key-descriptor-digest/1`) over raw COSE bytes.
    pub cose_digest: Hash,
}

/// Daily sender claims signed under `dmsg/email-sig/1` (`ContentSign` capability only).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmailSigClaims {
    /// Unique email identifier (32-hex / random ID).
    pub email_id: String,
    /// Canonical 20-character sender `AccountId`.
    pub sender_account: String,
    /// 32-byte signing device identifier.
    pub sender_device_id: Hash,
    /// SHA-256 of the canonical CBOR email payload.
    pub payload_canonical_sha256: Hash,
    /// Merkle/commitment root over attachment ciphertext digests.
    pub attachments_merkle_root: Hash,
    /// Sender timestamp in Unix milliseconds.
    pub date_ms: u64,
}

/// Verified daily `dmsg/email-sig/1` signature result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedEmailSig {
    /// Verified claims extracted from the COSE payload.
    pub claims: EmailSigClaims,
    /// Signer issuer URI from protected header 15.
    pub issuer: String,
    /// 32-byte device ID of the signing device.
    pub device_id: Hash,
    /// Whether the verified ML-DSA-65 key is committed by the certified device.
    pub post_quantum_signed: bool,
}

/// Canonical CBOR payload of a root-administrator signed BYOD `DomainRoutingManifest`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DomainRoutingManifestPayload {
    /// Wire schema version (must be `1`).
    pub v: u8,
    /// Normalized lowercase BYOD custom domain (e.g. `acme.com`).
    pub domain: String,
    /// Canonical 20-character Xid account identifier of the domain owner.
    pub owner_account: String,
    /// 32-byte SHA-256 DNS commitment (`SHA-256("dmsg/byod-binding/v2\0domain\0owner\0token")`).
    pub domain_binding: ByteBuf,
    /// Strictly monotonic manifest version (`>= 1`).
    pub manifest_version: u64,
    /// Map of normalized local-part prefix (no `+`) to canonical 20-character member `AccountId`.
    pub routes: BTreeMap<String, String>,
    /// Optional catch-all recipient `AccountId` (present iff catch-all is enabled).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catch_all_target: Option<String>,
    /// Optional `postmaster@` recipient `AccountId` (defaults to `owner_account` when omitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postmaster_target: Option<String>,
    /// Manifest issuance timestamp in Unix milliseconds.
    pub issued_at_ms: u64,
}

/// Verified BYOD `DomainRoutingManifest` checked against the domain owner's certified state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedDomainRoutingManifest {
    /// Validated manifest payload.
    pub payload: DomainRoutingManifestPayload,
    /// Signer issuer URI from protected CWT claims header 15.
    pub issuer: String,
    /// 32-byte device ID of the signing `root_administrator` device.
    pub device_id: Hash,
    /// Whether the verified ML-DSA-65 key is committed by the certified device.
    pub post_quantum_signed: bool,
    /// Domain-separated commitment (`dmsg/email-domain-manifest-digest/1`) over raw COSE bytes.
    pub cose_digest: Hash,
}

/// Encrypted Sent-folder metadata (`VRK_g`-encrypted in cloud `email_sent` stream).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SentMeta {
    /// Schema version (`1`).
    pub v: u8,
    /// Email identifier.
    pub email_id: String,
    /// Send timestamp in Unix milliseconds.
    pub date_ms: u64,
    /// Sender display / address string.
    pub from: String,
    /// Primary recipients (`To`).
    pub to: Vec<String>,
    /// Carbon-copy recipients (`Cc`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cc: Vec<String>,
    /// Blind carbon-copy recipients (`Bcc`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bcc: Vec<String>,
    /// Subject line.
    pub subject: String,
    /// Short preview snippet.
    pub snippet: String,
    /// 32-byte Message Encryption Key (`MEK`) wrapped inside `VRK_g` ciphertext for multi-device decrypt.
    pub mek: ByteBuf,
    /// Optional `ContentDO` upload ID holding the encrypted email chunks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_id: Option<String>,
    /// Total encrypted payload size in bytes.
    pub bytes: u64,
    /// Security tier label (`dmsg_e2ee_pq`, `dmsg_e2ee_classic`, `pgp_e2ee`, `external_tls`).
    pub security_tier: String,
    /// Per-message post-quantum status (weakest-link across recipients).
    pub pq_effective: bool,
    /// Optional RFC 5322 `Message-ID`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// Optional RFC 5322 `In-Reply-To`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_reply_to: Option<String>,
    /// Optional thread identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    /// Whether the email carries native or cloud attachments.
    #[serde(default)]
    pub has_attachments: bool,
    /// Sender copy of an encrypted payload within [`MAX_EMAIL_INLINE_BYTES`] that has no `upload_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_ciphertext: Option<ByteBuf>,
}

/// Encrypted email header index record (`VRK_g`-encrypted in cloud `email_indices` stream).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmailHeaderIndex {
    /// Schema version (`1`).
    pub v: u8,
    /// Email identifier.
    pub email_id: String,
    /// Current logical folder (`inbox`, `screener`, `archive`, `trash`, `sent`).
    pub folder: String,
    /// Message timestamp in Unix milliseconds.
    pub date_ms: u64,
    /// Sender address / display label.
    pub from: String,
    /// Recipients summary.
    pub to: Vec<String>,
    /// Subject line.
    pub subject: String,
    /// Short plaintext preview snippet.
    pub snippet: String,
    /// Whether the email carries native or cloud attachments.
    pub has_attachments: bool,
    /// Security tier label (`dmsg_e2ee_pq`, `dmsg_e2ee_classic`, `pgp_e2ee`, `external_tls`).
    pub security_tier: String,
    /// Per-message post-quantum status.
    pub pq_effective: bool,
    /// Optional thread identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
}

/// Validate structural invariants of an [`EmailKeyDescriptorPayload`].
///
/// # Errors
/// Returns `Error::IntegrityFailed` if version, account ID, generation ordering,
/// X-Wing public key, digest length, or grace-window pairing is invalid.
pub fn validate_email_key_descriptor_payload(payload: &EmailKeyDescriptorPayload) -> Result<()> {
    ensure(payload.v == 1, Error::IntegrityFailed)?;
    let _parsed: AccountId = payload
        .account_id
        .parse()
        .map_err(|_| Error::IntegrityFailed)?;
    ensure(
        payload.email_key_gen >= 1
            && payload.created_root_generation >= 1
            && payload.bound_root_generation >= 1
            && payload.created_root_generation <= payload.bound_root_generation,
        Error::IntegrityFailed,
    )?;
    validate_xwing_public_key(&payload.email_xwing_pub)?;
    if let Some(ref digest_bytes) = payload.pgp_cert_digest {
        ensure(digest_bytes.len() == 32, Error::IntegrityFailed)?;
    }
    match (payload.grace_prev_gen, payload.grace_until_ms) {
        (Some(prev), Some(_)) => {
            ensure(
                prev >= 1 && prev < payload.email_key_gen,
                Error::IntegrityFailed,
            )?;
        }
        (None, None) => {}
        _ => return Err(Error::IntegrityFailed),
    }
    Ok(())
}

/// Encode [`EmailKeyDescriptorPayload`] into RFC 8949 canonical CBOR bytes.
///
/// # Errors
/// Returns validation errors if the payload violates structural invariants.
pub fn encode_email_key_descriptor_payload(payload: &EmailKeyDescriptorPayload) -> Result<Vec<u8>> {
    validate_email_key_descriptor_payload(payload)?;
    Ok(canonical(payload))
}

/// Decode and strictly validate canonical CBOR [`EmailKeyDescriptorPayload`].
///
/// # Errors
/// Returns `Error::IntegrityFailed` or `Error::QuotaExceeded` on malformed or non-canonical bytes.
pub fn decode_email_key_descriptor_payload(bytes: &[u8]) -> Result<EmailKeyDescriptorPayload> {
    ensure(bytes.len() <= 8192, Error::QuotaExceeded)?;
    let payload: EmailKeyDescriptorPayload = decode_canonical(bytes)?;
    validate_email_key_descriptor_payload(&payload)?;
    Ok(payload)
}

/// Check whether `domain` is a normalized lowercase custom BYOD domain name (not `dmsg.net`).
pub fn is_valid_custom_domain(domain: &str) -> bool {
    if !(4..=253).contains(&domain.len())
        || domain == "dmsg.net"
        || domain.ends_with(".dmsg.net")
        || domain.contains("..")
    {
        return false;
    }
    let mut count = 0usize;
    let mut last = "";
    for label in domain.split('.') {
        count += 1;
        last = label;
        let bytes = label.as_bytes();
        if bytes.is_empty()
            || bytes.len() > 63
            || !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
            || !(bytes[bytes.len() - 1].is_ascii_lowercase()
                || bytes[bytes.len() - 1].is_ascii_digit())
            || !bytes
                .iter()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
        {
            return false;
        }
    }
    count >= 2
        && ((last.len() >= 2 && last.bytes().all(|c| c.is_ascii_lowercase()))
            || last.strip_prefix("xn--").is_some_and(|rest| {
                rest.len() >= 2
                    && rest
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            }))
}

/// Check whether `local` is a valid normalized BYOD custom domain prefix (no `+` subaddress).
pub fn is_valid_domain_prefix(local: &str) -> bool {
    let bytes = local.as_bytes();
    if !(1..=64).contains(&bytes.len()) || local.contains("..") {
        return false;
    }
    let is_alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    is_alnum(bytes[0])
        && is_alnum(bytes[bytes.len() - 1])
        && bytes
            .iter()
            .all(|&b| is_alnum(b) || b == b'.' || b == b'_' || b == b'-')
}

/// Compute the 32-byte SHA-256 DNS commitment (`dmsg/byod-binding/v2`) for a BYOD domain claim.
pub fn byod_domain_binding(domain: &str, owner_account: &str, verify_token: &str) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(b"dmsg/byod-binding/v2\0");
    hasher.update(domain.as_bytes());
    hasher.update(b"\0");
    hasher.update(owner_account.as_bytes());
    hasher.update(b"\0");
    hasher.update(verify_token.as_bytes());
    hasher.finalize().into()
}

/// Validate structural invariants of a [`DomainRoutingManifestPayload`].
///
/// # Errors
/// Returns `Error::IntegrityFailed` if version, domain, owner account, binding length,
/// manifest version, route keys/accounts, or target accounts are invalid.
pub fn validate_domain_routing_manifest_payload(
    payload: &DomainRoutingManifestPayload,
) -> Result<()> {
    ensure(payload.v == 1, Error::IntegrityFailed)?;
    ensure(
        is_valid_custom_domain(&payload.domain),
        Error::IntegrityFailed,
    )?;
    let _owner: AccountId = payload
        .owner_account
        .parse()
        .map_err(|_| Error::IntegrityFailed)?;
    ensure(payload.domain_binding.len() == 32, Error::IntegrityFailed)?;
    ensure(payload.manifest_version >= 1, Error::IntegrityFailed)?;
    ensure(
        payload.routes.len() <= MAX_DOMAIN_MANIFEST_ROUTES,
        Error::IntegrityFailed,
    )?;
    for (prefix, account) in &payload.routes {
        ensure(is_valid_domain_prefix(prefix), Error::IntegrityFailed)?;
        let _member: AccountId = account.parse().map_err(|_| Error::IntegrityFailed)?;
    }
    if let Some(ref target) = payload.catch_all_target {
        let _parsed: AccountId = target.parse().map_err(|_| Error::IntegrityFailed)?;
    }
    if let Some(ref target) = payload.postmaster_target {
        let _parsed: AccountId = target.parse().map_err(|_| Error::IntegrityFailed)?;
    }
    Ok(())
}

/// Encode [`DomainRoutingManifestPayload`] into RFC 8949 canonical CBOR bytes.
///
/// # Errors
/// Returns validation errors if the payload violates structural invariants.
pub fn encode_domain_routing_manifest_payload(
    payload: &DomainRoutingManifestPayload,
) -> Result<Vec<u8>> {
    validate_domain_routing_manifest_payload(payload)?;
    let encoded = canonical(payload);
    ensure(
        encoded.len() <= MAX_EMAIL_DOMAIN_MANIFEST_BYTES - 4096,
        Error::QuotaExceeded,
    )?;
    Ok(encoded)
}

/// Decode and strictly validate canonical CBOR [`DomainRoutingManifestPayload`].
///
/// # Errors
/// Returns `Error::IntegrityFailed` or `Error::QuotaExceeded` on malformed or non-canonical bytes.
pub fn decode_domain_routing_manifest_payload(
    bytes: &[u8],
) -> Result<DomainRoutingManifestPayload> {
    ensure(
        bytes.len() <= MAX_EMAIL_DOMAIN_MANIFEST_BYTES,
        Error::QuotaExceeded,
    )?;
    let payload: DomainRoutingManifestPayload = decode_canonical(bytes)?;
    validate_domain_routing_manifest_payload(&payload)?;
    Ok(payload)
}

/// Resolve the target `AccountId` authorized by `payload` for a normalized `base_local` (with `+tag` stripped).
pub fn resolve_manifest_route<'a>(
    payload: &'a DomainRoutingManifestPayload,
    base_local: &str,
) -> Option<&'a str> {
    if let Some(account) = payload.routes.get(base_local) {
        return Some(account.as_str());
    }
    if base_local == "postmaster" {
        return Some(
            payload
                .postmaster_target
                .as_deref()
                .unwrap_or(payload.owner_account.as_str()),
        );
    }
    payload.catch_all_target.as_deref()
}

fn is_canonical_email_id(id: &str) -> bool {
    id.len() == 64
        && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && id.bytes().any(|b| b != b'0')
}

/// Encode [`EmailSigClaims`] into its canonical 7-element CBOR array.
///
/// # Errors
/// Returns `Error::InvalidInput` if `email_id` or `sender_account` is invalid.
pub fn encode_email_sig_claims(claims: &EmailSigClaims) -> Result<Vec<u8>> {
    ensure_valid(is_canonical_email_id(&claims.email_id), "email_id")?;
    let _parsed: AccountId = claims
        .sender_account
        .parse()
        .map_err(|_| Error::InvalidInput("sender_account".into()))?;
    Ok(canonical(&(
        EMAIL_SIG_AAD,
        &claims.email_id,
        &claims.sender_account,
        Bytes::new(claims.sender_device_id.as_slice()),
        Bytes::new(claims.payload_canonical_sha256.as_slice()),
        Bytes::new(claims.attachments_merkle_root.as_slice()),
        claims.date_ms,
    )))
}

/// Decode and validate canonical CBOR [`EmailSigClaims`].
///
/// # Errors
/// Returns `Error::IntegrityFailed` if the bytes are non-canonical or malformed.
pub fn decode_email_sig_claims(bytes: &[u8]) -> Result<EmailSigClaims> {
    ensure(bytes.len() <= 4096, Error::QuotaExceeded)?;
    let (domain, email_id, sender_account, device_id, payload_sha, attachments_root, date_ms): (
        String,
        String,
        String,
        ByteBuf,
        ByteBuf,
        ByteBuf,
        u64,
    ) = decode_canonical(bytes)?;
    ensure(
        domain == EMAIL_SIG_AAD
            && is_canonical_email_id(&email_id)
            && device_id.len() == 32
            && payload_sha.len() == 32
            && attachments_root.len() == 32,
        Error::IntegrityFailed,
    )?;
    let _parsed: AccountId = sender_account.parse().map_err(|_| Error::IntegrityFailed)?;
    let sender_device_id = Hash::new(
        device_id
            .as_slice()
            .try_into()
            .map_err(|_| Error::IntegrityFailed)?,
    );
    let payload_canonical_sha256 = Hash::new(
        payload_sha
            .as_slice()
            .try_into()
            .map_err(|_| Error::IntegrityFailed)?,
    );
    let attachments_merkle_root = Hash::new(
        attachments_root
            .as_slice()
            .try_into()
            .map_err(|_| Error::IntegrityFailed)?,
    );
    Ok(EmailSigClaims {
        email_id,
        sender_account,
        sender_device_id,
        payload_canonical_sha256,
        attachments_merkle_root,
        date_ms,
    })
}

fn cbor_sig_structure_into(
    outer_protected: &[u8],
    signer_protected: &[u8],
    aad: &[u8],
    payload: &[u8],
    out: &mut Vec<u8>,
) {
    canonical_into(
        &(
            "Signature",
            Bytes::new(outer_protected),
            Bytes::new(signer_protected),
            Bytes::new(aad),
            Bytes::new(payload),
        ),
        out,
    );
}

/// Build a canonical CBOR Tag 98 `COSE_Sign` envelope with Ed25519 (-19) and optional ML-DSA-65 (-49).
///
/// Byte-for-byte compatible with `dmsg-core/src/protocol/email.ts::buildCoseSignTag98`.
///
/// # Errors
/// Returns `Error::IntegrityFailed` if ML-DSA-65 deterministic signing fails.
pub fn build_cose_sign_tag98(
    issuer: &str,
    profile: &str,
    aad: &str,
    device_id: &Hash,
    payload: &[u8],
    ed25519_signing_key: &SigningKey,
    mldsa65_seed: Option<&[u8; MLDSA65_SEED_LEN]>,
) -> Result<Vec<u8>> {
    let outer_map = Value::Map(vec![
        (
            Value::from(2),
            Value::Array(vec![Value::from(15), Value::from(16)]),
        ),
        (Value::from(3), Value::Text("application/cbor".into())),
        (
            Value::from(15),
            Value::Map(vec![(Value::from(1), Value::Text(issuer.into()))]),
        ),
        (Value::from(16), Value::Text(profile.into())),
    ]);
    let outer_protected = canonical(&outer_map);

    let ed_protected = canonical(&Value::Map(vec![
        (Value::from(1), Value::from(-19i64)),
        (Value::from(4), Value::Bytes(device_id.as_slice().to_vec())),
    ]));
    let mut tbs = Vec::with_capacity(
        24 + outer_protected.len() + ed_protected.len() + aad.len() + payload.len(),
    );
    cbor_sig_structure_into(
        &outer_protected,
        &ed_protected,
        aad.as_bytes(),
        payload,
        &mut tbs,
    );
    let ed_sig = ed25519_signing_key.sign(&tbs).to_bytes();

    let pq_slot = if let Some(seed) = mldsa65_seed {
        let pq_protected = canonical(&Value::Map(vec![
            (Value::from(1), Value::from(-49i64)),
            (Value::from(4), Value::Bytes(device_id.as_slice().to_vec())),
        ]));
        tbs.clear();
        cbor_sig_structure_into(
            &outer_protected,
            &pq_protected,
            aad.as_bytes(),
            payload,
            &mut tbs,
        );
        let pq_signer =
            cose2::ml_dsa::MlDsaSigner::from_seed(cose2::iana::AlgorithmML_DSA_65, seed, None)
                .map_err(|_| Error::IntegrityFailed)?;
        let pq_sig = pq_signer
            .sign_deterministic(&tbs)
            .map_err(|_| Error::IntegrityFailed)?;
        Some((pq_protected, pq_sig))
    } else {
        None
    };

    let mut slots = Vec::with_capacity(if pq_slot.is_some() { 2 } else { 1 });
    slots.push(CoseSlotWire(&ed_protected, Value::Map(vec![]), &ed_sig));
    if let Some((pq_protected, pq_sig)) = &pq_slot {
        slots.push(CoseSlotWire(pq_protected, Value::Map(vec![]), pq_sig));
    }

    let pq_len = pq_slot
        .as_ref()
        .map_or(0, |(prot, sig)| prot.len() + sig.len() + 16);
    let mut tagged = Vec::with_capacity(
        2 + outer_protected.len() + payload.len() + ed_protected.len() + ed_sig.len() + pq_len + 32,
    );
    tagged.extend_from_slice(&[0xd8, 0x62]);
    canonical_into(
        &CoseTag98Wire(&outer_protected, Value::Map(vec![]), payload, slots),
        &mut tagged,
    );
    Ok(tagged)
}

struct ParsedCoseSlot<'a> {
    protected_bytes: &'a [u8],
    alg: i64,
    kid: Hash,
    signature: &'a [u8],
}

struct ParsedCoseTag98<'a> {
    outer_protected: &'a [u8],
    issuer: String,
    payload: &'a [u8],
    slots: Vec<ParsedCoseSlot<'a>>,
}

#[derive(Serialize, Deserialize)]
struct CoseSlotWire<'a>(
    #[serde(borrow, with = "serde_bytes")] &'a [u8],
    Value,
    #[serde(borrow, with = "serde_bytes")] &'a [u8],
);

#[derive(Serialize, Deserialize)]
struct CoseTag98Wire<'a>(
    #[serde(borrow, with = "serde_bytes")] &'a [u8],
    Value,
    #[serde(borrow, with = "serde_bytes")] &'a [u8],
    #[serde(borrow)] Vec<CoseSlotWire<'a>>,
);

fn cbor_int(val: &Value) -> Result<i64> {
    match val {
        Value::Integer(i) => i64::try_from(*i).map_err(|_| Error::IntegrityFailed),
        _ => Err(Error::IntegrityFailed),
    }
}

fn parse_cose_slot<'a>(slot: CoseSlotWire<'a>) -> Result<ParsedCoseSlot<'a>> {
    let CoseSlotWire(protected_bytes, unprotected, signature) = slot;
    let Value::Map(unprotected) = unprotected else {
        return Err(Error::IntegrityFailed);
    };
    ensure(unprotected.is_empty(), Error::UnsupportedProtocol)?;

    let headers: Value = cbor2::from_slice(protected_bytes).map_err(|_| Error::IntegrityFailed)?;
    let Value::Map(entries) = headers else {
        return Err(Error::IntegrityFailed);
    };
    ensure(entries.len() == 2, Error::UnsupportedProtocol)?;
    let mut alg: Option<i64> = None;
    let mut kid: Option<Hash> = None;
    for (k, v) in entries {
        match cbor_int(&k)? {
            1 => alg = Some(cbor_int(&v)?),
            4 => {
                let Value::Bytes(b) = v else {
                    return Err(Error::IntegrityFailed);
                };
                let arr: [u8; 32] = b.try_into().map_err(|_| Error::IntegrityFailed)?;
                kid = Some(Hash::new(arr));
            }
            _ => return Err(Error::UnsupportedProtocol),
        }
    }
    Ok(ParsedCoseSlot {
        protected_bytes,
        alg: alg.ok_or(Error::UnsupportedProtocol)?,
        kid: kid.ok_or(Error::IntegrityFailed)?,
        signature,
    })
}

fn parse_cose_sign_tag98<'a>(
    encoded: &'a [u8],
    expected_profile: &str,
) -> Result<ParsedCoseTag98<'a>> {
    ensure(
        encoded.len() >= 4
            && encoded.len() <= MAX_EMAIL_COSE_BYTES
            && encoded[0] == 0xd8
            && encoded[1] == 0x62,
        Error::UnsupportedProtocol,
    )?;
    // Typed CBOR decoding skips wrapper tags. Check the exact envelope while
    // keeping the protected headers and payload as the original byte strings.
    let CoseTag98Wire(outer_protected, unprotected, payload, sig_slots) =
        decode_canonical(&encoded[2..])?;
    let Value::Map(unprotected) = unprotected else {
        return Err(Error::IntegrityFailed);
    };
    ensure(unprotected.is_empty(), Error::UnsupportedProtocol)?;
    ensure(
        sig_slots.len() == 1 || sig_slots.len() == 2,
        Error::IntegrityFailed,
    )?;

    let headers: Value = cbor2::from_slice(outer_protected).map_err(|_| Error::IntegrityFailed)?;
    let Value::Map(entries) = headers else {
        return Err(Error::IntegrityFailed);
    };
    ensure(entries.len() == 4, Error::UnsupportedProtocol)?;

    let mut has_crit = false;
    let mut has_cty = false;
    let mut has_profile = false;
    let mut issuer: Option<String> = None;

    for (k, v) in entries {
        match cbor_int(&k)? {
            2 => {
                let Value::Array(arr) = v else {
                    return Err(Error::UnsupportedProtocol);
                };
                let nums: Vec<i64> = arr.iter().map(cbor_int).collect::<Result<_>>()?;
                ensure(
                    nums.len() == 2 && nums.contains(&15) && nums.contains(&16),
                    Error::UnsupportedProtocol,
                )?;
                has_crit = true;
            }
            3 => {
                ensure(
                    matches!(&v, Value::Text(s) if s == "application/cbor"),
                    Error::UnsupportedProtocol,
                )?;
                has_cty = true;
            }
            15 => {
                let Value::Map(claims) = v else {
                    return Err(Error::UnsupportedProtocol);
                };
                ensure(claims.len() == 1, Error::UnsupportedProtocol)?;
                let (ck, cv) = &claims[0];
                ensure(cbor_int(ck)? == 1, Error::UnsupportedProtocol)?;
                let Value::Text(iss) = cv else {
                    return Err(Error::UnsupportedProtocol);
                };
                issuer = Some(iss.clone());
            }
            16 => {
                ensure(
                    matches!(&v, Value::Text(s) if s == expected_profile),
                    Error::UnsupportedProtocol,
                )?;
                has_profile = true;
            }
            _ => return Err(Error::UnsupportedProtocol),
        }
    }

    ensure(
        has_crit && has_cty && has_profile,
        Error::UnsupportedProtocol,
    )?;
    let issuer = issuer.ok_or(Error::UnsupportedProtocol)?;
    let slots = sig_slots
        .into_iter()
        .map(parse_cose_slot)
        .collect::<Result<Vec<_>>>()?;

    Ok(ParsedCoseTag98 {
        outer_protected,
        issuer,
        payload,
        slots,
    })
}

/// Sign an [`EmailKeyDescriptorPayload`] using a `root_administrator` device's Ed25519 + optional ML-DSA-65 key.
///
/// # Errors
/// Returns validation errors or `Error::IntegrityFailed` if signing fails.
pub fn sign_email_key_descriptor(
    issuer: &str,
    device_id: &Hash,
    payload: &EmailKeyDescriptorPayload,
    ed25519_signing_key: &SigningKey,
    mldsa65_seed: Option<&[u8; MLDSA65_SEED_LEN]>,
) -> Result<Vec<u8>> {
    let payload_bytes = encode_email_key_descriptor_payload(payload)?;
    build_cose_sign_tag98(
        issuer,
        EMAIL_KEY_DESCRIPTOR_PROFILE,
        EMAIL_KEY_DESCRIPTOR_AAD,
        device_id,
        &payload_bytes,
        ed25519_signing_key,
        mldsa65_seed,
    )
}

/// Verify a Tag 98 `COSE_Sign` `EmailKeyDescriptor` against certified account snapshots and device commitments.
///
/// Enforces EMAIL-D05 invariants:
/// - `security.vault_write_state == VaultWriteState::Ready`
/// - Signer is an active `root_administrator` (`Administrator` + `RootManage` + `VaultUnlock`)
/// - `bound_root_generation == security.content_root_generation` (**deliberately ignores `security_epoch`**)
/// - Anti-stripping: refuses single-signature Ed25519 when the signer has a certified PQ `sig_digest`
/// - Computes `pq_effective` from `created_root_generation >= pq.pq_since_generation`
///
/// # Errors
/// Returns `Error::RekeyRequired`, `Error::AuthRequired`, `Error::Forbidden`,
/// `Error::UnsupportedProtocol`, or `Error::IntegrityFailed`.
pub fn verify_email_key_descriptor(
    cose_bytes: &[u8],
    security: &SecuritySnapshot,
    devices: &BTreeMap<Hash, Device>,
    pq: Option<&PqSnapshot>,
    pq_commitments: Option<&BTreeMap<Hash, DevicePqCommitment>>,
    pq_sig_pub: Option<&[u8]>,
) -> Result<VerifiedEmailKeyDescriptor> {
    ensure(
        security.vault_write_state == VaultWriteState::Ready,
        Error::RekeyRequired,
    )?;

    let parsed = parse_cose_sign_tag98(cose_bytes, EMAIL_KEY_DESCRIPTOR_PROFILE)?;
    ensure(parsed.issuer == security.issuer, Error::AuthRequired)?;

    let descriptor = decode_email_key_descriptor_payload(parsed.payload)?;
    ensure(
        descriptor.account_id == security.account_id.to_string(),
        Error::AuthRequired,
    )?;
    // Deliberately check ONLY bound_root_generation == content_root_generation (NOT security_epoch!).
    ensure(
        descriptor.bound_root_generation == security.content_root_generation,
        Error::RekeyRequired,
    )?;

    let classical = &parsed.slots[0];
    ensure(
        classical.alg == -19 && classical.signature.len() == 64,
        Error::UnsupportedProtocol,
    )?;
    let device_id = classical.kid;
    let device = devices
        .get(&device_id)
        .filter(|d| d.revoked_at.is_none())
        .ok_or(Error::AuthRequired)?;
    ensure(
        device.input.role == ControllerRole::Administrator
            && device.input.capabilities.contains(&Capability::RootManage)
            && device.input.capabilities.contains(&Capability::VaultUnlock),
        Error::Forbidden,
    )?;

    let mut tbs = Vec::with_capacity(
        24 + parsed.outer_protected.len()
            + classical.protected_bytes.len()
            + EMAIL_KEY_DESCRIPTOR_AAD.len()
            + parsed.payload.len(),
    );
    cbor_sig_structure_into(
        parsed.outer_protected,
        classical.protected_bytes,
        EMAIL_KEY_DESCRIPTOR_AAD.as_bytes(),
        parsed.payload,
        &mut tbs,
    );
    verify(&device.input.signing_pub, &tbs, classical.signature)?;

    let commitment = pq_commitments.and_then(|map| map.get(&device_id));
    let requires_pq_sig = commitment.and_then(|c| c.sig_digest).is_some();
    let mut post_quantum_signed = false;

    if requires_pq_sig || parsed.slots.len() == 2 {
        ensure(parsed.slots.len() == 2, Error::IntegrityFailed)?;
        let pub_bytes = pq_sig_pub.ok_or(Error::IntegrityFailed)?;
        ensure(
            pub_bytes.len() == MLDSA65_PUBLIC_LEN,
            Error::IntegrityFailed,
        )?;
        if let Some(expected_digest) = commitment.and_then(|c| c.sig_digest) {
            let suite = commitment
                .and_then(|c| c.sig_suite.as_deref())
                .unwrap_or(MLDSA65_SUITE);
            ensure(suite == MLDSA65_SUITE, Error::UnsupportedProtocol)?;
            ensure(
                pq_sig_key_digest(suite, pub_bytes) == expected_digest,
                Error::IntegrityFailed,
            )?;
        }
        let pq_slot = &parsed.slots[1];
        ensure(
            pq_slot.alg == -49
                && pq_slot.kid == device_id
                && pq_slot.signature.len() == MLDSA65_SIGNATURE_LEN,
            Error::IntegrityFailed,
        )?;
        tbs.clear();
        cbor_sig_structure_into(
            parsed.outer_protected,
            pq_slot.protected_bytes,
            EMAIL_KEY_DESCRIPTOR_AAD.as_bytes(),
            parsed.payload,
            &mut tbs,
        );
        verify_mldsa65(pub_bytes, &tbs, pq_slot.signature)?;
        post_quantum_signed = requires_pq_sig;
    }

    let pq_effective = pq
        .and_then(|p| p.pq_since_generation)
        .is_some_and(|since| descriptor.created_root_generation >= since);

    Ok(VerifiedEmailKeyDescriptor {
        payload: descriptor,
        issuer: parsed.issuer,
        device_id,
        post_quantum_signed,
        pq_effective,
        cose_digest: digest(
            "dmsg/email-key-descriptor-digest/1",
            &Bytes::new(cose_bytes),
        ),
    })
}

/// Sign a [`DomainRoutingManifestPayload`] using the domain owner's `root_administrator` device.
///
/// # Errors
/// Returns validation errors or `Error::IntegrityFailed` if signing fails.
pub fn sign_domain_routing_manifest(
    issuer: &str,
    device_id: &Hash,
    payload: &DomainRoutingManifestPayload,
    ed25519_signing_key: &SigningKey,
    mldsa65_seed: Option<&[u8; MLDSA65_SEED_LEN]>,
) -> Result<Vec<u8>> {
    let payload_bytes = encode_domain_routing_manifest_payload(payload)?;
    let signed = build_cose_sign_tag98(
        issuer,
        EMAIL_DOMAIN_MANIFEST_PROFILE,
        EMAIL_DOMAIN_MANIFEST_AAD,
        device_id,
        &payload_bytes,
        ed25519_signing_key,
        mldsa65_seed,
    )?;
    ensure(
        signed.len() <= MAX_EMAIL_DOMAIN_MANIFEST_BYTES,
        Error::QuotaExceeded,
    )?;
    Ok(signed)
}

/// Verify a Tag 98 `COSE_Sign` [`DomainRoutingManifestPayload`] against the domain owner's
/// certified `SecuritySnapshot` and device commitments.
///
/// Enforces:
/// - Signer is an active `root_administrator` (`Administrator` + `RootManage` + `VaultUnlock`)
/// - Anti-stripping: refuses single-signature Ed25519 when the signer has a certified PQ `sig_digest`
/// - Deliberately does NOT require `vault_write_state == Ready` so adding another device does not
///   interrupt inbound company mail while the signing admin device remains active.
///
/// # Errors
/// Returns `Error::AuthRequired`, `Error::Forbidden`, `Error::UnsupportedProtocol`, or `Error::IntegrityFailed`.
pub fn verify_domain_routing_manifest(
    cose_bytes: &[u8],
    security: &SecuritySnapshot,
    devices: &BTreeMap<Hash, Device>,
    pq_commitments: Option<&BTreeMap<Hash, DevicePqCommitment>>,
    pq_sig_pub: Option<&[u8]>,
) -> Result<VerifiedDomainRoutingManifest> {
    let parsed = parse_cose_sign_tag98(cose_bytes, EMAIL_DOMAIN_MANIFEST_PROFILE)?;
    ensure(parsed.issuer == security.issuer, Error::AuthRequired)?;

    let manifest = decode_domain_routing_manifest_payload(parsed.payload)?;
    ensure(
        manifest.owner_account == security.account_id.to_string(),
        Error::AuthRequired,
    )?;

    let classical = &parsed.slots[0];
    ensure(
        classical.alg == -19 && classical.signature.len() == 64,
        Error::UnsupportedProtocol,
    )?;
    let device_id = classical.kid;
    let device = devices
        .get(&device_id)
        .filter(|d| d.revoked_at.is_none())
        .ok_or(Error::AuthRequired)?;
    ensure(
        device.input.role == ControllerRole::Administrator
            && device.input.capabilities.contains(&Capability::RootManage)
            && device.input.capabilities.contains(&Capability::VaultUnlock),
        Error::Forbidden,
    )?;

    let mut tbs = Vec::with_capacity(
        24 + parsed.outer_protected.len()
            + classical.protected_bytes.len()
            + EMAIL_DOMAIN_MANIFEST_AAD.len()
            + parsed.payload.len(),
    );
    cbor_sig_structure_into(
        parsed.outer_protected,
        classical.protected_bytes,
        EMAIL_DOMAIN_MANIFEST_AAD.as_bytes(),
        parsed.payload,
        &mut tbs,
    );
    verify(&device.input.signing_pub, &tbs, classical.signature)?;

    let commitment = pq_commitments.and_then(|map| map.get(&device_id));
    let requires_pq_sig = commitment.and_then(|c| c.sig_digest).is_some();
    let mut post_quantum_signed = false;

    if requires_pq_sig || parsed.slots.len() == 2 {
        ensure(parsed.slots.len() == 2, Error::IntegrityFailed)?;
        let pub_bytes = pq_sig_pub.ok_or(Error::IntegrityFailed)?;
        ensure(
            pub_bytes.len() == MLDSA65_PUBLIC_LEN,
            Error::IntegrityFailed,
        )?;
        if let Some(expected_digest) = commitment.and_then(|c| c.sig_digest) {
            let suite = commitment
                .and_then(|c| c.sig_suite.as_deref())
                .unwrap_or(MLDSA65_SUITE);
            ensure(suite == MLDSA65_SUITE, Error::UnsupportedProtocol)?;
            ensure(
                pq_sig_key_digest(suite, pub_bytes) == expected_digest,
                Error::IntegrityFailed,
            )?;
        }
        let pq_slot = &parsed.slots[1];
        ensure(
            pq_slot.alg == -49
                && pq_slot.kid == device_id
                && pq_slot.signature.len() == MLDSA65_SIGNATURE_LEN,
            Error::IntegrityFailed,
        )?;
        tbs.clear();
        cbor_sig_structure_into(
            parsed.outer_protected,
            pq_slot.protected_bytes,
            EMAIL_DOMAIN_MANIFEST_AAD.as_bytes(),
            parsed.payload,
            &mut tbs,
        );
        verify_mldsa65(pub_bytes, &tbs, pq_slot.signature)?;
        post_quantum_signed = requires_pq_sig;
    }

    Ok(VerifiedDomainRoutingManifest {
        payload: manifest,
        issuer: parsed.issuer,
        device_id,
        post_quantum_signed,
        cose_digest: digest(
            "dmsg/email-domain-manifest-digest/1",
            &Bytes::new(cose_bytes),
        ),
    })
}

/// Sign daily [`EmailSigClaims`] under `dmsg/email-sig/1` (Tag 98 `COSE_Sign`).
///
/// # Errors
/// Returns validation errors or `Error::IntegrityFailed` if signing fails.
pub fn sign_email_sig(
    issuer: &str,
    claims: &EmailSigClaims,
    ed25519_signing_key: &SigningKey,
    mldsa65_seed: Option<&[u8; MLDSA65_SEED_LEN]>,
) -> Result<Vec<u8>> {
    let payload_bytes = encode_email_sig_claims(claims)?;
    build_cose_sign_tag98(
        issuer,
        EMAIL_SIG_PROFILE,
        EMAIL_SIG_AAD,
        &claims.sender_device_id,
        &payload_bytes,
        ed25519_signing_key,
        mldsa65_seed,
    )
}

/// Verify a daily `dmsg/email-sig/1` Tag 98 `COSE_Sign` against the sender's certified snapshot & devices.
///
/// Requires an active device with `Capability::ContentSign` and enforces ML-DSA-65 anti-stripping.
///
/// # Errors
/// Returns `Error::AuthRequired`, `Error::UnsupportedProtocol`, or `Error::IntegrityFailed`.
pub fn verify_email_sig(
    cose_bytes: &[u8],
    security: &SecuritySnapshot,
    devices: &BTreeMap<Hash, Device>,
    pq_commitments: Option<&BTreeMap<Hash, DevicePqCommitment>>,
    pq_sig_pub: Option<&[u8]>,
) -> Result<VerifiedEmailSig> {
    let parsed = parse_cose_sign_tag98(cose_bytes, EMAIL_SIG_PROFILE)?;
    ensure(parsed.issuer == security.issuer, Error::AuthRequired)?;

    let claims = decode_email_sig_claims(parsed.payload)?;
    ensure(
        claims.sender_account == security.account_id.to_string(),
        Error::IntegrityFailed,
    )?;

    let classical = &parsed.slots[0];
    ensure(
        classical.alg == -19
            && classical.signature.len() == 64
            && classical.kid == claims.sender_device_id,
        Error::IntegrityFailed,
    )?;
    let device_id = claims.sender_device_id;
    let device = devices
        .get(&device_id)
        .filter(|d| {
            d.revoked_at.is_none() && d.input.capabilities.contains(&Capability::ContentSign)
        })
        .ok_or(Error::AuthRequired)?;

    let mut tbs = Vec::with_capacity(
        24 + parsed.outer_protected.len()
            + classical.protected_bytes.len()
            + EMAIL_SIG_AAD.len()
            + parsed.payload.len(),
    );
    cbor_sig_structure_into(
        parsed.outer_protected,
        classical.protected_bytes,
        EMAIL_SIG_AAD.as_bytes(),
        parsed.payload,
        &mut tbs,
    );
    verify(&device.input.signing_pub, &tbs, classical.signature)?;

    let commitment = pq_commitments.and_then(|map| map.get(&device_id));
    let requires_pq_sig = commitment.and_then(|c| c.sig_digest).is_some();
    let mut post_quantum_signed = false;

    if requires_pq_sig || parsed.slots.len() == 2 {
        ensure(parsed.slots.len() == 2, Error::IntegrityFailed)?;
        let pub_bytes = pq_sig_pub.ok_or(Error::IntegrityFailed)?;
        ensure(
            pub_bytes.len() == MLDSA65_PUBLIC_LEN,
            Error::IntegrityFailed,
        )?;
        if let Some(expected_digest) = commitment.and_then(|c| c.sig_digest) {
            let suite = commitment
                .and_then(|c| c.sig_suite.as_deref())
                .unwrap_or(MLDSA65_SUITE);
            ensure(suite == MLDSA65_SUITE, Error::UnsupportedProtocol)?;
            ensure(
                pq_sig_key_digest(suite, pub_bytes) == expected_digest,
                Error::IntegrityFailed,
            )?;
        }
        let pq_slot = &parsed.slots[1];
        ensure(
            pq_slot.alg == -49
                && pq_slot.kid == device_id
                && pq_slot.signature.len() == MLDSA65_SIGNATURE_LEN,
            Error::IntegrityFailed,
        )?;
        tbs.clear();
        cbor_sig_structure_into(
            parsed.outer_protected,
            pq_slot.protected_bytes,
            EMAIL_SIG_AAD.as_bytes(),
            parsed.payload,
            &mut tbs,
        );
        verify_mldsa65(pub_bytes, &tbs, pq_slot.signature)?;
        post_quantum_signed = requires_pq_sig;
    }

    Ok(VerifiedEmailSig {
        claims,
        issuer: parsed.issuer,
        device_id,
        post_quantum_signed,
    })
}

/// Deterministic HPKE `info` bytes binding `(recipient, email_id, email_key_gen)`.
///
/// Byte-for-byte compatible with `dmsg-core/src/protocol/email.ts::emailEnvelopeInfo`.
pub fn email_envelope_info(recipient: &str, email_id: &str, email_key_gen: u64) -> Vec<u8> {
    canonical(&("dmsg/email-envelope/1", recipient, email_id, email_key_gen))
}

/// 72-hour delivery deduplication key (`dmsg/email-dedup/1`).
///
/// Byte-for-byte compatible with `dmsg-core/src/protocol/email.ts::emailDedupKey`.
pub fn email_dedup_key(recipient: &str, scope: &str, sender: &str, content_digest: &str) -> Hash {
    digest(
        "dmsg/email-dedup/1",
        &(recipient, scope, sender, content_digest),
    )
}

/// Deterministic commitment over ordered attachment ciphertext SHA-256 digests (`dmsg/email-attachments/1`).
pub fn email_attachments_merkle_root(digests: &[Hash]) -> Hash {
    digest("dmsg/email-attachments/1", &digests)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use candid::Principal;

    fn sample_xwing_pub() -> Vec<u8> {
        let mut pub_bytes = vec![0u8; XWING_PUBLIC_LEN];
        for (i, b) in pub_bytes[..1152].iter_mut().enumerate() {
            // Keep every 12-bit coefficient strictly < 3329 (0x0d01).
            *b = match i % 3 {
                0 => (i % 251) as u8,
                1 => 0x12,
                _ => 0x05,
            };
        }
        for (i, b) in pub_bytes[1152..1216].iter_mut().enumerate() {
            *b = (i as u8).wrapping_add(1);
        }
        pub_bytes
    }

    fn fixture_security(
        account: AccountId,
        device_id: Hash,
        ed_pub: Hash,
        role: ControllerRole,
        capabilities: Vec<Capability>,
        generations: (u64, u64),
        pq_sig_pub: Option<&[u8]>,
    ) -> (
        SecuritySnapshot,
        BTreeMap<Hash, Device>,
        PqSnapshot,
        BTreeMap<Hash, DevicePqCommitment>,
    ) {
        let (security_epoch, content_root_generation) = generations;
        let home = Principal::from_slice(&[1, 1]);
        let device = Device {
            input: DeviceInput {
                device_id,
                signing_pub: ed_pub,
                hpke_pub: Hash::new([2u8; 32]),
                role,
                capabilities,
            },
            added_at: 1_700_000_000_000,
            added_by: None,
            revoked_at: None,
            next_sequence: 1,
        };
        let mut devices = BTreeMap::new();
        devices.insert(device_id, device);
        let security = SecuritySnapshot {
            issuer: format!("https://dmsg.local/{account}"),
            home_cose: home,
            schema: 5,
            account_id: account,
            home_user: home,
            account_version: 1,
            security_epoch,
            devices_root: Hash::new([0u8; 32]),
            recovery_delay_ms: DEFAULT_RECOVERY_DELAY_MS,
            recovery_enabled: Some(false),
            pending_recovery_digest: None,
            content_root_generation,
            content_root_digest: Some(Hash::new([3u8; 32])),
            vault_write_state: VaultWriteState::Ready,
            principal_updated_at: None,
        };
        let mut pq_commitments = BTreeMap::new();
        pq_commitments.insert(
            device_id,
            DevicePqCommitment {
                kem_suite: XWING_SUITE.into(),
                kem_digest: Hash::new([4u8; 32]),
                sig_suite: pq_sig_pub.map(|_| MLDSA65_SUITE.into()),
                sig_digest: pq_sig_pub.map(|p| pq_sig_key_digest(MLDSA65_SUITE, p)),
            },
        );
        let pq = PqSnapshot {
            schema: PQ_SNAPSHOT_SCHEMA,
            account_id: account,
            home_user: home,
            security_epoch,
            content_root_generation,
            pq_keys_root: Hash::new([5u8; 32]),
            pq_lock: false,
            pq_root_strict: true,
            pq_since_generation: Some(1),
            offline_recovery_digest: None,
            content_root_reset_generation: None,
        };
        (security, devices, pq, pq_commitments)
    }

    #[test]
    fn email_key_descriptor_hybrid_epoch_invariance_and_anti_stripping() {
        let account = AccountId([7u8; 12]);
        let device_id = Hash::new([0x11; 32]);
        let ed_key = SigningKey::from_bytes(&[0x22; 32]);
        let ed_pub = Hash::new(ed_key.verifying_key().to_bytes());
        let pq_seed = [0x33u8; 32];
        let pq_signer =
            cose2::ml_dsa::MlDsaSigner::from_seed(cose2::iana::AlgorithmML_DSA_65, &pq_seed, None)
                .unwrap();
        let pq_pub = pq_signer.public_key();
        let issuer = format!("https://dmsg.local/{account}");

        let payload = EmailKeyDescriptorPayload {
            v: 1,
            account_id: account.to_string(),
            email_key_gen: 1,
            created_root_generation: 1,
            bound_root_generation: 1,
            email_xwing_pub: ByteBuf::from(sample_xwing_pub()),
            pgp_cert_digest: None,
            grace_prev_gen: None,
            grace_until_ms: None,
            issued_at_ms: 1_800_000_000_000,
        };

        let hybrid_cose =
            sign_email_key_descriptor(&issuer, &device_id, &payload, &ed_key, Some(&pq_seed))
                .unwrap();

        // 1. Valid hybrid verification passes.
        let (sec, devices, pq, pq_commitments) = fixture_security(
            account,
            device_id,
            ed_pub,
            ControllerRole::Administrator,
            vec![
                Capability::RootManage,
                Capability::VaultUnlock,
                Capability::ContentSign,
            ],
            (1, 1),
            Some(&pq_pub),
        );
        let verified = verify_email_key_descriptor(
            &hybrid_cose,
            &sec,
            &devices,
            Some(&pq),
            Some(&pq_commitments),
            Some(&pq_pub),
        )
        .unwrap();
        assert!(verified.post_quantum_signed);
        assert!(verified.pq_effective);

        // 2. Pure security_epoch increment (e.g. login binding) keeps descriptor valid!
        let (sec_epoch_bumped, devices2, pq2, pq_c2) = fixture_security(
            account,
            device_id,
            ed_pub,
            ControllerRole::Administrator,
            vec![Capability::RootManage, Capability::VaultUnlock],
            (99, 1),
            Some(&pq_pub),
        );
        assert!(
            verify_email_key_descriptor(
                &hybrid_cose,
                &sec_epoch_bumped,
                &devices2,
                Some(&pq2),
                Some(&pq_c2),
                Some(&pq_pub),
            )
            .is_ok()
        );

        // 3. content_root_generation mismatch triggers RekeyRequired!
        let (sec_root_bumped, devices3, pq3, pq_c3) = fixture_security(
            account,
            device_id,
            ed_pub,
            ControllerRole::Administrator,
            vec![Capability::RootManage, Capability::VaultUnlock],
            (2, 2),
            Some(&pq_pub),
        );
        assert_eq!(
            verify_email_key_descriptor(
                &hybrid_cose,
                &sec_root_bumped,
                &devices3,
                Some(&pq3),
                Some(&pq_c3),
                Some(&pq_pub),
            ),
            Err(Error::RekeyRequired)
        );

        // 4. Anti-stripping: classical-only descriptor rejected when device has certified sig_digest!
        let classic_only =
            sign_email_key_descriptor(&issuer, &device_id, &payload, &ed_key, None).unwrap();
        assert_eq!(
            verify_email_key_descriptor(
                &classic_only,
                &sec,
                &devices,
                Some(&pq),
                Some(&pq_commitments),
                Some(&pq_pub),
            ),
            Err(Error::IntegrityFailed)
        );

        // 5. Non-root_administrator (missing RootManage) rejected with Forbidden!
        let (sec_non_admin, devices_non_admin, pq_na, pq_c_na) = fixture_security(
            account,
            device_id,
            ed_pub,
            ControllerRole::Member,
            vec![Capability::ContentSign, Capability::VaultUnlock],
            (1, 1),
            Some(&pq_pub),
        );
        assert_eq!(
            verify_email_key_descriptor(
                &hybrid_cose,
                &sec_non_admin,
                &devices_non_admin,
                Some(&pq_na),
                Some(&pq_c_na),
                Some(&pq_pub),
            ),
            Err(Error::Forbidden)
        );
    }

    #[test]
    fn email_sig_domain_isolation_and_anti_stripping() {
        let account = AccountId([9u8; 12]);
        let device_id = Hash::new([0x44; 32]);
        let ed_key = SigningKey::from_bytes(&[0x55; 32]);
        let ed_pub = Hash::new(ed_key.verifying_key().to_bytes());
        let pq_seed = [0x66u8; 32];
        let pq_signer =
            cose2::ml_dsa::MlDsaSigner::from_seed(cose2::iana::AlgorithmML_DSA_65, &pq_seed, None)
                .unwrap();
        let pq_pub = pq_signer.public_key();
        let issuer = format!("https://dmsg.local/{account}");

        let claims = EmailSigClaims {
            email_id: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
            sender_account: account.to_string(),
            sender_device_id: device_id,
            payload_canonical_sha256: Hash::new([0xaa; 32]),
            attachments_merkle_root: email_attachments_merkle_root(&[]),
            date_ms: 1_800_000_000_000,
        };
        let hybrid_sig = sign_email_sig(&issuer, &claims, &ed_key, Some(&pq_seed)).unwrap();
        let (sec, devices, _pq, pq_commitments) = fixture_security(
            account,
            device_id,
            ed_pub,
            ControllerRole::Member,
            vec![Capability::ContentSign],
            (1, 1),
            Some(&pq_pub),
        );
        let verify = |bytes: &[u8]| {
            verify_email_sig(bytes, &sec, &devices, Some(&pq_commitments), Some(&pq_pub))
        };
        let verified = verify(&hybrid_sig).unwrap();
        assert!(verified.post_quantum_signed);
        assert_eq!(verified.claims, claims);

        // An extra tag on the COSE array or its protected bstr changes the
        // envelope without changing either signature's input.
        for offset in [2, 3] {
            let mut tagged = hybrid_sig.clone();
            tagged.insert(offset, 0xc0);
            assert_eq!(verify(&tagged), Err(Error::IntegrityFailed));
        }
        let mut trailing = hybrid_sig.clone();
        trailing.push(0xf6);
        assert_eq!(verify(&trailing), Err(Error::IntegrityFailed));

        let uncommitted = verify_email_sig(
            &hybrid_sig,
            &sec,
            &devices,
            Some(&BTreeMap::new()),
            Some(&pq_pub),
        )
        .unwrap();
        assert!(!uncommitted.post_quantum_signed);

        // Domain isolation: email_sig cannot be parsed as EmailKeyDescriptor!
        assert_eq!(
            verify_email_key_descriptor(
                &hybrid_sig,
                &sec,
                &devices,
                None,
                Some(&pq_commitments),
                Some(&pq_pub),
            ),
            Err(Error::UnsupportedProtocol)
        );

        // Anti-stripping: classical-only email_sig rejected when sig_digest exists.
        let classic_sig = sign_email_sig(&issuer, &claims, &ed_key, None).unwrap();
        assert_eq!(verify(&classic_sig), Err(Error::IntegrityFailed));
    }

    #[test]
    fn pqc_email_v1_vector_matches_deterministic_fixture() {
        let account = AccountId([7u8; 12]);
        let account_str = account.to_string();
        let issuer = format!("https://dmsg.local/{account_str}");
        let device_id = Hash::new([0x11; 32]);
        let ed_key = SigningKey::from_bytes(&[0x22; 32]);
        let ed_pub = Hash::new(ed_key.verifying_key().to_bytes());
        let pq_seed = [0x33u8; 32];
        let pq_signer =
            cose2::ml_dsa::MlDsaSigner::from_seed(cose2::iana::AlgorithmML_DSA_65, &pq_seed, None)
                .unwrap();
        let pq_pub = pq_signer.public_key();
        let xwing_pub = sample_xwing_pub();

        let descriptor_payload = EmailKeyDescriptorPayload {
            v: 1,
            account_id: account_str.clone(),
            email_key_gen: 1,
            created_root_generation: 1,
            bound_root_generation: 1,
            email_xwing_pub: ByteBuf::from(xwing_pub.clone()),
            pgp_cert_digest: None,
            grace_prev_gen: None,
            grace_until_ms: None,
            issued_at_ms: 1_800_000_000_000,
        };
        let descriptor_payload_cbor =
            encode_email_key_descriptor_payload(&descriptor_payload).unwrap();
        let descriptor_cose_hybrid = sign_email_key_descriptor(
            &issuer,
            &device_id,
            &descriptor_payload,
            &ed_key,
            Some(&pq_seed),
        )
        .unwrap();
        let descriptor_cose_classic =
            sign_email_key_descriptor(&issuer, &device_id, &descriptor_payload, &ed_key, None)
                .unwrap();
        let descriptor_digest = digest(
            "dmsg/email-key-descriptor-digest/1",
            &Bytes::new(&descriptor_cose_hybrid),
        );

        let email_id =
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string();
        let sig_claims = EmailSigClaims {
            email_id: email_id.clone(),
            sender_account: account_str.clone(),
            sender_device_id: device_id,
            payload_canonical_sha256: Hash::new([0xaa; 32]),
            attachments_merkle_root: email_attachments_merkle_root(&[Hash::new([0xbb; 32])]),
            date_ms: 1_800_000_001_000,
        };
        let email_sig_cose_hybrid =
            sign_email_sig(&issuer, &sig_claims, &ed_key, Some(&pq_seed)).unwrap();
        let email_sig_cose_classic = sign_email_sig(&issuer, &sig_claims, &ed_key, None).unwrap();

        let env_info = email_envelope_info(&account_str, &email_id, 1);
        let dedup = email_dedup_key(
            &account_str,
            "dmsg_internal",
            &account_str,
            "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef",
        );

        let member_account = AccountId([9u8; 12]).to_string();
        let manifest_domain = "acme.example";
        let manifest_binding = byod_domain_binding(manifest_domain, &account_str, "claim-token-v1");
        let mut manifest_routes = BTreeMap::new();
        manifest_routes.insert("alice".into(), member_account.clone());
        manifest_routes.insert("ceo".into(), account_str.clone());
        let manifest_payload = DomainRoutingManifestPayload {
            v: 1,
            domain: manifest_domain.into(),
            owner_account: account_str.clone(),
            domain_binding: ByteBuf::from(manifest_binding.to_vec()),
            manifest_version: 1,
            routes: manifest_routes,
            catch_all_target: Some(account_str.clone()),
            postmaster_target: None,
            issued_at_ms: 1_800_000_002_000,
        };
        let manifest_payload_cbor =
            encode_domain_routing_manifest_payload(&manifest_payload).unwrap();
        let manifest_cose_hybrid = sign_domain_routing_manifest(
            &issuer,
            &device_id,
            &manifest_payload,
            &ed_key,
            Some(&pq_seed),
        )
        .unwrap();
        let manifest_cose_classic =
            sign_domain_routing_manifest(&issuer, &device_id, &manifest_payload, &ed_key, None)
                .unwrap();
        let manifest_digest = digest(
            "dmsg/email-domain-manifest-digest/1",
            &Bytes::new(&manifest_cose_hybrid),
        );

        let generated = serde_json::json!({
            "schema": "pqc-email-v1",
            "account_id": account_str,
            "issuer": issuer,
            "device_id_hex": hex::encode(device_id.as_slice()),
            "ed25519_pub_hex": hex::encode(ed_pub.as_slice()),
            "mldsa65_pub_b64": URL_SAFE_NO_PAD.encode(&pq_pub),
            "mldsa65_sig_digest_hex": hex::encode(pq_sig_key_digest(MLDSA65_SUITE, &pq_pub).as_slice()),
            "email_xwing_pub_b64": URL_SAFE_NO_PAD.encode(&xwing_pub),
            "descriptor_payload_cbor_hex": hex::encode(&descriptor_payload_cbor),
            "descriptor_cose_hybrid_b64": URL_SAFE_NO_PAD.encode(&descriptor_cose_hybrid),
            "descriptor_cose_classic_b64": URL_SAFE_NO_PAD.encode(&descriptor_cose_classic),
            "descriptor_cose_digest_hex": hex::encode(descriptor_digest.as_slice()),
            "email_id": email_id,
            "email_sig_payload_sha256_hex": hex::encode([0xaa; 32]),
            "email_sig_attachments_root_hex": hex::encode(sig_claims.attachments_merkle_root.as_slice()),
            "email_sig_date_ms": sig_claims.date_ms,
            "email_sig_cose_hybrid_b64": URL_SAFE_NO_PAD.encode(&email_sig_cose_hybrid),
            "email_sig_cose_classic_b64": URL_SAFE_NO_PAD.encode(&email_sig_cose_classic),
            "email_envelope_info_hex": hex::encode(&env_info),
            "email_dedup_key_hex": hex::encode(dedup.as_slice()),
            "domain_manifest_domain": manifest_domain,
            "domain_manifest_member_account": member_account,
            "domain_manifest_binding_hex": hex::encode(manifest_binding),
            "domain_manifest_payload_cbor_hex": hex::encode(&manifest_payload_cbor),
            "domain_manifest_cose_hybrid_b64": URL_SAFE_NO_PAD.encode(&manifest_cose_hybrid),
            "domain_manifest_cose_classic_b64": URL_SAFE_NO_PAD.encode(&manifest_cose_classic),
            "domain_manifest_cose_digest_hex": hex::encode(manifest_digest.as_slice()),
        });

        let vector_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/vectors/client/pqc-email-v1.json");
        if std::env::var("UPDATE_VECTORS").is_ok() || !vector_path.exists() {
            std::fs::write(
                &vector_path,
                serde_json::to_string_pretty(&generated).unwrap() + "\n",
            )
            .unwrap();
        }
        let committed: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&vector_path).unwrap()).unwrap();
        assert_eq!(committed, generated);
    }

    #[test]
    fn domain_routing_manifest_enforces_root_admin_antistripping_and_routes() {
        let owner = AccountId([1u8; 12]);
        let alice = AccountId([2u8; 12]);
        let bob = AccountId([3u8; 12]);
        let device_id = Hash::new([0x44; 32]);
        let ed_key = SigningKey::from_bytes(&[0x55; 32]);
        let ed_pub = Hash::new(ed_key.verifying_key().to_bytes());
        let pq_seed = [0x66u8; 32];
        let pq_signer =
            cose2::ml_dsa::MlDsaSigner::from_seed(cose2::iana::AlgorithmML_DSA_65, &pq_seed, None)
                .unwrap();
        let pq_pub = pq_signer.public_key();
        let (mut sec, devices, _pq, pq_commitments) = fixture_security(
            owner,
            device_id,
            ed_pub,
            ControllerRole::Administrator,
            vec![
                Capability::RootManage,
                Capability::VaultUnlock,
                Capability::ContentSign,
            ],
            (1, 2),
            Some(&pq_pub),
        );
        // Deliberately verify manifest remains valid even during RekeyRequired while admin device is active.
        sec.vault_write_state = VaultWriteState::RekeyRequired;
        let issuer = sec.issuer.clone();
        let binding = byod_domain_binding("acme.example", &owner.to_string(), "tok-1");
        let mut routes = BTreeMap::new();
        routes.insert("alice".into(), alice.to_string());
        routes.insert("ceo".into(), owner.to_string());
        let payload = DomainRoutingManifestPayload {
            v: 1,
            domain: "acme.example".into(),
            owner_account: owner.to_string(),
            domain_binding: ByteBuf::from(binding.to_vec()),
            manifest_version: 1,
            routes,
            catch_all_target: Some(bob.to_string()),
            postmaster_target: None,
            issued_at_ms: 1_800_000_000_000,
        };
        let hybrid =
            sign_domain_routing_manifest(&issuer, &device_id, &payload, &ed_key, Some(&pq_seed))
                .unwrap();
        let verified = verify_domain_routing_manifest(
            &hybrid,
            &sec,
            &devices,
            Some(&pq_commitments),
            Some(&pq_pub),
        )
        .unwrap();
        assert!(verified.post_quantum_signed);
        assert_eq!(
            resolve_manifest_route(&verified.payload, "alice"),
            Some(alice.to_string().as_str())
        );
        assert_eq!(
            resolve_manifest_route(&verified.payload, "postmaster"),
            Some(owner.to_string().as_str())
        );
        assert_eq!(
            resolve_manifest_route(&verified.payload, "unknown"),
            Some(bob.to_string().as_str())
        );

        // Domain isolation: manifest cannot be accepted as EmailKeyDescriptor.
        assert_eq!(
            verify_email_key_descriptor(
                &hybrid,
                &SecuritySnapshot {
                    vault_write_state: VaultWriteState::Ready,
                    ..sec.clone()
                },
                &devices,
                None,
                Some(&pq_commitments),
                Some(&pq_pub),
            ),
            Err(Error::UnsupportedProtocol)
        );

        // Anti-stripping: classical-only manifest rejected when sig_digest exists.
        let classic =
            sign_domain_routing_manifest(&issuer, &device_id, &payload, &ed_key, None).unwrap();
        assert_eq!(
            verify_domain_routing_manifest(
                &classic,
                &sec,
                &devices,
                Some(&pq_commitments),
                Some(&pq_pub),
            ),
            Err(Error::IntegrityFailed)
        );

        // Prefix containing '+' is rejected.
        let mut bad = payload.clone();
        bad.routes.insert("alice+tag".into(), alice.to_string());
        assert_eq!(
            validate_domain_routing_manifest_payload(&bad),
            Err(Error::IntegrityFailed)
        );
    }
}
