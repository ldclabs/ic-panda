//! Unlocked in-memory search caches and LDK-sealed message search buckets.
//!
//! All plaintext search state lives strictly inside [`SearchCache`] on [`Client`]
//! and is dropped immediately by [`SearchCache::clear`] on lock or workspace switch (SEC01).
//! Vault hidden fields (`concealed`, `otp`) are excluded before caching (V01).

use super::matcher::{HighlightSpan, PreparedText, Query, highlight_spans, vault_kind_aliases};
use crate::{
    Client,
    channel::{INBOX, Message},
    contacts::{CONTACT_KIND, ContactEntry},
    content::VAULT,
    email::{EmailMessageSummary, EmailSearchHit},
    hold::Hold,
    vault::{Item, VaultEntry, reading},
};
use dmsg_types::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use zeroize::Zeroize;

const MSG_INDEX_PREFIX: &str = "search-msg:";
const MSG_BUCKET_SIZE: u64 = 64;
const MSG_BUCKET_VERSION: u8 = 1;

/// Thread-safe unlocked search caches owned by [`Client`].
#[derive(Default)]
pub(crate) struct SearchCache {
    inner: Mutex<SearchCacheInner>,
}

#[derive(Default)]
struct SearchCacheInner {
    vault: HashMap<String, Arc<CachedVaultDoc>>,
    messages: HashMap<String, ChannelMessageCache>,
    contacts: HashMap<String, Arc<CachedContactDoc>>,
    // No bodies, keys, evidence or legacy letters. Cleared with the unlocked search state.
    email_headers: Option<Arc<[EmailMessageSummary]>>,
    emails: Option<Vec<Arc<CachedEmailDoc>>>,
}

impl SearchCache {
    /// Drop all in-memory search projections immediately (called on lock / workspace switch).
    pub(crate) fn clear(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.vault.clear();
            guard.messages.clear();
            guard.contacts.clear();
            guard.email_headers = None;
            guard.emails = None;
        }
    }

    /// Drop cached contact projections after a local contact write or delete.
    pub(crate) fn invalidate_contacts(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.contacts.clear();
        }
    }

    pub(crate) fn email_headers(&self) -> Option<Arc<[EmailMessageSummary]>> {
        self.inner.lock().ok()?.email_headers.clone()
    }

    pub(crate) fn keep_email_headers(&self, rows: Arc<[EmailMessageSummary]>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.email_headers = Some(rows);
        }
    }

    /// Drop cached email projections after an email sync, send, mark, or delete.
    pub(crate) fn invalidate_emails(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.email_headers = None;
            guard.emails = None;
        }
    }
}

/// Cached searchable projection of one decrypted email summary (SEC01: cleared on lock).
pub(crate) struct CachedEmailDoc {
    pub(crate) summary: EmailMessageSummary,
    subject: PreparedText,
    from: PreparedText,
    to: PreparedText,
    snippet: PreparedText,
    rcpt_to: PreparedText,
}

impl CachedEmailDoc {
    fn from_summary(summary: EmailMessageSummary) -> Self {
        let subject = PreparedText::new(&summary.subject);
        let from = PreparedText::new(&summary.from);
        let to_joined = summary.to.join(", ");
        let to = PreparedText::new(&to_joined);
        let snippet = PreparedText::new(&summary.snippet);
        let rcpt_to = PreparedText::new(summary.rcpt_to.as_deref().unwrap_or(""));
        Self {
            summary,
            subject,
            from,
            to,
            snippet,
            rcpt_to,
        }
    }

