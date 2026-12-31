//! Device-local encrypted feedback drafts, screenshot links and original-ID email retries.
use crate::{
    Client,
    email::{
        CloudAttachmentRef, ComposeEmailInput,
        operations::{
            FixedInternalDelivery, FixedSendOutcome, fixed_delivery_key, flush_sent_meta_job,
            send_email_fixed,
        },
        validate_email_id,
    },
    hold::{Hold, Unlocked},
    library::link::FEEDBACK_SHARE,
    upload::random_hex,
};
use dmsg_types::{Error, Result, ensure, ensure_valid};
use serde::{Deserialize, Serialize};

/// The stable support account, independent of transferable handles.
pub const RECIPIENT: &str = "dbrt466u97gecq800000";
/// Maximum user-authored UTF-8 description length in bytes.
pub const MAX_TEXT: usize = 4500;
/// Screenshots per report.
pub const MAX_SCREENSHOTS: usize = 3;
/// Each screenshot may occupy at most 10 MiB before encryption.
pub const MAX_SCREENSHOT_BYTES: u64 = 10 * 1024 * 1024;
const DRAFT: &str = "feedback-draft";

/// A pinned local screenshot; links are created only after Send.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Screenshot {
    /// Library identity.
    pub file: String,
    /// Immutable library version.
    pub version: String,
    /// Display name.
    pub name: String,
    /// Plaintext length.
    pub size: u64,
    /// Verified library MIME type.
    pub mime: String,
    /// Verified plaintext SHA-256 hex digest.
    #[serde(default)]
    pub sha256: String,
    /// Durable sharing operation identity.
    pub operation: String,
    /// Complete encrypted share link, sealed at rest with the draft.
    pub url: Option<String>,
    /// Link expiry in Unix milliseconds.
    pub expires_at: Option<u64>,
}

/// The latest report on this device, retained after acceptance until New feedback.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Feedback {
    /// Also the eventual email ID (or legacy letter ID for pre-upgrade reports).
    pub id: String,
    /// Local optimistic concurrency revision.
    pub revision: u64,
    /// Fixed support account.
    pub recipient: String,
    /// User-authored description.
    pub text: String,
    /// Previewed app version and platform, supplied by the native host.
    pub context: String,
    /// Selected immutable screenshots.
    pub screenshots: Vec<Screenshot>,
    /// `draft`, `pending`, `sent`, or `expired` when an uncertain delivery can no longer be retried.
    pub state: String,
    /// Safe error code from the last attempt.
    pub error: Option<String>,
    /// Whether no immutable delivery attempt has been prepared yet.
    pub editable: bool,
    /// Whether an internal `dmsg-email/1` delivery request has been submitted for `id`.
    #[serde(default)]
    pub(crate) submitted: bool,
}

impl Client {
    /// Read the account's encrypted feedback draft or most recent sent report.
    pub fn feedback(&self) -> Result<Option<Feedback>> {
        let mut value = self.workspace.private::<Feedback>(self.keys()?, DRAFT)?;
        if let Some(value) = &mut value {
            value.editable =
                value.state != "sent" && !value.submitted && !self.inbox_has_outgoing(&value.id)?;
        }
        Ok(value)
    }

