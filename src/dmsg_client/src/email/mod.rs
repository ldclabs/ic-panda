//! Post-quantum end-to-end encrypted email (`dmsg-email/1`) and external MIME email client core.
//!
//! - Manages the synced `EmailKeyRecord` (`kind = "email_key"`, `gen >= 1`) with read-only
//!   preservation of legacy `INBOX_KEY` / `INBOX_PQ_KEY` seeds (`legacy_inbox_keys[]`).
//! - Performs `dmsg-email/1` payload encryption (AES-256-GCM under random 32-byte `MEK`),
//!   per-recipient X-Wing `MEK` wrapping bound to `email_envelope_info`, daily `dmsg/email-sig/1`
//!   hybrid Ed25519 + ML-DSA-65 signing/verification, and per-message weakest-link PQ reporting.
//! - Encrypts `EmailHeaderIndex` and `SentMeta` under `VRK_g` for fast multi-device sync and
//!   PQ Recovery Kit recovery, while projecting legacy private letters seamlessly.

mod automation;
pub(crate) mod bodies;
pub use automation::MailAutomation;
mod cache;
pub mod categories;
#[cfg(test)]
mod delivery_tests;
mod drafts;
pub mod guard;
#[cfg(any(test, feature = "testing"))]
pub mod guard_eval;
pub(crate) mod index;
pub(crate) mod lanes;
pub mod maintenance;
pub mod mime;
mod mutations;
pub mod operations;
use operations::outbox;
pub mod pqmail;
mod thread;

pub(crate) use categories::MAIL_CATEGORIES_STAGED;
pub use categories::{
    CategorySource, EmailCategoryConfig, EmailCategoryCount, EmailCategoryRule,
    INBOX_CATEGORY_ORDER, MAIL_CATEGORIES_FORMAT, MAIL_CATEGORIES_KIND, MailCategoryPrefsV1,
    OPTIONAL_INBOX_CATEGORIES, mail_categories_object,
};
pub(crate) use guard::MAIL_GUARD_STAGED;
pub use guard::{MAIL_GUARD_KIND, mail_guard_object};
pub use lanes::{MailPass, run_mail};
pub use mime::{
    EmailSpoofWarning, ParsedMimeAttachment, ParsedMimeEmail, detect_spoof_warnings,
    parse_from_header, parse_mime_email, render_email_markdown,
};
pub use operations::{
    EmailBatchFailure, EmailBatchReport, EmailBatchSkip, MAX_EMAIL_BATCH_ITEMS, decide_screener,
    decide_screener_batch, email_key_publication, email_settings, empty_sent, empty_trash,
    ensure_and_publish_email_key, get_email, get_email_for_reader, manage_email_alias,
    manage_email_domain, manage_email_domain_member, mark_email, mark_emails_batch,
    outbound_status, plan_email_send, publish_email_key, receive_mail, screener_status, send_email,
    update_email_settings,
};
pub use pqmail::{
    ExportedPqmailKeyBundle, OpenedPqmailMessage, PQMAIL_DEFAULT_BUNDLE_TTL_SECS,
    PQMAIL_INLINE_PART_LIMIT, PqmailPinRecord, RecipientDeliveryPlan, SealedPqmailCopy,
    should_attach_pqmail_key_header,
};

use crate::client::Client;
use crate::codec::{MAX_RECORD, b64, canonical, decode, sha256, unb64};
use crate::crypto::{Key, open, open_bounded, random_key, seal, seal_bytes};
use crate::inbox::{INBOX_KEY, INBOX_PQ_KEY};
use crate::now_ms;
use crate::pqc::{
    MLDSA65_PUBLIC_LEN, XWING_ENC_LEN, XWING_PUBLIC_LEN, XWingEnvelope, mldsa65_public, xwing_open,
    xwing_open_info, xwing_public, xwing_seal_info, xwing_validate_public,
};
use crate::search::HighlightSpan;
use dmsg_protocol::email::inbound::{self, InboundContext, InboundKeys};
use dmsg_protocol::email::{
    DomainRoutingManifestPayload, EmailHeaderIndex, EmailKeyDescriptorPayload, EmailSigClaims,
    MAX_EMAIL_NATIVE_BYTES, MAX_EMAIL_RECIPIENTS, SentMeta, byod_domain_binding,
    email_attachments_merkle_root, email_envelope_info, sign_domain_routing_manifest,
    sign_email_key_descriptor, sign_email_sig,
};
use dmsg_types::{AccountId, Error, Hash, Result, ensure, ensure_valid};
use ed25519_dalek::SigningKey;
use mail_model::html::read_html;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_bytes::ByteBuf;
use std::collections::{BTreeMap, BTreeSet};
use zeroize::Zeroizing;

/// Synced vault/content kind for an account's `EmailKeyRecord` key ring.
pub const EMAIL_KEY_KIND: &str = "email_key";

/// Local LDK-sealed metadata prefixes for email cache and cursors.
pub(crate) const EMAIL_ITEM_PREFIX: &str = "email-item:";
pub(crate) const EMAIL_BODY_PREFIX: &str = "email-body:";
pub(crate) const EMAIL_CURSOR_KEY: &str = "email-cursor";
pub(crate) const EMAIL_UNREAD_KEY: &str = "email-native-unread";
pub(crate) const EMAIL_INDEX_CURSOR_KEY: &str = "email-index-cursor";
pub(crate) const EMAIL_SENT_CURSOR_KEY: &str = "email-sent-cursor";

/// Maximum inline attachment total before automatically upgrading to `ShareDO` cloud attachments (25 MiB).
pub const EMAIL_CLOUD_ATTACHMENT_THRESHOLD: usize = MAX_EMAIL_NATIVE_BYTES;
/// Maximum size of a single auto-converted encrypted `ShareDO` cloud attachment (100 MiB).
pub const EMAIL_CLOUD_ATTACHMENT_MAX_BYTES: u64 = crate::files::MAX_FILE;
/// Maximum number of 1 MiB ciphertext chunks for a 25 MiB email body.
pub const EMAIL_MAX_CHUNKS: usize = MAX_EMAIL_NATIVE_BYTES / crate::files::CHUNK;
/// M1 raw MIME ceiling inside a 256 KiB signed command, including headers and transfer encoding.
pub const EMAIL_EXTERNAL_MIME_LIMIT: usize = 128 * 1024;

/// Email key generations and directory bundle versions set aside for each content root
/// generation. After a history reset nothing is left to count on from, while the relay still
/// refuses any number up to the one it last accepted. Both start again above the reset's root
/// generation times this, out of reach before the reset: a key ring has no room for this many
/// keys, and a bundle is renewed a few times a year or with a key. The directory takes versions
/// up to 1,000,000,000, so this holds for resets below root generation 1,000.
const EMAIL_NUMBERS_PER_ROOT: u64 = 1_000_000;

/// Deterministic content object ID for the account's synced `EmailKeyRecord`.
pub fn email_key_object(account: &str) -> String {
    hex::encode(*sha256(&canonical(&("dmsg/email-key-ring/1", account))))
}

/// One X-Wing key generation inside an account's synced `EmailKeyRecord`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmailKeyEntry {
    /// Strictly monotonic email key generation (`>= 1`).
    pub r#gen: u64,
    /// Account `content_root_generation` when this key generation was created.
    pub created_root_generation: u64,
    /// Base64url-encoded 32-byte raw X-Wing seed.
    pub xwing_seed: String,
    /// Creation timestamp in Unix ms.
    pub created_at: u64,
    /// Optional retirement timestamp in Unix ms when rotated out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired_at: Option<u64>,
    /// Sorted hex device IDs observed holding `VaultUnlock` during this generation
    /// (used to trigger rotation if any device is revoked or loses `VaultUnlock`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vault_unlock_devices: Vec<String>,
}

/// Read-only legacy inbox key archived during migration from private letters (`INBOX_KEY`/`INBOX_PQ_KEY`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegacyInboxKeyEntry {
    /// Historical inbox key version.
    pub version: u64,
    /// Optional base64url classical X25519 seed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub classic_seed: Option<String>,
    /// Optional base64url companion X-Wing seed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_seed: Option<String>,
}

/// Synced account email encryption key ring (`kind = "email_key"`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmailKeyRecord {
    /// Wire format (`"dmsg-email-key-ring/1"`).
    pub format: String,
    /// Active email key generation (`>= 1`).
    pub current_gen: u64,
    /// All generated X-Wing keys (current + retired for reading historical mail).
    pub keys: Vec<EmailKeyEntry>,
    /// Read-only archive of legacy private-letter inbox keys.
    #[serde(default)]
    pub legacy_inbox_keys: Vec<LegacyInboxKeyEntry>,
    /// Optional M2 OpenPGP certificate SHA-256 hex digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pgp_cert_digest: Option<String>,
}

/// Attachment embedded natively inside a `dmsg-email/1` payload (`<= 25 MiB` total).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailAttachment {
    /// Display filename.
    pub filename: String,
    /// MIME type.
    pub content_type: String,
    /// Size in bytes.
    pub size: u64,
    /// SHA-256 hex digest of raw bytes.
    pub sha256: String,
    /// Base64url-encoded raw bytes (omitted in summary views).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_b64: Option<String>,
}

/// Encrypted `ShareDO` cloud attachment reference for attachments exceeding 25 MiB.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudAttachmentRef {
    /// Display filename.
    pub filename: String,
    /// MIME type.
    pub content_type: String,
    /// Size in bytes.
    pub size: u64,
    /// SHA-256 hex digest of original plaintext file.
    pub sha256: String,
    /// Encrypted `ShareDO` download URL (carrying key in fragment or password-protected).
    pub share_url: String,
    /// Expiry timestamp in Unix ms.
    pub expires_at: u64,
}

/// Canonical CBOR plaintext payload of a native `dmsg-email/1` message (encrypted under random `MEK`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailPayload {
    /// Format version (`1`).
    pub v: u8,
    /// 64-hex email identifier.
    pub email_id: String,
    /// Sender display / address string (`@handle`, `AccountId`, or email address).
    pub from: String,
    /// Primary recipients.
    pub to: Vec<String>,
    /// Carbon-copy recipients.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cc: Vec<String>,
    /// Subject line.
    pub subject: String,
    /// Plain-text message body.
    pub text: String,
    /// Optional HTML body (sanitized before display).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    /// Compose timestamp in Unix ms.
    pub date_ms: u64,
    /// Optional `In-Reply-To` email ID or RFC 5322 `Message-ID`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_reply_to: Option<String>,
    /// Optional conversation thread ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    /// Signed structured parts in the sender's encrypted PQMail-only Sent copy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub structured_parts: Vec<EmailStructuredPart>,
    /// Native attachments (`<= 25 MiB`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<EmailAttachment>,
    /// `ShareDO` cloud attachments (`> 25 MiB`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cloud_attachments: Vec<CloudAttachmentRef>,
    /// Base64url Tag 98 `COSE_Sign` (`dmsg/email-sig/1`) over canonical body + attachment root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email_sig: Option<String>,
    /// Base64url ML-DSA-65 public key of the sender device when hybrid-signed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_sig_pub: Option<String>,
}

/// Security tier displayed on every email card and detail view (EMAIL-D02 & PQMail/1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmailSecurityTier {
    /// `PQMail/1` post-quantum E2EE with verified directory/ICP/KT/state proof.
    PqmailE2eeVerified,
    /// `PQMail/1` post-quantum E2EE with Profile 0/A TOFU key pinning.
    PqmailE2eeTofu,
    /// Native `dmsg-email/1` with verified post-quantum X-Wing + strict PQ root history.
    DmsgE2eePq,
    /// Native `dmsg-email/1` where any recipient or key history is classical / non-strict PQ.
    DmsgE2eeClassic,
    /// External OpenPGP RFC 9580 / 9980 end-to-end encrypted email (M2).
    PgpE2ee,
    /// Standard external SMTP/TLS email (transport-encrypted, stored at rest under recipient's X-Wing key).
    ExternalTls,
    /// External mail received over cleartext SMTP.
    ExternalPlain,
    /// External mail received over verified hybrid TLS.
    ExternalTlsPq,
    /// Read-only historical private letter migrated from legacy `InboxDO` contact orders.
    LegacyLetter,
}

impl EmailSecurityTier {
    /// Wire string representation shared across `SentMeta`, `EmailHeaderIndex`, and UI layers.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PqmailE2eeVerified => "pqmail_e2ee_verified",
            Self::PqmailE2eeTofu => "pqmail_e2ee_tofu",
            Self::DmsgE2eePq => "dmsg_e2ee_pq",
            Self::DmsgE2eeClassic => "dmsg_e2ee_classic",
            Self::PgpE2ee => "pgp_e2ee",
            Self::ExternalTls => "external_tls",
            Self::ExternalPlain => "external_plain",
            Self::ExternalTlsPq => "external_tls_pq",
            Self::LegacyLetter => "legacy_letter",
        }
    }
}

/// Verified `PQMail-AI/1` sender attribution (`human`, `delegated_agent`, or `automated`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailAiAttribution {
    /// Effective subject kind (`"human"`, `"delegated_agent"`, or `"automated"`).
    pub subject_kind: String,
    /// Optional SHA-256 hex digest of the external delegation credential (`-65539`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegation_ref_hex: Option<String>,
}

/// Machine-readable `PQMail-AI/1` structured part kept isolated from human display bodies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailStructuredPart {
    /// Schema URI identifying the machine-readable payload.
    pub schema_uri: String,
    /// RFC 6838 media type (e.g. `"application/json"`).
    pub content_type: String,
    /// Provenance class (`"author_signed"`, `"delegated_agent"`, or `"tool_output"`).
    pub origin_class: String,
    /// Optional routing/display hint; never grants authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent_hint: Option<String>,
    /// Inline base64-encoded bytes (omitted for unloaded remote blobs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_b64: Option<String>,
    /// Plaintext byte length.
    pub size: u64,
}

/// Summary record displayed in email lists (`Inbox`, `Screener`, `Sent`, `Archive`, `Trash`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailMessageSummary {
    /// Unique email ID (or `legacy:<order_id>` for migrated private letters).
    pub email_id: String,
    /// Logical folder: `"inbox"`, `"screener"`, `"sent"`, `"archive"`, `"trash"`.
    pub folder: String,
    /// Source transport: `"dmsg_internal"`, `"smtp_inbound"`, `"sent"`, `"legacy_letter"`.
    pub source: String,
    /// Sender display label or address.
    pub from: String,
    /// Sender dMsg `AccountId`, if native dMsg email.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_account: Option<String>,
    /// Envelope `MAIL FROM` for external SMTP mail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail_from: Option<String>,
    /// Envelope `RCPT TO` (which handle, privacy alias, or BYOD domain received this message).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rcpt_to: Option<String>,
    /// Recipients summary.
    #[serde(default)]
    pub to: Vec<String>,
    /// Subject line.
    pub subject: String,
    /// Short preview snippet.
    pub snippet: String,
    /// Message timestamp in Unix ms.
    pub date_ms: u64,
    /// Server storage / delivery timestamp in Unix ms.
    pub stored_at: u64,
    /// Read flag.
    pub read: bool,
    /// Starred flag.
    pub starred: bool,
    /// Whether the email has native or cloud attachments.
    pub has_attachments: bool,
    /// Total encrypted byte size.
    pub bytes: u64,
    /// Security badge tier.
    pub security_tier: EmailSecurityTier,
    /// Per-message post-quantum status (weakest-link across recipients).
    pub pq_effective: bool,
    /// Whether daily `dmsg/email-sig/1` verified cleanly against sender certified evidence.
    pub signature_verified: bool,
    /// Whether the signature included ML-DSA-65.
    pub post_quantum_signed: bool,
    /// External DMARC verification result (`Some(true)` / `Some(false)` / `None` for internal).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dmarc_pass: Option<bool>,
    /// Screener expiration timestamp in Unix ms, if currently in Screener.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    /// Optional thread identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    /// True if migrated from a legacy outgoing private letter whose text was not retained locally.
    #[serde(default)]
    pub legacy_body_unrecoverable: bool,
    /// Spoofing / phishing warnings computed from headers and DMARC.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spoof_warnings: Vec<EmailSpoofWarning>,
    /// Wire format label explicitly distinguishing `"pqmail/1"` from `"dmsg-email/1"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wire_format: Option<String>,
    /// True when this received message was delivered as an isolated `PQMail/1` Bcc copy
    /// (UI MUST show a secondary confirmation before Reply-All).
    #[serde(default)]
    pub is_bcc_copy: bool,
    /// External recipients of a Sent copy whose mail service returned the message for good.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bounced: Vec<String>,
    /// Client-side anti-phishing, BEC lookalike, and personal CRDT spam assessment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail_guard: Option<mail_model::GuardVerdict>,
    /// Effective Inbox category after applying manual overrides, sender rules, and disabled-category folding.
    #[serde(default)]
    pub effective_category: mail_model::MailCategory,
    /// Resolved category before folding disabled categories into `Primary`.
    #[serde(default)]
    pub raw_category: mail_model::MailCategory,
    /// Provenance of `raw_category` (`"model"`, `"sender_rule"`, or `"manual"`).
    #[serde(default)]
    pub category_source: CategorySource,
}

/// Full decrypted email view including sanitized HTML, attachments, and security audit details.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailMessageDetail {
    /// Summary metadata.
    pub summary: EmailMessageSummary,
    /// Carbon-copy recipients.
    #[serde(default)]
    pub cc: Vec<String>,
    /// Blind carbon-copy recipients (populated for Sent items only).
    #[serde(default)]
    pub bcc: Vec<String>,
    /// Whom a reply goes to: the attested account, else the author's `Reply-To`
    /// or `From`, never the SMTP return path while the author is known.
    #[serde(default)]
    pub reply_to: Vec<String>,
    /// Plain-text body.
    pub text: String,
    /// Sanitized HTML body ready for display (empty/None if plain-text only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sanitized_html: Option<String>,
    /// Number of remote images blocked in `sanitized_html` when remote loading is off.
    pub blocked_remote_images: usize,
    /// Native attachments.
    #[serde(default)]
    pub attachments: Vec<EmailAttachment>,
    /// `ShareDO` encrypted cloud attachments (`> 25 MiB`).
    #[serde(default)]
    pub cloud_attachments: Vec<CloudAttachmentRef>,
    /// Optional `In-Reply-To` reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_reply_to: Option<String>,
    /// Optional `Message-ID`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// Authentication-Results detail from the trusted inbound SMTP edge, if external.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_results: Option<serde_json::Value>,
    /// Email key generation used to wrap this message's `MEK`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email_key_gen: Option<u64>,
    /// Optional `PQMail-AI/1` sender attribution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_attribution: Option<EmailAiAttribution>,
    /// Isolated `PQMail-AI/1` machine-readable structured parts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub structured_parts: Vec<EmailStructuredPart>,
    /// True when the sender address currently has a locally pinned `PQMail/1` key bundle
    /// (exposes a manual "Forget encryption key" reset action in security details).
    #[serde(default)]
    pub pqmail_sender_pinned: bool,
}

/// Unread & folder counts for the email sidebar / tab badges.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailFolderCounts {
    /// Per-workspace deployment settings, including the owner opt-in for automatic sending.
    #[serde(default)]
    pub automation: MailAutomation,
    /// Changes awaiting confirmation (including conflicts).
    #[serde(default)]
    pub pending_marks: usize,
    /// Moves requiring a new choice after a competing remote edit.
    #[serde(default)]
    pub conflicting_marks: usize,
    /// Total messages in `inbox`.
    pub inbox: usize,
    /// Unread messages in `inbox`.
    pub inbox_unread: usize,
    /// Pending messages in `screener`.
    pub screener: usize,
    /// Messages in `sent`.
    pub sent: usize,
    /// Messages in `archive`.
    pub archive: usize,
    /// Messages in `trash`.
    pub trash: usize,
    /// Whether Inbox categorization is enabled in account preferences.
    #[serde(default)]
    pub categories_enabled: bool,
    /// Enabled Inbox categories in canonical UI order (`Primary` always included).
    #[serde(default)]
    pub enabled_categories: Vec<mail_model::MailCategory>,
    /// Number of active custom sender → category rules.
    #[serde(default)]
    pub category_rules_count: usize,
    /// Per-category Inbox totals and unread counts keyed by canonical category name.
    #[serde(default)]
    pub inbox_categories: BTreeMap<String, EmailCategoryCount>,
}

/// Search hit returned by [`Client::search_emails`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailSearchHit {
    /// Matched email summary.
    pub summary: EmailMessageSummary,
    /// Highlighted spans over `subject`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subject_spans: Vec<HighlightSpan>,
    /// Matched secondary field (`from`, `to`, `snippet`, `rcpt_to`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_field: Option<String>,
    /// Preview of matched secondary field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_value: Option<String>,
    /// Relevance score.
    pub score: u32,
}

/// Attachment input passed when composing a new email.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposeAttachmentInput {
    /// Filename.
    pub filename: String,
    /// MIME content type.
    pub content_type: String,
    /// Base64url-encoded bytes.
    pub data_b64: String,
}

/// Library file reference attached when composing a new email.
///
/// Files within the native 25 MiB budget are embedded inline; files in the
/// 25–100 MiB range (or overflowing the 25 MiB native email budget) are
/// automatically published as encrypted `ShareDO` cloud attachments.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposeLibraryAttachmentInput {
    /// Library file ID.
    pub file: String,
    /// Optional immutable version ID (defaults to the file's current version).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// Planned delivery transport for one composer attachment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachmentDeliveryMode {
    /// Embedded directly inside the encrypted email payload (<= 25 MiB budget).
    Native,
    /// Published as a fresh encrypted `ShareDO` cloud attachment link (up to 100 MiB).
    Cloud,
}