    fn matches(&self, query: &Query) -> Option<EmailSearchHit> {
        let weighted: [(&'static str, u32, &PreparedText); 5] = [
            ("subject", 100, &self.subject),
            ("from", 92, &self.from),
            ("rcpt_to", 85, &self.rcpt_to),
            ("to", 80, &self.to),
            ("snippet", 60, &self.snippet),
        ];
        let doc_match = query.match_prepared_fields(&weighted)?;
        let subject_spans = if doc_match.field_ranges[0].is_empty() {
            Vec::new()
        } else {
            highlight_spans(&self.summary.subject, &doc_match.field_ranges[0])
        };
        let (match_field, match_value) = match doc_match.matched_field {
            Some("from") => (Some("from".into()), Some(self.summary.from.clone())),
            Some("rcpt_to") => (Some("rcpt_to".into()), self.summary.rcpt_to.clone()),
            Some("to") => (Some("to".into()), Some(self.summary.to.join(", "))),
            Some("snippet") => (Some("snippet".into()), Some(self.summary.snippet.clone())),
            _ => (None, None),
        };
        Some(EmailSearchHit {
            summary: self.summary.clone(),
            subject_spans,
            match_field,
            match_value,
            score: doc_match.score,
        })
    }
}

/// Cached searchable projection of one decrypted `kind = "contact"` head (SEC01: cleared on lock).
pub(crate) struct CachedContactDoc {
    pub(crate) revision: String,
    pub(crate) state: String,
    pub(crate) conflict: bool,
    pub(crate) deleted: bool,
    pub(crate) entry: ContactEntry,
    effective_name_raw: String,
    effective_name: PreparedText,
    display_name: PreparedText,
    handle: Option<(String, PreparedText)>,
    account_id: Option<(String, PreparedText)>,
    emails: Vec<(String, PreparedText)>,
    groups: Vec<(String, PreparedText)>,
    fields: Vec<(String, String, PreparedText)>,
    notes: PreparedText,
}

/// Match result for one [`CachedContactDoc`].
pub(crate) struct ContactDocMatch {
    pub(crate) score: u32,
    pub(crate) name_spans: Vec<HighlightSpan>,
    pub(crate) match_field: Option<String>,
    pub(crate) match_value: Option<String>,
}

impl CachedContactDoc {
    pub(crate) fn from_entry(entry: ContactEntry) -> Self {
        let effective_name_raw = entry.record.effective_name();
        let effective_name = PreparedText::new(&effective_name_raw);
        let display_name = PreparedText::new(entry.record.display_name.as_deref().unwrap_or(""));
        let handle = entry
            .record
            .dmsg
            .as_ref()
            .and_then(|d| d.visible_handle())
            .map(|h| (format!("@{h}"), PreparedText::new(h)));
        let account_id = entry
            .record
            .dmsg
            .as_ref()
            .map(|d| (d.account_id.clone(), PreparedText::new(&d.account_id)));
        let emails = entry
            .record
            .external_emails
            .iter()
            .map(|e| (e.address.clone(), PreparedText::new(&e.address)))
            .collect();
        let groups = entry
            .record
            .groups
            .iter()
            .map(|g| (g.clone(), PreparedText::new(g)))
            .collect();
        let fields = entry
            .record
            .fields
            .iter()
            .map(|f| {
                (
                    f.label.clone(),
                    f.value.clone(),
                    PreparedText::new(&f.value),
                )
            })
            .collect();
        let notes = PreparedText::new(entry.record.notes.as_deref().unwrap_or(""));
        Self {
            revision: entry.revision.clone(),
            state: entry.state.clone(),
            conflict: entry.conflict,
            deleted: entry.deleted,
            entry,
            effective_name_raw,
            effective_name,
            display_name,
            handle,
            account_id,
            emails,
            groups,
            fields,
            notes,
        }
    }

