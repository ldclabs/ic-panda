//! Synced inbox category preferences, sender rules, and per-message overrides
//! (`kind = "mail_categories"`, format `"dmsg-mail-categories/1"`).
//!
//! Stored as a bounded `VRK_g`-encrypted object in `AccountDO`'s `vault` lane with a local
//! LDK mirror (`mail-categories-local-v1`) so offline edits apply immediately and coalesce
//! into a single vault revision on the next sync pass.

use super::*;
use crate::content::record as decode_object_row;
use crate::email::operations::{
    EmailBatchFailure, EmailBatchReport, EmailBatchSkip, MAX_EMAIL_BATCH_ITEMS,
};
use mail_model::MailCategory;

/// Synced encrypted content kind for per-account `MailCategoryPrefsV1` in `AccountDO`'s `vault` lane.
pub const MAIL_CATEGORIES_KIND: &str = "mail_categories";

/// Canonical format string inside synced `MailCategoryPrefsV1` payloads.
pub const MAIL_CATEGORIES_FORMAT: &str = "dmsg-mail-categories/1";

/// Local LDK mirror keeping offline category edits until the next sync pass.
const LOCAL_CATEGORIES_MIRROR_KEY: &str = "mail-categories-local-v1";

/// Timestamp watermark for staged local category preference changes awaiting upload.
pub(crate) const MAIL_CATEGORIES_STAGED: &str = "mail-categories-staged";

/// Bounded maximum sender category rules (including tombstones).
pub const MAX_CATEGORY_SENDER_RULES: usize = 256;

/// Bounded maximum per-message category overrides (including tombstones).
pub const MAX_CATEGORY_MESSAGE_OVERRIDES: usize = 512;

/// User-facing category order prioritizing urgency (`Primary` first, then `Updates`, `Purchases`,
/// `Promotions`, `Social`, `Forums`).
pub const INBOX_CATEGORY_ORDER: [MailCategory; 6] = [
    MailCategory::Primary,
    MailCategory::Updates,
    MailCategory::Purchases,
    MailCategory::Promotions,
    MailCategory::Social,
    MailCategory::Forums,
];

/// Optional categories that can be individually disabled (rolling back into `Primary`).
pub const OPTIONAL_INBOX_CATEGORIES: [MailCategory; 5] = [
    MailCategory::Updates,
    MailCategory::Purchases,
    MailCategory::Promotions,
    MailCategory::Social,
    MailCategory::Forums,
];

/// Provenance of a message's resolved `raw_category`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CategorySource {
    /// Predicted locally by `mail_model` (`MMC3`) or fallback `Primary`.
    #[default]
    Model,
    /// Matched a user-configured sender rule (`sender_rules`).
    SenderRule,
    /// Explicitly set by the user on this message (`message_overrides`).
    Manual,
}

/// Last-writer-wins boolean register for CRDT preference merging.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LwwBool {
    /// Current boolean register value.
    pub value: bool,
    /// Monotonic update timestamp in milliseconds.
    pub updated_at: u64,
}

impl LwwBool {
    fn new(value: bool, updated_at: u64) -> Self {
        Self { value, updated_at }
    }

    fn merge(&mut self, other: Self) {
        if other.updated_at > self.updated_at
            || (other.updated_at == self.updated_at && other.value && !self.value)
        {
            *self = other;
        }
    }
}

/// Last-writer-wins optional category entry (`None` acts as a tombstone so deletions converge).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryRuleEntry {
    /// Assigned Inbox category, or `None` for a deletion tombstone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<MailCategory>,
    /// Monotonic update timestamp in milliseconds.
    pub updated_at: u64,
}

impl CategoryRuleEntry {
    fn merge(&mut self, other: Self) {
        if other.updated_at > self.updated_at
            || (other.updated_at == self.updated_at && other.category > self.category)
        {
            *self = other;
        }
    }
}

/// Synced encrypted category preferences, sender rules, and per-message overrides.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailCategoryPrefsV1 {
    /// Canonical payload format identifier (`"dmsg-mail-categories/1"`).
    pub format: String,
    /// Schema version (currently `1`).
    pub v: u8,
    /// Master toggle enabling Inbox categorization on this account.
    pub enabled: LwwBool,
    /// Per-category enablement registers for optional categories (`Primary` is always on).
    #[serde(default)]
    pub categories: BTreeMap<MailCategory, LwwBool>,
    /// Normalized sender key to category rule entries (bounded to `MAX_CATEGORY_SENDER_RULES`).
    #[serde(default)]
    pub sender_rules: BTreeMap<String, CategoryRuleEntry>,
    /// Email ID to manual category override entries (bounded to `MAX_CATEGORY_MESSAGE_OVERRIDES`).
    #[serde(default)]
    pub message_overrides: BTreeMap<String, CategoryRuleEntry>,
}

