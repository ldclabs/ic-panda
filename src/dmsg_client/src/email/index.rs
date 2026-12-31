//! The open mail headers of the unlocked workspace. Lists, counts, threads and
//! search read them here; a write replaces its own row instead of dropping all.
use super::*;
use crate::{
    search::matcher::{PreparedText, Query, highlight_spans},
    workspace::unreadable,
};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use zeroize::Zeroize;

/// One message's headers, with what threads and search derive from them.
pub(crate) struct Header {
    pub(super) summary: EmailMessageSummary,
    pub(super) links: Vec<String>,
    /// Sent Cc/Bcc belong to the correspondence graph, never the list or search projection.
    sent_copies: Vec<String>,
    pub(super) sender_proven: bool,
    pub(super) body_cached: bool,
    /// Subject, sender, receiving address, recipients and snippet, prepared by
    /// the first search that reaches this row.
    texts: OnceLock<[PreparedText; 5]>,
}

impl Drop for Header {
    fn drop(&mut self) {
        let s = &mut self.summary;
        s.subject.zeroize();
        s.snippet.zeroize();
        s.from.zeroize();
        s.to.zeroize();
        s.rcpt_to.zeroize();
        s.mail_from.zeroize();
        if let Some(guard) = &mut s.mail_guard {
            guard.zeroize();
        }
        self.links.zeroize();
        self.sent_copies.zeroize();
    }
}

impl Header {
    fn new(summary: EmailMessageSummary, links: Vec<String>) -> Self {
        Self {
            summary,
            links,
            sent_copies: Vec::new(),
            sender_proven: false,
            body_cached: false,
            texts: OnceLock::new(),
        }
    }

    fn from_item(item: &CachedEmailItem) -> Self {
        let mut header = Self::new(item.summary.clone(), item.thread_links());
        header.sender_proven = guard::transport_auth(item).proves_author();
        header.body_cached = item.body_cached;
        if header.summary.source == "sent" {
            header
                .sent_copies
                .extend(item.cc.iter().chain(&item.bcc).cloned());
        }
        header
    }

    fn incoming_name(&self) -> Option<mail_model::links::ParsedSender> {
        let s = &self.summary;
        if !self.sender_proven
            || matches!(s.folder.as_str(), "screener" | "trash")
            || s.mail_guard
                .as_ref()
                .is_some_and(|g| g.has_phishing_warning() || g.spam.flagged)
            || !s.from.contains('<')
        {
            return None;
        }
        let parsed = mail_model::links::parse_sender(&s.from);
        (!is_shared_relay_address(&parsed.address)).then_some(parsed)
    }

    fn matches(&self, query: &Query) -> Option<EmailSearchHit> {
        let s = &self.summary;
        let texts = self.texts.get_or_init(|| {
            [
                PreparedText::new(&s.subject),
                PreparedText::new(&s.from),
                PreparedText::new(s.rcpt_to.as_deref().unwrap_or("")),
                PreparedText::new(&s.to.join(", ")),
                PreparedText::new(&s.snippet),
            ]
        });
        let found = query.match_prepared_fields(&[
            ("subject", 100, &texts[0]),
            ("from", 92, &texts[1]),
            ("rcpt_to", 85, &texts[2]),
            ("to", 80, &texts[3]),
            ("snippet", 60, &texts[4]),
        ])?;
        let subject_spans = if found.field_ranges[0].is_empty() {
            Vec::new()
        } else {
            highlight_spans(&s.subject, &found.field_ranges[0])
        };
        let (match_field, match_value) = match found.matched_field {
            Some("from") => (Some("from".into()), Some(s.from.clone())),
            Some("rcpt_to") => (Some("rcpt_to".into()), s.rcpt_to.clone()),
            Some("to") => (Some("to".into()), Some(s.to.join(", "))),
            Some("snippet") => (Some("snippet".into()), Some(s.snippet.clone())),
            _ => (None, None),
        };
        Some(EmailSearchHit {
            summary: s.clone(),
            subject_spans,
            match_field,
            match_value,
            score: found.score,
        })
    }
}

/// One count per (address, person key), so deleting one message cannot erase a name still in use.
#[derive(Default)]
struct Names(BTreeMap<String, BTreeMap<String, usize>>);

