//! `PQMail/1` (Draft v0.5) client integration for `dmsg_client`:
//! - Synced account-level composite `MLDSA65-Ed25519-SHA512` (`-65550`) signing
//!   keys and `SelfBundleRecord` rollover state across `VaultUnlock` devices.
//! - Exporting signed `PQMailKeyBundle` with automatic `rollover_chain` (`-65541`)
//!   and retired-key retention for RFC 9921 LTV verification.
//! - Per-address Profile 0 `PQMail-Key` header policy (normal addresses enabled
//!   by default; privacy aliases opt-in).
//! - Local LDK-sealed TOFU/verified `PQMailKeyBundle` pin store with rollback,
//!   rollover, anti-downgrade enforcement, and explicit user pin reset.
//! - Mixed-recipient delivery grouping with plaintext and expired-key confirmation.
//! - Dual-format (`PQMail/1` + legacy `dmsg-email/1`) opening, isolated single-
//!   recipient Bcc sealing, chunked AEAD attachments, and `PQMail-AI/1`
//!   structured-part separation.

use super::{
    ComposeEmailInput, EMAIL_KEY_KIND, EmailAiAttribution, EmailAttachment, EmailKeyEntry,
    EmailKeyRecord, EmailSecurityTier, EmailStructuredPart,
    operations::{extract_dmsg_handle_candidate, is_external_email_address},
};
use crate::client::Client;
use crate::codec::{MAX_RECORD, b64, canonical, decode, sha256, unb64};
use crate::crypto::derive;
use crate::now_ms;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use dmsg_protocol::email::MAX_EMAIL_NATIVE_BYTES;
use dmsg_types::{Error, Result, ensure, ensure_valid};
use pqmail_core::{
    ai::SubjectKind,
    akp::{AeadAlg, AkpPublicKey},
    bundle::{
        BundlePin, BundleVerifyOptions, DirectoryProofStatus, KeyBundlePayload, RolloverLink,
        SigningKeyEntry, VerifiedKeyBundle, check_bundle_update, sign_key_bundle,
        verify_key_bundle,
    },
    crypto::EncryptionPrivateKey,
    discovery::{DkimSummary, DnsPqmailPolicy, Profile0Context, allow_profile0_header},
    envelope::{
        BlobSource, ContentDisposition, EncryptedBlobRef, MailPart, MailboxAddr,
        ManifestVerifyOptions, PQMailManifest, PartData, RecipientTarget, SignManifestOptions,
        open_envelope, seal_envelope,
    },
    identity::{MailboxIdentity, normalize_smtp, parse_wire_mailto},
    sign::SigningPrivateKey,
    smtp::{
        BuildPqmailMime, MimeBlobPart, ParsedPqmailMime, build_pqmail_mime, extract_addr_spec,
        format_pqmail_key_header, format_rfc5322_utc, parse_pqmail_key_header, parse_pqmail_mime,
    },
    stream::{MIN_CHUNK_SIZE, open_blob, seal_blob},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use zeroize::Zeroizing;

/// Inline attachment ceiling before using chunked AEAD encrypted blobs (`64 KiB`).
pub const PQMAIL_INLINE_PART_LIMIT: usize = 64 * 1024;

/// Default `PQMailKeyBundle` validity period (`90 days` in seconds).
pub const PQMAIL_DEFAULT_BUNDLE_TTL_SECS: i64 = 90 * 86_400;

/// Synced vault content kind for per-address `PQMail/1` self-bundle state.
pub const PQMAIL_SELF_BUNDLE_KIND: &str = "pqmail_bundle";

const MAX_RETIRED_SIGNING_KEYS: usize = 2;
const PQMAIL_PENDING_HEADER_PREFIX: &str = "pqmail-pending-header:";
const PQMAIL_PIN_PREFIX: &str = "pqmail-pin:";
const PQMAIL_SELF_BUNDLE_PREFIX: &str = "pqmail-self-bundle:";

/// Exported `PQMailKeyBundle` ready for `.well-known/pqmail/keys/<hash>`,
/// `PQMail-Key` header publication, or ICP proof attachment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportedPqmailKeyBundle {
    /// Canonical `mailto:` address.
    pub address: String,
    /// Relative `.well-known/pqmail/keys/<local_hash>` path.
    pub well_known_path: String,
    /// Bundle version (`>= 1`).
    pub bundle_version: u64,
    /// Signed expiration time in Unix seconds.
    pub expires_at: i64,
    /// Hex-encoded 32-byte `kid` of the bundle signing key.
    pub signer_kid_hex: String,
    /// Hex-encoded 32-byte `kid` of the primary X-Wing encryption key.
    pub encryption_kid_hex: String,
    /// Hex-encoded `SHA-256(payload_bytes)`.
    pub payload_sha256_hex: String,
    /// Standard base64-encoded Tag 18 `COSE_Sign1` `PQMailKeyBundle`.
    pub bundle_cose_b64: String,
    /// Ready-to-emit `PQMail-Key` SMTP header value (`v=1; bundle=...`).
    pub pqmail_key_header: String,
}

impl ExportedPqmailKeyBundle {
    /// Keep the newest contiguous rollover links within the relay's unfolded header budget.
    /// A recipient one rotation behind always gets the endorsement of the new signing key.
    pub(super) fn outbound_header(self) -> Result<String> {
        const LIMIT: usize = 48 * 1024;
        if self.pqmail_key_header.len() <= LIMIT {
            return Ok(self.pqmail_key_header);
        }
        use pqmail_core::cbor::{CborValue, decode_deterministic, encode_deterministic};
        let bytes = BASE64_STD
            .decode(self.bundle_cose_b64)
            .map_err(|_| Error::IntegrityFailed)?;
        let mut cose = decode_deterministic(&bytes).map_err(|_| Error::IntegrityFailed)?;
        loop {
            let CborValue::Tag(18, body) = &mut cose else {
                return Err(Error::IntegrityFailed);
            };
            let CborValue::Array(fields) = body.as_mut() else {
                return Err(Error::IntegrityFailed);
            };
            let Some(CborValue::Map(headers)) = fields.get_mut(1) else {
                return Err(Error::IntegrityFailed);
            };
            let label = CborValue::from_i64(pqmail_core::HEADER_ROLLOVER_CHAIN);
            if headers.iter().any(|(key, _)| key != &label) {
                headers.retain(|(key, _)| key == &label);
            } else {
                let Some((_, CborValue::Array(links))) = headers.first_mut() else {
                    return Err(super::too_large());
                };
                ensure(links.len() > 1, super::too_large())?;
                links.remove(0);
            }
            let header = format_pqmail_key_header(
                &encode_deterministic(&cose).map_err(|_| Error::IntegrityFailed)?,
            );
            if header.len() <= LIMIT {
                return Ok(header);
            }
        }
    }
}

/// Locally persisted pin for an external or internal `PQMail/1` peer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PqmailPinRecord {
    /// Verified bundle pin (`address`, `version`, `payload_sha256`, `signing_keys`, `verified`).
    pub pin: BundlePin,
    /// Raw Tag 18 `COSE_Sign1` `PQMailKeyBundle` bytes (standard base64).
    pub bundle_cose_b64: String,
    /// True if authenticated by a configured trust proof (`pqmail_e2ee_verified`);
    /// false if Profile 0/A TOFU (`pqmail_e2ee_tofu`).
    pub verified: bool,
    /// Unix timestamp in seconds when this pin was last updated.
    pub updated_at_secs: i64,
}

/// Synced self-bundle metadata used across devices to avoid version collisions
/// and generate `rollover_chain` links on rotation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct SelfBundleRecord {
    address: String,
    bundle_version: u64,
    payload_sha256: [u8; 32],
    signer_kid: [u8; 32],
    rollover_history: Vec<RolloverLink>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    directory_confirmed: bool,
    #[serde(default)]
    wire_b64: Option<String>,
    #[serde(default)]
    issued_at: i64,
    #[serde(default)]
    expires_at: i64,
}

/// Candidate `PQMailKeyBundle` paired with an uncommitted [`SelfBundleRecord`].
/// Directory publishers hold off committing `pending_record` until the directory accepts
/// the bundle, preventing rejected race candidates from polluting local or synced state.
pub(super) struct PreparedPqmailBundle {
    pub(super) exported: ExportedPqmailKeyBundle,
    pending_record: Option<(MailboxIdentity, SelfBundleRecord)>,
}

impl PreparedPqmailBundle {
    pub(super) fn is_reused(&self) -> bool {
        self.pending_record.is_none()
    }
}

/// Recipient security-delivery grouping produced before sending a mixed email.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecipientDeliveryPlan {
    /// Binds approval to the session's account, addresses, recipient roles, routes and pinned bundles.
    pub delivery_plan_id: String,
    /// Recipients reachable via `PQMail/1` with verified directory proof (`pqmail_e2ee_verified`).
    pub pqmail_verified: Vec<String>,
    /// Recipients reachable via `PQMail/1` TOFU (`pqmail_e2ee_tofu`).
    pub pqmail_tofu: Vec<String>,
    /// Internal dMsg recipients using legacy `dmsg-email/1` E2EE.
    pub dmsg_legacy: Vec<String>,
    /// External SMTP recipients with no known E2EE key (transport TLS/plaintext only).
    pub plaintext_smtp: Vec<String>,
    /// Pinned `PQMail/1` recipients whose cached bundle expired and could not be refreshed
    /// from a directory (e.g. Profile 0 contacts). Never silently downgraded.
    #[serde(default)]
    pub expired_pqmail: Vec<String>,
    /// Pinned `PQMail/1` recipients whose directory returned a conflicting or rolled-back
    /// key bundle (suspected tampering). Blocked from one-click send downgrade.
    #[serde(default)]
    pub conflicted_pqmail: Vec<String>,
    /// True when E2EE recipients and plaintext SMTP recipients are mixed in the same draft
    /// and explicit sender confirmation is required before downgrading the plaintext group.
    pub requires_plaintext_confirmation: bool,
    /// True when the sender address will attach a Profile 0 `PQMail-Key` header on outbound SMTP.
    pub attaches_pqmail_key_header: bool,
}

/// One sealed `PQMail/1` copy (either the shared To/Cc envelope or one isolated Bcc envelope).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SealedPqmailCopy {
    /// Signed Message-ID shared by visible and isolated copies.
    pub message_id: String,
    /// Intended recipients for this copy (`len == 1` for isolated Bcc).
    pub recipients: Vec<String>,
    /// True when this copy is an isolated single-recipient Bcc envelope.
    pub is_bcc: bool,
    /// Envelope 16-byte `msg_id`.
    pub msg_id: [u8; 16],
    /// Raw `PQMailEnvelope` CBOR bytes.
    pub envelope_bytes: Vec<u8>,
    /// Sibling encrypted chunked blobs (`Content-ID` + ciphertext) for RFC 2387 MIME.
    pub sibling_blobs: Vec<MimeBlobPart>,
    /// Complete RFC 1847 / RFC 2387 `.eml` message ready for SMTP submission.
    pub raw_eml: String,
}

/// Decrypted and verified `PQMail/1` message mapped into `dmsg_client` structures.
#[derive(Clone, Debug)]
pub struct OpenedPqmailMessage {
    /// Resolved security tier (`PqmailE2eeVerified` or `PqmailE2eeTofu`).
    pub security_tier: EmailSecurityTier,
    /// Sender display / canonical address.
    pub from: String,
    /// Primary recipients.
    pub to: Vec<String>,
    /// CC recipients.
    pub cc: Vec<String>,
    /// True when opened as an isolated single-recipient Bcc copy.
    pub is_bcc_copy: bool,
    /// Subject line.
    pub subject: String,
    /// Author timestamp in Unix ms.
    pub date_ms: u64,
    /// Plain-text body.
    pub text: String,
    /// Optional raw HTML body.
    pub html: Option<String>,
    /// Optional `In-Reply-To`.
    pub in_reply_to: Option<String>,
    /// Signed RFC 5322 `Message-ID`.
    pub message_id: String,
    /// Signed `References`.
    pub references: Vec<String>,
    /// Signed `Reply-To` addresses.
    pub reply_to: Vec<String>,
    /// The `Content-ID` of each attachment, empty for one without.
    pub content_ids: Vec<String>,
    /// Decrypted native attachments (both inline and chunked MIME blobs).
    pub attachments: Vec<EmailAttachment>,
    /// Verified `PQMail-AI/1` attribution.
    pub ai_attribution: EmailAiAttribution,
    /// Isolated `PQMail-AI/1` machine-readable structured parts.
    pub structured_parts: Vec<EmailStructuredPart>,
    /// Anti-spoofing warnings (e.g. outer `From` mismatch or resealed forward).
    pub spoof_warnings: Vec<super::EmailSpoofWarning>,
}

/// Decide whether outbound external SMTP mail attaches a Profile 0 `PQMail-Key`
/// header (covered by DKIM `h=` alongside `From`).
///
/// Default policy:
/// - Regular addresses (`@dmsg.net` handle or BYOD): `true` (enables zero-friction
///   automatic post-quantum E2EE upgrade for Gmail/enterprise recipients).
/// - Privacy aliases (`alias-xxx@dmsg.net`): `false` (protects cross-alias unlinkability
///   unless the user explicitly opts in via `Some(true)`).
pub fn should_attach_pqmail_key_header(
    is_privacy_alias: bool,
    explicit_override: Option<bool>,
) -> bool {
    explicit_override.unwrap_or(!is_privacy_alias)
}

/// Privacy aliases are `@dmsg.net` addresses whose local part contains `-` or `.`.
pub(super) fn is_privacy_alias(from: Option<&str>) -> bool {
    from.and_then(|addr| addr.trim().rsplit_once('@'))
        .is_some_and(|(local, domain)| {
            domain.eq_ignore_ascii_case("dmsg.net") && local.contains(['-', '.'])
        })
}

/// A privacy alias uses `PQMail/1` only after an explicit opt-in: its bundle and signatures
/// name the account behind it.
pub(super) fn pqmail_allowed(input: &ComposeEmailInput) -> bool {
    !is_privacy_alias(input.from_address.as_deref())
        || input.include_pqmail_key_header == Some(true)
}

pub(super) fn recipient_smtp(raw: &str) -> Option<String> {
    if raw.contains('@') && !raw.starts_with('@') {
        Some(raw.to_owned())
    } else {
        extract_dmsg_handle_candidate(raw).map(|name| format!("{name}@dmsg.net"))
    }
}

fn pin_storage_key(id: &MailboxIdentity) -> String {
    format!("{PQMAIL_PIN_PREFIX}{}:{}", id.domain, id.local_hash_hex)
}

