//! Only evict verified copies. Headers and pending Sent jobs are business records.
use super::cache::{
    BODY_DETAILS, BODY_LIMIT, EMAIL_BODY_EXT_PREFIX, EmailBodyExt, PQMAIL_BODY_PREFIX,
};
use super::*;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;

const ELIGIBLE: &str = "email-body-eligible:";
pub(super) const TOUCH: &str = "email-body-access:";
pub(super) const VERIFIED: &str = "email-body-verified:";
pub(super) const EVICTED: &str = "email-body-evicted:";
/// An uploaded body to download ahead of its first reading, by arrival time.
pub(super) const WANTED: &str = "email-body-wanted:";
const MOBILE: bool = cfg!(any(target_os = "ios", target_os = "android"));
const MAX_BYTES: u64 = if MOBILE { 256 } else { 512 } * 1024 * 1024;
const MAX_COUNT: usize = if MOBILE { 1024 } else { 2048 };
/// Larger bodies wait until the owner opens them.
const PREFETCH_BYTES: u64 = 256 * 1024;
/// Recent mail is always kept ready to read offline; older mail only while
/// the budget has room.
const RECENT_MS: u64 = 30 * 24 * 60 * 60 * 1000;
/// Bodies evicted in one commit.
const EVICTIONS: usize = 16;
/// Bodies downloaded side by side.
const DOWNLOADS: usize = 3;

struct Inventory {
    count: usize,
    bytes: u64,
    available: Vec<(String, u64)>,
}

impl Client {
    pub(super) fn email_body_generation(&self) -> u64 {
        self.body_generation.load(Ordering::Relaxed)
    }

    pub(super) fn remove_body_index(&self, id: &str) -> Result<()> {
        if let Ok(mut meta) = self.load_email_meta(id)
            && (meta.verified_upload.is_some() || meta.last_access_at.is_some() || meta.evicted)
        {
            meta.verified_upload = None;
            meta.last_access_at = None;
            meta.evicted = false;
            self.save_email_meta(id, &meta)?;
        }
        for prefix in [
            TOUCH,
            EVICTED,
            VERIFIED,
            ELIGIBLE,
            WANTED,
            BODY_DETAILS,
            EMAIL_BODY_EXT_PREFIX,
        ] {
            self.workspace.delete_private(&format!("{prefix}{id}"))?;
        }
        Ok(())
    }

    pub(super) fn want_email_body(&self, id: &str, stored_at: u64, bytes: u64) -> Result<()> {
        if bytes > PREFETCH_BYTES {
            return Ok(());
        }
        self.workspace
            .put_private(self.keys()?, &format!("{WANTED}{id}"), &stored_at)
    }

    /// Whether to download a waiting body now, newest first. `room` is how many
    /// more the budget holds, counted once the first older message asks.
    fn prefetches(
        &self,
        id: &str,
        stored_at: u64,
        now: u64,
        room: &mut Option<usize>,
    ) -> Result<bool> {
        let Some(item) = self.load_cached_email(id)?.filter(|item| !item.body_cached) else {
            return Ok(false);
        };
        // Without another device's index only the body can name the message.
        if (item.summary.subject.is_empty() && item.summary.snippet.is_empty())
            || stored_at.saturating_add(RECENT_MS) > now
        {
            return Ok(true);
        }
        let left = match *room {
            Some(left) => left,
            None => self.body_inventory()?.room(),
        };
        *room = Some(left.saturating_sub(1));
        Ok(left > 0)
    }

    // Moving a self-sent copy changes its LDK context. Re-seal its body state onto the new ID.
    pub(super) fn move_body_index(&self, old: &str, new: &str) -> Result<()> {
        let keys = self.keys()?;
        let old_meta = self.load_email_meta(old)?;
        let mut new_meta = self.load_email_meta(new).unwrap_or_default();
        new_meta.verified_upload = old_meta.verified_upload;
        new_meta.last_access_at = old_meta.last_access_at;
        new_meta.evicted = old_meta.evicted;
        self.save_email_meta(new, &new_meta)?;
        let eligible_dst = format!("{ELIGIBLE}{new}");
        if let Some(value) = self
            .workspace
            .private::<Value>(keys, &format!("{ELIGIBLE}{old}"))?
        {
            self.workspace.put_private(keys, &eligible_dst, &value)?;
        } else {
            self.workspace.delete_private(&eligible_dst)?;
        }
        Ok(())
    }

