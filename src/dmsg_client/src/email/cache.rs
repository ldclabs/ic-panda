//! Keep the original email-item and email-body records readable by released clients.
//! What they do not know is kept in companion records under the same local key.
use super::*;

const PQMAIL_ITEM_PREFIX: &str = "pqmail-item:";
pub(super) const PQMAIL_BODY_PREFIX: &str = "pqmail-body:";
/// Reply addresses and Content-IDs of a body. Every body has one since all of
/// its text parts are kept; an external body without one is read again.
pub(super) const BODY_DETAILS: &str = "email-body-details:";
/// Recipients who never got a Sent copy's message.
const BOUNCED_PREFIX: &str = "email-bounced:";
const BODY_LIMIT: usize = 2 * MAX_EMAIL_NATIVE_BYTES + 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct PqmailHeaders {
    tier: EmailSecurityTier,
    wire_format: Option<String>,
    blind_copy: bool,
    blind_headers: Option<(Vec<String>, Vec<String>)>,
    warnings: Vec<EmailSpoofWarning>,
    pq_effective: bool,
    signature_verified: bool,
    pq_signed: bool,
    dmarc_pass: Option<bool>,
}

impl EmailMessageSummary {
    pub(super) fn is_inbox_unread(&self, me: &str, blocked: &BTreeSet<String>) -> bool {
        self.folder == "inbox"
            && !self.read
            && self
                .sender_account
                .as_deref()
                .is_none_or(|sender| sender != me && !blocked.contains(sender))
    }
}

impl Client {
    pub(crate) fn is_unread_email(&self, id: &str) -> Result<bool> {
        let Some(item) = self.load_cached_email(id)? else {
            return Ok(false);
        };
        Ok(item.summary.is_inbox_unread(
            &self.account()?.id.to_string(),
            &self.blocked_account_set()?,
        ))
    }

    pub(crate) fn native_email_unread(&self) -> Result<u64> {
        let store = &self.workspace.store;
        if let Some(count) = store.meta(EMAIL_UNREAD_KEY)? {
            return Ok(count);
        }
        self.migrate_email_cache()?;
        let me = self.account()?.id.to_string();
        let blocked = self.blocked_account_set()?;
        let mut count = 0;
        for key in store.sealed_keys(EMAIL_ITEM_PREFIX)? {
            if let Ok(Some(item)) = self.load_cached_email(&key[EMAIL_ITEM_PREFIX.len()..])
                && item.summary.is_inbox_unread(&me, &blocked)
            {
                count += 1;
            }
        }
        store.set_meta(EMAIL_UNREAD_KEY, &count)?;
        Ok(count)
    }

    // Called inside the item transaction. Existing workspaces build the count on first use.
    fn update_email_unread(&self, id: &str, next: Option<&EmailMessageSummary>) -> Result<()> {
        let store = &self.workspace.store;
        let Some(count) = store.meta::<u64>(EMAIL_UNREAD_KEY)? else {
            return Ok(());
        };
        let existing = match self.load_cached_email(id) {
            // It may have been counted. Count again on the next look.
            Err(error) if crate::workspace::unreadable(&error) => {
                return store.delete_meta(EMAIL_UNREAD_KEY);
            }
            item => item?,
        };
        let prev_candidate = existing
            .as_ref()
            .is_some_and(|item| item.summary.folder == "inbox" && !item.summary.read);
        let next_candidate = next.is_some_and(|summary| summary.folder == "inbox" && !summary.read);
        if !prev_candidate && !next_candidate {
            return Ok(());
        }
        let me = self.account()?.id.to_string();
        let blocked = self.blocked_account_set()?;
        let before = prev_candidate
            && existing
                .as_ref()
                .is_some_and(|item| item.summary.is_inbox_unread(&me, &blocked));
        let after =
            next_candidate && next.is_some_and(|summary| summary.is_inbox_unread(&me, &blocked));
        if before != after {
            let updated = if after {
                count + 1
            } else {
                count.saturating_sub(1)
            };
            store.set_meta(EMAIL_UNREAD_KEY, &updated)?;
        }
        Ok(())
    }

