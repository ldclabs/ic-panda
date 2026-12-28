//! Client integration for `dmsg_mail_guard`: correspondent trust oracle, `VRK_g`-encrypted
//! CRDT online learner sync (`kind = "mail_guard"`), privacy-alias profiling, and evaluation.

use super::*;
use crate::content::record as decode_object_row;
use dmsg_mail_guard::{
    AttachmentMeta, CorrespondentOracle, FeedbackLabel, GuardMessage, GuardVerdict,
    MAIL_GUARD_STATE_FORMAT, MailGuard, MailGuardStateV1, MessageSource, TransportAuth,
    derive_guard_salt, extract_message, extract_online_sketch, is_lookalike_domain,
    links::{parse_sender, registrable_domain},
};
use serde_json::{Value, json};

/// Synced encrypted content kind for per-account `MailGuardStateV1` in `AccountDO`'s `vault` lane.
pub const MAIL_GUARD_KIND: &str = "mail_guard";

/// Local LDK mirror key keeping passive alias observations and offline edits even during rekey windows.
const LOCAL_GUARD_MIRROR_KEY: &str = "mail-guard-local-v1";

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

struct WorkspaceCorrespondents {
    trusted_contacts: BTreeSet<String>,
    sent_recipients: BTreeSet<String>,
    known_domains: BTreeSet<String>,
}

impl Drop for WorkspaceCorrespondents {
    fn drop(&mut self) {
        for mut s in std::mem::take(&mut self.trusted_contacts) {
            zeroize::Zeroize::zeroize(&mut s);
        }
        for mut s in std::mem::take(&mut self.sent_recipients) {
            zeroize::Zeroize::zeroize(&mut s);
        }
        for mut s in std::mem::take(&mut self.known_domains) {
            zeroize::Zeroize::zeroize(&mut s);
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
        if sender_reg_domain.is_empty() || self.known_domains.contains(sender_reg_domain) {
            return None;
        }
        self.known_domains
            .iter()
            .find(|known| is_lookalike_domain(sender_reg_domain, known))
            .cloned()
    }
}

/// Correspondent index and learner state loaded once for a batch of evaluations.
pub(super) struct GuardContext {
    oracle: WorkspaceCorrespondents,
    state: MailGuardStateV1,
    salt: [u8; 16],
    alias_changed: bool,
}

impl GuardContext {
    /// Evaluate a received email item (`None` for outgoing `sent` copies).
    /// Pass `record_passive_alias = true` only on first sync of a new row so re-evaluating on body
    /// load does not double-count the same message toward a privacy alias profile.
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
        let verdict = evaluate_for_item(&self.state, &self.salt, &self.oracle, item, body);

        // Passively record approved inbox deliveries to dedicated privacy aliases in the local LDK mirror
        // (zero background cloud upload traffic).
        if record_passive_alias
            && s.folder == "inbox"
            && s.source == "smtp_inbound"
            && !verdict.has_phishing_warning()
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
            && let Some(rcpt) = s.rcpt_to.as_deref()
        {
            let sender = parse_sender(&s.from);
            if !sender.registrable.is_empty() {
                let before_profiles = self.state.alias_profiles.clone();
                self.state
                    .record_approved_alias_domain(&self.salt, rcpt, &sender.registrable);
                self.alias_changed |= self.state.alias_profiles != before_profiles;
            }
        }

        Some(verdict)
    }
}

fn is_received(s: &EmailMessageSummary) -> bool {
    s.source != "sent" && s.folder != "sent" && s.source != "legacy_letter"
}

impl Client {
    /// Load the correspondent index and learner state shared by a batch of evaluations.
    pub(super) fn guard_context(&self) -> Result<GuardContext> {
        let oracle = self.build_correspondent_oracle()?;
        let (state, salt) = self.load_mail_guard_state()?;
        Ok(GuardContext {
            oracle,
            state,
            salt,
            alias_changed: false,
        })
    }