    pub(crate) fn match_query(&self, query: &Query) -> Option<ContactDocMatch> {
        if query.is_empty() {
            return Some(ContactDocMatch {
                score: 1,
                name_spans: Vec::new(),
                match_field: None,
                match_value: None,
            });
        }
        let mut weighted: Vec<(&'static str, u32, &PreparedText)> =
            Vec::with_capacity(6 + self.emails.len() + self.groups.len() + self.fields.len());
        weighted.push(("name", 100, &self.effective_name));
        weighted.push(("display_name", 90, &self.display_name));
        let handle_idx = if let Some((_, ref pt)) = self.handle {
            let idx = weighted.len();
            weighted.push(("handle", 92, pt));
            Some(idx)
        } else {
            None
        };
        let account_idx = if let Some((_, ref pt)) = self.account_id {
            let idx = weighted.len();
            weighted.push(("account_id", 75, pt));
            Some(idx)
        } else {
            None
        };
        let email_start = weighted.len();
        for (_, pt) in &self.emails {
            weighted.push(("email", 88, pt));
        }
        let group_start = weighted.len();
        for (_, pt) in &self.groups {
            weighted.push(("group", 82, pt));
        }
        let field_start = weighted.len();
        for (_, _, pt) in &self.fields {
            weighted.push(("field", 70, pt));
        }
        let notes_idx = weighted.len();
        weighted.push(("notes", 50, &self.notes));

        let doc_match = query.match_prepared_fields(&weighted)?;
        let name_spans = if doc_match.field_ranges[0].is_empty() {
            Vec::new()
        } else {
            highlight_spans(&self.effective_name_raw, &doc_match.field_ranges[0])
        };

        let mut match_field = None;
        let mut match_value = None;
        if let Some(reason) = doc_match.matched_field {
            match reason {
                "name" | "display_name" => {}
                "handle" => {
                    if let (Some(idx), Some((raw, _))) = (handle_idx, &self.handle)
                        && !doc_match.field_ranges[idx].is_empty()
                    {
                        match_field = Some("handle".into());
                        match_value = Some(raw.clone());
                    }
                }
                "account_id" => {
                    if let (Some(idx), Some((raw, _))) = (account_idx, &self.account_id)
                        && !doc_match.field_ranges[idx].is_empty()
                    {
                        match_field = Some("account_id".into());
                        match_value = Some(raw.clone());
                    }
                }
                "email" => {
                    for (i, (addr, _)) in self.emails.iter().enumerate() {
                        if !doc_match.field_ranges[email_start + i].is_empty() {
                            match_field = Some("email".into());
                            match_value = Some(addr.clone());
                            break;
                        }
                    }
                }
                "group" => {
                    for (i, (grp, _)) in self.groups.iter().enumerate() {
                        if !doc_match.field_ranges[group_start + i].is_empty() {
                            match_field = Some("group".into());
                            match_value = Some(grp.clone());
                            break;
                        }
                    }
                }
                "field" => {
                    for (i, (lbl, val, _)) in self.fields.iter().enumerate() {
                        if !doc_match.field_ranges[field_start + i].is_empty() {
                            match_field = Some(lbl.clone());
                            match_value = Some(val.clone());
                            break;
                        }
                    }
                }
                "notes" if !doc_match.field_ranges[notes_idx].is_empty() => {
                    match_field = Some("notes".into());
                }
                _ => {}
            }
        }

        Some(ContactDocMatch {
            score: doc_match.score,
            name_spans,
            match_field,
            match_value,
        })
    }
}

impl Client {
    /// Incrementally synchronize unlocked in-memory contact search cache against SQLite heads.
    pub(crate) fn sync_contact_search_cache(&self) -> Result<Vec<Arc<CachedContactDoc>>> {
        let metas = self.workspace.store.head_meta(CONTACT_KIND)?;
        let mut to_load = Vec::new();
        {
            let guard = self
                .search_cache
                .inner
                .lock()
                .map_err(|_| Error::Unavailable("search cache".into()))?;
            for meta in &metas {
                let up_to_date = guard.contacts.get(&meta.item).is_some_and(|cached| {
                    cached.revision == meta.revision
                        && cached.state == meta.state
                        && cached.conflict == meta.conflict
                });
                if !up_to_date {
                    to_load.push(meta.item.clone());
                }
            }
        }

        let mut loaded = Vec::with_capacity(to_load.len());
        for id in to_load {
            if let Some(row) = self.workspace.store.head_object(&id, CONTACT_KIND)? {
                let entry = self.contact_entry_from_row(&row)?;
                loaded.push((id, Arc::new(CachedContactDoc::from_entry(entry))));
            }
        }

        let live_ids: HashSet<&str> = metas.iter().map(|m| m.item.as_str()).collect();
        let mut guard = self
            .search_cache
            .inner
            .lock()
            .map_err(|_| Error::Unavailable("search cache".into()))?;
        for (id, doc) in loaded {
            guard.contacts.insert(id, doc);
        }
        guard
            .contacts
            .retain(|id, _| live_ids.contains(id.as_str()));
        let docs = metas
            .iter()
            .filter_map(|m| guard.contacts.get(&m.item).cloned())
            .collect();
        Ok(docs)
    }
}

/// Safe, V01-compliant cached projection of one Vault item head.
pub(crate) struct CachedVaultDoc {
    pub(crate) revision: String,
    pub(crate) state: String,
    pub(crate) conflict: bool,
    pub(crate) deleted: bool,
    pub(crate) summary: reading::Summary,
    title: PreparedText,
    subtitle: PreparedText,
    kind_aliases: PreparedText,
    tags: Vec<(String, PreparedText)>,
    /// All field labels are searchable. Hidden values are never prepared.
    fields: Vec<(String, String, PreparedText, PreparedText)>,
    /// Notes are indexed solely for matching and are never surfaced as list snippets.
    notes: PreparedText,
}

/// Result of matching a [`CachedVaultDoc`] against a [`Query`].
pub(crate) struct VaultDocMatch {
    pub(crate) score: u32,
    pub(crate) title_spans: Vec<HighlightSpan>,
    pub(crate) subtitle_spans: Vec<HighlightSpan>,
    pub(crate) match_field: Option<String>,
    pub(crate) match_value: Option<String>,
}

impl CachedVaultDoc {
    pub(crate) fn from_entry(entry: VaultEntry, state: String, conflict: bool) -> Self {
        let deleted = entry.deleted;
        let revision = entry.revision.clone();
        let summary = reading::Summary::from(entry.clone());
        let item = &entry.item;
        Self::from_parts(revision, state, conflict, deleted, summary, item)
    }

