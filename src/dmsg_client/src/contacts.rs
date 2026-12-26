//! First-class end-to-end encrypted contacts (`kind = "contact"`) and unified
//! execution projection (`InboxDO` source-tagged blocklist & allowlist).
//!
//! Contacts are stored as individual encrypted objects under `VRK_g` (synced via
//! `AccountDO`'s existing encrypted `vault` container lane, with tombstones,
//! conflicts, and `PQ Recovery Kit` recovery). Only minimal execution rules
//! (`allow_accounts`, unified `blocked_accounts`, `blocked_external`, and
//! `allowed_external`) are projected to `InboxDO` via signed
//! `dmsg/inbox/projection/v1` commands, with LDK-sealed retry jobs
//! (`contact-projection-job:<op_id>`) and monotonic cross-device reconciliation.

use crate::retry::Retry;
use crate::{
    Client,
    codec::{canonical, decode},
    content::{EncryptedObject, record},
    crypto::random_id,
    hold::{Hold, Unlocked},
    search::{HighlightSpan, Query},
    store::ObjectRow,
    upload::random_hex,
};
use dmsg_protocol::normalize_handle;
use dmsg_types::{AccountId, Error, Hash, Result, ensure, ensure_valid};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use zeroize::Zeroizing;

/// Synced content object kind for encrypted contacts.
pub const CONTACT_KIND: &str = "contact";

/// Canonical schema format identifier inside each encrypted contact payload.
pub const CONTACT_FORMAT: &str = "dmsg-contact/1";

/// Maximum active contacts allowed per account.
pub const MAX_CONTACTS: usize = 2000;

/// Maximum unified blocked accounts allowed in `InboxDO` projection.
pub const MAX_UNIFIED_BLOCKS: usize = 2000;

/// Maximum external block or allow rules allowed in `InboxDO` projection.
pub const MAX_EXTERNAL_RULES: usize = 1000;

/// Maximum groups attached to a single contact.
pub const MAX_CONTACT_GROUPS: usize = 32;

/// Maximum external email entries attached to a single contact.
pub const MAX_EXTERNAL_EMAILS: usize = 16;

/// Maximum custom fields attached to a single contact.
pub const MAX_CONTACT_FIELDS: usize = 32;

/// Maximum notes byte length per contact.
pub const MAX_CONTACT_NOTES: usize = 4096;

// Released v1 readers reject additional CBOR map keys. Their extensible field list
// can carry display casing while the identity pin remains canonical on every device.
const DISPLAY_HANDLE_FIELD: &str = "dmsg.display_handle";

const PROJECTION_JOB_PREFIX: &str = "contact-projection-job:";
const PROJECTION_RETRY: &str = "contact-projection-retry";
const PROJECTION_META_KEY: &str = "contact-projection-meta";
pub(crate) const PROJECTION_CHANGE: &str = "contact-projection-change";
const PROJECTION_ACTION: &str = "dmsg/inbox/projection/v1";

/// Source bits maintained by `InboxDO` for every blocked dMsg account.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockSources {
    /// Set by legacy `dmsg/inbox/policy/v1` `block[]` updates.
    #[serde(default)]
    pub legacy_policy: bool,
    /// Set by M1a+ unified contact / global block projections.
    #[serde(default)]
    pub unified_contact: bool,
    /// Set by legacy mobile `dmsg/mobile/block/v1` updates.
    #[serde(default)]
    pub mobile_safety: bool,
}

impl BlockSources {
    /// Whether any block source bit is active.
    pub fn is_blocked(&self) -> bool {
        self.legacy_policy || self.unified_contact || self.mobile_safety
    }
}

/// Trust level for an M2 external OpenPGP primary fingerprint pin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalPgpTrust {
    /// Trust-on-first-use key learned from WKD or keyserver.
    Tofu,
    /// Explicitly verified out-of-band by the user.
    VerifiedPinned,
}

/// Optional M2 external OpenPGP key pin attached to an external email address.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalPgpPin {
    /// Long-lived OpenPGP primary key fingerprint (subkey rotations do not warn).
    pub primary_fpr: String,
    /// Trust level assigned by the user.
    pub trust: ExternalPgpTrust,
    /// Optional cached OpenPGP transferable public key bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cert_cached: Option<Vec<u8>>,
}

/// An external email address entry belonging to a contact.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalEmailEntry {
    /// Normalized lowercase email address (`user@domain.tld`).
    pub address: String,
    /// Allow bypassing the Screener when the inbound SMTP edge confirms `DMARC=pass`.
    #[serde(default)]
    pub trust_screener: bool,
    /// Allow loading remote images automatically for this sender (default false).
    #[serde(default)]
    pub auto_load_images: bool,
    /// Optional M2 external OpenPGP fingerprint pin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pgp: Option<ExternalPgpPin>,
}

/// A dMsg account binding anchored to an immutable 20-char Xid [`AccountId`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DmsgContactLink {
    /// Immutable canonical 20-character Xid `AccountId`.
    pub account_id: String,
    /// Optional pinned canonical lowercase handle; a transfer pointing this handle elsewhere triggers a hard warning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_handle: Option<String>,
    /// Optional display casing for `pinned_handle` (must normalize to `pinned_handle`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_handle: Option<String>,
    /// Last observed `PqSnapshot.content_root_reset_generation`; an increase triggers a hard warning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_reset_generation: Option<u64>,
    /// Whether this account is projected into `InboxDO` `allow_accounts`.
    #[serde(default = "default_true")]
    pub inbox_allow: bool,
    /// Optional Unix millisecond timestamp of offline QR identity verification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_at: Option<u64>,
}

impl DmsgContactLink {
    /// Handle with preserved display casing when present, falling back to canonical `pinned_handle`.
    #[must_use]
    pub fn visible_handle(&self) -> Option<&str> {
        let pinned = self.pinned_handle.as_deref().filter(|h| !h.is_empty())?;
        self.display_handle
            .as_deref()
            .filter(|d| !d.is_empty() && d.eq_ignore_ascii_case(pinned))
            .or(Some(pinned))
    }
}

fn normalize_contact_handle(
    raw_pinned: Option<&str>,
    raw_display: Option<&str>,
) -> Result<(Option<String>, Option<String>)> {
    let Some(clean) = raw_pinned
        .map(|s| s.trim().trim_start_matches('@'))
        .filter(|s| !s.is_empty())
    else {
        return Ok((None, None));
    };
    let canonical = normalize_handle(clean)?;
    let preferred = raw_display
        .map(|s| s.trim().trim_start_matches('@'))
        .filter(|s| !s.is_empty())
        .map(|d| {
            ensure_valid(normalize_handle(d)? == canonical, "display_handle")?;
            Ok(d)
        })
        .transpose()?
        .unwrap_or(clean);
    let display = (preferred != canonical).then(|| preferred.to_string());
    Ok((Some(canonical), display))
}

fn default_true() -> bool {
    true
}

/// A typed custom field attached to a contact (phone, website, company, etc.).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactField {
    /// Human-readable field label.
    pub label: String,
    /// Semantic field kind (`phone`, `url`, `text`, `org`, `social`, etc.).
    pub kind: String,
    /// Field value.
    pub value: String,
}

/// Encrypted contact record persisted inside a `kind = "contact"` object.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactRecord {
    /// Format identifier (`dmsg-contact/1`).
    pub format: String,
    /// Stable contact ID (32 lowercase hex characters).
    pub contact_id: String,
    /// Private nickname (highest display priority across the entire app).
    #[serde(default)]
    pub nickname: String,
    /// Optional display name fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// Custom group labels for batch emailing and channel invitations.
    #[serde(default)]
    pub groups: Vec<String>,
    /// Private encrypted notes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// Optional linked dMsg account anchor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dmsg: Option<DmsgContactLink>,
    /// External email addresses associated with this contact.
    #[serde(default)]
    pub external_emails: Vec<ExternalEmailEntry>,
    /// Additional user-defined contact fields.
    #[serde(default)]
    pub fields: Vec<ContactField>,
    /// Whether this contact is globally blocked across mail, screener, and channels.
    #[serde(default)]
    pub blocked: bool,
    /// Last modification timestamp in Unix milliseconds.
    pub updated_at: u64,
}

fn is_display_handle_field(field: &ContactField) -> bool {
    field.kind == DISPLAY_HANDLE_FIELD && field.label == "Handle"
}

impl ContactRecord {
    fn encode_v1(&self) -> Zeroizing<Vec<u8>> {
        let mut wire = self.clone();
        if let Some(handle) = wire
            .dmsg
            .as_mut()
            .and_then(|link| link.display_handle.take())
        {
            wire.fields.push(ContactField {
                label: "Handle".into(),
                kind: DISPLAY_HANDLE_FIELD.into(),
                value: handle,
            });
        }
        Zeroizing::new(canonical(&wire))
    }

    fn decode_v1(bytes: &[u8]) -> Result<Self> {
        let mut record: Self = decode(bytes, crate::content::MAX_OBJECT)?;
        ensure(record.format == CONTACT_FORMAT, Error::IntegrityFailed)?;
        if let Some(link) = &mut record.dmsg
            && let Some(pinned) = &link.pinned_handle
            && let Some(field) = record.fields.iter().rev().find(|field| {
                is_display_handle_field(field)
                    && field.value.eq_ignore_ascii_case(pinned)
                    && field.value != *pinned
            })
        {
            link.display_handle
                .get_or_insert_with(|| field.value.clone());
        }
        record
            .fields
            .retain(|field| !is_display_handle_field(field));
        Ok(record)
    }

    /// Effective UI display title (private nickname > display_name > handle > email > account_id).
    pub fn effective_name(&self) -> String {
        if !self.nickname.trim().is_empty() {
            return self.nickname.trim().to_string();
        }
        if let Some(name) = self.display_name.as_deref().map(str::trim)
            && !name.is_empty()
        {
            return name.to_string();
        }
        if let Some(handle) = self.dmsg.as_ref().and_then(DmsgContactLink::visible_handle) {
            return format!("@{handle}");
        }
        if let Some(email) = self.external_emails.first() {
            return email.address.clone();
        }
        if let Some(dmsg) = self.dmsg.as_ref() {
            return dmsg.account_id.clone();
        }
        self.contact_id.clone()
    }
}

/// Decrypted head entry of a synced contact object.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactEntry {
    /// Stable contact object ID (hex).
    pub id: String,
    /// Current revision ID (hex).
    pub revision: String,
    /// Local sync state (`local`, `synced`, `local_only`, etc.).
    pub state: String,
    /// Whether concurrent device edits produced an unresolved conflict copy.
    pub conflict: bool,
    /// Whether this head is a deletion tombstone.
    pub deleted: bool,
    /// Decrypted contact payload.
    pub record: ContactRecord,
}

/// Input payload for creating or updating a contact.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactInput {
    /// Private nickname (highest display priority across the entire app).
    #[serde(default)]
    pub nickname: String,
    /// Optional fallback display name.
    #[serde(default)]
    pub display_name: Option<String>,
    /// Custom groups.
    #[serde(default)]
    pub groups: Vec<String>,
    /// Private encrypted notes.
    #[serde(default)]
    pub notes: Option<String>,
    /// Optional linked dMsg account.
    #[serde(default)]
    pub dmsg: Option<DmsgContactLink>,
    /// External email entries.
    #[serde(default)]
    pub external_emails: Vec<ExternalEmailEntry>,
    /// Custom fields.
    #[serde(default)]
    pub fields: Vec<ContactField>,
    /// Global block state.
    #[serde(default)]
    pub blocked: bool,
}

/// Filter applied when searching or listing contacts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContactFilter {
    /// All non-deleted contacts.
    #[default]
    All,
    /// Non-deleted contacts linked to a dMsg `AccountId`.
    Dmsg,
    /// Non-deleted contacts with at least one external email address.
    External,
    /// Non-deleted contacts belonging to a specific group name.
    Group(String),
    /// Non-deleted globally blocked contacts.
    Blocked,
}

/// Search hit returned by [`Client::search_contacts`] and the unified `ContactPicker`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactSearchHit {
    /// Matched contact entry.
    pub entry: ContactEntry,
    /// Highlighted spans over [`ContactRecord::effective_name`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub name_spans: Vec<HighlightSpan>,
    /// Secondary matched field name (`handle`, `email`, `group`, `account_id`, `notes`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_field: Option<String>,
    /// Preview of the matched secondary value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_value: Option<String>,
    /// Relevance score (higher is more relevant).
    pub score: u32,
}

/// Hard-block anti-spoofing warning produced when sending to or opening a dMsg contact.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ContactSafetyWarning {
    /// A pinned `@handle` now resolves on-chain to a different `AccountId`.
    HandleTransferred {
        /// The handle pinned on the contact.
        pinned_handle: String,
        /// The original `AccountId` recorded in the contact.
        expected_account_id: String,
        /// The new `AccountId` currently owning the handle on-chain.
        observed_account_id: String,
    },
    /// The peer executed a destructive content-root reset (`ResetContentRoot`).
    ContentRootReset {
        /// The peer's `AccountId`.
        account_id: String,
        /// Previous `content_root_reset_generation` known by this client.
        known_reset_generation: u64,
        /// Higher `content_root_reset_generation` observed in certified `PqSnapshot`.
        observed_reset_generation: u64,
    },
}

/// Safety evaluation result for a target contact or recipient.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactSafetyReport {
    /// Matching contact ID, if the account exists in contacts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact_id: Option<String>,
    /// Whether the target account is currently globally blocked.
    pub blocked: bool,
    /// Hard-block security warnings requiring explicit user confirmation before proceeding.
    #[serde(default)]
    pub warnings: Vec<ContactSafetyWarning>,
}

/// Desired minimal cloud execution projection computed from local contacts and standalone rules.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct DesiredContactProjection {
    pub(crate) max_updated_at: u64,
    pub(crate) allow_accounts: Vec<String>,
    pub(crate) unified_blocked_accounts: Vec<String>,
    pub(crate) blocked_external: Vec<String>,
    pub(crate) allowed_external: Vec<String>,
}

impl DesiredContactProjection {
    /// The `reconcile` snapshot of a `dmsg/inbox/projection/v1` payload.
    fn reconcile(&self) -> Value {
        json!({
            "allow_accounts": self.allow_accounts,
            "unified_blocked_accounts": self.unified_blocked_accounts,
            "blocked_external": self.blocked_external,
            "allowed_external": self.allowed_external,
        })
    }
}

/// Explicit changes sent beside a job's `reconcile` snapshot: standalone rules, and the
/// rules a contact stopped owning, which the snapshot alone would keep on the server.
#[derive(Debug, Default)]
struct ProjectionOps {
    block: Vec<String>,
    unblock_all: Vec<String>,
    clear_unified: Vec<String>,
    allow_remove: Vec<String>,
    blocked_external_add: Vec<String>,
    blocked_external_remove: Vec<String>,
    allowed_external_remove: Vec<String>,
}