    /// Keep passive alias observations gathered by `ctx` in the local mirror. Best effort.
    pub(super) fn save_guard_context(&self, ctx: &mut GuardContext) {
        if std::mem::take(&mut ctx.alias_changed) {
            let _ = self.persist_mail_guard_state(&ctx.state, false);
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
            && mirror.state.format == MAIL_GUARD_STATE_FORMAT
            && mirror.state.v == 1
        {
            return Some(mirror);
        }
        // Backward compatibility with early un-wrapped `MailGuardStateV1` mirror entries.
        self.workspace
            .private::<MailGuardStateV1>(keys, LOCAL_GUARD_MIRROR_KEY)
            .ok()
            .flatten()
            .filter(|s| s.format == MAIL_GUARD_STATE_FORMAT && s.v == 1)
            .map(|state| LocalGuardMirror {
                state,
                pending_sync: false,
                base_rev: None,
            })
    }

    /// Load and CRDT-merge the account's `MailGuardStateV1` across synced head, conflict branches,
    /// and the local LDK mirror without mutating storage.
    pub(crate) fn load_mail_guard_state(&self) -> Result<(MailGuardStateV1, [u8; 16])> {
        let (account, salt) = self.mail_guard_identity()?;
        let mirror = self.load_local_guard_mirror();
        let mut head: Option<(String, MailGuardStateV1)> = None;
        let mut conflict_branches: Vec<MailGuardStateV1> = Vec::new();

        if let Ok(roots) = self.roots() {
            let obj_id = mail_guard_object(&account);
            if let Ok((row, head_obj)) = self.current(&obj_id)
                && let Ok(plain) = head_obj.open(self.environment(), roots)
                && let Ok(head_state) = decode::<MailGuardStateV1>(&plain, MAX_RECORD)
                && head_state.format == MAIL_GUARD_STATE_FORMAT
                && head_state.v == 1
            {
                head = Some((row.revision, head_state));
            }
            if let Ok(conflicts) = self.workspace.store.conflicts(MAIL_GUARD_KIND) {
                for row in conflicts {
                    if row.item != obj_id {
                        continue;
                    }
                    if let Ok(obj) = decode_object_row(&row)
                        && let Ok(plain) = obj.open(self.environment(), roots)
                        && let Ok(branch) = decode::<MailGuardStateV1>(&plain, MAX_RECORD)
                        && branch.format == MAIL_GUARD_STATE_FORMAT
                        && branch.v == 1
                    {
                        conflict_branches.push(branch);
                    }
                }
            }
        }

        let state = if let Some((head_rev, mut synced)) = head {
            for branch in &conflict_branches {
                synced.merge_crdt(branch);
            }
            if let Some(m) = mirror {
                if m.pending_sync {
                    if m.base_rev.as_deref() == Some(head_rev.as_str())
                        && conflict_branches.is_empty()
                    {
                        // Local unsynced edit (including an Undo) rests directly on this head.
                        synced = m.state;
                    } else {
                        synced.merge_crdt(&m.state);
                    }
                } else {
                    // Only merge monotonic passive alias observations; never merge stale
                    // counter snapshots over a newer synced head (which would resurrect Undos).
                    synced.merge_alias_profiles(&m.state.alias_profiles);
                }
            }
            synced
        } else {
            let mut acc = mirror.map(|m| m.state).unwrap_or_default();
            for branch in &conflict_branches {
                acc.merge_crdt(branch);
            }
            acc
        };

        Ok((state, salt))
    }

    fn persist_mail_guard_state(
        &self,
        state: &MailGuardStateV1,
        sync_to_vault: bool,
    ) -> Result<()> {
        let keys = self.keys()?;
        if sync_to_vault && !self.is_local() {
            let (account, _) = self.mail_guard_identity()?;
            let obj_id = mail_guard_object(&account);
            let parent_rev = self.current(&obj_id).ok().map(|(row, _)| row.revision);
            let payload = Zeroizing::new(canonical(state));
            match self.write(
                MAIL_GUARD_KIND,
                obj_id.clone(),
                parent_rev.clone(),
                false,
                &payload,
                None,
            ) {
                Ok((record, _)) => {
                    if let Ok(conflicts) = self.workspace.store.conflicts(MAIL_GUARD_KIND) {
                        for row in conflicts {
                            if row.item == obj_id && row.key != record.key {
                                let _ = self.workspace.store.set_resolved(&row.key);
                            }
                        }
                    }
                    let mirror = LocalGuardMirror {
                        state: state.clone(),
                        pending_sync: false,
                        base_rev: Some(record.revision),
                    };
                    self.workspace
                        .put_private(keys, LOCAL_GUARD_MIRROR_KEY, &mirror)?;
                }
                Err(_) => {
                    // Vault roots temporarily unavailable (e.g. rekey pending): stage locally.
                    let mirror = LocalGuardMirror {
                        state: state.clone(),
                        pending_sync: true,
                        base_rev: parent_rev,
                    };
                    self.workspace
                        .put_private(keys, LOCAL_GUARD_MIRROR_KEY, &mirror)?;
                }
            }
            return Ok(());
        }

        let prev = self.load_local_guard_mirror();
        let mirror = LocalGuardMirror {
            state: state.clone(),
            pending_sync: prev.as_ref().is_some_and(|m| m.pending_sync),
            base_rev: prev.and_then(|m| m.base_rev),
        };
        self.workspace
            .put_private(keys, LOCAL_GUARD_MIRROR_KEY, &mirror)?;
        Ok(())
    }

    fn build_correspondent_oracle(&self) -> Result<WorkspaceCorrespondents> {
        let (sent_recipients, mut known_domains) = self.sent_correspondents().unwrap_or_default();
        let mut trusted_contacts = BTreeSet::new();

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
                    if ext.trust_screener {
                        trusted_contacts.insert(addr.clone());
                    }
                    if let Some((_, dom)) = addr.rsplit_once('@') {
                        let reg = registrable_domain(dom);
                        if !reg.is_empty() {
                            known_domains.insert(reg);
                        }
                    }
                }
            }
        }

        Ok(WorkspaceCorrespondents {
            trusted_contacts,
            sent_recipients,
            known_domains,
        })
    }

    /// Evaluate `dmsg_mail_guard` on one received email item (`None` for outgoing `sent` copies).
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

    /// Return the prose-free [`dmsg_mail_guard::RedactedAgentGuard`] for `email_id`, evaluating
    /// on the fly if the cached email predates `dmsg_mail_guard` or only had a header-only verdict.
    pub fn email_guard_for_agent(
        &self,
        email_id: &str,
    ) -> Result<Option<dmsg_mail_guard::RedactedAgentGuard>> {
        let Some(cached) = self.load_cached_email(email_id)? else {
            return Err(Error::NotFound);
        };
        if let Some(ref existing) = cached.summary.mail_guard
            && (existing.body_evaluated || !cached.body_cached)
        {
            return Ok(Some(existing.redacted_for_agent()));
        }
        let body = self
            .load_cached_email_body_selective(email_id, Some(false))?
            .map(|(b, _)| b);
        Ok(self
            .evaluate_item_guard(&cached, body.as_ref(), false)?
            .map(|v| v.redacted_for_agent()))
    }

    /// Record explicit online-learning feedback when the user decides `"allow"` or `"block"` in Screener.
    pub(super) fn record_screener_guard_decision(
        &self,
        item: &CachedEmailItem,
        body: Option<&CachedEmailBody>,
        decision: &str,
    ) -> Result<Option<GuardVerdict>> {
        let label = match decision {
            "allow" => FeedbackLabel::NotSpam,
            "block" => FeedbackLabel::Spam,
            _ => return Ok(item.summary.mail_guard.clone()),
        };
        let (mut state, salt) = self.load_mail_guard_state()?;
        if label == FeedbackLabel::NotSpam {
            let oracle = self.build_correspondent_oracle()?;
            let current = evaluate_for_item(&state, &salt, &oracle, item, body);
            // Allowing the sender is not an explicit "not spam" on a phishing warning: keep the
            // warning and do not learn the message as ham.
            if current.has_phishing_warning() {
                return Ok(Some(current));
            }
        }
        let day = (now_ms() / 86_400_000) as u16;
        let changed = apply_feedback_for_item(&mut state, &salt, day, Some(label), item, body);

        if decision == "allow"
            && let Some(rcpt) = item.summary.rcpt_to.as_deref()
        {
            let sender = parse_sender(&item.summary.from);
            if !sender.registrable.is_empty() {
                state.record_approved_alias_domain(&salt, rcpt, &sender.registrable);
            }
        }

        if changed || decision == "allow" {
            self.persist_mail_guard_state(&state, true)?;
        }

        if decision == "allow" {
            let oracle = self.build_correspondent_oracle()?;
            Ok(Some(evaluate_for_item(&state, &salt, &oracle, item, body)))
        } else {
            Ok(None)
        }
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
            item.summary.source != "sent" && item.summary.source != "legacy_letter",
            Error::InvalidInput("outgoing or legacy message".into()),
        )?;
        let body = self
            .load_cached_email_body_selective(email_id, Some(false))?
            .map(|(b, _)| b);

        let (mut state, salt) = self.load_mail_guard_state()?;
        let day = (now_ms() / 86_400_000) as u16;
        if apply_feedback_for_item(&mut state, &salt, day, label, &item, body.as_ref()) {
            self.persist_mail_guard_state(&state, true)?;
        }

        let oracle = self.build_correspondent_oracle()?;
        let updated = evaluate_for_item(&state, &salt, &oracle, &item, body.as_ref());
        item.summary.mail_guard = Some(updated.clone());
        self.save_cached_email(&item)?;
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
            self.persist_mail_guard_state(&state, true)?;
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
        let mut item = CachedEmailItem {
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
                subject: "Structured payload test".into(),
                snippet: text.into(),
                date_ms: 1_760_000_000_000,
                stored_at: 1_760_000_000_000,
                expires_at: None,
                read: false,
                starred: false,
                has_attachments: !attachments.is_empty(),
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
        };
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