    /// What must still hold when a body's download ends: no clearing started
    /// meanwhile, and the copy is evicted, or not, as it was. Changes to the
    /// headers do not count.
    pub(super) fn body_stamp(&self, id: &str) -> Result<(u64, bool)> {
        Ok((self.email_body_generation(), self.body_evicted(id)?))
    }

    pub(super) fn body_evicted(&self, id: &str) -> Result<bool> {
        Ok(self.load_email_meta(id)?.evicted)
    }

    pub(super) fn touch_email_body(&self, id: &str, now: u64) -> Result<()> {
        if self
            .workspace
            .store
            .sealed(&format!("{ELIGIBLE}{id}"))?
            .is_none()
        {
            return Ok(());
        }
        let mut meta = self.load_email_meta(id)?;
        if meta
            .last_access_at
            .is_some_and(|last| last <= now && now - last < 60_000)
        {
            return Ok(());
        }
        meta.last_access_at = Some(now);
        self.save_email_meta(id, &meta)
    }

    // Only a verified download or a confirmed Sent archive can establish an upload reference.
    pub(super) fn confirm_body_source(&self, id: &str, upload: Option<&str>) -> Result<()> {
        if let Some(upload) = upload {
            let mut meta = self.load_email_meta(id)?;
            meta.verified_upload = Some(upload.to_owned());
            self.save_email_meta(id, &meta)?;
        }
        if let Some(item) = self.load_cached_email(id)? {
            let now = now_ms();
            if self.can_rebuild_body(&item, now).unwrap_or(false) {
                self.workspace
                    .put_private(self.keys()?, &format!("{ELIGIBLE}{id}"), &now)?;
            }
        }
        Ok(())
    }

    fn can_rebuild_body(&self, item: &CachedEmailItem, now: u64) -> Result<bool> {
        let s = &item.summary;
        let id = &s.email_id;
        if !item.body_cached
            || s.legacy_body_unrecoverable
            || s.expires_at.is_some()
            || s.wire_format.as_deref() == Some("pqmail/1")
            || s.is_bcc_copy
            || !s.spoof_warnings.is_empty()
            || s.folder == "screener"
        {
            return Ok(false);
        }
        let inline = item.inline_ciphertext.as_deref().map(unb64).transpose()?;
        if let Some(upload) = &item.upload_id {
            crate::upload::hex_id(upload)?;
            let verified = self.load_email_meta(id)?.verified_upload;
            if verified.as_ref() != Some(upload) || inline.is_some() || s.bytes == 0 {
                return Ok(false);
            }
        } else if inline.is_none() {
            return Ok(false);
        }
        let wire = wire_email_id(id);
        let key = match s.source.as_str() {
            "sent" => {
                if self
                    .workspace
                    .store
                    .sealed(&format!("{}{wire}", operations::EMAIL_SENT_JOB_PREFIX))?
                    .is_some()
                {
                    return Ok(false);
                }
                let Some(mek) = &item.mek_b64 else {
                    return Ok(false);
                };
                Zeroizing::new(unb64(mek)?.try_into().map_err(|_| Error::IntegrityFailed)?)
            }
            "dmsg_internal" => {
                if !s.signature_verified || item.evidence.is_none() {
                    return Ok(false);
                }
                let (Some(generation), Some(wrapped)) = (item.email_key_gen, &item.wrapped_mek)
                else {
                    return Ok(false);
                };
                self.open_email_mek(wire, generation, wrapped)?.0
            }
            "smtp_inbound" => {
                let (Some(generation), Some(wrapped), Some(auth)) =
                    (item.email_key_gen, &item.wrapped_mek, &item.auth_results)
                else {
                    return Ok(false);
                };
                if auth["pqmail_passthrough"] == true || !auth["dmarc_pass"].is_boolean() {
                    return Ok(false);
                }
                let recipient = self.account()?.id.to_string();
                let ctx = InboundContext {
                    recipient: &recipient,
                    email_id: wire,
                    generation,
                };
                let keys = self.inbound_keys(&ctx, wrapped)?;
                if let Some(bytes) = inline {
                    let raw = decrypt_inbound_chunks(&keys, &ctx, &[bytes])?;
                    parse_inbound_mime(&raw, auth)?;
                }
                return Ok(true);
            }
            _ => return Ok(false),
        };
        if let Some(ct) = inline {
            self.decrypt_email_payload(wire, &key, &ct)?;
        }
        Ok(s.stored_at <= now.saturating_add(300_000))
    }