impl Default for MailCategoryPrefsV1 {
    fn default() -> Self {
        Self {
            format: MAIL_CATEGORIES_FORMAT.into(),
            v: 1,
            enabled: LwwBool::new(true, 0),
            categories: BTreeMap::new(),
            sender_rules: BTreeMap::new(),
            message_overrides: BTreeMap::new(),
        }
    }
}

impl MailCategoryPrefsV1 {
    /// Whether Inbox categorization is enabled overall.
    pub fn is_enabled(&self) -> bool {
        self.enabled.value
    }

    /// Whether `category` is split out into its own Inbox view (`Primary` is always enabled).
    pub fn is_category_enabled(&self, category: MailCategory) -> bool {
        if category == MailCategory::Primary {
            return true;
        }
        self.categories.get(&category).is_none_or(|r| r.value)
    }

    /// Enabled Inbox categories in canonical UI display order (always begins with `Primary`).
    pub fn enabled_categories(&self) -> Vec<MailCategory> {
        INBOX_CATEGORY_ORDER
            .into_iter()
            .filter(|&cat| self.is_category_enabled(cat))
            .collect()
    }

    /// Count of active (non-tombstoned) sender rules.
    pub fn active_sender_rule_count(&self) -> usize {
        self.sender_rules
            .values()
            .filter(|entry| entry.category.is_some())
            .count()
    }

    /// Active sender rules sorted by sender key for settings UI.
    pub fn active_sender_rules(&self) -> Vec<EmailCategoryRule> {
        self.sender_rules
            .iter()
            .filter_map(|(sender, entry)| {
                entry.category.map(|category| EmailCategoryRule {
                    sender: sender.clone(),
                    category,
                    updated_at: entry.updated_at,
                })
            })
            .collect()
    }

    /// Validate invariants and size caps on decoded synced payloads.
    pub fn validate(&self) -> Result<()> {
        ensure(
            self.format == MAIL_CATEGORIES_FORMAT && self.v == 1,
            Error::UnsupportedProtocol,
        )?;
        ensure(
            self.sender_rules.len() <= MAX_CATEGORY_SENDER_RULES
                && self.message_overrides.len() <= MAX_CATEGORY_MESSAGE_OVERRIDES,
            Error::IntegrityFailed,
        )?;
        for key in self
            .sender_rules
            .keys()
            .chain(self.message_overrides.keys())
        {
            ensure(
                !key.is_empty() && key.len() <= 256 && !key.chars().any(char::is_control),
                Error::IntegrityFailed,
            )?;
        }
        Ok(())
    }

    /// Commutative, associative, idempotent CRDT merge with deterministic capacity pruning.
    pub fn merge_crdt(&mut self, other: &Self) {
        self.enabled.merge(other.enabled);
        for (&cat, &entry) in &other.categories {
            if cat == MailCategory::Primary {
                continue;
            }
            self.categories
                .entry(cat)
                .and_modify(|cur| cur.merge(entry))
                .or_insert(entry);
        }
        for (sender, &entry) in &other.sender_rules {
            self.sender_rules
                .entry(sender.clone())
                .and_modify(|cur| cur.merge(entry))
                .or_insert(entry);
        }
        for (email_id, &entry) in &other.message_overrides {
            self.message_overrides
                .entry(email_id.clone())
                .and_modify(|cur| cur.merge(entry))
                .or_insert(entry);
        }
        prune_rule_map(&mut self.sender_rules, MAX_CATEGORY_SENDER_RULES);
        prune_rule_map(&mut self.message_overrides, MAX_CATEGORY_MESSAGE_OVERRIDES);
    }

    fn set_sender_rule(&mut self, sender: String, category: Option<MailCategory>, now: u64) {
        let next_ts = self
            .sender_rules
            .get(&sender)
            .map_or(now, |cur| now.max(cur.updated_at.saturating_add(1)));
        self.sender_rules.insert(
            sender,
            CategoryRuleEntry {
                category,
                updated_at: next_ts,
            },
        );
        prune_rule_map(&mut self.sender_rules, MAX_CATEGORY_SENDER_RULES);
    }

    fn set_message_override(&mut self, email_id: String, category: Option<MailCategory>, now: u64) {
        let previous = self.message_overrides.get(&email_id);
        // A mixed selection can include messages that are already automatic.
        if category.is_none() && previous.is_none_or(|entry| entry.category.is_none()) {
            return;
        }
        let next_ts = previous.map_or(now, |cur| now.max(cur.updated_at.saturating_add(1)));
        self.message_overrides.insert(
            email_id,
            CategoryRuleEntry {
                category,
                updated_at: next_ts,
            },
        );
        prune_rule_map(&mut self.message_overrides, MAX_CATEGORY_MESSAGE_OVERRIDES);
    }
}