    pub(crate) fn save_cached_email(&self, item: &CachedEmailItem) -> Result<()> {
        let id = &item.summary.email_id;
        let keys = self.keys()?;
        let mut base = item.clone();
        let s = &mut base.summary;
        let extension = (matches!(
            s.security_tier,
            EmailSecurityTier::PqmailE2eeTofu | EmailSecurityTier::PqmailE2eeVerified
        ) || s.wire_format.as_deref() == Some("pqmail/1")
            || s.is_bcc_copy
            || s.spoof_warnings.iter().any(|w| {
                matches!(
                    w,
                    EmailSpoofWarning::OuterFromMismatch { .. }
                        | EmailSpoofWarning::ResealedForwardDetected { .. }
                )
            }))
        .then(|| PqmailHeaders {
            tier: s.security_tier,
            wire_format: s.wire_format.clone(),
            blind_copy: s.is_bcc_copy,
            blind_headers: s
                .is_bcc_copy
                .then(|| (std::mem::take(&mut s.to), std::mem::take(&mut base.cc))),
            warnings: s.spoof_warnings.clone(),
            pq_effective: s.pq_effective,
            signature_verified: s.signature_verified,
            pq_signed: s.post_quantum_signed,
            dmarc_pass: s.dmarc_pass,
        });
        if extension.is_some() {
            s.security_tier = EmailSecurityTier::ExternalPlain;
            s.pq_effective = false;
            s.signature_verified = false;
            s.post_quantum_signed = false;
            // A client without PQMail warning support must still block automatic remote images.
            if !s.spoof_warnings.is_empty() {
                s.dmarc_pass = Some(false);
            }
            s.spoof_warnings.retain(|w| {
                !matches!(
                    w,
                    EmailSpoofWarning::OuterFromMismatch { .. }
                        | EmailSpoofWarning::ResealedForwardDetected { .. }
                )
            });
        }
        s.wire_format = None;
        let bounced = std::mem::take(&mut s.bounced);
        // The beta decoder requires every persisted key to survive its typed round trip.
        let mut projection = serde_json::to_value(&base).map_err(|_| Error::IntegrityFailed)?;
        projection["summary"]
            .as_object_mut()
            .ok_or(Error::IntegrityFailed)?
            .remove("is_bcc_copy");
        self.workspace.store.atomic(|_| {
            self.update_email_unread(id, Some(&item.summary))?;
            let key = format!("{PQMAIL_ITEM_PREFIX}{id}");
            match &extension {
                Some(extra) => self.workspace.put_private(keys, &key, extra)?,
                None => self.workspace.delete_private(&key)?,
            }
            if !bounced.is_empty() {
                self.workspace
                    .put_private(keys, &format!("{BOUNCED_PREFIX}{id}"), &bounced)?;
            }
            self.workspace
                .put_private(keys, &format!("{EMAIL_ITEM_PREFIX}{id}"), &projection)
        })?;
        self.email_index
            .put(self.workspace.store.rollbacks(), id, Some(item));
        Ok(())
    }

    /// The stored headers of a message the relay is about to replace or remove.
    /// A record that does not open counts as absent: the relay's copy rebuilds
    /// it, and one damaged row never stops the mailbox.
    pub(super) fn known_email(&self, id: &str) -> Result<Option<CachedEmailItem>> {
        match self.load_cached_email(id) {
            Err(error) if crate::workspace::unreadable(&error) => {
                crate::diagnostic::Diagnostic::new("client", "corrupt").emit();
                Ok(None)
            }
            item => item,
        }
    }

    pub(crate) fn load_cached_email(&self, id: &str) -> Result<Option<CachedEmailItem>> {
        let keys = self.keys()?;
        let Some(mut item) = self
            .workspace
            .private::<CachedEmailItem>(keys, &format!("{EMAIL_ITEM_PREFIX}{id}"))?
        else {
            return Ok(None);
        };
        let s = &mut item.summary;
        if let Some(extra) = self
            .workspace
            .private::<PqmailHeaders>(keys, &format!("{PQMAIL_ITEM_PREFIX}{id}"))?
        {
            s.security_tier = extra.tier;
            s.wire_format = extra.wire_format;
            s.is_bcc_copy = extra.blind_copy;
            s.spoof_warnings = extra.warnings;
            s.pq_effective = extra.pq_effective;
            s.signature_verified = extra.signature_verified;
            s.post_quantum_signed = extra.pq_signed;
            s.dmarc_pass = extra.dmarc_pass;
            if let Some((to, cc)) = extra.blind_headers {
                s.to = to;
                item.cc = cc;
            }
        } else if s.wire_format.is_none()
            && (s.source == "dmsg_internal"
                || (s.source == "sent"
                    && matches!(
                        s.security_tier,
                        EmailSecurityTier::DmsgE2eePq | EmailSecurityTier::DmsgE2eeClassic
                    )))
        {
            s.wire_format = Some("dmsg-email/1".into());
        }
        if s.source == "sent" {
            s.bounced = self
                .workspace
                .private(keys, &format!("{BOUNCED_PREFIX}{id}"))?
                .unwrap_or_default();
        }
        Ok(Some(item))
    }