    // The sealed eligibility marker is created at verified body/receipt write time.
    // Inventory reads key names, ciphertext sizes and consolidated body extension metadata.
    // Unindexed old copies are protected.
    fn body_inventory(&self) -> Result<Inventory> {
        let mut sizes = BTreeMap::<String, (u64, bool)>::new();
        for prefix in [EMAIL_BODY_PREFIX, EMAIL_BODY_EXT_PREFIX, PQMAIL_BODY_PREFIX] {
            for (name, size) in self.workspace.store.sealed_sizes(prefix)? {
                let row = sizes.entry(name[prefix.len()..].to_owned()).or_default();
                row.0 += size;
                row.1 |= prefix == EMAIL_BODY_PREFIX;
            }
        }
        let ext_names = self.workspace.store.sealed_keys(EMAIL_BODY_EXT_PREFIX)?;
        if !ext_names.is_empty()
            && let Ok(keys) = self.keys()
        {
            for name in ext_names {
                if let Ok(Some(ext)) = self
                    .workspace
                    .private_bounded::<EmailBodyExt>(keys, &name, BODY_LIMIT)
                {
                    let id = &name[EMAIL_BODY_EXT_PREFIX.len()..];
                    if let Some(row) = sizes.get_mut(id) {
                        row.0 += ext
                            .attachment_chunks
                            .iter()
                            .map(|(_, _, len)| *len)
                            .sum::<u64>();
                    }
                }
            }
        }
        let count = sizes.len();
        let bytes = sizes.values().map(|v| v.0).sum();
        let mut available = Vec::new();
        for name in self.workspace.store.sealed_keys(ELIGIBLE)? {
            let id = &name[ELIGIBLE.len()..];
            if let Some(&(size, true)) = sizes.get(id) {
                available.push((id.to_owned(), size));
            }
        }
        Ok(Inventory {
            count,
            bytes,
            available,
        })
    }

    pub(crate) fn email_body_status(&self) -> Result<Value> {
        let inventory = self.body_inventory()?;
        let clearable = inventory.clearable_bytes();
        Ok(
            json!({"kind":"email-bodies", "records":inventory.count, "sealed_bytes":inventory.bytes,
            "clearable_bytes":clearable, "protected_bytes":inventory.bytes-clearable,
            "clearable_records":inventory.available.len(), "budget_bytes":MAX_BYTES,"max_records":MAX_COUNT}),
        )
    }

    fn candidate(&self, id: &str, size: u64) -> Result<Candidate> {
        let keys = self.keys()?;
        let marker = self
            .workspace
            .private::<u64>(keys, &format!("{ELIGIBLE}{id}"))?
            .ok_or(Error::NotFound)?;
        let access = self.load_email_meta(id)?.last_access_at.unwrap_or(marker);
        Ok((access, id.to_owned(), size, marker))
    }

    /// Evict one copy, inside the caller's commit; returns its attachment chunks,
    /// for the caller to delete.
    fn evict_body(&self, row: &Candidate) -> Result<Option<Vec<String>>> {
        let (_, id, size, _) = row;
        // Recheck the source, recency and authorization after each yield.
        if self.candidate(id, *size).as_ref().ok() != Some(row) {
            return Ok(None);
        }
        let Some(mut item) = self.load_cached_email(id)? else {
            return Ok(None);
        };
        if item.summary.email_id != *id || !self.can_rebuild_body(&item, now_ms()).unwrap_or(false)
        {
            self.workspace.delete_private(&format!("{ELIGIBLE}{id}"))?;
            return Ok(None);
        }
        let chunks = self.email_body_chunk_digests(id)?;
        item.body_cached = false;
        for prefix in [
            EMAIL_BODY_PREFIX,
            EMAIL_BODY_EXT_PREFIX,
            PQMAIL_BODY_PREFIX,
            BODY_DETAILS,
            TOUCH,
            VERIFIED,
            ELIGIBLE,
        ] {
            self.workspace.delete_private(&format!("{prefix}{id}"))?;
        }
        let mut meta = self.load_email_meta(id).unwrap_or_default();
        meta.verified_upload = None;
        meta.last_access_at = None;
        meta.evicted = true;
        self.save_email_meta(id, &meta)?;
        self.save_cached_email(&item)?;
        Ok(Some(chunks))
    }

    pub(crate) fn begin_body_clear(&self) {
        self.body_generation.fetch_add(1, Ordering::Relaxed);
    }

    // Synchronous single-owner callers. Hosts use the yielding path below.
    pub(crate) fn clear_email_bodies(&self) -> Result<()> {
        self.begin_body_clear();
        let available = self.body_inventory()?.available;
        let evicted = self.workspace.store.atomic(|_| {
            let mut evicted = Vec::new();
            for (id, size) in &available {
                if let Ok(row) = self.candidate(id, *size)
                    && let Some(chunks) = self.evict_body(&row)?
                {
                    evicted.extend(chunks);
                }
            }
            Ok(evicted)
        })?;
        let _ = self.workspace.store.delete_chunks(&evicted);
        Ok(())
    }
}

