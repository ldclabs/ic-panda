//! Native mailbox flags. A Sent entry can move to a new local key during self-delivery.
use super::*;
use crate::hold::{Hold, Unlocked};
use serde_json::{Value, json};

const PREFIX: &str = "email-mutation:v1:";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub(super) struct Patch {
    id: String,
    sent: bool,
    revision: u64,
    operation: Hash,
    base: String,
    folder: Option<String>,
    read: Option<bool>,
    starred: Option<bool>,
    conflict: bool,
    #[serde(default)]
    retry_at: u64,
    #[serde(default)]
    failure: Option<String>,
}

fn key(id: &str, sent: bool) -> String {
    format!(
        "{PREFIX}{}:{}",
        if sent { "sent" } else { "in" },
        wire_email_id(id)
    )
}

impl Patch {
    fn apply(&self, item: &mut CachedEmailItem) {
        let s = &mut item.summary;
        if !self.conflict
            && let Some(folder) = &self.folder
        {
            s.folder.clone_from(folder);
        }
        if let Some(read) = self.read {
            s.read = read;
        }
        if let Some(starred) = self.starred {
            s.starred = starred;
        }
    }

    fn payload(&self) -> Value {
        let mut payload = json!({"email_id":self.id});
        if self.sent {
            payload["source"] = "sent".into();
        }
        if let Some(folder) = &self.folder {
            payload["folder"] = if folder == "sent" { "inbox" } else { folder }.into();
        }
        if let Some(read) = self.read {
            payload["read"] = read.into();
        }
        if let Some(starred) = self.starred {
            payload["starred"] = starred.into();
        }
        payload
    }
}

impl Client {
    pub(super) fn email_patch_counts(&self) -> Result<(usize, usize)> {
        let keys = self.keys()?;
        let names = self.workspace.store.sealed_keys(PREFIX)?;
        let mut attention = 0;
        for name in &names {
            if let Some(p) = self.workspace.private::<Patch>(keys, name)?
                && (p.conflict || p.failure.is_some())
            {
                attention += 1;
            }
        }
        Ok((names.len(), attention))
    }

    pub(super) fn delete_email_patch(&self, id: &str, sent: bool) -> Result<()> {
        self.workspace.delete_private(&key(id, sent))
    }

    /// Apply a fresh remote observation before writing the visible row.
    pub(super) fn observe_email_flags(&self, item: &mut CachedEmailItem) -> Result<()> {
        let s = &item.summary;
        let k = key(&s.email_id, s.source == "sent");
        let Some(mut p) = self.workspace.private::<Patch>(self.keys()?, &k)? else {
            return Ok(());
        };
        if s.folder == "screener" {
            return self.workspace.delete_private(&k);
        }
        let previous = p.clone();
        if p.folder.as_ref() == Some(&s.folder) {
            p.folder = None;
        }
        if p.read == Some(s.read) {
            p.read = None;
        }
        if p.starred == Some(s.starred) {
            p.starred = None;
        }
        if p.folder.is_none() && p.read.is_none() && p.starred.is_none() {
            return self.workspace.delete_private(&k);
        }
        if p.folder.is_none() {
            p.base.clone_from(&s.folder);
            p.conflict = false;
        } else if p.base != s.folder {
            p.conflict = true;
        }
        // Keep the operation ID across retries with the same wire payload.
        if p.payload() != previous.payload() {
            p.operation = Hash::new(crate::crypto::random_id());
        }
        self.workspace.put_private(self.keys()?, &k, &p)?;
        p.apply(item);
        Ok(())
    }