/// Keep the newest writes, including deletions. Ranking by the same clock as merge
/// prevents older offline copies from displacing a recent tombstone at capacity.
fn prune_rule_map(map: &mut BTreeMap<String, CategoryRuleEntry>, max_entries: usize) {
    if map.len() <= max_entries {
        return;
    }
    let mut ranked: Vec<_> = map
        .iter()
        .map(|(key, entry)| (entry.updated_at, key.clone()))
        .collect();
    ranked.sort_unstable();
    let drop_count = map.len() - max_entries;
    for (_, key) in ranked.into_iter().take(drop_count) {
        map.remove(&key);
    }
}

/// Public DTO describing a single active sender → category rule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailCategoryRule {
    /// Normalized sender key (account ID or lowercase mailbox address).
    pub sender: String,
    /// Target Inbox category assigned to verified mail from this sender.
    pub category: MailCategory,
    /// Timestamp in milliseconds when this rule was last updated.
    pub updated_at: u64,
}

/// Public DTO returned by `email/category_config` and `email/category_rules`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailCategoryConfig {
    /// Whether Inbox categorization is currently enabled.
    pub enabled: bool,
    /// Enabled Inbox categories in canonical UI display order.
    pub enabled_categories: Vec<MailCategory>,
    /// Active (non-tombstoned) sender rules sorted by sender key.
    pub rules: Vec<EmailCategoryRule>,
}

/// Per-category message and unread totals inside `Inbox`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailCategoryCount {
    /// Total messages currently in this Inbox category.
    pub total: usize,
    /// Unread messages currently in this Inbox category.
    pub unread: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct LocalCategoriesMirror {
    state: MailCategoryPrefsV1,
    #[serde(default)]
    pending_sync: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base_rev: Option<String>,
}

/// Deterministic 64-hex object ID for the account's synced `MailCategoryPrefsV1`.
pub fn mail_categories_object(account: &str) -> String {
    hex::encode(*sha256(&canonical(&("dmsg/mail-categories/1", account))))
}

/// Parse a canonical `snake_case` [`MailCategory`] identifier.
pub fn parse_mail_category(raw: &str) -> Result<MailCategory> {
    match raw.trim() {
        "primary" => Ok(MailCategory::Primary),
        "purchases" => Ok(MailCategory::Purchases),
        "social" => Ok(MailCategory::Social),
        "updates" => Ok(MailCategory::Updates),
        "forums" => Ok(MailCategory::Forums),
        "promotions" => Ok(MailCategory::Promotions),
        _ => Err(dmsg_types::invalid("category")),
    }
}

/// Parse an optional list-filter category (`None` or `"all"` means unfiltered).
pub fn parse_category_filter(raw: Option<&str>) -> Result<Option<MailCategory>> {
    match raw.map(str::trim) {
        None | Some("") | Some("all") => Ok(None),
        Some(other) => Ok(Some(parse_mail_category(other)?)),
    }
}

/// Normalize a user-supplied sender key into either `account:<id>` or lowercase email address.
pub fn normalize_category_sender(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    ensure(
        !trimmed.is_empty() && trimmed.len() <= 256 && !trimmed.chars().any(char::is_control),
        dmsg_types::invalid("sender"),
    )?;
    if let Some(account) = trimmed.strip_prefix("account:") {
        let acct = account.trim();
        ensure(
            !acct.is_empty() && acct.len() <= 128 && !acct.chars().any(char::is_whitespace),
            dmsg_types::invalid("sender"),
        )?;
        return Ok(format!("account:{acct}"));
    }
    if trimmed.contains('@') {
        let parsed = mail_model::links::parse_sender(trimmed);
        ensure(
            !parsed.address.is_empty() && parsed.address.contains('@'),
            dmsg_types::invalid("sender"),
        )?;
        return Ok(parsed.address);
    }
    if trimmed.parse::<dmsg_types::AccountId>().is_ok() {
        return Ok(format!("account:{trimmed}"));
    }
    Err(dmsg_types::invalid("sender"))
}

/// Canonical sender key for matching `sender_rules` against a received message summary.
pub(crate) fn sender_key_for_summary(summary: &EmailMessageSummary) -> Option<String> {
    if summary.source == "dmsg_internal" {
        return summary
            .sender_account
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|acct| format!("account:{acct}"));
    }
    let from = mail_model::links::parse_sender(&summary.from).address;
    if !from.is_empty() {
        return Some(from);
    }
    summary
        .mail_from
        .as_deref()
        .map(|raw| mail_model::links::parse_sender(raw).address)
        .filter(|addr| !addr.is_empty())
}

fn is_categorizable(summary: &EmailMessageSummary) -> bool {
    summary.source != "sent" && summary.folder != "sent" && summary.source != "legacy_letter"
}