type Candidate = (u64, String, u64, u64);

impl Inventory {
    fn clearable_bytes(&self) -> u64 {
        self.available.iter().map(|(_, size)| *size).sum()
    }

    fn over_budget(&self) -> bool {
        self.available.len() > MAX_COUNT || self.clearable_bytes() > MAX_BYTES
    }

    /// How many more bodies of up to [`PREFETCH_BYTES`] the budget holds.
    fn room(&self) -> usize {
        let bytes = MAX_BYTES.saturating_sub(self.bytes) / PREFETCH_BYTES;
        MAX_COUNT.saturating_sub(self.count).min(bytes as usize)
    }
}

pub(crate) async fn trim<H: crate::hold::Hold>(
    h: &crate::hold::Unlocked<'_, H>,
    manual: bool,
    keep: Option<&str>,
) -> Result<()> {
    use crate::hold::Hold;
    let Some((generation, inventory)) = h
        .with(|c| {
            if !manual && !c.mail_automation()?.evict {
                return Ok(None);
            }
            let inventory = c.body_inventory()?;
            Ok((manual || inventory.over_budget())
                .then_some((c.email_body_generation(), inventory)))
        })
        .await?
    else {
        return Ok(());
    };
    let mut bytes = inventory.clearable_bytes();
    let mut count = inventory.available.len();
    let mut rows = Vec::with_capacity(count);
    for chunk in inventory.available.chunks(32) {
        h.with(|c| {
            for (id, size) in chunk {
                if keep != Some(id.as_str())
                    && let Ok(row) = c.candidate(id, *size)
                {
                    rows.push(row);
                }
            }
            Ok(())
        })
        .await?;
        tokio::task::yield_now().await;
    }
    rows.sort_unstable();
    for chunk in rows.chunks(EVICTIONS) {
        if !manual && count <= MAX_COUNT && bytes <= MAX_BYTES {
            break;
        }
        // One commit per chunk; other requests take their turn in between.
        let done = h
            .with(|c| {
                if c.email_body_generation() != generation
                    || (!manual && !c.mail_automation()?.evict)
                {
                    return Ok(true);
                }
                let (left_count, left_bytes, evicted) = c.workspace.store.atomic(|_| {
                    let (mut count, mut bytes) = (count, bytes);
                    let mut evicted = Vec::new();
                    for row in chunk {
                        if !manual && count <= MAX_COUNT && bytes <= MAX_BYTES {
                            break;
                        }
                        if let Some(chunks) = c.evict_body(row)? {
                            count -= 1;
                            bytes = bytes.saturating_sub(row.2);
                            evicted.extend(chunks);
                        }
                    }
                    Ok((count, bytes, evicted))
                })?;
                let _ = c.workspace.store.delete_chunks(&evicted);
                (count, bytes) = (left_count, left_bytes);
                Ok(false)
            })
            .await?;
        if done {
            break;
        }
        tokio::task::yield_now().await;
    }
    Ok(())
}