fn self_bundle_storage_key(id: &MailboxIdentity) -> String {
    format!(
        "{PQMAIL_SELF_BUNDLE_PREFIX}{}:{}",
        id.domain, id.local_hash_hex
    )
}

fn self_bundle_object_id(account: &str, id: &MailboxIdentity) -> String {
    hex::encode(*sha256(&canonical(&(
        "dmsg/pqmail-self-bundle/1",
        account,
        &id.domain,
        &id.local_hash_hex,
    ))))
}

/// The account's `PQMail/1` signing key for one email key generation, derived from that
/// generation's X-Wing seed: it rotates with the ring and needs no field that clients
/// decoding `EmailKeyEntry` strictly would reject.
fn pqmail_signing_key(entry: &EmailKeyEntry) -> Result<SigningPrivateKey> {
    let seed = Zeroizing::new(unb64(&entry.xwing_seed)?);
    ensure(seed.len() == 32, Error::IntegrityFailed)?;
    Ok(SigningPrivateKey::Composite {
        mldsa65_seed: *derive(&seed, &("dmsg/pqmail-signing/1", "ML-DSA-65")),
        ed25519_seed: *derive(&seed, &("dmsg/pqmail-signing/1", "Ed25519")),
    })
}

fn format_mailbox_display(addr: &MailboxAddr) -> String {
    let raw = parse_wire_mailto(&addr.uri)
        .map(|id| format!("{}@{}", id.local, id.domain))
        .unwrap_or_else(|_| addr.uri.clone());
    match addr.display_name.as_deref() {
        Some(name) if !name.trim().is_empty() => format!("{name} <{raw}>"),
        _ => raw,
    }
}

fn subject_kind_label(kind: SubjectKind) -> &'static str {
    match kind {
        SubjectKind::Human => "human",
        SubjectKind::DelegatedAgent => "delegated_agent",
        SubjectKind::Automated => "automated",
    }
}

fn origin_class_label(origin: pqmail_core::ai::OriginClass) -> &'static str {
    match origin {
        pqmail_core::ai::OriginClass::AuthorSigned => "author_signed",
        pqmail_core::ai::OriginClass::DelegatedAgent => "delegated_agent",
        pqmail_core::ai::OriginClass::ToolOutput => "tool_output",
    }
}