impl Names {
    fn update(&mut self, sender: &mail_model::links::ParsedSender, adding: bool) {
        if sender.address.is_empty() || sender.display_name.is_empty() {
            return;
        }
        let Some(key) = mail_model::person_key(&sender.display_name) else {
            return;
        };
        if adding {
            let names = self.0.entry(sender.address.clone()).or_default();
            *names.entry(key).or_default() += 1;
        } else if let Some(names) = self.0.get_mut(&sender.address)
            && let Some(count) = names.get_mut(&key)
        {
            *count -= 1;
            if *count == 0
                && let Some((mut name, _)) = names.remove_entry(&key)
            {
                name.zeroize();
            }
            if names.is_empty()
                && let Some((mut address, _)) = self.0.remove_entry(&sender.address)
            {
                address.zeroize();
            }
        }
    }
}

impl Drop for Names {
    fn drop(&mut self) {
        for (mut address, names) in std::mem::take(&mut self.0) {
            address.zeroize();
            for mut name in names.into_keys() {
                name.zeroize();
            }
        }
    }
}

struct Rows {
    by_id: BTreeMap<String, Header>,
    /// The messages that carry each conversation link.
    by_link: BTreeMap<String, BTreeSet<String>>,
    /// Reference-counted normalized external recipients of Sent copies (O(1) correspondent trust).
    sent_recipients: BTreeMap<String, usize>,
    /// Reference-counted registrable domains of Sent copies (O(K) BEC lookalike protection).
    sent_domains: BTreeMap<String, usize>,
    outgoing_names: Names,
    incoming_names: Names,
    /// Private letters from before email, once read. Unlike mail they seldom change.
    letters: Option<Vec<Header>>,
    /// A rolled back commit may have taken a change made here with it.
    rollbacks: u64,
}

impl Drop for Rows {
    fn drop(&mut self) {
        for (mut link, _) in std::mem::take(&mut self.by_link) {
            link.zeroize();
        }
        for (mut addr, _) in std::mem::take(&mut self.sent_recipients) {
            addr.zeroize();
        }
        for (mut dom, _) in std::mem::take(&mut self.sent_domains) {
            dom.zeroize();
        }
    }
}

impl Rows {
    fn insert(&mut self, id: &str, header: Header) {
        self.remove(id);
        for link in &header.links {
            self.by_link
                .entry(link.clone())
                .or_default()
                .insert(id.into());
        }
        if header.summary.source == "sent" {
            for raw_to in header.summary.to.iter().chain(&header.sent_copies) {
                let parsed = mail_model::links::parse_sender(raw_to);
                self.outgoing_names.update(&parsed, true);
                if !parsed.address.is_empty() {
                    *self.sent_recipients.entry(parsed.address).or_default() += 1;
                }
                if !parsed.registrable.is_empty() {
                    *self.sent_domains.entry(parsed.registrable).or_default() += 1;
                }
            }
        } else if let Some(sender) = header.incoming_name() {
            self.incoming_names.update(&sender, true);
        }
        self.by_id.insert(id.into(), header);
    }

    fn remove(&mut self, id: &str) {
        // Such a row hides the private letter it came from.
        if id.starts_with("legacy") {
            self.letters = None;
        }
        let Some(old) = self.by_id.remove(id) else {
            return;
        };
        if old.summary.source == "sent" {
            for raw_to in old.summary.to.iter().chain(&old.sent_copies) {
                let parsed = mail_model::links::parse_sender(raw_to);
                self.outgoing_names.update(&parsed, false);
                if !parsed.address.is_empty()
                    && let Some(cnt) = self.sent_recipients.get_mut(&parsed.address)
                {
                    *cnt = cnt.saturating_sub(1);
                    if *cnt == 0
                        && let Some((mut k, _)) = self.sent_recipients.remove_entry(&parsed.address)
                    {
                        k.zeroize();
                    }
                }
                if !parsed.registrable.is_empty()
                    && let Some(cnt) = self.sent_domains.get_mut(&parsed.registrable)
                {
                    *cnt = cnt.saturating_sub(1);
                    if *cnt == 0
                        && let Some((mut k, _)) =
                            self.sent_domains.remove_entry(&parsed.registrable)
                    {
                        k.zeroize();
                    }
                }
            }
        } else if let Some(sender) = old.incoming_name() {
            self.incoming_names.update(&sender, false);
        }
        for link in &old.links {
            if let Some(ids) = self.by_link.get_mut(link) {
                ids.remove(id);
                if ids.is_empty() {
                    self.by_link.remove(link);
                }
            }
        }
    }
}

