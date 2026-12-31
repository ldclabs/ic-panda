//! Keep the original `email-item:` and `email-body:` records readable by released clients,
//! while consolidating per-email metadata and body extensions into unified companion
//! records (`email-meta:<id>` and `email-body-ext:<id>`) plus raw binary attachment chunks.
use super::*;

/// Unified item & body-eviction metadata companion (`pqmail`, `bounced`, `verified_upload`, `last_access_at`, `evicted`).
pub(super) const EMAIL_META_PREFIX: &str = "email-meta:";
/// Unified body extension companion (`ai_attribution`, `structured_parts`, `reply_to`, `content_ids`, `attachment_chunks`).
pub(super) const EMAIL_BODY_EXT_PREFIX: &str = "email-body-ext:";

// Legacy companion prefixes retained for transparent reads and one-way cleanup on existing workspaces.
const PQMAIL_ITEM_PREFIX: &str = "pqmail-item:";
pub(super) const PQMAIL_BODY_PREFIX: &str = "pqmail-body:";
pub(super) const BODY_DETAILS: &str = "email-body-details:";
const BOUNCED_PREFIX: &str = "email-bounced:";

pub(super) type EmailAttachmentChunk = (usize, String, u64);
pub(super) const BODY_LIMIT: usize = 2 * MAX_EMAIL_NATIVE_BYTES + 1024 * 1024;
const ATTACHMENT_SEALED_LIMIT: usize = MAX_EMAIL_NATIVE_BYTES + 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct PqmailHeaders {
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

/// Consolidated per-email companion state replacing 5 separate sealed sidecars.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct EmailItemMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) pqmail: Option<PqmailHeaders>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) bounced: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) verified_upload: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) last_access_at: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) evicted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) mail_guard: Option<mail_model::GuardVerdict>,
}

impl EmailItemMeta {
    pub(super) fn is_empty(&self) -> bool {
        self.pqmail.is_none()
            && self.bounced.is_empty()
            && self.verified_upload.is_none()
            && self.last_access_at.is_none()
            && !self.evicted
            && self.mail_guard.is_none()
    }
}

