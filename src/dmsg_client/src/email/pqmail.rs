//! `PQMail/1` (Draft v0.5) client integration for `dmsg_client`:
//! - Exporting signed `PQMailKeyBundle` with composite `MLDSA65-Ed25519-SHA512`
//!   (`-65550`), `rollover_chain` (`-65541`), and optional `pqmail-icp-state/1`
//!   proof.
//! - Per-address Profile 0 `PQMail-Key` header policy (normal addresses enabled
//!   by default; privacy aliases opt-in).
//! - Local LDK-sealed TOFU/verified `PQMailKeyBundle` pin store with rollback,
//!   rollover, and anti-downgrade enforcement.
//! - Mixed-recipient delivery grouping with plaintext confirmation detection.
//! - Dual-format (`PQMail/1` + legacy `dmsg-email/1`) opening, isolated single-
//!   recipient Bcc sealing, chunked AEAD attachments, and `PQMail-AI/1`
//!   structured-part separation.

use super::{
    ComposeEmailInput, EmailAiAttribution, EmailAttachment, EmailSecurityTier,
    EmailStructuredPart,
    operations::{extract_dmsg_handle_candidate, is_external_email_address},
    parse_account_recipient,
};
use crate::client::Client;
use crate::codec::{b64, sha256, unb64};
use crate::now_ms;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use dmsg_protocol::pqmail_icp::{IcpTrustRoot, verify_icp_key_bundle};
use dmsg_types::{Error, Result, ensure};
use pqmail_core::{
    ai::SubjectKind,
    akp::{AeadAlg, AkpPublicKey},
    bundle::{
        BundlePin, BundleVerifyOptions, DirectoryProofStatus, KeyBundlePayload, RolloverLink,
        SigningKeyEntry, TrustProof, VerifiedKeyBundle, check_bundle_update, sign_key_bundle,
        verify_key_bundle,
    },
    crypto::EncryptionPrivateKey,
    discovery::{DkimSummary, DnsPqmailPolicy, Profile0Context, allow_profile0_header},
    envelope::{
        BlobSource, ContentDisposition, MailPart, MailboxAddr, ManifestVerifyOptions,
        PQMailManifest, PartData, RecipientTarget, SignManifestOptions, open_envelope,
        seal_envelope,
    },
    identity::{MailboxIdentity, normalize_smtp, parse_wire_mailto},
    sign::SigningPrivateKey,
    smtp::{
        BuildPqmailMime, MimeBlobPart, build_pqmail_mime, extract_addr_spec,
        format_pqmail_key_header, is_pqmail_mime, parse_pqmail_key_header, parse_pqmail_mime,
    },
    stream::{MIN_CHUNK_SIZE, open_blob, seal_blob},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Inline attachment ceiling before using chunked AEAD encrypted blobs (`64 KiB`).
pub const PQMAIL_INLINE_PART_LIMIT: usize = 64 * 1024;

/// Default `PQMailKeyBundle` validity period (`30 days` in seconds).
pub const PQMAIL_DEFAULT_BUNDLE_TTL_SECS: i64 = 30 * 86_400;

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

/// Persisted self-bundle metadata used to generate `rollover_chain` links on rotation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct SelfBundleRecord {
    address: String,
    bundle_version: u64,
    payload_sha256: [u8; 32],
    signer_kid: [u8; 32],
    rollover_history: Vec<RolloverLink>,
}

/// Recipient security-delivery grouping produced before sending a mixed email.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecipientDeliveryPlan {
    /// Recipients reachable via `PQMail/1` with verified directory/ICP proof (`pqmail_e2ee_verified`).
    pub pqmail_verified: Vec<String>,
    /// Recipients reachable via `PQMail/1` TOFU (`pqmail_e2ee_tofu`).
    pub pqmail_tofu: Vec<String>,
    /// Internal dMsg recipients using legacy `dmsg-email/1` E2EE.
    pub dmsg_legacy: Vec<String>,
    /// External SMTP recipients with no known E2EE key (transport TLS/plaintext only).
    pub plaintext_smtp: Vec<String>,
    /// True when E2EE recipients and plaintext SMTP recipients are mixed in the same draft
    /// and explicit sender confirmation is required before downgrading the plaintext group.
    pub requires_plaintext_confirmation: bool,
    /// True when the sender address will attach a Profile 0 `PQMail-Key` header on outbound SMTP.
    pub attaches_pqmail_key_header: bool,
}