/// Size of `n` bytes in base64 with CRLF folding, as counted against `EMAIL_EXTERNAL_MIME_LIMIT`.
fn external_mime_size(n: usize) -> usize {
    let encoded = n.div_ceil(3) * 4;
    encoded + 2 * encoded.div_ceil(76)
}

/// Partition candidate attachment sizes between native inline delivery and
/// automatic encrypted `ShareDO` cloud attachments.
///
/// Any single attachment over 100 MiB (`EMAIL_CLOUD_ATTACHMENT_MAX_BYTES`) fails
/// with `EMAIL_TOO_LARGE`. Single attachments over 25 MiB (25–100 MiB),
/// attachments that would push the encoded `EmailPayload` over 25 MiB, or
/// external SMTP attachments exceeding the signed control budget automatically
/// route to `AttachmentDeliveryMode::Cloud`.
pub fn plan_attachment_modes(
    sizes: &[u64],
    base_payload_bytes: usize,
    has_external: bool,
) -> Result<Vec<AttachmentDeliveryMode>> {
    const PAYLOAD_HEADROOM: usize = 16 * 1024;
    let payload_budget = MAX_EMAIL_NATIVE_BYTES.saturating_sub(PAYLOAD_HEADROOM);
    let mut native_raw: u64 = 0;
    let mut estimated_payload = base_payload_bytes;
    let mut external_bytes = 4096usize.saturating_add(external_mime_size(base_payload_bytes));
    let mut modes = Vec::with_capacity(sizes.len());

    for &size in sizes {
        ensure(size <= EMAIL_CLOUD_ATTACHMENT_MAX_BYTES, too_large())?;
        if size > EMAIL_CLOUD_ATTACHMENT_THRESHOLD as u64 {
            modes.push(AttachmentDeliveryMode::Cloud);
            continue;
        }
        let raw_usize = usize::try_from(size).map_err(|_| too_large())?;
        let encoded_cost = raw_usize.saturating_mul(4).div_ceil(3).saturating_add(512);
        let fits_native = native_raw.saturating_add(size)
            <= EMAIL_CLOUD_ATTACHMENT_THRESHOLD as u64
            && estimated_payload.saturating_add(encoded_cost) <= payload_budget
            && (!has_external
                || external_bytes.saturating_add(external_mime_size(raw_usize) + 512)
                    <= EMAIL_EXTERNAL_MIME_LIMIT);
        if fits_native {
            external_bytes = external_bytes.saturating_add(external_mime_size(raw_usize) + 512);
            native_raw = native_raw.saturating_add(size);
            estimated_payload = estimated_payload.saturating_add(encoded_cost);
            modes.push(AttachmentDeliveryMode::Native);
        } else {
            modes.push(AttachmentDeliveryMode::Cloud);
        }
    }
    Ok(modes)
}

/// Input to [`operations::send_email`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposeEmailInput {
    /// Optional sender address (`<handle>@dmsg.net`, `<alias>@dmsg.net`, or BYOD custom domain address).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_address: Option<String>,
    /// Optional sender display name (automatically omitted when sending from a privacy alias).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_display_name: Option<String>,
    /// Primary recipients (dMsg `AccountId`, `@handle`, or external email address).
    pub to: Vec<String>,
    /// Optional CC recipients.
    #[serde(default)]
    pub cc: Vec<String>,
    /// Optional BCC recipients.
    #[serde(default)]
    pub bcc: Vec<String>,
    /// Subject line.
    pub subject: String,
    /// Plain-text body.
    pub text: String,
    /// Optional body authoring format (`"plain"` default, or `"markdown"` to generate allowlisted semantic HTML).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_format: Option<String>,
    /// Optional HTML body.
    #[serde(default)]
    pub html: Option<String>,
    /// Optional `In-Reply-To`.
    #[serde(default)]
    pub in_reply_to: Option<String>,
    /// Optional thread ID.
    #[serde(default)]
    pub thread_id: Option<String>,
    /// Optional invitation token for a recipient in contacts-only mode.
    #[serde(default)]
    pub invitation: Option<String>,
    /// Raw attachments to include (automatically routed to `ShareDO` if 25–100 MiB or overflowing native budget).
    #[serde(default)]
    pub attachments: Vec<ComposeAttachmentInput>,
    /// Library file references to include (<= 25 MiB inline; 25–100 MiB or overflow automatically published as `ShareDO` cloud attachments).
    #[serde(default)]
    pub library_attachments: Vec<ComposeLibraryAttachmentInput>,
    /// Pre-attached `ShareDO` cloud attachments.
    #[serde(default)]
    pub cloud_attachments: Vec<CloudAttachmentRef>,
    /// Optional expiry lifetime in milliseconds for auto-created encrypted `ShareDO` cloud attachments
    /// (defaults to 7 days `LINK_DEFAULT_MS`, maximum 30 days `LINK_MAX_MS`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud_attachment_expires_in_ms: Option<u64>,
    /// Explicitly acknowledge hard-block contact safety warnings (handle transfer / root reset).
    #[serde(default)]
    pub confirm_safety_warnings: bool,
    /// Explicitly confirm sending to mixed E2EE + plaintext SMTP recipient groups.
    #[serde(default)]
    pub confirm_plaintext_recipients: bool,
    /// Fingerprint returned by the preview the user approved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_plan_id: Option<String>,
    /// Explicitly confirm forgetting expired unrefreshable `PQMail/1` pins and
    /// sending to those recipients as ordinary SMTP. Never clears conflicted pins.
    #[serde(default)]
    pub reset_expired_pqmail_pins: bool,
    /// Override Profile 0 `PQMail-Key` outbound header inclusion (defaults to `true` for
    /// regular addresses and `false` for privacy aliases).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_pqmail_key_header: Option<bool>,
    /// Optional `PQMail-AI/1` machine-readable structured parts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub structured_parts: Vec<EmailStructuredPart>,
}

/// Locally cached sealed email record stored under LDK encryption (`email-item:<id>`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CachedEmailItem {
    pub(crate) summary: EmailMessageSummary,
    pub(crate) upload_id: Option<String>,
    pub(crate) email_key_gen: Option<u64>,
    pub(crate) wrapped_mek: Option<String>,
    pub(crate) mek_b64: Option<String>,
    pub(crate) inline_ciphertext: Option<String>,
    pub(crate) auth_results: Option<serde_json::Value>,
    /// Sender evidence `InboxDO` accepted, kept to verify a body decrypted later.
    #[serde(default)]
    pub(crate) evidence: Option<serde_json::Value>,
    pub(crate) cc: Vec<String>,
    pub(crate) bcc: Vec<String>,
    pub(crate) in_reply_to: Option<String>,
    pub(crate) message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) references: Vec<String>,
    pub(crate) body_cached: bool,
}

/// Locally cached decrypted email body (`email-body:<id>`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CachedEmailBody {
    pub(crate) text: String,
    pub(crate) html: Option<String>,
    pub(crate) attachments: Vec<EmailAttachment>,
    pub(crate) cloud_attachments: Vec<CloudAttachmentRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) ai_attribution: Option<EmailAiAttribution>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) structured_parts: Vec<EmailStructuredPart>,
    /// The author's `Reply-To` addresses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) reply_to: Vec<String>,
    /// The `Content-ID` of each attachment, empty for one without.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) content_ids: Vec<String>,
    /// True when MIME headers included `List-Unsubscribe` or `List-Id` (stored in `EmailBodyExt`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) has_list_headers: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) has_list_id: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) has_list_post: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) has_list_unsubscribe: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) is_auto_submitted: bool,
}

impl CachedEmailBody {
    /// Take what the reader shows out of a parsed external message.
    fn from_mime(parsed: &mut ParsedMimeEmail) -> Self {
        let files = std::mem::take(&mut parsed.attachments);
        let mut body = Self {
            text: parsed.text_body.take().unwrap_or_default(),
            html: parsed.html_body.take(),
            reply_to: std::mem::take(&mut parsed.reply_to),
            has_list_headers: parsed.has_list_headers,
            has_list_id: parsed.has_list_id,
            has_list_post: parsed.has_list_post,
            has_list_unsubscribe: parsed.has_list_unsubscribe,
            is_auto_submitted: parsed.is_auto_submitted,
            ..Self::default()
        };
        for file in files {
            body.content_ids.push(file.content_id.unwrap_or_default());
            body.attachments.push(EmailAttachment {
                filename: file.filename,
                content_type: file.content_type,
                size: file.data.len() as u64,
                sha256: hex::encode(*sha256(&file.data)),
                data_b64: Some(b64(&file.data)),
            });
        }
        body
    }

    fn from_payload(payload: &mut EmailPayload) -> Self {
        Self {
            text: std::mem::take(&mut payload.text),
            html: payload.html.take(),
            attachments: std::mem::take(&mut payload.attachments),
            cloud_attachments: std::mem::take(&mut payload.cloud_attachments),
            structured_parts: std::mem::take(&mut payload.structured_parts),
            ..Self::default()
        }
    }

    fn from_pqmail(opened: &mut OpenedPqmailMessage) -> Self {
        Self {
            text: std::mem::take(&mut opened.text),
            html: opened.html.take(),
            attachments: std::mem::take(&mut opened.attachments),
            ai_attribution: Some(opened.ai_attribution.clone()),
            structured_parts: std::mem::take(&mut opened.structured_parts),
            reply_to: std::mem::take(&mut opened.reply_to),
            content_ids: std::mem::take(&mut opened.content_ids),
            ..Self::default()
        }
    }

    fn has_attachments(&self) -> bool {
        !self.attachments.is_empty() || !self.cloud_attachments.is_empty()
    }
}

/// Whom a reply to this message goes to.
fn reply_recipients(summary: &EmailMessageSummary, header: Vec<String>) -> Vec<String> {
    if summary.source == "sent" || summary.folder == "sent" {
        return summary.to.clone();
    }
    if let Some(sender) = summary.sender_account.as_ref().filter(|s| !s.is_empty()) {
        return vec![sender.clone()];
    }
    let mut seen = BTreeSet::new();
    let mut named: Vec<String> = header
        .iter()
        .filter_map(|raw| crate::contacts::normalize_external_email(raw).ok())
        .filter(|address| seen.insert(address.clone()))
        .take(MAX_EMAIL_RECIPIENTS)
        .collect();
    if named.is_empty() {
        let (_, author) = mime::parse_from_header(&summary.from);
        named = [Some(author.as_str()), summary.mail_from.as_deref()]
            .into_iter()
            .flatten()
            .find_map(|raw| crate::contacts::normalize_external_email(raw).ok())
            .into_iter()
            .collect();
    }
    named
}

/// Build a canonical SHA-256 digest of the email payload's signable content (excluding `email_sig`/`pq_sig_pub`).
pub fn payload_canonical_sha256(payload: &EmailPayload) -> Hash {
    let headers_and_body = (
        payload.v,
        &payload.email_id,
        &payload.from,
        &payload.to,
        &payload.cc,
        &payload.subject,
        &payload.text,
        &payload.html,
        payload.date_ms,
        &payload.in_reply_to,
        &payload.thread_id,
    );
    if !payload.structured_parts.is_empty() {
        return sha256(&canonical(&(
            headers_and_body,
            &payload.attachments,
            &payload.cloud_attachments,
            &payload.structured_parts,
        )));
    }
    if payload.attachments.is_empty() && payload.cloud_attachments.is_empty() {
        return sha256(&canonical(&headers_and_body));
    }
    // The digest list alone does not authenticate the filename, bytes or share URL.
    sha256(&canonical(&(
        headers_and_body,
        &payload.attachments,
        &payload.cloud_attachments,
    )))
}

/// Compute the deterministic Merkle/commitment root over an email's native and cloud attachments.
pub fn compute_attachments_root(
    attachments: &[EmailAttachment],
    cloud_attachments: &[CloudAttachmentRef],
) -> Hash {
    let mut digests = Vec::with_capacity(attachments.len() + cloud_attachments.len());
    for a in attachments {
        if let Ok(bytes) = hex::decode(&a.sha256)
            && let Ok(arr) = <[u8; 32]>::try_from(bytes.as_slice())
        {
            digests.push(Hash::new(arr));
        }
    }
    for c in cloud_attachments {
        if let Ok(bytes) = hex::decode(&c.sha256)
            && let Ok(arr) = <[u8; 32]>::try_from(bytes.as_slice())
        {
            digests.push(Hash::new(arr));
        }
    }
    email_attachments_merkle_root(&digests)
}

/// The message itself is over a limit, unlike a used up allowance.
pub(crate) const TOO_LARGE: &str = "EMAIL_TOO_LARGE";

pub(crate) fn too_large() -> Error {
    Error::InvalidInput(TOO_LARGE.into())
}

/// Names, recipients and subject of one native message. The SMTP edge holds an
/// external header to the same size, and every stored header record fits.
const MAX_EMAIL_HEADER_BYTES: usize = 256 * 1024;

fn check_payload_headers(payload: &EmailPayload) -> Result<()> {
    let listed = payload.to.iter().chain(&payload.cc);
    let single = [&payload.in_reply_to, &payload.thread_id];
    let bytes = payload.from.len()
        + payload.subject.len()
        + listed.map(|address| address.len() + 1).sum::<usize>()
        + single.into_iter().flatten().map(String::len).sum::<usize>();
    ensure(bytes <= MAX_EMAIL_HEADER_BYTES, too_large())
}

/// Build a concise plain-text preview snippet (at most 160 chars, single line).
pub fn make_snippet(text: &str) -> String {
    text.split_whitespace()
        .enumerate()
        .flat_map(|(i, word)| (i != 0).then_some(' ').into_iter().chain(word.chars()))
        .take(160)
        .collect()
}

