//! Client integration for `mail_model`: correspondent trust oracle, `VRK_g`-encrypted
//! CRDT online learner sync (`kind = "mail_guard"`), privacy-alias profiling, and evaluation.

use super::*;
use crate::content::record as decode_object_row;
use mail_model::{
    AliasDomainProfile, AttachmentMeta, CorrespondentOracle, DomainLook, FeedbackLabel,
    FeedbackLookup, FeedbackRecord, GuardMessage, GuardVerdict, MAIL_GUARD_STATE_FORMAT,
    MailGuardStateV1, MessageSource, TransportAuth, derive_guard_salt, evaluate, extract_message,
    extract_online_sketch,
    links::{parse_sender, registrable_domain},
    online::{MAX_DOMAINS_PER_ALIAS, MAX_RECENT_FEEDBACK, MAX_TRACKED_ALIASES, MAX_VOTES},
    person_key,
};
use serde_json::{Value, json};
use std::collections::HashSet;

/// Synced encrypted content kind for per-account `MailGuardStateV1` in `AccountDO`'s `vault` lane.
pub const MAIL_GUARD_KIND: &str = "mail_guard";

/// Local LDK mirror key keeping passive alias observations and offline edits even during rekey windows.
const LOCAL_GUARD_MIRROR_KEY: &str = "mail-guard-local-v1";

/// When votes were last learned that no sync pass has uploaded yet. It makes one start soon.
pub(crate) const MAIL_GUARD_STAGED: &str = "mail-guard-staged";

#[derive(Clone, Debug, Serialize, Deserialize)]
struct LocalGuardMirror {
    state: MailGuardStateV1,
    #[serde(default)]
    pending_sync: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base_rev: Option<String>,
}

/// Deterministic 64-hex object ID for the account's synced `MailGuardStateV1`.
pub fn mail_guard_object(account: &str) -> String {
    hex::encode(*sha256(&canonical(&("dmsg/mail-guard-state/1", account))))
}

pub(super) struct WorkspaceCorrespondents {
    trusted_contacts: BTreeSet<String>,
    sent_recipients: BTreeSet<String>,
    known_domains: Vec<DomainLook>,
    /// Addresses of the people behind them, by [`person_key`].
    people: BTreeMap<String, BTreeSet<String>>,
}

impl WorkspaceCorrespondents {
    /// `names` pairs normalized person keys with their addresses.
    pub(super) fn new(
        trusted_contacts: BTreeSet<String>,
        sent_recipients: BTreeSet<String>,
        known_domains: BTreeSet<String>,
        names: Vec<(String, String)>,
    ) -> Self {
        let mut people: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
        for (key, address) in names {
            people.entry(key).or_default().insert(address);
        }
        Self {
            trusted_contacts,
            sent_recipients,
            known_domains: known_domains
                .into_iter()
                .map(|domain| DomainLook::new(&Zeroizing::new(domain)))
                .collect(),
            people,
        }
    }
}

impl Drop for WorkspaceCorrespondents {
    fn drop(&mut self) {
        for mut s in std::mem::take(&mut self.trusted_contacts) {
            zeroize::Zeroize::zeroize(&mut s);
        }
        for mut s in std::mem::take(&mut self.sent_recipients) {
            zeroize::Zeroize::zeroize(&mut s);
        }
        for (mut name, addresses) in std::mem::take(&mut self.people) {
            zeroize::Zeroize::zeroize(&mut name);
            for mut address in addresses {
                zeroize::Zeroize::zeroize(&mut address);
            }
        }
    }
}

impl CorrespondentOracle for WorkspaceCorrespondents {
    fn is_trusted_contact(&self, normalized_addr: &str) -> bool {
        self.trusted_contacts.contains(normalized_addr)
    }

    fn is_previous_correspondent(&self, normalized_addr: &str) -> bool {
        self.sent_recipients.contains(normalized_addr)
    }

    fn find_lookalike_correspondent_domain(&self, sender_reg_domain: &str) -> Option<String> {
        let sender = DomainLook::new(sender_reg_domain);
        let known = &self.known_domains;
        if known.iter().any(|known| known.domain() == sender.domain()) {
            return None;
        }
        let imitated = known.iter().find(|known| sender.imitates(known))?;
        Some(imitated.domain().to_owned())
    }

    fn addresses_of_person(&self, person_key: &str) -> Vec<String> {
        self.people
            .get(person_key)
            .into_iter()
            .flatten()
            .cloned()
            .collect()
    }
}

/// Correspondent index and learner state loaded once for a batch of evaluations.
pub(super) struct GuardContext {
    oracle: WorkspaceCorrespondents,
    state: MailGuardStateV1,
    salt: [u8; 16],
    alias_changed: bool,
    retracted_allowed_ids: Vec<String>,
}

impl GuardContext {
    /// Evaluate a received email item (`None` for outgoing `sent` copies).
    /// Record passive alias history only on the first complete body evaluation.
    pub(super) fn evaluate(
        &mut self,
        item: &CachedEmailItem,
        body: Option<&CachedEmailBody>,
        record_passive_alias: bool,
    ) -> Option<GuardVerdict> {
        let s = &item.summary;
        if !is_received(s) {
            return None;
        }
        let mut verdict = evaluate_for_item(&self.state, &self.salt, &self.oracle, item, body);
        // If Screener previously allowed a header-only item before body download, retract its
        // `Allowed` ham contribution immediately once the full body reveals phishing indicators.
        if body.is_some()
            && verdict.has_phishing_warning()
            && self.state.lookup_feedback(&self.salt, &s.email_id)
                == FeedbackLookup::Active(FeedbackLabel::Allowed)
            && apply_feedback_for_item(&mut self.state, &self.salt, 0, None, item, body)
        {
            self.retracted_allowed_ids.push(s.email_id.clone());
            verdict = evaluate_for_item(&self.state, &self.salt, &self.oracle, item, body);
        }

        // Passively record approved inbox deliveries to dedicated privacy aliases in the local LDK mirror
        // (zero background cloud upload traffic).
        if record_passive_alias
            && body.is_some()
            && s.folder == "inbox"
            && s.source == "smtp_inbound"
            && !verdict.has_phishing_warning()
            && !verdict.spam.flagged
            && item
                .auth_results
                .as_ref()
                .and_then(|a| {
                    a["author_pass"]
                        .as_bool()
                        .or_else(|| a["dmarc_pass"].as_bool())
                })
                .or(s.dmarc_pass)
                == Some(true)
        {
            let before_profiles = self.state.alias_profiles.clone();
            approve_alias_sender(&mut self.state, &self.salt, s);
            self.alias_changed |= self.state.alias_profiles != before_profiles;
        }

        Some(verdict)
    }
}

fn is_received(s: &EmailMessageSummary) -> bool {
    s.source != "sent" && s.folder != "sent" && s.source != "legacy_letter"
}

/// Expect the sender's domain from now on at the privacy alias this approved message went to.
fn approve_alias_sender(state: &mut MailGuardStateV1, salt: &[u8; 16], s: &EmailMessageSummary) {
    if let Some(alias) = s.rcpt_to.as_deref() {
        state.record_approved_alias_domain(salt, alias, &parse_sender(&s.from).registrable);
    }
}

impl Client {
    /// Load the correspondent index and learner state shared by a batch of evaluations.
    pub(super) fn guard_context(&self) -> Result<GuardContext> {
        let oracle = self.build_correspondent_oracle()?;
        // An unavailable learner must not prevent receiving mail or scanning its contents.
        let (state, salt) = match self.load_mail_guard_state() {
            Ok(snapshot) => snapshot,
            Err(_) => (MailGuardStateV1::default(), self.mail_guard_identity()?.1),
        };
        Ok(GuardContext {
            oracle,
            state,
            salt,
            alias_changed: false,
            retracted_allowed_ids: Vec::new(),
        })
    }

    /// Persist retracted Screener `Allowed` votes and passive alias observations gathered by `ctx`.
    pub(super) fn save_guard_context(&self, ctx: &mut GuardContext) {
        let retracted = std::mem::take(&mut ctx.retracted_allowed_ids);
        let alias_changed = std::mem::take(&mut ctx.alias_changed);
        if !retracted.is_empty() {
            let (mut latest, salt) = self
                .load_mail_guard_state()
                .unwrap_or_else(|_| (ctx.state.clone(), ctx.salt));
            let empty_sketch = mail_model::SketchFeatures::default();
            for email_id in &retracted {
                if latest.lookup_feedback(&salt, email_id)
                    == FeedbackLookup::Active(FeedbackLabel::Allowed)
                {
                    latest.apply_feedback(&salt, email_id, 0, None, &empty_sketch);
                }
            }
            if alias_changed {
                latest.merge_alias_profiles(&ctx.state.alias_profiles);
            }
            let _ = self.persist_mail_guard_state(&latest);
            return;
        }
        if alias_changed {
            // Feedback can change between chunks of the same sync page. Only update the
            // alias profiles in the latest mirror, leaving any pending edits intact.
            let mut mirror = self
                .load_local_guard_mirror()
                .unwrap_or_else(|| LocalGuardMirror {
                    state: ctx.state.clone(),
                    pending_sync: false,
                    base_rev: None,
                });
            mirror.state.merge_alias_profiles(&ctx.state.alias_profiles);
            if let Ok(keys) = self.keys() {
                let _ = self
                    .workspace
                    .put_private(keys, LOCAL_GUARD_MIRROR_KEY, &mirror);
            }
        }
    }

    fn mail_guard_identity(&self) -> Result<(String, [u8; 16])> {
        let id = self.content_id()?.to_string();
        let salt = derive_guard_salt(id.as_bytes());
        Ok((id, salt))
    }

    fn load_local_guard_mirror(&self) -> Option<LocalGuardMirror> {
        let keys = self.keys().ok()?;
        if let Ok(Some(mirror)) = self
            .workspace
            .private::<LocalGuardMirror>(keys, LOCAL_GUARD_MIRROR_KEY)
            && mirror.state.validate().is_ok()
        {
            return Some(mirror);
        }
        // Backward compatibility with early un-wrapped `MailGuardStateV1` mirror entries.
        self.workspace
            .private::<MailGuardStateV1>(keys, LOCAL_GUARD_MIRROR_KEY)
            .ok()
            .flatten()
            .filter(|s| s.validate().is_ok())
            .map(|state| LocalGuardMirror {
                state,
                pending_sync: false,
                base_rev: None,
            })
    }

    fn open_guard_state(&self, row: &crate::store::ObjectRow) -> Result<MailGuardStateV1> {
        let object = decode_object_row(row)?;
        let plain = object.open(self.environment(), self.roots()?)?;
        decode_guard_state(&plain)
    }