impl Client {
    /// Derive the account's active synced `PQMail/1` composite signing private key
    /// (`MLDSA65-Ed25519-SHA512`) from [`EmailKeyRecord`].
    pub fn pqmail_signing_private_key(&self) -> Result<SigningPrivateKey> {
        let ring = self.email_key_record()?.ok_or(Error::NotFound)?;
        let active = ring
            .keys
            .iter()
            .find(|k| k.r#gen == ring.current_gen)
            .ok_or(Error::IntegrityFailed)?;
        pqmail_signing_key(active)
    }

    /// Collect all synced `PQMail/1` signing private keys (current, retired, and any
    /// conflict copies of `EMAIL_KEY_KIND`) indexed by 32-byte `kid`.
    fn pqmail_signing_keys_by_kid(&self) -> Result<BTreeMap<[u8; 32], SigningPrivateKey>> {
        let account = self.account()?.id.to_string();
        let id = super::email_key_object(&account);
        let mut records = Vec::new();
        if let Ok((_, rec)) = self.current(&id) {
            records.push(rec);
        }
        for copy in self.workspace.store.conflicts(EMAIL_KEY_KIND)? {
            if copy.item == id {
                records.push(crate::content::record(&copy)?);
            }
        }
        let mut by_kid = BTreeMap::new();
        for record in records {
            if let Ok(plain) = record.open(self.environment(), self.roots()?)
                && let Ok(ring) = decode::<EmailKeyRecord>(&plain, MAX_RECORD)
            {
                for entry in &ring.keys {
                    if let Ok(sk) = pqmail_signing_key(entry) {
                        by_kid.entry(sk.public_key().kid()).or_insert(sk);
                    }
                }
            }
        }
        Ok(by_kid)
    }

    fn load_self_bundle_record(&self, id: &MailboxIdentity) -> Result<Option<SelfBundleRecord>> {
        let account = self.account()?.id.to_string();
        let obj_id = self_bundle_object_id(&account, id);
        let mut best: Option<SelfBundleRecord> = None;
        let mut consider = |candidate: SelfBundleRecord| {
            let replace = best.as_ref().is_none_or(|cur| {
                (candidate.bundle_version, candidate.directory_confirmed)
                    > (cur.bundle_version, cur.directory_confirmed)
            });
            if replace {
                best = Some(candidate);
            }
        };

        if let Ok((_, rec)) = self.current(&obj_id)
            && !rec.tombstone
            && let Ok(plain) = rec.open(self.environment(), self.roots()?)
            && let Ok(decoded) = decode::<SelfBundleRecord>(&plain, MAX_RECORD)
        {
            consider(decoded);
        }
        for copy in self.workspace.store.conflicts(PQMAIL_SELF_BUNDLE_KIND)? {
            if copy.item == obj_id
                && let Ok(rec) = crate::content::record(&copy)
                && !rec.tombstone
                && let Ok(plain) = rec.open(self.environment(), self.roots()?)
                && let Ok(decoded) = decode::<SelfBundleRecord>(&plain, MAX_RECORD)
            {
                consider(decoded);
            }
        }
        if let Some(local) = self
            .workspace
            .private::<SelfBundleRecord>(self.keys()?, &self_bundle_storage_key(id))?
        {
            consider(local);
        }
        Ok(best)
    }

    fn save_self_bundle_record(
        &mut self,
        id: &MailboxIdentity,
        record: &SelfBundleRecord,
    ) -> Result<()> {
        let account = self.account()?.id.to_string();
        let obj_id = self_bundle_object_id(&account, id);
        let parent_rev = self.current(&obj_id).ok().map(|(row, _)| row.revision);
        let payload = Zeroizing::new(canonical(record));
        let key = self_bundle_storage_key(id);
        self.workspace.store.atomic(|_| {
            self.write(
                PQMAIL_SELF_BUNDLE_KIND,
                obj_id,
                parent_rev,
                false,
                &payload,
                None,
            )?;
            self.workspace.put_private(self.keys()?, &key, record)
        })
    }

    /// For an administrator device that has not published the directory bundles itself: true
    /// when no synced handle bundle exists yet, or one is within the final eighth of its
    /// validity. The device that published renews at a quarter, so another one steps in only
    /// after that device had time to sync its renewal.
    pub(super) fn synced_directory_bundles_due(
        &self,
        now_secs: i64,
        standby: bool,
    ) -> Result<bool> {
        let byod = self
            .workspace
            .store
            .meta::<BTreeSet<(String, String)>>(super::maintenance::BYOD_PQMAIL_PREFIXES_META)?
            .unwrap_or_default();
        let byod_synced_at = self
            .workspace
            .store
            .meta::<i64>(super::maintenance::BYOD_PQMAIL_SYNCED_AT_META)?
            .unwrap_or(0);
        let mut published = false;
        let mut seen_byod = BTreeSet::new();
        for row in self.workspace.store.head_objects(PQMAIL_SELF_BUNDLE_KIND)? {
            let Ok(rec) = crate::content::record(&row) else {
                continue;
            };
            if rec.tombstone {
                continue;
            }
            let Ok(plain) = rec.open(self.environment(), self.roots()?) else {
                continue;
            };
            let Ok(bundle) = decode::<SelfBundleRecord>(&plain, MAX_RECORD) else {
                continue;
            };
            if let Ok(id) = parse_wire_mailto(&bundle.address) {
                let is_handle = id.domain == "dmsg.net" && !id.local.contains(['-', '.']);
                let is_byod = id.domain != "dmsg.net"
                    && (byod.contains(&(id.domain.clone(), id.local.clone()))
                        || (bundle.directory_confirmed && bundle.issued_at > byod_synced_at));
                if is_handle || is_byod {
                    if !bundle.directory_confirmed {
                        return Ok(true);
                    }
                    published = true;
                    if is_byod {
                        seen_byod.insert((id.domain, id.local));
                    }
                    let ttl = bundle.expires_at.saturating_sub(bundle.issued_at);
                    if standby && bundle.expires_at.saturating_sub(now_secs) <= ttl / 8 {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(standby && (!published || byod.iter().any(|prefix| !seen_byod.contains(prefix))))
    }

    /// Derive all synced X-Wing `EncryptionPrivateKey`s (current + retired) for
    /// decrypting live and historical `PQMail/1` envelopes.
    pub fn pqmail_encryption_private_keys(&self) -> Result<Vec<EncryptionPrivateKey>> {
        let ring = self.email_key_record()?.ok_or(Error::NotFound)?;
        let mut out = Vec::with_capacity(ring.keys.len());
        // Place current generation first for fast-path decryption.
        if let Some(active) = ring.keys.iter().find(|k| k.r#gen == ring.current_gen) {
            let seed: [u8; 32] = unb64(&active.xwing_seed)?
                .try_into()
                .map_err(|_| Error::IntegrityFailed)?;
            out.push(EncryptionPrivateKey::XWing(seed));
        }
        for entry in ring.keys.iter().rev() {
            if entry.r#gen == ring.current_gen {
                continue;
            }
            if let Ok(raw) = unb64(&entry.xwing_seed)
                && let Ok(seed) = <[u8; 32]>::try_from(raw.as_slice())
            {
                out.push(EncryptionPrivateKey::XWing(seed));
            }
        }
        ensure(!out.is_empty(), Error::NotFound)?;
        Ok(out)
    }

    /// Build (or reuse) a signed Tag 18 `PQMailKeyBundle` for `smtp_address` without
    /// persisting a newly minted [`SelfBundleRecord`] yet. Call [`Self::commit_prepared_pqmail_bundle`]
    /// once publication succeeds.
    pub(super) fn prepare_pqmail_key_bundle(
        &self,
        smtp_address: &str,
        ttl_secs: i64,
        prior_signer: Option<&SigningPrivateKey>,
        extra_signing_keys: &[SigningKeyEntry],
    ) -> Result<PreparedPqmailBundle> {
        let account = self.account()?.clone();
        let id = normalize_smtp(smtp_address).map_err(|_| dmsg_types::invalid("email address"))?;
        let ring = self.email_key_record()?.ok_or(Error::NotFound)?;
        let active_entry = ring
            .keys
            .iter()
            .find(|k| k.r#gen == ring.current_gen)
            .ok_or(Error::IntegrityFailed)?;
        let signer = self.pqmail_signing_private_key()?;
        let enc_keys = self.pqmail_encryption_private_keys()?;
        let active_enc_pub = enc_keys[0].public_key();
        let now_secs = i64::try_from(now_ms() / 1000).map_err(|_| Error::IntegrityFailed)?;
        let ttl = ttl_secs.max(3600);

        let prev_record = self.load_self_bundle_record(&id)?;
        let id = match &prev_record {
            Some(prev) => parse_wire_mailto(&prev.address).map_err(|_| Error::IntegrityFailed)?,
            None => id,
        };
        let bundle_version = prev_record
            .as_ref()
            .map_or(0, |r| r.bundle_version)
            .max(self.email_reset_floor())
            .saturating_add(1);
        let prev_bundle_hash = prev_record.as_ref().map(|r| r.payload_sha256);

        let signer_pub = signer.public_key();
        let signer_kid = signer_pub.kid();

        let prior_bundle = prev_record
            .as_ref()
            .and_then(|r| r.wire_b64.as_ref())
            .map(|b| {
                BASE64_STD
                    .decode(b)
                    .map_err(|_| Error::IntegrityFailed)
                    .and_then(|wire| {
                        verify_key_bundle(&wire, BundleVerifyOptions::historical(now_secs))
                            .map_err(|_| Error::IntegrityFailed)
                    })
            })
            .transpose()?;
        let default_valid_from =
            ((active_entry.created_at / 1000) as i64).min(now_secs.saturating_sub(60));
        let valid_from = prior_bundle
            .as_ref()
            .and_then(|b| b.find_signing_key(&signer_kid))
            .map_or(default_valid_from, |key| key.valid_from);
        let mut signing_keys = vec![
            SigningKeyEntry::unrestricted(signer_pub, valid_from, None)
                .map_err(|_| Error::IntegrityFailed)?,
        ];
        // Keep the retired account keys the previous bundle listed, with `revoked_at`, so mail
        // they signed still verifies (RFC 9921 LTV). Keep at most two previously advertised keys.
        if let Some(prior) = &prior_bundle {
            for entry in ring.keys.iter().rev() {
                if entry.r#gen == ring.current_gen {
                    continue;
                }
                if signing_keys.len() > MAX_RETIRED_SIGNING_KEYS {
                    break;
                }
                let Ok(retired_sk) = pqmail_signing_key(entry) else {
                    continue;
                };
                let retired_pub = retired_sk.public_key();
                let Some(listed) = prior.find_signing_key(&retired_pub.kid()) else {
                    continue;
                };
                let revoked_at = listed
                    .revoked_at
                    .or(entry.retired_at.map(|t| (t / 1000) as i64))
                    .unwrap_or(now_secs)
                    .max(listed.valid_from.saturating_add(1));
                if let Ok(item) =
                    SigningKeyEntry::unrestricted(retired_pub, listed.valid_from, Some(revoked_at))
                {
                    signing_keys.push(item);
                }
            }
        }
        for extra in extra_signing_keys {
            if signing_keys.iter().all(|k| k.kid != extra.kid) {
                signing_keys.push(extra.clone());
            }
        }

        if let Some(bundle) = &prior_bundle
            && bundle
                .payload
                .expires_at
                .saturating_sub(bundle.payload.issued_at)
                == ttl
            && bundle.payload.expires_at.saturating_sub(now_secs) > ttl / 4
            && bundle.payload.address == id.address
            && bundle.payload.encryption_keys == [active_enc_pub.clone()]
            && bundle.payload.signing_keys == signing_keys
            && bundle.trust_proofs.is_empty()
            && let Some(wire) = prev_record.as_ref().and_then(|r| r.wire_b64.as_ref())
        {
            return Ok(PreparedPqmailBundle {
                exported: ExportedPqmailKeyBundle {
                    address: id.address.clone(),
                    well_known_path: id.well_known_path(),
                    bundle_version: bundle.payload.bundle_version,
                    expires_at: bundle.payload.expires_at,
                    signer_kid_hex: hex::encode(signer_kid),
                    encryption_kid_hex: hex::encode(active_enc_pub.kid()),
                    payload_sha256_hex: hex::encode(bundle.payload_sha256),
                    bundle_cose_b64: wire.clone(),
                    pqmail_key_header: format!("v=1; bundle={wire}"),
                },
                pending_record: None,
            });
        }
        let payload = KeyBundlePayload {
            address: id.address.clone(),
            bundle_version,
            issued_at: now_secs,
            expires_at: now_secs.saturating_add(ttl),
            encryption_keys: vec![active_enc_pub.clone()],
            signing_keys,
            prev_bundle_hash,
            stable_subject_uri: Some(account.issuer.clone()),
        };
        let next_payload_sha256 = payload
            .payload_sha256()
            .map_err(|_| Error::IntegrityFailed)?;

        let mut rollover_chain = Vec::new();
        if let Some(prev) = &prev_record {
            let synced_keys = self.pqmail_signing_keys_by_kid()?;
            let endorsing_signer = prior_signer
                .filter(|s| s.public_key().kid() == prev.signer_kid)
                .or_else(|| (signer_kid == prev.signer_kid).then_some(&signer))
                .or_else(|| synced_keys.get(&prev.signer_kid));
            if let Some(endorsing) = endorsing_signer {
                let link = RolloverLink::sign(
                    &id.address,
                    prev.bundle_version,
                    prev.payload_sha256,
                    bundle_version,
                    next_payload_sha256,
                    signer_kid,
                    now_secs,
                    endorsing,
                    false,
                )
                .map_err(|_| Error::IntegrityFailed)?;
                let mut hist = prev.rollover_history.clone();
                hist.push(link);
                if hist.len() > pqmail_core::MAX_ROLLOVER_CHAIN_LEN {
                    let drop_n = hist.len() - pqmail_core::MAX_ROLLOVER_CHAIN_LEN;
                    hist.drain(..drop_n);
                }
                rollover_chain = hist;
            }
        }

        let wire = sign_key_bundle(&payload, &signer, &[], &rollover_chain, None, false)
            .map_err(|_| Error::IntegrityFailed)?;
        let wire_b64 = BASE64_STD.encode(&wire);
        let well_known_path = id.well_known_path();
        let new_record = SelfBundleRecord {
            address: id.address.clone(),
            bundle_version,
            payload_sha256: next_payload_sha256,
            signer_kid,
            rollover_history: rollover_chain,
            directory_confirmed: false,
            wire_b64: Some(wire_b64.clone()),
            issued_at: payload.issued_at,
            expires_at: payload.expires_at,
        };

        Ok(PreparedPqmailBundle {
            exported: ExportedPqmailKeyBundle {
                address: id.address.clone(),
                well_known_path,
                bundle_version,
                expires_at: payload.expires_at,
                signer_kid_hex: hex::encode(signer_kid),
                encryption_kid_hex: hex::encode(active_enc_pub.kid()),
                payload_sha256_hex: hex::encode(next_payload_sha256),
                bundle_cose_b64: wire_b64,
                pqmail_key_header: format_pqmail_key_header(&wire),
            },
            pending_record: Some((id, new_record)),
        })
    }

    /// Persist the newly minted [`SelfBundleRecord`] of a [`PreparedPqmailBundle`].
    pub(super) fn commit_prepared_pqmail_bundle(
        &mut self,
        prepared: &PreparedPqmailBundle,
    ) -> Result<()> {
        let id =
            parse_wire_mailto(&prepared.exported.address).map_err(|_| Error::IntegrityFailed)?;
        let current = self.load_self_bundle_record(&id)?;
        ensure(
            current
                .as_ref()
                .is_none_or(|r| r.bundle_version <= prepared.exported.bundle_version),
            Error::VersionConflict,
        )?;
        let mut record = prepared
            .pending_record
            .as_ref()
            .map(|(_, r)| r.clone())
            .or(current)
            .ok_or(Error::IntegrityFailed)?;
        ensure(
            hex::encode(record.payload_sha256) == prepared.exported.payload_sha256_hex,
            Error::VersionConflict,
        )?;
        if !record.directory_confirmed {
            record.directory_confirmed = true;
            self.save_self_bundle_record(&id, &record)?;
        }
        Ok(())
    }

    /// Verify a live directory `PQMailKeyBundle` for one of this account's own addresses
    /// (confirming its signature belongs to one of the account's synced signing keys) and
    /// align the local + synced [`SelfBundleRecord`] to it after a directory `VERSION_CONFLICT`.
    pub(super) fn adopt_published_pqmail_bundle(
        &mut self,
        smtp_address: &str,
        wire: &[u8],
    ) -> Result<ExportedPqmailKeyBundle> {
        let expected_id =
            normalize_smtp(smtp_address).map_err(|_| dmsg_types::invalid("email address"))?;
        let now_secs = i64::try_from(now_ms() / 1000).map_err(|_| Error::IntegrityFailed)?;
        let verified = verify_key_bundle(wire, BundleVerifyOptions::historical(now_secs))
            .map_err(|_| Error::IntegrityFailed)?;
        ensure(
            verified.identity.domain == expected_id.domain
                && verified.identity.local_hash_hex == expected_id.local_hash_hex,
            Error::IntegrityFailed,
        )?;
        let synced_keys = self.pqmail_signing_keys_by_kid()?;
        ensure(
            synced_keys.contains_key(&verified.owner.kid),
            Error::IntegrityFailed,
        )?;
        let prev = self.load_self_bundle_record(&verified.identity)?;
        ensure(
            prev.as_ref()
                .is_none_or(|p| verified.payload.bundle_version >= p.bundle_version),
            Error::VersionConflict,
        )?;
        let enc_kid = verified
            .payload
            .encryption_keys
            .first()
            .ok_or(Error::IntegrityFailed)?
            .kid();
        let wire_b64 = BASE64_STD.encode(wire);
        let record = SelfBundleRecord {
            address: verified.payload.address.clone(),
            bundle_version: verified.payload.bundle_version,
            payload_sha256: verified.payload_sha256,
            signer_kid: verified.owner.kid,
            rollover_history: verified.rollover_chain,
            directory_confirmed: true,
            wire_b64: Some(wire_b64.clone()),
            issued_at: verified.payload.issued_at,
            expires_at: verified.payload.expires_at,
        };
        self.save_self_bundle_record(&verified.identity, &record)?;
        Ok(ExportedPqmailKeyBundle {
            address: verified.payload.address,
            well_known_path: verified.identity.well_known_path(),
            bundle_version: verified.payload.bundle_version,
            expires_at: verified.payload.expires_at,
            signer_kid_hex: hex::encode(verified.owner.kid),
            encryption_kid_hex: hex::encode(enc_kid),
            payload_sha256_hex: hex::encode(verified.payload_sha256),
            bundle_cose_b64: wire_b64,
            pqmail_key_header: format_pqmail_key_header(wire),
        })
    }

    /// Export a signed Tag 18 `PQMailKeyBundle` for `smtp_address` (e.g. `alice@dmsg.net`)
    /// using the account's synced `PQMail/1` signing key, automatically appending a
    /// `rollover_chain` link across renewals or key-ring rotations and syncing bundle state
    /// across devices.
    pub fn export_pqmail_key_bundle(
        &mut self,
        smtp_address: &str,
        ttl_secs: i64,
        prior_signer: Option<&SigningPrivateKey>,
        extra_signing_keys: &[SigningKeyEntry],
    ) -> Result<ExportedPqmailKeyBundle> {
        let prepared = self.prepare_pqmail_key_bundle(
            smtp_address,
            ttl_secs,
            prior_signer,
            extra_signing_keys,
        )?;
        if let Some((id, record)) = &prepared.pending_record {
            self.save_self_bundle_record(id, record)?;
        }
        Ok(prepared.exported)
    }

    /// Look up a locally pinned `PQMail/1` key bundle for an SMTP address. An address outside
    /// the `PQMail/1` identity grammar has none and is mailed as plain SMTP.
    pub fn pqmail_get_pin(&self, smtp_address: &str) -> Result<Option<PqmailPinRecord>> {
        let Ok(id) = normalize_smtp(smtp_address) else {
            return Ok(None);
        };
        self.workspace.private(self.keys()?, &pin_storage_key(&id))
    }

    /// Explicitly forget the locally pinned `PQMail/1` key bundle (and any deferred header)
    /// for `smtp_address` (or `@handle`). Must only be invoked on explicit user confirmation,
    /// never silently.
    pub fn pqmail_clear_pin(&self, smtp_address: &str) -> Result<bool> {
        let Some(smtp) = recipient_smtp(smtp_address.trim()) else {
            return Ok(false);
        };
        let Ok(id) = normalize_smtp(&smtp) else {
            return Ok(false);
        };
        let existed = self
            .workspace
            .private::<PqmailPinRecord>(self.keys()?, &pin_storage_key(&id))?
            .is_some();
        self.workspace.delete_private(&pin_storage_key(&id))?;
        let pending_key = format!(
            "{PQMAIL_PENDING_HEADER_PREFIX}{}:{}",
            id.domain, id.local_hash_hex
        );
        self.workspace.delete_private(&pending_key)?;
        Ok(existed)
    }

    /// A strongly authenticated SMTP header can wait locally for a user-initiated directory check.
    /// Only an absent TXT record or an optional directory's same-origin 404 can promote it to a pin.
    pub(super) fn accept_pending_header(
        &self,
        smtp: &str,
        policy: DnsPqmailPolicy,
        status: Option<u16>,
    ) -> Result<()> {
        if !matches!(
            (policy, status),
            (DnsPqmailPolicy::Absent, _) | (DnsPqmailPolicy::Optional, Some(404))
        ) {
            return Ok(());
        }
        let id = normalize_smtp(smtp).map_err(|_| Error::IntegrityFailed)?;
        let key = format!(
            "{PQMAIL_PENDING_HEADER_PREFIX}{}:{}",
            id.domain, id.local_hash_hex
        );
        let Some(raw) = self
            .workspace
            .private::<serde_bytes::ByteBuf>(self.keys()?, &key)?
        else {
            return Ok(());
        };
        if self.pqmail_get_pin(smtp)?.is_none() {
            // Old or invalid first-contact material cannot establish a pin.
            let now = (now_ms() / 1000) as i64;
            if verify_key_bundle(&raw, BundleVerifyOptions::live(now)).is_ok() {
                self.accept_directory_bundle(smtp, &raw)?;
            }
        }
        self.workspace.delete_private(&key)
    }

    /// Verify a directory-fetched key bundle and update the pin when needed.
    pub(super) fn accept_directory_bundle(&self, smtp: &str, wire: &[u8]) -> Result<()> {
        let now = now_ms();
        let existing = self.pqmail_get_pin(smtp)?;
        let secs = (now / 1000) as i64;
        // An expired or unreadable bundle is no key (`PolicyStale`); only a valid bundle that
        // contradicts the pin is a conflict (`IntegrityFailed`).
        let bundle = verify_key_bundle(wire, BundleVerifyOptions::live(secs))
            .map_err(|_| Error::PolicyStale)?;
        let addr = normalize_smtp(smtp).map_err(|_| dmsg_types::invalid("recipient"))?;
        ensure(addr.same_mailbox(&bundle.identity), Error::IntegrityFailed)?;
        if let Some(record) = existing {
            // Enforces rollback protection, rollover chains, and verified -> TOFU anti-downgrade.
            check_bundle_update(&record.pin, &bundle, secs, DirectoryProofStatus::None)
                .map_err(|_| Error::IntegrityFailed)?;
            // Never overwrite a verified pin (or rewrite an identical unverified pin) on refresh.
            if record.verified
                || record.pin.verified
                || (record.pin.version == bundle.payload.bundle_version
                    && record.pin.payload_sha256 == bundle.payload_sha256)
            {
                return Ok(());
            }
        }
        self.workspace.put_private(
            self.keys()?,
            &pin_storage_key(&addr),
            &PqmailPinRecord {
                pin: bundle.to_pin(false),
                verified: false,
                bundle_cose_b64: BASE64_STD.encode(wire),
                updated_at_secs: secs,
            },
        )
    }

    /// Verify and pin a first-seen Profile 0 `PQMail-Key` header (or rollover update)
    /// enforcing DNS `_pqmail`, DMARC pass, aligned DKIM `h=` (`from` + `pqmail-key`),
    /// and rollback/rollover chain checks.
    #[allow(clippy::too_many_arguments)]
    pub fn pqmail_accept_profile0_header(
        &self,
        header_value: &str,
        outer_from: &str,
        dns_policy: DnsPqmailPolicy,
        http_status: Option<u16>,
        pqmail_key_header_count: usize,
        dmarc_pass: bool,
        dkim: Option<&DkimSummary>,
        now_secs: i64,
    ) -> Result<PqmailPinRecord> {
        let raw_bundle =
            parse_pqmail_key_header(header_value).map_err(|_| Error::IntegrityFailed)?;
        let verified = verify_key_bundle(&raw_bundle, BundleVerifyOptions::live(now_secs))
            .map_err(|_| Error::IntegrityFailed)?;
        let existing = self.pqmail_get_pin(outer_from)?;

        if let Some(prior) = &existing {
            // Already pinned: update ONLY via valid direct chain or rollover_chain (and never downgrade verified -> TOFU).
            check_bundle_update(&prior.pin, &verified, now_secs, DirectoryProofStatus::None)
                .map_err(|_| Error::IntegrityFailed)?;
            if prior.verified || prior.pin.verified {
                return Ok(prior.clone());
            }
        } else {
            let ctx = Profile0Context {
                dns_policy,
                http_status,
                already_pinned: false,
                outer_from: &[outer_from],
                pqmail_key_header_count,
                dmarc_pass,
                dkim,
            };
            ensure(
                allow_profile0_header(&verified.payload.address, &ctx),
                Error::Forbidden,
            )?;
        }

        let rec = PqmailPinRecord {
            pin: verified.to_pin(false),
            bundle_cose_b64: BASE64_STD.encode(&raw_bundle),
            verified: false,
            updated_at_secs: now_secs,
        };
        self.workspace
            .put_private(self.keys()?, &pin_storage_key(&verified.identity), &rec)?;
        Ok(rec)
    }

    /// Partition compose recipients into `PQMail/1` verified, `PQMail/1` TOFU, expired
    /// `PQMail/1` pins, legacy `dmsg-email/1`, and plaintext SMTP groups, indicating
    /// whether mixed-recipient plaintext confirmation is required.
    pub fn plan_recipient_groups(
        &self,
        input: &ComposeEmailInput,
    ) -> Result<RecipientDeliveryPlan> {
        let is_privacy_alias = is_privacy_alias(input.from_address.as_deref());
        let pqmail = pqmail_allowed(input);

        let mut plan = RecipientDeliveryPlan {
            attaches_pqmail_key_header: should_attach_pqmail_key_header(
                is_privacy_alias,
                input.include_pqmail_key_header,
            ),
            ..Default::default()
        };

        let mut pinned_bundles = BTreeMap::new();
        for raw in input.to.iter().chain(&input.cc).chain(&input.bcc) {
            let addr = raw.trim();
            if addr.is_empty() {
                continue;
            }
            let smtp = recipient_smtp(addr);
            if pqmail
                && let Some(smtp) = &smtp
                && let Some(pin) = self.pqmail_get_pin(smtp)?
            {
                pinned_bundles.insert(smtp.clone(), pin.pin.payload_sha256);
                if self.pqmail_delivery_key(smtp).is_ok() {
                    if pin.verified {
                        plan.pqmail_verified.push(addr.to_owned());
                    } else {
                        plan.pqmail_tofu.push(addr.to_owned());
                    }
                } else {
                    plan.expired_pqmail.push(addr.to_owned());
                }
            } else if is_external_email_address(addr)
                || (is_privacy_alias && addr.contains('@') && !addr.starts_with('@'))
            {
                plan.plaintext_smtp.push(addr.to_owned());
            } else {
                plan.dmsg_legacy.push(addr.to_owned());
            }
        }

        let has_e2ee = !plan.pqmail_verified.is_empty()
            || !plan.pqmail_tofu.is_empty()
            || !plan.dmsg_legacy.is_empty()
            || !plan.expired_pqmail.is_empty();
        plan.requires_plaintext_confirmation = has_e2ee && !plan.plaintext_smtp.is_empty();
        plan.delivery_plan_id = hex::encode(*sha256(&canonical(&(
            "dmsg/email-delivery-plan/1",
            self.account()?.id,
            &input.from_address,
            (&input.to, &input.cc, &input.bcc),
            &plan,
            pinned_bundles,
        ))));
        Ok(plan)
    }

    /// Check the preview and its pin versions in the same synchronous transaction as any reset.
    pub(super) fn authorize_email_plan(
        &self,
        input: &ComposeEmailInput,
        preview: &RecipientDeliveryPlan,
    ) -> Result<RecipientDeliveryPlan> {
        ensure_valid(preview.conflicted_pqmail.is_empty(), "pqmail_key_conflict")?;
        self.workspace.store.atomic(|_| {
            let current = self.plan_recipient_groups(input)?;
            ensure(
                current.delivery_plan_id == preview.delivery_plan_id,
                Error::VersionConflict,
            )?;
            ensure_valid(
                current.expired_pqmail.is_empty() || input.reset_expired_pqmail_pins,
                "confirm_reset_expired_pqmail",
            )?;
            ensure_valid(
                !current.requires_plaintext_confirmation || input.confirm_plaintext_recipients,
                "confirm_plaintext_recipients",
            )?;
            if input.delivery_plan_id.is_some()
                || input.confirm_plaintext_recipients
                || input.reset_expired_pqmail_pins
            {
                ensure(
                    input.delivery_plan_id.as_ref() == Some(&current.delivery_plan_id),
                    Error::VersionConflict,
                )?;
            }
            if current.expired_pqmail.is_empty() {
                return Ok(current);
            }
            for address in &current.expired_pqmail {
                let smtp = recipient_smtp(address).ok_or(Error::IntegrityFailed)?;
                self.pqmail_clear_pin(&smtp)?;
            }
            self.plan_recipient_groups(input)
        })
    }

    pub(super) fn pqmail_delivery_key(&self, smtp: &str) -> Result<(String, AkpPublicKey)> {
        let pin = self.pqmail_get_pin(smtp)?.ok_or(Error::RekeyRequired)?;
        let raw = BASE64_STD
            .decode(pin.bundle_cose_b64)
            .map_err(|_| Error::IntegrityFailed)?;
        let bundle = verify_key_bundle(&raw, BundleVerifyOptions::live((now_ms() / 1000) as i64))
            .map_err(|_| Error::RekeyRequired)?;
        let id = normalize_smtp(smtp).map_err(|_| Error::IntegrityFailed)?;
        ensure(
            bundle.identity.same_mailbox(&id) && bundle.payload_sha256 == pin.pin.payload_sha256,
            Error::IntegrityFailed,
        )?;
        Ok((
            format!("{}@{}", bundle.identity.local, bundle.identity.domain),
            bundle.payload.encryption_keys[0].clone(),
        ))
    }

    pub(super) fn pqmail_outbound_copies(
        &self,
        input: &ComposeEmailInput,
        from: &str,
        alias: bool,
        targets: &[Vec<(String, AkpPublicKey)>; 3],
        key_header: Option<&str>,
    ) -> Result<Vec<SealedPqmailCopy>> {
        let (text, html) = super::mime::external_bodies(input)?;
        let files = input
            .attachments
            .iter()
            .map(|a| unb64(&a.data_b64))
            .collect::<Result<Vec<_>>>()?;
        let attachments: Vec<_> = input
            .attachments
            .iter()
            .zip(&files)
            .map(|(a, b)| (a.filename.as_str(), a.content_type.as_str(), b.as_slice()))
            .collect();
        let structured = input
            .structured_parts
            .iter()
            .map(|p| {
                use pqmail_core::ai::{OriginClass, StructuredPart};
                let origin_class = match p.origin_class.as_str() {
                    "author_signed" => OriginClass::AuthorSigned,
                    "tool_output" => OriginClass::ToolOutput,
                    _ => return Err(dmsg_types::invalid("structured part origin")),
                };
                let data = BASE64_STD
                    .decode(
                        p.data_b64
                            .as_deref()
                            .ok_or_else(|| dmsg_types::invalid("structured part data"))?,
                    )
                    .map_err(|_| dmsg_types::invalid("structured part base64"))?;
                ensure(
                    data.len() as u64 == p.size,
                    dmsg_types::invalid("structured part size"),
                )?;
                Ok(StructuredPart {
                    schema_uri: p.schema_uri.clone(),
                    content_type: p.content_type.clone(),
                    origin_class,
                    data: PartData::Inline(data),
                    intent_hint: p.intent_hint.clone(),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        self.seal_pqmail_batch(
            from,
            input.from_display_name.as_deref().filter(|_| !alias),
            &targets[0],
            &targets[1],
            &targets[2],
            &input.subject,
            &text,
            html.as_deref(),
            &attachments,
            &structured,
            key_header,
            input.in_reply_to.as_deref(),
            &[],
        )
    }

    /// Seal a `PQMail/1` batch consisting of:
    /// - one shared multi-recipient To/Cc envelope (if To or Cc is non-empty), and
    /// - one isolated single-recipient Bcc envelope per Bcc target (fresh `msg_id`,
    ///   fresh `MEK`, distinct outer `Message-ID`, signed `Manifest.bcc`).
    ///
    /// Attachments `> 64 KiB` are automatically encrypted as chunked AEAD blobs
    /// (`RFC 9162` ciphertext Merkle root) and carried as RFC 2387 `multipart/related`
    /// sibling MIME parts.
    #[allow(clippy::too_many_arguments)]
    pub fn seal_pqmail_batch(
        &self,
        from_smtp: &str,
        from_display_name: Option<&str>,
        to_targets: &[(String, AkpPublicKey)],
        cc_targets: &[(String, AkpPublicKey)],
        bcc_targets: &[(String, AkpPublicKey)],
        subject: &str,
        text_plain: &str,
        text_html: Option<&str>,
        attachments: &[(&str, &str, &[u8])],
        structured_parts: &[pqmail_core::ai::StructuredPart],
        pqmail_key_header: Option<&str>,
        in_reply_to: Option<&str>,
        references: &[String],
    ) -> Result<Vec<SealedPqmailCopy>> {
        let from_id = normalize_smtp(from_smtp).map_err(|_| dmsg_types::invalid("from"))?;
        let signer = self.pqmail_signing_private_key()?;
        let now_ms_val = now_ms();
        let now_secs = i64::try_from(now_ms_val / 1000).map_err(|_| Error::IntegrityFailed)?;
        let shared_rfc5322_id = format!("<{}@{}>", crate::upload::random_hex(), from_id.domain);
        let rfc5322_date = format_rfc5322_utc(now_secs);

        let to_addrs: Vec<MailboxAddr> = to_targets
            .iter()
            .map(|(smtp, _)| {
                let id = normalize_smtp(smtp).map_err(|_| dmsg_types::invalid("to"))?;
                MailboxAddr::new(id.address, None).map_err(|_| Error::IntegrityFailed)
            })
            .collect::<Result<_>>()?;
        let cc_addrs: Vec<MailboxAddr> = cc_targets
            .iter()
            .map(|(smtp, _)| {
                let id = normalize_smtp(smtp).map_err(|_| dmsg_types::invalid("cc"))?;
                MailboxAddr::new(id.address, None).map_err(|_| Error::IntegrityFailed)
            })
            .collect::<Result<_>>()?;

        let seal_copy_parts = || -> Result<(Vec<MailPart>, Vec<MimeBlobPart>)> {
            let mut parts = Vec::with_capacity(attachments.len());
            let mut sibling_blobs = Vec::new();
            // Keep a typical signed manifest within the 64 KiB padding bucket. Larger files still
            // travel in this message as independently encrypted MIME siblings before considering
            // cloud links. Each isolated copy seals fresh blob keys, stream IDs, and CIDs.
            let mut inline_budget = (PQMAIL_INLINE_PART_LIMIT / 2)
                .saturating_sub(text_plain.len() + text_html.map_or(0, str::len));
            for (idx, &(filename, content_type, data)) in attachments.iter().enumerate() {
                let part_data = if data.len() <= inline_budget {
                    inline_budget -= data.len();
                    PartData::Inline(data.to_vec())
                } else {
                    let cid = format!(
                        "blob-{idx}-{}@{}",
                        crate::upload::random_hex(),
                        from_id.domain
                    );
                    let (ct, blob_ref) = seal_blob(
                        data,
                        AeadAlg::Aes256Gcm,
                        MIN_CHUNK_SIZE,
                        BlobSource {
                            mime_cid: Some(cid.clone()),
                            https_locators: vec![],
                        },
                    )
                    .map_err(|_| Error::IntegrityFailed)?;
                    sibling_blobs.push(MimeBlobPart {
                        content_id: cid,
                        ciphertext: ct,
                    });
                    PartData::Blob(Box::new(blob_ref))
                };
                parts.push(MailPart {
                    disposition: ContentDisposition::Attachment,
                    content_type: content_type.to_owned(),
                    filename: Some(filename.to_owned()),
                    content_id: None,
                    data: part_data,
                });
            }
            Ok((parts, sibling_blobs))
        };

        // The display name is signed in the manifest; the outer header carries only the address.
        let from_display_name = from_display_name
            .map(str::trim)
            .filter(|name| !name.is_empty());
        let outer_from = format!("<{from_smtp}>");

        let mut copies = Vec::new();

        // 1. Primary shared To/Cc envelope (Manifest.bcc = None).
        if !to_targets.is_empty() || !cc_targets.is_empty() {
            let (parts, sibling_blobs) = seal_copy_parts()?;
            let mut msg_id = [0u8; 16];
            getrandom::fill(&mut msg_id).map_err(|_| Error::IntegrityFailed)?;
            let manifest = PQMailManifest {
                msg_id,
                rfc5322_message_id: shared_rfc5322_id.clone(),
                from: MailboxAddr::new(
                    from_id.address.clone(),
                    from_display_name.map(str::to_owned),
                )
                .map_err(|_| Error::IntegrityFailed)?,
                to: to_addrs.clone(),
                cc: cc_addrs.clone(),
                bcc: None,
                sender: None,
                reply_to: vec![],
                subject: subject.to_owned(),
                date_ms: now_ms_val as i64,
                tz_offset_min: None,
                in_reply_to: in_reply_to.map(str::to_owned),
                references: references.to_vec(),
                text_plain: Some(text_plain.to_owned()),
                text_html: text_html.map(str::to_owned),
                parts,
                extra_headers: BTreeMap::new(),
                structured_parts: structured_parts.to_vec(),
            };
            let targets: Vec<RecipientTarget> = to_targets
                .iter()
                .chain(cc_targets.iter())
                .map(|(smtp, key)| {
                    let id = normalize_smtp(smtp).map_err(|_| dmsg_types::invalid("recipient"))?;
                    Ok(RecipientTarget {
                        address: id.address,
                        encryption_key: key.clone(),
                    })
                })
                .collect::<Result<_>>()?;
            let (envelope_bytes, _) = seal_envelope(
                &manifest,
                &signer,
                &SignManifestOptions {
                    iat: now_secs,
                    ..Default::default()
                },
                &targets,
                AeadAlg::Aes256Gcm,
            )
            .map_err(|_| Error::IntegrityFailed)?;
            let outer_to_str = if !to_targets.is_empty() {
                to_targets
                    .iter()
                    .map(|(s, _)| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            } else {
                "undisclosed-recipients:;".into()
            };
            let outer_cc_str = (!cc_targets.is_empty()).then(|| {
                cc_targets
                    .iter()
                    .map(|(s, _)| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            });
            let outer_msg_id = format!("<{}@{}>", crate::upload::random_hex(), from_id.domain);
            let raw_eml = build_pqmail_mime(&BuildPqmailMime {
                outer_from: &outer_from,
                outer_to: &outer_to_str,
                outer_cc: outer_cc_str.as_deref(),
                outer_date: &rfc5322_date,
                outer_message_id: &outer_msg_id,
                pqmail_key_header,
                envelope_bytes: &envelope_bytes,
                sibling_blobs: &sibling_blobs,
            })
            .map_err(|_| Error::IntegrityFailed)?;
            copies.push(SealedPqmailCopy {
                message_id: shared_rfc5322_id.clone(),
                recipients: to_targets
                    .iter()
                    .chain(cc_targets.iter())
                    .map(|(s, _)| s.clone())
                    .collect(),
                is_bcc: false,
                msg_id,
                envelope_bytes,
                sibling_blobs,
                raw_eml,
            });
        }

        // 2. Isolated single-recipient Bcc envelopes (fresh msg_id, MEK, blob keys/CIDs, and outer Message-ID).
        for (bcc_smtp, bcc_key) in bcc_targets {
            let bcc_id = normalize_smtp(bcc_smtp).map_err(|_| dmsg_types::invalid("bcc"))?;
            let (parts, sibling_blobs) = seal_copy_parts()?;
            let mut msg_id = [0u8; 16];
            getrandom::fill(&mut msg_id).map_err(|_| Error::IntegrityFailed)?;
            let manifest = PQMailManifest {
                msg_id,
                rfc5322_message_id: shared_rfc5322_id.clone(),
                from: MailboxAddr::new(
                    from_id.address.clone(),
                    from_display_name.map(str::to_owned),
                )
                .map_err(|_| Error::IntegrityFailed)?,
                to: to_addrs.clone(),
                cc: cc_addrs.clone(),
                bcc: Some(
                    MailboxAddr::new(bcc_id.address.clone(), None)
                        .map_err(|_| Error::IntegrityFailed)?,
                ),
                sender: None,
                reply_to: vec![],
                subject: subject.to_owned(),
                date_ms: now_ms_val as i64,
                tz_offset_min: None,
                in_reply_to: in_reply_to.map(str::to_owned),
                references: references.to_vec(),
                text_plain: Some(text_plain.to_owned()),
                text_html: text_html.map(str::to_owned),
                parts,
                extra_headers: BTreeMap::new(),
                structured_parts: structured_parts.to_vec(),
            };
            let (envelope_bytes, _) = seal_envelope(
                &manifest,
                &signer,
                &SignManifestOptions {
                    iat: now_secs,
                    ..Default::default()
                },
                &[RecipientTarget {
                    address: bcc_id.address,
                    encryption_key: bcc_key.clone(),
                }],
                AeadAlg::Aes256Gcm,
            )
            .map_err(|_| Error::IntegrityFailed)?;
            let outer_msg_id = format!("<{}@{}>", crate::upload::random_hex(), from_id.domain);
            let raw_eml = build_pqmail_mime(&BuildPqmailMime {
                outer_from: &outer_from,
                outer_to: "undisclosed-recipients:;",
                outer_cc: None,
                outer_date: &rfc5322_date,
                outer_message_id: &outer_msg_id,
                pqmail_key_header,
                envelope_bytes: &envelope_bytes,
                sibling_blobs: &sibling_blobs,
            })
            .map_err(|_| Error::IntegrityFailed)?;
            copies.push(SealedPqmailCopy {
                message_id: shared_rfc5322_id.clone(),
                recipients: vec![bcc_smtp.clone()],
                is_bcc: true,
                msg_id,
                envelope_bytes,
                sibling_blobs,
                raw_eml,
            });
        }

        Ok(copies)
    }

    /// Attempt to open an inbound RFC 1847 / RFC 2387 `PQMail/1` MIME message
    /// against `sender_bundle`, supporting active & retired X-Wing seeds,
    /// `PQMail-AI/1` structured parts, RFC 9921 LTV `evidence_time`, and
    /// outer `From` mismatch detection.
    #[allow(clippy::too_many_arguments)]
    pub fn open_pqmail_mime_message(
        &self,
        raw_eml: &str,
        recipient_smtp: &str,
        sender_bundle: &VerifiedKeyBundle,
        verified_bundle: bool,
        now_secs: i64,
        evidence_time: Option<i64>,
    ) -> Result<OpenedPqmailMessage> {
        let parsed = parse_pqmail_mime(raw_eml).map_err(|_| Error::IntegrityFailed)?;
        self.open_parsed_pqmail_mime_message(
            &parsed,
            recipient_smtp,
            sender_bundle,
            verified_bundle,
            now_secs,
            evidence_time,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn open_parsed_pqmail_mime_message(
        &self,
        parsed: &ParsedPqmailMime,
        recipient_smtp: &str,
        sender_bundle: &VerifiedKeyBundle,
        verified_bundle: bool,
        now_secs: i64,
        evidence_time: Option<i64>,
    ) -> Result<OpenedPqmailMessage> {
        let recipient_id =
            normalize_smtp(recipient_smtp).map_err(|_| dmsg_types::invalid("recipient"))?;
        let priv_keys = self.pqmail_encryption_private_keys()?;

        let verify_opts = ManifestVerifyOptions {
            now: now_secs,
            evidence_time,
            support_ai_ext: true,
        };

        let mut forward_attack = false;
        let mut opened = None;
        for key in &priv_keys {
            match open_envelope(
                &parsed.envelope_bytes,
                &recipient_id.address,
                key,
                sender_bundle,
                verify_opts,
            ) {
                Ok(ok) => {
                    opened = Some(ok);
                    break;
                }
                Err(e) if e.is_surreptitious_forwarding() => forward_attack = true,
                Err(_) => {}
            }
        }
        // `Forbidden` means only a copy re-sealed to a recipient its signed headers omit.
        let opened = opened.ok_or(if forward_attack {
            Error::Forbidden
        } else {
            Error::IntegrityFailed
        })?;

        let mut spoof_warnings = Vec::new();
        let inner_from_id = parse_wire_mailto(&opened.verified.manifest.from.uri)
            .map_err(|_| Error::IntegrityFailed)?;
        if let Some(outer_raw) = parsed.outer_from.as_deref()
            && let Ok(spec) = extract_addr_spec(outer_raw)
            && let Ok(outer_id) = normalize_smtp(spec)
            && !outer_id.same_mailbox(&inner_from_id)
        {
            spoof_warnings.push(super::EmailSpoofWarning::OuterFromMismatch {
                outer_from: format!("{}@{}", outer_id.local, outer_id.domain),
                signed_from: format!("{}@{}", inner_from_id.local, inner_from_id.domain),
            });
        }

        let manifest = &opened.verified.manifest;
        let blob_by_cid: HashMap<&str, &[u8]> = parsed
            .sibling_blobs
            .iter()
            .filter(|b| !b.content_id.is_empty())
            .map(|b| (b.content_id.as_str(), b.ciphertext.as_slice()))
            .collect();
        let mut blob_cache: HashMap<&str, (&EncryptedBlobRef, u64, String, String)> =
            HashMap::new();
        let mut total_attachment_bytes = 0u64;
        let mut attachments = Vec::with_capacity(manifest.parts.len());
        let content_ids = manifest
            .parts
            .iter()
            .map(|part| part.content_id.clone().unwrap_or_default())
            .collect();
        for part in &manifest.parts {
            let filename = part
                .filename
                .clone()
                .unwrap_or_else(|| "attachment.bin".into());
            let (size, sha256_hex, data_b64) = match &part.data {
                PartData::Inline(raw) => {
                    let size = raw.len() as u64;
                    total_attachment_bytes = total_attachment_bytes
                        .checked_add(size)
                        .ok_or(Error::IntegrityFailed)?;
                    ensure(
                        total_attachment_bytes <= MAX_EMAIL_NATIVE_BYTES as u64,
                        Error::IntegrityFailed,
                    )?;
                    (size, hex::encode(*sha256(raw)), b64(raw))
                }
                PartData::Blob(blob_ref) => {
                    if let Some(cid) = &blob_ref.source.mime_cid {
                        let cached = if let Some(entry) = blob_cache.get(cid.as_str()) {
                            ensure(entry.0 == blob_ref.as_ref(), Error::IntegrityFailed)?;
                            entry
                        } else {
                            let ciphertext = blob_by_cid
                                .get(cid.as_str())
                                .ok_or(Error::IntegrityFailed)?;
                            let bytes = open_blob(ciphertext, blob_ref)
                                .map_err(|_| Error::IntegrityFailed)?;
                            let size = bytes.len() as u64;
                            ensure(
                                total_attachment_bytes
                                    .checked_add(size)
                                    .is_some_and(|n| n <= MAX_EMAIL_NATIVE_BYTES as u64),
                                Error::IntegrityFailed,
                            )?;
                            let entry = (
                                blob_ref.as_ref(),
                                size,
                                hex::encode(*sha256(&bytes)),
                                b64(&bytes),
                            );
                            blob_cache.entry(cid.as_str()).or_insert(entry)
                        };
                        total_attachment_bytes = total_attachment_bytes
                            .checked_add(cached.1)
                            .ok_or(Error::IntegrityFailed)?;
                        ensure(
                            total_attachment_bytes <= MAX_EMAIL_NATIVE_BYTES as u64,
                            Error::IntegrityFailed,
                        )?;
                        (cached.1, cached.2.clone(), cached.3.clone())
                    } else {
                        attachments.push(EmailAttachment {
                            filename,
                            content_type: part.content_type.clone(),
                            size: blob_ref.plaintext_size,
                            sha256: String::new(),
                            data_b64: None,
                        });
                        continue;
                    }
                }
            };
            attachments.push(EmailAttachment {
                filename,
                content_type: part.content_type.clone(),
                size,
                sha256: sha256_hex,
                data_b64: Some(data_b64),
            });
        }

        let structured_parts = manifest
            .structured_parts
            .iter()
            .map(|sp| {
                let (data_b64, size) = match &sp.data {
                    PartData::Inline(raw) => (Some(BASE64_STD.encode(raw)), raw.len() as u64),
                    PartData::Blob(b) => (None, b.plaintext_size),
                };
                EmailStructuredPart {
                    schema_uri: sp.schema_uri.clone(),
                    content_type: sp.content_type.clone(),
                    origin_class: origin_class_label(sp.origin_class).to_owned(),
                    intent_hint: sp.intent_hint.clone(),
                    data_b64,
                    size,
                }
            })
            .collect();

        let ai_attribution = EmailAiAttribution {
            subject_kind: subject_kind_label(opened.verified.ai_attribution.subject_kind)
                .to_owned(),
            delegation_ref_hex: opened
                .verified
                .ai_attribution
                .delegation_ref
                .map(hex::encode),
        };

        Ok(OpenedPqmailMessage {
            security_tier: if verified_bundle {
                EmailSecurityTier::PqmailE2eeVerified
            } else {
                EmailSecurityTier::PqmailE2eeTofu
            },
            from: format_mailbox_display(&manifest.from),
            to: manifest.to.iter().map(format_mailbox_display).collect(),
            cc: manifest.cc.iter().map(format_mailbox_display).collect(),
            is_bcc_copy: manifest.bcc.is_some(),
            subject: manifest.subject.clone(),
            date_ms: u64::try_from(manifest.date_ms).unwrap_or(0),
            text: manifest.text_plain.clone().unwrap_or_default(),
            html: manifest.text_html.clone(),
            in_reply_to: manifest.in_reply_to.clone(),
            message_id: manifest.rfc5322_message_id.clone(),
            references: manifest.references.clone(),
            reply_to: manifest
                .reply_to
                .iter()
                .filter_map(|mailbox| parse_wire_mailto(&mailbox.uri).ok())
                .map(|id| format!("{}@{}", id.local, id.domain))
                .collect(),
            content_ids,
            attachments,
            ai_attribution,
            structured_parts,
            spoof_warnings,
        })
    }

    /// Use authenticated MX metadata for Profile 0 admission, including on ordinary SMTP mail.
    pub(super) fn open_inbound_pqmail(
        &self,
        raw: &[u8],
        meta: &serde_json::Value,
        optional_404: bool,
    ) -> Result<Option<OpenedPqmailMessage>> {
        use mail_parser::{HeaderName, MessageParser};
        let Some(message) = MessageParser::new().parse(raw) else {
            return Ok(None);
        };
        let mut from = message
            .from()
            .into_iter()
            .flat_map(|list| list.mailboxes())
            .filter_map(|m| m.address());
        let outer = from.next();
        let single_from = outer.is_some()
            && from.next().is_none()
            && message.headers().all(HeaderName::From).count() == 1;
        let now = (now_ms() / 1000) as i64;
        if single_from && let Some(addr) = outer {
            let mut headers = message.headers().all("PQMail-Key");
            if let Some(key) = headers.next()
                && headers.next().is_none()
                && let Ok(header) = std::str::from_utf8(key.raw_value())
            {
                let dkim = meta["pqmail_dkim_domain"]
                    .as_str()
                    .map(|domain| DkimSummary {
                        valid: true,
                        domain: domain.to_owned(),
                        signed_headers: vec!["from".into(), "pqmail-key".into()],
                    });
                let policy = if optional_404 {
                    DnsPqmailPolicy::Optional
                } else if meta["pqmail_dns_absent"] == true {
                    DnsPqmailPolicy::Absent
                } else {
                    DnsPqmailPolicy::Error
                };
                // Defer only a header covered by the same aligned signature validated by the MX.
                if policy == DnsPqmailPolicy::Error
                    && meta["dmarc_pass"] == true
                    && let Ok(id) = normalize_smtp(addr)
                    && dkim
                        .as_ref()
                        .is_some_and(|sig| sig.domain.eq_ignore_ascii_case(&id.domain))
                    && self.pqmail_get_pin(addr)?.is_none()
                    && let Ok(raw) = parse_pqmail_key_header(header)
                    && let Ok(bundle) = verify_key_bundle(&raw, BundleVerifyOptions::live(now))
                    && bundle.identity.same_mailbox(&id)
                {
                    let key = format!(
                        "{PQMAIL_PENDING_HEADER_PREFIX}{}:{}",
                        id.domain, id.local_hash_hex
                    );
                    self.workspace.put_private(
                        self.keys()?,
                        &key,
                        &serde_bytes::ByteBuf::from(raw),
                    )?;
                }
                // An inadmissible header has no effect on ordinary mail or an existing trusted pin.
                let _ = self.pqmail_accept_profile0_header(
                    header,
                    addr,
                    policy,
                    optional_404.then_some(404),
                    1,
                    meta["dmarc_pass"] == true,
                    dkim.as_ref(),
                    now,
                );
            }
        }
        let Ok(raw_text) = std::str::from_utf8(raw) else {
            return Ok(None);
        };
        if !pqmail_core::smtp::declares_pqmail(raw_text) {
            return Ok(None);
        }
        let sender = outer
            .filter(|_| single_from)
            .ok_or(Error::IntegrityFailed)?;
        let pin = self.pqmail_get_pin(sender)?.ok_or(Error::RekeyRequired)?;
        let wire = BASE64_STD
            .decode(&pin.bundle_cose_b64)
            .map_err(|_| Error::IntegrityFailed)?;
        let received = meta["received_at_ms"]
            .as_u64()
            .filter(|t| *t > 0 && *t <= now_ms().saturating_add(300_000));
        let evidence = received.map(|ms| (ms / 1000) as i64);
        let opts = if evidence.is_some() {
            BundleVerifyOptions::historical(now)
        } else {
            BundleVerifyOptions::live(now)
        };
        let bundle = verify_key_bundle(&wire, opts).map_err(|_| Error::IntegrityFailed)?;
        let parsed = parse_pqmail_mime(raw_text).map_err(|_| Error::IntegrityFailed)?;
        let mut resealed = false;
        for rcpt in meta["rcpt_tos"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str())
        {
            let Ok(id) = normalize_smtp(rcpt) else {
                continue;
            };
            let record = self.load_self_bundle_record(&id)?;
            let published = record
                .and_then(|r| parse_wire_mailto(&r.address).ok())
                .map(|addr| format!("{}@{}", addr.local, addr.domain));
            match self.open_parsed_pqmail_mime_message(
                &parsed,
                published.as_deref().unwrap_or(rcpt),
                &bundle,
                pin.verified,
                now,
                evidence,
            ) {
                Ok(opened) => return Ok(Some(opened)),
                Err(Error::Forbidden) => resealed = true,
                Err(_) => {}
            }
        }
        // `Forbidden` reports a suspected surreptitious forward (PQMail/1 Section 3.3).
        Err(if resealed {
            Error::Forbidden
        } else {
            Error::IntegrityFailed
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{TempDir, unlocked};
    use pqmail_core::ai::{OriginClass, StructuredPart};

    #[tokio::test]
    async fn mx_cold_start_plain_smtp_and_pinned_delivery_use_the_same_mailbox() {
        use serde_json::json;
        let a = TempDir::new();
        let b = TempDir::new();
        let mut alice = unlocked(&a.0, false, None);
        let mut bob = unlocked(&b.0, false, None);
        alice.ensure_email_key_ring(false).unwrap();
        bob.ensure_email_key_ring(false).unwrap();
        let alice_key = alice
            .export_pqmail_key_bundle("Alice@example.org", 3600, None, &[])
            .unwrap();
        let bob_key = bob
            .export_pqmail_key_bundle("Bob@example.net", 3600, None, &[])
            .unwrap();
        let plain = format!(
            "From: Bob@example.net\r\nPQMail-Key: {}\r\nContent-Type: text/plain\r\n\r\nHello",
            bob_key.pqmail_key_header
        );
        let meta =
            json!({"dmarc_pass":true, "pqmail_dkim_domain":"example.net","pqmail_dns_absent":true});
        alice
            .open_inbound_pqmail(plain.as_bytes(), &json!({"dmarc_pass":true}), false)
            .unwrap();
        assert!(alice.pqmail_get_pin("bob@example.net").unwrap().is_none());
        assert!(
            alice
                .open_inbound_pqmail(plain.as_bytes(), &meta, false)
                .unwrap()
                .is_none()
        );
        let other_dir = TempDir::new();
        let other = unlocked(&other_dir.0, false, None);
        let pending = json!({"dmarc_pass":true,"pqmail_dkim_domain":"example.net"});
        other
            .open_inbound_pqmail(plain.as_bytes(), &pending, false)
            .unwrap();
        for (policy, status) in [
            (DnsPqmailPolicy::Directory, Some(404)),
            (DnsPqmailPolicy::Optional, Some(503)),
        ] {
            other
                .accept_pending_header("bob@example.net", policy, status)
                .unwrap();
            assert!(other.pqmail_get_pin("bob@example.net").unwrap().is_none());
        }
        other
            .accept_pending_header("bob@example.net", DnsPqmailPolicy::Optional, Some(404))
            .unwrap();
        assert!(other.pqmail_delivery_key("bob@example.net").is_ok());
        let target = alice.pqmail_delivery_key("bob@example.net").unwrap();
        assert_eq!(target.0, "Bob@example.net");

        // Without an opt-in a privacy alias mails a pinned recipient as plain SMTP too.
        let mut mixed: ComposeEmailInput = serde_json::from_value(
            json!({"from_address":"my-alias@dmsg.net","to":["bob@example.net","taro..yamada@example.org"],
            "text":"private","subject":"test"}),
        )
        .unwrap();
        let plan = alice.plan_recipient_groups(&mixed).unwrap();
        assert!(plan.pqmail_tofu.is_empty() && !plan.requires_plaintext_confirmation);
        assert_eq!(plan.plaintext_smtp.len(), 2);
        // An address outside the PQMail/1 grammar stays plain SMTP instead of failing the send.
        mixed.include_pqmail_key_header = Some(true);
        let err = super::super::send_email(&alice.hold(), mixed)
            .await
            .unwrap_err();
        assert_eq!(err, dmsg_types::invalid("confirm_plaintext_recipients"));

        let input = serde_json::from_value(json!({"to":["bob@example.net"],"subject":"sealed",
            "text":"private","body_format":"markdown","from_display_name":"Doe, Alice (Sales",
            "cloud_attachments":[{"filename":"A & B","content_type":"text/plain","size":4,
                "sha256":"00".repeat(32),"share_url":"https://share.example/report#key","expires_at":0}]}))
        .unwrap();
        let input = super::super::operations::resolve_compose_input(input).unwrap();
        let copies = alice
            .pqmail_outbound_copies(
                &input,
                "Alice@example.org",
                false,
                &[vec![target], vec![], vec![]],
                Some(&alice_key.pqmail_key_header),
            )
            .unwrap();
        let received = json!({"dmarc_pass":true,"pqmail_dkim_domain":"example.org","pqmail_dns_absent":true,
            "received_at_ms":now_ms(),"rcpt_tos":["bob@example.net"]});
        let opened = bob
            .open_inbound_pqmail(copies[0].raw_eml.as_bytes(), &received, false)
            .unwrap()
            .unwrap();
        assert_eq!(
            opened.text,
            "private\n\nA & B\nhttps://share.example/report#key"
        );
        let html = opened.html.as_deref().unwrap();
        assert!(html.contains("<p>private</p>"));
        assert!(html.contains("href=\"https://share.example/report#key\""));
        assert!(html.contains("A &amp; B"));
        assert_eq!(opened.security_tier, EmailSecurityTier::PqmailE2eeTofu);
        assert_eq!(opened.from, "Doe, Alice (Sales <Alice@example.org>");

        // Bob re-seals the signed manifest to an address its headers omit: flagged, not opened.
        let bob_keys = bob.pqmail_encryption_private_keys().unwrap();
        let bob_key = &bob_keys[0];
        let pin = bob.pqmail_get_pin("Alice@example.org").unwrap().unwrap();
        let alice_bundle = verify_key_bundle(
            &BASE64_STD.decode(pin.bundle_cose_b64).unwrap(),
            BundleVerifyOptions::live((now_ms() / 1000) as i64),
        )
        .unwrap();
        let inner = open_envelope(
            &parse_pqmail_mime(&copies[0].raw_eml)
                .unwrap()
                .envelope_bytes,
            "mailto:Bob@example.net",
            bob_key,
            &alice_bundle,
            ManifestVerifyOptions {
                now: (now_ms() / 1000) as i64,
                evidence_time: None,
                support_ai_ext: true,
            },
        )
        .unwrap();
        let resealed = pqmail_core::envelope::seal_signed_manifest_with_mek(
            inner.verified.manifest.msg_id,
            &inner.signed_manifest_bytes,
            &[7; 32],
            &[RecipientTarget {
                address: "mailto:carol@example.net".into(),
                encryption_key: bob_key.public_key(),
            }],
            AeadAlg::Aes256Gcm,
        )
        .unwrap();
        let forwarded = build_pqmail_mime(&BuildPqmailMime {
            outer_from: "<Alice@example.org>",
            outer_to: "carol@example.net",
            outer_cc: None,
            outer_date: &format_rfc5322_utc((now_ms() / 1000) as i64),
            outer_message_id: "<forward@example.org>",
            pqmail_key_header: None,
            envelope_bytes: &resealed,
            sibling_blobs: &[],
        })
        .unwrap();
        let to_carol =
            json!({"dmarc_pass":true,"received_at_ms":now_ms(),"rcpt_tos":["carol@example.net"]});
        assert_eq!(
            bob.open_inbound_pqmail(forwarded.as_bytes(), &to_carol, false)
                .unwrap_err(),
            Error::Forbidden
        );

        let mut pinned = alice.pqmail_get_pin("bob@example.net").unwrap().unwrap();
        pinned.verified = true;
        pinned.pin.verified = true;
        alice
            .workspace
            .put_private(
                alice.keys().unwrap(),
                &pin_storage_key(&normalize_smtp("bob@example.net").unwrap()),
                &pinned,
            )
            .unwrap();
        alice
            .open_inbound_pqmail(plain.as_bytes(), &meta, false)
            .unwrap();
        assert!(
            alice
                .pqmail_get_pin("bob@example.net")
                .unwrap()
                .unwrap()
                .verified
        );
    }

    #[test]
    fn pqmail_bundle_export_rollover_isolated_bcc_and_large_chunk_roundtrip() {
        let alice_dir = TempDir::new();
        let bob_dir = TempDir::new();
        let charlie_dir = TempDir::new();

        let mut alice = unlocked(&alice_dir.0, false, None);
        let mut bob = unlocked(&bob_dir.0, false, None);
        let mut charlie = unlocked(&charlie_dir.0, false, None);

        alice.ensure_email_key_ring(false).unwrap();
        bob.ensure_email_key_ring(false).unwrap();
        charlie.ensure_email_key_ring(false).unwrap();

        // Decision #3: normal address attaches PQMail-Key by default; privacy alias does not.
        assert!(should_attach_pqmail_key_header(false, None));
        assert!(!should_attach_pqmail_key_header(true, None));
        assert!(should_attach_pqmail_key_header(true, Some(true)));
        assert!(!should_attach_pqmail_key_header(false, Some(false)));

        // Export v1 and v2 bundles with automatic rollover_chain (-65541) across key-ring rotation.
        let alice_b1 = alice
            .export_pqmail_key_bundle("alice@dmsg.net", PQMAIL_DEFAULT_BUNDLE_TTL_SECS, None, &[])
            .unwrap();
        assert_eq!(alice_b1.bundle_version, 1);
        let repeat = alice
            .export_pqmail_key_bundle("alice@dmsg.net", PQMAIL_DEFAULT_BUNDLE_TTL_SECS, None, &[])
            .unwrap();
        assert_eq!(alice_b1, repeat);
        alice.ensure_email_key_ring(true).unwrap();
        let alice_b2 = alice
            .export_pqmail_key_bundle("alice@dmsg.net", PQMAIL_DEFAULT_BUNDLE_TTL_SECS, None, &[])
            .unwrap();
        assert_eq!(alice_b2.bundle_version, 2);
        // Rotating the account key ring rotates BOTH X-Wing and PQMail signing keys.
        assert_ne!(alice_b1.signer_kid_hex, alice_b2.signer_kid_hex);
        assert_ne!(alice_b1.encryption_kid_hex, alice_b2.encryption_kid_hex);

        let now_secs = (now_ms() / 1000) as i64;
        let dkim = DkimSummary {
            valid: true,
            domain: "dmsg.net".into(),
            signed_headers: vec!["from".into(), "pqmail-key".into()],
        };
        // Bob bootstraps v1 via Profile 0, then smoothly rolls over to v2 via rollover_chain.
        let pin1 = bob
            .pqmail_accept_profile0_header(
                &alice_b1.pqmail_key_header,
                "alice@dmsg.net",
                DnsPqmailPolicy::Absent,
                None,
                1,
                true,
                Some(&dkim),
                now_secs,
            )
            .unwrap();
        assert!(!pin1.verified);
        let pin2 = bob
            .pqmail_accept_profile0_header(
                &alice_b2.pqmail_key_header,
                "alice@dmsg.net",
                DnsPqmailPolicy::Absent,
                None,
                1,
                true,
                Some(&dkim),
                now_secs,
            )
            .unwrap();
        assert_eq!(pin2.pin.version, 2);

        let bob_enc = bob.pqmail_encryption_private_keys().unwrap()[0].public_key();
        let charlie_enc = charlie.pqmail_encryption_private_keys().unwrap()[0].public_key();

        // Seal To (Bob) + isolated Bcc (Charlie) + 100 KiB chunked blob + PQMail-AI structured part.
        let big_pdf = vec![0x55u8; 100_000];
        let structured = vec![StructuredPart {
            schema_uri: "https://schema.example/receipt/v1".into(),
            content_type: "application/json".into(),
            origin_class: OriginClass::AuthorSigned,
            data: PartData::Inline(br#"{"ok":true}"#.to_vec()),
            intent_hint: Some("receipt".into()),
        }];
        let copies = alice
            .seal_pqmail_batch(
                "alice@dmsg.net",
                Some("Alice"),
                &[("bob@provider-b.example".into(), bob_enc)],
                &[],
                &[("charlie@audit.example".into(), charlie_enc)],
                "PQMail Wave 2 Test",
                "Encrypted body",
                Some("<p>Encrypted HTML</p>"),
                &[("large.pdf", "application/pdf", &big_pdf)],
                &structured,
                Some(&alice_b2.pqmail_key_header),
                None,
                &[],
            )
            .unwrap();
        assert_eq!(copies.len(), 2);
        assert!(!copies[0].is_bcc);
        assert!(copies[1].is_bcc);
        assert_ne!(copies[0].msg_id, copies[1].msg_id);
        let bcc_headers = copies[1].raw_eml.split_once("\r\n\r\n").unwrap().0;
        assert!(!bcc_headers.contains("charlie@audit.example"));
        assert!(bcc_headers.lines().all(|line| line.len() <= 998));
        assert_eq!(copies[0].sibling_blobs.len(), 1);

        let alice_bundle = verify_key_bundle(
            &BASE64_STD.decode(&alice_b2.bundle_cose_b64).unwrap(),
            BundleVerifyOptions::live(now_secs),
        )
        .unwrap();
        assert_eq!(alice_bundle.payload.signing_keys.len(), 2);
        assert!(alice_bundle.payload.signing_keys[0].revoked_at.is_none());
        assert!(alice_bundle.payload.signing_keys[1].revoked_at.is_some());

        // Bob opens To copy cleanly -> is_bcc_copy = false, large chunk decrypted, structured part isolated.
        let bob_opened = bob
            .open_pqmail_mime_message(
                &copies[0].raw_eml,
                "bob@provider-b.example",
                &alice_bundle,
                false,
                now_secs,
                None,
            )
            .unwrap();
        assert_eq!(bob_opened.security_tier, EmailSecurityTier::PqmailE2eeTofu);
        assert!(!bob_opened.is_bcc_copy);
        assert_eq!(bob_opened.attachments.len(), 1);
        assert_eq!(
            unb64(bob_opened.attachments[0].data_b64.as_deref().unwrap()).unwrap(),
            big_pdf
        );
        assert_eq!(bob_opened.structured_parts.len(), 1);
        assert!(bob_opened.spoof_warnings.is_empty());

        // Charlie opens isolated Bcc copy -> is_bcc_copy = true, same RFC 5322 Message-ID.
        let charlie_opened = charlie
            .open_pqmail_mime_message(
                &copies[1].raw_eml,
                "charlie@audit.example",
                &alice_bundle,
                false,
                now_secs,
                None,
            )
            .unwrap();
        assert_eq!(
            charlie_opened.security_tier,
            EmailSecurityTier::PqmailE2eeTofu
        );
        assert!(charlie_opened.is_bcc_copy);
        assert_eq!(charlie_opened.message_id, bob_opened.message_id);

        // Outer From spoofing produces OuterFromMismatch warning.
        let spoofed_eml = copies[0]
            .raw_eml
            .replace("alice@dmsg.net", "boss@spoofed.example");
        let spoof_opened = bob
            .open_pqmail_mime_message(
                &spoofed_eml,
                "bob@provider-b.example",
                &alice_bundle,
                false,
                now_secs,
                None,
            )
            .unwrap();
        assert!(
            spoof_opened
                .spoof_warnings
                .iter()
                .any(|w| matches!(w, super::super::EmailSpoofWarning::OuterFromMismatch { .. }))
        );

        // Mixed-recipient confirmation grouping check.
        let mixed: ComposeEmailInput = serde_json::from_value(serde_json::json!({
            "from_address": "alice@dmsg.net",
            "to": ["bob@dmsg.net", "plain@external.example"],
            "subject": "Mixed",
            "text": "Hi"
        }))
        .unwrap();
        let plan = alice.plan_recipient_groups(&mixed).unwrap();
        assert!(plan.requires_plaintext_confirmation);
        assert!(plan.attaches_pqmail_key_header);
        assert_eq!(plan.dmsg_legacy, vec!["bob@dmsg.net"]);
        assert_eq!(plan.plaintext_smtp, vec!["plain@external.example"]);
    }

    #[tokio::test]
    async fn expired_tofu_pin_surfaces_in_plan_and_clears_only_on_explicit_reset() {
        let a = TempDir::new();
        let b = TempDir::new();
        let mut alice = unlocked(&a.0, false, None);
        let mut bob = unlocked(&b.0, false, None);
        alice.ensure_email_key_ring(false).unwrap();
        bob.ensure_email_key_ring(false).unwrap();

        // Mint an already-expired bundle for bob@gmail.com and pin it locally in alice's store.
        let past_issued = (now_ms() / 1000) as i64 - 7200;
        let past_expires = past_issued + 3600;
        let bob_sk = bob.pqmail_signing_private_key().unwrap();
        let bob_enc = bob.pqmail_encryption_private_keys().unwrap()[0].public_key();
        let payload = KeyBundlePayload {
            address: "mailto:bob@gmail.com".into(),
            bundle_version: 1,
            issued_at: past_issued,
            expires_at: past_expires,
            encryption_keys: vec![bob_enc],
            signing_keys: vec![
                SigningKeyEntry::unrestricted(bob_sk.public_key(), past_issued - 60, None).unwrap(),
            ],
            prev_bundle_hash: None,
            stable_subject_uri: None,
        };
        let wire = sign_key_bundle(&payload, &bob_sk, &[], &[], None, false).unwrap();
        let verified =
            verify_key_bundle(&wire, BundleVerifyOptions::historical(past_issued + 10)).unwrap();
        let id = normalize_smtp("bob@gmail.com").unwrap();
        alice
            .workspace
            .put_private(
                alice.keys().unwrap(),
                &pin_storage_key(&id),
                &PqmailPinRecord {
                    pin: verified.to_pin(false),
                    bundle_cose_b64: BASE64_STD.encode(&wire),
                    verified: false,
                    updated_at_secs: past_issued,
                },
            )
            .unwrap();

        // A directory serving the same expired bundle is no key, not a conflict.
        assert_eq!(
            alice.accept_directory_bundle("bob@gmail.com", &wire),
            Err(Error::PolicyStale)
        );

        // Local plan classifies the expired pin into `expired_pqmail`, never silently plaintext.
        let draft: ComposeEmailInput = serde_json::from_value(serde_json::json!({
            "from_address": "alice@dmsg.net",
            "to": ["bob@gmail.com"],
            "subject": "Follow-up",
            "text": "Are you still on PQMail?"
        }))
        .unwrap();
        let plan = alice.plan_recipient_groups(&draft).unwrap();
        assert_eq!(plan.expired_pqmail, vec!["bob@gmail.com"]);
        assert!(plan.pqmail_tofu.is_empty());
        assert!(plan.plaintext_smtp.is_empty());

        // Sending without explicit confirmation fails closed with confirm_reset_expired_pqmail.
        let err = super::super::send_email(&alice.hold(), draft.clone())
            .await
            .unwrap_err();
        assert_eq!(err, dmsg_types::invalid("confirm_reset_expired_pqmail"));
        assert!(alice.pqmail_get_pin("bob@gmail.com").unwrap().is_some());

        let mut approved = draft.clone();
        approved.reset_expired_pqmail_pins = true;
        approved.confirm_plaintext_recipients = true;
        assert_eq!(
            alice.authorize_email_plan(&approved, &plan),
            Err(Error::VersionConflict)
        );
        approved.delivery_plan_id = Some(plan.delivery_plan_id.clone());
        let mut changed = approved.clone();
        changed.bcc.push("another@example.org".into());
        let changed_plan = alice.plan_recipient_groups(&changed).unwrap();
        assert_eq!(
            alice.authorize_email_plan(&changed, &changed_plan),
            Err(Error::VersionConflict)
        );
        assert!(alice.pqmail_get_pin("bob@gmail.com").unwrap().is_some());
        let mut replaced = payload.clone();
        replaced.bundle_version += 1;
        let wire = sign_key_bundle(&replaced, &bob_sk, &[], &[], None, false).unwrap();
        let bundle =
            verify_key_bundle(&wire, BundleVerifyOptions::historical(past_issued + 10)).unwrap();
        alice
            .workspace
            .put_private(
                alice.keys().unwrap(),
                &pin_storage_key(&id),
                &PqmailPinRecord {
                    pin: bundle.to_pin(false),
                    bundle_cose_b64: BASE64_STD.encode(&wire),
                    verified: false,
                    updated_at_secs: past_issued,
                },
            )
            .unwrap();
        let fresh_plan = alice.plan_recipient_groups(&draft).unwrap();
        assert_eq!(
            alice.authorize_email_plan(&approved, &fresh_plan),
            Err(Error::VersionConflict)
        );
        assert!(alice.pqmail_get_pin("bob@gmail.com").unwrap().is_some());
        approved.delivery_plan_id = Some(fresh_plan.delivery_plan_id.clone());
        alice.authorize_email_plan(&approved, &fresh_plan).unwrap();
        assert!(alice.pqmail_get_pin("bob@gmail.com").unwrap().is_none());
        let after = alice.plan_recipient_groups(&draft).unwrap();
        assert!(after.expired_pqmail.is_empty());
        assert_eq!(after.plaintext_smtp, vec!["bob@gmail.com"]);
    }

    #[test]
    fn directory_bundles_are_due_until_a_handle_bundle_is_synced() {
        let a = TempDir::new();
        let mut alice = unlocked(&a.0, false, None);
        alice.ensure_email_key_ring(false).unwrap();
        let now = (now_ms() / 1000) as i64;
        assert!(alice.synced_directory_bundles_due(now, true).unwrap());
        // An alias bundle is never served by the directory.
        alice
            .export_pqmail_key_bundle("alice.news@dmsg.net", 8 * 3600, None, &[])
            .unwrap();
        assert!(alice.synced_directory_bundles_due(now, true).unwrap());
        alice
            .export_pqmail_key_bundle("alice@dmsg.net", 8 * 3600, None, &[])
            .unwrap();
        assert!(alice.synced_directory_bundles_due(now, true).unwrap());
        let acknowledged = alice
            .prepare_pqmail_key_bundle("alice@dmsg.net", 8 * 3600, None, &[])
            .unwrap();
        alice.commit_prepared_pqmail_bundle(&acknowledged).unwrap();
        assert!(!alice.synced_directory_bundles_due(now, true).unwrap());
        // Its publisher renews at a quarter; another device steps in at an eighth.
        assert!(
            !alice
                .synced_directory_bundles_due(now + 6 * 3600, true)
                .unwrap()
        );
        assert!(
            alice
                .synced_directory_bundles_due(now + 7 * 3600 + 60, true)
                .unwrap()
        );

        alice
            .workspace
            .store
            .set_meta(
                super::super::maintenance::BYOD_PQMAIL_PREFIXES_META,
                &[("acme.example", "sales")],
            )
            .unwrap();
        // A known active BYOD prefix with no synced bundle yet is due on standby even when a handle is published.
        assert!(alice.synced_directory_bundles_due(now, true).unwrap());
        let byod = alice
            .prepare_pqmail_key_bundle("sales@acme.example", 3600, None, &[])
            .unwrap();
        alice.commit_prepared_pqmail_bundle(&byod).unwrap();
        assert!(!alice.synced_directory_bundles_due(now, true).unwrap());
        assert!(
            alice
                .synced_directory_bundles_due(now + 3300, true)
                .unwrap()
        );

        // A standby device that never refreshed BYOD metadata after another device published a BYOD bundle
        // still takes over near expiry, and stops once a newer refresh confirms the prefix was removed.
        alice
            .workspace
            .store
            .set_meta::<Vec<(String, String)>>(
                super::super::maintenance::BYOD_PQMAIL_PREFIXES_META,
                &Vec::new(),
            )
            .unwrap();
        alice
            .workspace
            .store
            .set_meta(
                super::super::maintenance::BYOD_PQMAIL_SYNCED_AT_META,
                &(now - 60),
            )
            .unwrap();
        assert!(!alice.synced_directory_bundles_due(now, true).unwrap());
        assert!(
            alice
                .synced_directory_bundles_due(now + 3300, true)
                .unwrap()
        );
        alice
            .workspace
            .store
            .set_meta(
                super::super::maintenance::BYOD_PQMAIL_SYNCED_AT_META,
                &(now + 60),
            )
            .unwrap();
        assert!(
            !alice
                .synced_directory_bundles_due(now + 3300, true)
                .unwrap()
        );
    }

    #[test]
    fn retired_signing_keys_keep_the_header_within_profile0_limit() {
        let a = TempDir::new();
        let mut alice = unlocked(&a.0, false, None);
        alice.ensure_email_key_ring(false).unwrap();
        // Keys of generations no bundle listed never signed mail and stay out.
        alice.ensure_email_key_ring(true).unwrap();
        for rotations in 0..4 {
            let exported = alice
                .export_pqmail_key_bundle("alice@example.org", 3600, None, &[])
                .unwrap();
            let bundle = verify_key_bundle(
                &BASE64_STD.decode(&exported.bundle_cose_b64).unwrap(),
                BundleVerifyOptions::live((now_ms() / 1000) as i64),
            )
            .unwrap();
            assert_eq!(
                bundle.payload.signing_keys.len(),
                1 + rotations.min(MAX_RETIRED_SIGNING_KEYS)
            );
            let header = exported.outbound_header().unwrap();
            assert!(header.len() <= 48 * 1024);
            let transported = verify_key_bundle(
                &parse_pqmail_key_header(&header).unwrap(),
                BundleVerifyOptions::live((now_ms() / 1000) as i64),
            )
            .unwrap();
            if rotations > 0 {
                assert!(!transported.rollover_chain.is_empty());
            }
            alice.ensure_email_key_ring(true).unwrap();
        }
    }

    #[test]
    fn prepared_bundle_does_not_persist_until_committed_and_adopts_live_directory_bundle() {
        let a = TempDir::new();
        let b = TempDir::new();
        let c_dir = TempDir::new();
        let mut dev_a = unlocked(&a.0, false, None);
        let mut dev_b = unlocked(&b.0, false, None);
        let foreign = unlocked(&c_dir.0, false, None);

        // Both admin devices share the same synced email key ring (gen 1).
        let (ring, _) = dev_a.ensure_email_key_ring(false).unwrap();
        let ring_id = super::super::email_key_object(&dev_b.account().unwrap().id.to_string());
        dev_b
            .write(
                EMAIL_KEY_KIND,
                ring_id,
                None,
                false,
                &canonical(&ring),
                None,
            )
            .unwrap();
        let mut foreign = foreign;
        foreign.ensure_email_key_ring(false).unwrap();

        // Preparing a bundle does not pollute local private KV or synced SelfBundleRecord objects.
        let id = normalize_smtp("alice@dmsg.net").unwrap();
        let candidate_b = dev_b
            .prepare_pqmail_key_bundle("alice@dmsg.net", PQMAIL_DEFAULT_BUNDLE_TTL_SECS, None, &[])
            .unwrap();
        assert!(!candidate_b.is_reused());
        assert!(dev_b.load_self_bundle_record(&id).unwrap().is_none());
        assert!(
            dev_b
                .workspace
                .store
                .objects_of_kind(PQMAIL_SELF_BUNDLE_KIND)
                .unwrap()
                .is_empty()
        );

        // Device A wins directory publication and commits v1.
        let winning_a = dev_a
            .prepare_pqmail_key_bundle("alice@dmsg.net", PQMAIL_DEFAULT_BUNDLE_TTL_SECS, None, &[])
            .unwrap();
        dev_a.commit_prepared_pqmail_bundle(&winning_a).unwrap();
        let wire_a = BASE64_STD
            .decode(&winning_a.exported.bundle_cose_b64)
            .unwrap();

        // Device B rejects foreign-signed bundles and mismatched addresses.
        let foreign_bundle = foreign
            .export_pqmail_key_bundle("alice@dmsg.net", PQMAIL_DEFAULT_BUNDLE_TTL_SECS, None, &[])
            .unwrap();
        let foreign_wire = BASE64_STD.decode(&foreign_bundle.bundle_cose_b64).unwrap();
        assert_eq!(
            dev_b.adopt_published_pqmail_bundle("alice@dmsg.net", &foreign_wire),
            Err(Error::IntegrityFailed)
        );
        assert_eq!(
            dev_b.adopt_published_pqmail_bundle("other@dmsg.net", &wire_a),
            Err(Error::IntegrityFailed)
        );

        // Device B adopts Device A's winning v1 from the directory; next prepare reuses it.
        let adopted = dev_b
            .adopt_published_pqmail_bundle("alice@dmsg.net", &wire_a)
            .unwrap();
        assert_eq!(adopted.bundle_version, 1);
        assert_eq!(
            adopted.payload_sha256_hex,
            winning_a.exported.payload_sha256_hex
        );
        let reused = dev_b
            .prepare_pqmail_key_bundle("alice@dmsg.net", PQMAIL_DEFAULT_BUNDLE_TTL_SECS, None, &[])
            .unwrap();
        assert!(reused.is_reused());
        assert_eq!(
            reused.exported.payload_sha256_hex,
            winning_a.exported.payload_sha256_hex
        );

        // After rotating the key ring to gen 2, Device B chains v2 directly off Device A's v1
        // so an external peer that pinned A's v1 verifies v2 without conflict.
        dev_b.ensure_email_key_ring(true).unwrap();
        let next_v2 = dev_b
            .prepare_pqmail_key_bundle("alice@dmsg.net", PQMAIL_DEFAULT_BUNDLE_TTL_SECS, None, &[])
            .unwrap();
        assert!(!next_v2.is_reused());
        assert_eq!(next_v2.exported.bundle_version, 2);
        dev_b.commit_prepared_pqmail_bundle(&next_v2).unwrap();
        let wire_v2 = BASE64_STD
            .decode(&next_v2.exported.bundle_cose_b64)
            .unwrap();

        // External peer pins A's v1, then seamlessly upgrades to B's v2 via rollover_chain.
        let peer_dir = TempDir::new();
        let peer = unlocked(&peer_dir.0, false, None);
        peer.accept_directory_bundle("alice@dmsg.net", &wire_a)
            .unwrap();
        peer.accept_directory_bundle("alice@dmsg.net", &wire_v2)
            .unwrap();
        let upgraded = peer.pqmail_get_pin("alice@dmsg.net").unwrap().unwrap();
        assert_eq!(upgraded.pin.version, 2);

        // Clearing by `@handle` form removes the pin stored under `alice@dmsg.net`.
        assert!(peer.pqmail_clear_pin("@alice").unwrap());
        assert!(peer.pqmail_get_pin("alice@dmsg.net").unwrap().is_none());
    }

    #[tokio::test]
    async fn accept_directory_bundle_preserves_verified_pin_and_skips_noop_writes() {
        let sender_dir = TempDir::new();
        let peer_dir = TempDir::new();
        let mut sender = unlocked(&sender_dir.0, false, None);
        let peer = unlocked(&peer_dir.0, false, None);
        sender.ensure_email_key_ring(false).unwrap();
        let v1 = sender
            .prepare_pqmail_key_bundle(
                "alice@example.org",
                PQMAIL_DEFAULT_BUNDLE_TTL_SECS,
                None,
                &[],
            )
            .unwrap();
        sender.commit_prepared_pqmail_bundle(&v1).unwrap();
        let wire_v1 = BASE64_STD.decode(&v1.exported.bundle_cose_b64).unwrap();

        peer.accept_directory_bundle("alice@example.org", &wire_v1)
            .unwrap();
        // Identical unverified bundle is a no-op.
        let key = pin_storage_key(&normalize_smtp("alice@example.org").unwrap());
        let mut pin = peer.pqmail_get_pin("alice@example.org").unwrap().unwrap();
        pin.updated_at_secs -= 1;
        peer.workspace
            .put_private(peer.keys().unwrap(), &key, &pin)
            .unwrap();
        peer.accept_directory_bundle("alice@example.org", &wire_v1)
            .unwrap();
        let after = peer.pqmail_get_pin("alice@example.org").unwrap().unwrap();
        assert_eq!(after.updated_at_secs, pin.updated_at_secs);

        // Promote the pin to verified and verify refreshing the same bundle never downgrades it.
        pin.verified = true;
        pin.pin.verified = true;
        peer.workspace
            .put_private(peer.keys().unwrap(), &key, &pin)
            .unwrap();
        peer.accept_directory_bundle("alice@example.org", &wire_v1)
            .unwrap();
        let after = peer.pqmail_get_pin("alice@example.org").unwrap().unwrap();
        assert!(after.verified);
        assert!(after.pin.verified);
        assert_eq!(after.updated_at_secs, pin.updated_at_secs);

        // A newer version without a directory proof is still rejected.
        sender.ensure_email_key_ring(true).unwrap();
        let v2 = sender
            .prepare_pqmail_key_bundle(
                "alice@example.org",
                PQMAIL_DEFAULT_BUNDLE_TTL_SECS,
                None,
                &[],
            )
            .unwrap();
        let wire_v2 = BASE64_STD.decode(&v2.exported.bundle_cose_b64).unwrap();
        assert_eq!(
            peer.accept_directory_bundle("alice@example.org", &wire_v2),
            Err(Error::IntegrityFailed)
        );
    }

    #[tokio::test]
    async fn bcc_copies_seal_independent_sibling_blobs() {
        let alice_dir = TempDir::new();
        let bob_dir = TempDir::new();
        let carol_dir = TempDir::new();
        let dave_dir = TempDir::new();
        let mut alice = unlocked(&alice_dir.0, false, None);
        let mut bob = unlocked(&bob_dir.0, false, None);
        let mut carol = unlocked(&carol_dir.0, false, None);
        let mut dave = unlocked(&dave_dir.0, false, None);
        for c in [&mut alice, &mut bob, &mut carol, &mut dave] {
            c.ensure_email_key_ring(false).unwrap();
        }
        let bob_pub = bob.pqmail_encryption_private_keys().unwrap()[0].public_key();
        let carol_pub = carol.pqmail_encryption_private_keys().unwrap()[0].public_key();
        let dave_pub = dave.pqmail_encryption_private_keys().unwrap()[0].public_key();
        let big = vec![0xab; PQMAIL_INLINE_PART_LIMIT + 1024];

        let copies = alice
            .seal_pqmail_batch(
                "alice@example.org",
                Some("Alice"),
                &[("bob@example.net".to_owned(), bob_pub)],
                &[],
                &[
                    ("carol@example.net".to_owned(), carol_pub),
                    ("dave@example.net".to_owned(), dave_pub),
                ],
                "Secret",
                "body",
                None,
                &[("file.bin", "application/octet-stream", &big)],
                &[],
                None,
                None,
                &[],
            )
            .unwrap();
        assert_eq!(copies.len(), 3);
        let cids: Vec<&str> = copies
            .iter()
            .map(|c| c.sibling_blobs[0].content_id.as_str())
            .collect();
        assert_ne!(cids[0], cids[1]);
        assert_ne!(cids[0], cids[2]);
        assert_ne!(cids[1], cids[2]);
        assert_ne!(
            copies[0].sibling_blobs[0].ciphertext,
            copies[1].sibling_blobs[0].ciphertext
        );
        assert_ne!(
            copies[1].sibling_blobs[0].ciphertext,
            copies[2].sibling_blobs[0].ciphertext
        );

        let alice_bundle = alice
            .prepare_pqmail_key_bundle(
                "alice@example.org",
                PQMAIL_DEFAULT_BUNDLE_TTL_SECS,
                None,
                &[],
            )
            .unwrap();
        let alice_wire = BASE64_STD
            .decode(&alice_bundle.exported.bundle_cose_b64)
            .unwrap();
        let now_secs = (now_ms() / 1000) as i64;
        let verified_alice =
            verify_key_bundle(&alice_wire, BundleVerifyOptions::live(now_secs)).unwrap();
        let opened_carol = carol
            .open_pqmail_mime_message(
                &copies[1].raw_eml,
                "carol@example.net",
                &verified_alice,
                false,
                now_secs,
                None,
            )
            .unwrap();
        assert_eq!(opened_carol.attachments[0].size, big.len() as u64);
    }

    #[tokio::test]
    async fn multi_key_open_preserves_surreptitious_forwarding_error() {
        let alice_dir = TempDir::new();
        let carol_dir = TempDir::new();
        let mut alice = unlocked(&alice_dir.0, false, None);
        let mut carol = unlocked(&carol_dir.0, false, None);
        alice.ensure_email_key_ring(false).unwrap();
        carol.ensure_email_key_ring(false).unwrap();
        // Rotate so Carol has >= 2 encryption keys (active first, retired second).
        carol.ensure_email_key_ring(true).unwrap();
        let carol_keys = carol.pqmail_encryption_private_keys().unwrap();
        assert!(carol_keys.len() >= 2);

        let alice_bundle = alice
            .prepare_pqmail_key_bundle(
                "alice@example.org",
                PQMAIL_DEFAULT_BUNDLE_TTL_SECS,
                None,
                &[],
            )
            .unwrap();
        let alice_wire = BASE64_STD
            .decode(&alice_bundle.exported.bundle_cose_b64)
            .unwrap();
        let now_secs = (now_ms() / 1000) as i64;
        let verified_alice =
            verify_key_bundle(&alice_wire, BundleVerifyOptions::live(now_secs)).unwrap();
        let signer = alice.pqmail_signing_private_key().unwrap();

        let manifest = PQMailManifest {
            msg_id: [9u8; 16],
            rfc5322_message_id: "<fwd@example.org>".into(),
            from: MailboxAddr::new("mailto:alice@example.org", None).unwrap(),
            to: vec![MailboxAddr::new("mailto:bob@example.net", None).unwrap()],
            cc: vec![],
            bcc: None,
            sender: None,
            reply_to: vec![],
            subject: "Private".into(),
            date_ms: now_secs * 1000,
            tz_offset_min: None,
            in_reply_to: None,
            references: vec![],
            text_plain: Some("for bob only".into()),
            text_html: None,
            parts: vec![],
            extra_headers: BTreeMap::new(),
            structured_parts: vec![],
        };
        // Seal to Bob, extract the signed manifest, then re-seal to Carol's FIRST key so the
        // second (retired) key fails afterward with a non-forwarding error.
        let bob_enc =
            EncryptionPrivateKey::generate(pqmail_core::akp::EncryptionAlg::XWing).unwrap();
        let (orig_bytes, _) = seal_envelope(
            &manifest,
            &signer,
            &SignManifestOptions {
                iat: now_secs,
                ..Default::default()
            },
            &[RecipientTarget {
                address: "mailto:bob@example.net".into(),
                encryption_key: bob_enc.public_key(),
            }],
            AeadAlg::Aes256Gcm,
        )
        .unwrap();
        let opened_bob = open_envelope(
            &orig_bytes,
            "mailto:bob@example.net",
            &bob_enc,
            &verified_alice,
            ManifestVerifyOptions::live(now_secs),
        )
        .unwrap();
        let env_bytes = pqmail_core::envelope::seal_signed_manifest_with_mek(
            manifest.msg_id,
            &opened_bob.signed_manifest_bytes,
            &[7u8; 32],
            &[RecipientTarget {
                address: "mailto:carol@example.net".into(),
                encryption_key: carol_keys[0].public_key(),
            }],
            AeadAlg::Aes256Gcm,
        )
        .unwrap();
        let eml = build_pqmail_mime(&BuildPqmailMime {
            outer_from: "<alice@example.org>",
            outer_to: "carol@example.net",
            outer_cc: None,
            outer_date: &format_rfc5322_utc(now_secs),
            outer_message_id: "<outer-fwd@example.org>",
            pqmail_key_header: None,
            envelope_bytes: &env_bytes,
            sibling_blobs: &[],
        })
        .unwrap();

        assert_eq!(
            carol
                .open_pqmail_mime_message(
                    &eml,
                    "carol@example.net",
                    &verified_alice,
                    false,
                    now_secs,
                    None,
                )
                .unwrap_err(),
            Error::Forbidden
        );
    }

    #[tokio::test]
    async fn duplicate_blob_cid_respects_total_attachment_budget() {
        let alice_dir = TempDir::new();
        let bob_dir = TempDir::new();
        let mut alice = unlocked(&alice_dir.0, false, None);
        let mut bob = unlocked(&bob_dir.0, false, None);
        alice.ensure_email_key_ring(false).unwrap();
        bob.ensure_email_key_ring(false).unwrap();
        let bob_pub = bob.pqmail_encryption_private_keys().unwrap()[0].public_key();

        let alice_bundle = alice
            .prepare_pqmail_key_bundle(
                "alice@example.org",
                PQMAIL_DEFAULT_BUNDLE_TTL_SECS,
                None,
                &[],
            )
            .unwrap();
        let alice_wire = BASE64_STD
            .decode(&alice_bundle.exported.bundle_cose_b64)
            .unwrap();
        let now_secs = (now_ms() / 1000) as i64;
        let verified_alice =
            verify_key_bundle(&alice_wire, BundleVerifyOptions::live(now_secs)).unwrap();
        let signer = alice.pqmail_signing_private_key().unwrap();

        let cid = "blob-0-big@example.org".to_owned();
        let chunk = vec![0x33; 1024 * 1024];
        let (ct, blob_ref) = seal_blob(
            &chunk,
            AeadAlg::Aes256Gcm,
            MIN_CHUNK_SIZE,
            BlobSource {
                mime_cid: Some(cid.clone()),
                https_locators: vec![],
            },
        )
        .unwrap();
        let part = MailPart {
            disposition: ContentDisposition::Attachment,
            content_type: "application/octet-stream".into(),
            filename: Some("big.bin".into()),
            content_id: None,
            data: PartData::Blob(Box::new(blob_ref)),
        };
        let repeat_over_budget = (MAX_EMAIL_NATIVE_BYTES / chunk.len()) + 1;
        let manifest = PQMailManifest {
            msg_id: [0x11; 16],
            rfc5322_message_id: "<bomb@example.org>".into(),
            from: MailboxAddr::new("mailto:alice@example.org", None).unwrap(),
            to: vec![MailboxAddr::new("mailto:bob@example.net", None).unwrap()],
            cc: vec![],
            bcc: None,
            sender: None,
            reply_to: vec![],
            subject: "Dup blob".into(),
            date_ms: now_secs * 1000,
            tz_offset_min: None,
            in_reply_to: None,
            references: vec![],
            text_plain: Some("hi".into()),
            text_html: None,
            parts: vec![part; repeat_over_budget],
            extra_headers: BTreeMap::new(),
            structured_parts: vec![],
        };
        let (env_bytes, _) = seal_envelope(
            &manifest,
            &signer,
            &SignManifestOptions {
                iat: now_secs,
                ..Default::default()
            },
            &[RecipientTarget {
                address: "mailto:bob@example.net".into(),
                encryption_key: bob_pub,
            }],
            AeadAlg::Aes256Gcm,
        )
        .unwrap();
        let eml = build_pqmail_mime(&BuildPqmailMime {
            outer_from: "<alice@example.org>",
            outer_to: "bob@example.net",
            outer_cc: None,
            outer_date: &format_rfc5322_utc(now_secs),
            outer_message_id: "<outer-bomb@example.org>",
            pqmail_key_header: None,
            envelope_bytes: &env_bytes,
            sibling_blobs: &[MimeBlobPart {
                content_id: cid,
                ciphertext: ct,
            }],
        })
        .unwrap();

        assert_eq!(
            bob.open_pqmail_mime_message(
                &eml,
                "bob@example.net",
                &verified_alice,
                false,
                now_secs,
                None,
            )
            .unwrap_err(),
            Error::IntegrityFailed
        );
    }
}
