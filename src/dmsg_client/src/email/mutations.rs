//! Native mailbox flags. A Sent entry can move to a new local key during self-delivery.
use super::lanes::{MailPass, Requests};
use super::*;
use crate::hold::{Hold, Unlocked};
use crate::retry::{Retry, ends_pass};
use futures_util::future::try_join_all;
use serde_json::{Value, json};

const PREFIX: &str = "email-mutation:v1:";
/// Marks submitted side by side.
const CONCURRENCY: usize = 4;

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
    /// Failures in a row since the owner last touched it.
    #[serde(default)]
    attempts: u32,
    #[serde(default)]
    server_cooldown: bool,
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
    fn retry_edit(&mut self) {
        self.failure = None;
        self.attempts = 0;
        if !self.server_cooldown {
            self.retry_at = 0;
        }
    }

    fn empty(&self) -> bool {
        self.folder.is_none() && self.read.is_none() && self.starred.is_none()
    }

    /// Something the relay can still be asked to do.
    fn sendable(&self) -> bool {
        self.failure.is_none()
            && !self.empty()
            && !(self.conflict && self.read.is_none() && self.starred.is_none())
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
    /// Marks the relay has not taken after an attempt, and those that need the
    /// owner. A mark on its way out for the first time is neither.
    pub(super) fn email_patch_counts(&self) -> Result<(usize, usize)> {
        let (mut waiting, mut attention) = (0, 0);
        for (_, p) in self.workspace.readable::<Patch>(self.keys()?, PREFIX)? {
            let refused = p.conflict || p.failure.is_some();
            attention += usize::from(refused);
            waiting += usize::from(refused || p.retry_at > 0);
        }
        Ok((waiting, attention))
    }

    pub(super) fn email_patch_issues(&self) -> Result<Vec<Value>> {
        let mut issues = Vec::new();
        for (_, p) in self.workspace.readable::<Patch>(self.keys()?, PREFIX)? {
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
        for (name, mut p) in self.workspace.readable::<Patch>(keys, PREFIX)? {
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
                p.retry_edit();
                p.operation = Hash::new(crate::crypto::random_id());
                p.apply(&mut item);
                if p.empty() {
                    self.workspace.delete_private(&name)?;
                } else {
                    self.workspace.put_private(keys, &name, &p)?;
                }
                self.save_cached_email(&item)?;
                self.project_email_notification(now_ms(), None, before)?;
                if !p.empty() {
                    self.mail.marks.request(&name);
                }
                Ok(())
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
        // The page left the relay before it took this device's mark. A newer
        // row follows, so keep what the owner already sees.
        if self.mail.page_is_older(&k)
            && let Some(saved) = self.load_cached_email(&s.email_id)?
        {
            let s = &mut item.summary;
            s.folder = saved.summary.folder;
            s.read = saved.summary.read;
            s.starred = saved.summary.starred;
            return Ok(());
        }
        let Some(mut p) = self.workspace.private::<Patch>(self.keys()?, &k)? else {
            return Ok(());
        };
        if s.folder == "screener" {
            return self.workspace.delete_private(&k);
        }
        let previous = p.clone();
        p.base_read = Some(s.read);
        p.base_starred = Some(s.starred);
        // A cursor page can predate an unacknowledged request. Until that
        // operation settles, undo must send the inverse, even if it matches the page.
        if p.failure.as_deref() == Some("NOT_FOUND") {
            p.retry_edit();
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

    /// Change the visible copy and seal the mark in one commit, then ask the
    /// lane to submit it. Returns whether anything is left to submit, or `None`
    /// for a message this device does not hold.
    pub(super) fn queue_email_patch(
        &self,
        id: &str,
        folder: Option<&str>,
        read: Option<bool>,
        starred: Option<bool>,
    ) -> Result<Option<bool>> {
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
                    attempts: 0,
                    server_cooldown: false,
                    failure: None,
                });
            p.retry_edit();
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
                self.mail.marks.request(&k);
            }
            self.save_cached_email(&item)?;
            self.project_email_notification(now_ms(), None, before)?;
            Ok(Some(!p.empty()))
        })
    }

    pub(super) fn retry_marks_early(&self) -> Result<()> {
        let keys = self.keys()?;
        for (name, mut p) in self.workspace.readable::<Patch>(keys, PREFIX)? {
            if p.retry_at > 0 && !p.server_cooldown && p.failure.is_none() {
                p.retry_at = 1;
                self.workspace.put_private(keys, &name, &p)?;
            }
        }
        Ok(())
    }
}