    /// Read the latest encrypted state. Only unsent local edits participate in the vote merge.
    pub(crate) fn load_mail_guard_state(&self) -> Result<(MailGuardStateV1, [u8; 16])> {
        let (account, salt) = self.mail_guard_identity()?;
        let mirror = self.load_local_guard_mirror();
        if self.roots().is_err() || self.is_local() {
            return Ok((mirror.map(|m| m.state).unwrap_or_default(), salt));
        }
        let store = &self.workspace.store;
        let id = mail_guard_object(&account);
        let head = store.head_object(&id, MAIL_GUARD_KIND)?;
        let mut state = match (head, mirror) {
            (None, mirror) => mirror.map(|m| m.state).unwrap_or_default(),
            (Some(row), Some(m))
                if m.pending_sync && m.base_rev.as_ref() == Some(&row.revision) =>
            {
                m.state
            }
            (Some(row), mirror) => {
                let mut synced = self.open_guard_state(&row)?;
                if let Some(m) = mirror {
                    if m.pending_sync {
                        synced.merge_crdt(&m.state);
                    } else {
                        synced.merge_alias_profiles(&m.state.alias_profiles);
                    }
                }
                synced
            }
        };
        for row in store.conflicts(MAIL_GUARD_KIND)? {
            if row.item == id {
                state.merge_crdt(&self.open_guard_state(&row)?);
            }
        }
        Ok((state, salt))
    }

    /// Write what was learned since the last pass as one revision, and consolidate offline branches.
    pub(crate) fn flush_pending_mail_guard(&self) -> Result<()> {
        let store = &self.workspace.store;
        let pending = self
            .load_local_guard_mirror()
            .is_some_and(|mirror| mirror.pending_sync);
        if self.is_local()
            || self.roots().is_err()
            || (!pending && store.count_conflicts(MAIL_GUARD_KIND)? == 0)
        {
            return Ok(());
        }
        let (state, _) = self.load_mail_guard_state()?;
        let id = mail_guard_object(&self.content_id()?.to_string());
        store.atomic(|store| {
            let head = store.head_object(&id, MAIL_GUARD_KIND)?;
            // A peer may already have written this merge. Acknowledge identical branches
            // without creating a redundant revision on every newly synced device.
            let same = head
                .as_ref()
                .map(|row| self.open_guard_state(row))
                .transpose()?
                .as_ref()
                == Some(&state);
            let mut base_rev = head.map(|row| row.revision);
            if !same {
                let payload = Zeroizing::new(encode_guard_state(&state));
                let (record, _) =
                    self.write(MAIL_GUARD_KIND, id.clone(), base_rev, false, &payload, None)?;
                base_rev = Some(record.revision);
            }
            for row in store.conflicts(MAIL_GUARD_KIND)? {
                if row.item == id {
                    store.set_resolved(&row.key)?;
                }
            }
            let mirror = LocalGuardMirror {
                state,
                pending_sync: false,
                base_rev,
            };
            self.workspace
                .put_private(self.keys()?, LOCAL_GUARD_MIRROR_KEY, &mirror)?;
            store.delete_meta(MAIL_GUARD_STAGED)
        })
    }

    /// Keep `state` on this device until the next sync pass uploads it. The account's history retains
    /// every uploaded revision, and clearing out the Screener takes hundreds of decisions.
    fn persist_mail_guard_state(&self, state: &MailGuardStateV1) -> Result<()> {
        let id = mail_guard_object(&self.content_id()?.to_string());
        self.workspace.store.atomic(|store| {
            let mirror = LocalGuardMirror {
                state: state.clone(),
                pending_sync: !self.is_local(),
                // Without a root, `state` could not take in a newer synced revision.
                base_rev: if self.roots().is_ok() {
                    store.head(&id)?
                } else {
                    self.load_local_guard_mirror().and_then(|m| m.base_rev)
                },
            };
            self.workspace
                .put_private(self.keys()?, LOCAL_GUARD_MIRROR_KEY, &mirror)?;
            if mirror.pending_sync {
                let last = store.meta::<u64>(MAIL_GUARD_STAGED)?.unwrap_or_default();
                store.set_meta(MAIL_GUARD_STAGED, &now_ms().max(last + 1))?;
            }
            Ok(())
        })
    }

    fn build_correspondent_oracle(&self) -> Result<WorkspaceCorrespondents> {
        let (sent_recipients, mut known_domains) = self.sent_correspondents().unwrap_or_default();
        let mut trusted_contacts = BTreeSet::new();
        let mut names = Vec::new();

        if let Ok(projection) = self.cached_contact_projection() {
            for rule in &projection.allowed_external {
                if rule.contains('@') {
                    trusted_contacts.insert(rule.to_ascii_lowercase());
                    if let Some((_, dom)) = rule.rsplit_once('@') {
                        let reg = registrable_domain(dom);
                        if !reg.is_empty() {
                            known_domains.insert(reg);
                        }
                    }
                } else {
                    let reg = registrable_domain(rule);
                    if !reg.is_empty() {
                        known_domains.insert(reg);
                    }
                }
            }
        }

        if let Ok(entries) = self.contacts_list(false) {
            for entry in entries {
                if entry.record.blocked {
                    continue;
                }
                for ext in &entry.record.external_emails {
                    let addr = ext.address.trim().to_ascii_lowercase();
                    if addr.is_empty() {
                        continue;
                    }
                    if let Some((_, dom)) = addr.rsplit_once('@') {
                        let reg = registrable_domain(dom);
                        if !reg.is_empty() {
                            known_domains.insert(reg);
                        }
                    }
                    for name in [
                        Some(&entry.record.nickname),
                        entry.record.display_name.as_ref(),
                    ] {
                        if let Some(key) = name.and_then(|name| person_key(name)) {
                            names.push((key, addr.clone()));
                        }
                    }
                    trusted_contacts.insert(addr);
                }
            }
        }
        names.extend(self.names_used_by(&trusted_contacts, &sent_recipients)?);

        Ok(WorkspaceCorrespondents::new(
            trusted_contacts,
            sent_recipients,
            known_domains,
            names,
        ))
    }

    /// Evaluate `mail_model` on one received email item (`None` for outgoing `sent` copies).
    /// See [`GuardContext::evaluate`] for `record_passive_alias`.
    pub(super) fn evaluate_item_guard(
        &self,
        item: &CachedEmailItem,
        body: Option<&CachedEmailBody>,
        record_passive_alias: bool,
    ) -> Result<Option<GuardVerdict>> {
        if !is_received(&item.summary) {
            return Ok(None);
        }
        let mut ctx = self.guard_context()?;
        let verdict = ctx.evaluate(item, body, record_passive_alias);
        self.save_guard_context(&mut ctx);
        Ok(verdict)
    }

    /// Upgrade pre-guard and header-only cache entries and apply synced `NotSpam`/`Spam`/reset updates.
    pub(super) fn refresh_reader_guard(
        &self,
        item: &mut CachedEmailItem,
        body: &CachedEmailBody,
    ) -> Result<()> {
        if !is_received(&item.summary) {
            return Ok(());
        }
        if let Some(existing) = &item.summary.mail_guard
            && existing.body_evaluated
            && existing.engine_rev == mail_model::ENGINE_REV
        {
            // The stored verdict stands while the learner cannot be read. That must not keep mail closed.
            let Ok((state, salt)) = self.load_mail_guard_state() else {
                return Ok(());
            };
            if existing.reset_epoch == state.reset_epoch
                && effective_user_verdict(&state, &salt, &item.summary.email_id, Some(existing))
                    == existing.user_verdict
            {
                return Ok(());
            }
        }
        item.summary.mail_guard = self.evaluate_item_guard(item, Some(body), false)?;
        self.save_cached_email(item)
    }

    /// Inbox messages that an older engine judged and this one can judge again, at most `limit` of them.
    /// A verdict reached from a body that is no longer here stands until the reader downloads it again.
    pub(super) fn stale_mail_guards(&self, limit: usize) -> Result<Vec<String>> {
        self.with_headers(|rows| {
            rows.values()
                .filter(|row| {
                    let s = &row.summary;
                    s.folder == "inbox"
                        && is_received(s)
                        && s.mail_guard.as_ref().is_none_or(|g| {
                            g.engine_rev < mail_model::ENGINE_REV
                                && (row.body_cached || !g.body_evaluated)
                        })
                })
                .take(limit)
                .map(|row| row.summary.email_id.clone())
                .collect()
        })
    }

    /// Judge these messages again in one commit. Returns whether any verdict changed.
    pub(super) fn refresh_mail_guards(
        &self,
        ids: &[String],
        guard: &mut Option<GuardContext>,
    ) -> Result<bool> {
        let ctx = match guard {
            Some(ctx) => ctx,
            None => guard.insert(self.guard_context()?),
        };
        self.workspace.store.atomic(|_| {
            let mut changed = false;
            for id in ids {
                let Some(mut item) = self.known_email(id)? else {
                    continue;
                };
                let body = if item.body_cached {
                    self.load_cached_email_body_selective(id, Some(false))
                        .ok()
                        .flatten()
                        .map(|(body, _)| body)
                } else {
                    None
                };
                let judged_by_body = item
                    .summary
                    .mail_guard
                    .as_ref()
                    .is_some_and(|g| g.body_evaluated);
                if body.is_none() && judged_by_body {
                    continue;
                }
                let verdict = ctx.evaluate(&item, body.as_ref(), false);
                if item.summary.mail_guard != verdict {
                    item.summary.mail_guard = verdict;
                    self.save_cached_email(&item)?;
                    changed = true;
                }
            }
            self.save_guard_context(ctx);
            Ok(changed)
        })
    }

    /// Learn from a Screener decision that the relay has already carried out, and return the verdict to
    /// keep. A learner or body that cannot be read costs the lesson, not the decision.
    pub(super) fn learn_screener_decision(
        &self,
        item: &CachedEmailItem,
        decision: &str,
    ) -> Option<GuardVerdict> {
        let body = self
            .load_cached_email_body_selective(&item.summary.email_id, Some(false))
            .unwrap_or_default()
            .map(|(body, _)| body);
        self.record_screener_guard_decision(item, body.as_ref(), decision)
            .unwrap_or_else(|_| item.summary.mail_guard.clone())
    }

