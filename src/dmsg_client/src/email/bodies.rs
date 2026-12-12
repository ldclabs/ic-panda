//! Only evict verified copies. Headers and pending Sent jobs are business records.
use super::cache::PQMAIL_BODY_PREFIX;
use super::*;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;

const TOUCH: &str = "email-body-access:";
const VERIFIED: &str = "email-body-verified:";
const EVICTED: &str = "email-body-evicted:";
const MOBILE: bool = cfg!(any(target_os = "ios", target_os = "android"));
const MAX_BYTES: u64 = if MOBILE { 256 } else { 512 } * 1024 * 1024;
const MAX_COUNT: usize = if MOBILE { 1024 } else { 2048 };

struct Inventory {
    count: usize,
    bytes: u64,
    available: Vec<(u64, String, u64)>,
}

impl Client {
    pub(super) fn email_body_generation(&self) -> u64 {
        self.body_generation.load(Ordering::Relaxed)
    }

    pub(super) fn remove_body_index(&self, id: &str) -> Result<()> {
        for prefix in [TOUCH, EVICTED, VERIFIED] {
            self.workspace.delete_private(&format!("{prefix}{id}"))?;
        }
        Ok(())
    }

    pub(super) fn body_evicted(&self, id: &str) -> Result<bool> {
        Ok(self
            .workspace
            .private::<bool>(self.keys()?, &format!("{EVICTED}{id}"))?
            .unwrap_or(false))
    }

    pub(super) fn touch_email_body(&self, id: &str, now: u64) -> Result<()> {
        self.workspace
            .put_private(self.keys()?, &format!("{TOUCH}{id}"), &now)
    }

    // Only a verified download or a confirmed Sent archive can establish an upload reference.
    pub(super) fn confirm_body_source(&self, id: &str, upload: Option<&str>) -> Result<()> {
        if let Some(upload) = upload {
            self.workspace
                .put_private(self.keys()?, &format!("{VERIFIED}{id}"), &upload)?;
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

    fn body_inventory(&self) -> Result<Inventory> {
        let mut sizes = BTreeMap::<String, (u64, bool)>::new();
        for prefix in [EMAIL_BODY_PREFIX, PQMAIL_BODY_PREFIX] {
            for (name, size) in self.workspace.store.sealed_sizes(prefix)? {
                let row = sizes.entry(name[prefix.len()..].to_owned()).or_default();
                row.0 += size;
                row.1 |= prefix == EMAIL_BODY_PREFIX;
            }
        }
        let mut inventory = Inventory {
            count: sizes.len(),
            bytes: 0,
            available: vec![],
        };
        let now = now_ms();
        for (id, (size, base)) in sizes {
            inventory.bytes += size;
            if !base {
                continue;
            }
            let Ok(Some(item)) = self.load_cached_email(&id) else {
                continue;
            };
            if item.summary.email_id != id || !self.can_rebuild_body(&item, now).unwrap_or(false) {
                continue;
            }
            let at = self
                .workspace
                .private::<u64>(self.keys()?, &format!("{TOUCH}{id}"))?
                .unwrap_or(item.summary.stored_at);
            inventory.available.push((at, id, size));
        }
        Ok(inventory)
    }

    pub(crate) fn email_body_status(&self) -> Result<Value> {
        let inventory = self.body_inventory()?;
        let clearable = inventory
            .available
            .iter()
            .map(|(_, _, size)| *size)
            .sum::<u64>();
        Ok(
            json!({"kind":"email-bodies", "records":inventory.count, "sealed_bytes":inventory.bytes,
            "clearable_bytes":clearable, "protected_bytes":inventory.bytes-clearable,
            "clearable_records":inventory.available.len(), "budget_bytes":MAX_BYTES,"max_records":MAX_COUNT}),
        )
    }

    pub(crate) fn clear_email_bodies(&self) -> Result<()> {
        self.body_generation.fetch_add(1, Ordering::Relaxed);
        self.trim_email_bodies(0, 0, None)
    }

    pub(super) fn limit_email_bodies(&self, keep: Option<&str>) -> Result<()> {
        let store = &self.workspace.store;
        let (count, bytes) = store.sealed_usage(EMAIL_BODY_PREFIX)?;
        if count <= MAX_COUNT as u64
            && bytes + store.sealed_usage(PQMAIL_BODY_PREFIX)?.1 <= MAX_BYTES
        {
            return Ok(());
        }
        self.trim_email_bodies(MAX_COUNT, MAX_BYTES, keep)
    }

    fn trim_email_bodies(
        &self,
        max_count: usize,
        max_bytes: u64,
        keep: Option<&str>,
    ) -> Result<()> {
        let mut inventory = self.body_inventory()?;
        inventory.available.sort_unstable();
        for (_, id, size) in inventory.available {
            if inventory.count <= max_count && inventory.bytes <= max_bytes {
                break;
            }
            if keep == Some(id.as_str()) {
                continue;
            }
            let mut item = self.load_cached_email(&id)?.ok_or(Error::NotFound)?;
            item.body_cached = false;
            self.workspace.store.atomic(|store| {
                for prefix in [EMAIL_BODY_PREFIX, PQMAIL_BODY_PREFIX, TOUCH, VERIFIED] {
                    store.delete_sealed(&format!("{prefix}{id}"))?;
                }
                self.workspace
                    .put_private(self.keys()?, &format!("{EVICTED}{id}"), &true)?;
                self.save_cached_email(&item)
            })?;
            self.body_generation.fetch_add(1, Ordering::Relaxed);
            inventory.count -= 1;
            inventory.bytes -= size;
        }
        Ok(())
    }
}