    /// Save only the exact draft revision the editor loaded. No network work.
    pub fn save_feedback(
        &mut self,
        id: &str,
        revision: u64,
        text: &str,
        context: &str,
        files: &[String],
    ) -> Result<Feedback> {
        validate_email_id(id)?;
        ensure_valid(
            text.len() <= 32 * 1024 && context.len() <= 300,
            "feedback text",
        )?;
        ensure_valid(files.len() <= MAX_SCREENSHOTS, "feedback screenshots")?;
        let old = self.feedback()?;
        // A local write may have committed before its IPC reply was lost.
        if let Some(value) = &old
            && value.id == id
            && value.state == "draft"
            && revision.checked_add(1) == Some(value.revision)
            && value.text == text
            && value.context == context
            && value.screenshots.iter().map(|s| &s.file).eq(files.iter())
        {
            return Ok(value.clone());
        }
        ensure(
            old.as_ref().map_or(revision == 0, |v| {
                v.id == id && v.revision == revision && v.state == "draft"
            }),
            Error::VersionConflict,
        )?;
        let mut screenshots = Vec::new();
        for file in files {
            ensure_valid(
                !screenshots.iter().any(|s: &Screenshot| s.file == *file),
                "duplicate screenshot",
            )?;
            if let Some(previous) = old
                .as_ref()
                .and_then(|v| v.screenshots.iter().find(|s| s.file == *file))
            {
                let mut reused = previous.clone();
                if reused.sha256.is_empty()
                    && let Ok((_, _, manifest)) =
                        self.library_manifest(&reused.file, Some(&reused.version))
                {
                    reused.sha256 = manifest.sha256;
                }
                screenshots.push(reused);
                continue;
            }
            let (_, local, manifest) = self.library_manifest(file, None)?;
            ensure_valid(
                local.local
                    && manifest.size <= MAX_SCREENSHOT_BYTES
                    && matches!(
                        manifest.mime.as_str(),
                        "image/png" | "image/jpeg" | "image/webp" | "image/gif"
                    ),
                "feedback screenshot",
            )?;
            screenshots.push(Screenshot {
                file: file.clone(),
                version: manifest.version,
                name: manifest.name,
                size: manifest.size,
                mime: manifest.mime,
                sha256: manifest.sha256,
                operation: random_hex(),
                url: None,
                expires_at: None,
            });
        }
        let value = Feedback {
            id: id.into(),
            revision: revision + 1,
            recipient: RECIPIENT.into(),
            text: text.into(),
            context: context.into(),
            screenshots,
            state: "draft".into(),
            error: None,
            editable: true,
            submitted: false,
        };
        self.workspace.put_private(self.keys()?, DRAFT, &value)?;
        Ok(value)
    }

    /// Return to editing only before any delivery request could have reached the relay.
    pub fn edit_feedback(&self, id: &str) -> Result<Feedback> {
        let mut value = self.feedback()?.ok_or(Error::NotFound)?;
        ensure(value.id == id && value.editable, Error::Pending)?;
        if value.state == "draft" {
            return Ok(value);
        }
        // Clear any legacy queued letter whose contact request was never prepared.
        discard_unprepared_legacy_letter(self, id)?;
        let replan = value.error.as_deref() == Some("RESULT_EXPIRED");
        if replan {
            for screenshot in &mut value.screenshots {
                screenshot.operation = random_hex();
                screenshot.url = None;
                screenshot.expires_at = None;
            }
        }
        value.state = "draft".into();
        value.error = None;
        value.revision += 1;
        self.workspace.store.atomic(|_| {
            if replan {
                self.forget_feedback_shares()?;
            }
            self.workspace.put_private(self.keys()?, DRAFT, &value)
        })?;
        Ok(value)
    }

    /// Discard an unsent editor or start another report after confirmed acceptance.
    pub fn clear_feedback(&self, id: &str, revision: u64) -> Result<()> {
        let Some(value) = self.feedback()? else {
            return Ok(());
        };
        ensure(
            value.id == id && value.revision == revision && value.state != "pending",
            Error::VersionConflict,
        )?;
        self.workspace.store.atomic(|_| {
            self.forget_feedback_shares()?;
            self.workspace.delete_private(&fixed_delivery_key(id))?;
            self.workspace.delete_private(DRAFT)
        })
    }

    /// Screenshot share journals only serve retries of the current operations.
    fn forget_feedback_shares(&self) -> Result<()> {
        for key in self.workspace.store.sealed_keys(FEEDBACK_SHARE)? {
            self.workspace.delete_private(&key)?;
        }
        Ok(())
    }
}

fn discard_unprepared_legacy_letter(c: &Client, id: &str) -> Result<()> {
    match c.edit_unsent_letter(id) {
        Ok(()) => c.discard_letter_draft(id),
        Err(Error::NotFound) => Ok(()),
        Err(error) => Err(error),
    }
}