    /// Record explicit online-learning feedback when the user decides `"allow"` or `"block"` in Screener.
    fn record_screener_guard_decision(
        &self,
        item: &CachedEmailItem,
        body: Option<&CachedEmailBody>,
        decision: &str,
    ) -> Result<Option<GuardVerdict>> {
        let label = match decision {
            "allow" => FeedbackLabel::Allowed,
            "block" => FeedbackLabel::Spam,
            _ => return Ok(item.summary.mail_guard.clone()),
        };
        let (mut state, salt) = self.load_mail_guard_state()?;
        let oracle = if label == FeedbackLabel::Allowed {
            let oracle = self.build_correspondent_oracle()?;
            let current = evaluate_for_item(&state, &salt, &oracle, item, body);
            if current.has_phishing_warning()
                || current.user_verdict == Some(FeedbackLabel::NotSpam)
            {
                return Ok(Some(current));
            }
            Some(oracle)
        } else {
            None
        };
        let day = (now_ms() / 86_400_000) as u16;
        if apply_feedback_for_item(&mut state, &salt, day, Some(label), item, body) {
            if label == FeedbackLabel::Allowed && body.is_some() {
                approve_alias_sender(&mut state, &salt, &item.summary);
            }
            self.persist_mail_guard_state(&state)?;
        }
        Ok(oracle.map(|oracle| evaluate_for_item(&state, &salt, &oracle, item, body)))
    }

    /// Apply or undo explicit user spam feedback (`"spam"`, `"not_spam"`, or `"clear"`) on `email_id`,
    /// sync `kind = "mail_guard"`, recompute the email's [`GuardVerdict`], and persist it.
    pub fn email_guard_feedback(&self, email_id: &str, verdict: &str) -> Result<GuardVerdict> {
        let label = match verdict {
            "spam" => Some(FeedbackLabel::Spam),
            "not_spam" => Some(FeedbackLabel::NotSpam),
            "clear" => None,
            _ => return Err(dmsg_types::invalid("verdict")),
        };
        let mut item = self.load_cached_email(email_id)?.ok_or(Error::NotFound)?;
        ensure(
            is_received(&item.summary),
            Error::InvalidInput("outgoing or legacy message".into()),
        )?;
        let body = self
            .load_cached_email_body_selective(email_id, Some(false))?
            .map(|(b, _)| b);

        let (mut state, salt) = self.load_mail_guard_state()?;
        let day = (now_ms() / 86_400_000) as u16;
        let changed = apply_feedback_for_item(&mut state, &salt, day, label, &item, body.as_ref());
        if changed && label == Some(FeedbackLabel::NotSpam) {
            approve_alias_sender(&mut state, &salt, &item.summary);
        }
        if label.is_none()
            && let Some(prev) = item.summary.mail_guard.as_mut()
        {
            prev.user_verdict = None;
        }
        let oracle = self.build_correspondent_oracle()?;
        let updated = evaluate_for_item(&state, &salt, &oracle, &item, body.as_ref());
        item.summary.mail_guard = Some(updated.clone());
        self.workspace.store.atomic(|_| {
            if changed {
                self.persist_mail_guard_state(&state)?;
            }
            self.save_cached_email(&item)
        })?;
        Ok(updated)
    }

    /// Read the account's mail guard configuration and CRDT online learner statistics.
    pub fn email_guard_config(&self) -> Result<Value> {
        let fold = self
            .mail_automation()
            .map(|a| a.fold_suspected_spam)
            .unwrap_or(true);
        let (state, _) = self.load_mail_guard_state()?;
        Ok(json!({
            "fold_suspected_spam": fold,
            "learned_spam": state.total_spam,
            "learned_ham": state.total_ham,
            "learned_features": state.features.len(),
            "reset_epoch": state.reset_epoch,
        }))
    }

    /// Update `fold_suspected_spam` and/or reset learned CRDT online spam counters.
    pub fn update_email_guard_config(
        &self,
        fold_suspected_spam: Option<bool>,
        reset_learned: bool,
    ) -> Result<Value> {
        if let Some(enabled) = fold_suspected_spam {
            if self.is_local() {
                let mut flags = self.mail_automation()?;
                flags.fold_suspected_spam = enabled;
                self.workspace
                    .put_private(self.keys()?, "email-automation", &flags)?;
            } else {
                self.set_mail_automation("fold_suspected_spam", enabled)?;
            }
        }
        if reset_learned {
            let (mut state, _) = self.load_mail_guard_state()?;
            state.reset_learned();
            self.persist_mail_guard_state(&state)?;
        }
        self.email_guard_config()
    }

    /// Seed a cached email with evaluated `mail_guard` for cross-crate integration tests.
    #[cfg(any(test, feature = "testing"))]
    #[allow(clippy::too_many_arguments)]
    pub fn test_seed_email_for_guard(
        &self,
        email_id: &str,
        folder: &str,
        from: &str,
        text: &str,
        html: Option<&str>,
        structured_parts: Vec<EmailStructuredPart>,
        attachments: Vec<EmailAttachment>,
    ) -> Result<GuardVerdict> {
        let mut item = external_item(email_id, folder, from, text);
        item.summary.has_attachments = !attachments.is_empty();
        let body = CachedEmailBody {
            text: text.into(),
            html: html.map(Into::into),
            attachments,
            structured_parts,
            ..CachedEmailBody::default()
        };
        self.save_cached_email_body(email_id, &body)?;
        let verdict = self
            .evaluate_item_guard(&item, Some(&body), false)?
            .unwrap_or_default();
        item.summary.mail_guard = Some(verdict.clone());
        self.save_cached_email(&item)?;
        Ok(verdict)
    }

    /// Strip persisted `mail_guard` metadata to simulate a pre-2.4.0 cached message in tests.
    #[cfg(any(test, feature = "testing"))]
    pub fn test_clear_mail_guard(&self, email_id: &str) -> Result<()> {
        let mut item = self.load_cached_email(email_id)?.ok_or(Error::NotFound)?;
        item.summary.mail_guard = None;
        self.save_cached_email(&item)
    }
}

fn effective_user_verdict(
    state: &MailGuardStateV1,
    salt: &[u8; 16],
    email_id: &str,
    previous: Option<&GuardVerdict>,
) -> Option<FeedbackLabel> {
    match state.lookup_feedback(salt, email_id) {
        FeedbackLookup::Active(FeedbackLabel::Allowed) | FeedbackLookup::Cleared => None,
        FeedbackLookup::Active(label @ (FeedbackLabel::Spam | FeedbackLabel::NotSpam)) => {
            Some(label)
        }
        FeedbackLookup::Absent => previous
            .filter(|prev| prev.reset_epoch == state.reset_epoch)
            .and_then(|prev| prev.user_verdict)
            .filter(|label| *label != FeedbackLabel::Allowed),
    }
}

