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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base_read: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base_starred: Option<bool>,
    // Old entries without this bit may already have been sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    attempted: Option<bool>,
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
    fn empty(&self) -> bool {
        self.folder.is_none() && self.read.is_none() && self.starred.is_none()
    }

    fn issue_id(&self) -> String {
        format!(
            "mark:{}:{}",
            if self.sent { "sent" } else { "in" },
            hex::encode(*self.operation)
        )
    }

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
        if !self.conflict
            && let Some(folder) = &self.folder
        {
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

    pub(super) fn email_patch_issues(&self) -> Result<Vec<Value>> {
        let mut issues = Vec::new();
        for name in self.workspace.store.sealed_keys(PREFIX)? {
            let Some(p) = self.workspace.private::<Patch>(self.keys()?, &name)? else {
                continue;
            };
            if !p.conflict && p.failure.is_none() {
                continue;
            }
            let id = if p.sent {
                self.local_sent_id(&p.id)?
            } else {
                p.id.clone()
            };
            let Some(item) = self.load_cached_email(&id)? else {
                continue;
            };
            if (item.summary.source == "sent") != p.sent {
                continue;
            }
            issues.push(json!({"id":p.issue_id(),"kind":"mark","email_id":id, "sent":p.sent,
                "subject":item.summary.subject,"state":"conflict","error":p.failure.as_deref().unwrap_or("VERSION_CONFLICT"),
                "folder":p.folder,"remote_folder":item.summary.folder,"can_cancel":false,"can_resume":true}));
        }
        Ok(issues)
    }

    /// Resolve only the operation that was shown, never a later edit of the same copy.
    pub(super) fn resolve_mark(&self, token: &str, retry: bool) -> Result<()> {
        let keys = self.keys()?;
        for name in self.workspace.store.sealed_keys(PREFIX)? {
            let Some(mut p) = self.workspace.private::<Patch>(keys, &name)? else {
                continue;
            };
            if p.issue_id() != token {
                continue;
            }
            ensure(p.conflict || p.failure.is_some(), Error::VersionConflict)?;
            let id = if p.sent {
                self.local_sent_id(&p.id)?
            } else {
                p.id.clone()
            };
            let mut item = self.load_cached_email(&id)?.ok_or(Error::NotFound)?;
            ensure(
                (item.summary.source == "sent") == p.sent,
                Error::VersionConflict,
            )?;
            return self.workspace.store.atomic(|_| {
                let before = self.pending_email_update()?;
                if p.conflict {
                    p.base.clone_from(&item.summary.folder);
                    p.conflict = false;
                    if !retry {
                        p.folder = None;
                    }
                }
                if !retry && p.failure.is_some() {
                    if p.folder.is_some() {
                        item.summary.folder.clone_from(&p.base);
                    }
                    if p.read.is_some()
                        && let Some(read) = p.base_read
                    {
                        item.summary.read = read;
                    }
                    if p.starred.is_some()
                        && let Some(starred) = p.base_starred
                    {
                        item.summary.starred = starred;
                    }
                    p.folder = None;
                    p.read = None;
                    p.starred = None;
                }
                p.failure = None;
                p.operation = Hash::new(crate::crypto::random_id());
                p.apply(&mut item);
                if p.empty() {
                    self.workspace.delete_private(&name)?;
                } else {
                    self.workspace.put_private(keys, &name, &p)?;
                }
                self.save_cached_email(&item)?;
                self.project_email_notification(now_ms(), None, before)
                    .map(|_| ())
            });
        }
        Err(Error::VersionConflict)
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
        p.base_read = Some(s.read);
        p.base_starred = Some(s.starred);
        p.attempted = Some(false);
        if p.failure.as_deref() == Some("NOT_FOUND") {
            p.failure = None;
        }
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
            p.base.clone_from(&s.folder);
        }
        // Keep the operation ID across retries with the same wire payload.
        if p.payload() != previous.payload() || (p.conflict && p.base != previous.base) {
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
                    base_read: Some(item.summary.read),
                    base_starred: Some(item.summary.starred),
                    attempted: Some(false),
                    folder: None,
                    read: None,
                    starred: None,
                    conflict: false,
                    retry_at: 0,
                    failure: None,
                });
            p.failure = None;
            let unsubmitted = p.attempted == Some(false);
            if p.read.is_none() {
                p.base_read = Some(item.summary.read);
            }
            if p.starred.is_none() {
                p.base_starred = Some(item.summary.starred);
            }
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
            if unsubmitted {
                if p.read == p.base_read {
                    p.read = None;
                }
                if p.starred == p.base_starred {
                    p.starred = None;
                }
                if p.folder.as_ref() == Some(&p.base) {
                    p.folder = None;
                }
            }
            if p.empty() {
                self.workspace.delete_private(&k)?;
            } else {
                self.workspace.put_private(self.keys()?, &k, &p)?;
            }
            self.save_cached_email(&item)?;
            self.project_email_notification(now_ms(), None, before)?;
            Ok(Some(p))
        })
    }
}