fn mark_email_submitted(c: &Client, id: &str) -> Result<()> {
    if let Some(mut value) = c.workspace.private::<Feedback>(c.keys()?, DRAFT)?
        && value.id == id
        && !value.submitted
    {
        value.submitted = true;
        value.editable = false;
        c.workspace.put_private(c.keys()?, DRAFT, &value)?;
    }
    Ok(())
}

fn clear_email_submitted(c: &Client, id: &str) -> Result<()> {
    if let Some(mut value) = c.workspace.private::<Feedback>(c.keys()?, DRAFT)?
        && value.id == id
        && value.state != "sent"
        && value.submitted
    {
        value.submitted = false;
        value.editable = !c.inbox_has_outgoing(id)?;
        c.workspace.put_private(c.keys()?, DRAFT, &value)?;
    }
    Ok(())
}

fn email_subject(value: &Feedback) -> String {
    let short = &value.id[..8.min(value.id.len())];
    let context = value
        .context
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if context.is_empty() {
        format!("dMsg feedback ({short})")
    } else {
        format!("dMsg feedback · {context} ({short})")
    }
}

fn email_body(value: &Feedback) -> String {
    if value.context.trim().is_empty() {
        format!("dMsg feedback\nID: {}\n\n{}", value.id, value.text)
    } else {
        format!(
            "dMsg feedback\nID: {}\n{}\n\n{}",
            value.id, value.context, value.text
        )
    }
}

fn compose_email(
    value: &Feedback,
    cloud_attachments: Vec<CloudAttachmentRef>,
) -> ComposeEmailInput {
    ComposeEmailInput {
        from_address: None,
        from_display_name: None,
        to: vec![RECIPIENT.into()],
        cc: Vec::new(),
        bcc: Vec::new(),
        subject: email_subject(value),
        text: email_body(value),
        body_format: None,
        html: None,
        in_reply_to: None,
        thread_id: None,
        invitation: None,
        attachments: Vec::new(),
        library_attachments: Vec::new(),
        cloud_attachments,
        cloud_attachment_expires_in_ms: None,
        confirm_safety_warnings: false,
        confirm_plaintext_recipients: false,
        delivery_plan_id: None,
        reset_expired_pqmail_pins: false,
        include_pqmail_key_header: None,
        structured_parts: Vec::new(),
    }
}

fn cloud_attachments(screenshots: &[Screenshot]) -> Result<Vec<CloudAttachmentRef>> {
    screenshots
        .iter()
        .map(|screenshot| {
            ensure(!screenshot.sha256.is_empty(), Error::RecoveryIncomplete)?;
            Ok(CloudAttachmentRef {
                filename: screenshot.name.clone(),
                content_type: screenshot.mime.clone(),
                size: screenshot.size,
                sha256: screenshot.sha256.clone(),
                share_url: screenshot.url.clone().ok_or(Error::RecoveryIncomplete)?,
                expires_at: screenshot.expires_at.ok_or(Error::RecoveryIncomplete)?,
            })
        })
        .collect()
}

/// Freeze, publish encrypted screenshot links, and send an internal `dmsg-email/1` report.
/// Hosts serialize this account's feedback mutations.
pub async fn send<H: Hold>(h: &H, id: &str, revision: u64) -> Result<Feedback> {
    let h = Unlocked::new(h).await?;
    let mut value = h
        .with(|c| {
            let mut value = c.feedback()?.ok_or(Error::NotFound)?;
            ensure(
                value.id == id && value.revision == revision,
                Error::VersionConflict,
            )?;
            ensure(value.state != "expired", Error::ResultExpired)?;
            ensure_valid(
                value.text.len() <= MAX_TEXT
                    && (!value.text.trim().is_empty() || !value.screenshots.is_empty()),
                "feedback text",
            )?;
            if value.state != "sent" {
                value.state = "pending".into();
                value.error = None;
                c.workspace.put_private(c.keys()?, DRAFT, &value)?;
            }
            Ok(value)
        })
        .await?;
    if value.state == "sent" {
        return Ok(value);
    }
    let result = submit(&h, &mut value).await;
    if let Err(error) = &result {
        value.error = Some(crate::error_code(error));
    }
    // A session switch leaves the previously sealed operation available to retry.
    let saved = h
        .with(|c| {
            if value.state == "sent" {
                value.submitted = true;
            } else if let Some(persisted) = c.workspace.private::<Feedback>(c.keys()?, DRAFT)?
                && persisted.id == id
            {
                value.submitted = persisted.submitted;
            }
            value.editable =
                value.state != "sent" && !value.submitted && !c.inbox_has_outgoing(id)?;
            c.workspace.put_private(c.keys()?, DRAFT, &value)?;
            Ok(value.clone())
        })
        .await;
    result?;
    saved
}