/// Consolidated body extension record replacing `pqmail-body:`, `email-body-details:`, and inline double-Base64 attachments.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct EmailBodyExt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) ai_attribution: Option<EmailAiAttribution>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) structured_parts: Vec<EmailStructuredPart>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) reply_to: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) content_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) attachment_chunks: Vec<EmailAttachmentChunk>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) has_list_headers: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) has_list_id: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) has_list_post: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) has_list_unsubscribe: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) is_auto_submitted: bool,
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
    /// Load consolidated item metadata, folding in any legacy pre-consolidation sidecars transparently.
    pub(super) fn load_email_meta(&self, id: &str) -> Result<EmailItemMeta> {
        let keys = self.keys()?;
        if let Some(meta) = self
            .workspace
            .private::<EmailItemMeta>(keys, &format!("{EMAIL_META_PREFIX}{id}"))?
        {
            return Ok(meta);
        }
        let pqmail = self
            .workspace
            .private::<PqmailHeaders>(keys, &format!("{PQMAIL_ITEM_PREFIX}{id}"))?;
        let bounced = self
            .workspace
            .private::<Vec<String>>(keys, &format!("{BOUNCED_PREFIX}{id}"))?
            .unwrap_or_default();
        let verified_upload = self
            .workspace
            .private::<String>(keys, &format!("{}{id}", bodies::VERIFIED))?;
        let last_access_at = self
            .workspace
            .private::<u64>(keys, &format!("{}{id}", bodies::TOUCH))?;
        let evicted = self
            .workspace
            .private::<bool>(keys, &format!("{}{id}", bodies::EVICTED))?
            .unwrap_or(false);
        Ok(EmailItemMeta {
            pqmail,
            bounced,
            verified_upload,
            last_access_at,
            evicted,
            mail_guard: None,
        })
    }

    pub(super) fn save_email_meta(&self, id: &str, meta: &EmailItemMeta) -> Result<()> {
        let keys = self.keys()?;
        let key = format!("{EMAIL_META_PREFIX}{id}");
        if meta.is_empty() {
            self.workspace.delete_private(&key)?;
        } else {
            self.workspace.put_private(keys, &key, meta)?;
        }
        for legacy in [
            PQMAIL_ITEM_PREFIX,
            BOUNCED_PREFIX,
            bodies::VERIFIED,
            bodies::TOUCH,
            bodies::EVICTED,
        ] {
            self.workspace.delete_private(&format!("{legacy}{id}"))?;
        }
        Ok(())
    }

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
        let mail_guard = s.mail_guard.take();
        // The beta decoder requires every persisted key to survive its typed round trip.
        let mut projection = serde_json::to_value(&base).map_err(|_| Error::IntegrityFailed)?;
        let summary_obj = projection["summary"]
            .as_object_mut()
            .ok_or(Error::IntegrityFailed)?;
        summary_obj.remove("is_bcc_copy");
        summary_obj.remove("mail_guard");
        summary_obj.remove("effective_category");
        summary_obj.remove("raw_category");
        summary_obj.remove("category_source");
        self.workspace.store.atomic(|store| {
            store.note_mail_write();
            self.update_email_unread(id, Some(&item.summary))?;
            let mut meta = match self.load_email_meta(id) {
                Ok(existing) => existing,
                Err(error) if crate::workspace::unreadable(&error) => EmailItemMeta::default(),
                Err(error) => return Err(error),
            };
            meta.pqmail = extension;
            meta.mail_guard = mail_guard;
            if !bounced.is_empty() || item.summary.source == "sent" {
                meta.bounced = bounced;
            }
            self.save_email_meta(id, &meta)?;
            self.workspace
                .put_private(keys, &format!("{EMAIL_ITEM_PREFIX}{id}"), &projection)
        })?;
        self.email_index
            .put(self.workspace.store.mail_rollbacks(), id, Some(item));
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
        let meta = self.load_email_meta(id)?;
        let s = &mut item.summary;
        if let Some(extra) = meta.pqmail {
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
            s.bounced = meta.bounced;
        }
        s.mail_guard = meta.mail_guard;
        Ok(Some(item))
    }

    fn email_attachment_aad<'a>(
        &self,
        device_buf: &'a mut [u8; 64],
        id: &'a str,
        index: usize,
        sha256_hex: &'a str,
    ) -> (&'static str, &'a str, &'a str, usize, &'a str) {
        hex::encode_to_slice(*self.workspace.meta.device_id, device_buf)
            .expect("32-byte device id");
        let device = std::str::from_utf8(device_buf).expect("hex is ASCII");
        ("dmsg/email-att/1", device, id, index, sha256_hex)
    }

    /// The attachment chunks of one body. No other record names them: each was
    /// sealed under the local key with a nonce of its own.
    pub(super) fn email_body_chunk_digests(&self, id: &str) -> Result<Vec<String>> {
        let Some(keys) = self.keys.as_ref() else {
            return Ok(Vec::new());
        };
        let key = format!("{EMAIL_BODY_EXT_PREFIX}{id}");
        match self
            .workspace
            .private_bounded::<EmailBodyExt>(keys, &key, BODY_LIMIT)
        {
            Ok(Some(ext)) => Ok(ext
                .attachment_chunks
                .into_iter()
                .map(|(_, d, _)| d)
                .collect()),
            Ok(None) => Ok(Vec::new()),
            Err(error) if crate::workspace::unreadable(&error) => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    /// Collection needs a complete set of references. An extension unreadable
    /// by this build can still own the only local copy of an attachment.
    pub(crate) fn email_attachment_chunks(&self) -> Result<BTreeSet<String>> {
        let names = self.workspace.store.sealed_keys(EMAIL_BODY_EXT_PREFIX)?;
        if names.is_empty() {
            return Ok(BTreeSet::new());
        }
        let keys = self.keys()?;
        let mut keep = BTreeSet::new();
        for name in names {
            if let Some(ext) = self
                .workspace
                .private_bounded::<EmailBodyExt>(keys, &name, BODY_LIMIT)?
            {
                keep.extend(
                    ext.attachment_chunks
                        .into_iter()
                        .map(|(_, digest, _)| digest),
                );
            }
        }
        Ok(keep)
    }

    pub(crate) fn save_cached_email_body(&self, id: &str, body: &CachedEmailBody) -> Result<()> {
        let keys = self.keys()?;
        let mut base = body.clone();
        let mut prepared_chunks: Vec<(usize, String, Vec<u8>)> = Vec::new();
        let mut device_buf = [0u8; 64];
        for (index, att) in base.attachments.iter_mut().enumerate() {
            // What does not decode stays in the body as the sender wrote it.
            let data = att.data_b64.as_deref();
            let Some(raw) = data.and_then(|data| unb64(data).ok()) else {
                continue;
            };
            att.data_b64 = None;
            let mut nonce = [0u8; 12];
            getrandom::fill(&mut nonce).expect("operating system random source");
            let aad = self.email_attachment_aad(&mut device_buf, id, index, att.sha256.as_str());
            let sealed =
                crate::crypto::seal_with_cipher_nonce(&keys.ldk_cipher, &raw, &aad, &nonce);
            let digest = hex::encode(*sha256(&sealed));
            prepared_chunks.push((index, digest, sealed));
        }
        let attachment_chunks: Vec<EmailAttachmentChunk> = prepared_chunks
            .iter()
            .map(|(index, digest, sealed)| (*index, digest.clone(), sealed.len() as u64))
            .collect();
        let ext = EmailBodyExt {
            ai_attribution: base.ai_attribution.take(),
            structured_parts: std::mem::take(&mut base.structured_parts),
            reply_to: std::mem::take(&mut base.reply_to),
            content_ids: std::mem::take(&mut base.content_ids),
            attachment_chunks,
            has_list_headers: std::mem::take(&mut base.has_list_headers),
            has_list_id: std::mem::take(&mut base.has_list_id),
            has_list_post: std::mem::take(&mut base.has_list_post),
            has_list_unsubscribe: std::mem::take(&mut base.has_list_unsubscribe),
            is_auto_submitted: std::mem::take(&mut base.is_auto_submitted),
        };
        let replaced = self.email_body_chunk_digests(id)?;
        self.workspace.store.atomic(|store| {
            for (_, digest, sealed) in &prepared_chunks {
                store.put_chunk(digest, sealed)?;
            }
            self.remove_body_index(id)?;
            self.workspace.put_private_bounded(
                keys,
                &format!("{EMAIL_BODY_EXT_PREFIX}{id}"),
                &ext,
                BODY_LIMIT,
            )?;
            self.workspace
                .delete_private(&format!("{PQMAIL_BODY_PREFIX}{id}"))?;
            self.workspace.put_private_bounded(
                keys,
                &format!("{EMAIL_BODY_PREFIX}{id}"),
                &base,
                BODY_LIMIT,
            )
        })?;
        // The collector takes what this leaves behind.
        let _ = self.workspace.store.delete_chunks(&replaced);
        Ok(())
    }

    pub(crate) fn load_cached_email_body(&self, id: &str) -> Result<Option<CachedEmailBody>> {
        Ok(self
            .load_cached_email_body_selective(id, None)?
            .map(|(body, _)| body))
    }

    /// Load a cached email body, optionally decrypting only attachment chunks that can
    /// render as inline `cid:` raster images (`Some(true)`) or none at all (`Some(false)`).
    /// Returns the body alongside per-attachment local availability flags.
    pub(crate) fn load_cached_email_body_selective(
        &self,
        id: &str,
        inline_images_only: Option<bool>,
    ) -> Result<Option<(CachedEmailBody, Vec<bool>)>> {
        let keys = self.keys()?;
        let Some(mut body) = self.workspace.private_bounded::<CachedEmailBody>(
            keys,
            &format!("{EMAIL_BODY_PREFIX}{id}"),
            BODY_LIMIT,
        )?
        else {
            return Ok(None);
        };
        let mut available: Vec<bool> = body
            .attachments
            .iter()
            .map(|att| att.data_b64.is_some())
            .collect();
        if let Some(ext) = self.workspace.private_bounded::<EmailBodyExt>(
            keys,
            &format!("{EMAIL_BODY_EXT_PREFIX}{id}"),
            BODY_LIMIT,
        )? {
            body.ai_attribution = ext.ai_attribution;
            body.structured_parts = ext.structured_parts;
            body.reply_to = ext.reply_to;
            body.content_ids = ext.content_ids;
            body.has_list_headers = ext.has_list_headers;
            body.has_list_id = ext.has_list_id;
            body.has_list_post = ext.has_list_post;
            body.has_list_unsubscribe = ext.has_list_unsubscribe;
            body.is_auto_submitted = ext.is_auto_submitted;
            let has_cid_html = body
                .html
                .as_deref()
                .is_some_and(|html| html.to_ascii_lowercase().contains("cid:"));
            let mut device_buf = [0u8; 64];
            for (index, digest, _) in ext.attachment_chunks {
                let att = body
                    .attachments
                    .get_mut(index)
                    .ok_or(Error::IntegrityFailed)?;
                let need_bytes = match inline_images_only {
                    None => true,
                    Some(false) => false,
                    Some(true) => {
                        has_cid_html
                            && body
                                .content_ids
                                .get(index)
                                .is_some_and(|cid| !cid.is_empty())
                            && att.size <= 4 * 1024 * 1024
                            && matches!(
                                att.content_type.to_ascii_lowercase().as_str(),
                                "image/png" | "image/jpeg" | "image/gif" | "image/webp"
                            )
                    }
                };
                if need_bytes {
                    let sealed = self
                        .workspace
                        .store
                        .chunk(&digest)?
                        .ok_or(Error::IntegrityFailed)?;
                    let aad =
                        self.email_attachment_aad(&mut device_buf, id, index, att.sha256.as_str());
                    let plain = crate::crypto::open_bounded_with_cipher(
                        &keys.ldk_cipher,
                        &sealed,
                        &aad,
                        ATTACHMENT_SEALED_LIMIT,
                        Error::IntegrityFailed,
                    )?;
                    att.data_b64 = Some(b64(&plain));
                    available[index] = true;
                } else {
                    available[index] = self.workspace.store.has_chunk(&digest)?;
                }
            }
        } else {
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
        }
        Ok(Some((body, available)))
    }

    /// Decrypt and verify one locally cached native email attachment by index without loading siblings.
    pub fn email_attachment_bytes(
        &self,
        email_id: &str,
        index: usize,
    ) -> Result<Zeroizing<Vec<u8>>> {
        let keys = self.keys()?;
        if email_id.starts_with("legacy:") || email_id.starts_with("legacy-sent:") {
            return Err(Error::NotFound);
        }
        let body = self
            .workspace
            .private_bounded::<CachedEmailBody>(
                keys,
                &format!("{EMAIL_BODY_PREFIX}{email_id}"),
                BODY_LIMIT,
            )?
            .ok_or(Error::NotFound)?;
        let att = body.attachments.get(index).ok_or(Error::NotFound)?;
        ensure(
            att.size <= MAX_EMAIL_NATIVE_BYTES as u64,
            Error::IntegrityFailed,
        )?;
        let plain = if let Some(ext) = self.workspace.private_bounded::<EmailBodyExt>(
            keys,
            &format!("{EMAIL_BODY_EXT_PREFIX}{email_id}"),
            BODY_LIMIT,
        )? && let Some((_, digest, _)) = ext
            .attachment_chunks
            .iter()
            .find(|(chunk_idx, _, _)| *chunk_idx == index)
        {
            let sealed = self
                .workspace
                .store
                .chunk(digest)?
                .ok_or(Error::IntegrityFailed)?;
            let mut device_buf = [0u8; 64];
            let aad =
                self.email_attachment_aad(&mut device_buf, email_id, index, att.sha256.as_str());
            crate::crypto::open_bounded_with_cipher(
                &keys.ldk_cipher,
                &sealed,
                &aad,
                ATTACHMENT_SEALED_LIMIT,
                Error::IntegrityFailed,
            )?
        } else if let Some(encoded) = att.data_b64.as_deref() {
            let decoded = match unb64(encoded) {
                Ok(bytes) => bytes,
                Err(_) => {
                    let normalized = encoded
                        .trim()
                        .trim_end_matches('=')
                        .replace('+', "-")
                        .replace('/', "_");
                    unb64(&normalized)?
                }
            };
            Zeroizing::new(decoded)
        } else {
            return Err(Error::NotFound);
        };
        ensure(
            plain.len() as u64 == att.size
                && hex::encode(*sha256(&plain)).eq_ignore_ascii_case(&att.sha256),
            Error::IntegrityFailed,
        )?;
        Ok(plain)
    }

    /// An external body kept by a build that stored only its first text part.
    pub(super) fn partial_body(&self, item: &CachedEmailItem) -> Result<bool> {
        let s = &item.summary;
        Ok(s.source == "smtp_inbound"
            && s.wire_format.as_deref() != Some("pqmail/1")
            && self
                .workspace
                .store
                .sealed(&format!("{EMAIL_BODY_EXT_PREFIX}{}", s.email_id))?
                .is_none()
            && self
                .workspace
                .store
                .sealed(&format!("{BODY_DETAILS}{}", s.email_id))?
                .is_none())
    }

    pub(crate) fn delete_cached_email(&self, id: &str) -> Result<()> {
        let chunks = self.email_body_chunk_digests(id)?;
        self.workspace.store.atomic(|store| {
            store.note_mail_write();
            self.update_email_unread(id, None)?;
            self.remove_body_index(id)?;
            for prefix in [
                EMAIL_ITEM_PREFIX,
                EMAIL_META_PREFIX,
                EMAIL_BODY_PREFIX,
                EMAIL_BODY_EXT_PREFIX,
                PQMAIL_ITEM_PREFIX,
                PQMAIL_BODY_PREFIX,
                BOUNCED_PREFIX,
            ] {
                store.delete_sealed(&format!("{prefix}{id}"))?;
            }
            Ok(())
        })?;
        self.email_index
            .put(self.workspace.store.mail_rollbacks(), id, None);
        let _ = self.workspace.store.delete_chunks(&chunks);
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