/// Resolve `(effective_category, raw_category, category_source)` for one summary.
///
/// Precedence:
/// 1. Explicit per-message override (`message_overrides`)
/// 2. Explicit per-sender rule (`sender_rules`), gated by `sender_proven` and no phishing warning
/// 3. `mail_model` prediction (`mail_guard.category.category`)
/// 4. Fallback `MailCategory::Primary`
///
/// If the resolved `raw_category` is disabled in `prefs`, `effective_category` folds back into
/// `MailCategory::Primary` while `raw_category` preserves the underlying classification.
pub(crate) fn resolve_category(
    summary: &EmailMessageSummary,
    sender_proven: bool,
    prefs: &MailCategoryPrefsV1,
) -> (MailCategory, MailCategory, CategorySource) {
    if !is_categorizable(summary) {
        return (
            MailCategory::Primary,
            MailCategory::Primary,
            CategorySource::Model,
        );
    }
    let (raw, source) = if let Some(cat) = prefs
        .message_overrides
        .get(&summary.email_id)
        .and_then(|entry| entry.category)
    {
        (cat, CategorySource::Manual)
    } else {
        let phishing = summary
            .mail_guard
            .as_ref()
            .is_some_and(mail_model::GuardVerdict::has_phishing_warning);
        let rule_allowed = !prefs.sender_rules.is_empty()
            && sender_proven
            && !phishing
            && summary.spoof_warnings.is_empty();
        if rule_allowed
            && let Some(sender_key) = sender_key_for_summary(summary)
            && let Some(cat) = prefs
                .sender_rules
                .get(&sender_key)
                .and_then(|entry| entry.category)
        {
            (cat, CategorySource::SenderRule)
        } else {
            let model_cat = summary
                .mail_guard
                .as_ref()
                .map_or(MailCategory::Primary, |g| g.category.category);
            (model_cat, CategorySource::Model)
        }
    };
    let effective = if prefs.is_enabled() && prefs.is_category_enabled(raw) {
        raw
    } else {
        MailCategory::Primary
    };
    (effective, raw, source)
}

/// Populate computed category fields on `summary` without modifying persisted disk records.
pub(crate) fn decorate_summary(
    summary: &mut EmailMessageSummary,
    sender_proven: bool,
    prefs: &MailCategoryPrefsV1,
) {
    let (effective, raw, source) = resolve_category(summary, sender_proven, prefs);
    summary.effective_category = effective;
    summary.raw_category = raw;
    summary.category_source = source;
}

impl Client {
    fn load_local_categories_mirror(&self) -> Option<LocalCategoriesMirror> {
        let keys = self.keys().ok()?;
        let mirror = self
            .workspace
            .private::<LocalCategoriesMirror>(keys, LOCAL_CATEGORIES_MIRROR_KEY)
            .ok()
            .flatten()?;
        mirror.state.validate().ok()?;
        Some(mirror)
    }

    fn open_categories_state(&self, row: &crate::store::ObjectRow) -> Result<MailCategoryPrefsV1> {
        let object = decode_object_row(row)?;
        let plain = object.open(self.environment(), self.roots()?)?;
        let state: MailCategoryPrefsV1 = decode(&plain, MAX_RECORD)?;
        state.validate()?;
        Ok(state)
    }

    /// Read the latest encrypted category preferences, merging staged offline edits and conflicts.
    pub(crate) fn load_mail_category_prefs(&self) -> Result<MailCategoryPrefsV1> {
        let account = self.content_id()?.to_string();
        let mirror = self.load_local_categories_mirror();
        if self.roots().is_err() || self.is_local() {
            return Ok(mirror.map(|m| m.state).unwrap_or_default());
        }
        let store = &self.workspace.store;
        let id = mail_categories_object(&account);
        let head = store.head_object(&id, MAIL_CATEGORIES_KIND)?;
        let mut state = match (head, mirror) {
            (None, mirror) => mirror.map(|m| m.state).unwrap_or_default(),
            (Some(row), Some(m))
                if m.pending_sync && m.base_rev.as_ref() == Some(&row.revision) =>
            {
                m.state
            }
            (Some(row), mirror) => {
                let mut synced = self.open_categories_state(&row)?;
                if let Some(m) = mirror
                    && m.pending_sync
                {
                    synced.merge_crdt(&m.state);
                }
                synced
            }
        };
        for row in store.conflicts(MAIL_CATEGORIES_KIND)? {
            if row.item == id {
                state.merge_crdt(&self.open_categories_state(&row)?);
            }
        }
        Ok(state)
    }

    /// Best-effort loader for read paths so a damaged vault object never blocks reading mail.
    pub(crate) fn mail_category_prefs_or_default(&self) -> MailCategoryPrefsV1 {
        self.load_mail_category_prefs().unwrap_or_default()
    }

