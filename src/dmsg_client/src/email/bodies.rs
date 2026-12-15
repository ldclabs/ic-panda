//! Only evict verified copies. Headers and pending Sent jobs are business records.
use super::cache::PQMAIL_BODY_PREFIX;
use super::*;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;

const ELIGIBLE: &str = "email-body-eligible:";
const TOUCH: &str = "email-body-access:";
const VERIFIED: &str = "email-body-verified:";
const EVICTED: &str = "email-body-evicted:";
const MOBILE: bool = cfg!(any(target_os = "ios", target_os = "android"));
const MAX_BYTES: u64 = if MOBILE { 256 } else { 512 } * 1024 * 1024;
const MAX_COUNT: usize = if MOBILE { 1024 } else { 2048 };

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
        for prefix in [TOUCH, EVICTED, VERIFIED, ELIGIBLE] {
            self.workspace.delete_private(&format!("{prefix}{id}"))?;
        }
        Ok(())
    }

    // Moving a self-sent copy changes its LDK context. Re-seal all its side records.
    pub(super) fn move_body_index(&self, old: &str, new: &str) -> Result<()> {
        let keys = self.keys()?;
        for prefix in [TOUCH, EVICTED, VERIFIED, ELIGIBLE] {
            let dst = format!("{prefix}{new}");
            if let Some(value) = self
                .workspace
                .private::<Value>(keys, &format!("{prefix}{old}"))?
            {
                self.workspace.put_private(keys, &dst, &value)?;
            } else {
                self.workspace.delete_private(&dst)?;
            }
        }
        Ok(())
    }

    pub(super) fn body_stamp(&self, id: &str) -> Result<(u64, Option<String>)> {
        // A new LDK frame is a fresh, per-copy token even after repeated evictions.
        Ok((
            self.email_body_generation(),
            self.workspace.store.sealed(&format!("{EVICTED}{id}"))?,
        ))
    }

    pub(super) fn body_evicted(&self, id: &str) -> Result<bool> {
        Ok(self
            .workspace
            .private::<bool>(self.keys()?, &format!("{EVICTED}{id}"))?
            .unwrap_or(false))
    }

    pub(super) fn touch_email_body(&self, id: &str, now: u64) -> Result<()> {
        let keys = self.keys()?;
        if self
            .workspace
            .store
            .sealed(&format!("{ELIGIBLE}{id}"))?
            .is_none()
        {
            return Ok(());
        }
        let key = format!("{TOUCH}{id}");
        if self
            .workspace
            .private::<u64>(keys, &key)?
            .is_some_and(|last| last <= now && now - last < 60_000)
        {
            return Ok(());
        }
        self.workspace.put_private(keys, &key, &now)
    }

    // Only a verified download or a confirmed Sent archive can establish an upload reference.
    pub(super) fn confirm_body_source(&self, id: &str, upload: Option<&str>) -> Result<()> {
        if let Some(upload) = upload {
            self.workspace
                .put_private(self.keys()?, &format!("{VERIFIED}{id}"), &upload)?;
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
            let verified: Option<String> = self
                .workspace
                .private(self.keys()?, &format!("{VERIFIED}{id}"))?;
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
    // Inventory reads only key names and ciphertext sizes. Unindexed old copies are protected.
    fn body_inventory(&self) -> Result<Inventory> {
        let mut sizes = BTreeMap::<String, (u64, bool)>::new();
        for prefix in [EMAIL_BODY_PREFIX, PQMAIL_BODY_PREFIX] {
            for (name, size) in self.workspace.store.sealed_sizes(prefix)? {
                let row = sizes.entry(name[prefix.len()..].to_owned()).or_default();
                row.0 += size;
                row.1 |= prefix == EMAIL_BODY_PREFIX;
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
        let access = self
            .workspace
            .private::<u64>(keys, &format!("{TOUCH}{id}"))?
            .unwrap_or(marker);
        Ok((access, id.to_owned(), size, marker))
    }

    fn evict_body(&self, row: &Candidate) -> Result<bool> {
        let (_, id, size, _) = row;
        // Recheck the source, recency and authorization after each yield.
        if self.candidate(id, *size).as_ref().ok() != Some(row) {
            return Ok(false);
        }
        let Some(mut item) = self.load_cached_email(id)? else {
            return Ok(false);
        };
        if item.summary.email_id != *id || !self.can_rebuild_body(&item, now_ms()).unwrap_or(false)
        {
            self.workspace.delete_private(&format!("{ELIGIBLE}{id}"))?;
            return Ok(false);
        }
        item.body_cached = false;
        self.workspace.store.atomic(|store| {
            for prefix in [
                EMAIL_BODY_PREFIX,
                PQMAIL_BODY_PREFIX,
                TOUCH,
                VERIFIED,
                ELIGIBLE,
            ] {
                store.delete_sealed(&format!("{prefix}{id}"))?;
            }
            self.workspace
                .put_private(self.keys()?, &format!("{EVICTED}{id}"), &true)?;
            self.save_cached_email(&item)
        })?;
        Ok(true)
    }

    pub(crate) fn begin_body_clear(&self) {
        self.body_generation.fetch_add(1, Ordering::Relaxed);
    }

    // Synchronous single-owner callers. Hosts use the yielding path below.
    pub(crate) fn clear_email_bodies(&self) -> Result<()> {
        self.begin_body_clear();
        let available = self.body_inventory()?.available;
        self.workspace.store.atomic(|_| {
            for (id, size) in &available {
                if let Ok(row) = self.candidate(id, *size) {
                    self.evict_body(&row)?;
                }
            }
            Ok(())
        })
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
    for row in rows {
        if !manual && count <= MAX_COUNT && bytes <= MAX_BYTES {
            break;
        }
        let deleted = h
            .with(|c| {
                if c.email_body_generation() != generation
                    || (!manual && !c.mail_automation()?.evict)
                {
                    return Ok(None);
                }
                c.evict_body(&row).map(Some)
            })
            .await?;
        match deleted {
            None => break,
            Some(true) => {
                count -= 1;
                bytes = bytes.saturating_sub(row.2);
            }
            Some(false) => {}
        }
        tokio::task::yield_now().await;
    }
    Ok(())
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
}