impl ProjectionOps {
    fn extend(&mut self, other: ProjectionOps) {
        self.block.extend(other.block);
        self.unblock_all.extend(other.unblock_all);
        self.clear_unified.extend(other.clear_unified);
        self.allow_remove.extend(other.allow_remove);
        self.blocked_external_add.extend(other.blocked_external_add);
        self.blocked_external_remove
            .extend(other.blocked_external_remove);
        self.allowed_external_remove
            .extend(other.allowed_external_remove);
    }

    // The snapshot replaces the lists. Keep the last explicit intent for
    // each rule, including removals that must also affect other block sources.
    fn pending(jobs: &[ContactProjectionJob], desired: &DesiredContactProjection) -> Result<Self> {
        // A later contact removal must not narrow an earlier unblock of every source.
        let unblock_all: BTreeSet<&str> = jobs
            .iter()
            .flat_map(|job| {
                job.payload["block_accounts"]["unblock_all_sources"]
                    .as_array()
                    .into_iter()
                    .flatten()
            })
            .filter_map(Value::as_str)
            .collect();
        let mut ops = Self::default();
        let mut seen = BTreeSet::new();
        for job in jobs.iter().rev() {
            for (group, field) in [
                ("block_accounts", "unblock_all_sources"),
                ("block_accounts", "clear_unified"),
                ("block_accounts", "block"),
                ("blocked_external", "remove"),
                ("blocked_external", "add"),
                ("allow_accounts", "remove"),
                ("allowed_external", "remove"),
            ] {
                for row in job.payload[group][field].as_array().into_iter().flatten() {
                    let key = row.as_str().ok_or(Error::IntegrityFailed)?.to_owned();
                    if !seen.insert((group, key.clone())) {
                        continue;
                    }
                    match group {
                        "block_accounts" if desired.unified_blocked_accounts.contains(&key) => {
                            ops.block.push(key)
                        }
                        "block_accounts"
                            if field == "unblock_all_sources"
                                || unblock_all.contains(key.as_str()) =>
                        {
                            ops.unblock_all.push(key)
                        }
                        "block_accounts" => ops.clear_unified.push(key),
                        "blocked_external" if desired.blocked_external.contains(&key) => {
                            ops.blocked_external_add.push(key)
                        }
                        "blocked_external" => ops.blocked_external_remove.push(key),
                        "allow_accounts" if !desired.allow_accounts.contains(&key) => {
                            ops.allow_remove.push(key)
                        }
                        "allowed_external" if !desired.allowed_external.contains(&key) => {
                            ops.allowed_external_remove.push(key)
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok(ops)
    }

    fn removes(&self) -> bool {
        !(self.unblock_all.is_empty()
            && self.clear_unified.is_empty()
            && self.allow_remove.is_empty()
            && self.blocked_external_remove.is_empty()
            && self.allowed_external_remove.is_empty())
    }

    /// Add the ops to a `dmsg/inbox/projection/v1` payload; `InboxDO` applies them after `reconcile`.
    fn write(&self, payload: &mut Value) {
        let mut accounts = serde_json::Map::new();
        for (key, list) in [
            ("block", &self.block),
            ("unblock_all_sources", &self.unblock_all),
            ("clear_unified", &self.clear_unified),
        ] {
            if !list.is_empty() {
                accounts.insert(key.into(), json!(list));
            }
        }
        if !accounts.is_empty() {
            payload["block_accounts"] = Value::Object(accounts);
        }
        if !self.allow_remove.is_empty() {
            payload["allow_accounts"] = json!({ "remove": self.allow_remove });
        }
        let mut blocked = serde_json::Map::new();
        if !self.blocked_external_add.is_empty() {
            blocked.insert("add".into(), json!(self.blocked_external_add));
        }
        if !self.blocked_external_remove.is_empty() {
            blocked.insert("remove".into(), json!(self.blocked_external_remove));
        }
        if !blocked.is_empty() {
            payload["blocked_external"] = Value::Object(blocked);
        }
        if !self.allowed_external_remove.is_empty() {
            payload["allowed_external"] = json!({ "remove": self.allowed_external_remove });
        }
    }

    /// Remove the dropped rules from the cached server projection.
    fn apply_removals(&self, meta: &mut ContactProjectionState) {
        for acc in &self.unblock_all {
            meta.blocked_accounts.remove(acc);
        }
        for acc in &self.clear_unified {
            if let Some(sources) = meta.blocked_accounts.get_mut(acc) {
                sources.unified_contact = false;
            }
        }
        meta.blocked_accounts
            .retain(|_, sources| sources.is_blocked());
        meta.effective_blocked_accounts = meta.blocked_accounts.keys().cloned().collect();
        meta.allow_accounts
            .retain(|acc| !self.allow_remove.contains(acc));
        meta.blocked_external
            .retain(|rule| !self.blocked_external_remove.contains(rule));
        meta.allowed_external
            .retain(|rule| !self.allowed_external_remove.contains(rule));
    }
}

/// Cached cloud execution projection mirrored locally under LDK encryption.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactProjectionState {
    /// Highest `contact_updated_at` applied by `InboxDO`.
    #[serde(default)]
    pub applied_contact_updated_at: u64,
    /// Last applied projection `op_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_op_id: Option<String>,
    /// Allowed dMsg accounts projected to `InboxDO`.
    #[serde(default)]
    pub allow_accounts: Vec<String>,
    /// Source-tagged blocked dMsg accounts maintained by `InboxDO`.
    #[serde(default)]
    pub blocked_accounts: BTreeMap<String, BlockSources>,
    /// Sorted union of all active blocked accounts across every source.
    #[serde(default)]
    pub effective_blocked_accounts: Vec<String>,
    /// Blocked external emails and domains (normalized lowercase).
    #[serde(default)]
    pub blocked_external: Vec<String>,
    /// Allowed external emails (must still pass `DMARC=pass` at the inbound SMTP edge).
    #[serde(default)]
    pub allowed_external: Vec<String>,
    /// Standalone external block rules added outside a contact card.
    #[serde(default)]
    pub standalone_blocked_external: BTreeSet<String>,
    /// Standalone dMsg accounts blocked without creating a full contact card.
    #[serde(default)]
    pub standalone_blocked_accounts: BTreeSet<String>,
}

/// Persisted LDK-sealed retry job for dual-write projection to `InboxDO`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactProjectionJob {
    /// Idempotent 32-byte hex operation / request ID.
    pub op_id: String,
    /// Contact modification timestamp in Unix milliseconds.
    pub contact_updated_at: u64,
    /// Exact payload for `dmsg/inbox/projection/v1`.
    pub payload: Value,
    /// Creation timestamp in Unix milliseconds.
    pub created_at: u64,
}

impl ContactProjectionJob {
    fn satisfied_by(&self, state: &ContactProjectionState) -> bool {
        for (group, field) in [
            ("block_accounts", "block"),
            ("block_accounts", "unblock_all_sources"),
            ("block_accounts", "clear_unified"),
            ("blocked_external", "add"),
            ("blocked_external", "remove"),
            ("allowed_external", "remove"),
            ("allow_accounts", "remove"),
        ] {
            for v in self.payload[group][field].as_array().into_iter().flatten() {
                let Some(key) = v.as_str() else { return false };
                let unified = state
                    .blocked_accounts
                    .get(key)
                    .is_some_and(|s| s.unified_contact);
                let satisfied = match (group, field) {
                    ("block_accounts", "block") => unified,
                    ("block_accounts", "clear_unified") => !unified,
                    ("block_accounts", _) => {
                        !state.effective_blocked_accounts.iter().any(|a| a == key)
                    }
                    ("blocked_external", _) => {
                        state.blocked_external.iter().any(|r| r == key) == (field == "add")
                    }
                    ("allowed_external", _) => !state.allowed_external.iter().any(|r| r == key),
                    _ => !state.allow_accounts.iter().any(|r| r == key),
                };
                if !satisfied {
                    return false;
                }
            }
        }
        // A move can remove the old address and add a new one in the same edit.
        // Seeing only the removal (or a newer clock) never confirms the replacement.
        let desired = &self.payload["reconcile"];
        let contains = |field: &str, remote: &[String]| {
            desired[field]
                .as_array()
                .is_some_and(|rows| rows.iter().all(|v| remote.iter().any(|r| v == r)))
        };
        state.applied_contact_updated_at >= self.contact_updated_at
            && contains("allow_accounts", &state.allow_accounts)
            && contains("allowed_external", &state.allowed_external)
            && contains("blocked_external", &state.blocked_external)
            && desired["unified_blocked_accounts"]
                .as_array()
                .is_some_and(|rows| {
                    rows.iter().all(|v| {
                        v.as_str()
                            .and_then(|id| state.blocked_accounts.get(id))
                            .is_some_and(|s| s.unified_contact)
                    })
                })
    }
}

/// Normalize and validate an external email address (`local@domain.tld`).
///
/// # Errors
/// Returns `Error::InvalidInput` if syntax or length is invalid.
pub fn normalize_external_email(raw: &str) -> Result<String> {
    let s = raw.trim().to_ascii_lowercase();
    ensure_valid(s.len() >= 5 && s.len() <= 254, "external email")?;
    let (local, domain) = s
        .split_once('@')
        .ok_or_else(|| dmsg_types::invalid("external email"))?;
    ensure_valid(
        !local.is_empty() && local.len() <= 64 && !domain.contains('@'),
        "external email",
    )?;
    ensure_valid(
        local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+/=?^_`{|}~.-".contains(&b)),
        "external email local",
    )?;
    validate_domain_syntax(domain)?;
    Ok(s)
}

/// Normalize and validate an external block rule (either a full email or a domain).
///
/// # Errors
/// Returns `Error::InvalidInput` if syntax or length is invalid.
pub fn normalize_external_rule(raw: &str) -> Result<String> {
    let s = raw.trim().to_ascii_lowercase();
    ensure_valid(s.len() >= 3 && s.len() <= 254, "external rule")?;
    if s.contains('@') {
        normalize_external_email(&s)
    } else {
        validate_domain_syntax(&s)?;
        Ok(s)
    }
}

fn validate_domain_syntax(domain: &str) -> Result<()> {
    ensure_valid(
        domain.len() >= 3
            && domain.len() <= 253
            && domain.contains('.')
            && !domain.starts_with('.')
            && !domain.ends_with('.'),
        "domain",
    )?;
    for label in domain.split('.') {
        ensure_valid(
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-'),
            "domain label",
        )?;
    }
    Ok(())
}

fn normalize_contact_input(
    contact_id: String,
    input: ContactInput,
    now: u64,
) -> Result<ContactRecord> {
    let nickname = input.nickname.trim().to_string();
    ensure_valid(nickname.chars().count() <= 120, "nickname")?;

    let display_name = input
        .display_name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(ref d) = display_name {
        ensure_valid(d.chars().count() <= 120, "display_name")?;
    }

    let mut groups_set = BTreeSet::new();
    for g in input.groups {
        let trimmed = g.trim();
        if !trimmed.is_empty() {
            ensure_valid(trimmed.chars().count() <= 64, "group")?;
            groups_set.insert(trimmed.to_string());
        }
    }
    ensure_valid(groups_set.len() <= MAX_CONTACT_GROUPS, "groups")?;

    let notes = input
        .notes
        .map(|s| s.trim_end().to_string())
        .filter(|s| !s.is_empty());
    if let Some(ref n) = notes {
        ensure_valid(n.len() <= MAX_CONTACT_NOTES, "notes")?;
    }

    let mut dmsg = match input.dmsg {
        Some(mut link) => {
            let parsed = link
                .account_id
                .trim()
                .parse::<AccountId>()
                .map_err(|_| dmsg_types::invalid("account_id"))?;
            link.account_id = parsed.to_string();
            let (pinned_handle, display_handle) = normalize_contact_handle(
                link.pinned_handle.as_deref(),
                link.display_handle.as_deref(),
            )?;
            link.pinned_handle = pinned_handle;
            link.display_handle = display_handle;
            Some(link)
        }
        None => None,
    };

    let mut seen_emails = BTreeSet::new();
    let mut external_emails = Vec::with_capacity(input.external_emails.len());
    for mut entry in input.external_emails {
        let addr = normalize_external_email(&entry.address)?;
        if seen_emails.insert(addr.clone()) {
            entry.address = addr;
            external_emails.push(entry);
        }
    }
    ensure_valid(
        external_emails.len() <= MAX_EXTERNAL_EMAILS,
        "external_emails",
    )?;

    ensure_valid(input.fields.len() <= MAX_CONTACT_FIELDS, "fields")?;
    let mut fields = Vec::with_capacity(input.fields.len());
    for f in input.fields {
        let label = f.label.trim().to_string();
        let kind = f.kind.trim().to_ascii_lowercase();
        let value = f.value.trim().to_string();
        ensure_valid(
            !label.is_empty()
                && label.chars().count() <= 64
                && !kind.is_empty()
                && kind.len() <= 32
                && value.len() <= 1024,
            "contact field",
        )?;
        let field = ContactField { label, kind, value };
        if !is_display_handle_field(&field) {
            fields.push(field);
        }
    }

    // A full v1 card must remain editable even on devices that count the display
    // field against the 32-field limit. Keep every user field and the canonical pin.
    if fields.len() == MAX_CONTACT_FIELDS
        && let Some(link) = &mut dmsg
    {
        link.display_handle = None;
    }

    ensure_valid(
        !nickname.is_empty()
            || display_name.is_some()
            || dmsg.is_some()
            || !external_emails.is_empty(),
        "contact requires a name, dMsg account, or email",
    )?;

    Ok(ContactRecord {
        format: CONTACT_FORMAT.into(),
        contact_id,
        nickname,
        display_name,
        groups: groups_set.into_iter().collect(),
        notes,
        dmsg,
        external_emails,
        fields,
        blocked: input.blocked,
        updated_at: now,
    })
}

impl Client {
    pub(crate) fn open_contact_row(
        &self,
        row: &ObjectRow,
    ) -> Result<(EncryptedObject, ContactRecord)> {
        let obj = record(row)?;
        ensure(obj.kind == CONTACT_KIND, Error::NotFound)?;
        let plain = obj.open(self.environment(), self.roots()?)?;
        let contact = ContactRecord::decode_v1(&plain)?;
        Ok((obj, contact))
    }

    pub(crate) fn contact_entry_from_row(&self, row: &ObjectRow) -> Result<ContactEntry> {
        let (obj, rec) = self.open_contact_row(row)?;
        Ok(ContactEntry {
            id: obj.id,
            revision: obj.revision,
            state: row.state.clone(),
            conflict: row.conflict,
            deleted: obj.tombstone,
            record: rec,
        })
    }

    /// Read all decrypted contact heads in the unlocked workspace.
    ///
    /// # Errors
    /// Returns `Error::Locked` while locked or storage/decryption errors.
    pub fn contacts_list(&self, include_deleted: bool) -> Result<Vec<ContactEntry>> {
        self.keys()?;
        let mut out = Vec::new();
        for row in self.workspace.store.head_objects(CONTACT_KIND)? {
            let entry = self.contact_entry_from_row(&row)?;
            if include_deleted || !entry.deleted {
                out.push(entry);
            }
        }
        out.sort_by(|a, b| {
            a.record
                .effective_name()
                .to_ascii_lowercase()
                .cmp(&b.record.effective_name().to_ascii_lowercase())
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(out)
    }

    /// Read a single contact head by its hex ID.
    ///
    /// # Errors
    /// Returns `Error::NotFound` if absent or `Error::Locked` while locked.
    pub fn contact_get(&self, id: &str) -> Result<ContactEntry> {
        self.keys()?;
        let row = self
            .workspace
            .store
            .head_object(id, CONTACT_KIND)?
            .ok_or(Error::NotFound)?;
        self.contact_entry_from_row(&row)
    }

    /// Find an active (non-deleted) contact linked to `account_id`.
    ///
    /// # Errors
    /// Returns `Error::InvalidInput` if `account_id` is malformed or `Error::Locked` while locked.
    pub fn contact_find_by_account(&self, account_id: &str) -> Result<Option<ContactEntry>> {
        let canonical_id = account_id
            .trim()
            .parse::<AccountId>()
            .map_err(|_| dmsg_types::invalid("account_id"))?
            .to_string();
        Ok(self.contacts_list(false)?.into_iter().find(|e| {
            e.record
                .dmsg
                .as_ref()
                .is_some_and(|d| d.account_id == canonical_id)
        }))
    }

    /// List all distinct group names used by active contacts, sorted alphabetically.
    ///
    /// # Errors
    /// Returns `Error::Locked` while locked.
    pub fn contact_groups(&self) -> Result<Vec<String>> {
        let mut groups = BTreeSet::new();
        for entry in self.contacts_list(false)? {
            for g in entry.record.groups {
                groups.insert(g);
            }
        }
        Ok(groups.into_iter().collect())
    }

    /// Resolve the private contact nickname for `account_id` (highest UI display priority).
    ///
    /// Returns `Ok(None)` when no active contact exists for `account_id` or when
    /// neither `nickname` nor `display_name` is set.
    ///
    /// # Errors
    /// Returns `Error::Locked` while locked.
    pub fn contact_display_name(&self, account_id: &str) -> Result<Option<String>> {
        self.keys()?;
        let Ok(parsed) = account_id.trim().parse::<AccountId>() else {
            return Ok(None);
        };
        let target = parsed.to_string();
        for row in self.workspace.store.head_objects(CONTACT_KIND)? {
            let entry = self.contact_entry_from_row(&row)?;
            if entry.deleted {
                continue;
            }
            if entry
                .record
                .dmsg
                .as_ref()
                .is_some_and(|d| d.account_id == target)
            {
                if !entry.record.nickname.trim().is_empty() {
                    return Ok(Some(entry.record.nickname.trim().to_string()));
                }
                if let Some(name) = entry.record.display_name.as_deref().map(str::trim)
                    && !name.is_empty()
                {
                    return Ok(Some(name.to_string()));
                }
            }
        }
        Ok(None)
    }

    /// Resolve the pinned handles shown in a message without copying unrelated contact details.
    pub fn contact_mail_handles(
        &self,
        accounts: &[String],
    ) -> Result<std::collections::HashMap<String, String>> {
        self.keys()?;
        let wanted: BTreeSet<String> = accounts
            .iter()
            .map(|a| a.trim().to_ascii_lowercase())
            .filter(|a| !a.is_empty())
            .collect();
        if wanted.is_empty() {
            return Ok(std::collections::HashMap::new());
        }
        let mut handles = std::collections::HashMap::new();
        for doc in self.sync_contact_search_cache()? {
            if !doc.deleted
                && let Some(link) = &doc.entry.record.dmsg
                && wanted.contains(&link.account_id)
                && let Some(handle) = link.visible_handle()
            {
                handles
                    .entry(link.account_id.clone())
                    .or_insert_with(|| format!("@{handle}"));
            }
        }
        Ok(handles)
    }

    /// Bulk map of `account_id -> private display name` across all active contacts.
    ///
    /// # Errors
    /// Returns `Error::Locked` while locked.
    pub fn contact_display_names(&self) -> Result<BTreeMap<String, String>> {
        let mut map = BTreeMap::new();
        for entry in self.contacts_list(false)? {
            if let Some(ref dmsg) = entry.record.dmsg {
                let name = if !entry.record.nickname.trim().is_empty() {
                    Some(entry.record.nickname.trim().to_string())
                } else {
                    entry
                        .record
                        .display_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                };
                if let Some(n) = name {
                    map.insert(dmsg.account_id.clone(), n);
                }
            }
        }
        Ok(map)
    }

    /// Resolve a display name for `account_id`: private contact nickname > cached public name > `fallback`.
    pub fn resolve_display_name(&self, account_id: &str, fallback: Option<&str>) -> Option<String> {
        if let Ok(Some(private_name)) = self.contact_display_name(account_id) {
            return Some(private_name);
        }
        if let Ok(parsed) = account_id.trim().parse::<AccountId>()
            && let Ok(names) = self.public_names()
            && let Some(public) = names.get(&parsed)
            && let Some(name) = public.name.as_deref().filter(|s| !s.is_empty())
        {
            return Some(name.to_string());
        }
        fallback
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }

    /// Evaluate anti-spoofing invariants (pinned Handle transfer and peer `ResetContentRoot`)
    /// before sending mail, opening a channel, or transferring a handle to `account_id`.
    ///
    /// # Errors
    /// Returns `Error::InvalidInput` if `account_id` is malformed or `Error::Locked` while locked.
    pub fn check_contact_safety(
        &self,
        account_id: &str,
        resolved_handle_owner: Option<&str>,
        observed_reset_generation: Option<u64>,
    ) -> Result<ContactSafetyReport> {
        let canonical_id = account_id
            .trim()
            .parse::<AccountId>()
            .map_err(|_| dmsg_types::invalid("account_id"))?
            .to_string();
        let blocked = self.blocked_account_set()?.contains(&canonical_id);
        let Some(entry) = self.contact_find_by_account(&canonical_id)? else {
            return Ok(ContactSafetyReport {
                contact_id: None,
                blocked,
                warnings: Vec::new(),
            });
        };
        let mut warnings = Vec::new();
        if let Some(ref dmsg) = entry.record.dmsg {
            if let (Some(pinned), Some(observed_owner)) =
                (dmsg.pinned_handle.as_ref(), resolved_handle_owner)
            {
                let observed_norm = observed_owner
                    .trim()
                    .parse::<AccountId>()
                    .map_err(|_| dmsg_types::invalid("resolved_handle_owner"))?
                    .to_string();
                if observed_norm != dmsg.account_id {
                    warnings.push(ContactSafetyWarning::HandleTransferred {
                        pinned_handle: pinned.clone(),
                        expected_account_id: dmsg.account_id.clone(),
                        observed_account_id: observed_norm,
                    });
                }
            }
            let known = dmsg.known_reset_generation.unwrap_or(0);
            if let Some(observed) = observed_reset_generation
                && observed > known
            {
                warnings.push(ContactSafetyWarning::ContentRootReset {
                    account_id: dmsg.account_id.clone(),
                    known_reset_generation: known,
                    observed_reset_generation: observed,
                });
            }
        }
        Ok(ContactSafetyReport {
            contact_id: Some(entry.id),
            blocked: blocked || entry.record.blocked,
            warnings,
        })
    }

    /// Update a contact's pinned identity after the user explicitly confirms a Handle transfer
    /// or peer content-root reset warning.
    ///
    /// # Errors
    /// Returns `Error::NotFound` if the contact does not exist or validation/storage errors.
    pub fn contact_confirm_identity_change(
        &mut self,
        contact_id: &str,
        new_account_id: Option<&str>,
        new_pinned_handle: Option<&str>,
        new_reset_generation: Option<u64>,
    ) -> Result<ContactEntry> {
        let existing = self.contact_get(contact_id)?;
        ensure(!existing.deleted, Error::NotFound)?;
        let mut dmsg = existing.record.dmsg.clone().ok_or(Error::InvalidInput(
            "contact is not linked to a dMsg account".into(),
        ))?;
        if let Some(acc) = new_account_id {
            let account_id = acc
                .trim()
                .parse::<AccountId>()
                .map_err(|_| dmsg_types::invalid("new_account_id"))?
                .to_string();
            if account_id != dmsg.account_id {
                // The old account's reset baseline says nothing about the new one.
                dmsg.known_reset_generation = None;
            }
            dmsg.account_id = account_id;
        }
        if let Some(h) = new_pinned_handle {
            let (pinned, display) = normalize_contact_handle(Some(h), None)?;
            dmsg.pinned_handle = pinned;
            dmsg.display_handle = display;
        }
        if let Some(reset_gen) = new_reset_generation {
            dmsg.known_reset_generation = Some(reset_gen);
        }
        let input = ContactInput {
            nickname: existing.record.nickname,
            display_name: existing.record.display_name,
            groups: existing.record.groups,
            notes: existing.record.notes,
            dmsg: Some(dmsg),
            external_emails: existing.record.external_emails,
            fields: existing.record.fields,
            blocked: existing.record.blocked,
        };
        self.contact_upsert(Some(&existing.id), Some(&existing.revision), input)
    }

    /// Create or update an encrypted contact and enqueue an atomic `InboxDO` projection job.
    ///
    /// # Errors
    /// Returns `Error::Locked`, `Error::InvalidInput`, `Error::QuotaExceeded`, or storage errors.
    pub fn contact_upsert(
        &mut self,
        id: Option<&str>,
        parent: Option<&str>,
        input: ContactInput,
    ) -> Result<ContactEntry> {
        self.keys()?;
        let now = crate::now_ms();
        let existing = id
            .map(|existing_id| self.contact_get(existing_id))
            .transpose()?;
        let active = self.contacts_list(false)?;
        self.workspace.store.atomic(|_| {
            let (entry, ops) =
                self.store_contact(existing.as_ref(), parent, input, &active, now)?;
            if !entry.conflict {
                self.enqueue_reconcile_projection_job(now, &ops)?;
            }
            self.search_cache.invalidate_contacts();
            Ok(entry)
        })
    }

    /// Validate and write one contact revision, checking duplicates and the contact limit
    /// against `active`; returns the entry and the projection ops its change implies.
    fn store_contact(
        &self,
        existing: Option<&ContactEntry>,
        parent: Option<&str>,
        input: ContactInput,
        active: &[ContactEntry],
        now: u64,
    ) -> Result<(ContactEntry, ProjectionOps)> {
        if existing.is_none() {
            ensure(active.len() < MAX_CONTACTS, Error::QuotaExceeded)?;
        }
        let contact_id = existing.map_or_else(random_hex, |e| e.id.clone());
        let mut rec = normalize_contact_input(contact_id.clone(), input, now)?;
        let prev = existing.filter(|e| !e.deleted).map(|e| &e.record);
        if let Some(ref mut link) = rec.dmsg {
            // Prevent duplicate active contacts for the same dMsg AccountId.
            let duplicate = active.iter().any(|other| {
                other.id != contact_id
                    && other
                        .record
                        .dmsg
                        .as_ref()
                        .is_some_and(|d| d.account_id == link.account_id)
            });
            if duplicate {
                return Err(Error::InvalidInput(
                    "a contact for this dMsg account already exists".into(),
                ));
            }
            // An in-person verification vouches only for the account it checked.
            if prev
                .and_then(|p| p.dmsg.as_ref())
                .is_some_and(|p| p.account_id != link.account_id)
            {
                link.verified_at = None;
            }
        }

        let parent_rev = parent
            .map(str::to_owned)
            .or_else(|| existing.map(|e| e.revision.clone()));
        let payload = rec.encode_v1();
        let (obj, conflict) =
            self.write(CONTACT_KIND, contact_id, parent_rev, false, &payload, None)?;
        let ops = if conflict {
            ProjectionOps::default()
        } else {
            self.contact_change(prev, Some(&rec))?
        };
        Ok((
            ContactEntry {
                id: obj.id,
                revision: obj.revision,
                state: self.new_object_state().into(),
                conflict,
                deleted: false,
                record: rec,
            },
            ops,
        ))
    }

    /// Mirror a contact's own block change into the local blocklist, and return the
    /// projection ops for rules `prev` owned that `next` no longer owns.
    fn contact_change(
        &self,
        prev: Option<&ContactRecord>,
        next: Option<&ContactRecord>,
    ) -> Result<ProjectionOps> {
        let prev_account = prev.and_then(|r| r.dmsg.as_ref()).map(|d| &d.account_id);
        let next_account = next.and_then(|r| r.dmsg.as_ref()).map(|d| &d.account_id);
        let prev_blocked = prev.is_some_and(|r| r.blocked);
        let next_blocked = next.is_some_and(|r| r.blocked);
        let mut ops = ProjectionOps::default();
        if next_blocked && let Some(acc) = next_account {
            self.apply_unified_local_block(acc, true)?;
        }
        if let Some(acc) = prev_account {
            let still_owned = next_account == Some(acc);
            if prev_blocked && still_owned && !next_blocked {
                self.apply_unified_local_block(acc, false)?;
                ops.unblock_all.push(acc.clone());
            }
            if !still_owned {
                ops.allow_remove.push(acc.clone());
                ops.clear_unified.push(acc.clone());
                if prev_blocked {
                    let sources = self.cached_contact_projection()?.blocked_accounts;
                    let still_blocked = sources
                        .get(acc)
                        .is_some_and(|s| s.legacy_policy || s.mobile_safety);
                    self.apply_unified_local_block(acc, still_blocked)?;
                }
            }
        }
        let kept: BTreeSet<&str> = next
            .map(|r| {
                r.external_emails
                    .iter()
                    .map(|e| e.address.as_str())
                    .collect()
            })
            .unwrap_or_default();
        let standalone = self
            .cached_contact_projection()?
            .standalone_blocked_external;
        for email in prev.iter().flat_map(|r| &r.external_emails) {
            if !kept.contains(email.address.as_str()) {
                ops.allowed_external_remove.push(email.address.clone());
                if !standalone.contains(&email.address) {
                    ops.blocked_external_remove.push(email.address.clone());
                }
            }
        }
        Ok(ops)
    }

    /// Tombstone-delete a contact and enqueue a projection reconciliation job.
    ///
    /// # Errors
    /// Returns `Error::NotFound` if the contact does not exist or `Error::Locked`.
    pub fn contact_delete(&mut self, id: &str, parent: Option<&str>) -> Result<ContactEntry> {
        self.keys()?;
        let now = crate::now_ms();
        let existing = self.contact_get(id)?;
        let parent_rev = parent
            .map(str::to_owned)
            .unwrap_or_else(|| existing.revision.clone());
        let mut rec = existing.record.clone();
        rec.updated_at = now;
        let payload = rec.encode_v1();
        self.workspace.store.atomic(|_| {
            let (obj, conflict) = self.write(
                CONTACT_KIND,
                existing.id.clone(),
                Some(parent_rev),
                true,
                &payload,
                None,
            )?;
            let prev = (!existing.deleted).then_some(&existing.record);
            if !conflict {
                let ops = self.contact_change(prev, None)?;
                self.enqueue_reconcile_projection_job(now, &ops)?;
            }
            self.search_cache.invalidate_contacts();
            Ok(ContactEntry {
                id: obj.id,
                revision: obj.revision,
                state: self.new_object_state().into(),
                conflict,
                deleted: true,
                record: rec,
            })
        })
    }

    /// Toggle global block status on an existing contact. When unblocking globally,
    /// clears all three `InboxDO` block sources (`legacy_policy`, `unified_contact`, `mobile_safety`).
    ///
    /// # Errors
    /// Returns `Error::NotFound` or storage/validation errors.
    pub fn contact_set_blocked(&mut self, id: &str, blocked: bool) -> Result<ContactEntry> {
        let existing = self.contact_get(id)?;
        ensure(!existing.deleted, Error::NotFound)?;
        let input = ContactInput {
            nickname: existing.record.nickname,
            display_name: existing.record.display_name,
            groups: existing.record.groups,
            notes: existing.record.notes,
            dmsg: existing.record.dmsg,
            external_emails: existing.record.external_emails,
            fields: existing.record.fields,
            blocked,
        };
        self.contact_upsert(Some(&existing.id), Some(&existing.revision), input)
    }

    /// Globally block or unblock any dMsg `AccountId` (even if not saved as a contact).
    ///
    /// Unblocking clears all three `InboxDO` block sources atomically.
    ///
    /// # Errors
    /// Returns `Error::InvalidInput`, `Error::QuotaExceeded`, or `Error::Locked`.
    pub fn contact_block_account(&mut self, account_id: &str, blocked: bool) -> Result<()> {
        self.keys()?;
        let canonical_id = account_id
            .trim()
            .parse::<AccountId>()
            .map_err(|_| dmsg_types::invalid("account_id"))?
            .to_string();
        if let Some(existing) = self.contact_find_by_account(&canonical_id)? {
            if existing.record.blocked != blocked {
                self.contact_set_blocked(&existing.id, blocked)?;
                return Ok(());
            }
            if blocked {
                return Ok(());
            }
            // An unblocked contact can still be blocked by another source: unblock it below.
        }
        let now = crate::now_ms();
        let mut meta = self.cached_contact_projection()?;
        let mut ops = ProjectionOps::default();
        if blocked {
            ensure(
                meta.standalone_blocked_accounts.len() < MAX_UNIFIED_BLOCKS
                    || meta.standalone_blocked_accounts.contains(&canonical_id),
                Error::QuotaExceeded,
            )?;
            meta.standalone_blocked_accounts
                .insert(canonical_id.clone());
            ops.block.push(canonical_id.clone());
        } else {
            meta.standalone_blocked_accounts.remove(&canonical_id);
            ops.unblock_all.push(canonical_id.clone());
        }
        self.workspace.store.atomic(|_| {
            self.workspace
                .put_private(self.keys()?, PROJECTION_META_KEY, &meta)?;
            self.apply_unified_local_block(&canonical_id, blocked)?;
            self.enqueue_reconcile_projection_job(now, &ops)
        })
    }

    /// Block or unblock an external email address or domain (`user@domain.tld` or `domain.tld`).
    ///
    /// # Errors
    /// Returns `Error::InvalidInput`, `Error::QuotaExceeded`, or `Error::Locked`.
    pub fn contact_block_external(&mut self, rule: &str, blocked: bool) -> Result<()> {
        self.keys()?;
        let norm = normalize_external_rule(rule)?;
        let now = crate::now_ms();
        let mut meta = self.cached_contact_projection()?;
        let mut ops = ProjectionOps::default();
        if blocked {
            ensure(
                meta.standalone_blocked_external.len() < MAX_EXTERNAL_RULES
                    || meta.standalone_blocked_external.contains(&norm),
                Error::QuotaExceeded,
            )?;
            meta.standalone_blocked_external.insert(norm.clone());
            ops.blocked_external_add.push(norm);
        } else {
            meta.standalone_blocked_external.remove(&norm);
            ops.blocked_external_remove.push(norm);
        }
        self.workspace.store.atomic(|_| {
            self.workspace
                .put_private(self.keys()?, PROJECTION_META_KEY, &meta)?;
            self.enqueue_reconcile_projection_job(now, &ops)
        })
    }

    /// Record an offline identity verification timestamp on a dMsg contact.
    ///
    /// # Errors
    /// Returns `Error::NotFound` or `Error::InvalidInput`.
    pub fn contact_mark_verified(&mut self, id: &str) -> Result<ContactEntry> {
        let existing = self.contact_get(id)?;
        ensure(!existing.deleted, Error::NotFound)?;
        let mut dmsg = existing.record.dmsg.clone().ok_or(Error::InvalidInput(
            "contact is not linked to a dMsg account".into(),
        ))?;
        dmsg.verified_at = Some(crate::now_ms());
        let input = ContactInput {
            nickname: existing.record.nickname,
            display_name: existing.record.display_name,
            groups: existing.record.groups,
            notes: existing.record.notes,
            dmsg: Some(dmsg),
            external_emails: existing.record.external_emails,
            fields: existing.record.fields,
            blocked: existing.record.blocked,
        };
        self.contact_upsert(Some(&existing.id), Some(&existing.revision), input)
    }

    /// Return the locally cached `InboxDO` execution projection (including source-tagged blocks).
    ///
    /// # Errors
    /// Returns `Error::Locked` while locked.
    pub fn cached_contact_projection(&self) -> Result<ContactProjectionState> {
        let keys = self.keys()?;
        Ok(self
            .workspace
            .private(keys, PROJECTION_META_KEY)?
            .unwrap_or_default())
    }

    /// Return all locally persisted LDK-sealed projection retry jobs waiting for cloud sync.
    ///
    /// # Errors
    /// Returns `Error::Locked` while locked.
    pub fn pending_contact_projection_jobs(&self) -> Result<Vec<ContactProjectionJob>> {
        let keys = self.keys()?;
        let mut jobs: Vec<ContactProjectionJob> = self
            .workspace
            .readable::<ContactProjectionJob>(keys, PROJECTION_JOB_PREFIX)?
            .into_iter()
            .map(|(_, job)| job)
            .collect();
        jobs.sort_by_key(|j| (j.contact_updated_at, j.created_at));
        Ok(jobs)
    }

    pub(crate) fn retry_contact_projections_early(
        &self,
        cause: crate::retry::RetryCause,
    ) -> Result<()> {
        crate::journal::retry_singleton_early(
            &self.workspace,
            self.keys()?,
            PROJECTION_RETRY,
            cause,
            crate::now_ms(),
        )
        .map(|_| ())
    }

    /// A failed rule write has its own deadline even if the content pass succeeded.
    pub fn contact_projection_due(&self, now: u64) -> Result<bool> {
        let retry = self
            .workspace
            .private::<(String, u64)>(self.keys()?, PROJECTION_RETRY)?;
        Ok(retry.is_some_and(|(_, until)| until > 0 && until <= now)
            && !self
                .workspace
                .store
                .sealed_after(PROJECTION_JOB_PREFIX, "", 1)?
                .is_empty())
    }

    /// Local rule state and the last independent projection failure. Never includes request payloads.
    pub fn contact_projection_status(&self) -> Result<Value> {
        let retry = self
            .workspace
            .private::<(String, u64)>(self.keys()?, PROJECTION_RETRY)?;
        Ok(json!({
            "projection": self.cached_contact_projection()?,
            "pending_jobs": self.pending_contact_projection_jobs()?.len(),
            "last_error": retry.as_ref().map(|r| &r.0),
            "retry_at": retry.map(|r| r.1),
        }))
    }

    /// Compute the desired minimal cloud execution projection from local contacts + standalone rules.
    pub(crate) fn desired_contact_projection(&self) -> Result<DesiredContactProjection> {
        let meta = self.cached_contact_projection()?;
        self.contact_projection_over(&meta)
    }

    fn contact_projection_over(
        &self,
        meta: &ContactProjectionState,
    ) -> Result<DesiredContactProjection> {
        let mut max_updated_at = 0u64;
        let mut allow_accounts = BTreeSet::new();
        let mut unified_blocked = meta.standalone_blocked_accounts.clone();
        let mut blocked_external = meta.standalone_blocked_external.clone();
        let mut allowed_external = BTreeSet::new();
        let mut owned_accounts = BTreeSet::new();
        let mut owned_external = BTreeSet::new();

        for entry in self.contacts_list(true)? {
            max_updated_at = max_updated_at.max(entry.record.updated_at);
            if entry.deleted {
                continue;
            }
            if let Some(ref dmsg) = entry.record.dmsg {
                owned_accounts.insert(dmsg.account_id.clone());
                if entry.record.blocked {
                    unified_blocked.insert(dmsg.account_id.clone());
                } else if dmsg.inbox_allow {
                    allow_accounts.insert(dmsg.account_id.clone());
                }
            }
            for ext in &entry.record.external_emails {
                owned_external.insert(ext.address.clone());
                if entry.record.blocked {
                    blocked_external.insert(ext.address.clone());
                } else if ext.trust_screener {
                    allowed_external.insert(ext.address.clone());
                }
            }
        }

        // The snapshot replaces the server's lists, so keep the rules no active contact owns:
        // Screener decisions and other devices' standalone rules exist only there.
        unified_blocked.extend(
            meta.blocked_accounts
                .iter()
                .filter(|(acc, sources)| sources.unified_contact && !owned_accounts.contains(*acc))
                .map(|(acc, _)| acc.clone()),
        );
        allow_accounts.extend(
            meta.allow_accounts
                .iter()
                .filter(|acc| !owned_accounts.contains(*acc))
                .cloned(),
        );
        blocked_external.extend(
            meta.blocked_external
                .iter()
                .filter(|rule| !owned_external.contains(*rule))
                .cloned(),
        );
        allowed_external.extend(
            meta.allowed_external
                .iter()
                .filter(|rule| !owned_external.contains(*rule))
                .cloned(),
        );

        // Block always overrides allow.
        for b in &unified_blocked {
            allow_accounts.remove(b);
        }
        for b in &blocked_external {
            allowed_external.remove(b);
        }

        Ok(DesiredContactProjection {
            max_updated_at,
            allow_accounts: allow_accounts.into_iter().collect(),
            unified_blocked_accounts: unified_blocked.into_iter().collect(),
            blocked_external: blocked_external.into_iter().collect(),
            allowed_external: allowed_external.into_iter().collect(),
        })
    }

    fn enqueue_reconcile_projection_job(&self, now: u64, ops: &ProjectionOps) -> Result<()> {
        let keys = self.keys()?;
        // Later snapshots built before the next sync must not bring removed rules back.
        if ops.removes() {
            let mut meta = self.cached_contact_projection()?;
            ops.apply_removals(&mut meta);
            self.workspace
                .put_private(keys, PROJECTION_META_KEY, &meta)?;
        }
        let desired = self.desired_contact_projection()?;
        let previous = self
            .workspace
            .store
            .meta::<u64>(PROJECTION_CHANGE)?
            .unwrap_or_default();
        let contact_updated_at = desired
            .max_updated_at
            .max(now)
            .max(previous.saturating_add(1));
        let op_id = hex::encode(random_id());
        let mut payload = json!({
            "op_id": op_id,
            "contact_updated_at": contact_updated_at,
            "reconcile": desired.reconcile(),
        });
        ops.write(&mut payload);
        let job = ContactProjectionJob {
            op_id: op_id.clone(),
            contact_updated_at,
            payload,
            created_at: now,
        };
        self.workspace.store.atomic(|store| {
            self.workspace
                .put_private(keys, &format!("{PROJECTION_JOB_PREFIX}{op_id}"), &job)?;
            store.set_meta(PROJECTION_CHANGE, &contact_updated_at)
        })
    }

    pub(crate) fn apply_remote_projection_snapshot(
        &self,
        remote: ContactProjectionState,
    ) -> Result<ContactProjectionState> {
        let keys = self.keys()?;
        let existing = self.cached_contact_projection()?;
        // Standalone rules the server already holds travel with its snapshot from now on, so
        // another device can remove them; only unconfirmed ones stay local.
        let mut standalone_blocked_accounts = existing.standalone_blocked_accounts;
        standalone_blocked_accounts.retain(|acc| {
            !remote
                .blocked_accounts
                .get(acc)
                .is_some_and(|sources| sources.unified_contact)
        });
        let mut standalone_blocked_external = existing.standalone_blocked_external;
        standalone_blocked_external.retain(|rule| !remote.blocked_external.contains(rule));
        let merged = ContactProjectionState {
            applied_contact_updated_at: remote.applied_contact_updated_at,
            last_op_id: remote.last_op_id,
            allow_accounts: remote.allow_accounts,
            blocked_accounts: remote.blocked_accounts,
            effective_blocked_accounts: remote.effective_blocked_accounts,
            blocked_external: remote.blocked_external,
            allowed_external: remote.allowed_external,
            standalone_blocked_external,
            standalone_blocked_accounts,
        };
        self.workspace
            .put_private(keys, PROJECTION_META_KEY, &merged)?;
        let effective_set: BTreeSet<String> =
            merged.effective_blocked_accounts.iter().cloned().collect();
        self.sync_unified_remote_blocks(&effective_set)?;
        Ok(merged)
    }

    /// Search contacts using the unlocked in-memory [`crate::search::SearchCache`]
    /// (supports pinyin, Traditional-to-Simplified folding, multi-token AND, and highlight spans).
    ///
    /// # Errors
    /// Returns `Error::Locked` while locked.
    pub fn search_contacts(
        &self,
        raw_query: &str,
        filter: ContactFilter,
        limit: usize,
    ) -> Result<Vec<ContactSearchHit>> {
        self.keys()?;
        let docs = self.sync_contact_search_cache()?;
        let trimmed = raw_query.trim();
        let query = if trimmed.is_empty() {
            None
        } else {
            Some(Query::parse(trimmed))
        };
        let cap = limit.clamp(1, MAX_CONTACTS);
        let mut hits = Vec::new();
        for doc in docs {
            if doc.deleted {
                continue;
            }
            let passes = match &filter {
                ContactFilter::All => true,
                ContactFilter::Dmsg => doc.entry.record.dmsg.is_some(),
                ContactFilter::External => !doc.entry.record.external_emails.is_empty(),
                ContactFilter::Group(g) => doc.entry.record.groups.iter().any(|x| x == g),
                ContactFilter::Blocked => doc.entry.record.blocked,
            };
            if !passes {
                continue;
            }
            if let Some(ref q) = query {
                if let Some(m) = doc.match_query(q) {
                    hits.push(ContactSearchHit {
                        entry: doc.entry.clone(),
                        name_spans: m.name_spans,
                        match_field: m.match_field,
                        match_value: m.match_value,
                        score: m.score,
                    });
                }
            } else {
                hits.push(ContactSearchHit {
                    entry: doc.entry.clone(),
                    name_spans: Vec::new(),
                    match_field: None,
                    match_value: None,
                    score: 0,
                });
            }
        }
        if query.is_some() {
            hits.sort_by(|a, b| {
                b.score.cmp(&a.score).then_with(|| {
                    a.entry
                        .record
                        .effective_name()
                        .to_ascii_lowercase()
                        .cmp(&b.entry.record.effective_name().to_ascii_lowercase())
                })
            });
        } else {
            hits.sort_by(|a, b| {
                a.entry
                    .record
                    .effective_name()
                    .to_ascii_lowercase()
                    .cmp(&b.entry.record.effective_name().to_ascii_lowercase())
                    .then_with(|| a.entry.id.cmp(&b.entry.id))
            });
        }
        hits.truncate(cap);
        Ok(hits)
    }
}

/// Maximum raw vCard `.vcf` import payload size (8 MiB).
pub const MAX_VCARD_IMPORT_BYTES: usize = 8 * 1024 * 1024;

/// Summary returned by [`Client::import_contacts_vcard`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VcardImportResult {
    /// Total `BEGIN:VCARD` cards parsed from the input file.
    pub total_cards: usize,
    /// Newly created encrypted contacts.
    pub imported: usize,
    /// Existing contacts merged/updated by matching `AccountId` or external email.
    pub updated: usize,
    /// Cards skipped (empty/unusable or exceeding [`MAX_CONTACTS`]).
    pub skipped: usize,
}

fn vcard_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\r' => {}
            '\n' => out.push_str("\\n"),
            ',' => out.push_str("\\,"),
            ';' => out.push_str("\\;"),
            _ => out.push(ch),
        }
    }
    out
}

fn vcard_unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') | Some('N') => out.push('\n'),
                Some(',') => out.push(','),
                Some(';') => out.push(';'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn push_vcard_folded_line(out: &mut String, line: &str) {
    const MAX_OCTETS: usize = 75;
    if line.len() <= MAX_OCTETS {
        out.push_str(line);
        out.push_str("\r\n");
        return;
    }
    let mut start = 0;
    let mut first = true;
    while start < line.len() {
        let budget = if first { MAX_OCTETS } else { MAX_OCTETS - 1 };
        let mut end = (start + budget).min(line.len());
        while end > start && !line.is_char_boundary(end) {
            end -= 1;
        }
        if end == start {
            end = line[start..]
                .chars()
                .next()
                .map_or(line.len(), |c| start + c.len_utf8());
        }
        if !first {
            out.push(' ');
        }
        out.push_str(&line[start..end]);
        out.push_str("\r\n");
        start = end;
        first = false;
    }
}

fn unfold_vcard_lines(raw: &str) -> Vec<String> {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<String> = Vec::new();
    for line in normalized.split('\n') {
        if let Some(cont) = line.strip_prefix(' ').or_else(|| line.strip_prefix('\t')) {
            if let Some(prev) = lines.last_mut() {
                prev.push_str(cont);
            }
        } else if !line.is_empty() {
            lines.push(line.to_string());
        }
    }
    lines
}

fn split_vcard_escaped_commas(raw: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut escaped = false;
    for ch in raw.chars() {
        if escaped {
            current.push('\\');
            current.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == ',' {
            let trimmed = vcard_unescape(&current).trim().to_string();
            if !trimmed.is_empty() {
                parts.push(trimmed);
            }
            current.clear();
        } else {
            current.push(ch);
        }
    }
    if escaped {
        current.push('\\');
    }
    let trimmed = vcard_unescape(&current).trim().to_string();
    if !trimmed.is_empty() {
        parts.push(trimmed);
    }
    parts
}

/// Cut imported notes to [`MAX_CONTACT_NOTES`] bytes on a character boundary.
fn truncate_notes(mut notes: String) -> String {
    let mut end = notes.len().min(MAX_CONTACT_NOTES);
    while !notes.is_char_boundary(end) {
        end -= 1;
    }
    notes.truncate(end);
    notes
}

fn vcard_param_value(params: &[&str], key: &str) -> Option<String> {
    for p in params {
        if let Some((k, v)) = p.split_once('=')
            && k.trim().eq_ignore_ascii_case(key)
        {
            return Some(vcard_unescape(v.trim().trim_matches('"')));
        }
    }
    None
}

#[derive(Default)]
struct ParsedVcard {
    fn_name: Option<String>,
    structured_name: Option<String>,
    nickname: Option<String>,
    emails: Vec<String>,
    groups: Vec<String>,
    notes: Option<String>,
    dmsg_account: Option<String>,
    dmsg_handle: Option<String>,
    fields: Vec<ContactField>,
}

fn parse_vcards(vcf: &str) -> Vec<ParsedVcard> {
    let mut cards = Vec::new();
    let mut current: Option<ParsedVcard> = None;

    for line in unfold_vcard_lines(vcf) {
        let Some((lhs, rhs)) = line.split_once(':') else {
            continue;
        };
        let mut segs = lhs.split(';');
        let raw_name = segs.next().unwrap_or_default().trim();
        let prop_name = raw_name
            .rsplit_once('.')
            .map_or(raw_name, |(_, name)| name)
            .to_ascii_uppercase();
        let params: Vec<&str> = segs.collect();

        if prop_name == "BEGIN" && rhs.trim().eq_ignore_ascii_case("VCARD") {
            current = Some(ParsedVcard::default());
            continue;
        }
        if prop_name == "END" && rhs.trim().eq_ignore_ascii_case("VCARD") {
            if let Some(card) = current.take() {
                cards.push(card);
            }
            continue;
        }
        let Some(card) = current.as_mut() else {
            continue;
        };

        match prop_name.as_str() {
            "FN" => {
                let v = vcard_unescape(rhs).trim().to_string();
                if !v.is_empty() {
                    card.fn_name = Some(v);
                }
            }
            "N" => {
                let parts: Vec<String> = rhs
                    .split(';')
                    .map(|p| vcard_unescape(p).trim().to_string())
                    .collect();
                let family = parts.first().map(String::as_str).unwrap_or("");
                let given = parts.get(1).map(String::as_str).unwrap_or("");
                let combined = match (given.is_empty(), family.is_empty()) {
                    (false, false) => format!("{given} {family}"),
                    (false, true) => given.to_string(),
                    (true, false) => family.to_string(),
                    (true, true) => String::new(),
                };
                if !combined.is_empty() {
                    card.structured_name = Some(combined);
                }
            }
            "NICKNAME" => {
                if let Some(first) = split_vcard_escaped_commas(rhs).into_iter().next() {
                    card.nickname = Some(first);
                }
            }
            "EMAIL" => {
                let raw_email = vcard_unescape(rhs);
                let trimmed = raw_email
                    .trim()
                    .strip_prefix("mailto:")
                    .or_else(|| raw_email.trim().strip_prefix("MAILTO:"))
                    .unwrap_or(raw_email.trim());
                if let Ok(norm) = normalize_external_email(trimmed)
                    && !card.emails.contains(&norm)
                {
                    card.emails.push(norm);
                }
            }
            "CATEGORIES" => {
                for g in split_vcard_escaped_commas(rhs) {
                    if !card.groups.contains(&g) {
                        card.groups.push(g);
                    }
                }
            }
            "NOTE" => {
                let v = vcard_unescape(rhs).trim().to_string();
                if !v.is_empty() {
                    match card.notes.as_mut() {
                        Some(existing) => {
                            existing.push('\n');
                            existing.push_str(&v);
                        }
                        None => card.notes = Some(v),
                    }
                }
            }
            "TEL" => {
                let v = vcard_unescape(rhs).trim().to_string();
                if !v.is_empty() {
                    let label =
                        vcard_param_value(&params, "TYPE").unwrap_or_else(|| "Phone".into());
                    card.fields.push(ContactField {
                        label,
                        kind: "phone".into(),
                        value: v,
                    });
                }
            }
            "URL" => {
                let v = vcard_unescape(rhs).trim().to_string();
                if !v.is_empty() {
                    let label = vcard_param_value(&params, "TYPE").unwrap_or_else(|| "URL".into());
                    card.fields.push(ContactField {
                        label,
                        kind: "url".into(),
                        value: v,
                    });
                }
            }
            "ORG" => {
                let v = vcard_unescape(rhs)
                    .split(';')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" / ");
                if !v.is_empty() {
                    card.fields.push(ContactField {
                        label: "Organization".into(),
                        kind: "org".into(),
                        value: v,
                    });
                }
            }
            "X-DMSG-ACCOUNT" => {
                let v = vcard_unescape(rhs).trim().to_string();
                if v.parse::<AccountId>().is_ok() {
                    card.dmsg_account = Some(v);
                }
            }
            "X-DMSG-HANDLE" => {
                let raw = vcard_unescape(rhs);
                let trimmed = raw.trim().trim_start_matches('@');
                if !trimmed.is_empty() && normalize_handle(trimmed).is_ok() {
                    card.dmsg_handle = Some(trimmed.to_string());
                }
            }
            "X-DMSG-FIELD" => {
                let v = vcard_unescape(rhs).trim().to_string();
                if !v.is_empty() {
                    let label =
                        vcard_param_value(&params, "LABEL").unwrap_or_else(|| "Field".into());
                    let kind = vcard_param_value(&params, "KIND").unwrap_or_else(|| "text".into());
                    card.fields.push(ContactField {
                        label,
                        kind,
                        value: v,
                    });
                }
            }
            _ => {}
        }
    }
    cards
}

impl Client {
    /// Export all active (non-deleted) encrypted contacts as an RFC 6350 vCard 4.0 (`.vcf`) bundle.
    ///
    /// Preserves dMsg anchors (`X-DMSG-ACCOUNT`, `X-DMSG-HANDLE`), external emails,
    /// private nicknames, groups (`CATEGORIES`), notes, and typed custom fields.
    ///
    /// # Errors
    /// Returns an error if the workspace is locked or contact storage cannot be read.
    pub fn export_contacts_vcard(&self) -> Result<String> {
        let entries = self.contacts_list(false)?;
        let mut out = String::new();
        for entry in entries {
            let r = &entry.record;
            out.push_str("BEGIN:VCARD\r\n");
            out.push_str("VERSION:4.0\r\n");
            let fn_val = r
                .display_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| r.effective_name());
            push_vcard_folded_line(&mut out, &format!("FN:{}", vcard_escape(&fn_val)));
            if !r.nickname.trim().is_empty() {
                push_vcard_folded_line(
                    &mut out,
                    &format!("NICKNAME:{}", vcard_escape(r.nickname.trim())),
                );
            }
            for email in &r.external_emails {
                push_vcard_folded_line(
                    &mut out,
                    &format!("EMAIL;TYPE=internet:{}", vcard_escape(&email.address)),
                );
            }
            if !r.groups.is_empty() {
                let joined = r
                    .groups
                    .iter()
                    .map(|g| vcard_escape(g))
                    .collect::<Vec<_>>()
                    .join(",");
                push_vcard_folded_line(&mut out, &format!("CATEGORIES:{joined}"));
            }
            if let Some(notes) = r.notes.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                push_vcard_folded_line(&mut out, &format!("NOTE:{}", vcard_escape(notes)));
            }
            if let Some(dmsg) = r.dmsg.as_ref() {
                push_vcard_folded_line(&mut out, &format!("X-DMSG-ACCOUNT:{}", dmsg.account_id));
                if let Some(handle) = dmsg.visible_handle() {
                    push_vcard_folded_line(&mut out, &format!("X-DMSG-HANDLE:{handle}"));
                }
            }
            for f in &r.fields {
                let line = match f.kind.as_str() {
                    "phone" => format!("TEL:{}", vcard_escape(&f.value)),
                    "url" => format!("URL:{}", vcard_escape(&f.value)),
                    "org" => format!("ORG:{}", vcard_escape(&f.value)),
                    _ => format!(
                        "X-DMSG-FIELD;LABEL=\"{}\";KIND=\"{}\":{}",
                        vcard_escape(&f.label).replace('"', ""),
                        vcard_escape(&f.kind).replace('"', ""),
                        vcard_escape(&f.value)
                    ),
                };
                push_vcard_folded_line(&mut out, &line);
            }
            out.push_str("END:VCARD\r\n");
        }
        Ok(out)
    }

    /// Parse and import contacts from a vCard 3.0 or 4.0 (`.vcf`) payload.
    ///
    /// Deduplicates and merges against existing active contacts by `X-DMSG-ACCOUNT` first,
    /// then by normalized external email address, preserving existing trust/block state and
    /// enforcing [`MAX_CONTACTS`].
    ///
    /// # Errors
    /// Returns `Error::InvalidInput` if the payload exceeds [`MAX_VCARD_IMPORT_BYTES`], or
    /// storage errors if the workspace is locked.
    pub fn import_contacts_vcard(&mut self, vcf: &str) -> Result<VcardImportResult> {
        ensure_valid(vcf.len() <= MAX_VCARD_IMPORT_BYTES, "vcard size")?;
        let now = crate::now_ms();
        let cards = parse_vcards(vcf);
        let mut result = VcardImportResult {
            total_cards: cards.len(),
            ..Default::default()
        };
        // One contact list and one projection job for the whole file, not one per card.
        let mut active = self.contacts_list(false)?;
        let mut ops = ProjectionOps::default();
        let mut written = false;

        self.workspace.store.atomic(|_| {
            for card in cards {
                let fn_name = card.fn_name.or(card.structured_name);
                let nickname = card.nickname.unwrap_or_default();
                if card.dmsg_account.is_none()
                    && card.emails.is_empty()
                    && nickname.is_empty()
                    && fn_name.is_none()
                {
                    result.skipped += 1;
                    continue;
                }

                let existing_idx = active.iter().position(|e| {
                    if let Some(ref acct) = card.dmsg_account
                        && e.record
                            .dmsg
                            .as_ref()
                            .is_some_and(|d| d.account_id == *acct)
                    {
                        return true;
                    }
                    !card.emails.is_empty()
                        && e.record
                            .external_emails
                            .iter()
                            .any(|ex| card.emails.contains(&ex.address))
                });

                if let Some(idx) = existing_idx {
                    let existing = active[idx].clone();
                    let mut rec = existing.record.clone();
                    if rec.nickname.trim().is_empty() && !nickname.is_empty() {
                        rec.nickname = nickname;
                    }
                    if rec.display_name.is_none() {
                        rec.display_name = fn_name;
                    }
                    for g in card.groups {
                        if rec.groups.len() < MAX_CONTACT_GROUPS && !rec.groups.contains(&g) {
                            rec.groups.push(g);
                        }
                    }
                    if rec.notes.is_none() {
                        rec.notes = card.notes.map(truncate_notes);
                    }
                    if rec.dmsg.is_none()
                        && let Some(acct) = card.dmsg_account
                    {
                        rec.dmsg = Some(DmsgContactLink {
                            account_id: acct,
                            pinned_handle: card.dmsg_handle,
                            display_handle: None,
                            known_reset_generation: None,
                            inbox_allow: true,
                            verified_at: None,
                        });
                    }
                    for addr in card.emails {
                        if rec.external_emails.len() < MAX_EXTERNAL_EMAILS
                            && !rec.external_emails.iter().any(|e| e.address == addr)
                        {
                            rec.external_emails.push(ExternalEmailEntry {
                                address: addr,
                                trust_screener: false,
                                auto_load_images: false,
                                pgp: None,
                            });
                        }
                    }
                    for f in card.fields {
                        if rec.fields.len() < MAX_CONTACT_FIELDS
                            && !rec
                                .fields
                                .iter()
                                .any(|x| x.kind == f.kind && x.value == f.value)
                        {
                            rec.fields.push(f);
                        }
                    }
                    let input = ContactInput {
                        nickname: rec.nickname,
                        display_name: rec.display_name,
                        groups: rec.groups,
                        notes: rec.notes,
                        dmsg: rec.dmsg,
                        external_emails: rec.external_emails,
                        fields: rec.fields,
                        blocked: rec.blocked,
                    };
                    match self.store_contact(
                        Some(&existing),
                        Some(&existing.revision),
                        input,
                        &active,
                        now,
                    ) {
                        Ok((updated, change)) => {
                            active[idx] = updated;
                            ops.extend(change);
                            written = true;
                            result.updated += 1;
                        }
                        Err(Error::InvalidInput(_)) => result.skipped += 1,
                        Err(error) => return Err(error),
                    }
                } else {
                    if active.len() >= MAX_CONTACTS {
                        result.skipped += 1;
                        continue;
                    }
                    let mut groups = card.groups;
                    groups.truncate(MAX_CONTACT_GROUPS);
                    let notes = card.notes.map(truncate_notes);
                    let external_emails = card
                        .emails
                        .into_iter()
                        .take(MAX_EXTERNAL_EMAILS)
                        .map(|address| ExternalEmailEntry {
                            address,
                            trust_screener: false,
                            auto_load_images: false,
                            pgp: None,
                        })
                        .collect();
                    let mut fields = card.fields;
                    fields.truncate(MAX_CONTACT_FIELDS);
                    let input = ContactInput {
                        nickname: if nickname.is_empty() {
                            fn_name.clone().unwrap_or_default()
                        } else {
                            nickname
                        },
                        display_name: fn_name,
                        groups,
                        notes,
                        dmsg: card.dmsg_account.map(|account_id| DmsgContactLink {
                            account_id,
                            pinned_handle: card.dmsg_handle,
                            display_handle: None,
                            known_reset_generation: None,
                            inbox_allow: true,
                            verified_at: None,
                        }),
                        external_emails,
                        fields,
                        blocked: false,
                    };
                    match self.store_contact(None, None, input, &active, now) {
                        Ok((created, change)) => {
                            active.push(created);
                            ops.extend(change);
                            written = true;
                            result.imported += 1;
                        }
                        Err(Error::InvalidInput(_)) => result.skipped += 1,
                        Err(error) => return Err(error),
                    }
                }
            }
            if written {
                self.enqueue_reconcile_projection_job(now, &ops)?;
                self.search_cache.invalidate_contacts();
            }
            Ok(result)
        })
    }
}

/// Read fresh identity evidence for the exact contact the person is reviewing.
///
/// # Errors
/// Returns a lookup failure or a version conflict if the contact changes during the reads.
pub async fn review_contact_identity<H: Hold>(
    h: &H,
    id: &str,
    revision: &str,
) -> Result<ContactSafetyReport> {
    let bound = Unlocked::new(h).await?;
    let link = bound
        .with(|c| {
            let entry = c.contact_get(id)?;
            ensure(
                !entry.deleted && entry.revision == revision,
                Error::VersionConflict,
            )?;
            entry
                .record
                .dmsg
                .ok_or_else(|| dmsg_types::invalid("dmsg contact"))
        })
        .await?;
    let account = link
        .account_id
        .parse::<AccountId>()
        .map_err(|_| Error::IntegrityFailed)?;
    let owner = if let Some(handle) = link.pinned_handle {
        Some(
            crate::handle::resolve(&bound, &handle)
                .await?
                .ok_or(Error::NotFound)?
                .owner_account
                .to_string(),
        )
    } else {
        None
    };
    // A transferred handle points to a different identity. Review that transfer first,
    // then establish the new account's reset baseline in a separate review.
    let reset = if owner
        .as_ref()
        .is_some_and(|owner| owner != &link.account_id)
    {
        None
    } else {
        let [(id, security)] = crate::client::read_peers_security(&bound, &[account])
            .await?
            .try_into()
            .map_err(|_| Error::IntegrityFailed)?;
        ensure(id == account, Error::IntegrityFailed)?;
        security.pq.and_then(|pq| pq.content_root_reset_generation)
    };
    bound
        .with(|c| {
            ensure(
                c.contact_get(id)?.revision == revision,
                Error::VersionConflict,
            )?;
            let report = c.check_contact_safety(&link.account_id, owner.as_deref(), reset)?;
            ensure(
                report.contact_id.as_deref() == Some(id),
                Error::VersionConflict,
            )?;
            Ok(report)
        })
        .await
}

/// Drain local LDK-sealed `contact-projection-job:*` entries to `InboxDO`,
/// then perform monotonic cross-device reconciliation against remote `applied_contact_updated_at`.
///
/// Strictly follows `Hold` rules: never holds the client lock across `.await`.
///
/// # Errors
/// Returns network, auth, or storage errors; any unsent job stays persisted on disk for retry.
pub async fn sync_contact_projections<H: Hold>(h: &H) -> Result<ContactProjectionState> {
    let bound = Unlocked::new(h).await?;
    let turn = bound.with(|c| Ok(c.projection_sync.clone())).await?;
    let _turn = turn.lock().await;
    let retry = bound
        .with(|c| {
            c.workspace
                .private::<(String, u64)>(c.keys()?, PROJECTION_RETRY)
        })
        .await?;
    if let Some((code, until)) = retry
        && code == "SYNC_BUSY"
    {
        let delay = until.saturating_sub(crate::now_ms());
        if delay > 0 {
            return Err(Error::Unavailable(format!("busy: {delay}")));
        }
    }
    let result = reconcile_jobs(&bound).await;
    bound
        .with(|c| {
            if let Err(error) = &result {
                let code = crate::error_code(error);
                let delay = match Retry::of(error) {
                    Retry::Cooldown(wait) => wait,
                    // Another device's rules won. Merging them again is cheap.
                    _ if *error == Error::VersionConflict => 15_000,
                    retry if retry.automatic() => 15_000,
                    _ => 300_000,
                };
                c.workspace.put_private(
                    c.keys()?,
                    PROJECTION_RETRY,
                    &(code, crate::now_ms().saturating_add(delay.max(1_000))),
                )
            } else {
                c.workspace.delete_private(PROJECTION_RETRY)
            }
        })
        .await?;
    result
}

async fn reconcile_jobs<H: Hold>(bound: &Unlocked<'_, H>) -> Result<ContactProjectionState> {
    let account = bound.with(|c| Ok(c.account()?.id.to_string())).await?;
    let path = format!("/v1/inboxes/{account}/projection");
    let mut remote: ContactProjectionState =
        serde_json::from_value(bound.get(&path).await?).map_err(|_| Error::IntegrityFailed)?;
    let pending = bound
        .with(|c| {
            let jobs = c.pending_contact_projection_jobs()?;
            let Some(mut job) = jobs.last().cloned() else {
                return Ok(None);
            };
            if jobs.len() == 1
                && (remote.last_op_id.as_ref() == Some(&job.op_id) || job.satisfied_by(&remote))
            {
                return Ok(Some(job));
            }
            let local = c.cached_contact_projection()?;
            let ops = ProjectionOps::pending(&jobs, &c.contact_projection_over(&local)?)?;
            let mut merged = remote.clone();
            merged.standalone_blocked_accounts = local.standalone_blocked_accounts;
            merged.standalone_blocked_external = local.standalone_blocked_external;
            ops.apply_removals(&mut merged);
            let desired = c.contact_projection_over(&merged)?.reconcile();
            let previous = job.payload["contact_updated_at"]
                .as_u64()
                .ok_or(Error::IntegrityFailed)?;
            let mut payload =
                json!({"op_id":job.op_id,"contact_updated_at":previous,"reconcile":desired});
            ops.write(&mut payload);
            if jobs.len() > 1
                || previous <= remote.applied_contact_updated_at
                || payload != job.payload
            {
                let at = previous.max(
                    remote
                        .applied_contact_updated_at
                        .checked_add(1)
                        .ok_or(Error::VersionConflict)?,
                );
                job.op_id = hex::encode(random_id());
                payload["op_id"] = json!(job.op_id);
                payload["contact_updated_at"] = json!(at);
                job.payload = payload;
                // Persist the exact combined request and retire only the jobs it
                // covers. A concurrent edit during POST stays in the local queue.
                c.workspace.store.atomic(|_| {
                    c.workspace.put_private(
                        c.keys()?,
                        &format!("{PROJECTION_JOB_PREFIX}{}", job.op_id),
                        &job,
                    )?;
                    for previous in jobs {
                        c.workspace.delete_private(&format!(
                            "{PROJECTION_JOB_PREFIX}{}",
                            previous.op_id
                        ))?;
                    }
                    Ok(())
                })?;
            }
            Ok(Some(job))
        })
        .await?;
    if let Some(job) = pending {
        if remote.last_op_id.as_ref() != Some(&job.op_id) && !job.satisfied_by(&remote) {
            let req_id = crate::upload::hex_id(&job.op_id)?;
            let response = match bound
                .post(&path, PROJECTION_ACTION, &job.payload, &req_id)
                .await
            {
                Ok(response) => response,
                // A lost reply followed by another device's edit: the relay has
                // already committed this job's unique request ID under its original signature.
                Err(Error::IdempotencyConflict) => bound.get(&path).await?,
                Err(error) => return Err(error),
            };
            remote = serde_json::from_value(response).map_err(|_| Error::IntegrityFailed)?;
        }
        // A newer device can win without the relay returning a transport error.
        // Never discard an unconfirmed rule or mistake receipt of a snapshot for an ACK.
        if remote.last_op_id.as_ref() != Some(&job.op_id) && !job.satisfied_by(&remote) {
            return Err(Error::VersionConflict);
        }
        bound
            .with(|c| {
                c.workspace
                    .delete_private(&format!("{PROJECTION_JOB_PREFIX}{}", job.op_id))
            })
            .await?;
    }

    // Apply the fresh snapshot first: the reconcile below must keep the rules it holds.
    let (merged, maybe_reconcile) = bound
        .with(|c| {
            // A new edit may have been enqueued during a network wait.
            ensure(
                c.pending_contact_projection_jobs()?.is_empty(),
                Error::VersionConflict,
            )?;
            let applied = remote.applied_contact_updated_at;
            let merged = c.apply_remote_projection_snapshot(remote)?;
            let desired = c.desired_contact_projection()?;
            if desired.max_updated_at > applied {
                let op_id = hex::encode(random_id());
                let payload = json!({
                    "op_id": op_id,
                    "contact_updated_at": desired.max_updated_at,
                    "reconcile": desired.reconcile(),
                });
                Ok((merged, Some((op_id, payload))))
            } else {
                Ok((merged, None))
            }
        })
        .await?;

    let Some((op_id, payload)) = maybe_reconcile else {
        return Ok(merged);
    };
    let req_bytes: [u8; 32] = hex::decode(&op_id)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or(Error::IntegrityFailed)?;
    let resp = bound
        .post(&path, PROJECTION_ACTION, &payload, &Hash::new(req_bytes))
        .await?;
    let remote: ContactProjectionState =
        serde_json::from_value(resp).map_err(|_| Error::IntegrityFailed)?;
    ensure(
        remote.last_op_id.as_deref() == Some(&op_id)
            || ContactProjectionJob {
                op_id,
                contact_updated_at: payload["contact_updated_at"].as_u64().unwrap_or_default(),
                payload,
                created_at: 0,
            }
            .satisfied_by(&remote),
        Error::VersionConflict,
    )?;
    bound
        .with(|c| {
            ensure(
                c.pending_contact_projection_jobs()?.is_empty(),
                Error::VersionConflict,
            )?;
            c.apply_remote_projection_snapshot(remote)
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn sample_account(n: u8) -> String {
        format!("040g2081040g20{:02}040g", n % 100)
            .parse::<AccountId>()
            .unwrap()
            .to_string()
    }

    #[test]
    fn contact_crud_private_nickname_and_search_cache() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let alice_id = sample_account(0x11);
        let bob_id = sample_account(0x22);

        let created = c
            .contact_upsert(
                None,
                None,
                ContactInput {
                    nickname: "财务张总".into(),
                    display_name: Some("Alice Zhang".into()),
                    groups: vec!["核心团队".into(), "财务".into()],
                    notes: Some("季度对账对接人".into()),
                    dmsg: Some(DmsgContactLink {
                        account_id: alice_id.clone(),
                        pinned_handle: Some("alice".into()),
                        display_handle: None,
                        known_reset_generation: Some(2),
                        inbox_allow: true,
                        verified_at: None,
                    }),
                    external_emails: vec![ExternalEmailEntry {
                        address: "Alice@Company.COM".into(),
                        trust_screener: true,
                        auto_load_images: false,
                        pgp: None,
                    }],
                    fields: vec![ContactField {
                        label: "公司".into(),
                        kind: "org".into(),
                        value: "LDC Labs".into(),
                    }],
                    blocked: false,
                },
            )
            .unwrap();

        assert_eq!(
            created.record.external_emails[0].address,
            "alice@company.com"
        );
        // Private nickname overrides any public fallback.
        assert_eq!(
            c.resolve_display_name(&alice_id, Some("Spoofed Public Name")),
            Some("财务张总".into())
        );
        assert_eq!(
            c.resolve_display_name(&bob_id, Some("Public Bob")),
            Some("Public Bob".into())
        );

        // Search via SearchCache supports Chinese pinyin, T2S folding, email, and groups.
        let pinyin_hits = c.search_contacts("caiwu", ContactFilter::All, 20).unwrap();
        assert_eq!(pinyin_hits.len(), 1);
        assert_eq!(pinyin_hits[0].entry.id, created.id);
        assert!(!pinyin_hits[0].name_spans.is_empty());

        let email_hits = c
            .search_contacts("company.com", ContactFilter::External, 20)
            .unwrap();
        assert_eq!(email_hits.len(), 1);

        let group_hits = c
            .search_contacts("", ContactFilter::Group("核心团队".into()), 20)
            .unwrap();
        assert_eq!(group_hits.len(), 1);

        // Duplicate active contact for same AccountId is rejected.
        assert!(
            c.contact_upsert(
                None,
                None,
                ContactInput {
                    nickname: "Duplicate".into(),
                    dmsg: Some(DmsgContactLink {
                        account_id: alice_id.clone(),
                        pinned_handle: None,
                        display_handle: None,
                        known_reset_generation: None,
                        inbox_allow: true,
                        verified_at: None,
                    }),
                    ..Default::default()
                },
            )
            .is_err()
        );

        // Tombstone delete removes from active list & search cache.
        let deleted = c
            .contact_delete(&created.id, Some(&created.revision))
            .unwrap();
        assert!(deleted.deleted);
        assert!(c.contacts_list(false).unwrap().is_empty());
        assert!(
            c.search_contacts("caiwu", ContactFilter::All, 20)
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn identity_review_requires_the_displayed_revision_and_a_linked_account() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let entry = c
            .contact_upsert(
                None,
                None,
                ContactInput {
                    nickname: "Studio".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(matches!(
            review_contact_identity(&c.hold(), &entry.id, "stale").await,
            Err(Error::VersionConflict)
        ));
        assert!(matches!(
            review_contact_identity(&c.hold(), &entry.id, &entry.revision).await,
            Err(Error::InvalidInput(_))
        ));
    }

    #[test]
    fn pinned_handle_transfer_and_root_reset_trigger_hard_warnings() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let alice_id = sample_account(0x31);
        let attacker_id = sample_account(0x32);

        let entry = c
            .contact_upsert(
                None,
                None,
                ContactInput {
                    nickname: "Alice".into(),
                    dmsg: Some(DmsgContactLink {
                        account_id: alice_id.clone(),
                        pinned_handle: Some("alice".into()),
                        display_handle: None,
                        known_reset_generation: Some(1),
                        inbox_allow: true,
                        verified_at: None,
                    }),
                    ..Default::default()
                },
            )
            .unwrap();

        // Matching handle owner + unchanged reset generation produces zero warnings.
        let ok_report = c
            .check_contact_safety(&alice_id, Some(&alice_id), Some(1))
            .unwrap();
        assert!(ok_report.warnings.is_empty());

        // Handle transferred to attacker AND peer reset content root -> both hard warnings raised!
        let warn_report = c
            .check_contact_safety(&alice_id, Some(&attacker_id), Some(2))
            .unwrap();
        assert_eq!(warn_report.warnings.len(), 2);
        assert!(matches!(
            &warn_report.warnings[0],
            ContactSafetyWarning::HandleTransferred {
                pinned_handle,
                expected_account_id,
                observed_account_id,
            } if pinned_handle == "alice" && expected_account_id == &alice_id && observed_account_id == &attacker_id
        ));
        assert!(matches!(
            &warn_report.warnings[1],
            ContactSafetyWarning::ContentRootReset {
                known_reset_generation: 1,
                observed_reset_generation: 2,
                ..
            }
        ));

        // Explicit confirmation updates the pin and clears the warning.
        c.contact_confirm_identity_change(&entry.id, Some(&attacker_id), Some("alice"), Some(2))
            .unwrap();
        let after = c
            .check_contact_safety(&attacker_id, Some(&attacker_id), Some(2))
            .unwrap();
        assert!(after.warnings.is_empty());
    }

    #[test]
    fn dual_write_projection_job_persists_on_offline_failure_and_unifies_safety_blocks() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let spammer_id = sample_account(0x44);

        let entry = c
            .contact_upsert(
                None,
                None,
                ContactInput {
                    nickname: "Spammer".into(),
                    dmsg: Some(DmsgContactLink {
                        account_id: spammer_id.clone(),
                        pinned_handle: None,
                        display_handle: None,
                        known_reset_generation: None,
                        inbox_allow: false,
                        verified_at: None,
                    }),
                    external_emails: vec![ExternalEmailEntry {
                        address: "spam@evil.test".into(),
                        trust_screener: false,
                        auto_load_images: false,
                        pgp: None,
                    }],
                    blocked: true,
                    ..Default::default()
                },
            )
            .unwrap();

        // Immediately reflected in safety.rs unified blocklist even while offline!
        assert!(c.blocked_accounts().unwrap().contains(&spammer_id));

        // LDK-sealed projection job is persisted on disk waiting for cloud reconciliation.
        let jobs = c.pending_contact_projection_jobs().unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(
            jobs[0].payload["reconcile"]["unified_blocked_accounts"],
            json!([spammer_id])
        );
        assert_eq!(
            jobs[0].payload["reconcile"]["blocked_external"],
            json!(["spam@evil.test"])
        );

        // Unblocking queues an atomic unblock_all_sources job and removes local block.
        c.contact_set_blocked(&entry.id, false).unwrap();
        assert!(!c.blocked_accounts().unwrap().contains(&spammer_id));
        let jobs_after = c.pending_contact_projection_jobs().unwrap();
        assert_eq!(jobs_after.len(), 2);
        assert_eq!(
            jobs_after[1].payload["block_accounts"]["unblock_all_sources"],
            json!([spammer_id])
        );

        // Remote snapshot with another source (e.g. mobile_safety) re-applies block locally.
        let mut sources = BTreeMap::new();
        sources.insert(
            spammer_id.clone(),
            BlockSources {
                legacy_policy: false,
                unified_contact: false,
                mobile_safety: true,
            },
        );
        c.apply_remote_projection_snapshot(ContactProjectionState {
            applied_contact_updated_at: 999_999,
            last_op_id: None,
            allow_accounts: Vec::new(),
            blocked_accounts: sources,
            effective_blocked_accounts: vec![spammer_id.clone()],
            blocked_external: Vec::new(),
            allowed_external: Vec::new(),
            standalone_blocked_external: BTreeSet::new(),
            standalone_blocked_accounts: BTreeSet::new(),
        })
        .unwrap();
        assert!(c.blocked_accounts().unwrap().contains(&spammer_id));
    }

    #[test]
    fn projection_snapshot_keeps_remote_rules_and_drops_only_owned_ones() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let screened = sample_account(0x33);
        let allowed = sample_account(0x66);
        let flagged = sample_account(0x77);
        let moved_to = sample_account(0x22);

        // Screener decisions and a mobile safety block exist only on the server.
        let mut sources = BTreeMap::new();
        sources.insert(
            screened.clone(),
            BlockSources {
                legacy_policy: false,
                unified_contact: true,
                mobile_safety: false,
            },
        );
        sources.insert(
            flagged.clone(),
            BlockSources {
                legacy_policy: false,
                unified_contact: false,
                mobile_safety: true,
            },
        );
        c.apply_remote_projection_snapshot(ContactProjectionState {
            applied_contact_updated_at: 1,
            last_op_id: None,
            allow_accounts: vec![allowed.clone()],
            blocked_accounts: sources,
            effective_blocked_accounts: vec![screened.clone(), flagged.clone()],
            blocked_external: vec!["junk@spam.test".into()],
            allowed_external: vec!["friend@ok.test".into()],
            standalone_blocked_external: BTreeSet::new(),
            standalone_blocked_accounts: BTreeSet::new(),
        })
        .unwrap();
        assert!(c.blocked_accounts().unwrap().contains(&flagged));

        let link = |account_id: &str| DmsgContactLink {
            account_id: account_id.to_string(),
            pinned_handle: None,
            display_handle: None,
            known_reset_generation: None,
            inbox_allow: true,
            verified_at: Some(1_700_000_000_000),
        };
        let input = |nickname: &str, account_id: &str| ContactInput {
            nickname: nickname.into(),
            dmsg: Some(link(account_id)),
            ..Default::default()
        };
        let entry = c
            .contact_upsert(None, None, input("Carol", &flagged))
            .unwrap();
        // An edit that keeps the contact unblocked leaves the other source's block alone.
        let entry = c
            .contact_upsert(
                Some(&entry.id),
                Some(&entry.revision),
                input("Carol W", &flagged),
            )
            .unwrap();
        assert!(c.blocked_accounts().unwrap().contains(&flagged));
        assert!(entry.record.dmsg.as_ref().unwrap().verified_at.is_some());

        // Moving the contact to another account drops the old verification and rules.
        let moved = c
            .contact_upsert(
                Some(&entry.id),
                Some(&entry.revision),
                input("Carol W", &moved_to),
            )
            .unwrap();
        assert_eq!(moved.record.dmsg.as_ref().unwrap().verified_at, None);
        assert!(c.blocked_accounts().unwrap().contains(&flagged));

        let jobs = c.pending_contact_projection_jobs().unwrap();
        let job = jobs
            .iter()
            .find(|job| job.payload["allow_accounts"]["remove"].is_array())
            .expect("the move queues explicit removals");
        assert_eq!(job.payload["allow_accounts"]["remove"], json!([flagged]));
        let removed_only = ContactProjectionState {
            applied_contact_updated_at: job.contact_updated_at + 1,
            ..Default::default()
        };
        assert!(!job.satisfied_by(&removed_only));
        assert_eq!(
            job.payload["block_accounts"]["clear_unified"],
            json!([flagged])
        );
        let reconcile = &job.payload["reconcile"];
        assert_eq!(reconcile["unified_blocked_accounts"], json!([screened]));
        let allow = reconcile["allow_accounts"].as_array().unwrap();
        assert!(allow.contains(&json!(allowed)) && allow.contains(&json!(moved_to)));
        assert!(!allow.contains(&json!(flagged)));
        assert_eq!(reconcile["blocked_external"], json!(["junk@spam.test"]));
        assert_eq!(reconcile["allowed_external"], json!(["friend@ok.test"]));
    }

    #[test]
    fn a_conflicting_contact_edit_cannot_unblock_the_current_contact() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let account = sample_account(17);
        let input = ContactInput {
            nickname: "Example".into(),
            dmsg: Some(DmsgContactLink {
                account_id: account.clone(),
                pinned_handle: None,
                display_handle: None,
                known_reset_generation: None,
                inbox_allow: false,
                verified_at: None,
            }),
            ..Default::default()
        };
        let first = c.contact_upsert(None, None, input.clone()).unwrap();
        c.contact_set_blocked(&first.id, true).unwrap();
        let jobs = c.pending_contact_projection_jobs().unwrap().len();
        let stale = c
            .contact_upsert(Some(&first.id), Some(&first.revision), input)
            .unwrap();
        assert!(stale.conflict);
        assert!(
            c.check_contact_safety(&account, None, Some(2))
                .unwrap()
                .blocked
        );
        assert_eq!(c.pending_contact_projection_jobs().unwrap().len(), jobs);
    }

    #[test]
    fn a_later_contact_removal_keeps_an_earlier_unblock_of_every_source() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let account = "dbckt3mu97gecq800000".to_string();
        let sources = BlockSources {
            legacy_policy: false,
            unified_contact: true,
            mobile_safety: true,
        };
        c.apply_remote_projection_snapshot(ContactProjectionState {
            blocked_accounts: BTreeMap::from([(account.clone(), sources)]),
            effective_blocked_accounts: vec![account.clone()],
            ..Default::default()
        })
        .unwrap();
        let input = ContactInput {
            nickname: "Dana".into(),
            dmsg: Some(DmsgContactLink {
                account_id: account.clone(),
                pinned_handle: None,
                display_handle: None,
                known_reset_generation: None,
                inbox_allow: true,
                verified_at: None,
            }),
            blocked: true,
            ..Default::default()
        };
        let entry = c.contact_upsert(None, None, input).unwrap();
        // Unblocking clears every source. Deleting the contact offline afterwards must not
        // narrow the merged request to the contact's own source.
        let entry = c.contact_set_blocked(&entry.id, false).unwrap();
        c.contact_delete(&entry.id, Some(&entry.revision)).unwrap();
        let jobs = c.pending_contact_projection_jobs().unwrap();
        let ops = ProjectionOps::pending(&jobs, &c.desired_contact_projection().unwrap()).unwrap();
        assert_eq!(ops.unblock_all, vec![account]);
        assert!(ops.clear_unified.is_empty() && ops.block.is_empty());
    }

    #[tokio::test]
    async fn stale_projection_reply_does_not_clear_a_pending_block() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let before = c.local_change().unwrap();
        c.contact_block_external("one.test", true).unwrap();
        assert_ne!(before, c.local_change().unwrap());
        let job = c.pending_contact_projection_jobs().unwrap().remove(0);
        let path = format!("/v1/inboxes/{}/projection", c.account().unwrap().id);
        let newer = json!({"ok":true,"data":{"blocked_external":["other.test"],"applied_contact_updated_at":job.contact_updated_at+1}});
        let server = crate::testing::scripted_relay(
            &mut c,
            vec![
                ("GET", path.clone(), Some(newer.clone())),
                ("POST", path, Some(newer)),
            ],
        )
        .await;
        assert!(matches!(
            sync_contact_projections(&c.hold()).await,
            Err(Error::VersionConflict)
        ));
        let rebased = c.pending_contact_projection_jobs().unwrap().remove(0);
        assert_ne!(rebased.op_id, job.op_id);
        assert_eq!(
            rebased.payload["contact_updated_at"],
            job.contact_updated_at + 2
        );
        assert!(!c.contact_projection_due(crate::now_ms()).unwrap());
        assert!(c.contact_projection_due(u64::MAX).unwrap());
        assert_eq!(
            c.contact_projection_status().unwrap()["last_error"],
            "VERSION_CONFLICT"
        );
        server.await.unwrap();
        let path = format!("/v1/inboxes/{}/projection", c.account().unwrap().id);
        let server = crate::testing::scripted_relay(&mut c, vec![
            ("GET", path.clone(), Some(json!({"ok":true,"data":{"blocked_external":["other.test"],"applied_contact_updated_at":job.contact_updated_at+1}}))),
            ("POST", path, Some(json!({"ok":true,"data":{"blocked_external":["one.test","other.test"],"last_op_id":rebased.op_id,"applied_contact_updated_at":job.contact_updated_at+2}})))
        ]).await;
        sync_contact_projections(&c.hold()).await.unwrap();
        server.await.unwrap();
        assert!(c.pending_contact_projection_jobs().unwrap().is_empty());
        assert!(!c.contact_projection_due(u64::MAX).unwrap());
    }

    #[tokio::test]
    async fn reversed_offline_rules_commit_only_the_final_intent_and_keep_other_devices_rules() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        for (name, value) in [
            ("one.test", true),
            ("two.test", false),
            ("one.test", false),
            ("two.test", true),
        ] {
            c.contact_block_external(name, value).unwrap();
        }
        let me = c.account().unwrap().id;
        let path = format!("/v1/inboxes/{me}/projection");
        let at = c
            .pending_contact_projection_jobs()
            .unwrap()
            .last()
            .unwrap()
            .contact_updated_at
            + 10;
        let old = json!({"ok":true,"data":{"blocked_external":["one.test","other.test"],"applied_contact_updated_at":at}});
        let relay = crate::testing::scripted_relay(
            &mut c,
            vec![
                ("GET", path.clone(), Some(old.clone())),
                ("POST", path.clone(), Some(old)),
            ],
        )
        .await;
        assert!(matches!(
            sync_contact_projections(&c.hold()).await,
            Err(Error::VersionConflict)
        ));
        relay.await.unwrap();
        let jobs = c.pending_contact_projection_jobs().unwrap();
        assert_eq!(jobs.len(), 1);
        let request = &jobs[0].payload;
        assert_eq!(request["blocked_external"]["add"], json!(["two.test"]));
        assert_eq!(request["blocked_external"]["remove"], json!(["one.test"]));
        assert_eq!(
            request["reconcile"]["blocked_external"],
            json!(["other.test", "two.test"])
        );
        let relay = crate::testing::scripted_relay(&mut c, vec![
            ("GET",path,Some(json!({"ok":true,"data":{"blocked_external":["other.test","two.test"],"applied_contact_updated_at":at+2}})))
        ]).await;
        sync_contact_projections(&c.hold()).await.unwrap();
        relay.await.unwrap();
        assert!(c.pending_contact_projection_jobs().unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_offline_contact_job_keeps_unseen_server_rules() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        c.contact_block_external("one.test", true).unwrap();
        let job = c.pending_contact_projection_jobs().unwrap().remove(0);
        let me = c.account().unwrap().id;
        let path = format!("/v1/inboxes/{me}/projection");
        let server = crate::testing::scripted_relay(&mut c, vec![
            ("GET",path.clone(),Some(json!({"ok":true,"data":{"blocked_external":["other.test"]}}))),
            ("POST",path,Some(json!({"ok":true,"data":{"blocked_external":["one.test","other.test"],"last_op_id":job.op_id,"applied_contact_updated_at":job.contact_updated_at}})))
        ]).await;
        sync_contact_projections(&c.hold()).await.unwrap();
        assert!(c.pending_contact_projection_jobs().unwrap().is_empty());
        let sent = server.await.unwrap();
        let command: Value = decode(&sent[1], crate::codec::MAX_RECORD).unwrap();
        let sec = crate::testing::account_state(&c).security;
        let payload: Value = crate::cloud::verify_command(
            command["cose_sign1"].as_str().unwrap(),
            &sec.snapshot.issuer,
            &sec.devices,
            PROJECTION_ACTION,
        )
        .unwrap();
        assert_eq!(
            payload["reconcile"]["blocked_external"],
            json!(["one.test", "other.test"])
        );
    }

    #[test]
    fn vcard_import_cuts_multibyte_notes_and_queues_one_projection_job() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        c.contact_upsert(
            None,
            None,
            ContactInput {
                nickname: "Dana".into(),
                external_emails: vec![ExternalEmailEntry {
                    address: "dana@example.test".into(),
                    trust_screener: false,
                    auto_load_images: false,
                    pgp: None,
                }],
                ..Default::default()
            },
        )
        .unwrap();
        let before = c.pending_contact_projection_jobs().unwrap().len();

        // 4,096 bytes ends inside the 3-byte "注": the cut must fall back a character.
        let note = "注".repeat(2_000);
        let vcf = format!(
            "BEGIN:VCARD\r\nVERSION:4.0\r\nFN:Dana\r\nEMAIL:dana@example.test\r\nNOTE:{note}\r\nEND:VCARD\r\n\
             BEGIN:VCARD\r\nVERSION:4.0\r\nFN:Erin\r\nEMAIL:erin@example.test\r\nNOTE:{note}\r\nEND:VCARD\r\n"
        );
        let result = c.import_contacts_vcard(&vcf).unwrap();
        assert_eq!((result.updated, result.imported), (1, 1));
        for entry in c.contacts_list(false).unwrap() {
            let notes = entry.record.notes.unwrap();
            assert_eq!(notes.len(), 4_095);
            assert!(notes.chars().all(|ch| ch == '注'));
        }
        assert_eq!(
            c.pending_contact_projection_jobs().unwrap().len(),
            before + 1
        );
    }

    #[test]
    fn vcard_4_0_export_and_import_roundtrip_and_merge() {
        let dir1 = crate::testing::TempDir::new();
        let mut src = crate::testing::unlocked(&dir1.0, false, None);
        let alice_id = sample_account(0x55);

        src.contact_upsert(
            None,
            None,
            ContactInput {
                nickname: "张总, 财务".into(),
                display_name: Some("Alice Zhang".into()),
                groups: vec!["核心团队".into(), "Finance, Q4".into()],
                notes: Some("第一行\n第二行; 备注".into()),
                dmsg: Some(DmsgContactLink {
                    account_id: alice_id.clone(),
                    pinned_handle: Some("alice".into()),
                    display_handle: None,
                    known_reset_generation: None,
                    inbox_allow: true,
                    verified_at: None,
                }),
                external_emails: vec![ExternalEmailEntry {
                    address: "alice@example.org".into(),
                    trust_screener: true,
                    auto_load_images: false,
                    pgp: None,
                }],
                fields: vec![
                    ContactField {
                        label: "Work".into(),
                        kind: "phone".into(),
                        value: "+1-555-0100".into(),
                    },
                    ContactField {
                        label: "Company".into(),
                        kind: "org".into(),
                        value: "LDC Labs".into(),
                    },
                ],
                blocked: false,
            },
        )
        .unwrap();

        let vcf = src.export_contacts_vcard().unwrap();
        assert!(vcf.contains("BEGIN:VCARD\r\nVERSION:4.0\r\n"));
        assert!(vcf.contains(&format!("X-DMSG-ACCOUNT:{alice_id}")));
        assert!(vcf.contains("X-DMSG-HANDLE:alice"));

        // Import into a clean account, plus a third-party vCard 3.0 card with folded line.
        let dir2 = crate::testing::TempDir::new();
        let mut dst = crate::testing::unlocked(&dir2.0, false, None);
        let combined = format!(
            "{vcf}BEGIN:VCARD\r\nVERSION:3.0\r\nN:Doe;Bob;;;\r\nitem1.EMAIL;TYPE=WORK:bob@ext\r\n ernal.example\r\nCATEGORIES:Vendors\r\nEND:VCARD\r\nBEGIN:VCARD\r\nVERSION:4.0\r\nEND:VCARD\r\n"
        );
        let first = dst.import_contacts_vcard(&combined).unwrap();
        assert_eq!(first.total_cards, 3);
        assert_eq!(first.imported, 2);
        assert_eq!(first.updated, 0);
        assert_eq!(first.skipped, 1);

        let list = dst.contacts_list(false).unwrap();
        assert_eq!(list.len(), 2);
        let alice = list
            .iter()
            .find(|c| {
                c.record
                    .dmsg
                    .as_ref()
                    .is_some_and(|d| d.account_id == alice_id)
            })
            .unwrap();
        assert_eq!(alice.record.nickname, "张总, 财务");
        assert_eq!(alice.record.display_name.as_deref(), Some("Alice Zhang"));
        assert_eq!(alice.record.notes.as_deref(), Some("第一行\n第二行; 备注"));
        assert_eq!(alice.record.groups, vec!["Finance, Q4", "核心团队"]);
        assert_eq!(
            alice.record.dmsg.as_ref().unwrap().pinned_handle.as_deref(),
            Some("alice")
        );

        let bob = list
            .iter()
            .find(|c| {
                c.record
                    .external_emails
                    .iter()
                    .any(|e| e.address == "bob@external.example")
            })
            .unwrap();
        assert_eq!(bob.record.effective_name(), "Bob Doe");

        // Re-importing merges without duplicating contacts.
        let merge_vcf = "BEGIN:VCARD\r\nVERSION:4.0\r\nFN:Bob Doe\r\nEMAIL:bob@external.example\r\nEMAIL:bob2@external.example\r\nCATEGORIES:VIP\r\nEND:VCARD\r\n";
        let second = dst.import_contacts_vcard(merge_vcf).unwrap();
        assert_eq!(second.imported, 0);
        assert_eq!(second.updated, 1);
        let bob_after = dst
            .contacts_list(false)
            .unwrap()
            .into_iter()
            .find(|c| c.id == bob.id)
            .unwrap();
        assert_eq!(bob_after.record.external_emails.len(), 2);
        assert!(bob_after.record.groups.contains(&"VIP".to_string()));
    }

    #[test]
    fn contact_preserves_display_handle_casing_and_rejects_mismatch() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let account_id = sample_account(0x55);

        let saved = c
            .contact_upsert(
                None,
                None,
                ContactInput {
                    dmsg: Some(DmsgContactLink {
                        account_id: account_id.clone(),
                        pinned_handle: Some("@ICPandaDAO".into()),
                        display_handle: None,
                        known_reset_generation: None,
                        inbox_allow: true,
                        verified_at: None,
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        let link = saved.record.dmsg.as_ref().unwrap();
        assert_eq!(link.pinned_handle.as_deref(), Some("icpandadao"));
        assert_eq!(link.display_handle.as_deref(), Some("ICPandaDAO"));
        assert_eq!(link.visible_handle(), Some("ICPandaDAO"));
        assert_eq!(saved.record.effective_name(), "@ICPandaDAO");

        let wire = saved.record.encode_v1();
        let fields: serde_json::Value = decode(&wire, crate::content::MAX_OBJECT).unwrap();
        assert!(fields["dmsg"].get("display_handle").is_none());
        assert_eq!(fields["dmsg"]["pinned_handle"], "icpandadao");
        assert_eq!(ContactRecord::decode_v1(&wire).unwrap(), saved.record);
        // Also read the intermediate format written by clients that first added display_handle.
        assert_eq!(
            ContactRecord::decode_v1(&canonical(&saved.record)).unwrap(),
            saved.record
        );

        let hits = c
            .search_contacts("icpanda", ContactFilter::Dmsg, 10)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert!(!hits[0].name_spans.is_empty());

        let named = c
            .contact_upsert(
                Some(&saved.id),
                Some(&saved.revision),
                ContactInput {
                    nickname: "Treasury".into(),
                    dmsg: Some(DmsgContactLink {
                        account_id: account_id.clone(),
                        pinned_handle: Some("icpandadao".into()),
                        display_handle: Some("ICPandaDAO".into()),
                        known_reset_generation: None,
                        inbox_allow: true,
                        verified_at: None,
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        let handle_hits = c
            .search_contacts("icpanda", ContactFilter::Dmsg, 10)
            .unwrap();
        assert_eq!(handle_hits.len(), 1);
        assert_eq!(handle_hits[0].match_field.as_deref(), Some("handle"));
        assert_eq!(handle_hits[0].match_value.as_deref(), Some("@ICPandaDAO"));
        let other = sample_account(0x56);
        assert!(
            c.contact_mail_handles(std::slice::from_ref(&other))
                .unwrap()
                .is_empty()
        );
        let handles = c
            .contact_mail_handles(&[other, format!("  {}  ", account_id.to_ascii_uppercase())])
            .unwrap();
        assert_eq!(handles.len(), 1);
        assert_eq!(handles[&account_id], "@ICPandaDAO");

        let vcf = c.export_contacts_vcard().unwrap();
        assert!(vcf.contains("X-DMSG-HANDLE:ICPandaDAO"));
        let dir_dst = crate::testing::TempDir::new();
        let mut dst = crate::testing::unlocked(&dir_dst.0, false, None);
        let imported = dst.import_contacts_vcard(&vcf).unwrap();
        assert_eq!(imported.imported, 1);
        let restored = dst.contacts_list(false).unwrap();
        let restored_link = restored[0].record.dmsg.as_ref().unwrap();
        assert_eq!(restored_link.pinned_handle.as_deref(), Some("icpandadao"));
        assert_eq!(restored_link.display_handle.as_deref(), Some("ICPandaDAO"));

        let err = c
            .contact_upsert(
                Some(&named.id),
                Some(&named.revision),
                ContactInput {
                    dmsg: Some(DmsgContactLink {
                        account_id: account_id.clone(),
                        pinned_handle: Some("icpandadao".into()),
                        display_handle: Some("OtherDAO".into()),
                        known_reset_generation: None,
                        inbox_allow: true,
                        verified_at: None,
                    }),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)));

        let full = normalize_contact_input(
            saved.id.clone(),
            ContactInput {
                dmsg: saved.record.dmsg.clone(),
                fields: (0..MAX_CONTACT_FIELDS)
                    .map(|n| ContactField {
                        kind: "text".into(),
                        label: format!("Field {n}"),
                        value: n.to_string(),
                    })
                    .collect(),
                ..Default::default()
            },
            saved.record.updated_at,
        )
        .unwrap();
        assert_eq!(full.fields.len(), MAX_CONTACT_FIELDS);
        assert_eq!(
            full.dmsg.as_ref().unwrap().visible_handle(),
            Some("icpandadao")
        );
        assert_eq!(ContactRecord::decode_v1(&full.encode_v1()).unwrap(), full);

        // Stale or duplicate synthetic display-handle fields left by older clients are stripped
        // instead of leaking into visible custom fields; user fields with another kind stay intact.
        let mut stale = saved.record.clone();
        stale.dmsg.as_mut().unwrap().pinned_handle = Some("other".into());
        stale.dmsg.as_mut().unwrap().display_handle = None;
        stale.fields = vec![
            ContactField {
                label: "Handle".into(),
                kind: DISPLAY_HANDLE_FIELD.into(),
                value: "ICPandaDAO".into(),
            },
            ContactField {
                label: "Handle".into(),
                kind: DISPLAY_HANDLE_FIELD.into(),
                value: "Other".into(),
            },
            ContactField {
                label: "Handle".into(),
                kind: "social".into(),
                value: "@other".into(),
            },
        ];
        let decoded_stale = ContactRecord::decode_v1(&canonical(&stale)).unwrap();
        assert_eq!(
            decoded_stale
                .dmsg
                .as_ref()
                .unwrap()
                .display_handle
                .as_deref(),
            Some("Other")
        );
        assert_eq!(decoded_stale.fields.len(), 1);
        assert_eq!(decoded_stale.fields[0].kind, "social");

        stale.dmsg = None;
        let decoded_unlinked = ContactRecord::decode_v1(&canonical(&stale)).unwrap();
        assert_eq!(decoded_unlinked.fields.len(), 1);
        assert_eq!(decoded_unlinked.fields[0].kind, "social");

        let normalized = normalize_contact_input(
            saved.id.clone(),
            ContactInput {
                dmsg: saved.record.dmsg.clone(),
                fields: stale.fields,
                ..Default::default()
            },
            saved.record.updated_at,
        )
        .unwrap();
        assert_eq!(normalized.fields.len(), 1);
        assert_eq!(normalized.fields[0].kind, "social");

        let lowered = c
            .contact_confirm_identity_change(&saved.id, None, Some("icpandadao"), None)
            .unwrap();
        let lowered_link = lowered.record.dmsg.as_ref().unwrap();
        assert_eq!(lowered_link.pinned_handle.as_deref(), Some("icpandadao"));
        assert_eq!(lowered_link.display_handle, None);

        let recased = c
            .contact_confirm_identity_change(&saved.id, None, Some("ICPandaDAO"), None)
            .unwrap();
        assert_eq!(
            recased
                .record
                .dmsg
                .as_ref()
                .unwrap()
                .display_handle
                .as_deref(),
            Some("ICPandaDAO")
        );

        let legacy: DmsgContactLink = serde_json::from_value(serde_json::json!({
            "account_id": account_id,
            "pinned_handle": "icpandadao",
            "inbox_allow": true,
        }))
        .unwrap();
        assert_eq!(legacy.display_handle, None);
        assert_eq!(legacy.visible_handle(), Some("icpandadao"));
    }
}