    /// Flush staged category preference edits and resolve concurrent device conflicts in one revision.
    pub(crate) fn flush_pending_mail_categories(&self) -> Result<()> {
        let store = &self.workspace.store;
        let pending = self
            .load_local_categories_mirror()
            .is_some_and(|mirror| mirror.pending_sync);
        if self.is_local()
            || self.roots().is_err()
            || (!pending && store.count_conflicts(MAIL_CATEGORIES_KIND)? == 0)
        {
            return Ok(());
        }
        let state = self.load_mail_category_prefs()?;
        let id = mail_categories_object(&self.content_id()?.to_string());
        store.atomic(|store| {
            let head = store.head_object(&id, MAIL_CATEGORIES_KIND)?;
            let same = head
                .as_ref()
                .map(|row| self.open_categories_state(row))
                .transpose()?
                .as_ref()
                == Some(&state);
            let mut base_rev = head.map(|row| row.revision);
            if !same {
                let payload = Zeroizing::new(canonical(&state));
                let (record, _) = self.write(
                    MAIL_CATEGORIES_KIND,
                    id.clone(),
                    base_rev,
                    false,
                    &payload,
                    None,
                )?;
                base_rev = Some(record.revision);
            }
            for row in store.conflicts(MAIL_CATEGORIES_KIND)? {
                if row.item == id {
                    store.set_resolved(&row.key)?;
                }
            }
            let mirror = LocalCategoriesMirror {
                state,
                pending_sync: false,
                base_rev,
            };
            self.workspace
                .put_private(self.keys()?, LOCAL_CATEGORIES_MIRROR_KEY, &mirror)?;
            store.delete_meta(MAIL_CATEGORIES_STAGED)
        })
    }

    fn persist_mail_category_prefs(&self, state: &MailCategoryPrefsV1, now: u64) -> Result<()> {
        state.validate()?;
        let id = mail_categories_object(&self.content_id()?.to_string());
        self.workspace.store.atomic(|store| {
            let mirror = LocalCategoriesMirror {
                state: state.clone(),
                pending_sync: !self.is_local(),
                base_rev: if self.roots().is_ok() {
                    store.head(&id)?
                } else {
                    self.load_local_categories_mirror().and_then(|m| m.base_rev)
                },
            };
            self.workspace
                .put_private(self.keys()?, LOCAL_CATEGORIES_MIRROR_KEY, &mirror)?;
            if mirror.pending_sync {
                let last = store
                    .meta::<u64>(MAIL_CATEGORIES_STAGED)?
                    .unwrap_or_default();
                store.set_meta(MAIL_CATEGORIES_STAGED, &now.max(last + 1))?;
            }
            Ok(())
        })
    }

    fn to_category_config(prefs: &MailCategoryPrefsV1) -> EmailCategoryConfig {
        EmailCategoryConfig {
            enabled: prefs.is_enabled(),
            enabled_categories: prefs.enabled_categories(),
            rules: prefs.active_sender_rules(),
        }
    }

    /// Read the account's Inbox categorization configuration and active sender rules.
    pub fn email_category_config(&self) -> Result<EmailCategoryConfig> {
        let prefs = self.load_mail_category_prefs()?;
        Ok(Self::to_category_config(&prefs))
    }

    /// Update Inbox categorization toggle and/or the set of enabled optional categories.
    pub fn update_email_category_config(
        &self,
        enabled: Option<bool>,
        enabled_categories: Option<Vec<String>>,
    ) -> Result<EmailCategoryConfig> {
        let now = now_ms();
        let mut prefs = self.load_mail_category_prefs()?;
        let mut changed = false;

        if let Some(flag) = enabled
            && prefs.enabled.value != flag
        {
            let ts = now.max(prefs.enabled.updated_at.saturating_add(1));
            prefs.enabled = LwwBool::new(flag, ts);
            changed = true;
        }

        if let Some(raw_list) = enabled_categories {
            let mut wanted = BTreeSet::new();
            for raw in raw_list {
                wanted.insert(parse_mail_category(&raw)?);
            }
            for cat in OPTIONAL_INBOX_CATEGORIES {
                let want = wanted.contains(&cat);
                let current = prefs.is_category_enabled(cat);
                if current != want {
                    let prev_ts = prefs.categories.get(&cat).map_or(0, |r| r.updated_at);
                    let ts = now.max(prev_ts.saturating_add(1));
                    prefs.categories.insert(cat, LwwBool::new(want, ts));
                    changed = true;
                }
            }
        }

        if changed {
            self.persist_mail_category_prefs(&prefs, now)?;
        }
        Ok(Self::to_category_config(&prefs))
    }

    /// Set or clear (`None`) a manual category override on a single received email.
    pub fn email_category_set(
        &self,
        email_id: &str,
        category: Option<&str>,
    ) -> Result<EmailMessageSummary> {
        let target = category.map(parse_mail_category).transpose()?;
        let item = self.load_cached_email(email_id)?.ok_or(Error::NotFound)?;
        ensure(
            is_categorizable(&item.summary),
            Error::InvalidInput("outgoing or legacy message".into()),
        )?;
        let now = now_ms();
        let mut prefs = self.load_mail_category_prefs()?;
        prefs.set_message_override(email_id.to_owned(), target, now);
        self.persist_mail_category_prefs(&prefs, now)?;

        let proven = super::guard::transport_auth(&item).proves_author();
        let mut summary = item.summary;
        decorate_summary(&mut summary, proven, &prefs);
        Ok(summary)
    }