pub(super) async fn submit<H: Hold>(h: &Unlocked<'_, H>, mut p: Patch) -> Result<Value> {
    if p.empty() {
        return Ok(json!({"email_id":p.id}));
    }
    if p.failure.is_some()
        || (p.conflict && p.read.is_none() && p.starred.is_none())
        || p.retry_at > now_ms()
    {
        return Ok(json!({"email_id":p.id,"pending":true}));
    }
    let key = key(&p.id, p.sent);
    let current = h
        .with(|c| {
            if c.workspace.private::<Patch>(c.keys()?, &key)?.as_ref() != Some(&p) {
                return Ok(false);
            }
            p.attempted = Some(true);
            c.workspace.put_private(c.keys()?, &key, &p)?;
            Ok(true)
        })
        .await?;
    if !current {
        return Ok(json!({"email_id":p.id,"pending":true}));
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
                    "AUTH_REQUIRED"
                        | "NOT_FOUND"
                        | "SYNC_BUSY"
                        | "LOCKED"
                        | "CANCELLED"
                        | "TIMEOUT"
                );
            h.with(|c| {
                if c.workspace.private::<Patch>(c.keys()?, &key)?.as_ref() == Some(&p) {
                    let mut next = p.clone();
                    let awaiting_archive = p.sent
                        && c.workspace
                            .store
                            .sealed(&format!("{}{}", operations::EMAIL_SENT_JOB_PREFIX, p.id))?
                            .is_some();
                    let missing = code == "NOT_FOUND";
                    // Absence from the mark endpoint is not a tombstone. Wait for the
                    // Sent archive, a new observation or an explicit owner resolution.
                    next.failure =
                        (permanent || (missing && !awaiting_archive)).then_some(code.clone());
                    next.retry_at = now_ms().saturating_add(wait.unwrap_or(if missing {
                        30_000
                    } else {
                        5_000
                    }));
                    if matches!(
                        code.as_str(),
                        "AUTH_REQUIRED" | "NETWORK_UNAVAILABLE" | "SYNC_BUSY" | "NOT_FOUND"
                    ) {
                        next.attempted = Some(false);
                    }
                    c.workspace.put_private(c.keys()?, &key, &next)?;
                }
                Ok(())
            })
            .await?;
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
            if p.conflict {
                p.read = None;
                p.starred = None;
                p.attempted = Some(false);
                c.workspace.put_private(c.keys()?, &key, &p)?;
            } else {
                c.workspace.delete_private(&key)?;
            }
        }
        Ok(())
    })
    .await?;
    Ok(result)
}

pub(super) async fn replay<H: Hold>(h: &Unlocked<'_, H>) -> Result<usize> {
    let mut after = String::new();
    let mut attempts = 0;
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
            if p.failure.is_some()
                || p.retry_at > at
                || (p.conflict && p.read.is_none() && p.starred.is_none())
            {
                continue;
            }
            if attempts >= 32 || !h.with(|c| Ok(c.mail_automation()?.replay)).await? {
                return h.with(|c| Ok(c.email_patch_counts()?.0)).await;
            }
            attempts += 1;
            if let Err(e) = submit(h, p).await
                && matches!(
                    crate::error_code(&e).as_str(),
                    "NETWORK_UNAVAILABLE"
                        | "UNAVAILABLE"
                        | "AUTH_REQUIRED"
                        | "SYNC_BUSY"
                        | "TIMEOUT"
                )
            {
                return h.with(|c| Ok(c.email_patch_counts()?.0)).await;
            }
        }
        if !full {
            return h.with(|c| Ok(c.email_patch_counts()?.0)).await;
        }
    }
}