/// Reads one message's conversation without going through the whole mailbox.
pub(super) struct Links<'a>(&'a Rows);

impl<'a> Links<'a> {
    pub(super) fn row(&self, id: &str) -> Option<&'a Header> {
        self.0.by_id.get(id)
    }

    pub(super) fn carrying(&self, link: &str) -> impl Iterator<Item = &'a Header> {
        let rows = self.0;
        rows.by_link
            .get(link)
            .into_iter()
            .flatten()
            .filter_map(|id| rows.by_id.get(id))
    }
}

/// The rows, read on first use after an unlock and dropped by a lock.
#[derive(Default)]
pub(crate) struct EmailIndex(Mutex<Option<Rows>>);

impl EmailIndex {
    fn rows(&self) -> MutexGuard<'_, Option<Rows>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn clear(&self) {
        *self.rows() = None;
    }

    #[cfg(test)]
    pub(super) fn is_open(&self) -> bool {
        self.rows().is_some()
    }

    /// Read the private letters again on the next look.
    pub(crate) fn forget_letters(&self) {
        if let Some(rows) = self.rows().as_mut() {
            rows.letters = None;
        }
    }

    /// Follow a write of this message; `None` for a deletion.
    pub(super) fn put(&self, rollbacks: u64, id: &str, item: Option<&CachedEmailItem>) {
        let mut guard = self.rows();
        match guard.as_mut() {
            Some(rows) if rows.rollbacks == rollbacks => match item {
                Some(item) => rows.insert(id, Header::from_item(item)),
                None => rows.remove(id),
            },
            _ => *guard = None,
        }
    }
}

/// Automated notification or bounce addresses that write under many different people's names.
fn is_shared_relay_address(address: &str) -> bool {
    let local = address.rsplit_once('@').map_or(address, |(l, _)| l);
    ["noreply", "no-reply", "donotreply", "do-not-reply"]
        .iter()
        .any(|pat| local.contains(pat))
        || matches!(
            local,
            "notifications"
                | "notification"
                | "notify"
                | "alert"
                | "alerts"
                | "bounce"
                | "bounces"
                | "mailer-daemon"
                | "postmaster"
                | "bot"
        )
}

/// Newest first.
fn by_date(a: &EmailMessageSummary, b: &EmailMessageSummary) -> std::cmp::Ordering {
    b.date_ms
        .cmp(&a.date_ms)
        .then_with(|| a.email_id.cmp(&b.email_id))
}

impl Client {
    /// Read the open headers, native mail only. `read` must not write mail.
    pub(super) fn with_headers<T>(
        &self,
        read: impl FnOnce(&BTreeMap<String, Header>) -> T,
    ) -> Result<T> {
        self.with_rows(|rows| read(&rows.by_id))
    }