impl Client {
    /// Load the account's synced `EmailKeyRecord`, if initialized.
    ///
    /// # Errors
    /// Returns vault/decryption errors if unlocked workspace state is unavailable or corrupted.
    pub fn email_key_record(&self) -> Result<Option<EmailKeyRecord>> {
        let account = self.account()?.id.to_string();
        let id = email_key_object(&account);
        match self.current(&id) {
            Ok((_, record)) => {
                let rec: EmailKeyRecord =
                    decode(&record.open(self.environment(), self.roots()?)?, MAX_RECORD)?;
                ensure(
                    rec.format == "dmsg-email-key-ring/1" && rec.current_gen >= 1,
                    Error::IntegrityFailed,
                )?;
                Ok(Some(rec))
            }
            Err(Error::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Ensure the account has a synced `EmailKeyRecord` (`gen >= 1`), migrating any existing
    /// legacy `INBOX_KEY`/`INBOX_PQ_KEY` records into `legacy_inbox_keys[]` as read-only entries.
    /// When `rotate == true`, appends a fresh X-Wing key at the next generation. A first or
    /// next generation is always above [`Self::email_reset_floor`].
    pub fn ensure_email_key_ring(
        &mut self,
        rotate: bool,
    ) -> Result<(EmailKeyRecord, [u8; XWING_PUBLIC_LEN])> {
        let account = self.account()?.id.to_string();
        let generation = self.roots()?.generation;
        let floor = self.email_reset_floor();
        let now = now_ms();
        let id = email_key_object(&account);

        let vault_unlock_devices = self.active_vault_unlock_device_ids();
        let mut record = match self.email_key_record()? {
            Some(mut existing) if !rotate => {
                let active = existing
                    .keys
                    .iter_mut()
                    .find(|k| k.r#gen == existing.current_gen)
                    .ok_or(Error::IntegrityFailed)?;
                if vault_unlock_devices
                    .iter()
                    .all(|id| active.vault_unlock_devices.contains(id))
                {
                    let seed: [u8; 32] = unb64(&active.xwing_seed)?
                        .try_into()
                        .map_err(|_| Error::IntegrityFailed)?;
                    return Ok((existing, xwing_public(&Zeroizing::new(seed))));
                }
                // A newly admitted device also gets this generation. Remember it so its
                // later removal rotates the key even when the key predates the device.
                active.vault_unlock_devices.extend(vault_unlock_devices);
                active.vault_unlock_devices.sort();
                active.vault_unlock_devices.dedup();
                existing
            }
            Some(mut existing) => {
                for entry in &mut existing.keys {
                    if entry.r#gen == existing.current_gen && entry.retired_at.is_none() {
                        entry.retired_at = Some(now);
                    }
                }
                let next_gen = existing
                    .current_gen
                    .max(floor)
                    .checked_add(1)
                    .ok_or(Error::IntegrityFailed)?;
                let seed = Zeroizing::new(random_key());
                existing.current_gen = next_gen;
                existing.keys.push(EmailKeyEntry {
                    r#gen: next_gen,
                    created_root_generation: generation,
                    xwing_seed: b64(&seed[..]),
                    created_at: now,
                    retired_at: None,
                    vault_unlock_devices,
                });
                existing
            }
            None => {
                let legacy = self.collect_legacy_inbox_keys()?;
                let seed = Zeroizing::new(random_key());
                EmailKeyRecord {
                    format: "dmsg-email-key-ring/1".into(),
                    current_gen: floor + 1,
                    keys: vec![EmailKeyEntry {
                        r#gen: floor + 1,
                        created_root_generation: generation,
                        xwing_seed: b64(&seed[..]),
                        created_at: now,
                        retired_at: None,
                        vault_unlock_devices,
                    }],
                    legacy_inbox_keys: legacy,
                    pgp_cert_digest: None,
                }
            }
        };

        let active = record
            .keys
            .iter()
            .find(|k| k.r#gen == record.current_gen)
            .ok_or(Error::IntegrityFailed)?;
        let seed: [u8; 32] = unb64(&active.xwing_seed)?
            .try_into()
            .map_err(|_| Error::IntegrityFailed)?;
        let pub_key = xwing_public(&Zeroizing::new(seed));

        let parent_rev = self.current(&id).ok().map(|(row, _)| row.revision);
        let payload = Zeroizing::new(canonical(&record));
        self.write(EMAIL_KEY_KIND, id, parent_rev, false, &payload, None)?;
        record.keys.sort_by_key(|k| k.r#gen);
        Ok((record, pub_key))
    }

    /// The highest key generation or directory bundle version the relay may hold from before a
    /// history reset; zero without one.
    fn email_reset_floor(&self) -> u64 {
        self.content_reset_floor()
            .saturating_mul(EMAIL_NUMBERS_PER_ROOT)
    }

    fn active_vault_unlock_device_ids(&mut self) -> Vec<String> {
        let Ok(security) = self.fresh() else {
            return Vec::new();
        };
        let mut ids: Vec<String> = security
            .devices
            .iter()
            .filter(|(_, d)| {
                d.revoked_at.is_none()
                    && d.input
                        .capabilities
                        .contains(&dmsg_types::user::Capability::VaultUnlock)
            })
            .map(|(id, _)| hex::encode(id.as_slice()))
            .collect();
        ids.sort();
        ids
    }

    fn collect_legacy_inbox_keys(&self) -> Result<Vec<LegacyInboxKeyEntry>> {
        let mut by_version: BTreeMap<u64, LegacyInboxKeyEntry> = BTreeMap::new();
        for row in self.workspace.store.objects_of_kind(INBOX_KEY)? {
            if let Ok(rec) = crate::content::record(&row)
                && let Ok(plain) = rec.open(self.environment(), self.roots()?)
                && let Ok(key) = decode::<crate::inbox::InboxKey>(&plain, MAX_RECORD)
            {
                let entry = by_version
                    .entry(key.version)
                    .or_insert_with(|| LegacyInboxKeyEntry {
                        version: key.version,
                        classic_seed: None,
                        pq_seed: None,
                    });
                entry.classic_seed = Some(key.seed);
            }
        }
        for row in self.workspace.store.objects_of_kind(INBOX_PQ_KEY)? {
            if let Ok(rec) = crate::content::record(&row)
                && let Ok(plain) = rec.open(self.environment(), self.roots()?)
                && let Ok(key) = decode::<crate::inbox::InboxPqKey>(&plain, MAX_RECORD)
            {
                let entry = by_version
                    .entry(key.version)
                    .or_insert_with(|| LegacyInboxKeyEntry {
                        version: key.version,
                        classic_seed: None,
                        pq_seed: None,
                    });
                entry.pq_seed = Some(key.seed);
            }
        }
        Ok(by_version.into_values().collect())
    }

    /// Collect all X-Wing seeds matching `email_key_gen` across the active record and any sync conflict copies.
    fn email_xwing_seeds(&self, email_key_gen: u64) -> Result<Vec<(Zeroizing<Key>, u64)>> {
        let account = self.account()?.id.to_string();
        let id = email_key_object(&account);
        let mut records = Vec::new();
        if let Ok((_, rec)) = self.current(&id) {
            records.push(rec);
        }
        for copy in self.workspace.store.conflicts(EMAIL_KEY_KIND)? {
            if copy.item == id {
                records.push(crate::content::record(&copy)?);
            }
        }
        let mut seeds = Vec::new();
        for record in records {
            if let Ok(plain) = record.open(self.environment(), self.roots()?)
                && let Ok(ring) = decode::<EmailKeyRecord>(&plain, MAX_RECORD)
            {
                for entry in ring.keys {
                    if entry.r#gen == email_key_gen
                        && let Ok(raw) = unb64(&entry.xwing_seed)
                        && let Ok(arr) = <[u8; 32]>::try_from(raw.as_slice())
                    {
                        seeds.push((Zeroizing::new(arr), entry.created_root_generation));
                    }
                }
            }
        }
        ensure(!seeds.is_empty(), Error::RecoveryIncomplete)?;
        Ok(seeds)
    }

    /// Whether a key generation is newer than the local ring: its record has
    /// not synced to this device yet. A key abandoned by a history reset never
    /// will, and every ring after the reset counts on from above it.
    fn awaits_email_key(&self, email_key_gen: u64) -> bool {
        let current = self
            .email_key_record()
            .ok()
            .flatten()
            .map_or(0, |ring| ring.current_gen);
        email_key_gen > current.max(self.email_reset_floor())
    }

    fn email_root_is_pq(&self, generation: u64) -> bool {
        self.security
            .as_ref()
            .and_then(|s| s.pq.as_ref())
            .is_some_and(|pq| {
                pq.pq_root_strict
                    && pq
                        .pq_since_generation
                        .is_some_and(|since| since <= generation)
                    && generation <= pq.content_root_generation
            })
    }

    /// Sign a Tag 98 `COSE_Sign` `EmailKeyDescriptor` for the current active `EmailKeyRecord` entry.
    ///
    /// Returns `(cose_sign_b64, optional_pq_sig_pub_b64)`.
    pub fn sign_current_email_key_descriptor(
        &self,
        grace_prev_gen: Option<u64>,
        grace_until_ms: Option<u64>,
    ) -> Result<(String, Option<String>)> {
        let account = self.account()?;
        let ring = self.email_key_record()?.ok_or(Error::NotFound)?;
        let active = ring
            .keys
            .iter()
            .find(|k| k.r#gen == ring.current_gen)
            .ok_or(Error::IntegrityFailed)?;
        let seed: [u8; 32] = unb64(&active.xwing_seed)?
            .try_into()
            .map_err(|_| Error::IntegrityFailed)?;
        let xwing_pub = xwing_public(&Zeroizing::new(seed));

        let bound_root_generation = self.roots()?.generation;
        let pgp_cert_digest = match ring.pgp_cert_digest {
            Some(ref hex_str) => Some(ByteBuf::from(
                hex::decode(hex_str).map_err(|_| Error::IntegrityFailed)?,
            )),
            None => None,
        };
        let payload = EmailKeyDescriptorPayload {
            v: 1,
            account_id: account.id.to_string(),
            email_key_gen: active.r#gen,
            created_root_generation: active.created_root_generation,
            bound_root_generation,
            email_xwing_pub: ByteBuf::from(xwing_pub.to_vec()),
            pgp_cert_digest,
            grace_prev_gen,
            grace_until_ms,
            issued_at_ms: now_ms(),
        };

        let device_id = self.device_id()?;
        let keys = self.keys()?;
        let ed_key = SigningKey::from_bytes(&keys.signing);
        let pq_seed = keys.pq_signing.as_deref();
        let pq_pub_b64 = pq_seed.map(|s| b64(&mldsa65_public(s)));
        let cose =
            sign_email_key_descriptor(&account.issuer, &device_id, &payload, &ed_key, pq_seed)?;
        Ok((b64(&cose), pq_pub_b64))
    }

    /// Sign a BYOD [`DomainRoutingManifestPayload`] with this `root_administrator` device's
    /// Ed25519 + ML-DSA-65 hybrid keys.
    pub fn sign_domain_routing_manifest(
        &self,
        domain: &str,
        verify_token: &str,
        manifest_version: u64,
        routes: BTreeMap<String, String>,
        catch_all_target: Option<String>,
        postmaster_target: Option<String>,
    ) -> Result<(String, Option<String>)> {
        let account = self.account()?;
        let owner_account = account.id.to_string();
        let binding = byod_domain_binding(domain, &owner_account, verify_token);
        let payload = DomainRoutingManifestPayload {
            v: 1,
            domain: domain.to_owned(),
            owner_account,
            domain_binding: ByteBuf::from(binding.to_vec()),
            manifest_version,
            routes,
            catch_all_target,
            postmaster_target,
            issued_at_ms: now_ms(),
        };
        let device_id = self.device_id()?;
        let keys = self.keys()?;
        let ed_key = SigningKey::from_bytes(&keys.signing);
        let pq_seed = keys.pq_signing.as_deref();
        let pq_pub_b64 = pq_seed.map(|s| b64(&mldsa65_public(s)));
        let cose =
            sign_domain_routing_manifest(&account.issuer, &device_id, &payload, &ed_key, pq_seed)?;
        Ok((b64(&cose), pq_pub_b64))
    }

    /// Sign daily sender claims (`dmsg/email-sig/1`, Tag 98 `COSE_Sign`) using this device's keys.
    pub fn sign_email_payload(&self, payload: &EmailPayload) -> Result<(String, Option<String>)> {
        let account = self.account()?;
        let device_id = self.device_id()?;
        let claims = EmailSigClaims {
            email_id: payload.email_id.clone(),
            sender_account: account.id.to_string(),
            sender_device_id: device_id,
            payload_canonical_sha256: payload_canonical_sha256(payload),
            attachments_merkle_root: compute_attachments_root(
                &payload.attachments,
                &payload.cloud_attachments,
            ),
            date_ms: payload.date_ms,
        };
        let keys = self.keys()?;
        let ed_key = SigningKey::from_bytes(&keys.signing);
        let pq_seed = keys.pq_signing.as_deref();
        let pq_pub_b64 = pq_seed.map(|s| b64(&mldsa65_public(s)));
        let cose = sign_email_sig(&account.issuer, &claims, &ed_key, pq_seed)?;
        Ok((b64(&cose), pq_pub_b64))
    }

    /// Encrypt a canonical CBOR `EmailPayload` under a fresh 32-byte random `MEK` (AES-256-GCM).
    pub fn encrypt_email_payload(
        &self,
        payload: &EmailPayload,
    ) -> Result<(Zeroizing<Key>, Vec<u8>)> {
        // The recipients refuse larger ones.
        check_payload_headers(payload)?;
        let mek = Zeroizing::new(random_key());
        let plain = canonical(payload);
        let aad = ("dmsg-email/1", payload.email_id.as_str());
        let ct = seal_bytes(&mek, &plain, &aad);
        Ok((mek, ct))
    }

    /// Decrypt an encrypted `dmsg-email/1` payload using its 32-byte `MEK`.
    pub fn decrypt_email_payload(
        &self,
        email_id: &str,
        mek: &Key,
        ciphertext: &[u8],
    ) -> Result<EmailPayload> {
        let aad = ("dmsg-email/1", email_id);
        let plain = open_bounded(
            mek,
            ciphertext,
            &aad,
            MAX_EMAIL_NATIVE_BYTES,
            Error::IntegrityFailed,
        )?;
        let payload: EmailPayload = decode(&plain, MAX_EMAIL_NATIVE_BYTES)?;
        ensure(
            payload.v == 1 && payload.email_id == email_id,
            Error::IntegrityFailed,
        )?;
        check_payload_headers(&payload).map_err(|_| Error::IntegrityFailed)?;
        Ok(payload)
    }

    /// Wrap a 32-byte `MEK` for a recipient's X-Wing public key, bound to `(recipient, email_id, email_key_gen)`.
    pub fn wrap_email_mek(
        recipient_xwing_pub: &[u8],
        recipient: &str,
        email_id: &str,
        email_key_gen: u64,
        mek: &Key,
    ) -> Result<String> {
        xwing_validate_public(recipient_xwing_pub)?;
        let info = email_envelope_info(recipient, email_id, email_key_gen);
        let env = xwing_seal_info(recipient_xwing_pub, mek, &info)?;
        Ok(b64(&canonical(&env)))
    }

    /// Unwrap a 32-byte `MEK` from a recipient `wrapped_mek` using our account's synced `EmailKeyRecord`.
    pub fn unwrap_email_mek(
        &self,
        email_id: &str,
        email_key_gen: u64,
        wrapped_mek_b64: &str,
    ) -> Result<Zeroizing<Key>> {
        self.open_email_mek(email_id, email_key_gen, wrapped_mek_b64)
            .map(|(mek, _)| mek)
    }

    fn open_email_mek(
        &self,
        email_id: &str,
        email_key_gen: u64,
        wrapped_mek_b64: &str,
    ) -> Result<(Zeroizing<Key>, bool)> {
        let recipient = self.account()?.id.to_string();
        let env: XWingEnvelope = decode(&unb64(wrapped_mek_b64)?, 4096)?;
        let info = email_envelope_info(&recipient, email_id, email_key_gen);
        for (seed, generation) in self.email_xwing_seeds(email_key_gen)? {
            // Early v1 clients encoded the already-canonical info a second time.
            if let Ok(plain) =
                xwing_open_info(&seed, &env, &info).or_else(|_| xwing_open(&seed, &env, &info))
                && let Ok(arr) = <[u8; 32]>::try_from(plain.as_slice())
            {
                return Ok((Zeroizing::new(arr), self.email_root_is_pq(generation)));
            }
        }
        Err(Error::IntegrityFailed)
    }

    /// Open the recipient envelope of an external SMTP copy.
    fn inbound_keys(&self, ctx: &InboundContext<'_>, wrapped: &str) -> Result<InboundKeys> {
        let raw = unb64(wrapped)?;
        ensure(raw.len() == inbound::WRAPPED_SIZE, Error::IntegrityFailed)?;
        let env = XWingEnvelope {
            enc: raw[..XWING_ENC_LEN].to_vec(),
            ciphertext: raw[XWING_ENC_LEN..].to_vec(),
        };
        for (seed, _) in self.email_xwing_seeds(ctx.generation)? {
            if let Ok(plain) = xwing_open_info(&seed, &env, &ctx.kem_info())
                && let Ok(secret) = <&[u8; 32]>::try_from(plain.as_slice())
            {
                return Ok(InboundKeys::derive(secret));
            }
        }
        Err(Error::IntegrityFailed)
    }

    /// Encrypt a `VRK_g`-scoped metadata record (`EmailHeaderIndex` or `SentMeta`) under the current root key.
    pub(crate) fn seal_vrk_email_record<T: Serialize>(
        &self,
        domain: &str,
        value: &T,
    ) -> Result<(u64, String)> {
        let roots = self.roots()?;
        let root_gen = roots.generation;
        let root_key = roots.key(root_gen).ok_or(Error::RecoveryIncomplete)?;
        let plain = canonical(value);
        Ok((root_gen, seal(root_key, &plain, &(domain, root_gen))))
    }

    /// Decrypt a `VRK_g`-scoped metadata record (`EmailHeaderIndex` or `SentMeta`) under generation `root_gen`.
    pub(crate) fn open_vrk_email_record<T: DeserializeOwned + Serialize>(
        &self,
        domain: &str,
        root_gen: u64,
        ciphertext_b64: &str,
    ) -> Result<T> {
        let roots = self.roots()?;
        let root_key = roots.key(root_gen).ok_or(Error::RecoveryIncomplete)?;
        let plain = open(root_key, ciphertext_b64, &(domain, root_gen))?;
        decode(&plain, 64 * 1024)
    }

    // A message sent to this account has two independent folder entries. Keep
    // the wire ID for the received item, including notification and mark calls.
    pub(crate) fn local_sent_id(&self, email_id: &str) -> Result<String> {
        let sent = format!("sent:{email_id}");
        if self
            .known_email(email_id)?
            .is_some_and(|item| item.summary.source != "sent")
            || self.known_email(&sent)?.is_some()
        {
            Ok(sent)
        } else {
            Ok(email_id.to_string())
        }
    }

    fn received_email_cache(&self, email_id: &str) -> Result<Option<CachedEmailItem>> {
        let Some(mut item) = self.known_email(email_id)? else {
            return Ok(None);
        };
        if item.summary.source != "sent" {
            return Ok(Some(item));
        }
        let sent = format!("sent:{email_id}");
        self.workspace.store.atomic(|_| {
            if let Some(body) = self.load_cached_email_body(email_id)? {
                self.save_cached_email_body(&sent, &body)?;
            }
            self.move_body_index(email_id, &sent)?;
            item.summary.email_id = sent.clone();
            self.save_cached_email(&item)?;
            self.delete_cached_email(email_id)
        })?;
        Ok(None)
    }

    fn apply_email_deletion(&self, email_id: &str, sent: bool) -> Result<()> {
        validate_email_id(email_id)?;
        self.delete_email_patch(email_id, sent)?;
        let local = if sent {
            self.local_sent_id(email_id)?
        } else {
            email_id.to_owned()
        };
        // Without readable headers the ID alone says which copy this is.
        if self
            .known_email(&local)?
            .is_none_or(|item| (item.summary.source == "sent") == sent)
        {
            self.delete_cached_email(&local)?;
        }
        if sent {
            self.workspace.delete_private(&format!(
                "{}{}",
                operations::EMAIL_SENT_JOB_PREFIX,
                email_id
            ))?;
        }
        Ok(())
    }

    /// Read the business badge without materializing or sorting the mailbox.
    pub(crate) fn email_inbox_unread(&self) -> Result<u64> {
        Ok(self.native_email_unread()? + self.inbox_unread()?)
    }

    /// Project received legacy letters and read-only outgoing jobs as historical emails.
    /// Outgoing legacy letters with empty `text` are explicitly marked `legacy_body_unrecoverable = true`.
    pub(crate) fn projected_legacy_letters(&self) -> Result<Vec<EmailMessageSummary>> {
        let mut out = Vec::new();
        let keys = self.keys()?;
        let me = self.account()?.id.to_string();

        for key in self.workspace.store.sealed_keys("inbox-letter:")? {
            if let Ok(Some(letter)) = self.workspace.private::<serde_json::Value>(keys, &key)
                && letter["state"] == "visible"
            {
                let Some(order_id) = letter["order_id"].as_str() else {
                    continue;
                };
                let sender = letter["sender"].as_str().unwrap_or("").to_string();
                let text = letter["text"].as_str().unwrap_or("");
                let archived = letter["archived"].as_bool().unwrap_or(false);
                let read = letter["read"].as_bool().unwrap_or(false);
                let created_at = letter["created_at"].as_u64().unwrap_or(0);
                out.push(EmailMessageSummary {
                    email_id: format!("legacy:{order_id}"),
                    folder: if archived { "archive" } else { "inbox" }.into(),
                    source: "legacy_letter".into(),
                    from: sender.clone(),
                    sender_account: Some(sender),
                    mail_from: None,
                    rcpt_to: Some(me.clone()),
                    to: vec![me.clone()],
                    subject: String::new(),
                    snippet: make_snippet(text),
                    date_ms: created_at,
                    stored_at: created_at,
                    read,
                    starred: false,
                    has_attachments: false,
                    bytes: text.len() as u64,
                    security_tier: EmailSecurityTier::LegacyLetter,
                    pq_effective: false,
                    signature_verified: letter["signed"].is_string(),
                    post_quantum_signed: false,
                    dmarc_pass: None,
                    expires_at: None,
                    thread_id: None,
                    legacy_body_unrecoverable: false,
                    spoof_warnings: Vec::new(),
                    wire_format: None,
                    is_bcc_copy: false,
                    bounced: Vec::new(),
                    mail_guard: None,
                    effective_category: mail_model::MailCategory::Primary,
                    raw_category: mail_model::MailCategory::Primary,
                    category_source: CategorySource::Model,
                });
            }
        }

        for key in self.workspace.store.sealed_keys("inbox-job:outgoing:")? {
            if let Ok(Some(job)) = self.workspace.private::<serde_json::Value>(keys, &key) {
                let order_id = key
                    .strip_prefix("inbox-job:outgoing:")
                    .unwrap_or_default()
                    .to_string();
                if order_id.is_empty() {
                    continue;
                }
                let recipient = job["recipient"].as_str().unwrap_or("").to_string();
                let text = job["text"].as_str().unwrap_or("");
                let created_at = job["sent_at"].as_u64().unwrap_or(0);
                let unrecoverable = text.is_empty();
                out.push(EmailMessageSummary {
                    email_id: format!("legacy-sent:{order_id}"),
                    folder: "sent".into(),
                    source: "legacy_letter".into(),
                    from: me.clone(),
                    sender_account: Some(me.clone()),
                    mail_from: None,
                    rcpt_to: None,
                    to: vec![recipient],
                    subject: String::new(),
                    snippet: if unrecoverable {
                        String::new()
                    } else {
                        make_snippet(text)
                    },
                    date_ms: created_at,
                    stored_at: created_at,
                    read: true,
                    starred: false,
                    has_attachments: false,
                    bytes: text.len() as u64,
                    security_tier: EmailSecurityTier::LegacyLetter,
                    pq_effective: false,
                    signature_verified: true,
                    post_quantum_signed: false,
                    dmarc_pass: None,
                    expires_at: None,
                    thread_id: None,
                    legacy_body_unrecoverable: unrecoverable,
                    spoof_warnings: Vec::new(),
                    wire_format: None,
                    is_bcc_copy: false,
                    bounced: Vec::new(),
                    mail_guard: None,
                    effective_category: mail_model::MailCategory::Primary,
                    raw_category: mail_model::MailCategory::Primary,
                    category_source: CategorySource::Model,
                });
            }
        }

        Ok(out)
    }

    /// Check whether an email header (or projected legacy letter) is locally cached without loading its body.
    pub fn email_has_cached_header(&self, email_id: &str) -> Result<bool> {
        let keys = self.keys()?;
        if let Some(order_id) = email_id.strip_prefix("legacy:") {
            let key = format!("inbox-letter:{order_id}");
            return Ok(self
                .workspace
                .private::<serde_json::Value>(keys, &key)?
                .is_some_and(|letter| letter["state"] == "visible"));
        }
        if let Some(order_id) = email_id.strip_prefix("legacy-sent:") {
            let key = format!("inbox-job:outgoing:{order_id}");
            return Ok(!order_id.is_empty()
                && self
                    .workspace
                    .private::<serde_json::Value>(keys, &key)?
                    .is_some());
        }
        Ok(self.load_cached_email(email_id)?.is_some())
    }

    /// Read a locally cached email (or migrated legacy private letter) with sanitized HTML and spoof warnings.
    pub fn email_get_local(
        &self,
        email_id: &str,
        allow_remote_images: bool,
    ) -> Result<EmailMessageDetail> {
        Ok(self
            .email_get_local_inner(email_id, allow_remote_images, false, false)?
            .0)
    }

    /// Read a locally cached email for interactive viewing in a single pass, resolving contact
    /// image rules before HTML sanitization and optionally stripping non-inline attachment payloads.
    pub fn email_reader_local(
        &self,
        email_id: &str,
        allow_remote_images: bool,
        strip_attachments: bool,
    ) -> Result<serde_json::Value> {
        let (mut detail, available, contact_allows) =
            self.email_get_local_inner(email_id, allow_remote_images, true, strip_attachments)?;
        if strip_attachments {
            for att in &mut detail.attachments {
                att.data_b64 = None;
            }
        }
        let mut out = serde_json::to_value(detail).map_err(|_| Error::IntegrityFailed)?;
        if contact_allows {
            out["contact_images_allowed"] = serde_json::Value::Bool(true);
        }
        if strip_attachments {
            out["attachment_available"] =
                serde_json::to_value(available).map_err(|_| Error::IntegrityFailed)?;
        }
        Ok(out)
    }

    fn email_get_local_inner(
        &self,
        email_id: &str,
        allow_remote_images: bool,
        check_contact_images: bool,
        selective_attachments: bool,
    ) -> Result<(EmailMessageDetail, Vec<bool>, bool)> {
        let keys = self.keys()?;
        if let Some(order_id) = email_id.strip_prefix("legacy:") {
            let key = format!("inbox-letter:{order_id}");
            let letter = self
                .workspace
                .private::<serde_json::Value>(keys, &key)?
                .ok_or(Error::NotFound)?;
            let text = letter["text"].as_str().unwrap_or("").to_string();
            let summary = self
                .projected_legacy_letters()?
                .into_iter()
                .find(|s| s.email_id == email_id)
                .ok_or(Error::NotFound)?;
            return Ok((
                EmailMessageDetail {
                    reply_to: reply_recipients(&summary, Vec::new()),
                    summary,
                    cc: Vec::new(),
                    bcc: Vec::new(),
                    text,
                    sanitized_html: None,
                    blocked_remote_images: 0,
                    attachments: Vec::new(),
                    cloud_attachments: Vec::new(),
                    in_reply_to: None,
                    message_id: None,
                    auth_results: None,
                    email_key_gen: None,
                    ai_attribution: None,
                    structured_parts: Vec::new(),
                    pqmail_sender_pinned: false,
                },
                Vec::new(),
                false,
            ));
        }
        if let Some(order_id) = email_id.strip_prefix("legacy-sent:") {
            let key = format!("inbox-job:outgoing:{order_id}");
            let job = self
                .workspace
                .private::<serde_json::Value>(keys, &key)?
                .ok_or(Error::NotFound)?;
            let text = job["text"].as_str().unwrap_or("").to_string();
            let summary = self
                .projected_legacy_letters()?
                .into_iter()
                .find(|s| s.email_id == email_id)
                .ok_or(Error::NotFound)?;
            return Ok((
                EmailMessageDetail {
                    reply_to: reply_recipients(&summary, Vec::new()),
                    summary,
                    cc: Vec::new(),
                    bcc: Vec::new(),
                    text,
                    sanitized_html: None,
                    blocked_remote_images: 0,
                    attachments: Vec::new(),
                    cloud_attachments: Vec::new(),
                    in_reply_to: None,
                    message_id: None,
                    auth_results: None,
                    email_key_gen: None,
                    ai_attribution: None,
                    structured_parts: Vec::new(),
                    pqmail_sender_pinned: false,
                },
                Vec::new(),
                false,
            ));
        }

        let mut cached = self.load_cached_email(email_id)?.ok_or(Error::NotFound)?;
        if !cached.body_cached && self.body_evicted(email_id)? {
            return Err(dmsg_types::invalid("EMAIL_BODY_EVICTED"));
        }
        if cached.body_cached {
            let _ = self.touch_email_body(email_id, now_ms());
        }
        let inline_mode = selective_attachments.then_some(cached.summary.folder != "screener");
        let loaded = self.load_cached_email_body_selective(email_id, inline_mode)?;
        if let Some((body, _)) = &loaded {
            self.refresh_reader_guard(&mut cached, body)?;
        }
        let (body, available) = loaded.unwrap_or_else(|| {
            (
                CachedEmailBody {
                    text: cached.summary.snippet.clone(),
                    ..Default::default()
                },
                Vec::new(),
            )
        });
        let mut contact_allows = false;
        let (sanitized_html, blocked_remote_images) = match body.html.as_deref() {
            Some(raw_html) => {
                // A stranger's images are not decoded before the owner lets them in.
                let files = if cached.summary.folder == "screener" {
                    &[][..]
                } else {
                    &body.attachments[..]
                };
                let san = read_html(
                    raw_html,
                    || {
                        contact_allows = !allow_remote_images
                            && check_contact_images
                            && self
                                .email_contact_allows_images(&cached.summary)
                                .unwrap_or(false);
                        allow_remote_images || contact_allows
                    },
                    mime::embedded_images(files, &body.content_ids),
                );
                (Some(san.html), san.blocked_remote_images)
            }
            None => (None, 0),
        };
        let pqmail_sender_pinned = pqmail_core::smtp::extract_addr_spec(&cached.summary.from)
            .ok()
            .or(cached.summary.mail_from.as_deref())
            .and_then(|addr| self.pqmail_get_pin(addr).ok().flatten())
            .is_some();
        let cat_prefs = self.mail_category_prefs_or_default();
        let sender_proven = guard::transport_auth(&cached).proves_author();
        categories::decorate_summary(&mut cached.summary, sender_proven, &cat_prefs);
        Ok((
            EmailMessageDetail {
                reply_to: reply_recipients(&cached.summary, body.reply_to),
                summary: cached.summary,
                cc: cached.cc,
                bcc: cached.bcc,
                text: body.text,
                sanitized_html,
                blocked_remote_images,
                attachments: body.attachments,
                cloud_attachments: body.cloud_attachments,
                in_reply_to: cached.in_reply_to,
                message_id: cached.message_id,
                auth_results: cached.auth_results,
                email_key_gen: cached.email_key_gen,
                ai_attribution: body.ai_attribution,
                structured_parts: body.structured_parts,
                pqmail_sender_pinned,
            },
            available,
            contact_allows,
        ))
    }

    /// Whether the stored contact explicitly allows images from this authenticated sender.
    /// Screener messages and blocked addresses or domains always require a per-message choice.
    ///
    /// # Errors
    /// Returns a local contact, projection or storage read error.
    pub fn email_contact_allows_images(&self, summary: &EmailMessageSummary) -> Result<bool> {
        if summary.source != "smtp_inbound"
            || !matches!(summary.folder.as_str(), "inbox" | "archive")
            || summary.dmarc_pass != Some(true)
            || !summary.spoof_warnings.is_empty()
            || summary
                .mail_guard
                .as_ref()
                .is_some_and(mail_model::GuardVerdict::has_phishing_warning)
        {
            return Ok(false);
        }
        let (_, from) = mime::parse_from_header(&summary.from);
        let Ok(address) = crate::contacts::normalize_external_email(&from) else {
            return Ok(false);
        };
        let domain = address
            .rsplit_once('@')
            .map(|(_, domain)| domain)
            .unwrap_or("");
        let projection = self.cached_contact_projection()?;
        if projection
            .blocked_external
            .iter()
            .chain(&projection.standalone_blocked_external)
            .any(|rule| rule == &address || rule == domain)
        {
            return Ok(false);
        }
        let mut allowed = false;
        for entry in self.contacts_list(false)? {
            if let Some(rule) = entry
                .record
                .external_emails
                .iter()
                .find(|rule| rule.address == address)
            {
                if entry.record.blocked {
                    return Ok(false);
                }
                allowed |= rule.auto_load_images;
            }
        }
        Ok(allowed)
    }

    /// Build a `VRK_g`-encrypted `EmailHeaderIndex` from a summary for multi-device sync.
    pub(crate) fn build_header_index(summary: &EmailMessageSummary) -> EmailHeaderIndex {
        EmailHeaderIndex {
            v: 1,
            email_id: summary.email_id.clone(),
            folder: summary.folder.clone(),
            date_ms: summary.date_ms,
            from: summary.from.clone(),
            to: summary.to.clone(),
            subject: summary.subject.clone(),
            snippet: summary.snippet.clone(),
            has_attachments: summary.has_attachments,
            security_tier: summary.security_tier.as_str().into(),
            pq_effective: summary.pq_effective,
            thread_id: summary.thread_id.clone(),
        }
    }

    /// Build a `VRK_g`-encrypted `SentMeta` for cross-device Sent sync and PQ Recovery.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_sent_meta(
        payload: &EmailPayload,
        bcc: Vec<String>,
        mek: &Key,
        upload_id: Option<String>,
        bytes: u64,
        security_tier: EmailSecurityTier,
        pq_effective: bool,
        message_id: Option<String>,
    ) -> SentMeta {
        SentMeta {
            v: 1,
            email_id: payload.email_id.clone(),
            date_ms: payload.date_ms,
            from: payload.from.clone(),
            to: payload.to.clone(),
            cc: payload.cc.clone(),
            bcc,
            subject: payload.subject.clone(),
            snippet: make_snippet(&payload.text),
            mek: ByteBuf::from(mek.to_vec()),
            upload_id,
            bytes,
            security_tier: security_tier.as_str().into(),
            pq_effective,
            message_id,
            in_reply_to: payload.in_reply_to.clone(),
            thread_id: payload.thread_id.clone(),
            has_attachments: !payload.attachments.is_empty()
                || !payload.cloud_attachments.is_empty(),
            inline_ciphertext: None,
        }
    }
}

/// Validate a 64-character lowercase non-zero hex email ID.
pub fn validate_email_id(id: &str) -> Result<()> {
    ensure_valid(
        id.len() == 64
            && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            && id.bytes().any(|b| b != b'0'),
        "email_id",
    )
}

fn wire_email_id(local_id: &str) -> &str {
    local_id.strip_prefix("sent:").unwrap_or(local_id)
}

/// Parse an account ID recipient (`AccountId` directly, or normalized from contacts).
pub fn parse_account_recipient(raw: &str) -> Option<AccountId> {
    let address = raw.trim().to_ascii_lowercase();
    address
        .strip_suffix("@dmsg.net")
        .unwrap_or(&address)
        .parse()
        .ok()
}

/// Helper to normalize an email security tier string back into [`EmailSecurityTier`].
pub fn parse_security_tier(raw: &str) -> EmailSecurityTier {
    match raw {
        "pqmail_e2ee_verified" => EmailSecurityTier::PqmailE2eeVerified,
        "pqmail_e2ee_tofu" => EmailSecurityTier::PqmailE2eeTofu,
        "dmsg_e2ee_pq" => EmailSecurityTier::DmsgE2eePq,
        "dmsg_e2ee_classic" => EmailSecurityTier::DmsgE2eeClassic,
        "external_plain" => EmailSecurityTier::ExternalPlain,
        "external_tls_pq" => EmailSecurityTier::ExternalTlsPq,
        "pgp_e2ee" => EmailSecurityTier::PgpE2ee,
        "legacy_letter" => EmailSecurityTier::LegacyLetter,
        _ => EmailSecurityTier::ExternalTls,
    }
}

/// Materialize the final delivery trace after authentication of both the metadata and MIME.
fn parse_inbound_mime(raw: &[u8], meta: &serde_json::Value) -> Result<ParsedMimeEmail> {
    let field = |name: &str| {
        meta[name]
            .as_str()
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 998
                    && s.is_ascii()
                    && !s.bytes().any(|b| b.is_ascii_control())
            })
            .ok_or(Error::IntegrityFailed)
    };
    let mut mime = format!(
        "Return-Path: {}\r\nReceived: {}\r\n",
        field("return_path")?,
        field("received")?
    )
    .into_bytes();
    mime.extend_from_slice(raw);
    Ok(parse_mime_email(&mime))
}

/// Verify the final-block marker and size for every part before exposing MIME bytes.
fn decrypt_inbound_chunks(
    keys: &InboundKeys,
    ctx: &InboundContext<'_>,
    chunks: &[Vec<u8>],
) -> Result<Vec<u8>> {
    ensure(
        !chunks.is_empty() && chunks.len() <= EMAIL_MAX_CHUNKS,
        Error::IntegrityFailed,
    )?;
    let mut raw = Vec::new();
    for (index, part) in chunks.iter().enumerate() {
        let plain = keys
            .open_chunk(ctx, index as u32, index + 1 == chunks.len(), part)
            .map_err(|_| Error::IntegrityFailed)?;
        ensure(
            raw.len() + plain.len() <= MAX_EMAIL_NATIVE_BYTES,
            Error::IntegrityFailed,
        )?;
        raw.extend_from_slice(&plain);
    }
    Ok(raw)
}

/// Verify that a decoded ML-DSA-65 public key has exact length `MLDSA65_PUBLIC_LEN`.
pub(crate) fn decode_optional_pq_sig_pub(b64_str: Option<&str>) -> Result<Option<Vec<u8>>> {
    let Some(s) = b64_str else {
        return Ok(None);
    };
    let bytes = unb64(s)?;
    ensure(bytes.len() == MLDSA65_PUBLIC_LEN, Error::IntegrityFailed)?;
    Ok(Some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn contact_image_rule_only_loads_for_an_allowed_authenticated_sender() {
        use crate::contacts::{ContactInput, ExternalEmailEntry};
        let dir = crate::testing::TempDir::new();
        let mut client = crate::testing::unlocked(&dir.0, false, None);
        let mut summary: EmailMessageSummary = serde_json::from_value(serde_json::json!({
            "email_id": "mail", "folder": "inbox", "source": "smtp_inbound",
            "from": "Studio <studio@example.org>", "subject": "", "snippet": "",
            "date_ms": 1, "stored_at": 1, "read": true, "starred": false,
            "has_attachments": false, "bytes": 0, "security_tier": "external_tls",
            "pq_effective": false, "signature_verified": false, "post_quantum_signed": false,
            "dmarc_pass": true
        }))
        .unwrap();
        assert!(!client.email_contact_allows_images(&summary).unwrap());
        client
            .contact_upsert(
                None,
                None,
                ContactInput {
                    external_emails: vec![ExternalEmailEntry {
                        address: "studio@example.org".into(),
                        trust_screener: false,
                        auto_load_images: true,
                        pgp: None,
                    }],
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(client.email_contact_allows_images(&summary).unwrap());
        summary.folder = "screener".into();
        assert!(!client.email_contact_allows_images(&summary).unwrap());
        summary.folder = "inbox".into();
        summary.dmarc_pass = Some(false);
        assert!(!client.email_contact_allows_images(&summary).unwrap());
        summary.dmarc_pass = Some(true);
        client.contact_block_external("example.org", true).unwrap();
        assert!(!client.email_contact_allows_images(&summary).unwrap());
    }

    #[test]
    fn email_reader_local_strips_non_inline_attachments_and_reads_single_chunk() {
        use crate::contacts::{ContactInput, ExternalEmailEntry};
        let dir = crate::testing::TempDir::new();
        let mut client = crate::testing::unlocked(&dir.0, false, None);
        let email_id = "ab".repeat(32);
        let item = crate::testing::incoming_email(&email_id);
        let inline_png = b"\x89PNG\r\n\x1a\ninline-logo".to_vec();
        let pdf_bytes = b"%PDF-1.7-large-report-payload".to_vec();
        let body = CachedEmailBody {
            text: "Plain report".into(),
            html: Some(
                "<p><img src=\"cid:logo@cid\"><img src=\"https://cdn.example.org/hero.png\"></p>"
                    .into(),
            ),
            attachments: vec![
                EmailAttachment {
                    filename: "logo.png".into(),
                    content_type: "image/png".into(),
                    size: inline_png.len() as u64,
                    sha256: hex::encode(*sha256(&inline_png)),
                    data_b64: Some(b64(&inline_png)),
                },
                EmailAttachment {
                    filename: "report.pdf".into(),
                    content_type: "application/pdf".into(),
                    size: pdf_bytes.len() as u64,
                    sha256: hex::encode(*sha256(&pdf_bytes)),
                    data_b64: Some(b64(&pdf_bytes)),
                },
            ],
            content_ids: vec!["<logo@cid>".into(), String::new()],
            ..Default::default()
        };
        assert!(!client.email_has_cached_header(&email_id).unwrap());
        client.save_cached_email(&item).unwrap();
        client.save_cached_email_body(&email_id, &body).unwrap();
        assert!(client.email_has_cached_header(&email_id).unwrap());

        let stripped = client.email_reader_local(&email_id, false, true).unwrap();
        assert_eq!(stripped["blocked_remote_images"], json!(1));
        assert!(
            stripped["sanitized_html"]
                .as_str()
                .unwrap()
                .contains("data:image/png;base64,")
        );
        assert!(stripped["attachments"][0]["data_b64"].is_null());
        assert!(stripped["attachments"][1]["data_b64"].is_null());
        assert_eq!(stripped["attachment_available"], json!([true, true]));
        assert_eq!(
            client
                .email_attachment_bytes(&email_id, 1)
                .unwrap()
                .as_slice(),
            pdf_bytes.as_slice()
        );

        client
            .contact_upsert(
                None,
                None,
                ContactInput {
                    external_emails: vec![ExternalEmailEntry {
                        address: "studio@example.org".into(),
                        trust_screener: false,
                        auto_load_images: true,
                        pgp: None,
                    }],
                    ..Default::default()
                },
            )
            .unwrap();
        let allowed = client.email_reader_local(&email_id, false, true).unwrap();
        assert_eq!(allowed["contact_images_allowed"], json!(true));
        assert_eq!(allowed["blocked_remote_images"], json!(0));
        assert!(
            allowed["sanitized_html"]
                .as_str()
                .unwrap()
                .contains("https://cdn.example.org/hero.png")
        );
        let once = client.email_reader_local(&email_id, true, true).unwrap();
        assert!(once.get("contact_images_allowed").is_none());
        for html in [None, Some("<p>Text only</p>".into())] {
            let text = CachedEmailBody {
                html,
                ..Default::default()
            };
            client.save_cached_email_body(&email_id, &text).unwrap();
            let read = client.email_reader_local(&email_id, false, true).unwrap();
            assert!(read.get("contact_images_allowed").is_none());
        }
    }

    #[test]
    fn email_queue_consumes_one_editor_revision_and_replays_its_receipt() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let to = c.account().unwrap().id.to_string();
        let input = |target: &str| -> ComposeEmailInput {
            serde_json::from_value(
                serde_json::json!({"to":[target],"subject":"queued","text":"test body"}),
            )
            .unwrap()
        };
        let editor = r#"{"version":1,"active":"a","drafts":{"a":{},"b":{}}}"#;
        c.save_email_editor_checkpoint(1, editor).unwrap();
        assert!(c.queue_email(input("outside@example.org"), "a", 1).is_err());
        assert!(c.queue_email(input(&to), "a", 2).is_err());
        assert_eq!(c.email_editor_checkpoint().unwrap().unwrap().1, editor);
        assert!(!c.mail_automation().unwrap().send);
        assert!(c.mail_automation().unwrap().evict);
        c.set_mail_automation("send", true).unwrap();
        let receipt = c.queue_email(input(&to), "a", 1).unwrap();
        assert_eq!(c.queue_email(input(&to), "a", 1).unwrap(), receipt);
        assert_eq!(
            c.queue_email(input(&to), "b", 1),
            Err(Error::IdempotencyConflict)
        );
        let (revision, state) = c.email_editor_checkpoint().unwrap().unwrap();
        assert_eq!(revision, 2);
        let state: serde_json::Value = serde_json::from_str(&state).unwrap();
        assert_eq!(state["drafts"], serde_json::json!({"b":{}}));
        assert!(state["active"].is_null());
        assert_eq!(c.email_outbox().unwrap().as_array().unwrap().len(), 1);
        let id = receipt["id"].as_str().unwrap();
        c.mail_job_action(id, "pause").unwrap();
        assert_eq!(c.email_outbox().unwrap()[0]["state"], "paused");
        c.mail_job_action(id, "resume").unwrap();
        c.set_mail_automation("send", false).unwrap();
        assert!(c.mail_automation().unwrap().replay);
        assert!(!c.mail_automation().unwrap().send);
        c.cancel_queued_email(receipt["id"].as_str().unwrap())
            .unwrap();
        assert_eq!(c.email_outbox().unwrap(), serde_json::json!([]));
        assert_eq!(c.queue_email(input(&to), "a", 1).unwrap(), receipt);
        assert_eq!(c.email_outbox().unwrap(), serde_json::json!([]));
    }

    #[tokio::test]
    async fn email_key_ring_init_rotation_and_payload_roundtrip() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let me = c.account().unwrap().id.to_string();

        // 1. Initialize EmailKeyRecord at gen=1, then rotate to gen=2.
        let (ring1, pub1) = c.ensure_email_key_ring(false).unwrap();
        assert_eq!(ring1.current_gen, 1);
        assert_eq!(ring1.keys.len(), 1);
        assert!(xwing_validate_public(&pub1).is_ok());

        let (ring2, pub2) = c.ensure_email_key_ring(true).unwrap();
        assert_eq!(ring2.current_gen, 2);
        assert_eq!(ring2.keys.len(), 2);
        assert!(ring2.keys[0].retired_at.is_some());
        assert_ne!(pub1, pub2);

        // 2. Sign EmailKeyDescriptor for current gen=2 (with grace window for gen=1).
        let (desc_b64, _pq_pub) = c
            .sign_current_email_key_descriptor(Some(1), Some(now_ms() + 86_400_000))
            .unwrap();
        assert!(!desc_b64.is_empty());

        // 3. Encrypt payload, wrap MEK to gen=1 (historical!) AND gen=2 (active), unwrap both!
        let email_id =
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string();
        let mut payload = EmailPayload {
            v: 1,
            email_id: email_id.clone(),
            from: me.clone(),
            to: vec![me.clone()],
            cc: Vec::new(),
            subject: "后量子加密邮件测试".into(),
            text: "Hello from dmsg-email/1!".into(),
            html: Some(
                "<p>Hi <script>evil()</script><img src=\"https://tracker.test/p.gif\"></p>".into(),
            ),
            date_ms: 1_800_000_000_000,
            in_reply_to: None,
            thread_id: Some("thread-1".into()),
            structured_parts: Vec::new(),
            attachments: Vec::new(),
            cloud_attachments: Vec::new(),
            email_sig: None,
            pq_sig_pub: None,
        };
        let (sig_b64, pq_pub_b64) = c.sign_email_payload(&payload).unwrap();
        payload.email_sig = Some(sig_b64);
        payload.pq_sig_pub = pq_pub_b64;

        let (mek, ciphertext) = c.encrypt_email_payload(&payload).unwrap();
        let wrapped_gen1 = Client::wrap_email_mek(&pub1, &me, &email_id, 1, &mek).unwrap();
        let wrapped_gen2 = Client::wrap_email_mek(&pub2, &me, &email_id, 2, &mek).unwrap();
        let info = email_envelope_info(&me, &email_id, 2);
        let env: XWingEnvelope = decode(&unb64(&wrapped_gen2).unwrap(), 4096).unwrap();
        let seed = c.email_xwing_seeds(2).unwrap().remove(0).0;
        assert_eq!(
            xwing_open_info(&seed, &env, &info).unwrap().as_slice(),
            &mek[..]
        );
        let early_envelope = crate::pqc::xwing_seal(&pub2, &mek[..], &info).unwrap();
        assert_eq!(
            *c.unwrap_email_mek(&email_id, 2, &b64(&canonical(&early_envelope)))
                .unwrap(),
            *mek
        );

        let unwrapped1 = c.unwrap_email_mek(&email_id, 1, &wrapped_gen1).unwrap();
        let unwrapped2 = c.unwrap_email_mek(&email_id, 2, &wrapped_gen2).unwrap();
        assert_eq!(*unwrapped1, *mek);
        assert_eq!(*unwrapped2, *mek);

        let opened = c
            .decrypt_email_payload(&email_id, &unwrapped2, &ciphertext)
            .unwrap();
        assert_eq!(opened.subject, payload.subject);
        assert_eq!(opened.text, payload.text);

        // 4. VRK_g SentMeta & EmailHeaderIndex round-trip.
        let mut sent_meta = Client::build_sent_meta(
            &payload,
            vec!["secret@example.com".into()],
            &mek,
            None,
            ciphertext.len() as u64,
            EmailSecurityTier::DmsgE2eePq,
            true,
            None,
        );
        // A short body without an upload travels inside SentMeta for other devices.
        sent_meta.inline_ciphertext = Some(ByteBuf::from(ciphertext.clone()));
        let (rg, sealed_sent) = c
            .seal_vrk_email_record("dmsg/email-sent-meta/1", &sent_meta)
            .unwrap();
        let opened_sent: SentMeta = c
            .open_vrk_email_record("dmsg/email-sent-meta/1", rg, &sealed_sent)
            .unwrap();
        assert_eq!(opened_sent.bcc, vec!["secret@example.com".to_string()]);
        assert_eq!(opened_sent.mek.as_slice(), mek.as_slice());
        assert_eq!(opened_sent, sent_meta);
        let reopened = c
            .decrypt_email_payload(
                &email_id,
                &mek,
                opened_sent.inline_ciphertext.as_deref().unwrap(),
            )
            .unwrap();
        assert_eq!(reopened.text, payload.text);

        // 5. Save cached email + body, verify SearchCache finds Chinese pinyin & lock clears cache (SEC01).
        let summary = EmailMessageSummary {
            email_id: email_id.clone(),
            folder: "inbox".into(),
            source: "dmsg_internal".into(),
            from: me.clone(),
            sender_account: Some(me.clone()),
            mail_from: None,
            rcpt_to: Some(me.clone()),
            to: vec![me.clone()],
            subject: payload.subject.clone(),
            snippet: make_snippet(&payload.text),
            date_ms: payload.date_ms,
            stored_at: payload.date_ms,
            read: false,
            starred: false,
            has_attachments: false,
            bytes: ciphertext.len() as u64,
            security_tier: EmailSecurityTier::DmsgE2eePq,
            pq_effective: true,
            signature_verified: true,
            post_quantum_signed: true,
            dmarc_pass: None,
            expires_at: None,
            thread_id: payload.thread_id.clone(),
            legacy_body_unrecoverable: false,
            spoof_warnings: Vec::new(),
            wire_format: Some("dmsg-email/1".into()),
            is_bcc_copy: false,
            bounced: Vec::new(),
            mail_guard: None,
            effective_category: mail_model::MailCategory::Primary,
            raw_category: mail_model::MailCategory::Primary,
            category_source: CategorySource::Model,
        };
        c.save_cached_email(&CachedEmailItem {
            summary,
            upload_id: None,
            email_key_gen: Some(2),
            wrapped_mek: Some(wrapped_gen2),
            mek_b64: Some(b64(&mek[..])),
            inline_ciphertext: None,
            auth_results: None,
            evidence: None,
            cc: Vec::new(),
            bcc: Vec::new(),
            in_reply_to: None,
            message_id: None,
            references: Vec::new(),
            body_cached: true,
        })
        .unwrap();
        c.save_cached_email_body(
            &email_id,
            &CachedEmailBody {
                text: payload.text.clone(),
                html: payload.html.clone(),
                attachments: Vec::new(),
                cloud_attachments: Vec::new(),
                ..Default::default()
            },
        )
        .unwrap();

        let hits = c.search_emails("houliangzi", Some("inbox"), 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].summary.email_id, email_id);

        // Detail sanitizes HTML and blocks remote tracker by default.
        let detail = c.email_get_local(&email_id, false).unwrap();
        assert_eq!(detail.blocked_remote_images, 1);
        assert!(!detail.sanitized_html.as_deref().unwrap().contains("script"));
        assert!(
            !detail
                .sanitized_html
                .as_deref()
                .unwrap()
                .contains("tracker.test")
        );

        // A local-only body stays readable after clear, even with a usable key.
        assert_eq!(c.email_body_status().unwrap()["clearable_records"], 0);
        c.clear_email_bodies().unwrap();
        assert!(c.load_cached_email_body(&email_id).unwrap().is_some());
        let mut item = c.load_cached_email(&email_id).unwrap().unwrap();
        item.summary.source = "sent".into();
        item.summary.stored_at = now_ms();
        item.email_key_gen = None;
        item.wrapped_mek = None;
        item.inline_ciphertext = Some(b64(&ciphertext));
        c.save_cached_email(&item).unwrap();
        c.confirm_body_source(&email_id, None).unwrap();
        assert_eq!(c.email_body_status().unwrap()["clearable_records"], 1);
        let generation = c.email_body_generation();
        c.clear_email_bodies().unwrap();
        assert_ne!(generation, c.email_body_generation());
        assert!(c.body_evicted(&email_id).unwrap());
        assert!(c.load_cached_email_body(&email_id).unwrap().is_none());
        assert!(!c.load_cached_email(&email_id).unwrap().unwrap().body_cached);
        assert_eq!(c.search_emails("houliangzi", None, 10).unwrap().len(), 1);
        let restored = get_email(&c.hold(), &email_id, false).await.unwrap();
        assert_eq!(restored.text, payload.text);
        assert!(!c.body_evicted(&email_id).unwrap());
        assert!(c.load_cached_email_body(&email_id).unwrap().is_some());

        let unrelated = c.body_stamp("other").unwrap();
        let stamp = c.body_stamp(&email_id).unwrap();
        c.set_mail_automation("evict", true).unwrap();
        let row = c.email_body_status().unwrap();
        assert_eq!(row["clearable_records"], 1);
        let hold = c.hold();
        let unlocked = crate::hold::Unlocked::new(&hold).await.unwrap();
        bodies::trim(&unlocked, true, None).await.unwrap();
        assert_eq!(c.body_stamp("other").unwrap(), unrelated);
        let evicted = c.body_stamp(&email_id).unwrap();
        assert_ne!(evicted, stamp);
        // Starring it while its body is on the way leaves the download valid.
        let mut item = c.load_cached_email(&email_id).unwrap().unwrap();
        item.summary.starred = !item.summary.starred;
        c.save_cached_email(&item).unwrap();
        assert_eq!(c.body_stamp(&email_id).unwrap(), evicted);
        c.received_email_cache(&email_id).unwrap();
        let sent_id = format!("sent:{email_id}");
        assert!(c.body_evicted(&sent_id).unwrap() && !c.body_evicted(&email_id).unwrap());
        assert_eq!(
            crate::error_code(&c.email_get_local(&sent_id, false).unwrap_err()),
            "EMAIL_BODY_EVICTED"
        );

        // 6. Legacy outgoing letter with empty text projects as legacy_body_unrecoverable = true.
        let keys = c.keys().unwrap();
        c.workspace
            .put_private(
                keys,
                "inbox-job:outgoing:oldorder1",
                &json!({
                    "recipient": me,
                    "text": "",
                    "sent_at": 1_700_000_000_000u64,
                }),
            )
            .unwrap();
        c.email_index.forget_letters();
        let sent_list = c.emails_list(Some("sent"), usize::MAX).unwrap();
        let legacy_sent = sent_list
            .iter()
            .find(|s| s.email_id == "legacy-sent:oldorder1")
            .unwrap();
        assert!(legacy_sent.legacy_body_unrecoverable);
        assert_eq!(legacy_sent.date_ms, 1_700_000_000_000);
        assert_eq!(legacy_sent.security_tier, EmailSecurityTier::LegacyLetter);
    }

    #[test]
    fn attachment_metadata_is_signed_and_large_bodies_open_from_cache() {
        let dir = crate::testing::TempDir::new();
        let c = crate::testing::unlocked(&dir.0, false, None);
        let mut payload: EmailPayload = serde_json::from_value(json!({
            "v":1, "email_id": "12".repeat(32), "from":"sender", "to":[],
            "date_ms":1, "subject":"report", "text":"",
            "cloud_attachments":[{"filename":"report", "content_type":"text/plain",
            "size":1,"sha256":"34".repeat(32),"expires_at":42,"share_url":"https://example.test/a"}]
        }))
        .unwrap();
        let signed = payload_canonical_sha256(&payload);
        payload.cloud_attachments[0].share_url.push('b');
        assert_ne!(signed, payload_canonical_sha256(&payload));

        let body = CachedEmailBody {
            text: "a".repeat(crate::workspace::MAX_PRIVATE),
            ..Default::default()
        };
        payload.text = body.text.clone();
        let (mek, ciphertext) = c.encrypt_email_payload(&payload).unwrap();
        assert!(ciphertext.len() > crate::crypto::MAX_SEALED);
        assert_eq!(
            c.decrypt_email_payload(&payload.email_id, &mek, &ciphertext)
                .unwrap()
                .text
                .len(),
            body.text.len()
        );
        c.save_cached_email_body(&payload.email_id, &body).unwrap();
        assert_eq!(
            c.load_cached_email_body(&payload.email_id)
                .unwrap()
                .unwrap()
                .text
                .len(),
            body.text.len()
        );
    }

    #[tokio::test]
    async fn email_notifications_follow_direct_arrivals_after_an_empty_sync() {
        use crate::notifications::{Target, item_id};
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let peer = AccountId([5; 12]).to_string();
        let blocked = AccountId([6; 12]).to_string();
        c.set_blocked_account(&blocked, true).unwrap();
        let base = format!("/v1/inboxes/{account}");
        let mailbox = item_id(&account, &Target::Email(None));
        let row = |cursor: u64, id: u64, sender: &str, read| {
            json!({
                "cursor":cursor,"value":{"email_id":format!("{id:064x}"),"source":"dmsg_internal",
                    "folder":"inbox","sender_account":sender,"read":read,"stored_at":1}
            })
        };
        let mut requests = Vec::new();
        for (after, next, rows) in [
            (0, 0, vec![]),
            (0, 1, vec![row(1, 1, &peer, false)]),
            (1, 2, vec![row(2, 2, &blocked, false)]),
            // An unseen Screener entry at cursor 3 was approved on another device.
            (2, 4, vec![row(4, 3, &peer, false)]),
            (4, 5, vec![row(5, 1, &peer, true)]),
        ] {
            for (stream, start, end, entries) in [
                ("emails", after, next, rows),
                ("emails-index", 0, 0, vec![]),
                ("emails-sent", 0, 0, vec![]),
            ] {
                requests.push((
                    "GET",
                    format!("{base}/{stream}?after={start}&limit=100"),
                    Some(json!({"ok":true,"data":{"entries":entries,"next_cursor":end}})),
                ));
            }
        }
        let server = crate::testing::scripted_relay(&mut c, requests).await;
        crate::testing::sync_mail(&c.hold()).await.unwrap();
        for (cursor, unread) in [(1, 1), (2, 1), (4, 2), (5, 1)] {
            crate::testing::sync_mail(&c.hold()).await.unwrap();
            let item = c
                .workspace
                .store
                .notification_item(&mailbox)
                .unwrap()
                .unwrap();
            assert_eq!((item.version, item.sync_seq, item.notified), (1, 0, 0));
            assert_eq!(
                c.workspace.store.meta::<u64>(EMAIL_CURSOR_KEY).unwrap(),
                Some(cursor)
            );
            assert_eq!(item.unread, Some(unread));
            assert_eq!(item.hint_id, (cursor <= 2).then(|| format!("{:064x}", 1)));
            assert_eq!(c.status().unwrap().inbox_unread, unread);
            assert_eq!(c.email_counts().unwrap().inbox_unread as u64, unread);
        }
        c.set_blocked_account(&blocked, false).unwrap();
        assert_eq!(c.status().unwrap().inbox_unread, 2);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn email_sync_drains_pages_and_retries_sent_after_root_recovery() {
        use crate::root::RootKeys;
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let me = c.account().unwrap().id;
        let base = format!("/v1/inboxes/{me}");
        let page = |entries: Vec<serde_json::Value>, cursor| {
            Some(json!({"ok":true,"data":{"entries":entries,"next_cursor":cursor}}))
        };
        let row = |n| json!({"cursor":n,"value":{"email_id":format!("{n:064x}"),"source":"dmsg_internal","stored_at":1}});
        let payload: EmailPayload = serde_json::from_value(json!({
            "v":1,"email_id":format!("{:064x}",1),"from":me.to_string(),"to":[me.to_string()],
            "date_ms":1,"subject":"recoverable","text":"sent body"
        }))
        .unwrap();
        let (mek, ct) = c.encrypt_email_payload(&payload).unwrap();
        let mut meta = Client::build_sent_meta(
            &payload,
            Vec::new(),
            &mek,
            None,
            ct.len() as u64,
            EmailSecurityTier::ExternalTls,
            false,
            None,
        );
        meta.inline_ciphertext = Some(ByteBuf::from(ct));
        let (rg, encrypted) = c
            .seal_vrk_email_record("dmsg/email-sent-meta/1", &meta)
            .unwrap();
        let sent = page(
            vec![
                json!({"email_id":payload.email_id,"cursor":1,"root_generation":rg,"ciphertext":encrypted}),
            ],
            1,
        );
        let server = crate::testing::scripted_relay(
            &mut c,
            vec![
                (
                    "GET",
                    format!("{base}/emails?after=0&limit=100"),
                    Some(json!({"ok":true,"data":{
                        "entries": (1..=40).map(row).collect::<Vec<_>>(),
                        "next_cursor":40, "has_more":true
                    }})),
                ),
                (
                    "GET",
                    format!("{base}/emails?after=40&limit=100"),
                    page((41..=101).map(row).collect(), 101),
                ),
                (
                    "GET",
                    format!("{base}/emails-index?after=0&limit=100"),
                    page(vec![], 0),
                ),
                (
                    "GET",
                    format!("{base}/emails-sent?after=0&limit=100"),
                    sent.clone(),
                ),
                (
                    "GET",
                    format!("{base}/emails?after=101&limit=100"),
                    page(vec![], 101),
                ),
                (
                    "GET",
                    format!("{base}/emails-index?after=0&limit=100"),
                    page(vec![], 0),
                ),
                ("GET", format!("{base}/emails-sent?after=0&limit=100"), sent),
            ],
        )
        .await;
        let original = c.root.replace(RootKeys::single(2, [9; 32]));
        assert_eq!(
            crate::testing::receive_all(&c.hold()).await.unwrap_err(),
            Error::RecoveryIncomplete
        );
        assert_eq!(c.emails_list(Some("inbox"), usize::MAX).unwrap().len(), 101);
        let mailbox = crate::notifications::item_id(
            &me.to_string(),
            &crate::notifications::Target::Email(None),
        );
        let history = c
            .workspace
            .store
            .notification_item(&mailbox)
            .unwrap()
            .unwrap();
        assert_eq!(history.unread, Some(101));
        assert_eq!(history.version, history.notified);
        assert_eq!(
            c.workspace
                .store
                .meta::<u64>(EMAIL_SENT_CURSOR_KEY)
                .unwrap(),
            None
        );
        c.root = original;
        assert_eq!(
            crate::testing::receive_all(&c.hold()).await.unwrap()["synced_sent"],
            1
        );
        let sent_copy = c.emails_list(Some("sent"), usize::MAX).unwrap().remove(0);
        assert_eq!(sent_copy.email_id, format!("sent:{}", payload.email_id));
        assert_eq!(
            c.email_thread(&sent_copy.email_id)
                .unwrap()
                .into_iter()
                .map(|item| item.email_id)
                .collect::<Vec<_>>(),
            [payload.email_id.clone(), sent_copy.email_id.clone()]
        );
        let detail = get_email(&c.hold(), &sent_copy.email_id, false)
            .await
            .unwrap();
        assert_eq!(detail.text, "sent body");
        assert!(!detail.summary.signature_verified);
        server.await.unwrap();
        let original_id = &payload.email_id;
        let deletion = |cursor, sent: bool| {
            let value = json!({"email_id":original_id,"deleted":true});
            if sent {
                json!({"cursor":cursor,"email_id":original_id,"deleted":true})
            } else {
                json!({"cursor":cursor,"value":value})
            }
        };
        let mark = || {
            (
                "POST",
                format!("{base}/emails/mark"),
                Some(json!({"ok":true,"data":{}})),
            )
        };
        let next = crate::testing::scripted_relay(
            &mut c,
            vec![
                mark(),
                mark(),
                (
                    "GET",
                    format!("{base}/emails?after=101&limit=100"),
                    page(vec![deletion(102, false)], 102),
                ),
                (
                    "GET",
                    format!("{base}/emails-index?after=0&limit=100"),
                    page(vec![], 0),
                ),
                (
                    "GET",
                    format!("{base}/emails-sent?after=1&limit=100"),
                    page(vec![], 1),
                ),
                (
                    "GET",
                    format!("{base}/emails?after=102&limit=100"),
                    page(vec![], 102),
                ),
                (
                    "GET",
                    format!("{base}/emails-index?after=0&limit=100"),
                    page(vec![], 0),
                ),
                (
                    "GET",
                    format!("{base}/emails-sent?after=1&limit=100"),
                    page(vec![deletion(2, true)], 2),
                ),
            ],
        )
        .await;
        // Restoring a trashed Sent copy returns it to Sent, not to the Inbox.
        for (folder, expected) in [("trash", "trash"), ("inbox", "sent")] {
            let hold = c.hold();
            mark_email(&hold, &sent_copy.email_id, Some(folder), None, None)
                .await
                .unwrap();
            let h = crate::hold::Unlocked::new(&hold).await.unwrap();
            mutations::replay(&h, &lanes::Requests::all())
                .await
                .unwrap();
            let item = c.load_cached_email(&sent_copy.email_id).unwrap().unwrap();
            assert_eq!(item.summary.folder, expected);
        }
        crate::testing::receive_all(&c.hold()).await.unwrap();
        assert!(c.load_cached_email(original_id).unwrap().is_none());
        assert!(c.load_cached_email(&sent_copy.email_id).unwrap().is_some());
        crate::testing::receive_all(&c.hold()).await.unwrap();
        assert!(c.load_cached_email(&sent_copy.email_id).unwrap().is_none());
        assert!(
            c.load_cached_email_body(&sent_copy.email_id)
                .unwrap()
                .is_none()
        );
        next.await.unwrap();
    }

    #[tokio::test]
    async fn smtp_keeps_attachments_private_bcc_batches_and_partial_delivery() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        // An inline Sent copy lets the fixture focus on SMTP and the retry journal.
        c.keys.as_mut().unwrap().pq_signing = None;
        let me = c.account().unwrap().id;
        let route = "/v1/emails/send-external".to_string();
        let server = crate::testing::scripted_relay(
            &mut c,
            vec![
                (
                    "POST",
                    route.clone(),
                    Some(json!({"ok":true,"data":{"message_id":"<1@example.test>"}})),
                ),
                (
                    "POST",
                    route,
                    Some(json!({"ok":false,"error":{"code":"FORBIDDEN","message":"refused"}})),
                ),
                (
                    "POST",
                    format!("/v1/inboxes/{me}/emails-sent"),
                    Some(json!({"ok":true,"data":{}})),
                ),
            ],
        )
        .await;
        let input = serde_json::from_value(json!({
            "from_address":"private-alias@dmsg.net","from_display_name":"Private Name",
            "to":[], "bcc":["one@example.test","two@example.test"],"subject":"收据","text":"attached",
            "attachments":[{"filename":"收据.bin","content_type":"application/octet-stream","data_b64":b64(&[0, 255, 3])}]
        })).unwrap();
        let sent = send_email(&c.hold(), input).await.unwrap();
        assert_eq!(sent["security_tier"], "external_tls");
        assert_eq!(
            sent["undelivered"],
            json!([{"recipient":"two@example.test","name":"two@example.test","code":"EMAIL_OUTBOUND_REFUSED"}])
        );
        assert_eq!(c.emails_list(Some("sent"), usize::MAX).unwrap().len(), 1);
        run_mail(&c.hold(), false).await.unwrap();
        let requests = server.await.unwrap();
        let security = crate::testing::account_state(&c).security;
        for (idx, recipient) in ["one@example.test", "two@example.test"]
            .into_iter()
            .enumerate()
        {
            let command: serde_json::Value = decode(&requests[idx], MAX_RECORD).unwrap();
            let request: serde_json::Value = crate::cloud::verify_command(
                command["cose_sign1"].as_str().unwrap(),
                &security.snapshot.issuer,
                &security.devices,
                "dmsg/email/send-external/v1",
            )
            .unwrap();
            let raw = unb64(request["raw_mime_b64"].as_str().unwrap()).unwrap();
            let parsed = parse_mime_email(&raw);
            assert_eq!(parsed.from, "private-alias@dmsg.net");
            assert_eq!(parsed.to, [recipient]);
            assert_eq!(parsed.attachments[0].filename, "收据.bin");
            assert_eq!(parsed.attachments[0].data, [0, 255, 3]);
            assert!(!String::from_utf8_lossy(&raw).contains("Bcc:"));
        }
    }

    #[tokio::test]
    async fn a_refused_sent_copy_waits_alone_and_a_dropped_one_is_forgotten() {
        use crate::hold::Hold;
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let route = format!("/v1/inboxes/{}/emails-sent", c.account().unwrap().id);
        let refused = |code: &str| json!({"ok":false,"error":{"code":code,"message":"no"}});
        let ids = ["11", "22", "33"].map(|id| id.repeat(32));
        for id in &ids {
            let job = json!({"email_id":id,"root_generation":1,"ciphertext":"AA","bytes":1});
            c.workspace
                .put_private(
                    c.keys().unwrap(),
                    &format!("{}{id}", operations::EMAIL_SENT_JOB_PREFIX),
                    &job,
                )
                .unwrap();
        }
        let server = crate::testing::scripted_relay(
            &mut c,
            vec![
                ("POST", route.clone(), Some(refused("FORBIDDEN"))),
                ("POST", route.clone(), Some(refused("RESULT_EXPIRED"))),
                ("POST", route, Some(json!({"ok":true,"data":{}}))),
            ],
        )
        .await;
        let hold = c.hold();
        let h = crate::hold::Unlocked::new(&hold).await.unwrap();
        let pass = operations::archive_sent(&h, &lanes::Requests::all())
            .await
            .unwrap();
        assert!(pass.due.is_some());
        // The dropped copy was forgotten without holding back the third copy.
        let left = h
            .with(|c| {
                c.workspace
                    .readable::<serde_json::Value>(c.keys()?, operations::EMAIL_SENT_JOB_PREFIX)
            })
            .await
            .unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].1["email_id"], ids[0]);
        assert_eq!(left[0].1["error"], "FORBIDDEN");
        let again = operations::archive_sent(&h, &lanes::Requests::all())
            .await
            .unwrap();
        assert_eq!(again.due, pass.due);
        // The relay never sees this device's own bookkeeping.
        for body in server.await.unwrap() {
            assert!(!String::from_utf8_lossy(&body).contains("retry_at"));
        }
    }

    #[tokio::test]
    async fn deleting_a_screened_message_that_is_already_gone_succeeds() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let ids = ["11".repeat(32), "22".repeat(32)];
        for id in &ids {
            c.save_cached_email(&sample_email(&account, id, "screener", false))
                .unwrap();
        }
        let gone = json!({"ok":false,"error":{"code":"NOT_FOUND","message":"gone"}});
        let route = format!("/v1/inboxes/{account}/emails/screener");
        let server = crate::testing::scripted_relay(
            &mut c,
            vec![
                ("POST", route.clone(), Some(gone.clone())),
                ("POST", route, Some(gone)),
            ],
        )
        .await;
        decide_screener(&c.hold(), &ids[0], "delete", Some(false))
            .await
            .unwrap();
        assert!(c.load_cached_email(&ids[0]).unwrap().is_none());
        // Nothing was blocked, so that answer is still an error.
        assert_eq!(
            decide_screener(&c.hold(), &ids[1], "block", None).await,
            Err(Error::NotFound)
        );
        assert!(c.load_cached_email(&ids[1]).unwrap().is_some());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_screener_decision_without_an_answer_is_settled_or_can_be_retried() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let ids = ["11", "22", "33", "44", "55"].map(|id| id.repeat(32));
        for id in &ids {
            c.save_cached_email(&sample_email(&account, id, "screener", false))
                .unwrap();
        }
        let route = format!("/v1/inboxes/{account}/emails/screener");
        let moved = json!({"ok":false,"error":{"code":"VERSION_CONFLICT","message":"moved"}});
        let gone = json!({"ok":false,"error":{"code":"NOT_FOUND","message":"gone"}});
        let allowed = json!({"ok":true,"data":{"email_id":ids[0],"folder":"inbox","cursor":7}});
        let blocked = json!({"ok":true,"data":{"email_id":ids[1],"decision":"block"}});
        let answers = [
            None,
            Some(allowed),
            None,
            Some(blocked),
            None,
            None,
            None,
            Some(moved),
            None,
            Some(gone),
        ];
        let script = answers.map(|answer| ("POST", route.clone(), answer));
        let server = crate::testing::scripted_relay(&mut c, script.into()).await;
        // The first request had let one through and blocked the other.
        for (id, decision) in ids.iter().zip(["allow", "block"]) {
            decide_screener(&c.hold(), id, decision, None)
                .await
                .unwrap();
        }
        let folder = |c: &Client, id| Some(c.load_cached_email(id).unwrap()?.summary.folder);
        assert_eq!(folder(&c, &ids[0]).as_deref(), Some("inbox"));
        assert_eq!(folder(&c, &ids[1]), None);
        // Still nothing: the message stays, and the owner can try again.
        let error = decide_screener(&c.hold(), &ids[2], "delete", None)
            .await
            .unwrap_err();
        assert_eq!(crate::error_code(&error), "NETWORK_UNAVAILABLE");
        assert_eq!(folder(&c, &ids[2]).as_deref(), Some("screener"));
        // A different device acted first. Neither response proves our decision.
        for (id, decision, error) in [
            (&ids[3], "allow", Error::VersionConflict),
            (&ids[4], "block", Error::NotFound),
        ] {
            assert_eq!(
                decide_screener(&c.hold(), id, decision, None).await,
                Err(error)
            );
            assert_eq!(folder(&c, id).as_deref(), Some("screener"));
        }
        for [first, retry] in server.await.unwrap().as_chunks::<2>().0 {
            assert_eq!(
                first, retry,
                "the signed decision must survive a lost answer"
            );
        }
    }