/// Submit one mark. The outcome is stored with it; `Some` says when the mark
/// may go again and whether the others should wait as well.
async fn submit<H: Hold>(
    h: &Unlocked<'_, H>,
    name: &str,
    mut p: Patch,
) -> Result<(bool, Option<(u64, bool)>)> {
    let current = h
        .with(|c| {
            if c.workspace.private::<Patch>(c.keys()?, name)?.as_ref() != Some(&p) {
                return Ok(false);
            }
            p.attempted = Some(true);
            c.workspace.put_private(c.keys()?, name, &p)?;
            Ok(true)
        })
        .await?;
    if !current {
        return Ok((false, None));
    }
    let result = h
        .post(
            &format!("/v1/inboxes/{}/emails/mark", h.account),
            "dmsg/email/mark/v1",
            &p.payload(),
            &p.operation,
        )
        .await
        // A successful legacy acknowledgement can be empty. Reject a different copy.
        .and_then(|result| {
            ensure(
                result.is_object() && result.get("email_id").is_none_or(|id| *id == p.id),
                Error::IntegrityFailed,
            )
        });
    h.with(|c| {
        let keys = c.keys()?;
        if result.is_ok() {
            c.mail.acknowledge(name);
        }
        // A later edit has its own operation and keeps its own state.
        let Some(mut next) = c
            .workspace
            .private::<Patch>(keys, name)?
            .filter(|current| current.operation == p.operation)
        else {
            return Ok((true, None));
        };
        let error = match &result {
            Ok(()) if next.conflict => {
                next.read = None;
                next.starred = None;
                next.attempted = Some(false);
                next.retry_at = 0;
                next.attempts = 0;
                next.server_cooldown = false;
                c.workspace.put_private(keys, name, &next)?;
                return Ok((true, None));
            }
            Ok(()) => {
                c.workspace.delete_private(name)?;
                return Ok((true, None));
            }
            Err(error) => error,
        };
        let code = crate::error_code(error);
        let retry = Retry::of(error);
        // Absence from the mark endpoint is not a tombstone. Wait for the Sent
        // archive, a new observation or an explicit owner resolution.
        let awaiting_archive = *error == Error::NotFound
            && p.sent
            && c.workspace
                .store
                .sealed(&format!("{}{}", operations::EMAIL_SENT_JOB_PREFIX, p.id))?
                .is_some();
        let refused = !retry.automatic() && !awaiting_archive;
        next.failure = refused.then(|| code.clone());
        next.server_cooldown = matches!(retry, Retry::Cooldown(_));
        next.attempts = next.attempts.saturating_add(1);
        next.retry_at = now_ms().saturating_add(if awaiting_archive {
            30_000
        } else {
            retry.delay(next.attempts)
        });
        if matches!(retry, Retry::Login | Retry::Cooldown(_))
            || matches!(code.as_str(), "NETWORK_UNAVAILABLE" | "NOT_FOUND")
        {
            next.attempted = Some(false);
        }
        c.workspace.put_private(keys, name, &next)?;
        Ok((
            refused || p.retry_at == 0,
            (!refused).then_some((next.retry_at, ends_pass(error))),
        ))
    })
    .await
}