    pub(super) fn with_links<T>(&self, read: impl FnOnce(Links<'_>) -> T) -> Result<T> {
        self.with_rows(|rows| read(Links(rows)))
    }

    /// Snapshot normalized Sent recipients and registrable domains from the open header index.
    pub(super) fn sent_correspondents(&self) -> Result<(BTreeSet<String>, BTreeSet<String>)> {
        self.with_rows(|rows| {
            Ok((
                rows.sent_recipients.keys().cloned().collect(),
                rows.sent_domains.keys().cloned().collect(),
            ))
        })?
    }

    /// The names that these correspondents go by in the open headers, each with its address.
    /// Outgoing headers reflect whom the owner addressed; incoming headers require proven sender
    /// authentication outside Screener/Trash and exclude shared notification relays.
    pub(super) fn names_used_by(
        &self,
        contacts: &BTreeSet<String>,
        recipients: &BTreeSet<String>,
    ) -> Result<Vec<(String, String)>> {
        self.with_rows(|rows| {
            let mut names = Vec::new();
            for address in contacts.union(recipients) {
                if let Some(sent) = rows.outgoing_names.0.get(address) {
                    names.extend(sent.keys().map(|key| (key.clone(), address.clone())));
                }
                // Many different writers behind one address usually means a shared relay.
                if let Some(received) = rows.incoming_names.0.get(address)
                    && received.len() <= 2
                {
                    names.extend(received.keys().map(|key| (key.clone(), address.clone())));
                }
            }
            names
        })
    }

    fn with_rows<T>(&self, read: impl FnOnce(&mut Rows) -> T) -> Result<T> {
        self.migrate_email_cache()?;
        self.keys()?;
        let rollbacks = self.workspace.store.mail_rollbacks();
        let mut guard = self.email_index.rows();
        if guard
            .as_ref()
            .is_none_or(|rows| rows.rollbacks != rollbacks)
        {
            let mut rows = Rows {
                by_id: BTreeMap::new(),
                by_link: BTreeMap::new(),
                sent_recipients: BTreeMap::new(),
                sent_domains: BTreeMap::new(),
                outgoing_names: Names::default(),
                incoming_names: Names::default(),
                letters: None,
                rollbacks,
            };
            for key in self.workspace.store.sealed_keys(EMAIL_ITEM_PREFIX)? {
                let id = &key[EMAIL_ITEM_PREFIX.len()..];
                match self.load_cached_email(id) {
                    Ok(Some(item)) => rows.insert(id, Header::from_item(&item)),
                    Ok(None) => {}
                    Err(error) if unreadable(&error) => {}
                    Err(error) => return Err(error),
                }
            }
            *guard = Some(rows);
        }
        Ok(read(guard.as_mut().expect("filled above")))
    }

    /// Migrated private letters that no native message replaced.
    fn legacy_headers(&self) -> Result<Vec<EmailMessageSummary>> {
        let open = self.with_rows(|rows| {
            let letters = rows.letters.as_ref()?;
            Some(
                letters
                    .iter()
                    .map(|letter| letter.summary.clone())
                    .collect(),
            )
        })?;
        if let Some(letters) = open {
            return Ok(letters);
        }
        let mut letters = self.projected_legacy_letters()?;
        let mut seen = BTreeSet::new();
        self.with_rows(|rows| {
            letters.retain(|letter| {
                !rows.by_id.contains_key(&letter.email_id) && seen.insert(letter.email_id.clone())
            });
            rows.letters = Some(
                letters
                    .iter()
                    .map(|letter| Header::new(letter.clone(), Vec::new()))
                    .collect(),
            );
        })?;
        Ok(letters)
    }

    /// The newest `limit` messages of a folder, or of the whole mailbox,
    /// including migrated read-only private letters.
    pub fn emails_list(
        &self,
        folder: Option<&str>,
        limit: usize,
    ) -> Result<Vec<EmailMessageSummary>> {
        self.emails_list_filtered(folder, None, limit, None)
    }

    /// As [`Self::emails_list`], appending the reader's selected header if it
    /// still belongs to this folder but falls outside the requested page.
    pub fn emails_list_including(
        &self,
        folder: Option<&str>,
        limit: usize,
        selected: Option<&str>,
    ) -> Result<Vec<EmailMessageSummary>> {
        self.emails_list_filtered(folder, None, limit, selected)
    }

    /// As [`Self::emails_list_including`], optionally filtering `inbox` messages by effective
    /// Inbox category (`"all"` or `None` returns the full folder).
    pub fn emails_list_filtered(
        &self,
        folder: Option<&str>,
        category: Option<&str>,
        limit: usize,
        selected: Option<&str>,
    ) -> Result<Vec<EmailMessageSummary>> {
        let wanted_cat = categories::parse_category_filter(category)?;
        let prefs = self.mail_category_prefs_or_default();
        let legacy = self.legacy_headers()?;
        self.with_headers(|rows| {
            let mut found: Vec<(&EmailMessageSummary, bool)> = rows
                .values()
                .map(|row| (&row.summary, row.sender_proven))
                .chain(legacy.iter().map(|s| (s, true)))
                .filter(|(s, _)| folder.is_none_or(|f| s.folder == f))
                .filter(|(s, proven)| {
                    wanted_cat.is_none_or(|target| {
                        s.folder == "inbox"
                            && categories::resolve_category(s, *proven, &prefs).0 == target
                    })
                })
                .collect();
            let mut extra = None;
            if limit < found.len() {
                // Order only what is shown.
                found.select_nth_unstable_by(limit, |(a, _), (b, _)| by_date(a, b));
                if let Some(id) = selected {
                    extra = found[limit..]
                        .iter()
                        .copied()
                        .find(|(s, _)| s.email_id == id);
                }
                found.truncate(limit);
            }
            found.sort_unstable_by(|(a, _), (b, _)| by_date(a, b));
            found
                .into_iter()
                .chain(extra)
                .map(|(s, proven)| {
                    let mut out = s.clone();
                    categories::decorate_summary(&mut out, proven, &prefs);
                    out
                })
                .collect()
        })
    }

    /// Return folder, unread, and per-category Inbox counts across all local and migrated emails.
    /// Excludes self-authored and blocked-account entries from unread counts.
    pub fn email_counts(&self) -> Result<EmailFolderCounts> {
        let prefs = self.mail_category_prefs_or_default();
        let enabled_categories = prefs.enabled_categories();
        let mut inbox_categories = BTreeMap::new();
        for &cat in &enabled_categories {
            inbox_categories.insert(cat.as_str().to_owned(), EmailCategoryCount::default());
        }
        let mut counts = EmailFolderCounts {
            automation: self.mail_automation()?,
            categories_enabled: prefs.is_enabled(),
            enabled_categories,
            category_rules_count: prefs.active_sender_rule_count(),
            inbox_categories,
            ..Default::default()
        };
        (counts.pending_marks, counts.conflicting_marks) = self.email_patch_counts()?;
        let me = self.account()?.id.to_string();
        let blocked = self.blocked_account_set()?;
        let legacy = self.legacy_headers()?;
        self.with_headers(|rows| {
            for (item, proven) in rows
                .values()
                .map(|row| (&row.summary, row.sender_proven))
                .chain(legacy.iter().map(|s| (s, true)))
            {
                match item.folder.as_str() {
                    "inbox" => {
                        let unread = usize::from(item.is_inbox_unread(&me, &blocked));
                        counts.inbox += 1;
                        counts.inbox_unread += unread;
                        let (effective, _, _) = categories::resolve_category(item, proven, &prefs);
                        let bucket = counts
                            .inbox_categories
                            .entry(effective.as_str().to_owned())
                            .or_default();
                        bucket.total += 1;
                        bucket.unread += unread;
                    }
                    "screener" => counts.screener += 1,
                    "sent" => counts.sent += 1,
                    "archive" => counts.archive += 1,
                    "trash" => counts.trash += 1,
                    _ => {}
                }
            }
        })?;
        Ok(counts)
    }

    /// Search subjects, senders, recipients and snippets of the open headers;
    /// an empty query lists the newest messages.
    ///
    /// # Errors
    /// Refuses a locked workspace.
    pub fn search_emails(
        &self,
        raw_query: &str,
        folder: Option<&str>,
        limit: usize,
    ) -> Result<Vec<EmailSearchHit>> {
        let limit = limit.max(1);
        let query = Query::parse(raw_query);
        if query.is_empty() {
            return Ok(self
                .emails_list(folder, limit)?
                .into_iter()
                .map(|summary| EmailSearchHit {
                    summary,
                    subject_spans: Vec::new(),
                    match_field: None,
                    match_value: None,
                    score: 1,
                })
                .collect());
        }
        let prefs = self.mail_category_prefs_or_default();
        let legacy: Vec<Header> = self
            .legacy_headers()?
            .into_iter()
            .map(|summary| {
                let mut h = Header::new(summary, Vec::new());
                h.sender_proven = true;
                h
            })
            .collect();
        let mut hits: Vec<EmailSearchHit> = self.with_headers(|rows| {
            rows.values()
                .chain(&legacy)
                .filter(|row| folder.is_none_or(|f| row.summary.folder == f))
                .filter_map(|row| {
                    let mut hit = row.matches(&query)?;
                    categories::decorate_summary(&mut hit.summary, row.sender_proven, &prefs);
                    Some(hit)
                })
                .collect()
        })?;
        hits.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| by_date(&a.summary, &b.summary))
        });
        hits.truncate(limit);
        Ok(hits)
    }
}