/// An authenticated message from outside as the sync stores it, for tests and evaluation runs.
#[cfg(any(test, feature = "testing"))]
pub(super) fn external_item(
    email_id: &str,
    folder: &str,
    from: &str,
    snippet: &str,
) -> CachedEmailItem {
    CachedEmailItem {
        summary: EmailMessageSummary {
            email_id: email_id.into(),
            thread_id: Some(email_id.into()),
            folder: folder.into(),
            source: "smtp_inbound".into(),
            from: from.into(),
            mail_from: Some(from.into()),
            sender_account: None,
            to: vec!["owner@dmsg.net".into()],
            rcpt_to: Some("owner@dmsg.net".into()),
            subject: "Sample".into(),
            snippet: snippet.into(),
            date_ms: 1_760_000_000_000,
            stored_at: 1_760_000_000_000,
            expires_at: None,
            read: false,
            starred: false,
            has_attachments: false,
            bytes: 512,
            security_tier: EmailSecurityTier::ExternalTls,
            wire_format: None,
            is_bcc_copy: false,
            pq_effective: false,
            signature_verified: false,
            post_quantum_signed: false,
            dmarc_pass: Some(true),
            spoof_warnings: Vec::new(),
            bounced: Vec::new(),
            legacy_body_unrecoverable: false,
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
        auth_results: Some(json!({"dmarc_pass": true, "author_pass": true})),
        evidence: None,
        cc: Vec::new(),
        bcc: Vec::new(),
        in_reply_to: None,
        message_id: None,
        references: Vec::new(),
        body_cached: true,
    }
}

pub(super) fn evaluate_for_item(
    state: &MailGuardStateV1,
    salt: &[u8; 16],
    oracle: &dyn CorrespondentOracle,
    item: &CachedEmailItem,
    body: Option<&CachedEmailBody>,
) -> GuardVerdict {
    let mut verdict = with_guard_message(item, body, |guard_msg| {
        evaluate(
            guard_msg,
            oracle,
            Some((state, salt)),
            Some(&item.summary.email_id),
        )
    });
    // A new label may change the spam track, but a snippet cannot supersede a body scan.
    if body.is_none()
        && let Some(previous) = &item.summary.mail_guard
        && previous.body_evaluated
    {
        verdict.phishing.clone_from(&previous.phishing);
        verdict.category = previous.category;
        verdict.body_evaluated = true;
        verdict.engine_rev = previous.engine_rev;
    }
    let effective = effective_user_verdict(
        state,
        salt,
        &item.summary.email_id,
        item.summary.mail_guard.as_ref(),
    );
    if verdict.user_verdict != effective {
        verdict.user_verdict = effective;
        match effective {
            Some(FeedbackLabel::NotSpam) => {
                verdict.spam = mail_model::SpamAssessment {
                    level: mail_model::RiskLevel::None,
                    probability_bps: 0,
                    flagged: false,
                    protected_known_or_transactional: true,
                    reasons: Vec::new(),
                };
            }
            Some(FeedbackLabel::Spam) => {
                verdict.spam = mail_model::SpamAssessment {
                    level: mail_model::RiskLevel::High,
                    probability_bps: 10_000,
                    flagged: true,
                    protected_known_or_transactional: false,
                    reasons: vec![mail_model::GuardReason::new(
                        mail_model::GuardReasonCode::PersonalLearnerSpam,
                        [] as [&str; 0],
                    )],
                };
            }
            Some(FeedbackLabel::Allowed) | None => {}
        }
    }
    verdict
}

fn apply_feedback_for_item(
    state: &mut MailGuardStateV1,
    salt: &[u8; 16],
    day: u16,
    label: Option<FeedbackLabel>,
    item: &CachedEmailItem,
    body: Option<&CachedEmailBody>,
) -> bool {
    with_guard_message(item, body, |guard_msg| {
        let extracted = extract_message(guard_msg);
        let sketch = extract_online_sketch(salt, &extracted);
        state.apply_feedback(salt, &item.summary.email_id, day, label, &sketch)
    })
}

/// Compact canonical CBOR payload for synced `kind = "mail_guard"` objects.
///
/// `MailGuardStateV1::features`, `total_ham`, and `total_spam` are deterministically projected
/// from the bounded 1,024-entry vote journal, so packing the journal and alias profiles into
/// binary buffers keeps worst-case payloads under the 64 KiB inline-upload ceiling and ~13 CBOR nodes.
#[derive(Serialize, Deserialize)]
struct SyncedGuardRecord {
    format: String,
    v: u8,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    reset_epoch: u32,
    next_seq: u32,
    #[serde(with = "serde_bytes")]
    votes: Vec<u8>,
    #[serde(with = "serde_bytes")]
    aliases: Vec<u8>,
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

fn encode_guard_state(state: &MailGuardStateV1) -> Vec<u8> {
    if state.legacy.is_some()
        || !state.archived_tags.is_empty()
        || state.archived_passive_floor != 0
        || state.archived_explicit_floor != 0
    {
        return canonical(state);
    }
    let mut votes = Vec::with_capacity((state.recent_feedback.len() + state.history.len()) * 24);
    for rec in state.recent_feedback.iter().chain(&state.history) {
        let label_byte = match rec.label {
            None => 0u8,
            Some(FeedbackLabel::Allowed) => 1,
            Some(FeedbackLabel::NotSpam) => 2,
            Some(FeedbackLabel::Spam) => 3,
        };
        let keys = rec.keys.as_deref().unwrap_or(&[]);
        let len = keys.len().min(58);
        votes.extend_from_slice(&rec.email_tag.to_be_bytes());
        votes.extend_from_slice(&rec.seq.to_be_bytes());
        votes.extend_from_slice(&rec.day.to_be_bytes());
        votes.push(label_byte);
        votes.push(len as u8);
        for &k in &keys[..len] {
            votes.extend_from_slice(&k.to_be_bytes());
        }
    }
    let mut aliases = Vec::with_capacity(state.alias_profiles.len() * 32);
    for prof in &state.alias_profiles {
        let len = prof.domains.len().min(MAX_DOMAINS_PER_ALIAS);
        aliases.extend_from_slice(&prof.alias_tag.to_be_bytes());
        aliases.push(len as u8);
        for &(dom, count) in &prof.domains[..len] {
            aliases.extend_from_slice(&dom.to_be_bytes());
            aliases.extend_from_slice(&count.to_be_bytes());
        }
    }
    canonical(&SyncedGuardRecord {
        format: state.format.clone(),
        v: state.v,
        reset_epoch: state.reset_epoch,
        next_seq: state.next_seq,
        votes,
        aliases,
    })
}

fn decode_guard_state(bytes: &[u8]) -> Result<MailGuardStateV1> {
    if let Ok(rec) = decode::<SyncedGuardRecord>(bytes, MAX_RECORD) {
        ensure(
            rec.format == MAIL_GUARD_STATE_FORMAT && rec.v == 1,
            Error::UnsupportedProtocol,
        )?;
        let mut records = Vec::new();
        let mut seen_tags = HashSet::new();
        let mut pos = 0usize;
        let vb = rec.votes.as_slice();
        while pos < vb.len() {
            ensure(
                pos + 16 <= vb.len() && records.len() < MAX_VOTES,
                Error::IntegrityFailed,
            )?;
            let email_tag = u64::from_be_bytes(vb[pos..pos + 8].try_into().unwrap());
            ensure(seen_tags.insert(email_tag), Error::IntegrityFailed)?;
            let seq = u32::from_be_bytes(vb[pos + 8..pos + 12].try_into().unwrap());
            let day = u16::from_be_bytes(vb[pos + 12..pos + 14].try_into().unwrap());
            let label = match vb[pos + 14] {
                0 => None,
                1 => Some(FeedbackLabel::Allowed),
                2 => Some(FeedbackLabel::NotSpam),
                3 => Some(FeedbackLabel::Spam),
                _ => return Err(Error::IntegrityFailed),
            };
            let keys_len = usize::from(vb[pos + 15]);
            ensure(
                keys_len <= 58 && (label.is_some() || keys_len == 0),
                Error::IntegrityFailed,
            )?;
            pos += 16;
            let keys_bytes = keys_len * 8;
            ensure(pos + keys_bytes <= vb.len(), Error::IntegrityFailed)?;
            let keys = label.map(|_| {
                vb[pos..pos + keys_bytes]
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .copied()
                    .map(u64::from_be_bytes)
                    .collect::<Vec<_>>()
            });
            pos += keys_bytes;
            records.push(FeedbackRecord {
                email_tag,
                label,
                seq,
                day,
                keys,
            });
        }

        let mut alias_profiles = Vec::new();
        let mut pos = 0usize;
        let ab = rec.aliases.as_slice();
        while pos < ab.len() {
            ensure(
                pos + 9 <= ab.len() && alias_profiles.len() < MAX_TRACKED_ALIASES,
                Error::IntegrityFailed,
            )?;
            let alias_tag = u64::from_be_bytes(ab[pos..pos + 8].try_into().unwrap());
            let dom_len = usize::from(ab[pos + 8]);
            pos += 9;
            let dom_bytes = dom_len * 10;
            ensure(
                dom_len <= MAX_DOMAINS_PER_ALIAS && pos + dom_bytes <= ab.len(),
                Error::IntegrityFailed,
            )?;
            let domains = ab[pos..pos + dom_bytes]
                .as_chunks::<10>()
                .0
                .iter()
                .map(|c| {
                    (
                        u64::from_be_bytes(c[..8].try_into().unwrap()),
                        u16::from_be_bytes(c[8..10].try_into().unwrap()),
                    )
                })
                .collect();
            pos += dom_bytes;
            alias_profiles.push(AliasDomainProfile { alias_tag, domains });
        }

        let mut out = MailGuardStateV1 {
            format: rec.format,
            v: rec.v,
            reset_epoch: rec.reset_epoch,
            next_seq: rec.next_seq,
            alias_profiles,
            ..MailGuardStateV1::default()
        };
        if !records.is_empty() {
            let split = records.len().min(MAX_RECENT_FEEDBACK);
            let rest = records.split_off(split);
            let carrier = MailGuardStateV1 {
                reset_epoch: out.reset_epoch,
                next_seq: out.next_seq,
                recent_feedback: records,
                history: rest,
                ..MailGuardStateV1::default()
            };
            out.merge_crdt(&carrier);
        }
        ensure(out.validate().is_ok(), Error::IntegrityFailed)?;
        return Ok(out);
    }

    let state: MailGuardStateV1 = decode(bytes, MAX_RECORD)?;
    ensure(
        state.format == MAIL_GUARD_STATE_FORMAT && state.v == 1,
        Error::UnsupportedProtocol,
    )?;
    ensure(state.validate().is_ok(), Error::IntegrityFailed)?;
    Ok(state)
}

pub(super) fn transport_auth(item: &CachedEmailItem) -> TransportAuth {
    let s = &item.summary;
    let source = if s.wire_format.as_deref() == Some("pqmail/1") {
        MessageSource::EndToEndSigned
    } else if s.source == "dmsg_internal" {
        MessageSource::InternalAuthenticated
    } else if s.source == "legacy_letter" {
        MessageSource::LegacyArchive
    } else {
        MessageSource::SmtpInbound
    };

    let mut dmarc_pass = item
        .auth_results
        .as_ref()
        .and_then(|a| a["dmarc_pass"].as_bool())
        .or(s.dmarc_pass);
    let author_pass = item
        .auth_results
        .as_ref()
        .and_then(|a| a["author_pass"].as_bool())
        .or(dmarc_pass);
    // The MX reports a missing policy as dmarc_pass=false, dmarc="none".
    // Keep the strict stored result intact and distinguish it from a failed policy.
    if dmarc_pass == Some(false)
        && item
            .auth_results
            .as_ref()
            .is_some_and(|a| a["dmarc"] == "none")
    {
        dmarc_pass = None;
    }
    let rep = item
        .auth_results
        .as_ref()
        .map(dmsg_protocol::email::inbound::InboundReputation::from_meta)
        .unwrap_or_default();

    let outer_from_mismatch = s
        .spoof_warnings
        .iter()
        .any(|w| matches!(w, EmailSpoofWarning::OuterFromMismatch { .. }));
    let resealed_forward = s
        .spoof_warnings
        .iter()
        .any(|w| matches!(w, EmailSpoofWarning::ResealedForwardDetected { .. }));

    TransportAuth {
        source,
        dmarc_pass,
        author_pass,
        crypto_signature_verified: s.signature_verified,
        outer_from_mismatch,
        resealed_forward,
        mx_dnsbl_hits: rep.dnsbl_hits,
        mx_uri_dnsbl_hits: rep.uri_dnsbl_hits,
        domain_age_days: rep.domain_age_days,
        ptr_missing: rep.ptr_missing,
        helo_suspect: rep.helo_suspect,
    }
}

fn with_guard_message<R>(
    item: &CachedEmailItem,
    body: Option<&CachedEmailBody>,
    run: impl FnOnce(&GuardMessage<'_>) -> R,
) -> R {
    let s = &item.summary;
    let reply_to_refs: Vec<&str> = body
        .map(|b| b.reply_to.iter().map(String::as_str).collect())
        .unwrap_or_default();

    let mut attachments: Vec<AttachmentMeta<'_>> = Vec::new();
    if let Some(b) = body {
        let mut cids: Option<HashSet<String>> = None;
        attachments.reserve(b.attachments.len() + b.cloud_attachments.len());
        for (idx, att) in b.attachments.iter().enumerate() {
            let base_mime = att.content_type.split(';').next().unwrap_or("").trim();
            let cid_clean = b
                .content_ids
                .get(idx)
                .map(|cid| cid.trim().trim_matches(['<', '>']).to_ascii_lowercase())
                .unwrap_or_default();
            // Only exempt true inline `cid:` image parts that are actually referenced in the HTML body
            // (prevents bypassing HtmlAttachment by slapping an unused Content-ID header on `login.html`).
            let is_inline_cid = starts_with_ignore_ascii_case(base_mime, "image/")
                && !cid_clean.is_empty()
                && b.html.as_deref().is_some_and(|html| {
                    cids.get_or_insert_with(|| collect_cid_references(html))
                        .contains(&cid_clean)
                });
            attachments.push(AttachmentMeta {
                filename: &att.filename,
                content_type: &att.content_type,
                size: att.size,
                is_inline_cid,
                is_cloud_link: false,
            });
        }
        for cloud in &b.cloud_attachments {
            attachments.push(AttachmentMeta {
                filename: &cloud.filename,
                content_type: &cloud.content_type,
                size: cloud.size,
                is_inline_cid: false,
                is_cloud_link: true,
            });
        }
    }

    let is_ai_origin = body
        .and_then(|b| b.ai_attribution.as_ref())
        .is_some_and(|ai| ai.subject_kind != "human");
    let has_list_id = body.is_some_and(|b| b.has_list_id);
    let has_list_post = body.is_some_and(|b| b.has_list_post);
    let has_list_unsubscribe = body.is_some_and(|b| b.has_list_unsubscribe);
    let has_list_headers =
        body.is_some_and(|b| b.has_list_headers) || has_list_id || has_list_unsubscribe;
    let is_auto_submitted = body.is_some_and(|b| b.is_auto_submitted);

    let msg = GuardMessage {
        subject: &s.subject,
        from: &s.from,
        reply_to: &reply_to_refs,
        mail_from: s.mail_from.as_deref(),
        rcpt_to: s.rcpt_to.as_deref(),
        text: body.map_or(s.snippet.as_str(), |b| b.text.as_str()),
        raw_html: body.and_then(|b| b.html.as_deref()),
        body_present: body.is_some(),
        attachments: &attachments,
        has_list_headers,
        has_list_id,
        has_list_post,
        has_list_unsubscribe,
        is_auto_submitted,
        has_thread_headers: item.in_reply_to.is_some() || !item.references.is_empty(),
        is_ai_origin,
        auth: transport_auth(item),
    };

    run(&msg)
}

fn starts_with_ignore_ascii_case(haystack: &str, prefix: &str) -> bool {
    haystack
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn collect_cid_references(html: &str) -> HashSet<String> {
    let bytes = html.as_bytes();
    let mut out = HashSet::new();
    let mut i = 0;
    while i + 4 <= bytes.len() {
        let Some(rel) = bytes[i..bytes.len() - 3]
            .iter()
            .position(|&b| b == b'c' || b == b'C')
        else {
            break;
        };
        let at = i + rel;
        if !bytes[at..at + 4].eq_ignore_ascii_case(b"cid:") {
            i = at + 1;
            continue;
        }
        let start = at + 4;
        let rest = &html[start..];
        let end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>'))
            .unwrap_or(rest.len());
        let reference = rest[..end].to_ascii_lowercase();
        let in_css = reference
            .split([')', '&'])
            .next()
            .unwrap_or(reference.as_str())
            .to_owned();
        for id in [reference, in_css] {
            if !id.is_empty() {
                if id.contains('%') {
                    out.insert(super::mime::decode_percent(&id).to_ascii_lowercase());
                }
                out.insert(id);
            }
        }
        i = start + end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::email::tests::sample_email;
    use mail_model::{GuardReasonCode, RiskLevel};

    #[test]
    fn guard_verdict_persists_in_rollback_safe_companion_without_mutating_dmarc_truth() {
        let dir = crate::testing::TempDir::new();
        let c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let id = "aa".repeat(32);

        let mut item = sample_email(&account, &id, "inbox", false);
        item.summary.source = "smtp_inbound".into();
        item.summary.from = "Partner <it@partner.org>".into();
        item.summary.dmarc_pass = Some(true);
        item.auth_results = Some(json!({"dmarc_pass": true, "author_pass": true}));

        let body = CachedEmailBody {
            text: "Please login".into(),
            html: Some(
                r#"<p><a href="http://192.0.2.7/login">https://partner.org/login</a></p>"#.into(),
            ),
            has_list_headers: true,
            ..CachedEmailBody::default()
        };
        c.save_cached_email_body(&id, &body).unwrap();
        item.body_cached = true;
        item.summary.mail_guard = c.evaluate_item_guard(&item, Some(&body), false).unwrap();
        c.save_cached_email(&item).unwrap();

        // 1. Raw `email-item:<id>` has NO `mail_guard` key and keeps `dmarc_pass == true` intact.
        let raw_item: Value = c
            .workspace
            .private(c.keys().unwrap(), &format!("{EMAIL_ITEM_PREFIX}{id}"))
            .unwrap()
            .unwrap();
        assert!(raw_item["summary"].get("mail_guard").is_none());
        assert_eq!(raw_item["summary"]["dmarc_pass"], json!(true));

        // 2. Raw `email-body:<id>` has NO `has_list_headers` key (kept in `email-body-ext:<id>`).
        let raw_body: Value = c
            .workspace
            .private(c.keys().unwrap(), &format!("{EMAIL_BODY_PREFIX}{id}"))
            .unwrap()
            .unwrap();
        assert!(raw_body.get("has_list_headers").is_none());

        // 3. Reloading restores `mail_guard` (`High` phishing) and `has_list_headers`.
        let loaded = c.load_cached_email(&id).unwrap().unwrap();
        assert_eq!(loaded.summary.dmarc_pass, Some(true));
        let guard = loaded.summary.mail_guard.as_ref().unwrap();
        assert_eq!(guard.phishing.level, RiskLevel::High);
        assert!(
            guard
                .phishing
                .reasons
                .iter()
                .any(|r| r.code == GuardReasonCode::LinkTextMismatch)
        );
        let loaded_body = c.load_cached_email_body(&id).unwrap().unwrap();
        assert!(loaded_body.has_list_headers);
    }

    #[test]
    fn names_of_contacts_and_of_people_written_to_belong_to_their_addresses() {
        use crate::contacts::{ContactInput, ExternalEmailEntry};
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let save = |c: &Client, id: &str, source: &str, from: &str, to: &str| {
            let mut item = sample_email(&account, &id.repeat(32), "inbox", false);
            item.summary.source = source.into();
            item.summary.from = from.into();
            item.summary.dmarc_pass = Some(true);
            item.summary.to = vec![to.into()];
            c.save_cached_email(&item).unwrap();
        };
        // Her name is only in the mail she sent. The other sender never got an answer.
        save(&c, "11", "sent", "me", "alice.chen@acme.example");
        save(
            &c,
            "22",
            "smtp_inbound",
            "Alice Chen <Alice.Chen@acme.example>",
            "me",
        );
        save(
            &c,
            "33",
            "smtp_inbound",
            "Marta Silva <marta@brightline.example>",
            "me",
        );
        save(&c, "44", "sent", "me", "Dan Okoro <dan@northwind.example>");
        c.contact_upsert(
            None,
            None,
            ContactInput {
                nickname: "王伟".into(),
                external_emails: vec![ExternalEmailEntry {
                    address: "wang.wei@huaxing.example".into(),
                    trust_screener: false,
                    auto_load_images: false,
                    pgp: None,
                }],
                ..Default::default()
            },
        )
        .unwrap();

        let known_address = |from: &str| {
            let mut item = sample_email(&account, &"55".repeat(32), "inbox", false);
            item.summary.source = "smtp_inbound".into();
            item.summary.from = from.into();
            item.auth_results = Some(json!({"dmarc_pass": true, "author_pass": true}));
            let verdict = c
                .evaluate_item_guard(&item, Some(&CachedEmailBody::default()), false)
                .unwrap()
                .unwrap();
            let mut reasons = verdict.phishing.reasons.into_iter();
            reasons
                .find(|reason| reason.code == GuardReasonCode::KnownNameOtherAddress)
                .map(|reason| reason.params.concat())
        };
        for (from, address) in [
            (
                "Alice Chen <a.chen@gmail.com>",
                Some("alice.chen@acme.example"),
            ),
            (
                "Dan Okoro <dan.okoro@gmail.com>",
                Some("dan@northwind.example"),
            ),
            ("王伟 <wangwei@163.com>", Some("wang.wei@huaxing.example")),
            ("Alice Chen <alice.chen@acme.example>", None),
            ("Marta Silva <marta.silva@gmail.com>", None),
        ] {
            assert_eq!(known_address(from).as_deref(), address, "{from}");
        }
    }

    #[test]
    fn correspondent_names_follow_header_changes_and_sender_authentication() {
        let dir = crate::testing::TempDir::new();
        let c = crate::testing::unlocked(&dir.0, false, None);
        let me = c.account().unwrap().id.to_string();
        let address = "partner@studio.example";
        let mut sent = sample_email(&me, &"91".repeat(32), "sent", true);
        sent.summary.source = "sent".into();
        sent.bcc = vec![format!("Ana Silva <{address}>")];
        c.save_cached_email(&sent).unwrap();
        let known = |name| {
            c.build_correspondent_oracle()
                .unwrap()
                .addresses_of_person(&person_key(name).unwrap())
        };
        assert_eq!(known("Ana Silva"), [address]);

        let mut incoming = sample_email(&me, &"92".repeat(32), "inbox", false);
        incoming.summary.source = "smtp_inbound".into();
        incoming.summary.from = format!("Alex Chen <{address}>");
        incoming.summary.signature_verified = false;
        incoming.summary.dmarc_pass = Some(false);
        incoming.auth_results = Some(json!({"dmarc": "none", "author_pass": true}));
        c.save_cached_email(&incoming).unwrap();
        incoming.summary.email_id = "93".repeat(32);
        c.save_cached_email(&incoming).unwrap();
        c.delete_cached_email(&"92".repeat(32)).unwrap();
        assert_eq!(known("Alex Chen"), [address]);
        incoming.summary.mail_guard = Some(GuardVerdict {
            spam: mail_model::SpamAssessment {
                level: RiskLevel::Medium,
                probability_bps: 9_000,
                flagged: true,
                ..Default::default()
            },
            ..Default::default()
        });
        c.save_cached_email(&incoming).unwrap();
        assert!(known("Alex Chen").is_empty());
        incoming.summary.mail_guard = None;
        c.save_cached_email(&incoming).unwrap();
        assert_eq!(known("Alex Chen"), [address]);
        incoming.summary.folder = "trash".into();
        c.save_cached_email(&incoming).unwrap();
        assert!(known("Alex Chen").is_empty());

        incoming.summary.folder = "inbox".into();
        incoming.summary.wire_format = Some("pqmail/1".into());
        incoming.summary.signature_verified = true;
        incoming
            .summary
            .spoof_warnings
            .push(EmailSpoofWarning::ResealedForwardDetected {
                recipient: "reader@corp.example".into(),
            });
        c.save_cached_email(&incoming).unwrap();
        assert!(known("Alex Chen").is_empty());
        c.delete_cached_email(&sent.summary.email_id).unwrap();
        assert!(known("Ana Silva").is_empty());
    }

    #[test]
    fn remote_images_are_blocked_when_phishing_warning_fires_and_sent_index_catches_bec_lookalikes()
    {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();

        // Save a Sent email to `cfo@nordicfreight.io` so `email_index` indexes `nordicfreight.io`.
        let sent_id = format!("sent:{}", "11".repeat(32));
        let mut sent_item = sample_email(&account, &sent_id, "sent", true);
        sent_item.summary.source = "sent".into();
        sent_item.summary.to = vec!["CFO <cfo@nordicfreight.io>".into()];
        sent_item.cc = vec!["team@merchant.org".into()];
        sent_item.bcc = vec!["finance@private.example".into()];
        c.save_cached_email(&sent_item).unwrap();
        let (addresses, domains) = c.sent_correspondents().unwrap();
        assert!(addresses.contains("team@merchant.org"));
        assert!(domains.contains("private.example"));
        assert_eq!(
            c.emails_list(Some("sent"), 1).unwrap()[0].to,
            sent_item.summary.to
        );
        sent_item.cc.clear();
        sent_item.bcc.clear();
        c.save_cached_email(&sent_item).unwrap();
        let (addresses, domains) = c.sent_correspondents().unwrap();
        assert!(!addresses.contains("team@merchant.org"));
        assert!(!domains.contains("private.example"));

        // Incoming BEC spoof from `cfo@nordicfreight-billing.io` (with valid DMARC!).
        let bec_id = "22".repeat(32);
        let mut bec = sample_email(&account, &bec_id, "inbox", false);
        bec.summary.source = "smtp_inbound".into();
        bec.summary.from = "CFO <cfo@nordicfreight-billing.io>".into();
        bec.summary.dmarc_pass = Some(true);
        bec.auth_results = Some(json!({"dmarc_pass": true, "author_pass": true}));
        let bec_body = CachedEmailBody {
            text: "Wire payment to updated IBAN.".into(),
            ..CachedEmailBody::default()
        };
        bec.summary.mail_guard = c.evaluate_item_guard(&bec, Some(&bec_body), false).unwrap();
        let guard = bec.summary.mail_guard.as_ref().unwrap();
        assert_eq!(guard.phishing.level, RiskLevel::High);
        assert!(
            guard
                .phishing
                .reasons
                .iter()
                .any(|r| r.code == GuardReasonCode::LookalikeCorrespondentDomain)
        );

        // Add contact with `auto_load_images = true` for `alerts@trustedpartner.com`, then test compromised phish.
        let _ = c
            .contact_upsert(
                None,
                None,
                serde_json::from_value(json!({
                    "nickname": "Trusted Partner",
                    "external_emails": [{
                        "address": "alerts@trustedpartner.com",
                        "trust_screener": true,
                        "auto_load_images": true
                    }]
                }))
                .unwrap(),
            )
            .unwrap();

        let clean_id = "33".repeat(32);
        let mut clean = sample_email(&account, &clean_id, "inbox", false);
        clean.summary.source = "smtp_inbound".into();
        clean.summary.from = "alerts@trustedpartner.com".into();
        clean.summary.dmarc_pass = Some(true);
        clean.auth_results = Some(json!({"dmarc_pass": true, "author_pass": true}));
        let clean_body = CachedEmailBody {
            text: "Monthly report ready.".into(),
            ..CachedEmailBody::default()
        };
        clean.summary.mail_guard = c
            .evaluate_item_guard(&clean, Some(&clean_body), false)
            .unwrap();
        assert!(c.email_contact_allows_images(&clean.summary).unwrap());

        // Compromised message with inline password harvester -> blocks automatic remote images!
        let phish_body = CachedEmailBody {
            text: "Enter password".into(),
            html: Some(r#"<form action="https://steal.org"><input type="password"></form>"#.into()),
            ..CachedEmailBody::default()
        };
        clean.summary.mail_guard = c
            .evaluate_item_guard(&clean, Some(&phish_body), false)
            .unwrap();
        c.save_cached_email_body(&clean_id, &phish_body).unwrap();
        c.save_cached_email(&clean).unwrap();
        assert!(!c.email_contact_allows_images(&clean.summary).unwrap());

        // Feedback round-trip ("spam" -> "not_spam" -> "clear") & config reset.
        let v_spam = c.email_guard_feedback(&clean_id, "spam").unwrap();
        assert!(v_spam.spam.flagged);
        assert_eq!(c.email_guard_config().unwrap()["learned_spam"], json!(1));

        let v_ok = c.email_guard_feedback(&clean_id, "not_spam").unwrap();
        assert!(!v_ok.spam.flagged);
        assert!(!v_ok.has_phishing_warning());
        assert_eq!(c.email_guard_config().unwrap()["learned_spam"], json!(0));
        assert_eq!(c.email_guard_config().unwrap()["learned_ham"], json!(1));

        let cfg = c.update_email_guard_config(Some(false), true).unwrap();
        assert_eq!(cfg["fold_suspected_spam"], json!(false));
        assert_eq!(cfg["learned_ham"], json!(0));
        assert_eq!(cfg["reset_epoch"], json!(1));
    }

    #[test]
    fn passive_alias_persists_past_count_one_and_unreferenced_cid_html_is_still_flagged() {
        let dir = crate::testing::TempDir::new();
        let c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();

        // Two distinct approved deliveries from `chase.com` to dedicated alias `bank-9k4x@dmsg.net`.
        for idx in 1..=2u8 {
            let id = format!("{idx:02}").repeat(32);
            let mut item = sample_email(&account, &id, "inbox", false);
            item.summary.source = "smtp_inbound".into();
            item.summary.from = "Alerts <alerts@chase.com>".into();
            item.summary.rcpt_to = Some("bank-9k4x@dmsg.net".into());
            item.summary.dmarc_pass = Some(true);
            item.auth_results = Some(json!({"dmarc_pass": true, "author_pass": true}));
            let body = CachedEmailBody {
                text: format!("Monthly statement #{idx} is ready."),
                ..CachedEmailBody::default()
            };
            let v = c
                .evaluate_item_guard(&item, Some(&body), true)
                .unwrap()
                .unwrap();
            assert_eq!(v.phishing.level, RiskLevel::None);
        }

        // Unexpected new domain sending a lure to `bank-9k4x@dmsg.net` now triggers AliasUnexpectedDomain!
        let phish_id = "99".repeat(32);
        let mut phish = sample_email(&account, &phish_id, "inbox", false);
        phish.summary.source = "smtp_inbound".into();
        phish.summary.from = "Security <alert@unknown-lure.org>".into();
        phish.summary.rcpt_to = Some("bank-9k4x@dmsg.net".into());
        phish.summary.dmarc_pass = Some(true);
        phish.auth_results = Some(json!({"dmarc_pass": true, "author_pass": true}));
        let phish_body = CachedEmailBody {
            text: "Verify your account at https://unknown-lure.org/login".into(),
            ..CachedEmailBody::default()
        };
        let v_alias = c
            .evaluate_item_guard(&phish, Some(&phish_body), true)
            .unwrap()
            .unwrap();
        assert_eq!(v_alias.phishing.level, RiskLevel::High);
        let unexpected = |v: &GuardVerdict| {
            let mut reasons = v.phishing.reasons.iter();
            reasons.any(|r| r.code == GuardReasonCode::AliasUnexpectedDomain)
        };
        assert!(unexpected(&v_alias));

        // Once the owner clears the warning, the alias expects that domain too.
        c.save_cached_email_body(&phish_id, &phish_body).unwrap();
        c.save_cached_email(&phish).unwrap();
        c.email_guard_feedback(&phish_id, "not_spam").unwrap();
        phish.summary.email_id = "98".repeat(32);
        let v_next = c
            .evaluate_item_guard(&phish, Some(&phish_body), true)
            .unwrap()
            .unwrap();
        assert!(!unexpected(&v_next));

        // Spoofed `login.html` carrying a dummy unreferenced `Content-ID` must STILL trigger HtmlAttachment!
        let fake_cid_body = CachedEmailBody {
            text: "Open attached form".into(),
            html: Some("<p>Open attached form</p>".into()),
            attachments: vec![EmailAttachment {
                filename: "login.html".into(),
                content_type: "text/html; charset=utf-8".into(),
                size: 1024,
                sha256: "00".repeat(32),
                data_b64: None,
            }],
            content_ids: vec!["<spoof-cid>".into()],
            ..CachedEmailBody::default()
        };
        let v_fake_cid = c
            .evaluate_item_guard(
                &sample_email(&account, &"88".repeat(32), "inbox", false),
                Some(&fake_cid_body),
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(v_fake_cid.phishing.level, RiskLevel::High);
        assert!(
            v_fake_cid
                .phishing
                .reasons
                .iter()
                .any(|r| r.code == GuardReasonCode::HtmlAttachment)
        );

        // Truly referenced inline `cid:` SVG icon remains exempt.
        let legit_svg_body = CachedEmailBody {
            text: "Regards".into(),
            html: Some(r#"<p>Regards</p><img src="cid:logo1">"#.into()),
            attachments: vec![EmailAttachment {
                filename: "logo.svg".into(),
                content_type: "image/svg+xml".into(),
                size: 512,
                sha256: "01".repeat(32),
                data_b64: None,
            }],
            content_ids: vec!["<logo1>".into()],
            ..CachedEmailBody::default()
        };
        let v_legit_svg = c
            .evaluate_item_guard(
                &sample_email(&account, &"87".repeat(32), "inbox", false),
                Some(&legit_svg_body),
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(v_legit_svg.phishing.level, RiskLevel::None);
    }

    #[test]
    fn screener_allow_keeps_phishing_warning_and_learns_only_clean_mail() {
        let dir = crate::testing::TempDir::new();
        let c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();

        let phish_id = "a1".repeat(32);
        let mut phish = sample_email(&account, &phish_id, "screener", false);
        phish.summary.source = "smtp_inbound".into();
        phish.summary.from = "Billing <billing@vendor.org>".into();
        let phish_body = CachedEmailBody {
            text: "Verify your account".into(),
            html: Some(
                r#"<a href="http://198.51.100.9/login">https://vendor.org/login</a>"#.into(),
            ),
            ..CachedEmailBody::default()
        };
        let v_phish = c
            .record_screener_guard_decision(&phish, Some(&phish_body), "allow")
            .unwrap()
            .unwrap();
        assert!(v_phish.has_phishing_warning());
        assert_eq!(v_phish.user_verdict, None);
        assert_eq!(c.email_guard_config().unwrap()["learned_ham"], json!(0));

        let clean_id = "a2".repeat(32);
        let mut clean = sample_email(&account, &clean_id, "screener", false);
        clean.summary.source = "smtp_inbound".into();
        clean.summary.from = "Team <team@vendor.org>".into();
        let clean_body = CachedEmailBody {
            text: "Minutes from today's call.".into(),
            ..CachedEmailBody::default()
        };
        let v_clean = c
            .record_screener_guard_decision(&clean, Some(&clean_body), "allow")
            .unwrap()
            .unwrap();
        assert_eq!(v_clean.user_verdict, None);
        assert!(!v_clean.spam.flagged);
        assert_eq!(c.email_guard_config().unwrap()["learned_ham"], json!(1));
    }

    #[test]
    fn delayed_body_and_eviction_do_not_turn_allow_into_a_phishing_override() {
        let dir = crate::testing::TempDir::new();
        let c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let id = "ea".repeat(32);
        let mut item = sample_email(&account, &id, "inbox", false);
        item.summary.source = "smtp_inbound".into();
        item.summary.from = "team@vendor.org".into();
        item.summary.mail_guard = c
            .record_screener_guard_decision(&item, None, "allow")
            .unwrap();
        assert_eq!(c.email_guard_config().unwrap()["learned_ham"], 1);
        let body = CachedEmailBody {
            html: Some(r#"<input type="password">"#.into()),
            ..Default::default()
        };
        let full = c
            .evaluate_item_guard(&item, Some(&body), false)
            .unwrap()
            .unwrap();
        assert!(full.has_phishing_warning());
        assert_eq!(full.redacted_for_agent().phishing_level, RiskLevel::High);
        // Premature header-only Screener `Allowed` ham count is retracted immediately on body evaluation!
        assert_eq!(c.email_guard_config().unwrap()["learned_ham"], 0);
        item.summary.mail_guard = Some(full);
        item.body_cached = false;
        c.save_cached_email(&item).unwrap();
        for label in ["spam", "clear"] {
            let v = c.email_guard_feedback(&id, label).unwrap();
            assert!(v.body_evaluated && v.has_phishing_warning());
        }
        let v = c
            .record_screener_guard_decision(&item, None, "allow")
            .unwrap()
            .unwrap();
        assert!(v.has_phishing_warning());
        assert_eq!(c.email_guard_config().unwrap()["learned_ham"], 0);
    }

    #[test]
    fn an_evicted_body_keeps_its_verdict_and_never_holds_up_the_backfill() {
        let dir = crate::testing::TempDir::new();
        let c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let (evicted, unread) = ("a1".repeat(32), "a2".repeat(32));
        let judged = GuardVerdict {
            engine_rev: mail_model::ENGINE_REV - 1,
            body_evaluated: true,
            category: mail_model::CategoryAssessment {
                category: mail_model::MailCategory::Purchases,
                confidence_bps: 9_000,
            },
            ..GuardVerdict::default()
        };
        for (id, guard) in [(&evicted, Some(judged.clone())), (&unread, None)] {
            let mut item = sample_email(&account, id, "inbox", false);
            item.summary.source = "smtp_inbound".into();
            item.summary.from = "Shop <orders@shop.example>".into();
            item.summary.mail_guard = guard;
            item.body_cached = false;
            c.save_cached_email(&item).unwrap();
        }

        // The first row cannot be judged again, so it takes no place in the batch.
        let stale = c.stale_mail_guards(1).unwrap();
        assert_eq!(stale, [unread]);
        assert!(c.refresh_mail_guards(&stale, &mut None).unwrap());
        assert!(c.stale_mail_guards(1).unwrap().is_empty());
        let kept = c.load_cached_email(&evicted).unwrap().unwrap();
        assert_eq!(kept.summary.mail_guard, Some(judged.clone()));

        // Feedback without the body changes the spam track alone.
        for label in ["spam", "not_spam", "clear"] {
            let verdict = c.email_guard_feedback(&evicted, label).unwrap();
            assert_eq!(verdict.category, judged.category);
        }
    }

    #[test]
    fn reader_upgrades_old_mail_before_contact_images_and_rechecks_reset() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let id = "eb".repeat(32);
        c.contact_upsert(
            None,
            None,
            serde_json::from_value(json!({
                "nickname": "Vendor",
                "external_emails": [{ "address": "team@vendor.org", "auto_load_images": true }]
            }))
            .unwrap(),
        )
        .unwrap();
        c.test_seed_email_for_guard(
            &id,
            "inbox",
            "team@vendor.org",
            "Welcome",
            Some(r#"<input type="password"><img src="https://vendor.org/image.png">"#),
            vec![],
            vec![],
        )
        .unwrap();
        c.test_clear_mail_guard(&id).unwrap();
        assert!(
            c.load_cached_email(&id)
                .unwrap()
                .unwrap()
                .summary
                .mail_guard
                .is_none()
        );
        let read = || c.email_reader_local(&id, false, true).unwrap();
        let reader = read();
        assert_eq!(reader["summary"]["mail_guard"]["phishing"]["level"], "high");
        assert_eq!(reader["blocked_remote_images"], 1);
        assert!(reader["contact_images_allowed"].is_null());
        // A full scan by the old engine may have missed a link or form. Refresh it before
        // trusting the sender's image setting, even when there was no owner feedback.
        let mut old = c.load_cached_email(&id).unwrap().unwrap();
        old.summary.mail_guard = Some(GuardVerdict {
            engine_rev: 1,
            body_evaluated: true,
            ..Default::default()
        });
        c.save_cached_email(&old).unwrap();
        let refreshed = read();
        assert_eq!(refreshed["blocked_remote_images"], 1);
        assert_eq!(
            refreshed["summary"]["mail_guard"]["engine_rev"],
            mail_model::ENGINE_REV
        );
        c.email_guard_feedback(&id, "not_spam").unwrap();
        assert_eq!(read()["contact_images_allowed"], true);
        c.update_email_guard_config(None, true).unwrap();
        assert_eq!(read()["blocked_remote_images"], 1);
    }

    /// Markup that other readers hide or take apart in another way.
    #[test]
    fn every_link_the_reader_shows_is_judged() {
        let dir = crate::testing::TempDir::new();
        let c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let link = r#"<a href="https://evil.org/x">https://paypal.com</a>"#;
        let styled = |style: &str| {
            format!(r#"<a href="https://evil.org/x"><i style="{style}">https://paypal.com</i></a>"#)
        };
        assert!(
            !read_html(&styled("opacity:0"), || true, |_| None)
                .html
                .contains("https://pay")
        );
        for html in [
            link.into(),
            styled("font-size:0"),
            styled("opacity:0.01"),
            styled("max-height:0"),
            styled("color:#fff;background:#fff"),
            format!("<style><!--</style>{link}"),
            format!("<style>x</ style>{link}"),
            format!("<textarea><style></textarea>{link}"),
            format!("<svg><title/></svg>{link}"),
            format!(
                r#"<p title="{}><style>">intro</p>{link}"#,
                "a".repeat(9_000)
            ),
            format!("<style>{}</style>{link}", "a{b:c}".repeat(40_000)),
            format!("<p hidden><hr>{link}"),
            format!(
                "{}{link}",
                r#"<a href="https://studio.org/"></a>"#.repeat(200)
            ),
            r#"<a href="https://evil.org/x"><area>https://paypal.com</a>"#.into(),
            link.replace("paypal", "pay&ZeroWidthSpace;pal"),
        ] {
            let shown = read_html(&html, || true, |_| None).html;
            let start: String = html.chars().take(80).collect();
            assert!(
                shown.contains("https://evil.org/x") && shown.contains("https://pay"),
                "{start}"
            );
            let item = sample_email(&account, &"e1".repeat(32), "inbox", false);
            let body = CachedEmailBody {
                html: Some(html),
                ..CachedEmailBody::default()
            };
            let verdict = c
                .evaluate_item_guard(&item, Some(&body), false)
                .unwrap()
                .unwrap();
            let mut reasons = verdict.phishing.reasons.iter();
            assert!(
                reasons.any(|r| r.code == GuardReasonCode::LinkTextMismatch),
                "{start}"
            );
        }
    }

    #[test]
    fn a_saved_contact_is_not_taken_for_an_impostor() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let seed = |c: &Client, id: &str| {
            c.test_seed_email_for_guard(
                &id.repeat(32),
                "inbox",
                "Apple Chen <apple.chen@studio.org>",
                "See you at noon",
                None,
                vec![],
                vec![],
            )
            .unwrap()
            .phishing
            .level
        };
        assert_eq!(seed(&c, "f1"), RiskLevel::High);
        c.contact_upsert(
            None,
            None,
            serde_json::from_value(json!({
                "nickname": "Apple Chen",
                "external_emails": [{ "address": "apple.chen@studio.org" }]
            }))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(seed(&c, "f2"), RiskLevel::None);
    }

    #[test]
    fn mail_opens_and_moves_while_the_learner_cannot_be_read() {
        let dir = crate::testing::TempDir::new();
        let c = crate::testing::unlocked(&dir.0, false, None);
        let id = "ed".repeat(32);
        c.test_seed_email_for_guard(
            &id,
            "screener",
            "team@vendor.org",
            "Hello",
            None,
            vec![],
            vec![],
        )
        .unwrap();
        // Another device runs a newer version with a format this one does not know.
        c.write(
            MAIL_GUARD_KIND,
            mail_guard_object(&c.mail_guard_identity().unwrap().0),
            None,
            false,
            &canonical(&json!({"format": "mailmodel-state/2"})),
            None,
        )
        .unwrap();
        assert!(c.load_mail_guard_state().is_err());

        let item = c.load_cached_email(&id).unwrap().unwrap();
        let reader = c.email_reader_local(&id, false, true).unwrap();
        assert_eq!(reader["text"], "Hello");
        assert_eq!(
            c.learn_screener_decision(&item, "allow"),
            item.summary.mail_guard
        );
    }

    #[test]
    fn votes_between_two_sync_passes_make_one_revision() {
        let dir = crate::testing::TempDir::new();
        let c = crate::testing::unlocked(&dir.0, false, None);
        let object = mail_guard_object(&c.mail_guard_identity().unwrap().0);
        let revisions = || c.workspace.store.versions(&object).unwrap().len();
        let mut staged = c.local_change().unwrap();
        for n in 1..=5 {
            let id = format!("d{n}").repeat(32);
            let from = format!("team@studio-{n}.org");
            c.test_seed_email_for_guard(&id, "screener", &from, "Hello", None, vec![], vec![])
                .unwrap();
            let item = c.load_cached_email(&id).unwrap().unwrap();
            c.learn_screener_decision(&item, "allow");
            // Each vote makes a pass start soon.
            let change = c.local_change().unwrap();
            assert!(change > staged);
            staged = change;
        }
        assert_eq!(c.email_guard_config().unwrap()["learned_ham"], 5);
        assert_eq!(revisions(), 0);
        for _ in 0..2 {
            c.flush_pending_mail_guard().unwrap();
            assert_eq!(revisions(), 1);
        }
        let head = c.current(&object).unwrap().0;
        assert_eq!(c.open_guard_state(&head).unwrap().total_ham, 5);
        assert_eq!(
            c.workspace.store.meta::<u64>(MAIL_GUARD_STAGED).unwrap(),
            None
        );
    }

    #[test]
    fn sync_consolidates_offline_votes_and_retries_staged_edits_once() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let (account, salt) = c.mail_guard_identity().unwrap();
        let id = mail_guard_object(&account);
        let sketch =
            mail_model::build_sketch_features(&salt, "offers@vendor.org", "vendor.org", &[], &[]);
        for name in ["mail-a", "mail-b"] {
            let mut state = MailGuardStateV1::default();
            state.apply_feedback(&salt, name, 1, Some(FeedbackLabel::Spam), &sketch);
            c.write(
                MAIL_GUARD_KIND,
                id.clone(),
                None,
                false,
                &encode_guard_state(&state),
                None,
            )
            .unwrap();
        }
        let store = &c.workspace.store;
        assert_eq!(store.count_conflicts(MAIL_GUARD_KIND).unwrap(), 1);
        c.flush_pending_mail_guard().unwrap();
        assert_eq!(store.count_conflicts(MAIL_GUARD_KIND).unwrap(), 0);
        let merged = store.head(&id).unwrap();
        let mut state = c.open_guard_state(&c.current(&id).unwrap().0).unwrap();
        assert_eq!(state.total_spam, 2);
        c.flush_pending_mail_guard().unwrap();
        assert_eq!(store.head(&id).unwrap(), merged);

        let roots = c.root.take();
        state.apply_feedback(&salt, "mail-a", 2, None, &sketch);
        c.persist_mail_guard_state(&state).unwrap();
        assert!(c.load_local_guard_mirror().unwrap().pending_sync);
        c.root = roots;
        c.flush_pending_mail_guard().unwrap();
        assert!(!c.load_local_guard_mirror().unwrap().pending_sync);
        assert_eq!(
            c.open_guard_state(&c.current(&id).unwrap().0)
                .unwrap()
                .total_spam,
            1
        );
    }

    #[test]
    fn full_feedback_ring_fits_the_synced_record_budget() {
        let mut state = MailGuardStateV1::default();
        let salt = [3; 16];
        for i in 0..900u64 {
            let sketch = mail_model::SketchFeatures {
                weighted_keys: (0..58).map(|k| (u64::MAX - i * 58 - k, 2)).collect(),
                ..Default::default()
            };
            state.apply_feedback(
                &salt,
                &i.to_string(),
                20_000,
                Some(FeedbackLabel::Spam),
                &sketch,
            );
        }
        assert_eq!(state.recent_feedback.len(), MAX_RECENT_FEEDBACK);
        assert_eq!(
            state.recent_feedback.len() + state.history.len(),
            900usize.min(MAX_VOTES)
        );
        for i in 0..64 {
            for j in 0..16 {
                state.record_approved_alias_domain(
                    &salt,
                    &format!("alias-{i}@dmsg.net"),
                    &format!("domain{j}.org"),
                );
            }
        }
        let encoded = encode_guard_state(&state);
        assert!(
            encoded.len() <= 64 * 1024,
            "encoded len = {}",
            encoded.len()
        );
        assert_eq!(decode_guard_state(&encoded).unwrap(), state);
    }

    #[test]
    fn cross_device_user_verdict_syncs_into_reader_and_survives_ring_eviction() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let id = "ec".repeat(32);
        c.contact_upsert(
            None,
            None,
            serde_json::from_value(json!({
                "nickname": "Partner",
                "external_emails": [{ "address": "team@partner.org", "auto_load_images": true }]
            }))
            .unwrap(),
        )
        .unwrap();
        // Device B evaluated the message inline upon arrival (`user_verdict: None`, phishing = High).
        c.test_seed_email_for_guard(
            &id,
            "inbox",
            "team@partner.org",
            "Portal access",
            Some(r#"<input type="password"><img src="https://partner.org/logo.png">"#),
            vec![],
            vec![],
        )
        .unwrap();
        let initial = c.email_reader_local(&id, false, true).unwrap();
        assert_eq!(initial["blocked_remote_images"], 1);
        assert!(initial["summary"]["mail_guard"]["user_verdict"].is_null());

        // Simulate Device A syncing `NotSpam` for `id` in `kind = "mail_guard"` without touching Device B's cached email item.
        let (mut synced_state, salt) = c.load_mail_guard_state().unwrap();
        let sketch =
            mail_model::build_sketch_features(&salt, "team@partner.org", "partner.org", &[], &[]);
        assert!(synced_state.apply_feedback(
            &salt,
            &id,
            20_800,
            Some(FeedbackLabel::NotSpam),
            &sketch
        ));
        c.persist_mail_guard_state(&synced_state).unwrap();

        // Opening the message on Device B must pick up the synced `NotSpam` override even though `existing.user_verdict` was `None`!
        let after_remote_not_spam = c.email_reader_local(&id, false, true).unwrap();
        assert_eq!(
            after_remote_not_spam["summary"]["mail_guard"]["user_verdict"],
            "not_spam"
        );
        assert_eq!(after_remote_not_spam["contact_images_allowed"], true);
        assert_eq!(after_remote_not_spam["blocked_remote_images"], 0);

        // Push 300 subsequent explicit overrides so `id` ages completely out of the 256-entry `recent_feedback` ring.
        let (mut evicted_state, _) = c.load_mail_guard_state().unwrap();
        for idx in 0..300u32 {
            evicted_state.apply_feedback(
                &salt,
                &format!("other-explicit-{idx}"),
                20_801,
                Some(FeedbackLabel::Spam),
                &sketch,
            );
        }
        assert_eq!(
            evicted_state.lookup_feedback(&salt, &id),
            FeedbackLookup::Absent
        );
        c.persist_mail_guard_state(&evicted_state).unwrap();

        // Re-opening `id` must NOT erase the user's `NotSpam` override after ring eviction!
        let after_eviction = c.email_reader_local(&id, false, true).unwrap();
        assert_eq!(
            after_eviction["summary"]["mail_guard"]["user_verdict"],
            "not_spam"
        );
        assert_eq!(after_eviction["contact_images_allowed"], true);

        // Explicit `"clear"` still clears `NotSpam` even after ring eviction, and `reset_learned` clears any remaining overrides.
        let cleared = c.email_guard_feedback(&id, "clear").unwrap();
        assert_eq!(cleared.user_verdict, None);
        assert!(cleared.has_phishing_warning());
    }

    #[test]
    fn remote_undo_is_not_resurrected_by_stale_local_mirror() {
        let dir = crate::testing::TempDir::new();
        let c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let id = "77".repeat(32);

        let mut item = sample_email(&account, &id, "inbox", false);
        item.summary.source = "smtp_inbound".into();
        item.summary.from = "promo@noisy-vendor.org".into();
        let body = CachedEmailBody {
            text: "Buy exclusive deals now".into(),
            ..CachedEmailBody::default()
        };
        c.save_cached_email_body(&id, &body).unwrap();
        c.save_cached_email(&item).unwrap();

        // Step 1: Mark spam (writes synced vault rev 1 + mirror with total_spam = 1).
        let _ = c.email_guard_feedback(&id, "spam").unwrap();
        c.flush_pending_mail_guard().unwrap();
        assert_eq!(c.load_mail_guard_state().unwrap().0.total_spam, 1);
        let stale_mirror = c.load_local_guard_mirror().unwrap();
        assert_eq!(stale_mirror.state.total_spam, 1);
        assert!(!stale_mirror.pending_sync);

        // Step 2: Undo via `clear` (writes synced vault rev 2 with total_spam = 0).
        let _ = c.email_guard_feedback(&id, "clear").unwrap();
        c.flush_pending_mail_guard().unwrap();
        assert_eq!(c.load_mail_guard_state().unwrap().0.total_spam, 0);

        // Step 3: Simulate another device whose local mirror was still stuck at rev 1 (pending_sync = false)
        // after pulling rev 2 into vault head. Reloading must NOT resurrect total_spam = 1!
        c.workspace
            .put_private(c.keys().unwrap(), LOCAL_GUARD_MIRROR_KEY, &stale_mirror)
            .unwrap();
        let (reloaded, _) = c.load_mail_guard_state().unwrap();
        assert_eq!(reloaded.total_spam, 0);
        assert!(reloaded.features.is_empty());
    }

    #[test]
    fn staged_guard_votes_count_toward_pending_sync_and_notification_relays_do_not_poison_names() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let baseline_pending = c.status().unwrap().pending_sync;

        // 1. Staged mail_guard feedback increments `status().pending_sync` and `local_only().pending_sync`
        // immediately before `flush_pending_mail_guard` writes the vault revision.
        let spam_id = "81".repeat(32);
        let mut spam_item = sample_email(&account, &spam_id, "inbox", false);
        spam_item.summary.source = "smtp_inbound".into();
        spam_item.summary.from = "offer@noisy.example".into();
        c.save_cached_email_body(&spam_id, &CachedEmailBody::default())
            .unwrap();
        c.save_cached_email(&spam_item).unwrap();
        let _ = c.email_guard_feedback(&spam_id, "spam").unwrap();
        assert_eq!(c.status().unwrap().pending_sync, baseline_pending + 1);
        assert_eq!(c.local_only().unwrap().pending_sync, baseline_pending + 1);

        c.flush_pending_mail_guard().unwrap();
        assert_eq!(c.status().unwrap().pending_sync, baseline_pending + 1);

        // 2. Allowing `notifications@github.com` or having DMARC-failed Screener mail must not bind
        // commenters' names to the relay address, while Sent `Cc` recipients ARE learned.
        let mut sent = sample_email(&account, &"82".repeat(32), "sent", true);
        sent.summary.source = "sent".into();
        sent.summary.to = vec!["team@partner.org".into()];
        sent.cc = vec!["Elena Rostova <elena@rostova.org>".into()];
        c.save_cached_email(&sent).unwrap();

        for (nickname, address) in [
            ("GitHub", "notifications@github.com"),
            ("Alice", "alice@corp.org"),
        ] {
            let _ = c
                .contact_upsert(
                    None,
                    None,
                    serde_json::from_value(json!({
                        "nickname": nickname,
                        "external_emails": [{
                            "address": address,
                            "trust_screener": true,
                            "auto_load_images": false
                        }]
                    }))
                    .unwrap(),
                )
                .unwrap();
        }

        let mut gh = sample_email(&account, &"83".repeat(32), "inbox", false);
        gh.summary.source = "smtp_inbound".into();
        gh.summary.from = "David Miller <notifications@github.com>".into();
        gh.summary.dmarc_pass = Some(true);
        c.save_cached_email(&gh).unwrap();

        let mut forged = sample_email(&account, &"84".repeat(32), "screener", false);
        forged.summary.source = "smtp_inbound".into();
        forged.summary.from = " Clara Oswald < alice@corp.org > ".into();
        forged.summary.dmarc_pass = Some(false);
        c.save_cached_email(&forged).unwrap();

        let oracle = c.build_correspondent_oracle().unwrap();
        assert_eq!(
            oracle.addresses_of_person(&person_key("Elena Rostova").unwrap()),
            vec!["elena@rostova.org"]
        );
        assert!(
            oracle
                .addresses_of_person(&person_key("David Miller").unwrap())
                .is_empty()
        );
        assert!(
            oracle
                .addresses_of_person(&person_key("Clara Oswald").unwrap())
                .is_empty()
        );
    }
}