async fn submit<H: Hold>(h: &Unlocked<'_, H>, value: &mut Feedback) -> Result<()> {
    // Reconcile any pre-upgrade legacy feedback letter already sealed for the old inbox route.
    if h.with(|c| c.inbox_has_outgoing(&value.id)).await? {
        let sent = crate::letters::send_free_letter(h, &value.id)
            .await
            .map_err(|error| match error {
                Error::VersionConflict => dmsg_types::invalid("FEEDBACK_LEGACY_PENDING_CONTACT"),
                other => other,
            })?;
        ensure(sent["state"] == "visible", Error::ExecutionUnknown)?;
        value.state = "sent".into();
        value.error = None;
        value.editable = false;
        return Ok(());
    }
    // Recover cleanly if a previous run delivered and cached the Sent copy before persisting `sent`.
    if value.submitted
        && h.with(|c| {
            Ok(c.load_cached_email(&c.local_sent_id(&value.id)?)?
                .is_some_and(|item| item.summary.source == "sent"))
        })
        .await?
    {
        flush_sent_meta_job(h, &value.id).await;
        value.state = "sent".into();
        value.error = None;
        value.editable = false;
        return Ok(());
    }
    let was_submitted = value.submitted;
    // Once submitted to `/v1/emails/deliver`, reuse the original links to reconcile by `dedup_key`
    // even if a share link expired in the meantime.
    if !was_submitted {
        h.with(|c| discard_unprepared_legacy_letter(c, &value.id))
            .await?;
        for index in 0..value.screenshots.len() {
            let (file, version, operation, needs_sha) = {
                let screenshot = &value.screenshots[index];
                (
                    screenshot.file.clone(),
                    screenshot.version.clone(),
                    screenshot.operation.clone(),
                    screenshot.sha256.is_empty(),
                )
            };
            let link = crate::library::link::feedback_link(h, &file, &version, &operation).await?;
            ensure(link.state == "active", Error::ResultExpired)?;
            value.screenshots[index].url = Some(link.url.ok_or(Error::IntegrityFailed)?);
            value.screenshots[index].expires_at = Some(link.expires_at);
            if needs_sha {
                let sha = h
                    .with(|c| Ok(c.library_manifest(&file, Some(&version))?.2.sha256))
                    .await?;
                value.screenshots[index].sha256 = sha;
            }
            h.with(|c| c.workspace.put_private(c.keys()?, DRAFT, value))
                .await?;
        }
    }
    let attachments = if was_submitted {
        Vec::new()
    } else {
        cloud_attachments(&value.screenshots)?
    };
    let input = compose_email(value, attachments);
    match send_email_fixed(
        h,
        input,
        FixedInternalDelivery {
            email_id: &value.id,
            on_before_deliver: mark_email_submitted,
            previously_submitted: was_submitted,
            on_rejected: clear_email_submitted,
        },
    )
    .await?
    {
        FixedSendOutcome::Sent => {
            value.submitted = true;
            value.state = "sent".into();
            value.error = None;
            value.editable = false;
            Ok(())
        }
        FixedSendOutcome::ReplayExpired => {
            value.state = "expired".into();
            Err(Error::ResultExpired)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::email::{CachedEmailItem, EmailMessageSummary, EmailSecurityTier};
    use crate::testing::{MemoryStorage, TempDir, unlocked, warm};
    use serde_json::json;
    use std::sync::Arc;

    #[tokio::test]
    async fn encrypted_draft_survives_restart_and_rejects_stale_edits() {
        let dir = TempDir::new();
        let storage = Arc::new(MemoryStorage::default());
        let mut c = unlocked(&dir.0, false, Some(storage.clone()));
        c.enable_fast_unlock().unwrap();
        let id = random_hex();
        let saved = c
            .save_feedback(&id, 0, "Private feedback 私密反馈", "desktop", &[])
            .unwrap();
        assert_eq!(saved.recipient, RECIPIENT);
        assert!(!saved.submitted);
        let repeated = c
            .save_feedback(&id, 0, "Private feedback 私密反馈", "desktop", &[])
            .unwrap();
        assert_eq!(
            repeated.revision, saved.revision,
            "a lost save reply is idempotent"
        );
        assert!(matches!(
            c.save_feedback(&id, 0, "stale", "", &[]),
            Err(Error::VersionConflict)
        ));
        c.lock();
        assert!(matches!(c.feedback(), Err(Error::Locked)));
        drop(c);
        let mut c = Client::open(crate::testing::config(false), &dir.0, Some(storage)).unwrap();
        c.unlock_fast().await.unwrap();
        let saved = c.feedback().unwrap().unwrap();
        assert_eq!(saved.text, "Private feedback 私密反馈");
        assert_eq!(saved.id, id);
        c.clear_feedback(&id, saved.revision).unwrap();
        assert!(c.feedback().unwrap().is_none());
    }

    #[tokio::test]
    async fn offline_retry_keeps_id_and_text_and_can_return_to_editing_before_delivery() {
        let dir = TempDir::new();
        let mut c = unlocked(&dir.0, false, None);
        let id = random_hex();
        let draft = c
            .save_feedback(&id, 0, "A repeatable failure", "iOS", &[])
            .unwrap();
        for _ in 0..2 {
            assert!(send(&c.hold(), &id, draft.revision).await.is_err());
            let current = c.feedback().unwrap().unwrap();
            assert_eq!(current.state, "pending");
            assert_eq!(current.id, id);
            assert_eq!(current.text, draft.text);
            assert!(!current.submitted);
            assert!(current.error.is_some());
            assert!(matches!(
                c.save_feedback(&id, current.revision, "late", "", &[]),
                Err(Error::VersionConflict)
            ));
        }
        assert!(c.feedback().unwrap().unwrap().editable);
        let edited = c.edit_feedback(&id).unwrap();
        assert_eq!(edited.state, "draft");
        assert_eq!(edited.revision, draft.revision + 1);
        assert!(c.letter_drafts().unwrap().is_empty());
        assert!(c.letter_history().unwrap().is_empty());
    }

    #[tokio::test]
    async fn screenshot_is_pinned_and_upload_retry_reuses_sealed_plan() {
        let dir = TempDir::new();
        let storage = Arc::new(MemoryStorage::default());
        let mut c = unlocked(&dir.0, false, Some(storage.clone()));
        c.enable_fast_unlock().unwrap();
        warm(&mut c);
        let path = dir.path("screen.png");
        image::RgbImage::new(2, 2).save(&path).unwrap();
        let file = c.files_import(&path, "root", true, &mut |_, _| {}).unwrap();
        let id = random_hex();
        let draft = c
            .save_feedback(&id, 0, "", "desktop", std::slice::from_ref(&file.file.id))
            .unwrap();
        assert_eq!(draft.screenshots[0].version, file.version);
        assert!(!draft.screenshots[0].sha256.is_empty());
        assert!(
            c.workspace
                .store
                .sealed_keys("feedback-share:")
                .unwrap()
                .is_empty()
        );
        assert!(send(&c.hold(), &id, draft.revision).await.is_err());
        let keys = c.workspace.store.sealed_keys("feedback-share:").unwrap();
        assert_eq!(keys.len(), 1, "journal precedes network upload");
        let first: serde_json::Value = c
            .workspace
            .private(c.keys().unwrap(), &keys[0])
            .unwrap()
            .unwrap();
        drop(c);
        let mut c = Client::open(crate::testing::config(false), &dir.0, Some(storage)).unwrap();
        c.unlock_fast().await.unwrap();
        warm(&mut c);
        assert!(send(&c.hold(), &id, draft.revision).await.is_err());
        let second: serde_json::Value = c
            .workspace
            .private(c.keys().unwrap(), &keys[0])
            .unwrap()
            .unwrap();
        assert_eq!(first, second);
        assert_eq!(
            c.workspace
                .store
                .sealed_keys("feedback-share:")
                .unwrap()
                .len(),
            1
        );
        assert!(
            c.letter_history().unwrap().is_empty(),
            "feedback no longer queues legacy letters"
        );
        assert!(
            c.load_cached_email(&c.local_sent_id(&id).unwrap())
                .unwrap()
                .is_none(),
            "never record sent email before screenshots are published"
        );
        // Replanning an expired upload forgets the journal of the old operation.
        let mut pending = c.feedback().unwrap().unwrap();
        pending.error = Some("RESULT_EXPIRED".into());
        c.workspace
            .put_private(c.keys().unwrap(), DRAFT, &pending)
            .unwrap();
        let replanned = c.edit_feedback(&id).unwrap();
        assert_ne!(
            replanned.screenshots[0].operation,
            pending.screenshots[0].operation
        );
        assert!(
            c.workspace
                .store
                .sealed_keys(FEEDBACK_SHARE)
                .unwrap()
                .is_empty()
        );
        // An ordinary failure keeps its journal; clearing the report forgets it.
        assert!(send(&c.hold(), &id, replanned.revision).await.is_err());
        let edited = c.edit_feedback(&id).unwrap();
        assert_eq!(
            edited.screenshots[0].operation,
            replanned.screenshots[0].operation
        );
        assert_eq!(
            c.workspace.store.sealed_keys(FEEDBACK_SHARE).unwrap().len(),
            1
        );
        c.clear_feedback(&id, edited.revision).unwrap();
        assert!(
            c.workspace
                .store
                .sealed_keys(FEEDBACK_SHARE)
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn validates_images_id_and_utf8_before_any_network_or_state_transition() {
        let dir = TempDir::new();
        let mut c = unlocked(&dir.0, false, None);
        assert!(matches!(
            c.save_feedback(&"0".repeat(64), 0, "hi", "", &[]),
            Err(Error::InvalidInput(_))
        ));
        let path = dir.path("secret.txt");
        std::fs::write(&path, "not a screenshot").unwrap();
        let file = c.files_import(&path, "root", true, &mut |_, _| {}).unwrap();
        let id = random_hex();
        assert!(c.save_feedback(&id, 0, "", "", &[file.file.id]).is_err());
        let text = "信".repeat(1501);
        let saved = c.save_feedback(&id, 0, &text, "", &[]).unwrap();
        assert!(matches!(
            send(&c.hold(), &id, saved.revision).await,
            Err(Error::InvalidInput(_))
        ));
        assert_eq!(c.feedback().unwrap().unwrap().state, "draft");
        assert_eq!(c.feedback().unwrap().unwrap().text, text);
    }

    #[test]
    fn email_keeps_screenshot_links_only_in_cloud_attachments() {
        let id = "a1".repeat(32);
        let url = format!("https://dmsg.net/s/{}#{}", "b".repeat(64), "C".repeat(43));
        let report = Feedback {
            id: id.clone(),
            revision: 1,
            recipient: RECIPIENT.into(),
            text: "Crash when opening settings".into(),
            context: "dMsg desktop 2.1.0\n· darwin".into(),
            screenshots: vec![Screenshot {
                file: "f1".into(),
                version: "v1".into(),
                name: "screen.png".into(),
                size: 42,
                mime: "image/png".into(),
                sha256: "d".repeat(64),
                operation: "e".repeat(64),
                url: Some(url.clone()),
                expires_at: Some(1_800_000_000_000),
            }],
            state: "pending".into(),
            error: None,
            editable: true,
            submitted: false,
        };
        let attachments = cloud_attachments(&report.screenshots).unwrap();
        let composed = compose_email(&report, attachments);
        assert_eq!(composed.to, vec![RECIPIENT]);
        assert_eq!(
            composed.subject,
            "dMsg feedback · dMsg desktop 2.1.0 · darwin (a1a1a1a1)"
        );
        assert!(composed.text.contains(&id));
        assert!(composed.text.contains("Crash when opening settings"));
        assert!(
            !composed.text.contains(&url),
            "screenshot links belong strictly in cloud_attachments"
        );
        assert!(composed.attachments.is_empty());
        assert!(composed.library_attachments.is_empty());
        assert_eq!(composed.cloud_attachments.len(), 1);
        assert_eq!(composed.cloud_attachments[0].filename, "screen.png");
        assert_eq!(composed.cloud_attachments[0].content_type, "image/png");
        assert_eq!(composed.cloud_attachments[0].size, 42);
        assert_eq!(composed.cloud_attachments[0].sha256, "d".repeat(64));
        assert_eq!(composed.cloud_attachments[0].share_url, url);
        assert_eq!(composed.cloud_attachments[0].expires_at, 1_800_000_000_000);
    }

    #[tokio::test]
    async fn submitted_email_is_immutable_and_recovers_from_cached_sent_copy() {
        let dir = TempDir::new();
        let mut c = unlocked(&dir.0, false, None);
        let id = random_hex();
        let draft = c
            .save_feedback(&id, 0, "Submitted before crash", "Android", &[])
            .unwrap();
        mark_email_submitted(&c, &id).unwrap();
        let current = c.feedback().unwrap().unwrap();
        assert!(current.submitted);
        assert!(!current.editable);
        assert!(matches!(c.edit_feedback(&id), Err(Error::Pending)));
        // Confirmed first-attempt rejection returns the report to editable.
        clear_email_submitted(&c, &id).unwrap();
        assert!(c.feedback().unwrap().unwrap().editable);
        // Once cached in Sent after an ambiguous crash, retrying completes without re-sending.
        mark_email_submitted(&c, &id).unwrap();
        let local_id = c.local_sent_id(&id).unwrap();
        let me = c.account().unwrap().id.to_string();
        c.save_cached_email(&CachedEmailItem {
            summary: EmailMessageSummary {
                email_id: local_id,
                folder: "sent".into(),
                source: "sent".into(),
                from: me.clone(),
                sender_account: Some(me),
                mail_from: None,
                rcpt_to: None,
                to: vec![RECIPIENT.into()],
                subject: email_subject(&draft),
                snippet: draft.text.clone(),
                date_ms: 1,
                stored_at: 1,
                read: true,
                starred: false,
                has_attachments: false,
                bytes: 128,
                security_tier: EmailSecurityTier::DmsgE2eePq,
                pq_effective: true,
                signature_verified: true,
                post_quantum_signed: false,
                dmarc_pass: None,
                expires_at: None,
                thread_id: None,
                legacy_body_unrecoverable: false,
                spoof_warnings: Vec::new(),
                wire_format: Some("dmsg-email/1".into()),
                is_bcc_copy: false,
                bounced: Vec::new(),
                mail_guard: None,
                effective_category: mail_model::MailCategory::Primary,
                raw_category: mail_model::MailCategory::Primary,
                category_source: crate::email::CategorySource::Model,
            },
            upload_id: None,
            email_key_gen: None,
            wrapped_mek: None,
            mek_b64: None,
            inline_ciphertext: None,
            auth_results: None,
            evidence: None,
            cc: Vec::new(),
            bcc: Vec::new(),
            in_reply_to: None,
            message_id: None,
            references: Vec::new(),
            body_cached: true,
        })
        .unwrap();
        let recovered = send(&c.hold(), &id, draft.revision).await.unwrap();
        assert_eq!(recovered.state, "sent");
        assert!(!recovered.editable);
        assert!(recovered.submitted);
        assert!(recovered.error.is_none());
    }

    #[tokio::test]
    async fn an_unconfirmed_report_without_replay_data_can_be_replaced_without_resending() {
        let dir = TempDir::new();
        let mut c = unlocked(&dir.0, false, None);
        let id = random_hex();
        let draft = c.save_feedback(&id, 0, "Original", "desktop", &[]).unwrap();
        mark_email_submitted(&c, &id).unwrap();
        for _ in 0..2 {
            assert!(matches!(
                send(&c.hold(), &id, draft.revision).await,
                Err(Error::ResultExpired)
            ));
            let record = c.feedback().unwrap().unwrap();
            assert_eq!(record.state, "expired");
            assert!(!record.editable);
        }
        c.clear_feedback(&id, draft.revision).unwrap();
        assert!(c.feedback().unwrap().is_none());
        assert_eq!(
            c.save_feedback(&random_hex(), 0, "New report", "", &[])
                .unwrap()
                .state,
            "draft"
        );
    }

    #[tokio::test]
    async fn legacy_draft_without_sha256_or_submitted_deserializes_cleanly() {
        let dir = TempDir::new();
        let mut c = unlocked(&dir.0, false, None);
        let path = dir.path("old.png");
        image::RgbImage::new(2, 2).save(&path).unwrap();
        let file = c.files_import(&path, "root", true, &mut |_, _| {}).unwrap();
        let id = random_hex();
        c.workspace
            .put_private(
                c.keys().unwrap(),
                DRAFT,
                &json!({
                    "id": id,
                    "revision": 2,
                    "recipient": RECIPIENT,
                    "text": "Pre-upgrade draft",
                    "context": "iOS",
                    "screenshots": [{
                        "file": file.file.id,
                        "version": file.version,
                        "name": "old.png",
                        "size": file.file.size,
                        "mime": "image/png",
                        "operation": random_hex(),
                        "url": null,
                        "expires_at": null
                    }],
                    "state": "draft",
                    "error": null,
                    "editable": true
                }),
            )
            .unwrap();
        let loaded = c.feedback().unwrap().unwrap();
        assert!(loaded.editable);
        assert!(!loaded.submitted);
        assert!(loaded.screenshots[0].sha256.is_empty());
        let updated = c
            .save_feedback(
                &id,
                2,
                "Updated draft",
                "iOS",
                std::slice::from_ref(&file.file.id),
            )
            .unwrap();
        assert!(!updated.screenshots[0].sha256.is_empty());
    }

    #[tokio::test]
    async fn legacy_prepared_report_stays_immutable_and_reconciles_via_inbox() {
        for state in ["pending", "visible"] {
            let dir = TempDir::new();
            let mut c = unlocked(&dir.0, false, None);
            let id = random_hex();
            let draft = c
                .save_feedback(&id, 0, "Original report", "desktop", &[])
                .unwrap();
            let body = email_body(&draft);
            c.queue_free_letter(&id, RECIPIENT, &body, None).unwrap();
            // A prepared outgoing legacy letter and its already reconciled receipt.
            let key = format!("letter-intent:{id}");
            let mut intent: serde_json::Value = c
                .workspace
                .private(c.keys().unwrap(), &key)
                .unwrap()
                .unwrap();
            intent["result"] = json!({"state":state});
            c.workspace
                .put_private(c.keys().unwrap(), &key, &intent)
                .unwrap();
            c.workspace
                .put_private(
                    c.keys().unwrap(),
                    &format!("inbox-job:outgoing:{id}"),
                    &json!({
                        "recipient":RECIPIENT,"text_digest":"original","text":body,"sent_at":1,
                        "payload":{"recipient":RECIPIENT,"order_id":id,"inbox_key_version":1,"ciphertext":"sealed-original","invitation":null}
                    }),
                )
                .unwrap();
            assert!(!c.feedback().unwrap().unwrap().editable);
            assert!(matches!(c.edit_feedback(&id), Err(Error::Pending)));
            let result = send(&c.hold(), &id, draft.revision).await;
            if state == "visible" {
                assert_eq!(result.unwrap().state, "sent");
                assert_eq!(
                    send(&c.hold(), &id, draft.revision).await.unwrap().state,
                    "sent"
                );
            } else {
                assert!(matches!(result, Err(Error::ExecutionUnknown)));
                assert_eq!(c.feedback().unwrap().unwrap().state, "pending");
            }
            assert_eq!(c.inbox_outgoing().unwrap()[0]["text"], body);
        }
    }
}