    pub(super) fn queue_email_patch(
        &self,
        id: &str,
        folder: Option<&str>,
        read: Option<bool>,
        starred: Option<bool>,
    ) -> Result<Option<Patch>> {
        let Some(mut item) = self.load_cached_email(id)? else {
            return Ok(None);
        };
        ensure(item.summary.folder != "screener", Error::VersionConflict)?;
        ensure_valid(
            folder.is_some() || read.is_some() || starred.is_some(),
            "patch",
        )?;
        let sent = item.summary.source == "sent";
        let k = key(id, sent);
        self.workspace.store.atomic(|_| {
            let before = self.pending_email_update()?;
            let mut p = self
                .workspace
                .private::<Patch>(self.keys()?, &k)?
                .unwrap_or_else(|| Patch {
                    id: wire_email_id(id).into(),
                    sent,
                    revision: 0,
                    operation: Hash::new([0; 32]),
                    base: item.summary.folder.clone(),
                    folder: None,
                    read: None,
                    starred: None,
                    conflict: false,
                    retry_at: 0,
                    failure: None,
                });
            p.failure = None;
            p.revision = p.revision.checked_add(1).ok_or(Error::VersionConflict)?;
            p.operation = Hash::new(crate::crypto::random_id());
            if let Some(f) = folder {
                if p.conflict {
                    p.base.clone_from(&item.summary.folder);
                }
                p.conflict = false;
                p.folder = Some(if sent && f == "inbox" { "sent" } else { f }.into());
            }
            p.read = read.or(p.read);
            p.starred = starred.or(p.starred);
            p.apply(&mut item);
            self.workspace.put_private(self.keys()?, &k, &p)?;
            self.save_cached_email(&item)?;
            self.project_email_notification(now_ms(), None, before)?;
            Ok(Some(p))
        })
    }
}

pub(super) async fn submit<H: Hold>(h: &Unlocked<'_, H>, p: Patch) -> Result<Value> {
    if p.conflict || p.failure.is_some() {
        return Err(Error::VersionConflict);
    }
    if p.retry_at > now_ms() {
        return Ok(json!({"pending":true}));
    }
    let key = key(&p.id, p.sent);
    let current = h
        .with(|c| c.workspace.private::<Patch>(c.keys()?, &key))
        .await?;
    if current.as_ref() != Some(&p) {
        return Ok(json!({"pending":true}));
    }
    let result = h
        .post(
            &format!("/v1/inboxes/{}/emails/mark", h.account),
            "dmsg/email/mark/v1",
            &p.payload(),
            &p.operation,
        )
        .await;
    let result = match result {
        Ok(value) => value,
        Err(error) => {
            let code = crate::error_code(&error);
            let wait = crate::transport::retry_after(&error);
            let permanent = !crate::sync::transient(&code)
                && !matches!(
                    code.as_str(),
                    "AUTH_REQUIRED" | "NOT_FOUND" | "SYNC_BUSY" | "LOCKED" | "CANCELLED"
                );
            if permanent || wait.is_some() {
                h.with(|c| {
                    if c.workspace.private::<Patch>(c.keys()?, &key)?.as_ref() == Some(&p) {
                        let mut next = p.clone();
                        next.retry_at = now_ms().saturating_add(wait.unwrap_or(0));
                        next.failure = permanent.then_some(code);
                        c.workspace.put_private(c.keys()?, &key, &next)?;
                    }
                    Ok(())
                })
                .await?;
            }
            return Err(error);
        }
    };
    // A successful legacy acknowledgement can be empty. Reject a different copy.
    ensure(
        result.is_object() && result.get("email_id").is_none_or(|id| *id == p.id),
        Error::IntegrityFailed,
    )?;
    h.with(|c| {
        if c.workspace.private::<Patch>(c.keys()?, &key)?.as_ref() == Some(&p) {
            c.workspace.delete_private(&key)?;
        }
        Ok(())
    })
    .await?;
    Ok(result)
}

pub(super) async fn replay<H: Hold>(h: &Unlocked<'_, H>) -> Result<usize> {
    let mut after = String::new();
    let mut pending = 0;
    let at = now_ms();
    loop {
        let page = h
            .with(|c| {
                c.workspace
                    .private_after::<Patch>(c.keys()?, PREFIX, &after, 32)
            })
            .await?;
        let full = page.len() == 32;
        for p in page {
            after = key(&p.id, p.sent);
            if p.conflict || p.failure.is_some() || p.retry_at > at || submit(h, p).await.is_err() {
                pending += 1;
            }
        }
        if !full {
            return Ok(pending);
        }
    }
}