    /// Set or clear (`None`) a manual category override across a batch of received emails.
    pub fn email_category_set_batch(
        &self,
        email_ids: &[String],
        category: Option<&str>,
    ) -> Result<EmailBatchReport> {
        let target = category.map(parse_mail_category).transpose()?;
        let mut unique = Vec::new();
        let mut seen = BTreeSet::new();
        for id in email_ids {
            if seen.insert(id.as_str()) {
                unique.push(id.clone());
            }
        }
        ensure(
            !unique.is_empty() && unique.len() <= MAX_EMAIL_BATCH_ITEMS,
            dmsg_types::invalid("email_ids"),
        )?;

        let now = now_ms();
        let mut prefs = self.load_mail_category_prefs()?;
        let mut succeeded = Vec::new();
        let mut skipped = Vec::new();
        let mut failed = Vec::new();

        for id in &unique {
            match self.load_cached_email(id) {
                Ok(Some(item)) if is_categorizable(&item.summary) => {
                    prefs.set_message_override(id.clone(), target, now);
                    succeeded.push(id.clone());
                }
                Ok(Some(_)) => {
                    skipped.push(EmailBatchSkip {
                        email_id: id.clone(),
                        reason: "unsupported_action".into(),
                    });
                }
                Ok(None) => {
                    failed.push(EmailBatchFailure {
                        email_id: id.clone(),
                        code: "NOT_FOUND".into(),
                        message: "message not found".into(),
                    });
                }
                Err(err) => {
                    failed.push(EmailBatchFailure {
                        email_id: id.clone(),
                        code: "ERROR".into(),
                        message: err.to_string(),
                    });
                }
            }
        }

        if !succeeded.is_empty() {
            self.persist_mail_category_prefs(&prefs, now)?;
        }

        Ok(EmailBatchReport {
            requested: unique.len(),
            succeeded,
            pending: Vec::new(),
            skipped,
            failed,
        })
    }

    /// Create or update a permanent sender → category rule.
    pub fn email_category_rule_set(
        &self,
        sender: &str,
        category: &str,
    ) -> Result<EmailCategoryConfig> {
        let sender_key = normalize_category_sender(sender)?;
        let target = parse_mail_category(category)?;
        let now = now_ms();
        let mut prefs = self.load_mail_category_prefs()?;
        prefs.set_sender_rule(sender_key, Some(target), now);
        self.persist_mail_category_prefs(&prefs, now)?;
        Ok(Self::to_category_config(&prefs))
    }

    /// Remove (tombstone) a sender → category rule so offline devices do not resurrect it.
    pub fn email_category_rule_remove(&self, sender: &str) -> Result<EmailCategoryConfig> {
        let sender_key = normalize_category_sender(sender)?;
        let now = now_ms();
        let mut prefs = self.load_mail_category_prefs()?;
        if prefs.sender_rules.contains_key(&sender_key) {
            prefs.set_sender_rule(sender_key, None, now);
            self.persist_mail_category_prefs(&prefs, now)?;
        }
        Ok(Self::to_category_config(&prefs))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::email::tests::sample_email;

    #[test]
    fn category_precedence_and_disabled_folding_work() {
        let dir = crate::testing::TempDir::new();
        let c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let id = "ab".repeat(32);

        let mut item = sample_email(&account, &id, "inbox", false);
        item.summary.source = "smtp_inbound".into();
        item.summary.from = "Billing <billing@vendor.example>".into();
        item.summary.dmarc_pass = Some(true);
        item.auth_results = Some(serde_json::json!({"dmarc_pass": true, "author_pass": true}));
        item.summary.mail_guard = Some(mail_model::GuardVerdict {
            category: mail_model::CategoryAssessment {
                category: MailCategory::Promotions,
                confidence_bps: 8200,
            },
            ..mail_model::GuardVerdict::default()
        });
        c.save_cached_email(&item).unwrap();

        // 1. Model prediction applies by default.
        let list = c
            .emails_list_filtered(Some("inbox"), Some("promotions"), 50, None)
            .unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].effective_category, MailCategory::Promotions);
        assert_eq!(list[0].category_source, CategorySource::Model);

        // 2. Disabling Promotions folds it into Primary while preserving raw_category.
        c.update_email_category_config(
            None,
            Some(vec![
                "updates".into(),
                "purchases".into(),
                "social".into(),
                "forums".into(),
            ]),
        )
        .unwrap();
        let primary = c
            .emails_list_filtered(Some("inbox"), Some("primary"), 50, None)
            .unwrap();
        assert_eq!(primary.len(), 1);
        assert_eq!(primary[0].effective_category, MailCategory::Primary);
        assert_eq!(primary[0].raw_category, MailCategory::Promotions);