/// Submit the marks that are due, a few side by side, until one failure says
/// the others would fail the same way.
pub(super) async fn replay<H: Hold>(h: &Unlocked<'_, H>, requests: &Requests) -> Result<MailPass> {
    let mut pass = MailPass::default();
    let mut cursor = Some(String::new());
    while let Some(after) = cursor {
        let now = now_ms();
        // The setting governs automatic passes. What the owner asked for still runs.
        let (rows, next, automatic) = h
            .with(|c| {
                let (rows, next) =
                    c.workspace
                        .readable_after::<Patch>(c.keys()?, PREFIX, &after, 64)?;
                Ok((
                    rows,
                    next,
                    requests.automatic() && c.mail_automation()?.replay,
                ))
            })
            .await?;
        cursor = next;
        let mut ready = Vec::new();
        for (name, p) in rows {
            if !p.sendable() || !(automatic || requests.named(&name)) {
                continue;
            }
            if p.retry_at > now {
                pass.wait(p.retry_at);
            } else {
                ready.push((name, p));
            }
        }
        for group in ready.chunks(CONCURRENCY) {
            let outcomes =
                try_join_all(group.iter().map(|(name, p)| submit(h, name, p.clone()))).await?;
            let mut stop = false;
            for (changed, waiting) in outcomes {
                pass.changed |= changed;
                if let Some((at, ends)) = waiting {
                    pass.wait(at);
                    stop |= ends;
                }
            }
            if stop {
                return Ok(pass);
            }
        }
    }
    Ok(pass)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn replay_failure_is_visible_and_undo_of_an_unknown_write_is_not_elided() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let id = "43".repeat(32);
        let name = key(&id, false);
        let item = crate::email::tests::sample_email(&account, &id, "inbox", false);
        c.save_cached_email(&item).unwrap();
        c.queue_email_patch(&id, None, None, Some(true)).unwrap();
        let server = crate::testing::scripted_relay(
            &mut c,
            vec![(
                "POST",
                format!("/v1/inboxes/{account}/emails/mark"),
                Some(json!({"ok":false,"error":{"code":"NOT_FOUND","message":"gone"}})),
            )],
        )
        .await;
        {
            let hold = c.hold();
            let h = Unlocked::new(&hold).await.unwrap();
            assert!(replay(&h, &Requests::all()).await.unwrap().changed);
            assert_eq!(
                replay(&h, &Requests::all()).await.unwrap(),
                MailPass::default()
            );
        }
        server.await.unwrap();
        assert_eq!(c.email_patch_counts().unwrap(), (1, 1));
        let issue = c.email_patch_issues().unwrap().remove(0);
        c.resolve_mark(issue["id"].as_str().unwrap(), true).unwrap();
        let mut patch = c
            .workspace
            .private::<Patch>(c.keys().unwrap(), &name)
            .unwrap()
            .unwrap();
        assert_eq!(patch.retry_at, 0);
        patch.attempted = Some(true);
        patch.retry_at = u64::MAX;
        c.workspace
            .put_private(c.keys().unwrap(), &name, &patch)
            .unwrap();
        let mut old = item;
        c.observe_email_flags(&mut old).unwrap();
        c.save_cached_email(&old).unwrap();
        let stored = |c: &Client| {
            c.workspace
                .private::<Patch>(c.keys().unwrap(), &name)
                .unwrap()
                .unwrap()
        };
        assert_eq!(
            c.queue_email_patch(&id, None, None, Some(false)).unwrap(),
            Some(true)
        );
        let mut undo = stored(&c);
        assert_eq!(undo.starred, Some(false));
        assert_eq!(undo.retry_at, 0);
        undo.server_cooldown = true;
        undo.retry_at = u64::MAX;
        c.workspace
            .put_private(c.keys().unwrap(), &name, &undo)
            .unwrap();
        c.queue_email_patch(&id, None, Some(true), None).unwrap();
        assert_eq!(stored(&c).retry_at, u64::MAX);
    }

    #[tokio::test]
    async fn an_unreachable_relay_is_asked_less_and_less_often() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let id = "46".repeat(32);
        let name = key(&id, false);
        let item = crate::email::tests::sample_email(&account, &id, "inbox", false);
        c.save_cached_email(&item).unwrap();
        c.queue_email_patch(&id, None, None, Some(true)).unwrap();
        for (attempts, wait) in [(1, 5_000), (2, 15_000), (3, 30_000), (4, 60_000)] {
            let started = now_ms();
            let pass = {
                let hold = c.hold();
                let h = Unlocked::new(&hold).await.unwrap();
                replay(&h, &Requests::all()).await.unwrap()
            };
            let patch = c
                .workspace
                .private::<Patch>(c.keys().unwrap(), &name)
                .unwrap()
                .unwrap();
            assert_eq!(patch.attempts, attempts);
            if attempts == 1 {
                assert!(pass.changed, "the first failure adds a waiting mark");
                assert_eq!(c.email_patch_counts().unwrap(), (1, 0));
            }
            assert_eq!(pass.due, Some(patch.retry_at));
            assert!(patch.retry_at >= started + wait);
            assert!(patch.retry_at <= now_ms() + wait);
            // A returning network brings the attempt forward but keeps the count.
            c.retry_marks_early().unwrap();
        }
        c.queue_email_patch(&id, None, Some(true), None).unwrap();
        let patch = c
            .workspace
            .private::<Patch>(c.keys().unwrap(), &name)
            .unwrap()
            .unwrap();
        assert_eq!((patch.attempts, patch.retry_at), (0, 0));
    }

    #[tokio::test]
    async fn an_explicit_retry_runs_with_automatic_replay_off() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let id = "45".repeat(32);
        let name = key(&id, false);
        let item = crate::email::tests::sample_email(&account, &id, "inbox", false);
        c.save_cached_email(&item).unwrap();
        c.queue_email_patch(&id, None, None, Some(true)).unwrap();
        c.set_mail_automation("replay", false).unwrap();
        let mut patch = c
            .workspace
            .private::<Patch>(c.keys().unwrap(), &name)
            .unwrap()
            .unwrap();
        patch.failure = Some("NOT_FOUND".into());
        c.workspace
            .put_private(c.keys().unwrap(), &name, &patch)
            .unwrap();
        c.resolve_mark(&patch.issue_id(), true).unwrap();
        let server = crate::testing::scripted_relay(
            &mut c,
            vec![(
                "POST",
                format!("/v1/inboxes/{account}/emails/mark"),
                Some(json!({"ok":true,"data":{"email_id":id}})),
            )],
        )
        .await;
        {
            let hold = c.hold();
            let h = Unlocked::new(&hold).await.unwrap();
            // An automatic pass leaves the change alone. The owner's selection submits it.
            assert!(!replay(&h, &Requests::all()).await.unwrap().changed);
            assert!(replay(&h, &Requests::only(&name)).await.unwrap().changed);
        }
        server.await.unwrap();
        assert_eq!(c.email_patch_counts().unwrap(), (0, 0));
    }
}