    pub(crate) fn save_cached_email_body(&self, id: &str, body: &CachedEmailBody) -> Result<()> {
        let keys = self.keys()?;
        let mut base = body.clone();
        let extra = (
            base.ai_attribution.take(),
            std::mem::take(&mut base.structured_parts),
        );
        let details = (
            std::mem::take(&mut base.reply_to),
            std::mem::take(&mut base.content_ids),
        );
        self.workspace.store.atomic(|_| {
            self.remove_body_index(id)?;
            self.workspace.put_private_bounded(
                keys,
                &format!("{BODY_DETAILS}{id}"),
                &details,
                BODY_LIMIT,
            )?;
            let key = format!("{PQMAIL_BODY_PREFIX}{id}");
            if extra.0.is_some() || !extra.1.is_empty() {
                self.workspace
                    .put_private_bounded(keys, &key, &extra, BODY_LIMIT)?;
            } else {
                self.workspace.delete_private(&key)?;
            }
            self.workspace.put_private_bounded(
                keys,
                &format!("{EMAIL_BODY_PREFIX}{id}"),
                &base,
                BODY_LIMIT,
            )
        })
    }

    pub(crate) fn load_cached_email_body(&self, id: &str) -> Result<Option<CachedEmailBody>> {
        let keys = self.keys()?;
        let Some(mut body) = self.workspace.private_bounded::<CachedEmailBody>(
            keys,
            &format!("{EMAIL_BODY_PREFIX}{id}"),
            BODY_LIMIT,
        )?
        else {
            return Ok(None);
        };
        if let Some(extra) = self.workspace.private_bounded(
            keys,
            &format!("{PQMAIL_BODY_PREFIX}{id}"),
            BODY_LIMIT,
        )? {
            (body.ai_attribution, body.structured_parts) = extra;
        }
        if let Some(details) =
            self.workspace
                .private_bounded(keys, &format!("{BODY_DETAILS}{id}"), BODY_LIMIT)?
        {
            (body.reply_to, body.content_ids) = details;
        }
        Ok(Some(body))
    }

    /// An external body kept by a build that stored only its first text part.
    pub(super) fn partial_body(&self, item: &CachedEmailItem) -> Result<bool> {
        let s = &item.summary;
        Ok(s.source == "smtp_inbound"
            && s.wire_format.as_deref() != Some("pqmail/1")
            && self
                .workspace
                .store
                .sealed(&format!("{BODY_DETAILS}{}", s.email_id))?
                .is_none())
    }

    pub(crate) fn delete_cached_email(&self, id: &str) -> Result<()> {
        self.workspace.store.atomic(|store| {
            self.update_email_unread(id, None)?;
            self.remove_body_index(id)?;
            for prefix in [
                EMAIL_ITEM_PREFIX,
                EMAIL_BODY_PREFIX,
                PQMAIL_ITEM_PREFIX,
                PQMAIL_BODY_PREFIX,
                BOUNCED_PREFIX,
            ] {
                store.delete_sealed(&format!("{prefix}{id}"))?;
            }
            Ok(())
        })?;
        self.email_index
            .put(self.workspace.store.rollbacks(), id, None);
        Ok(())
    }

    /// Repair caches from the PQMail preview on first use. Retrying after interruption is safe.
    pub(super) fn migrate_email_cache(&self) -> Result<()> {
        let keys = self.keys()?;
        const DONE: &str = "email-cache-beta-projection-v1";
        if self.workspace.store.meta::<bool>(DONE)? == Some(true) {
            return Ok(());
        }
        for key in self.workspace.store.sealed_keys(EMAIL_ITEM_PREFIX)? {
            let read_preview = || -> Result<_> {
                let Some(raw) = self.workspace.private::<serde_json::Value>(keys, &key)? else {
                    return Ok(None);
                };
                let summary = &raw["summary"];
                if summary.get("is_bcc_copy").is_none() && summary.get("wire_format").is_none() {
                    return Ok(None);
                }
                let id = &key[EMAIL_ITEM_PREFIX.len()..];
                let Some(item) = self.load_cached_email(id)? else {
                    return Ok(None);
                };
                let body = if item.body_cached
                    && item.summary.wire_format.as_deref() == Some("pqmail/1")
                {
                    self.load_cached_email_body(id)?
                } else {
                    None
                };
                Ok(Some((item, body)))
            };
            match read_preview() {
                Ok(Some((item, body))) => self.workspace.store.atomic(|_| {
                    if let Some(body) = body {
                        self.save_cached_email_body(&item.summary.email_id, &body)?;
                    }
                    self.save_cached_email(&item)
                })?,
                // Isolate an unreadable record just as the mailbox listing does.
                Ok(None)
                | Err(
                    Error::IntegrityFailed
                    | Error::QuotaExceeded
                    | Error::UnsupportedProtocol
                    | Error::InvalidInput(_),
                ) => continue,
                Err(err) => return Err(err),
            }
        }
        self.workspace.store.set_meta(DONE, &true)
    }
}