        // 3. Re-enabling Promotions restores it; sender rule overrides model.
        c.update_email_category_config(
            None,
            Some(vec![
                "updates".into(),
                "purchases".into(),
                "promotions".into(),
                "social".into(),
                "forums".into(),
            ]),
        )
        .unwrap();
        c.email_category_rule_set("billing@vendor.example", "updates")
            .unwrap();
        let updates = c
            .emails_list_filtered(Some("inbox"), Some("updates"), 50, None)
            .unwrap();
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].effective_category, MailCategory::Updates);
        assert_eq!(updates[0].category_source, CategorySource::SenderRule);

        // 4. Per-message manual override beats sender rule.
        let updated = c.email_category_set(&id, Some("purchases")).unwrap();
        assert_eq!(updated.effective_category, MailCategory::Purchases);
        assert_eq!(updated.category_source, CategorySource::Manual);

        // Turning off the account switch folds every category without losing its provenance.
        c.update_email_category_config(Some(false), None).unwrap();
        let primary = c
            .emails_list_filtered(Some("inbox"), Some("primary"), 50, None)
            .unwrap();
        assert_eq!(primary.len(), 1);
        assert_eq!(primary[0].raw_category, MailCategory::Purchases);
        assert_eq!(primary[0].category_source, CategorySource::Manual);
        let counts = c.email_counts().unwrap();
        assert!(!counts.categories_enabled);
        assert_eq!(counts.inbox_categories["primary"].unread, 1);
        assert_eq!(counts.inbox_categories["purchases"].total, 0);
        c.update_email_category_config(Some(true), None).unwrap();
        assert_eq!(
            c.emails_list(Some("inbox"), 1).unwrap()[0].effective_category,
            MailCategory::Purchases
        );

        // 5. Clearing manual override falls back to sender rule.
        let cleared = c.email_category_set(&id, None).unwrap();
        assert_eq!(cleared.effective_category, MailCategory::Updates);
        assert_eq!(cleared.category_source, CategorySource::SenderRule);

        // 6. Removing sender rule falls back to model prediction.
        c.email_category_rule_remove("billing@vendor.example")
            .unwrap();
        let after = c
            .emails_list_filtered(Some("inbox"), Some("promotions"), 50, None)
            .unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].category_source, CategorySource::Model);
    }

    #[test]
    fn spoofed_sender_cannot_trigger_sender_category_rule() {
        let dir = crate::testing::TempDir::new();
        let c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let id = "cd".repeat(32);

        let mut item = sample_email(&account, &id, "inbox", false);
        item.summary.source = "smtp_inbound".into();
        item.summary.from = "CEO <ceo@partner.example>".into();
        item.summary.dmarc_pass = Some(false);
        item.auth_results = Some(serde_json::json!({"dmarc_pass": false, "author_pass": false}));
        item.summary.mail_guard = Some(mail_model::GuardVerdict {
            category: mail_model::CategoryAssessment {
                category: MailCategory::Promotions,
                confidence_bps: 7500,
            },
            ..mail_model::GuardVerdict::default()
        });
        c.save_cached_email(&item).unwrap();

        c.email_category_rule_set("ceo@partner.example", "primary")
            .unwrap();
        let list = c.emails_list(Some("inbox"), 50).unwrap();
        assert_eq!(list[0].effective_category, MailCategory::Promotions);
        assert_eq!(list[0].category_source, CategorySource::Model);
    }

    #[test]
    fn crdt_merge_is_commutative_and_respects_tombstones() {
        let mut a = MailCategoryPrefsV1::default();
        let mut b = MailCategoryPrefsV1::default();
        a.set_sender_rule(
            "shop@store.example".into(),
            Some(MailCategory::Purchases),
            100,
        );
        b.set_sender_rule("shop@store.example".into(), None, 200);
        b.set_sender_rule(
            "news@digest.example".into(),
            Some(MailCategory::Promotions),
            150,
        );

        let mut ab = a.clone();
        ab.merge_crdt(&b);
        let mut ba = b.clone();
        ba.merge_crdt(&a);

        assert_eq!(ab, ba);
        assert_eq!(ab.sender_rules["shop@store.example"].category, None);
        assert_eq!(
            ab.sender_rules["news@digest.example"].category,
            Some(MailCategory::Promotions)
        );
    }

    #[test]
    fn a_full_rule_map_keeps_recent_deletions_when_an_offline_device_returns() {
        let mut prefs = MailCategoryPrefsV1::default();
        for i in 0..MAX_CATEGORY_SENDER_RULES {
            prefs.set_sender_rule(
                format!("{i}@example.org"),
                Some(MailCategory::Updates),
                i as u64,
            );
        }
        let mut offline = prefs.clone();
        prefs.set_sender_rule("0@example.org".into(), None, 500);
        prefs.set_sender_rule("new@example.org".into(), Some(MailCategory::Social), 501);
        offline.set_sender_rule("0@example.org".into(), Some(MailCategory::Forums), 400);
        prefs.merge_crdt(&offline);
        assert_eq!(prefs.sender_rules.len(), MAX_CATEGORY_SENDER_RULES);
        assert_eq!(prefs.sender_rules["0@example.org"].category, None);
        assert!(!prefs.sender_rules.contains_key("1@example.org"));
    }

    #[test]
    fn batch_reset_only_records_deletions_for_manual_categories() {
        let mut prefs = MailCategoryPrefsV1::default();
        prefs.set_message_override("manual".into(), Some(MailCategory::Social), 1);
        for id in ["manual", "automatic"] {
            prefs.set_message_override(id.into(), None, 2);
        }
        assert_eq!(prefs.message_overrides.len(), 1);
        assert_eq!(prefs.message_overrides["manual"].category, None);
    }

    #[test]
    fn flush_syncs_and_email_item_disk_stays_rollback_safe() {
        let dir = crate::testing::TempDir::new();
        let c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let id = "ef".repeat(32);

        let mut item = sample_email(&account, &id, "inbox", false);
        item.summary.source = "smtp_inbound".into();
        item.summary.from = "Orders <orders@shop.example>".into();
        item.summary.dmarc_pass = Some(true);
        item.auth_results = Some(serde_json::json!({"dmarc_pass": true, "author_pass": true}));
        c.save_cached_email(&item).unwrap();

        c.email_category_set(&id, Some("purchases")).unwrap();
        assert!(c.pending_sync_count().unwrap() >= 1);
        c.flush_pending_mail_categories().unwrap();
        assert_eq!(
            c.workspace
                .store
                .meta::<u64>(MAIL_CATEGORIES_STAGED)
                .unwrap(),
            None
        );

        let raw_item: serde_json::Value = c
            .workspace
            .private(c.keys().unwrap(), &format!("{EMAIL_ITEM_PREFIX}{id}"))
            .unwrap()
            .unwrap();
        assert!(raw_item["summary"].get("effective_category").is_none());
        assert!(raw_item["summary"].get("raw_category").is_none());
        assert!(raw_item["summary"].get("category_source").is_none());
    }

    #[test]
    fn email_counts_reconcile_categories_and_stale_guard_backfills() {
        let dir = crate::testing::TempDir::new();
        let c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();

        let id1 = "11".repeat(32);
        let id2 = "22".repeat(32);
        let id3 = "33".repeat(32);

        let mut e1 = sample_email(&account, &id1, "inbox", false);
        e1.summary.mail_guard = Some(mail_model::GuardVerdict {
            engine_rev: 1,
            category: mail_model::CategoryAssessment {
                category: MailCategory::Primary,
                confidence_bps: 9000,
            },
            ..mail_model::GuardVerdict::default()
        });
        c.save_cached_email(&e1).unwrap();

        let mut e2 = sample_email(&account, &id2, "inbox", true);
        e2.summary.source = "smtp_inbound".into();
        e2.summary.from = "Orders <orders@shop.example>".into();
        e2.summary.subject = "Your order #99812 has shipped".into();
        e2.summary.snippet = "Track your package delivery now".into();
        e2.summary.mail_guard = None;
        c.save_cached_email(&e2).unwrap();

        let mut e3 = sample_email(&account, &id3, "inbox", false);
        e3.summary.source = "smtp_inbound".into();
        e3.summary.from = "Promo <deals@store.example>".into();
        e3.summary.mail_guard = Some(mail_model::GuardVerdict {
            category: mail_model::CategoryAssessment {
                category: MailCategory::Promotions,
                confidence_bps: 8800,
            },
            ..mail_model::GuardVerdict::default()
        });
        c.save_cached_email(&e3).unwrap();

        let stale = c.stale_mail_guards(64).unwrap();
        assert_eq!(stale, [id1.clone(), id2.clone()]);
        assert!(c.refresh_mail_guards(&stale, &mut None).unwrap());
        assert!(c.stale_mail_guards(64).unwrap().is_empty());
        let refreshed_e1 = c.load_cached_email(&id1).unwrap().unwrap();
        assert_eq!(
            refreshed_e1.summary.mail_guard.unwrap().engine_rev,
            mail_model::ENGINE_REV
        );

        let report = c
            .email_category_set_batch(&[id2.clone(), id3.clone()], Some("updates"))
            .unwrap();
        assert_eq!(report.succeeded.len(), 2);

        let counts = c.email_counts().unwrap();
        let sum_total: usize = counts.inbox_categories.values().map(|v| v.total).sum();
        let sum_unread: usize = counts.inbox_categories.values().map(|v| v.unread).sum();
        assert_eq!(sum_total, counts.inbox);
        assert_eq!(sum_unread, counts.inbox_unread);
        assert_eq!(counts.inbox_categories["updates"].total, 2);
        assert_eq!(counts.inbox_categories["updates"].unread, 1);
    }
}
