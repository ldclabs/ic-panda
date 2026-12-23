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
        self.links.zeroize();
    }
}

impl Header {
    fn new(summary: EmailMessageSummary, links: Vec<String>) -> Self {
        Self {
            summary,
            links,
            texts: OnceLock::new(),
        }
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

struct Rows {
    by_id: BTreeMap<String, Header>,
    /// A rolled back commit may have taken a change made here with it.
    rollbacks: u64,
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

    /// Follow a write of this message; `None` for a deletion.
    pub(super) fn put(&self, rollbacks: u64, id: &str, item: Option<&CachedEmailItem>) {
        let mut guard = self.rows();
        match guard.as_mut() {
            Some(rows) if rows.rollbacks == rollbacks => match item {
                Some(item) => {
                    let header = Header::new(item.summary.clone(), item.thread_links());
                    rows.by_id.insert(id.into(), header);
                }
                None => {
                    rows.by_id.remove(id);
                }
            },
            _ => *guard = None,
        }
    }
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
        self.migrate_email_cache()?;
        self.keys()?;
        let rollbacks = self.workspace.store.rollbacks();
        let mut guard = self.email_index.rows();
        if guard
            .as_ref()
            .is_none_or(|rows| rows.rollbacks != rollbacks)
        {
            let mut by_id = BTreeMap::new();
            for key in self.workspace.store.sealed_keys(EMAIL_ITEM_PREFIX)? {
                let id = &key[EMAIL_ITEM_PREFIX.len()..];
                match self.load_cached_email(id) {
                    Ok(Some(item)) => {
                        let links = item.thread_links();
                        by_id.insert(id.to_owned(), Header::new(item.summary, links));
                    }
                    Ok(None) => {}
                    Err(error) if unreadable(&error) => {}
                    Err(error) => return Err(error),
                }
            }
            *guard = Some(Rows { by_id, rollbacks });
        }
        Ok(read(&guard.as_ref().expect("filled above").by_id))
    }

    /// Migrated private letters that no native message replaced.
    fn legacy_headers(&self) -> Result<Vec<EmailMessageSummary>> {
        let mut letters = self.projected_legacy_letters()?;
        if !letters.is_empty() {
            let mut seen = BTreeSet::new();
            self.with_headers(|rows| {
                letters.retain(|letter| {
                    !rows.contains_key(&letter.email_id) && seen.insert(letter.email_id.clone())
                });
            })?;
        }
        Ok(letters)
    }

    /// The newest `limit` messages of a folder, or of the whole mailbox,
    /// including migrated read-only private letters.
    pub fn emails_list(
        &self,
        folder: Option<&str>,
        limit: usize,
    ) -> Result<Vec<EmailMessageSummary>> {
        self.emails_list_including(folder, limit, None)
    }

    /// As [`Self::emails_list`], appending the reader's selected header if it
    /// still belongs to this folder but falls outside the requested page.
    pub fn emails_list_including(
        &self,
        folder: Option<&str>,
        limit: usize,
        selected: Option<&str>,
    ) -> Result<Vec<EmailMessageSummary>> {
        let legacy = self.legacy_headers()?;
        self.with_headers(|rows| {
            let mut found: Vec<&EmailMessageSummary> = rows
                .values()
                .map(|row| &row.summary)
                .chain(&legacy)
                .filter(|s| folder.is_none_or(|f| s.folder == f))
                .collect();
            let mut extra = None;
            if limit < found.len() {
                // Order only what is shown.
                found.select_nth_unstable_by(limit, |a, b| by_date(a, b));
                if let Some(id) = selected {
                    extra = found[limit..].iter().copied().find(|s| s.email_id == id);
                }
                found.truncate(limit);
            }
            found.sort_unstable_by(|a, b| by_date(a, b));
            found.into_iter().chain(extra).cloned().collect()
        })
    }

    /// Return folder and unread counts across all local and migrated emails.
    /// Excludes self-authored and blocked-account entries from `inbox_unread`.
    pub fn email_counts(&self) -> Result<EmailFolderCounts> {
        let mut counts = EmailFolderCounts {
            automation: self.mail_automation()?,
            ..Default::default()
        };
        (counts.pending_marks, counts.conflicting_marks) = self.email_patch_counts()?;
        let me = self.account()?.id.to_string();
        let blocked = self.blocked_account_set()?;
        let legacy = self.legacy_headers()?;
        self.with_headers(|rows| {
            for item in rows.values().map(|row| &row.summary).chain(&legacy) {
                match item.folder.as_str() {
                    "inbox" => {
                        counts.inbox += 1;
                        counts.inbox_unread += usize::from(item.is_inbox_unread(&me, &blocked));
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
        let legacy: Vec<Header> = self
            .legacy_headers()?
            .into_iter()
            .map(|summary| Header::new(summary, Vec::new()))
            .collect();
        let mut hits: Vec<EmailSearchHit> = self.with_headers(|rows| {
            rows.values()
                .chain(&legacy)
                .filter(|row| folder.is_none_or(|f| row.summary.folder == f))
                .filter_map(|row| row.matches(&query))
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