/// One sealed `PQMail/1` copy (either the shared To/Cc envelope or one isolated Bcc envelope).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SealedPqmailCopy {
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

fn pin_storage_key(id: &MailboxIdentity) -> String {
    format!("{PQMAIL_PIN_PREFIX}{}:{}", id.domain, id.local_hash_hex)
}

fn self_bundle_storage_key(id: &MailboxIdentity) -> String {
    format!("{PQMAIL_SELF_BUNDLE_PREFIX}{}:{}", id.domain, id.local_hash_hex)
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

fn format_rfc5322_utc(unix_secs: i64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let secs = unix_secs.max(0);
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    let dow = DAYS[(days % 7) as usize];
    // Howard Hinnant's civil_from_days algorithm.
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!(
        "{dow}, {day:02} {} {year:04} {hour:02}:{min:02}:{sec:02} +0000",
        MONTHS[(month - 1) as usize]
    )
}

impl Client {
    /// Derive this device's `PQMail/1` signing private key (`MLDSA65-Ed25519-SHA512`
    /// composite when ML-DSA-65 is enrolled on the device).
    pub fn pqmail_signing_private_key(&self) -> Result<SigningPrivateKey> {
        let keys = self.keys()?;
        let pq_seed = keys.pq_signing.as_deref().ok_or(Error::RekeyRequired)?;
        Ok(SigningPrivateKey::Composite {
            mldsa65_seed: *pq_seed,
            ed25519_seed: *keys.signing,
        })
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

    /// Export a signed Tag 18 `PQMailKeyBundle` for `smtp_address` (e.g. `alice@dmsg.net`),
    /// automatically appending a `rollover_chain` link when rotating from a previously
    /// exported bundle on this device, and attaching an optional `pqmail-icp-state/1` proof.
    pub fn export_pqmail_key_bundle(
        &self,
        smtp_address: &str,
        ttl_secs: i64,
        prior_signer: Option<&SigningPrivateKey>,
        icp_proof: Option<TrustProof>,
        extra_signing_keys: &[SigningKeyEntry],
    ) -> Result<ExportedPqmailKeyBundle> {
        let account = self.account()?;
        let id = normalize_smtp(smtp_address).map_err(|_| dmsg_types::invalid("email address"))?;
        let signer = self.pqmail_signing_private_key()?;
        let enc_keys = self.pqmail_encryption_private_keys()?;
        let active_enc_pub = enc_keys[0].public_key();
        let now_secs = i64::try_from(now_ms() / 1000).map_err(|_| Error::IntegrityFailed)?;
        let ttl = ttl_secs.max(3600);

        let storage_key = self_bundle_storage_key(&id);
        let prev_record: Option<SelfBundleRecord> =
            self.workspace.private(self.keys()?, &storage_key)?;
        let bundle_version = prev_record
            .as_ref()
            .map_or(1, |r| r.bundle_version.saturating_add(1));
        let prev_bundle_hash = prev_record.as_ref().map(|r| r.payload_sha256);

        let signer_pub = signer.public_key();
        let signer_kid = signer_pub.kid();

        let mut signing_keys = vec![
            SigningKeyEntry::unrestricted(signer_pub, now_secs - 60, None)
                .map_err(|_| Error::IntegrityFailed)?,
        ];
        for extra in extra_signing_keys {
            if extra.kid != signer_kid {
                signing_keys.push(extra.clone());
            }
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
            let endorsing_signer = prior_signer.unwrap_or(&signer);
            if endorsing_signer.public_key().kid() == prev.signer_kid {
                let link = RolloverLink::sign(
                    &id.address,
                    prev.bundle_version,
                    prev.payload_sha256,
                    bundle_version,
                    next_payload_sha256,
                    signer_kid,
                    now_secs,
                    endorsing_signer,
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

        let proofs: Vec<TrustProof> = icp_proof.into_iter().collect();
        let wire = sign_key_bundle(&payload, &signer, &proofs, &rollover_chain, None, false)
            .map_err(|_| Error::IntegrityFailed)?;

        let new_record = SelfBundleRecord {
            address: id.address.clone(),
            bundle_version,
            payload_sha256: next_payload_sha256,
            signer_kid,
            rollover_history: rollover_chain,
        };
        self.workspace
            .put_private(self.keys()?, &storage_key, &new_record)?;

        let well_known_path = id.well_known_path();
        Ok(ExportedPqmailKeyBundle {
            address: id.address,
            well_known_path,
            bundle_version,
            signer_kid_hex: hex::encode(signer_kid),
            encryption_kid_hex: hex::encode(active_enc_pub.kid()),
            payload_sha256_hex: hex::encode(next_payload_sha256),
            bundle_cose_b64: BASE64_STD.encode(&wire),
            pqmail_key_header: format_pqmail_key_header(&wire),
        })
    }

    /// Look up a locally pinned `PQMail/1` key bundle for an SMTP address.
    pub fn pqmail_get_pin(&self, smtp_address: &str) -> Result<Option<PqmailPinRecord>> {
        let id = normalize_smtp(smtp_address).map_err(|_| dmsg_types::invalid("email address"))?;
        self.workspace.private(self.keys()?, &pin_storage_key(&id))
    }

    /// Verify and pin a `PQMailKeyBundle` authenticated via `pqmail-icp-state/1`
    /// (`pqmail_e2ee_verified`), enforcing rollback protection against any prior pin.
    pub fn pqmail_accept_icp_bundle(
        &self,
        smtp_address: &str,
        bundle_cose: &[u8],
        trust: &IcpTrustRoot,
        now_ms_val: u64,
    ) -> Result<PqmailPinRecord> {
        let id = normalize_smtp(smtp_address).map_err(|_| dmsg_types::invalid("email address"))?;
        let existing = self.pqmail_get_pin(smtp_address)?;
        let prior_pin = existing.as_ref().map(|r| &r.pin);
        let verified = verify_icp_key_bundle(bundle_cose, smtp_address, trust, now_ms_val, prior_pin)?;
        let rec = PqmailPinRecord {
            pin: verified.bundle_pin,
            bundle_cose_b64: BASE64_STD.encode(bundle_cose),
            verified: true,
            updated_at_secs: (now_ms_val / 1000) as i64,
        };
        self.workspace
            .put_private(self.keys()?, &pin_storage_key(&id), &rec)?;
        Ok(rec)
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

    /// Partition compose recipients into `PQMail/1` verified, `PQMail/1` TOFU,
    /// legacy `dmsg-email/1`, and plaintext SMTP groups, indicating whether
    /// mixed-recipient plaintext confirmation is required.
    pub fn plan_recipient_groups(&self, input: &ComposeEmailInput) -> Result<RecipientDeliveryPlan> {
        let explicit_from = input
            .from_address
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase());
        let is_privacy_alias = explicit_from
            .as_deref()
            .and_then(|addr| addr.strip_suffix("@dmsg.net"))
            .is_some_and(|local| local.contains('-') || local.contains('.'));

        let mut plan = RecipientDeliveryPlan {
            attaches_pqmail_key_header: should_attach_pqmail_key_header(
                is_privacy_alias,
                input.include_pqmail_key_header,
            ),
            ..Default::default()
        };

        for raw in input.to.iter().chain(&input.cc).chain(&input.bcc) {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if is_external_email_address(trimmed)
                || (is_privacy_alias && trimmed.contains('@') && !trimmed.starts_with('@'))
            {
                if let Ok(Some(pin)) = self.pqmail_get_pin(trimmed) {
                    if pin.verified {
                        plan.pqmail_verified.push(trimmed.to_owned());
                    } else {
                        plan.pqmail_tofu.push(trimmed.to_owned());
                    }
                } else {
                    plan.plaintext_smtp.push(trimmed.to_owned());
                }
            } else if parse_account_recipient(&trimmed.to_ascii_lowercase()).is_some()
                || extract_dmsg_handle_candidate(trimmed).is_some()
            {
                // Internal dMsg peer: prefer PQMail/1 verified pin if cached, otherwise legacy dmsg-email/1.
                let smtp_candidate = if trimmed.contains('@') && !trimmed.starts_with('@') {
                    trimmed.to_owned()
                } else {
                    format!("{}@dmsg.net", trimmed.trim_start_matches('@'))
                };
                if let Ok(Some(pin)) = self.pqmail_get_pin(&smtp_candidate) {
                    if pin.verified {
                        plan.pqmail_verified.push(trimmed.to_owned());
                    } else {
                        plan.pqmail_tofu.push(trimmed.to_owned());
                    }
                } else {
                    plan.dmsg_legacy.push(trimmed.to_owned());
                }
            } else {
                plan.plaintext_smtp.push(trimmed.to_owned());
            }
        }

        let has_e2ee = !plan.pqmail_verified.is_empty()
            || !plan.pqmail_tofu.is_empty()
            || !plan.dmsg_legacy.is_empty();
        plan.requires_plaintext_confirmation = has_e2ee && !plan.plaintext_smtp.is_empty();
        Ok(plan)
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

        let mut parts = Vec::with_capacity(attachments.len());
        let mut sibling_blobs = Vec::new();
        for (idx, &(filename, content_type, data)) in attachments.iter().enumerate() {
            let part_data = if data.len() <= PQMAIL_INLINE_PART_LIMIT {
                PartData::Inline(data.to_vec())
            } else {
                let cid = format!("blob-{idx}-{}@{}", crate::upload::random_hex(), from_id.domain);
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

        let outer_from = match from_display_name.filter(|s| !s.trim().is_empty()) {
            Some(name) => format!("{name} <{from_smtp}>"),
            None => format!("<{from_smtp}>"),
        };

        let mut copies = Vec::new();

        // 1. Primary shared To/Cc envelope (Manifest.bcc = None).
        if !to_targets.is_empty() || !cc_targets.is_empty() {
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
                parts: parts.clone(),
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
                cc_targets[0].0.clone()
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
                recipients: to_targets
                    .iter()
                    .chain(cc_targets.iter())
                    .map(|(s, _)| s.clone())
                    .collect(),
                is_bcc: false,
                msg_id,
                envelope_bytes,
                sibling_blobs: sibling_blobs.clone(),
                raw_eml,
            });
        }

        // 2. Isolated single-recipient Bcc envelopes (fresh msg_id + fresh MEK + distinct outer Message-ID).
        for (bcc_smtp, bcc_key) in bcc_targets {
            let bcc_id = normalize_smtp(bcc_smtp).map_err(|_| dmsg_types::invalid("bcc"))?;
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
                parts: parts.clone(),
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
                outer_to: bcc_smtp,
                outer_cc: None,
                outer_date: &rfc5322_date,
                outer_message_id: &outer_msg_id,
                pqmail_key_header,
                envelope_bytes: &envelope_bytes,
                sibling_blobs: &sibling_blobs,
            })
            .map_err(|_| Error::IntegrityFailed)?;
            copies.push(SealedPqmailCopy {
                recipients: vec![bcc_smtp.clone()],
                is_bcc: true,
                msg_id,
                envelope_bytes,
                sibling_blobs: sibling_blobs.clone(),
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
        sender_verified_proof: bool,
        now_secs: i64,
        evidence_time: Option<i64>,
    ) -> Result<OpenedPqmailMessage> {
        ensure(is_pqmail_mime(raw_eml), Error::UnsupportedProtocol)?;
        let parsed = parse_pqmail_mime(raw_eml).map_err(|_| Error::IntegrityFailed)?;
        let recipient_id =
            normalize_smtp(recipient_smtp).map_err(|_| dmsg_types::invalid("recipient"))?;
        let priv_keys = self.pqmail_encryption_private_keys()?;

        let verify_opts = ManifestVerifyOptions {
            now: now_secs,
            evidence_time,
            support_ai_ext: true,
        };

        let mut last_err = None;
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
                Err(e) => last_err = Some(e),
            }
        }
        let opened = opened.ok_or_else(|| {
            let is_forward_attack = last_err
                .as_ref()
                .is_some_and(|e| e.to_string().contains("surreptitious forwarding"));
            if is_forward_attack {
                Error::Forbidden
            } else {
                Error::IntegrityFailed
            }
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
        let mut attachments = Vec::new();
        for part in &manifest.parts {
            let bytes = match &part.data {
                PartData::Inline(raw) => raw.clone(),
                PartData::Blob(blob_ref) => {
                    if let Some(cid) = &blob_ref.source.mime_cid {
                        let matched = parsed
                            .sibling_blobs
                            .iter()
                            .find(|b| !b.content_id.is_empty() && b.content_id == *cid)
                            .ok_or(Error::IntegrityFailed)?;
                        open_blob(&matched.ciphertext, blob_ref)
                            .map_err(|_| Error::IntegrityFailed)?
                    } else {
                        continue;
                    }
                }
            };
            attachments.push(EmailAttachment {
                filename: part
                    .filename
                    .clone()
                    .unwrap_or_else(|| "attachment.bin".into()),
                content_type: part.content_type.clone(),
                size: bytes.len() as u64,
                sha256: hex::encode(*sha256(&bytes)),
                data_b64: Some(b64(&bytes)),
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
            security_tier: if sender_verified_proof {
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
            attachments,
            ai_attribution,
            structured_parts,
            spoof_warnings,
        })
    }

    /// Try to open an inbound `PQMail/1` MIME email using the sender's locally pinned
    /// key bundle (or Profile 0 `PQMail-Key` header bootstrap when `dmarc_pass` &
    /// aligned DKIM cover `From` and `PQMail-Key`).
    pub fn try_open_inbound_pqmail_from_pins(
        &self,
        raw_mime: &[u8],
        recipient_smtp: &str,
        dmarc_pass: bool,
        dkim: Option<&DkimSummary>,
        stored_at_ms: u64,
    ) -> Option<OpenedPqmailMessage> {
        let raw_str = std::str::from_utf8(raw_mime).ok()?;
        let now_secs = i64::try_from(now_ms() / 1000).ok()?;
        let evidence_secs = i64::try_from(stored_at_ms / 1000).ok();

        // Check for an in-band Profile 0 PQMail-Key header even on plain SMTP messages.
        if let Some(parsed_mime) = parse_pqmail_mime(raw_str).ok() {
            let outer_from = parsed_mime
                .outer_from
                .as_deref()
                .and_then(|f| extract_addr_spec(f).ok())?;
            if let Some(key_hdr) = parsed_mime.headers.get("pqmail-key") {
                let count = key_hdr.lines().count();
                let _ = self.pqmail_accept_profile0_header(
                    key_hdr,
                    outer_from,
                    DnsPqmailPolicy::Absent,
                    None,
                    count,
                    dmarc_pass,
                    dkim,
                    now_secs,
                );
            }
            let pin = self.pqmail_get_pin(outer_from).ok()??;
            let raw_bundle = BASE64_STD.decode(&pin.bundle_cose_b64).ok()?;
            let bundle = verify_key_bundle(
                &raw_bundle,
                BundleVerifyOptions::historical(now_secs),
            )
            .ok()?;
            return self
                .open_pqmail_mime_message(
                    raw_str,
                    recipient_smtp,
                    &bundle,
                    pin.verified,
                    now_secs,
                    evidence_secs,
                )
                .ok();
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{TempDir, unlocked};
    use pqmail_core::ai::{OriginClass, StructuredPart};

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

        // Export v1 and v2 bundles with rollover_chain (-65541).
        let alice_b1 = alice
            .export_pqmail_key_bundle("alice@dmsg.net", PQMAIL_DEFAULT_BUNDLE_TTL_SECS, None, None, &[])
            .unwrap();
        assert_eq!(alice_b1.bundle_version, 1);
        let alice_b2 = alice
            .export_pqmail_key_bundle("alice@dmsg.net", PQMAIL_DEFAULT_BUNDLE_TTL_SECS, None, None, &[])
            .unwrap();
        assert_eq!(alice_b2.bundle_version, 2);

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
        assert_eq!(copies[0].sibling_blobs.len(), 1);

        let alice_bundle = verify_key_bundle(
            &BASE64_STD.decode(&alice_b2.bundle_cose_b64).unwrap(),
            BundleVerifyOptions::live(now_secs),
        )
        .unwrap();

        // Bob opens To copy cleanly -> is_bcc_copy = false, large chunk decrypted, structured part isolated.
        let bob_opened = bob
            .open_pqmail_mime_message(
                &copies[0].raw_eml,
                "bob@provider-b.example",
                &alice_bundle,
                true,
                now_secs,
                None,
            )
            .unwrap();
        assert_eq!(bob_opened.security_tier, EmailSecurityTier::PqmailE2eeVerified);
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
        assert_eq!(charlie_opened.security_tier, EmailSecurityTier::PqmailE2eeTofu);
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
                true,
                now_secs,
                None,
            )
            .unwrap();
        assert!(spoof_opened.spoof_warnings.iter().any(|w| matches!(
            w,
            super::super::EmailSpoofWarning::OuterFromMismatch { .. }
        )));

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
}