fn evaluate_for_item(
    state: &MailGuardStateV1,
    salt: &[u8; 16],
    oracle: &dyn CorrespondentOracle,
    item: &CachedEmailItem,
    body: Option<&CachedEmailBody>,
) -> GuardVerdict {
    with_guard_message(item, body, |guard_msg| {
        MailGuard::new().evaluate(
            guard_msg,
            oracle,
            Some((state, salt)),
            Some(&item.summary.email_id),
        )
    })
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

fn with_guard_message<R>(
    item: &CachedEmailItem,
    body: Option<&CachedEmailBody>,
    run: impl FnOnce(&GuardMessage<'_>) -> R,
) -> R {
    let s = &item.summary;
    let source = if s.wire_format.as_deref() == Some("pqmail/1") {
        MessageSource::PqmailExternal
    } else if s.source == "dmsg_internal" {
        MessageSource::DmsgInternal
    } else if s.source == "legacy_letter" {
        MessageSource::LegacyLetter
    } else {
        MessageSource::SmtpInbound
    };

    let dmarc_pass = item
        .auth_results
        .as_ref()
        .and_then(|a| a["dmarc_pass"].as_bool())
        .or(s.dmarc_pass);
    let author_pass = item
        .auth_results
        .as_ref()
        .and_then(|a| a["author_pass"].as_bool())
        .or(dmarc_pass);
    let mx_dnsbl_hits = item
        .auth_results
        .as_ref()
        .and_then(|a| a["dnsbl_hits"].as_u64())
        .unwrap_or(0)
        .min(255) as u8;

    let outer_from_mismatch = s
        .spoof_warnings
        .iter()
        .any(|w| matches!(w, EmailSpoofWarning::OuterFromMismatch { .. }));
    let resealed_forward = s
        .spoof_warnings
        .iter()
        .any(|w| matches!(w, EmailSpoofWarning::ResealedForwardDetected { .. }));

    let auth = TransportAuth {
        source,
        dmarc_pass,
        author_pass,
        crypto_signature_verified: s.signature_verified,
        outer_from_mismatch,
        resealed_forward,
        mx_dnsbl_hits,
    };

    let reply_to_refs: Vec<&str> = body
        .map(|b| b.reply_to.iter().map(String::as_str).collect())
        .unwrap_or_default();

    let mut attachments: Vec<AttachmentMeta<'_>> = Vec::new();
    if let Some(b) = body {
        let html_lower = b.html.as_deref().map(str::to_ascii_lowercase);
        attachments.reserve(b.attachments.len() + b.cloud_attachments.len());
        for (idx, att) in b.attachments.iter().enumerate() {
            let base_mime = att
                .content_type
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let cid_clean = b
                .content_ids
                .get(idx)
                .map(|cid| cid.trim().trim_matches(['<', '>']).to_ascii_lowercase())
                .unwrap_or_default();
            // Only exempt true inline `cid:` image parts that are actually referenced in the HTML body
            // (prevents bypassing HtmlAttachment by slapping an unused Content-ID header on `login.html`).
            let is_inline_cid = base_mime.starts_with("image/")
                && !cid_clean.is_empty()
                && html_lower
                    .as_deref()
                    .is_some_and(|h| h.contains(&format!("cid:{cid_clean}")));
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
        has_list_headers: body.is_some_and(|b| b.has_list_headers),
        is_ai_origin,
        auth,
    };

    run(&msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::email::tests::sample_email;
    use dmsg_mail_guard::{GuardReasonCode, RiskLevel};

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
        c.save_cached_email(&sent_item).unwrap();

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
        assert!(
            v_alias
                .phishing
                .reasons
                .iter()
                .any(|r| r.code == GuardReasonCode::AliasUnexpectedDomain)
        );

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
        assert_eq!(v_clean.user_verdict, Some(FeedbackLabel::NotSpam));
        assert_eq!(c.email_guard_config().unwrap()["learned_ham"], json!(1));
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
        assert_eq!(c.load_mail_guard_state().unwrap().0.total_spam, 1);
        let stale_mirror = c.load_local_guard_mirror().unwrap();
        assert_eq!(stale_mirror.state.total_spam, 1);
        assert!(!stale_mirror.pending_sync);

        // Step 2: Undo via `clear` (writes synced vault rev 2 with total_spam = 0).
        let _ = c.email_guard_feedback(&id, "clear").unwrap();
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
}