/// Download waiting bodies, newest first. One the relay refuses is left to its
/// first reading, which shows the reason.
pub(super) async fn prefetch<H: crate::hold::Hold>(
    h: &crate::hold::Unlocked<'_, H>,
) -> Result<super::lanes::MailPass> {
    use crate::hold::Hold;
    let mut pass = super::lanes::MailPass::default();
    let mut wanted = h
        .with(|c| c.workspace.readable::<u64>(c.keys()?, WANTED))
        .await?;
    wanted.sort_unstable_by_key(|(_, stored_at)| std::cmp::Reverse(*stored_at));
    let mut room = None;
    for group in wanted.chunks(DOWNLOADS) {
        let fetches: Vec<bool> = h
            .with(|c| {
                let now = now_ms();
                group
                    .iter()
                    .map(|(name, stored_at)| {
                        c.prefetches(&name[WANTED.len()..], *stored_at, now, &mut room)
                    })
                    .collect()
            })
            .await?;
        let results = futures_util::future::try_join_all(group.iter().zip(fetches).map(
            |((name, _), fetches)| async move {
                let result = if fetches {
                    Box::pin(operations::load_body(h, &name[WANTED.len()..])).await
                } else {
                    Ok(false)
                };
                match &result {
                    Err(error) if crate::retry::ends_pass(error) => {}
                    _ => h.with(|c| c.workspace.delete_private(name)).await?,
                }
                Ok::<_, Error>(result)
            },
        ))
        .await?;
        for result in results {
            match result {
                Ok(loaded) => pass.changed |= loaded,
                Err(Error::Locked) => return Err(Error::Locked),
                Err(error) if crate::retry::ends_pass(&error) => {
                    let wait = crate::retry::Retry::of(&error).delay(4);
                    pass.wait(now_ms().saturating_add(wait));
                }
                Err(_) => {}
            }
        }
        if pass.due.is_some() {
            break;
        }
    }
    if pass.changed {
        let _ = trim(h, false, None).await;
    }
    Ok(pass)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_copies_do_not_displace_clearable_mail() {
        let mut inventory = Inventory {
            count: MAX_COUNT + 3,
            bytes: MAX_BYTES + 400,
            available: vec![("a".into(), 400)],
        };
        assert!(!inventory.over_budget());
        inventory.available.push(("b".into(), MAX_BYTES));
        assert!(inventory.over_budget());
    }

    #[test]
    fn older_mail_is_fetched_only_into_the_room_left() {
        let room = |count, bytes| {
            let available = vec![];
            Inventory {
                count,
                bytes,
                available,
            }
            .room()
        };
        assert_eq!(room(0, 0), MAX_COUNT);
        assert_eq!(room(MAX_COUNT - 3, 0), 3);
        assert_eq!(room(0, MAX_BYTES - 2 * PREFETCH_BYTES), 2);
        assert_eq!(room(MAX_COUNT + 1, MAX_BYTES + 1), 0);
    }

    #[test]
    fn collection_keeps_attachments_when_the_reference_list_is_unreadable() {
        let dir = crate::testing::TempDir::new();
        let c = crate::testing::unlocked(&dir.0, false, None);
        let body = CachedEmailBody {
            attachments: vec![EmailAttachment {
                filename: "only.txt".into(),
                content_type: "text/plain".into(),
                size: 4,
                sha256: hex::encode(*sha256(b"only")),
                data_b64: Some(b64(b"only")),
            }],
            ..Default::default()
        };
        c.save_cached_email_body("one", &body).unwrap();
        let key = format!("{EMAIL_BODY_EXT_PREFIX}one");
        let store = &c.workspace.store;
        let ext = store.sealed(&key).unwrap().unwrap();
        // This build cannot read the extension. Another build may still open it.
        c.workspace
            .put_private(c.keys().unwrap(), &key, &42u64)
            .unwrap();
        assert!(c.collect_chunks(now_ms()).is_err());
        store.set_sealed(&key, &ext).unwrap();
        assert_eq!(c.collect_chunks(now_ms()).unwrap(), 0);
        assert_eq!(c.load_cached_email_body("one").unwrap().unwrap(), body);
    }

    #[test]
    fn attachments_are_kept_as_chunks_that_go_with_their_body() {
        let dir = crate::testing::TempDir::new();
        let c = crate::testing::unlocked(&dir.0, false, None);
        let attachment = |name: &str, data: &str| EmailAttachment {
            filename: name.into(),
            content_type: "application/octet-stream".into(),
            size: 5,
            sha256: hex::encode(*sha256(name.as_bytes())),
            data_b64: Some(data.into()),
        };
        let mut body = CachedEmailBody {
            text: "attached".into(),
            attachments: vec![
                attachment("ours.bin", &b64(b"bytes")),
                // Another client padded it: the message still opens as it came.
                attachment("padded.bin", "Ynl0ZQ=="),
            ],
            ..CachedEmailBody::default()
        };
        let stored = || c.workspace.store.chunk_digests().unwrap();
        c.save_cached_email_body("one", &body).unwrap();
        assert_eq!(c.load_cached_email_body("one").unwrap().unwrap(), body);
        let first = stored();
        assert_eq!(first.len(), 1);
        assert_eq!(c.email_body_chunk_digests("one").unwrap(), first);

        // Saving it again replaces its chunk; another message keeps its own.
        c.save_cached_email_body("two", &body).unwrap();
        body.text = "changed".into();
        c.save_cached_email_body("one", &body).unwrap();
        assert_eq!(c.load_cached_email_body("one").unwrap().unwrap(), body);
        assert_eq!(stored().len(), 2);
        assert!(!stored().contains(&first[0]));
        c.delete_cached_email("one").unwrap();
        assert_eq!(stored(), c.email_body_chunk_digests("two").unwrap());
        assert!(c.load_cached_email_body("two").unwrap().is_some());
    }
}