    #[tokio::test]
    async fn a_screener_decision_whose_signature_ran_out_is_not_reported_as_expired() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let ids = ["11", "22", "33"].map(|id| id.repeat(32));
        for id in &ids {
            c.save_cached_email(&sample_email(&account, id, "screener", false))
                .unwrap();
        }
        let route = format!("/v1/inboxes/{account}/emails/screener");
        // This device refuses a signature past its deadline before it asks. Here the
        // relay says so, which needs no 45-second wait.
        let failed = |code: &str| Some(json!({"ok":false,"error":{"code":code,"message":code}}));
        let answers = [
            None,
            failed("EXPIRED"),
            failed("NOT_FOUND"),
            None,
            failed("EXPIRED"),
            None,
            failed("EXPIRED"),
        ];
        let script = answers.map(|answer| ("POST", route.clone(), answer));
        let server = crate::testing::scripted_relay(&mut c, script.into()).await;
        // The first request had deleted it, which a newly signed one confirms.
        decide_screener(&c.hold(), &ids[0], "delete", None)
            .await
            .unwrap();
        assert!(c.load_cached_email(&ids[0]).unwrap().is_none());
        // Nobody knows whether these went through. The owner can try again.
        for (id, decision) in ids[1..].iter().zip(["allow", "block"]) {
            let error = decide_screener(&c.hold(), id, decision, None)
                .await
                .unwrap_err();
            assert_eq!(crate::error_code(&error), "NETWORK_UNAVAILABLE");
            let kept = c.load_cached_email(id).unwrap().unwrap();
            assert_eq!(kept.summary.folder, "screener");
        }
        let sent = server.await.unwrap();
        assert_eq!(sent[0], sent[1]);
        assert_ne!(sent[1], sent[2]);
    }

    #[tokio::test]
    async fn smtp_unknown_receipt_repairs_the_sent_copy_without_resending() {
        // A standby relay may confirm acceptance without an internet Message-ID.
        for mid in [Some("<receipt@eu-west-1.amazonses.com>"), None] {
            smtp_unknown_receipt_case(mid).await;
        }
    }

    async fn smtp_unknown_receipt_case(mid: Option<&str>) {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        c.keys.as_mut().unwrap().pq_signing = None;
        let base = format!("/v1/inboxes/{}", c.account().unwrap().id);
        let receipt = format!("{base}/outbound-receipts/*");
        let unknown =
            Some(json!({"ok":false,"error":{"code":"EXECUTION_UNKNOWN","message":"awaiting SES"}}));
        let page = Some(json!({"ok":true,"data":{"entries":[],"next_cursor":0}}));
        let server = crate::testing::scripted_relay(
            &mut c,
            vec![
                ("POST", "/v1/emails/send-external".into(), unknown),
                (
                    "GET",
                    format!("{base}/emails?after=0&limit=100"),
                    page.clone(),
                ),
                (
                    "GET",
                    format!("{base}/emails-index?after=0&limit=100"),
                    page.clone(),
                ),
                ("GET", format!("{base}/emails-sent?after=0&limit=100"), page),
                (
                    "GET",
                    receipt,
                    Some(json!({"ok":true,"data":{"message_id":mid}})),
                ),
                (
                    "POST",
                    format!("{base}/emails-sent"),
                    Some(json!({"ok":true,"data":{}})),
                ),
            ],
        )
        .await;
        let input = serde_json::from_value(json!({"from_address":"private-alias@dmsg.net",
            "to":["one@example.test"],"subject":"receipt","text":"test"}))
        .unwrap();
        let sent = send_email(&c.hold(), input).await.unwrap();
        assert_eq!(sent["pending"], true);
        assert_eq!(sent["error"], "EXECUTION_UNKNOWN");
        // The cooldown is over. Automatic sending is off, and only the receipt is read.
        outbox::expire_cooldowns(&c);
        crate::testing::sync_mail(&c.hold()).await.unwrap();
        let rows = c.emails_list(Some("sent"), usize::MAX).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            c.load_cached_email(&rows[0].email_id)
                .unwrap()
                .unwrap()
                .message_id
                .as_deref(),
            mid
        );
        assert!(
            c.workspace
                .private_after::<serde_json::Value>(
                    c.keys().unwrap(),
                    operations::EMAIL_SENT_JOB_PREFIX,
                    "",
                    1
                )
                .unwrap()
                .is_empty()
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn email_key_maintenance_tracks_later_vault_devices_and_requires_a_synced_key() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let device = c.device_id().unwrap();
        let me = c.account().unwrap().id;
        let route = format!("/public/inboxes/{me}/email-key");
        let descriptor = Some(json!({"ok":true,"data":{
            "email_key_gen":1, "bound_root_generation":1, "post_quantum_signed":false,
            "signer_device_id":hex::encode(*device)
        }}));
        let server =
            crate::testing::scripted_relay(&mut c, vec![("GET", route, descriptor); 3]).await;
        let mut security = crate::testing::account_state(&c).security;
        security.certified_at = now_ms();
        c.published = Some(security.certified_at);
        c.security = Some(security.clone());
        c.ensure_email_key_ring(false).unwrap();
        assert!(maintenance::prepare(&c.hold()).await.unwrap().is_none());
        let (later, record) = crate::testing::device(9, None);
        security.snapshot.security_epoch += 1;
        security.devices.insert(later, record);
        c.security = Some(security.clone());
        assert!(maintenance::prepare(&c.hold()).await.unwrap().is_none());
        assert!(
            c.email_key_record().unwrap().unwrap().keys[0]
                .vault_unlock_devices
                .contains(&hex::encode(*later))
        );
        security.snapshot.security_epoch += 1;
        security.devices.remove(&later);
        c.security = Some(security);
        assert!(maintenance::prepare(&c.hold()).await.unwrap().is_some());
        assert_eq!(c.email_key_record().unwrap().unwrap().current_gen, 2);
        assert_eq!(
            publish_email_key(&c.hold(), None, None).await.unwrap_err(),
            Error::RekeyRequired
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn content_sync_publishes_missing_reply_key_after_upload() {
        use axum::{
            Router,
            body::Bytes,
            http::{Method, StatusCode, Uri},
            response::IntoResponse,
            routing::any,
        };
        use std::sync::{Arc, Mutex};

        #[derive(Default)]
        struct State {
            plan: serde_json::Value,
            descriptor: Option<serde_json::Value>,
            publishes: usize,
            requests: usize,
        }

        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let me = c.account().unwrap().id.to_string();
        let base = c.base().unwrap();
        let device = c.device_id().unwrap();
        let security = crate::testing::account_state(&c).security;
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        let me_for_srv = me.clone();
        let base_for_srv = base.clone();
        let sec_for_srv = security.clone();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().fallback(any(move |method: Method, uri: Uri, body: Bytes| {
            let mut s = shared.lock().unwrap();
            s.requests += 1;
            let path = uri.path();
            let mut status = StatusCode::OK;
            let data = if method == Method::GET && path == format!("/public/inboxes/{me_for_srv}/email-key") {
                match &s.descriptor {
                    Some(desc) => desc.clone(),
                    None => {
                        status = StatusCode::NOT_FOUND;
                        serde_json::Value::Null
                    }
                }
            } else if method == Method::POST && path == format!("{base_for_srv}/exports") {
                json!({
                    "account": me_for_srv, "scope": "cloud_snapshot", "through": 0,
                    "counts": [], "content_sync": 1, "export_id": "aa".repeat(32),
                    "expires_at": now_ms() + 60_000,
                })
            } else if method == Method::GET && path.starts_with(&format!("{base_for_srv}/exports/")) {
                json!({"entries": [], "next_cursor": 0, "inventory_end": true})
            } else if method == Method::POST && path.ends_with("/close") {
                json!({"closed": true})
            } else if method == Method::GET && path.contains("/uploads/") {
                status = StatusCode::NOT_FOUND;
                serde_json::Value::Null
            } else if method == Method::POST && path == format!("{base_for_srv}/uploads") {
                let wrapper: serde_json::Value = decode(&body, MAX_RECORD).unwrap();
                s.plan = crate::cloud::verify_command::<serde_json::Value>(
                    wrapper["cose_sign1"].as_str().unwrap(),
                    &sec_for_srv.snapshot.issuer,
                    &sec_for_srv.devices,
                    "dmsg/upload/reserve/v1",
                )
                .unwrap();
                json!({})
            } else if method == Method::PUT && path.contains("/uploads/") {
                json!({})
            } else if method == Method::POST && path.ends_with("/uploads/finalize") {
                json!({
                    "upload_id": s.plan["upload_id"],
                    "object_id": s.plan["object_id"],
                    "version_id": s.plan["version_id"],
                    "digest": s.plan["manifest_digest"],
                })
            } else if method == Method::GET && path.starts_with(&format!("{base_for_srv}/operations/")) {
                json!({"found": false})
            } else if method == Method::POST && path == format!("{base_for_srv}/vault") {
                let wrapper: serde_json::Value = decode(&body, MAX_RECORD).unwrap();
                let payload = crate::cloud::verify_command::<serde_json::Value>(
                    wrapper["cose_sign1"].as_str().unwrap(),
                    &sec_for_srv.snapshot.issuer,
                    &sec_for_srv.devices,
                    "dmsg/vault/revision/v1",
                )
                .unwrap();
                let rev = payload["revision_id"].as_str().unwrap();
                json!({"revision_id": rev, "head": rev, "conflict": false, "tombstone": false, "cursor": 0})
            } else if method == Method::GET && path == format!("{base_for_srv}/content/changes") {
                json!({"content_sync": 1, "account": me_for_srv, "entries": [], "through": 0, "next_cursor": 0, "end": true})
            } else if method == Method::POST && path == format!("/v1/inboxes/{me_for_srv}/email-key") {
                let wrapper: serde_json::Value = decode(&body, MAX_RECORD).unwrap();
                let payload = crate::cloud::verify_command::<serde_json::Value>(
                    wrapper["cose_sign1"].as_str().unwrap(),
                    &sec_for_srv.snapshot.issuer,
                    &sec_for_srv.devices,
                    "dmsg/email/key/v1",
                )
                .unwrap();
                let cose_bytes = unb64(payload["cose_sign"].as_str().unwrap()).unwrap();
                let pq_key = decode_optional_pq_sig_pub(payload["pq_sig_pub"].as_str()).unwrap();
                let verified = dmsg_protocol::email::verify_email_key_descriptor(
                    &cose_bytes,
                    &sec_for_srv.snapshot,
                    &sec_for_srv.devices,
                    sec_for_srv.pq.as_ref(),
                    Some(&sec_for_srv.pq_commitments),
                    pq_key.as_deref(),
                )
                .unwrap();
                assert_eq!(verified.payload.email_key_gen, 1);
                s.publishes += 1;
                s.descriptor = Some(json!({
                    "cose_sign": payload["cose_sign"],
                    "email_key_gen": verified.payload.email_key_gen,
                    "bound_root_generation": verified.payload.bound_root_generation,
                    "post_quantum_signed": verified.post_quantum_signed,
                    "signer_device_id": hex::encode(*device),
                }));
                json!({"published": true})
            } else if method == Method::GET && path == format!("/v1/inboxes/{me_for_srv}/projection") {
                json!({"applied_contact_updated_at": 0})
            } else if method == Method::POST && path == format!("{base_for_srv}/uploads/inline") {
                status = StatusCode::NOT_FOUND;
                json!(null)
            } else {
                panic!("unexpected request {method} {path}");
            };
            let reply = if status.is_success() {
                json!({"ok": true, "data": data})
            } else {
                json!({"ok": false, "error": {"code": "NOT_FOUND", "message": "missing"}})
            };
            async move { (status, axum::Json(reply)).into_response() }
        }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        crate::testing::relay_to(&mut c, &origin);
        let mut live_security = security.clone();
        live_security.certified_at = now_ms();
        c.published = Some(live_security.certified_at);
        c.security = Some(live_security);
        c.homes = Some(vec![crate::testing::account().home]);

        crate::sync::sync(&c.hold()).await.unwrap();
        assert_eq!(state.lock().unwrap().publishes, 1);
        assert!(state.lock().unwrap().descriptor.is_some());
        let (row, _) = c.current(&email_key_object(&me)).unwrap();
        assert_eq!(row.state, crate::store::SYNCED);

        assert!(maintenance::prepare(&c.hold()).await.unwrap().is_none());
        c.workspace
            .store
            .delete_meta("email-key-security-v2")
            .unwrap();
        let mut viewer = security;
        viewer.certified_at = now_ms();
        viewer.devices.get_mut(&device).unwrap().input.role =
            dmsg_types::user::ControllerRole::Member;
        c.published = Some(viewer.certified_at);
        c.security = Some(viewer);
        let before = state.lock().unwrap().requests;
        assert!(maintenance::prepare(&c.hold()).await.unwrap().is_none());
        assert_eq!(state.lock().unwrap().requests, before);
        server.abort();
    }

    #[test]
    fn smtp_inbound_v2_vector() {
        use crate::crypto::tests::Replay;
        let seed = [0x39; 32];
        let secret = [0x4c; 32];
        let ctx = InboundContext {
            recipient: "0s3ge1o70s3ge1o70s3g",
            email_id: &"a1".repeat(32),
            generation: 0x100000001,
        };
        let info = ctx.kem_info();
        let env = crate::pqc::xwing_seal_with(
            &xwing_public(&seed),
            &secret,
            &info,
            &info,
            &mut Replay((0..128).collect()),
        )
        .unwrap();
        let keys = InboundKeys::derive(&secret);
        let metadata = br#"{"v":1,"tls":{"active":true,"pq":false},"dmarc_pass":false}"#;
        let full = vec![0xa5; inbound::CHUNK_SIZE];
        let vector = json!({
            "suite":inbound::SUITE,"recipient":ctx.recipient,"email_id":ctx.email_id,"email_key_gen":ctx.generation,
            "seed_hex":hex::encode(seed),"secret_hex":hex::encode(secret),"public_key":b64(&xwing_public(&seed)),
            "kem_info_hex":hex::encode(info),"wrapped_mek":b64(&[env.enc,env.ciphertext].concat()),
            "sealed_meta":b64(&keys.seal_meta(&ctx,metadata).unwrap()),"metadata_utf8":std::str::from_utf8(metadata).unwrap(),
            "inline_ciphertext":b64(&keys.seal_chunk(&ctx,0,true,b"hello").unwrap()),
            "empty":b64(&keys.seal_chunk(&ctx,0,true,&[]).unwrap()),
            "first_full_sha256":hex::encode(*sha256(&keys.seal_chunk(&ctx,0,false,&full).unwrap())),
            "last_chunk":b64(&keys.seal_chunk(&ctx,1,true,b"z").unwrap()),
        });
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/vectors/client/smtp-inbound-v2.json");
        if std::env::var_os("DMSG_WRITE_SMTP_VECTOR").is_some() {
            std::fs::write(
                &path,
                format!("{}\n", serde_json::to_string_pretty(&vector).unwrap()),
            )
            .unwrap();
        }
        assert_eq!(
            vector,
            serde_json::from_slice::<serde_json::Value>(&std::fs::read(path).unwrap()).unwrap()
        );
    }

    /// Exercise the normal delivery API against an isolated local provider. The provider
    /// supplies the public SMTP test key, accepts this reader device and has two messages.
    #[tokio::test]
    #[ignore = "requires a loopback delivery provider with the SMTP test fixture"]
    async fn read_local_smtp_deliveries_after_reopen() {
        let origin = std::env::var("DMSG_SMTP_TEST_ORIGIN").expect("loopback origin");
        let url = reqwest::Url::parse(&origin).unwrap();
        assert_eq!(url.host_str(), Some("127.0.0.1"));
        let registration =
            std::env::var("DMSG_SMTP_TEST_READER_PATH").expect("reader registration path");
        let endpoint = url.join(&registration).unwrap();
        assert_eq!(endpoint.origin(), url.origin());
        let dir = crate::testing::TempDir::new();
        let mut client = crate::testing::unlocked(&dir.0, false, None);
        let account = client.account().unwrap().id.to_string();
        let (mut ring, _) = client.ensure_email_key_ring(false).unwrap();
        ring.keys[0].xwing_seed = b64(&[0x39; 32]);
        let id = email_key_object(&account);
        let rev = client.current(&id).unwrap().0.revision;
        client
            .write(
                EMAIL_KEY_KIND,
                id,
                Some(rev),
                false,
                &canonical(&ring),
                None,
            )
            .unwrap();
        let meta = &client.workspace.meta;
        let reader = json!({"id":hex::encode(meta.device_id.as_slice()),"signing":hex::encode(meta.signing_pub.as_slice()),"hpke":hex::encode(meta.hpke_pub.as_slice())});
        let registration = reqwest::Client::new()
            .post(endpoint)
            .json(&reader)
            .send()
            .await
            .unwrap();
        assert!(
            registration.status().is_success(),
            "reader registration: {}",
            registration.status()
        );
        crate::testing::relay_to(&mut client, &origin);
        crate::testing::warm(&mut client);
        crate::testing::sync_mail(&client.hold()).await.unwrap();
        let list = client.emails_list(Some("inbox"), usize::MAX).unwrap();
        assert_eq!(list.len(), 3);
        let direct = list.iter().find(|i| i.subject == "direct fixture").unwrap();
        let direct_body = client.email_get_local(&direct.email_id, false).unwrap();
        assert!(direct_body.text.len() > 63 * 1024);
        let large = list
            .iter()
            .max_by_key(|i| i.bytes)
            .unwrap()
            .email_id
            .clone();
        let small = list
            .iter()
            .min_by_key(|i| i.bytes)
            .unwrap()
            .email_id
            .clone();
        assert_eq!(
            client
                .email_get_local(&small, false)
                .unwrap()
                .summary
                .subject,
            "inline fixture"
        );
        drop(client);
        let mut reopened = crate::testing::reopen_fixture(&dir.0).unwrap();
        crate::testing::relay_to(&mut reopened, &origin);
        crate::testing::warm(&mut reopened);
        let opened = get_email(&reopened.hold(), &large, false).await.unwrap();
        assert_eq!(opened.summary.subject, "chunk fixture");
        assert_eq!(
            opened.summary.security_tier,
            EmailSecurityTier::ExternalPlain
        );
        assert!(opened.text.len() > 24 * 1024 * 1024);
        mark_email(&reopened.hold(), &small, None, Some(true), None)
            .await
            .unwrap();
        if let Ok(port) = std::env::var("DMSG_SMTP_TEST_PORT") {
            super::delivery_tests::receive_through_local_mx(&mut reopened, port.parse().unwrap())
                .await;
        }
    }

    #[test]
    fn external_smtp_chunked_inbound_unwrap_and_decrypt_roundtrip() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let me = c.account().unwrap().id.to_string();
        let (_, xwing_pub) = c.ensure_email_key_ring(false).unwrap();

        let ctx = InboundContext {
            recipient: &me,
            email_id: &"12".repeat(32),
            generation: 1,
        };
        let secret = random_key();
        let env = xwing_seal_info(&xwing_pub, secret.as_slice(), &ctx.kem_info()).unwrap();
        let keys = c
            .inbound_keys(&ctx, &b64(&[env.enc, env.ciphertext].concat()))
            .unwrap();
        let writer = InboundKeys::derive(&secret);
        let body = vec![b'x'; inbound::CHUNK_SIZE];
        let parts = vec![
            writer.seal_chunk(&ctx, 0, false, &body).unwrap(),
            writer.seal_chunk(&ctx, 1, true, b"end").unwrap(),
        ];
        assert_eq!(
            decrypt_inbound_chunks(&keys, &ctx, &parts).unwrap().len(),
            body.len() + 3
        );
        assert!(decrypt_inbound_chunks(&keys, &ctx, &parts[..1]).is_err());
        let empty = writer.seal_chunk(&ctx, 0, true, &[]).unwrap();
        assert!(
            decrypt_inbound_chunks(&keys, &ctx, &[empty])
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn plan_attachment_modes_routes_25_to_100_mib_and_overflow_to_cloud() {
        const MIB: u64 = 1024 * 1024;
        // 5 MiB native internal email stays inline.
        assert_eq!(
            plan_attachment_modes(&[5 * MIB], 1024, false).unwrap(),
            vec![AttachmentDeliveryMode::Native]
        );
        // Single 26 MiB and 100 MiB attachments auto-convert to ShareDO cloud attachments.
        assert_eq!(
            plan_attachment_modes(&[26 * MIB, 100 * MIB], 1024, false).unwrap(),
            vec![AttachmentDeliveryMode::Cloud, AttachmentDeliveryMode::Cloud]
        );
        // Cumulative overflow: first 15 MiB fits inline (20 MiB b64), second 10 MiB overflows 25 MiB encoded budget -> Cloud.
        assert_eq!(
            plan_attachment_modes(&[15 * MIB, 10 * MIB], 1024, false).unwrap(),
            vec![
                AttachmentDeliveryMode::Native,
                AttachmentDeliveryMode::Cloud
            ]
        );
        // External SMTP keeps tiny attachments inline and upgrades larger ones cleanly to Cloud.
        assert_eq!(
            plan_attachment_modes(&[1024, 256 * 1024], 1024, true).unwrap(),
            vec![
                AttachmentDeliveryMode::Native,
                AttachmentDeliveryMode::Cloud
            ]
        );
        // Over 100 MiB hard limit is rejected.
        assert_eq!(
            plan_attachment_modes(&[100 * MIB + 1], 1024, false),
            Err(too_large())
        );
    }

    #[test]
    fn attachment_free_external_mail_checks_the_mime_budget_before_delivery() {
        let to = vec!["one@example.test".to_string()];
        let request = |text: usize| {
            let input: ComposeEmailInput = serde_json::from_value(
                json!({"to": to, "subject": "budget", "text": "a".repeat(text)}),
            )
            .unwrap();
            mime::outbound_request(&input, "alice@dmsg.net", false, &to, &[], &[], None)
        };
        assert!(request(64 * 1024).is_ok());
        assert!(matches!(request(100 * 1024), Err(Error::InvalidInput(_))));
    }

    #[tokio::test]
    async fn send_email_auto_converts_26mib_library_attachment_to_encrypted_cloud_link() {
        use crate::hold::Hold;
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering::SeqCst},
        };
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // Re-encrypting and uploading the file can outlast one security snapshot on CI.
        // Supply fresh fixture evidence at client steps since this relay has no IC replica.
        struct RelayClient(Mutex<Client>);

        impl Hold for RelayClient {
            async fn with<T: Send>(
                &self,
                step: impl FnOnce(&mut Client) -> Result<T> + Send,
            ) -> Result<T> {
                let mut client = self.0.lock().unwrap();
                if client.fresh_state().is_none() {
                    crate::testing::warm(&mut client);
                }
                step(&mut client)
            }
        }

        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        crate::testing::relay_to(
            &mut c,
            &format!("http://{}", listener.local_addr().unwrap()),
        );
        c.keys.as_mut().unwrap().pq_signing = None;

        // Import a real 26 MiB file (25–100 MiB range) into the encrypted file library.
        let big_size = 26 * 1024 * 1024usize;
        let big_path = dir.path("deck-26mib.bin");
        std::fs::write(&big_path, vec![0x5au8; big_size]).unwrap();
        let imported = c
            .files_import(&big_path, "root", true, &mut |_, _| {})
            .unwrap();
        let expected_sha = c
            .library_manifest(&imported.file.id, Some(&imported.version))
            .unwrap()
            .2
            .sha256;
        let security = crate::testing::account_state(&c).security;

        let share_chunks = Arc::new(AtomicUsize::new(0));
        let uploaded_parts = Arc::new(AtomicUsize::new(0));
        let reserved_plan: Arc<Mutex<Option<serde_json::Value>>> = Arc::new(Mutex::new(None));
        let external_request: Arc<Mutex<Option<serde_json::Value>>> = Arc::new(Mutex::new(None));

        let sc = share_chunks.clone();
        let up = uploaded_parts.clone();
        let rp = reserved_plan.clone();
        let er = external_request.clone();
        let issuer = security.snapshot.issuer.clone();
        let devices = security.devices.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let sc = sc.clone();
                let up = up.clone();
                let rp = rp.clone();
                let er = er.clone();
                let issuer = issuer.clone();
                let devices = devices.clone();
                tokio::spawn(async move {
                    let mut bytes = Vec::new();
                    let header_end = loop {
                        let mut buf = [0u8; 8192];
                        let n = socket.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        bytes.extend_from_slice(&buf[..n]);
                        if let Some(pos) = bytes.windows(4).position(|b| b == b"\r\n\r\n") {
                            break pos;
                        }
                    };
                    let headers = String::from_utf8_lossy(&bytes[..header_end]).to_string();
                    let content_len = headers
                        .lines()
                        .find_map(|l| {
                            let lower = l.to_ascii_lowercase();
                            lower
                                .strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    let total_needed = header_end + 4 + content_len;
                    while bytes.len() < total_needed {
                        let mut buf = [0u8; 65536];
                        let n = socket.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        bytes.extend_from_slice(&buf[..n]);
                    }
                    let req_line: Vec<_> =
                        headers.lines().next().unwrap().split_whitespace().collect();
                    let method = req_line[0];
                    let path = req_line[1];
                    let body = &bytes[header_end + 4..total_needed];

                    let (status, reply) = if method == "GET" && path.contains("/uploads/") {
                        (
                            404,
                            json!({"ok": false, "error": {"code": "NOT_FOUND", "message": "not found"}}),
                        )
                    } else if method == "PUT" && path.contains("/chunks/") {
                        up.fetch_add(1, SeqCst);
                        (200, json!({"ok": true, "data": {}}))
                    } else if method == "POST" && path.ends_with("/uploads") {
                        let cmd: serde_json::Value = decode(body, MAX_RECORD).unwrap();
                        let plan: serde_json::Value = crate::cloud::verify_command(
                            cmd["cose_sign1"].as_str().unwrap(),
                            &issuer,
                            &devices,
                            "dmsg/upload/reserve/v1",
                        )
                        .unwrap();
                        let count = plan["chunks"].as_array().map_or(0, Vec::len);
                        sc.store(count, SeqCst);
                        *rp.lock().unwrap() = Some(plan.clone());
                        (
                            200,
                            json!({"ok": true, "data": {
                                "upload_id": plan["upload_id"],
                                "status": "staging",
                                "received": [],
                                "missing_chunks": (0..count).collect::<Vec<_>>(),
                                "manifest_received": false,
                            }}),
                        )
                    } else if method == "POST" && path.ends_with("/uploads/finalize") {
                        let plan = rp.lock().unwrap().clone().unwrap();
                        (
                            200,
                            json!({"ok": true, "data": {
                                "upload_id": plan["upload_id"],
                                "object_id": plan["object_id"],
                                "version_id": plan["version_id"],
                                "digest": plan["manifest_digest"],
                            }}),
                        )
                    } else if method == "POST" && path.ends_with("/shares") {
                        let cmd: serde_json::Value = decode(body, MAX_RECORD).unwrap();
                        let req: serde_json::Value = crate::cloud::verify_command(
                            cmd["cose_sign1"].as_str().unwrap(),
                            &issuer,
                            &devices,
                            "dmsg/share/create/v1",
                        )
                        .unwrap();
                        (
                            200,
                            json!({"ok": true, "data": {
                                "share_id": req["share_id"],
                                "show_profile": false,
                                "created_at": now_ms(),
                            }}),
                        )
                    } else if method == "POST" && path == "/v1/emails/send-external" {
                        let cmd: serde_json::Value = decode(body, MAX_RECORD).unwrap();
                        let req: serde_json::Value = crate::cloud::verify_command(
                            cmd["cose_sign1"].as_str().unwrap(),
                            &issuer,
                            &devices,
                            "dmsg/email/send-external/v1",
                        )
                        .unwrap();
                        *er.lock().unwrap() = Some(req);
                        (
                            200,
                            json!({"ok": true, "data": {"message_id": "<cloud26m@example.test>"}}),
                        )
                    } else if method == "POST" && path.ends_with("/emails-sent") {
                        (200, json!({"ok": true, "data": {}}))
                    } else {
                        panic!("unexpected HTTP request: {method} {path}");
                    };
                    let raw = reply.to_string();
                    let resp = format!(
                        "HTTP/1.1 {status} Test\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{raw}",
                        raw.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                });
            }
        });

        let expires_in_ms = 14 * dmsg_types::DAY;
        let input: ComposeEmailInput = serde_json::from_value(json!({
            "from_address": "private-alias@dmsg.net",
            "to": ["recipient@example.test"],
            "subject": "Large deck",
            "text": "Please review the attached deck.",
            "library_attachments": [{"file": imported.file.id, "version": imported.version}],
            "cloud_attachment_expires_in_ms": expires_in_ms,
        }))
        .unwrap();

        let client = RelayClient(Mutex::new(c));
        let sent = send_email(&client, input).await.unwrap();
        server.abort();
        assert_eq!(share_chunks.load(SeqCst), 26);
        assert_eq!(uploaded_parts.load(SeqCst), 27);

        let clouds = sent["cloud_attachments"].as_array().unwrap();
        assert_eq!(clouds.len(), 1);
        assert_eq!(clouds[0]["filename"], "deck-26mib.bin");
        assert_eq!(clouds[0]["size"], big_size as u64);
        assert_eq!(clouds[0]["sha256"], expected_sha);
        let share_url = clouds[0]["share_url"].as_str().unwrap();
        assert!(share_url.contains("/s/") && share_url.contains('#'));

        // External SMTP request embeds the encrypted ShareDO link instead of raw 26 MiB MIME.
        let ext = external_request.lock().unwrap().clone().unwrap();
        assert!(ext.get("raw_mime_b64").is_none());
        assert!(ext["text"].as_str().unwrap().contains(share_url));

        // Local Sent detail preserves the cloud attachment reference.
        let sent_id = sent["email_id"].as_str().unwrap();
        let detail = get_email(&client, sent_id, false).await.unwrap();
        assert!(detail.summary.has_attachments);
        assert!(detail.attachments.is_empty());
        assert_eq!(detail.cloud_attachments.len(), 1);
        assert_eq!(detail.cloud_attachments[0].share_url, share_url);
    }

    #[tokio::test]
    async fn smtp_inbound_sync_uses_sealed_envelope_and_isolates_unreadable_entries() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let me = c.account().unwrap().id.to_string();
        let (_, xwing_pub) = c.ensure_email_key_ring(false).unwrap();

        let good_id = "22".repeat(32);
        let bad_id = "33".repeat(32);
        let ctx = InboundContext {
            recipient: &me,
            email_id: &good_id,
            generation: 1,
        };
        let secret = random_key();
        let env = xwing_seal_info(&xwing_pub, secret.as_slice(), &ctx.kem_info()).unwrap();
        let wrapped = b64(&[env.enc, env.ciphertext].concat());
        let keys = InboundKeys::derive(&secret);
        let raw_mime = b"From: Real Sender <real@example.org>\r\nSubject: Auth check\r\n\r\nBody";
        let inline_ct = b64(&keys.seal_chunk(&ctx, 0, true, raw_mime).unwrap());
        let meta = json!({
            "v": 1,
            "tls": {"active": true, "pq": true},
            "dmarc_pass": false,
            "mail_from": "real-bounce@example.org",
            "rcpt_tos": ["alias@dmsg.net"],
            "return_path": "<real-bounce@example.org>",
            "received": "from mail.example.org ([203.0.113.1]) by mx1.dmsg.net with ESMTPS; Thu, 03 Dec 2026 00:00:00 +0000",
        });
        let sealed_meta = b64(&keys
            .seal_meta(&ctx, &serde_json::to_vec(&meta).unwrap())
            .unwrap());

        let page = json!({
            "ok": true,
            "data": {
                "entries": [
                    {
                        "cursor": 1,
                        "value": {
                            "email_id": bad_id,
                            "folder": "screener",
                            "source": "smtp_inbound",
                            "mail_from": "future@example.org",
                            "rcpt_to": "alice@dmsg.net",
                            "suite": "xwing-hkdfsha256-aes256gcm/99",
                            "email_key_gen": 1,
                            "wrapped_mek": wrapped,
                            "sealed_meta": sealed_meta,
                            "inline_ciphertext": inline_ct,
                            "bytes": 64,
                            "stored_at": 1000,
                            "read": false,
                            "starred": false,
                        }
                    },
                    {
                        "cursor": 2,
                        "value": {
                            "email_id": good_id,
                            "folder": "inbox",
                            "source": "smtp_inbound",
                            "mail_from": "tampered-by-relay@evil.example",
                            "rcpt_to": "tampered@dmsg.net",
                            "dmarc_pass": true,
                            "suite": inbound::SUITE,
                            "email_key_gen": 1,
                            "wrapped_mek": wrapped,
                            "sealed_meta": sealed_meta,
                            "inline_ciphertext": inline_ct,
                            "bytes": 64,
                            "stored_at": 2000,
                            "read": false,
                            "starred": false,
                        }
                    }
                ],
                "next_cursor": 2
            }
        });

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        crate::testing::relay_to(&mut c, &format!("http://{addr}"));
        crate::testing::warm(&mut c);
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let page = page.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&buf[..n]);
                    let first = head.lines().next().unwrap_or("");
                    let path = first.split_whitespace().nth(1).unwrap_or("");
                    let body = if path.contains("/emails?") {
                        page.to_string()
                    } else {
                        json!({"ok": true, "data": {"entries": [], "next_cursor": 0}}).to_string()
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                });
            }
        });

        use crate::hold::Hold;
        let hold = c.hold();
        let synced = crate::testing::sync_mail(&hold).await.unwrap();
        server.abort();
        assert_eq!(synced["synced_incoming"], 2);
        assert_eq!(synced["cursor"], 2);

        let bad = hold
            .with(|c| c.load_cached_email(&bad_id))
            .await
            .unwrap()
            .unwrap();
        assert!(bad.summary.legacy_body_unrecoverable);
        assert_eq!(bad.summary.dmarc_pass, Some(false));
        assert!(get_email(&hold, &bad_id, false).await.is_err());

        let good = get_email(&hold, &good_id, false).await.unwrap();
        assert!(!good.summary.legacy_body_unrecoverable);
        assert_eq!(good.summary.security_tier, EmailSecurityTier::ExternalTlsPq);
        assert_eq!(
            good.summary.mail_from.as_deref(),
            Some("real-bounce@example.org")
        );
        assert_eq!(good.summary.rcpt_to.as_deref(), Some("alias@dmsg.net"));
        assert_eq!(good.summary.dmarc_pass, Some(false));
        assert_eq!(good.summary.subject, "Auth check");
    }

    #[tokio::test]
    async fn smtp_inbound_sync_retries_a_generation_the_key_ring_has_not_synced() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let me = c.account().unwrap().id.to_string();
        let (ring, xwing_pub) = c.ensure_email_key_ring(false).unwrap();
        let email_id = "44".repeat(32);
        let ctx = InboundContext {
            recipient: &me,
            email_id: &email_id,
            generation: ring.current_gen + 1,
        };
        let secret = random_key();
        let env = xwing_seal_info(&xwing_pub, secret.as_slice(), &ctx.kem_info()).unwrap();
        let keys = InboundKeys::derive(&secret);
        let page = json!({
            "ok": true,
            "data": {
                "entries": [{
                    "cursor": 1,
                    "value": {
                        "email_id": email_id,
                        "folder": "inbox",
                        "source": "smtp_inbound",
                        "suite": inbound::SUITE,
                        "email_key_gen": ctx.generation,
                        "wrapped_mek": b64(&[env.enc, env.ciphertext].concat()),
                        "sealed_meta": b64(&keys.seal_meta(&ctx, b"{}").unwrap()),
                        "inline_ciphertext": b64(&keys.seal_chunk(&ctx, 0, true, b"x").unwrap()),
                        "bytes": 17,
                        "stored_at": 1000,
                        "read": false,
                        "starred": false,
                    }
                }],
                "next_cursor": 1
            }
        });

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        crate::testing::relay_to(&mut c, &format!("http://{addr}"));
        crate::testing::warm(&mut c);
        let server = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let page = page.to_string();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let _ = socket.read(&mut buf).await;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{page}",
                        page.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                });
            }
        });

        use crate::hold::Hold;
        let hold = c.hold();
        let synced = crate::testing::sync_mail(&hold).await;
        server.abort();
        assert!(matches!(synced, Err(Error::RecoveryIncomplete)));
        assert!(
            hold.with(|c| c.load_cached_email(&email_id))
                .await
                .unwrap()
                .is_none()
        );
    }

    pub(super) fn sample_email(me: &str, id: &str, folder: &str, read: bool) -> CachedEmailItem {
        CachedEmailItem {
            summary: EmailMessageSummary {
                email_id: id.into(),
                folder: folder.into(),
                source: "dmsg_internal".into(),
                from: "alice".into(),
                sender_account: Some("dbejn3uu97gecq800000".into()),
                mail_from: None,
                rcpt_to: Some(me.to_owned()),
                to: vec![me.to_owned()],
                subject: format!("Subject {id}"),
                snippet: "hello".into(),
                date_ms: 1_700_000_000_200,
                stored_at: 1_700_000_000_200,
                read,
                starred: false,
                has_attachments: false,
                bytes: 64,
                security_tier: EmailSecurityTier::DmsgE2eePq,
                pq_effective: true,
                signature_verified: true,
                post_quantum_signed: true,
                dmarc_pass: None,
                expires_at: None,
                thread_id: None,
                legacy_body_unrecoverable: false,
                spoof_warnings: Vec::new(),
                wire_format: Some("dmsg-email/1".into()),
                is_bcc_copy: false,
                bounced: Vec::new(),
                mail_guard: None,
                effective_category: mail_model::MailCategory::Primary,
                raw_category: mail_model::MailCategory::Primary,
                category_source: CategorySource::Model,
            },
            upload_id: None,
            email_key_gen: None,
            wrapped_mek: None,
            mek_b64: None,
            inline_ciphertext: None,
            auth_results: None,
            evidence: None,
            cc: Vec::new(),
            bcc: Vec::new(),
            in_reply_to: None,
            message_id: None,
            references: Vec::new(),
            body_cached: true,
        }
    }

    #[test]
    fn restoring_a_verified_body_cannot_lower_its_security_tier() {
        let mut summary = sample_email("test", "id", "inbox", false).summary;
        let expected = summary.clone();
        for (verified, signed, recipient) in [
            (false, false, true),
            (true, false, true),
            (true, true, false),
        ] {
            assert_eq!(
                operations::restore_verification(&mut summary, verified, signed, recipient),
                Err(Error::IntegrityFailed)
            );
            assert_eq!(summary, expected);
        }
        operations::restore_verification(&mut summary, true, true, true).unwrap();
        assert_eq!(summary, expected);
    }

    #[tokio::test]
    async fn evicted_verified_internal_email_offline_preserves_header_and_reports_evicted() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let me = c.account().unwrap().id.to_string();
        let (_, pub1) = c.ensure_email_key_ring(false).unwrap();
        let id = "54".repeat(32);
        let payload = EmailPayload {
            v: 1,
            email_id: id.clone(),
            from: me.clone(),
            to: vec![me.clone()],
            cc: Vec::new(),
            subject: format!("Subject {id}"),
            text: "body".into(),
            html: None,
            date_ms: 1_700_000_000_200,
            in_reply_to: None,
            thread_id: None,
            structured_parts: Vec::new(),
            attachments: Vec::new(),
            cloud_attachments: Vec::new(),
            email_sig: None,
            pq_sig_pub: None,
        };
        let (mek, ciphertext) = c.encrypt_email_payload(&payload).unwrap();
        let wrapped = Client::wrap_email_mek(&pub1, &me, &id, 1, &mek).unwrap();
        let mut row = sample_email(&me, &id, "inbox", false);
        row.email_key_gen = Some(1);
        row.wrapped_mek = Some(wrapped);
        row.inline_ciphertext = Some(b64(&ciphertext));
        row.evidence = Some(json!({"sig": "ev"}));
        c.save_cached_email(&row).unwrap();
        c.save_cached_email_body(
            &id,
            &CachedEmailBody {
                text: "body".into(),
                html: None,
                attachments: Vec::new(),
                cloud_attachments: Vec::new(),
                ..Default::default()
            },
        )
        .unwrap();
        c.confirm_body_source(&id, None).unwrap();
        c.clear_email_bodies().unwrap();
        assert!(c.body_evicted(&id).unwrap());

        let err = get_email(&c.hold(), &id, false).await.unwrap_err();
        assert_eq!(crate::error_code(&err), "EMAIL_BODY_EVICTED");
        let kept = c.load_cached_email(&id).unwrap().unwrap();
        assert!(kept.summary.signature_verified);
        assert_eq!(kept.summary.security_tier, EmailSecurityTier::DmsgE2eePq);
        assert!(c.body_evicted(&id).unwrap());
    }

    #[test]
    fn header_cache_follows_local_mutations_deletions_and_lock() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let me = c.account().unwrap().id.to_string();
        let id = "53".repeat(32);
        let row = sample_email(&me, &id, "inbox", false);
        c.save_cached_email(&row).unwrap();
        assert_eq!(c.emails_list(None, usize::MAX).unwrap().len(), 1);
        c.queue_email_patch(&id, Some("archive"), None, Some(true))
            .unwrap();
        // The write replaced its own row; nothing is read again.
        assert!(c.email_index.is_open());
        assert!(c.emails_list(Some("inbox"), usize::MAX).unwrap().is_empty());
        assert!(c.emails_list(Some("archive"), usize::MAX).unwrap()[0].starred);
        // A change that was rolled back must not stay in the open headers.
        let failed: Result<()> = c.workspace.store.atomic(|_| {
            let mut undone = c.load_cached_email(&id)?.unwrap();
            undone.summary.subject = "undone".into();
            c.save_cached_email(&undone)?;
            Err(Error::Forbidden)
        });
        assert_eq!(failed, Err(Error::Forbidden));
        assert_ne!(c.emails_list(None, 1).unwrap()[0].subject, "undone");
        let mut newer = sample_email(&me, &"54".repeat(32), "inbox", false);
        newer.summary.date_ms = row.summary.date_ms + 1;
        c.save_cached_email(&newer).unwrap();
        assert_eq!(
            c.emails_list(None, 1).unwrap(),
            [c.load_cached_email(&"54".repeat(32))
                .unwrap()
                .unwrap()
                .summary]
        );
        let page = c.emails_list_including(None, 1, Some(&id)).unwrap();
        assert_eq!(page.len(), 2);
        assert_eq!(page[1].email_id, id);
        assert_eq!(
            c.emails_list_including(Some("inbox"), 1, Some(&id))
                .unwrap()
                .len(),
            1
        );
        c.apply_email_deletion(&"54".repeat(32), false).unwrap();
        c.apply_email_deletion(&id, false).unwrap();
        assert!(c.emails_list(None, usize::MAX).unwrap().is_empty());
        c.lock();
        assert!(!c.email_index.is_open());
        assert!(c.emails_list(None, usize::MAX).is_err());
    }

    #[test]
    #[ignore = "local profiling with 20,000 synthetic encrypted headers"]
    fn offline_mailbox_scale() {
        use std::time::Instant;
        let dir = crate::testing::TempDir::new();
        let c = crate::testing::unlocked(&dir.0, false, None);
        let me = c.account().unwrap().id.to_string();
        let mut start = 0;
        for end in [100, 1_000, 20_000] {
            c.workspace
                .store
                .atomic(|_| {
                    for i in start..end {
                        let mut item = sample_email(&me, &format!("{i:064x}"), "inbox", true);
                        item.body_cached = false;
                        c.save_cached_email(&item)?;
                    }
                    Ok(())
                })
                .unwrap();
            start = end;
            // What the first read after an unlock pays.
            c.email_index.clear();
            let t = Instant::now();
            assert_eq!(c.emails_list(Some("inbox"), usize::MAX).unwrap().len(), end);
            let cold = t.elapsed().as_millis();
            let mut samples = vec![];
            for _ in 0..10 {
                let t = Instant::now();
                let list = c.emails_list(Some("inbox"), usize::MAX).unwrap();
                samples.push(t.elapsed().as_millis());
                assert_eq!(list.len(), end);
            }
            samples.sort_unstable();
            // One change, then what a visible mailbox reads again.
            let t = Instant::now();
            c.queue_email_patch(&format!("{:064x}", end / 2), None, None, Some(true))
                .unwrap();
            assert_eq!(
                c.emails_list(Some("inbox"), 200).unwrap().len(),
                200.min(end)
            );
            c.email_counts().unwrap();
            let after_mark = t.elapsed().as_millis();
            let t = Instant::now();
            let hits = c.search_emails("alice", Some("inbox"), 20).unwrap();
            assert!(!hits.is_empty());
            eprintln!(
                "headers={end} cold_ms={cold} n=10 list_p50_ms={} list_p95_ms={} after_mark_ms={after_mark} search_ms={}",
                samples[4],
                samples[9],
                t.elapsed().as_millis()
            );
        }
    }

    #[tokio::test]
    async fn mark_email_bridges_legacy_letters_and_batch_reports_mixed_outcomes() {
        use serde_json::Value as Json;
        use std::sync::{Arc, Mutex};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let me = c.account().unwrap().id.to_string();
        let legacy_order = "ab".repeat(32);
        let legacy_id = format!("legacy:{legacy_order}");
        let legacy_sent_id = format!("legacy-sent:{}", "cd".repeat(32));
        let regular_ok = "11".repeat(32);
        let regular_fail = "22".repeat(32);
        let screener_id = "33".repeat(32);

        let keys = c.keys().unwrap();
        c.workspace
            .put_private(
                keys,
                &format!("inbox-letter:{legacy_order}"),
                &crate::inbox::Letter {
                    order_id: legacy_order.clone(),
                    sender: "dbejn3uu97gecq800000".into(),
                    state: "visible".into(),
                    text: "legacy unread feedback".into(),
                    created_at: 1_700_000_000_100,
                    read: false,
                    archived: false,
                    signed: None,
                    abort_reason: None,
                },
            )
            .unwrap();
        c.workspace
            .put_private(
                keys,
                &format!("inbox-job:outgoing:{}", "cd".repeat(32)),
                &json!({"recipient": "dbejn3uu97gecq800000", "text": "sent legacy", "sent_at": 1_700_000_000_050u64}),
            )
            .unwrap();
        let make_cached = |id: &str, folder: &str, read: bool| sample_email(&me, id, folder, read);
        // A retry must not erase a newer read/star, nor silently override a conflicting move.
        let pending_id = "44".repeat(32);
        let mut remote = make_cached(&pending_id, "inbox", true);
        c.save_cached_email(&remote).unwrap();
        c.queue_email_patch(&pending_id, None, None, Some(true))
            .unwrap();
        c.queue_email_patch(&pending_id, None, None, Some(false))
            .unwrap();
        assert_eq!(c.email_patch_counts().unwrap(), (0, 0));
        c.save_cached_email(&remote).unwrap();
        c.queue_email_patch(&pending_id, Some("archive"), None, Some(true))
            .unwrap();
        c.queue_email_patch(&pending_id, None, Some(false), None)
            .unwrap();
        remote.summary.folder = "trash".into();
        c.observe_email_flags(&mut remote).unwrap();
        assert_eq!(remote.summary.folder, "trash");
        assert!(!remote.summary.read && remote.summary.starred);
        let mut again = make_cached(&pending_id, "trash", true);
        c.observe_email_flags(&mut again).unwrap();
        assert_eq!(again.summary.folder, "trash");
        assert_eq!(c.email_patch_counts().unwrap(), (1, 1));
        c.save_cached_email(&again).unwrap();
        let issue = c.email_patch_issues().unwrap().remove(0);
        c.resolve_mark(issue["id"].as_str().unwrap(), false)
            .unwrap();
        // Read and star are on their way again; nothing waits for the owner.
        assert_eq!(c.email_patch_counts().unwrap(), (0, 0));
        assert_eq!(
            c.load_cached_email(&pending_id)
                .unwrap()
                .unwrap()
                .summary
                .folder,
            "trash"
        );
        c.apply_email_deletion(&pending_id, false).unwrap();
        assert_eq!(c.email_patch_counts().unwrap(), (0, 0));
        assert!(c.load_cached_email(&pending_id).unwrap().is_none());
        c.save_cached_email(&make_cached(&regular_ok, "inbox", false))
            .unwrap();
        c.save_cached_email(&make_cached(&regular_fail, "inbox", false))
            .unwrap();
        c.save_cached_email(&make_cached(&screener_id, "screener", false))
            .unwrap();
        assert_eq!(c.email_counts().unwrap().inbox_unread, 3);
        assert_eq!(c.status().unwrap().inbox_unread, 3);

        let recorded = Arc::new(Mutex::new(Vec::<(String, Json)>::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        crate::testing::relay_to(&mut c, &format!("http://{addr}"));
        crate::testing::warm(&mut c);

        let recorded_srv = recorded.clone();
        let fail_id = regular_fail.clone();
        let server = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let recorded_srv = recorded_srv.clone();
                let fail_id = fail_id.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let header_end = loop {
                        let n = socket.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
                    let content_len = head
                        .lines()
                        .find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())?
                        })
                        .unwrap_or(0);
                    while buf.len() < header_end + content_len {
                        let n = socket.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    let path = head
                        .lines()
                        .next()
                        .unwrap_or("")
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("")
                        .to_string();
                    let body_json: Json = decode(&buf[header_end..], 262_144)
                        .or_else(|_| {
                            serde_json::from_slice(&buf[header_end..])
                                .map_err(|_| Error::IntegrityFailed)
                        })
                        .unwrap_or(Json::Null);
                    let payload = if let Some(cose) = body_json["cose_sign1"].as_str() {
                        let bytes = unb64(cose).unwrap();
                        let cbor2::Value::Array(items) =
                            crate::codec::decode_value(&bytes[1..], 262_144).unwrap()
                        else {
                            panic!("expected COSE_Sign1 array");
                        };
                        let cbor2::Value::Bytes(raw) = &items[2] else {
                            panic!("expected COSE_Sign1 payload bytes");
                        };
                        let cmd: Json = decode(raw, 262_144).unwrap();
                        cmd["payload"].clone()
                    } else {
                        body_json["payload"].clone()
                    };
                    recorded_srv
                        .lock()
                        .unwrap()
                        .push((path.clone(), payload.clone()));

                    let (status, resp_body) = if path.ends_with("/mark")
                        && !path.contains("/emails/")
                    {
                        (
                            "200 OK",
                            json!({
                                "ok": true,
                                "data": {
                                    "order_id": payload["order_id"],
                                    "read": payload["read"],
                                    "archived": payload["archived"],
                                }
                            })
                            .to_string(),
                        )
                    } else if path.ends_with("/emails/mark") {
                        if payload["email_id"].as_str() == Some(fail_id.as_str()) {
                            (
                                "503 Service Unavailable",
                                json!({"ok": false, "error": {"code": "UNAVAILABLE", "message": "temporary"}})
                                    .to_string(),
                            )
                        } else {
                            (
                                "200 OK",
                                json!({
                                    "ok": true,
                                    "data": {
                                        "email_id": payload["email_id"],
                                        "folder": payload.get("folder").cloned().unwrap_or(json!("inbox")),
                                        "read": payload.get("read").cloned().unwrap_or(json!(true)),
                                        "starred": payload.get("starred").cloned().unwrap_or(json!(false)),
                                    }
                                })
                                .to_string(),
                            )
                        }
                    } else if path.ends_with("/emails/screener") {
                        (
                            "200 OK",
                            json!({"ok": true, "data": {"email_id": payload["email_id"], "decision": payload["decision"]}})
                                .to_string(),
                        )
                    } else {
                        ("404 Not Found", json!({"ok": false}).to_string())
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{resp_body}",
                        resp_body.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                });
            }
        });

        use crate::hold::Hold;
        let hold = c.hold();

        // 1. Unsupported mutations on legacy received letters are rejected cleanly.
        assert!(matches!(
            mark_email(&hold, &legacy_id, Some("trash"), None, None).await,
            Err(Error::InvalidInput(_))
        ));
        assert!(matches!(
            mark_email(&hold, &legacy_id, None, None, Some(true)).await,
            Err(Error::InvalidInput(_))
        ));

        // 2. Marking a legacy letter read updates both local unread badge and relay with reopen_contact=false.
        let read_res = mark_email(&hold, &legacy_id, None, Some(true), None)
            .await
            .unwrap();
        assert_eq!(read_res["read"], true);
        assert_eq!(read_res["folder"], "inbox");
        assert_eq!(
            hold.with(|c| c.email_counts()).await.unwrap().inbox_unread,
            2
        );
        assert_eq!(hold.with(|c| c.status()).await.unwrap().inbox_unread, 2);

        // 3. Archiving and unarchiving a legacy letter moves it between inbox and archive without reopening contact.
        let arch_res = mark_email(&hold, &legacy_id, Some("archive"), None, None)
            .await
            .unwrap();
        assert_eq!(arch_res["folder"], "archive");
        assert_eq!(hold.with(|c| c.email_counts()).await.unwrap().archive, 1);
        let unarch_res = mark_email(&hold, &legacy_id, Some("inbox"), None, None)
            .await
            .unwrap();
        assert_eq!(unarch_res["folder"], "inbox");
        {
            let calls = recorded.lock().unwrap();
            let legacy_calls: Vec<&Json> = calls
                .iter()
                .filter(|(p, _)| p.ends_with("/mark") && !p.contains("/emails/"))
                .map(|(_, payload)| payload)
                .collect();
            assert_eq!(legacy_calls.len(), 3);
            assert!(legacy_calls.iter().all(|p| p["reopen_contact"] == false));
        }

        // The pending feed agrees with the count before the batch changes it.
        hold.with(|c| {
            c.workspace.store.set_meta(
                "notification:email-feed",
                &json!({"seq": 8, "pending": true}),
            )
        })
        .await
        .unwrap();
        // 4. A locally accepted offline change is distinct from a rejection or unsupported action.
        let batch = mark_emails_batch(
            &hold,
            &[
                regular_ok.clone(),
                regular_fail.clone(),
                legacy_id.clone(),
                legacy_sent_id.clone(),
                screener_id.clone(),
                regular_ok.clone(), // duplicate
            ],
            Some("trash"),
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(hold.with(|c| c.pending_email_update()).await.unwrap(), None);
        assert_eq!(batch.requested, 5);
        assert_eq!(
            batch.succeeded,
            vec![regular_ok.clone(), regular_fail.clone()]
        );
        // Both are saved here; the lane learns what the relay makes of them.
        assert_eq!(batch.pending, batch.succeeded);
        let h = crate::hold::Unlocked::new(&hold).await.unwrap();
        let pass = mutations::replay(&h, &lanes::Requests::all())
            .await
            .unwrap();
        assert!(pass.changed && pass.due.is_some());
        assert_eq!(hold.with(|c| c.email_patch_counts()).await.unwrap(), (1, 0));
        assert!(batch.failed.is_empty());
        assert_eq!(batch.skipped.len(), 3);
        assert!(
            batch
                .skipped
                .iter()
                .any(|s| s.email_id == legacy_id && s.reason == "unsupported_action")
        );
        assert!(
            batch
                .skipped
                .iter()
                .any(|s| s.email_id == legacy_sent_id && s.reason == "unsupported_action")
        );
        assert!(
            batch
                .skipped
                .iter()
                .any(|s| s.email_id == screener_id && s.reason == "screener_requires_decision")
        );

        // 5. Batch screener refuses block and processes only screener items.
        assert!(matches!(
            decide_screener_batch(&hold, std::slice::from_ref(&screener_id), "block", None).await,
            Err(Error::InvalidInput(_))
        ));
        let screener_batch = decide_screener_batch(
            &hold,
            &[screener_id.clone(), legacy_id.clone()],
            "allow",
            Some(false),
        )
        .await
        .unwrap();
        assert_eq!(screener_batch.succeeded, vec![screener_id.clone()]);
        assert_eq!(screener_batch.skipped.len(), 1);
        assert_eq!(screener_batch.skipped[0].email_id, legacy_id);

        // Archive and mark-unread can run together (e.g. reader and list actions).
        let (archive, unread) = tokio::join!(
            mark_email(&hold, &legacy_id, Some("archive"), None, None),
            mark_email(&hold, &legacy_id, None, Some(false), None)
        );
        archive.unwrap();
        unread.unwrap();
        let updated = hold
            .with(|c| c.email_get_local(&legacy_id, false))
            .await
            .unwrap();
        assert_eq!(updated.summary.folder, "archive");
        assert!(!updated.summary.read);

        server.abort();
    }

    #[test]
    fn resolve_compose_input_renders_markdown_only_when_opted_in() {
        let base = |body_format: Option<&str>, html: Option<&str>| -> ComposeEmailInput {
            serde_json::from_value(json!({
                "to": ["bob@example.com"],
                "subject": "Quarterly Update",
                "text": "## Summary\n\nShip **v2.2** with [notes](https://dmsg.net/docs?a=1&b=2).\n\n<script>alert(1)</script>",
                "body_format": body_format,
                "html": html,
            }))
            .unwrap()
        };

        // Default / plain leaves html untouched so Markdown punctuation is never unexpectedly altered.
        let plain_default = operations::resolve_compose_input(base(None, None)).unwrap();
        assert!(plain_default.html.is_none());
        let plain_explicit = operations::resolve_compose_input(base(Some("plain"), None)).unwrap();
        assert!(plain_explicit.html.is_none());

        // Markdown opt-in renders allowlisted semantic HTML while keeping plain text intact.
        let md = operations::resolve_compose_input(base(Some("markdown"), None)).unwrap();
        let html = md.html.as_deref().expect("markdown generates html");
        assert!(html.contains("<h2>Summary</h2>"));
        assert!(html.contains("<strong>v2.2</strong>"));
        assert!(html.contains("href=\"https://dmsg.net/docs?a=1&amp;b=2\""));
        assert!(!html.contains("<script>"));
        assert_eq!(read_html(html, || false, |_| None).html, html);

        // Outbound SMTP request receives both plain text and rendered HTML parts.
        let outbound = mime::outbound_request(
            &md,
            "alice@dmsg.net",
            false,
            &["bob@example.com".into()],
            &[],
            &[],
            None,
        )
        .unwrap();
        assert_eq!(outbound["text"], md.text);
        assert_eq!(outbound["html"], html);

        // Explicit HTML override is preserved verbatim.
        let explicit =
            operations::resolve_compose_input(base(Some("markdown"), Some("<p>Custom</p>")))
                .unwrap();
        assert_eq!(explicit.html.as_deref(), Some("<p>Custom</p>"));

        // Unknown body_format fails validation.
        assert!(matches!(
            operations::resolve_compose_input(base(Some("rtf"), None)),
            Err(Error::InvalidInput(msg)) if msg == "body_format"
        ));
    }

    #[test]
    fn awaits_email_key_skips_pre_reset_mail_and_waits_for_post_reset_rotations() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        c.root = Some(crate::root::RootKeys::single(3, [7; 32]));
        let mut security = crate::testing::account_state(&c).security;
        security.snapshot.content_root_generation = 3;
        security.pq = Some(dmsg_types::user::PqSnapshot {
            schema: dmsg_types::user::PQ_SNAPSHOT_SCHEMA,
            account_id: c.account().unwrap().id,
            home_user: security.snapshot.home_user,
            security_epoch: security.snapshot.security_epoch,
            content_root_generation: 3,
            pq_keys_root: Hash::new([1; 32]),
            pq_lock: true,
            pq_root_strict: true,
            pq_since_generation: Some(3),
            offline_recovery_digest: None,
            content_root_reset_generation: Some(3),
        });
        c.security = Some(security);
        // Without a ring yet, mail to an abandoned key must not stall sync either.
        assert!(!c.awaits_email_key(4));
        assert!(c.awaits_email_key(3_000_001));

        let (ring, _) = c.ensure_email_key_ring(false).unwrap();
        assert_eq!(ring.current_gen, 3_000_001);
        assert!(!c.awaits_email_key(4));
        // The current generation is never awaited; a later rotation is, until the ring syncs.
        assert!(!c.awaits_email_key(3_000_001));
        assert!(c.awaits_email_key(3_000_002));
    }
}