    fn from_parts(
        revision: String,
        state: String,
        conflict: bool,
        deleted: bool,
        summary: reading::Summary,
        item: &Item,
    ) -> Self {
        let title = PreparedText::new(&item.title);
        let subtitle = PreparedText::new(&summary.subtitle);
        let kind_aliases = PreparedText::new(vault_kind_aliases(&item.kind));
        let tags = item
            .tags
            .iter()
            .map(|t| (t.clone(), PreparedText::new(t)))
            .collect();
        let fields = item
            .fields
            .iter()
            .map(|f| {
                let label = if f.label.trim().is_empty() {
                    f.id.clone()
                } else {
                    f.label.clone()
                };
                (
                    f.id.clone(),
                    label.clone(),
                    PreparedText::new(&label),
                    PreparedText::new(if f.hidden() { "" } else { &f.value }),
                )
            })
            .collect();
        let notes = PreparedText::new(&item.notes);
        Self {
            revision,
            state,
            conflict,
            deleted,
            summary,
            title,
            subtitle,
            kind_aliases,
            tags,
            fields,
            notes,
        }
    }

    pub(crate) fn match_query(&self, query: &Query) -> Option<VaultDocMatch> {
        if query.is_empty() {
            return Some(VaultDocMatch {
                score: 1,
                title_spans: Vec::new(),
                subtitle_spans: Vec::new(),
                match_field: None,
                match_value: None,
            });
        }
        let mut weighted: Vec<(&'static str, u32, &PreparedText)> =
            Vec::with_capacity(4 + self.tags.len() + self.fields.len() * 2);
        // Index 0 = title (primary), Index 1 = subtitle (primary display)
        weighted.push(("title", 100, &self.title));
        weighted.push(("subtitle", 88, &self.subtitle));
        let tag_start = weighted.len();
        for (_, pt) in &self.tags {
            weighted.push(("tag", 84, pt));
        }
        let field_val_start = weighted.len();
        for (_, _, _, pv) in &self.fields {
            weighted.push(("field", 78, pv));
        }
        let field_lbl_start = weighted.len();
        for (_, _, pl, _) in &self.fields {
            weighted.push(("field_label", 60, pl));
        }
        let kind_idx = weighted.len();
        weighted.push(("type", 55, &self.kind_aliases));
        let notes_idx = weighted.len();
        weighted.push(("notes", 48, &self.notes));

        let doc_match = query.match_prepared_fields(&weighted)?;
        let title_spans = if doc_match.field_ranges[0].is_empty() {
            Vec::new()
        } else {
            highlight_spans(&self.summary.title, &doc_match.field_ranges[0])
        };
        let subtitle_spans = if doc_match.field_ranges[1].is_empty() {
            Vec::new()
        } else {
            highlight_spans(&self.summary.subtitle, &doc_match.field_ranges[1])
        };

        // Determine safe match hint when title/subtitle did not visibly show the match.
        let mut match_field: Option<String> = None;
        let mut match_value: Option<String> = None;
        if let Some(reason) = doc_match.matched_field {
            match reason {
                "subtitle" => {}
                "tag" => {
                    match_field = Some("tag".into());
                    for (i, (tag_name, _)) in self.tags.iter().enumerate() {
                        if !doc_match.field_ranges[tag_start + i].is_empty() {
                            match_value = Some(tag_name.clone());
                            break;
                        }
                    }
                }
                "field" => {
                    for (i, (fid, label, _, _)) in self.fields.iter().enumerate() {
                        if !doc_match.field_ranges[field_val_start + i].is_empty() {
                            match_field = Some(fid.clone());
                            match_value = Some(label.clone());
                            break;
                        }
                    }
                }
                "field_label" => {
                    for (i, (fid, label, _, _)) in self.fields.iter().enumerate() {
                        if !doc_match.field_ranges[field_lbl_start + i].is_empty() {
                            match_field = Some(fid.clone());
                            match_value = Some(label.clone());
                            break;
                        }
                    }
                }
                "type" if !doc_match.field_ranges[kind_idx].is_empty() => {
                    match_field = Some("type".into());
                }
                "notes" if !doc_match.field_ranges[notes_idx].is_empty() => {
                    // Never expose note plaintext in vault list rows.
                    match_field = Some("notes".into());
                }
                _ => {}
            }
        }

        let mut score = doc_match.score;
        if self.summary.favorite {
            score = score.saturating_add(15);
        }

        Some(VaultDocMatch {
            score,
            title_spans,
            subtitle_spans,
            match_field,
            match_value,
        })
    }
}

/// Sync the unlocked in-memory vault cache incrementally against SQLite heads,
/// releasing the client between any newly decrypted items and checking `session` every step.
pub(crate) async fn sync_vault_cache<H: Hold>(
    h: &H,
    session: reading::Session,
) -> Result<(Vec<Arc<CachedVaultDoc>>, BTreeSet<String>)> {
    let (metas, conflicts, missing_or_stale) = h
        .with(|c| {
            session.check(c)?;
            let metas = c.workspace.store.head_meta(VAULT)?;
            let conflicts = reading::conflict_ids(c)?;
            let mut to_load = Vec::new();
            let guard = c
                .search_cache
                .inner
                .lock()
                .map_err(|_| Error::Unavailable("search cache".into()))?;
            for meta in &metas {
                let up_to_date = guard.vault.get(&meta.item).is_some_and(|cached| {
                    cached.revision == meta.revision
                        && cached.state == meta.state
                        && cached.conflict == meta.conflict
                });
                if !up_to_date {
                    to_load.push(meta.item.clone());
                }
            }
            Ok((metas, conflicts, to_load))
        })
        .await?;

    // Decrypt only new or changed items in bounded batches, releasing the client lock between chunks.
    for batch in missing_or_stale.chunks(64) {
        h.with(|c| {
            session.check(c)?;
            let mut decoded = Vec::with_capacity(batch.len());
            let mut removed = Vec::new();
            for item_id in batch {
                let Some(row) = c.workspace.store.head_object(item_id, VAULT)? else {
                    removed.push(item_id.clone());
                    continue;
                };
                let entry = c.vault_decode_row(&row)?;
                let doc = CachedVaultDoc::from_entry(entry, row.state, row.conflict);
                decoded.push((item_id.clone(), Arc::new(doc)));
            }
            if let Ok(mut guard) = c.search_cache.inner.lock() {
                for id in removed {
                    guard.vault.remove(&id);
                }
                for (id, doc) in decoded {
                    guard.vault.insert(id, doc);
                }
            }
            Ok(())
        })
        .await?;
    }

    // Prune deleted/removed heads and snapshot current docs.
    h.with(|c| {
        session.check(c)?;
        let live_ids: HashSet<&str> = metas.iter().map(|m| m.item.as_str()).collect();
        let mut guard = c
            .search_cache
            .inner
            .lock()
            .map_err(|_| Error::Unavailable("search cache".into()))?;
        guard.vault.retain(|id, _| live_ids.contains(id.as_str()));
        let docs = metas
            .iter()
            .filter_map(|m| guard.vault.get(&m.item).cloned())
            .collect();
        Ok((docs, conflicts))
    })
    .await
}

/// Compact per-message projection stored inside LDK-encrypted search buckets.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct MessageIndexEntry {
    pub(crate) seq: u64,
    pub(crate) account: String,
    pub(crate) created_at: u64,
    pub(crate) stored_at: u64,
    pub(crate) text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) file_name: Option<String>,
    #[serde(default)]
    pub(crate) searchable: bool,
}

impl Drop for MessageIndexEntry {
    fn drop(&mut self) {
        self.text.zeroize();
        if let Some(name) = &mut self.file_name {
            name.zeroize();
        }
    }
}

impl MessageIndexEntry {
    pub(crate) fn from_message(message: &Message) -> Self {
        let searchable =
            !message.amends() && !message.retracted && !message.hidden && !message.unreadable;
        Self {
            seq: message.seq,
            account: message.account.clone(),
            created_at: message.created_at,
            stored_at: message.stored_at,
            text: if searchable {
                message.text.clone()
            } else {
                String::new()
            },
            file_name: if searchable {
                message.file.as_ref().map(|f| f.name.clone())
            } else {
                None
            },
            searchable,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct MessageBucket {
    version: u8,
    entries: BTreeMap<u64, MessageIndexEntry>,
}

/// In-memory decoded message projection with lazily-prepared searchable fields.
pub(crate) struct CachedMessage {
    pub(crate) entry: MessageIndexEntry,
    pub(crate) prepared_text: PreparedText,
    pub(crate) prepared_file: Option<PreparedText>,
}

impl CachedMessage {
    fn from_entry(entry: MessageIndexEntry) -> Self {
        let prepared_text = if entry.searchable && !entry.text.is_empty() {
            PreparedText::new(&entry.text)
        } else {
            PreparedText::new("")
        };
        let prepared_file = if entry.searchable {
            entry.file_name.as_deref().map(PreparedText::new)
        } else {
            None
        };
        Self {
            entry,
            prepared_text,
            prepared_file,
        }
    }
}

#[derive(Default)]
struct ChannelMessageCache {
    buckets_loaded: bool,
    entries: BTreeMap<u64, Arc<CachedMessage>>,
}

fn bucket_id(seq: u64) -> u64 {
    seq / MSG_BUCKET_SIZE
}

fn bucket_key(channel: &str, bucket: u64) -> String {
    format!("{MSG_INDEX_PREFIX}{channel}:{bucket:012}")
}

impl Client {
    /// Invalidate alongside the SQLite write. The next read indexes the committed message,
    /// including when the surrounding transaction rolls back.
    pub(crate) fn invalidate_indexed_message(&self, channel: &str, seq: u64) -> Result<()> {
        if let Some(cache) = self
            .search_cache
            .inner
            .lock()
            .map_err(|_| Error::Unavailable("search cache".into()))?
            .messages
            .get_mut(channel)
        {
            cache.entries.remove(&seq);
        }
        self.workspace
            .store
            .delete_sealed(&bucket_key(channel, bucket_id(seq)))
    }

    /// Ensure all locally stored messages of `channel` are loaded into the unlocked search cache,
    /// using LDK-sealed buckets for fast reload and incrementally indexing any uncovered sequences.
    pub(crate) fn ensure_channel_search_index(
        &self,
        channel: &str,
    ) -> Result<Vec<Arc<CachedMessage>>> {
        let keys = self.keys()?;
        let msg_prefix = format!("{INBOX}{channel}:");

        // 1. Load existing LDK-sealed buckets once per unlocked session.
        let need_buckets = {
            let guard = self
                .search_cache
                .inner
                .lock()
                .map_err(|_| Error::Unavailable("search cache".into()))?;
            !guard
                .messages
                .get(channel)
                .is_some_and(|c| c.buckets_loaded)
        };
        if need_buckets {
            let b_prefix = format!("{MSG_INDEX_PREFIX}{channel}:");
            let mut loaded = BTreeMap::new();
            let mut cursor = String::new();
            loop {
                let page: Vec<(String, String)> =
                    self.workspace.store.sealed_after(&b_prefix, &cursor, 64)?;
                if page.is_empty() {
                    break;
                }
                for (k, sealed) in page {
                    cursor = k.clone();
                    if let Ok(plain) = self.workspace.open_record(keys, &k, &sealed)
                        && let Ok(bucket) = crate::codec::decode_local::<MessageBucket>(
                            &plain,
                            crate::workspace::MAX_PRIVATE,
                        )
                        && bucket.version == MSG_BUCKET_VERSION
                    {
                        for (seq, entry) in bucket.entries {
                            loaded.insert(seq, Arc::new(CachedMessage::from_entry(entry)));
                        }
                    }
                }
            }
            let mut guard = self
                .search_cache
                .inner
                .lock()
                .map_err(|_| Error::Unavailable("search cache".into()))?;
            let cache = guard.messages.entry(channel.to_string()).or_default();
            for (seq, msg) in loaded {
                cache.entries.entry(seq).or_insert(msg);
            }
            cache.buckets_loaded = true;
        }

        // 2. Compare against stored message keys and decode only missing sequences.
        let stored_keys = self.workspace.store.sealed_keys(&msg_prefix)?;
        let mut stored_seqs = Vec::with_capacity(stored_keys.len());
        for key in &stored_keys {
            if let Some(seq_str) = key.strip_prefix(&msg_prefix)
                && let Ok(seq) = seq_str.parse::<u64>()
            {
                stored_seqs.push(seq);
            }
        }

        let missing: Vec<u64> = {
            let guard = self
                .search_cache
                .inner
                .lock()
                .map_err(|_| Error::Unavailable("search cache".into()))?;
            let existing = guard.messages.get(channel);
            stored_seqs
                .iter()
                .copied()
                .filter(|seq| existing.is_none_or(|c| !c.entries.contains_key(seq)))
                .collect()
        };

        if !missing.is_empty() {
            let mut dirty_buckets: BTreeSet<u64> = BTreeSet::new();
            let mut newly_indexed = Vec::with_capacity(missing.len());
            for seq in missing {
                let name = format!("{msg_prefix}{seq:020}");
                if let Some(message) = self.workspace.private::<Message>(keys, &name)? {
                    dirty_buckets.insert(bucket_id(seq));
                    newly_indexed.push((
                        seq,
                        Arc::new(CachedMessage::from_entry(MessageIndexEntry::from_message(
                            &message,
                        ))),
                    ));
                }
            }
            // Merge into memory and collect full bucket snapshots to persist sealed under LDK.
            let buckets_to_write: Vec<(String, MessageBucket)> = {
                let mut guard = self
                    .search_cache
                    .inner
                    .lock()
                    .map_err(|_| Error::Unavailable("search cache".into()))?;
                let cache = guard.messages.entry(channel.to_string()).or_default();
                for (seq, msg) in newly_indexed {
                    cache.entries.insert(seq, msg);
                }
                dirty_buckets
                    .into_iter()
                    .map(|bid| {
                        let start = bid * MSG_BUCKET_SIZE;
                        let end = start.saturating_add(MSG_BUCKET_SIZE);
                        let mut entries = BTreeMap::new();
                        for (&seq, cached) in cache.entries.range(start..end) {
                            entries.insert(seq, cached.entry.clone());
                        }
                        (
                            bucket_key(channel, bid),
                            MessageBucket {
                                version: MSG_BUCKET_VERSION,
                                entries,
                            },
                        )
                    })
                    .collect()
            };
            // Persist sealed buckets in one transaction; ignore oversized edge cases without failing search.
            let _ = self.workspace.store.atomic(|_| {
                for (bkey, bucket) in &buckets_to_write {
                    let _ = self.workspace.put_private(keys, bkey, bucket);
                }
                Ok(())
            });
        }

        // Snapshot searchable entries newest-first for matching.
        let guard = self
            .search_cache
            .inner
            .lock()
            .map_err(|_| Error::Unavailable("search cache".into()))?;
        let Some(cache) = guard.messages.get(channel) else {
            return Ok(Vec::new());
        };
        Ok(cache
            .entries
            .values()
            .rev()
            .filter(|m| m.entry.searchable)
            .cloned()
            .collect())
    }

    /// Pure-Rust in-memory search across unlocked emails (cleared immediately on lock per SEC01).
    pub fn search_emails(
        &self,
        raw_query: &str,
        folder: Option<&str>,
        limit: usize,
    ) -> Result<Vec<EmailSearchHit>> {
        let query = Query::parse(raw_query);
        if query.is_empty() {
            let items = self.emails_list(folder)?;
            return Ok(items
                .into_iter()
                .take(limit.max(1))
                .map(|summary| EmailSearchHit {
                    summary,
                    subject_spans: Vec::new(),
                    match_field: None,
                    match_value: None,
                    score: 1,
                })
                .collect());
        }

        let docs: Vec<Arc<CachedEmailDoc>> = {
            let cached = self
                .search_cache
                .inner
                .lock()
                .map_err(|_| Error::Unavailable("search cache".into()))?
                .emails
                .clone();
            match cached {
                Some(list) => list,
                None => {
                    let list: Vec<Arc<CachedEmailDoc>> = self
                        .emails_list(None)?
                        .into_iter()
                        .map(|s| Arc::new(CachedEmailDoc::from_summary(s)))
                        .collect();
                    self.search_cache
                        .inner
                        .lock()
                        .map_err(|_| Error::Unavailable("search cache".into()))?
                        .emails = Some(list.clone());
                    list
                }
            }
        };

        let mut hits: Vec<EmailSearchHit> = docs
            .iter()
            .filter(|d| folder.is_none_or(|f| d.summary.folder == f))
            .filter_map(|d| d.matches(&query))
            .collect();
        hits.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| b.summary.date_ms.cmp(&a.summary.date_ms))
        });
        hits.truncate(limit.max(1));
        Ok(hits)
    }
}
