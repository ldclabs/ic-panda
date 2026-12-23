//! Durable user-authored send intents, saved before network preparation.
//! Existing channel send journals retain their IDs and bytes across retries.
use crate::{
    Client, channel,
    hold::Hold,
    retry::{Retry, RetryCause, sooner},
};
use dmsg_types::{Error, Result, ensure, ensure_valid};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub use crate::letters::send_free_letter;

const PREFIX: &str = "send-intent:";
const LIMIT: usize = 100;
#[path = "outbox_composer.rs"]
mod composer;
pub use composer::ComposerDraft;
/// An older send waits for the person, who may no longer mean it.
const RECOVER_MS: u64 = 24 * 60 * 60 * 1000;

/// One writer process and monotonically increasing authored revision.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DraftStamp {
    /// Random 128-bit process identifier, encoded as lowercase hex.
    pub writer: String,
    /// Increased for each edit or explicit send in this writer.
    pub revision: u64,
}

impl DraftStamp {
    fn validate(&self) -> Result<()> {
        ensure_valid(
            self.writer.len() == 32
                && self
                    .writer
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                && self.revision > 0,
            "draft stamp",
        )
    }
}

/// A locally sealed message awaiting relay confirmation.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Intent {
    /// The stable channel and send IDs.
    pub channel: String,
    /// Reused by every retry, including after restart.
    pub id: String,
    /// User-authored text, sealed under this workspace's LDK.
    pub text: String,
    /// Exact original message references for replies and amendments.
    #[serde(default)]
    pub reply_to: Option<channel::MessageRef>,
    /// Same-author replacement, checked again when dispatched.
    #[serde(default)]
    pub edit_of: Option<channel::MessageRef>,
    /// Same-author withdrawal, checked again when dispatched.
    #[serde(default)]
    pub retract: Option<channel::MessageRef>,
    /// Immutable local file version selected by the person, when present.
    #[serde(default)]
    pub attachment: Option<Attachment>,
    /// Unix milliseconds.
    pub created_at: u64,
    /// Local batch and position preserve attachment order after restart.
    #[serde(default)]
    pub batch: Option<(String, u32)>,
    /// An attempt began; absence of a reply never implies cancellation.
    pub attempted: bool,
    /// Stable error code only.
    pub error: Option<String>,
    /// Failed attempts since it was queued.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub attempts: u32,
    /// When background recovery may try again, in Unix milliseconds.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub retry_at: u64,
}

fn is_zero<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// What a recovery pass did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Recovery {
    /// Something was submitted again.
    pub work: bool,
    /// When the next message may go again, in Unix milliseconds.
    pub due: Option<u64>,
}

/// A library version, never a mutable external document-provider URL.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Attachment {
    /// Library file ID.
    pub file: String,
    /// Exact version that will be sent.
    pub version: String,
    /// Display name, kept inside the sealed intent.
    pub name: String,
}

impl Client {
    /// Settled with the verified message and send journals in one transaction.
    pub(crate) fn forget_message_intent(&self, channel: &str, id: &str) -> Result<()> {
        self.workspace
            .delete_private(&format!("{PREFIX}{channel}:{id}"))
    }

    /// Atomically seal an intent and clear the matching composer draft.
    ///
    /// # Errors
    /// Refuses a locked workspace, missing channel, oversized text or full queue.
    pub fn queue_message(&self, channel: &str, text: &str) -> Result<Intent> {
        self.queue_draft(
            channel,
            &channel::Draft {
                text: text.into(),
                ..Default::default()
            },
        )
    }

    /// Persist a reply, edit or withdrawal before its first network attempt.
    pub fn queue_draft(&self, channel: &str, draft: &channel::Draft) -> Result<Intent> {
        ensure_valid(
            draft.agent.is_none() && draft.packet.is_none(),
            "user draft",
        )?;
        ensure_valid(
            draft.edit_of.is_none() || draft.retract.is_none(),
            "amendment",
        )?;
        self.queue_intent(channel, draft, None)
    }

    /// Queue an immutable attachment before any upload or authorization wait.
    ///
    /// # Errors
    /// As [`Self::queue_message`], or `NotFound` for a missing file.
    pub fn queue_attachment(&mut self, channel: &str, file: &str, text: &str) -> Result<Intent> {
        self.queue_attachment_reply(channel, file, text, None)
    }

    /// Queue an attachment with the same verified reply reference as a text draft.
    pub fn queue_attachment_reply(
        &mut self,
        channel: &str,
        file: &str,
        text: &str,
        reply_to: Option<channel::MessageRef>,
    ) -> Result<Intent> {
        if let Some(reference) = &reply_to {
            let original =
                self.channel_messages_before(channel, reference.seq.saturating_add(1), 1)?;
            ensure(
                original
                    .first()
                    .is_some_and(|m| m.seq == reference.seq && m.digest == reference.digest),
                Error::VersionConflict,
            )?;
        }
        let details = self.files_show(file)?;
        self.queue_intent(
            channel,
            &channel::Draft {
                text: text.into(),
                reply_to,
                ..Default::default()
            },
            Some(Attachment {
                file: file.into(),
                version: details.file.current,
                name: details.file.name,
            }),
        )
    }

    fn queue_intent(
        &self,
        channel: &str,
        draft: &channel::Draft,
        attachment: Option<Attachment>,
    ) -> Result<Intent> {
        let _timing =
            crate::diagnostic::MessageTiming::start(crate::diagnostic::MessagePhase::Queue);
        self.channel_view(channel)?;
        let text = &draft.text;
        ensure_valid(
            (!text.trim().is_empty() || attachment.is_some() || draft.retract.is_some())
                && text.len() <= 16 * 1024,
            "message",
        )?;
        ensure(
            self.message_intents(channel)?.len() < LIMIT,
            Error::QuotaExceeded,
        )?;
        let intent = Intent {
            channel: channel.into(),
            id: hex::encode(crate::crypto::random_id()),
            text: text.clone(),
            reply_to: draft.reply_to.clone(),
            edit_of: draft.edit_of.clone(),
            retract: draft.retract.clone(),
            attachment,
            created_at: crate::now_ms(),
            batch: None,
            attempted: false,
            error: None,
            attempts: 0,
            retry_at: 0,
        };
        self.workspace.store.atomic(|_| {
            self.workspace
                .put_private(self.keys()?, &intent.key(), &intent)?;
            if draft.edit_of.is_none()
                && draft.retract.is_none()
                && self.channel_view(channel)?.draft == *text
            {
                self.channel_draft(channel, "")?;
            }
            Ok(())
        })?;
        Ok(intent)
    }

    /// The account-local queue, bounded and readable only while unlocked.
    ///
    /// # Errors
    /// Refuses a locked workspace or a corrupt record.
    pub fn message_intents(&self, channel: &str) -> Result<Vec<Intent>> {
        let prefix = format!("{PREFIX}{channel}:");
        let mut intents: Vec<Intent> =
            self.workspace
                .private_after(self.keys()?, &prefix, &prefix, LIMIT)?;
        intents.sort_by(|a, b| a.order().cmp(&b.order()));
        Ok(intents)
    }

    /// Adopt ordinary owner messages left by the desktop before stamped composers.
    /// The original submission journal remains authoritative until settlement.
    pub fn adopt_channel_outbox(&self, channel: &str, now: u64) -> Result<()> {
        let keys = self.keys()?;
        let prefix = format!("channel-job:{channel}:queued:");
        let mut remaining = LIMIT.saturating_sub(self.message_intents(channel)?.len());
        for name in self.workspace.store.sealed_keys(&prefix)? {
            if remaining == 0 {
                break;
            }
            let id = &name[prefix.len()..];
            let key = format!("{PREFIX}{channel}:{id}");
            if self.workspace.store.sealed(&key)?.is_some() {
                continue;
            }
            let Some(row) = self.workspace.private::<channel::Queued>(keys, &name)? else {
                continue;
            };
            if row.draft.agent.is_some()
                || row.draft.packet.is_some()
                || row.created_at.saturating_add(RECOVER_MS) <= now
            {
                continue;
            }
            let attachment = if let Some(file) = row.file {
                let Some((file_id, version)) =
                    file["source"].as_str().and_then(|s| s.split_once('@'))
                else {
                    continue;
                };
                if crate::upload::hex_id(file_id).is_err()
                    || crate::upload::hex_id(version).is_err()
                {
                    continue;
                }
                Some(Attachment {
                    file: file_id.into(),
                    version: version.into(),
                    name: file["name"].as_str().unwrap_or_default().into(),
                })
            } else {
                None
            };
            let intent = Intent {
                channel: channel.into(),
                id: id.into(),
                text: row.draft.text,
                reply_to: row.draft.reply_to,
                edit_of: row.draft.edit_of,
                retract: row.draft.retract,
                attachment,
                created_at: row.created_at,
                batch: None,
                attempted: true,
                error: None,
                attempts: 0,
                retry_at: 0,
            };
            self.workspace.put_private(keys, &key, &intent)?;
            remaining -= 1;
        }
        Ok(())
    }

    /// One page of channels whose first unsettled message may go now, oldest
    /// first, and when the others may. A refusal stays for the person.
    // Never split a channel across two delivery rounds. A channel can hold at most LIMIT
    // entries. Even a page containing only refusals advances the unfiltered cursor.
    fn recovery_page(&self, now: u64, after: &str) -> Result<RecoveryPage> {
        let (rows, mut next) =
            self.workspace
                .readable_after::<Intent>(self.keys()?, PREFIX, after, LIMIT)?;
        let mut channels = BTreeMap::<String, Vec<Intent>>::new();
        for (_, row) in rows {
            channels.entry(row.channel.clone()).or_default().push(row);
        }
        if channels.len() > 1
            && let Some(last) = &next
            && let Some((channel, _)) = last[PREFIX.len()..].split_once(':')
        {
            // The rest of this channel comes with the next page.
            channels.remove(channel);
            next = Some(format!("{PREFIX}{channel}:"));
        }
        let mut page = RecoveryPage {
            next,
            ..Default::default()
        };
        for (channel, mut rows) in channels {
            rows.retain(|i| i.recoverable(now));
            rows.sort_by(|a, b| a.order().cmp(&b.order()));
            // Each message has its own deadline. Nothing overtakes a waiting one.
            if let Some(index) = rows.iter().position(|row| row.retry_at > now) {
                page.due = sooner(page.due, Some(rows[index].retry_at));
                rows.truncate(index);
            }
            if !rows.is_empty() {
                page.ready
                    .push((channel, rows.into_iter().map(|row| row.id).collect()));
            }
        }
        Ok(page)
    }

    /// Messages an attempt left behind, and whether only the person can go on.
    pub(crate) fn unsent_messages(&self, now: u64) -> Result<Vec<(Intent, bool)>> {
        let rows = self.workspace.readable::<Intent>(self.keys()?, PREFIX)?;
        Ok(rows
            .into_iter()
            .filter_map(|(_, intent)| {
                let retry = Retry::of_code(intent.error.as_deref()?);
                let old = intent.created_at.saturating_add(RECOVER_MS) <= now;
                Some((intent, old || !retry.automatic()))
            })
            .collect())
    }

    #[cfg(test)]
    pub(crate) fn save_message_intent(&self, intent: &Intent) -> Result<()> {
        self.workspace
            .put_private(self.keys()?, &intent.key(), intent)
    }

    /// See [`crate::sync::retry_early`].
    pub(crate) fn retry_messages_early(&self, cause: RetryCause) -> Result<()> {
        let keys = self.keys()?;
        for (name, mut intent) in self.workspace.readable::<Intent>(keys, PREFIX)? {
            if intent.retry_at > 0
                && intent
                    .error
                    .as_deref()
                    .is_some_and(|code| Retry::of_code(code).early(cause))
            {
                intent.retry_at = 0;
                self.workspace.put_private(keys, &name, &intent)?;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct RecoveryPage {
    ready: Vec<(String, Vec<String>)>,
    due: Option<u64>,
    next: Option<String>,
}

/// Visit bounded runs in per-channel order. Each host takes its ordinary delivery
/// lock before processing a channel, stopping that run at the first unconfirmed ID.
pub async fn recover_channels<H: Hold, F, Fut>(h: &H, send: F) -> Result<Recovery>
where
    F: Fn(String, Vec<String>) -> Fut + Send + Sync,
    Fut: Future<Output = ()> + Send,
{
    use futures_util::{StreamExt, stream};
    let now = crate::now_ms();
    let mut report = Recovery::default();
    let mut cursor = Some(PREFIX.to_owned());
    while let Some(after) = cursor {
        let page = h.with(|c| c.recovery_page(now, &after)).await?;
        cursor = page.next;
        report.work |= !page.ready.is_empty();
        stream::iter(page.ready)
            .for_each_concurrent(4, |(id, items)| send(id, items))
            .await;
        tokio::task::yield_now().await;
    }
    // Look again: this pass has just set the next attempts. Whatever it left
    // untouched, such as after a lock, waits like a first failure.
    let mut cursor = Some(PREFIX.to_owned());
    while let Some(after) = cursor {
        let now = crate::now_ms();
        let page = h.with(|c| c.recovery_page(now, &after)).await?;
        cursor = page.next;
        report.due = sooner(report.due, page.due);
        if !page.ready.is_empty() {
            let soon = now.saturating_add(Retry::Transient.delay(1));
            report.due = sooner(report.due, Some(soon));
        }
    }
    Ok(report)
}

impl Intent {
    fn recoverable(&self, now: u64) -> bool {
        self.created_at.saturating_add(RECOVER_MS) > now
            && self
                .error
                .as_deref()
                .is_none_or(|code| Retry::of_code(code).automatic())
    }

    fn order(&self) -> (u64, &str, u32) {
        let (batch, position) = self
            .batch
            .as_ref()
            .map_or((self.id.as_str(), 0), |(id, position)| {
                (id.as_str(), *position)
            });
        (self.created_at, batch, position)
    }

    fn key(&self) -> String {
        format!("{PREFIX}{}:{}", self.channel, self.id)
    }
}

/// Submit the original intent, never replacing an unknown send with a new ID.
///
/// # Errors
/// Preserves the intent and stable failure on an unconfirmed result.
pub async fn send<H: Hold>(h: &H, channel: &str, id: &str) -> Result<serde_json::Value> {
    if let Some(sent) = submit(h, channel, id, false).await? {
        return Ok(sent);
    }
    // Recovery may have settled it first. A discarded or unknown ID alone
    // is not proof of a successful send.
    h.with(|c| {
        let prefix = format!("{}{channel}:", channel::INBOX);
        let me = c.me()?;
        let sent = c
            .workspace
            .private_before::<channel::Message>(
                c.keys()?,
                &prefix,
                &format!("{prefix}{:020}", u64::MAX),
                LIMIT,
            )?
            .into_iter()
            .find(|message| message.message_id == id && message.account == me)
            .ok_or(Error::NotFound)?;
        let seq = sent
            .edit_of
            .or(sent.retract)
            .map_or(sent.seq, |target| target.seq);
        let message = c
            .channel_message_public(channel, seq)?
            .ok_or(Error::NotFound)?;
        Ok(serde_json::json!({"message_id": id, "message": message}))
    })
    .await
}

/// Skip an ID that left the local queue before the channel turn. A missing
/// attachment or a relay NotFound still stops delivery of later intents.
pub async fn send_pending<H: Hold>(
    h: &H,
    channel: &str,
    id: &str,
) -> Result<Option<serde_json::Value>> {
    submit(h, channel, id, true).await
}

async fn submit<H: Hold>(
    h: &H,
    channel: &str,
    id: &str,
    automatic: bool,
) -> Result<Option<serde_json::Value>> {
    ensure_valid(
        crate::channel_log::is_hash(channel) && crate::channel_log::is_hash(id),
        "message",
    )?;
    let Some(mut intent) = h
        .with(|c| {
            let name = format!("{PREFIX}{channel}:{id}");
            let Some(mut intent) = c.workspace.private::<Intent>(c.keys()?, &name)? else {
                return Ok(None);
            };
            // A foreground attempt may have finished while recovery waited for this channel.
            if automatic {
                let now = crate::now_ms();
                ensure(
                    intent.recoverable(now) && intent.retry_at <= now,
                    Error::Pending,
                )?;
            }
            intent.attempted = true;
            c.workspace.put_private(c.keys()?, &name, &intent)?;
            Ok(Some(intent))
        })
        .await?
    else {
        return Ok(None);
    };
    let draft = channel::Draft {
        text: intent.text.clone(),
        reply_to: intent.reply_to.clone(),
        edit_of: intent.edit_of.clone(),
        retract: intent.retract.clone(),
        ..Default::default()
    };
    let result = match &intent.attachment {
        Some(file) => {
            channel::send_file(
                h,
                channel,
                &file.file,
                Some(&file.version),
                &draft,
                Some(id),
            )
            .await
        }
        None => channel::send(h, channel, &draft, Some(id)).await,
    };
    match &result {
        Ok(_) => {
            h.with(|c| {
                c.keys()?;
                c.workspace.delete_private(&intent.key())
            })
            .await?
        }
        Err(error) => {
            intent.error = Some(crate::error_code(error));
            intent.attempts = intent.attempts.saturating_add(1);
            intent.retry_at =
                crate::now_ms().saturating_add(Retry::of(error).delay(intent.attempts));
            // If the session ended, keep the already sealed pending intent.
            let _ = h
                .with(|c| {
                    if c.workspace
                        .private::<Intent>(c.keys()?, &intent.key())?
                        .is_some()
                    {
                        c.workspace.put_private(c.keys()?, &intent.key(), &intent)?;
                    }
                    Ok(())
                })
                .await;
        }
    }
    result.map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drafts::DraftSave;
    use crate::testing::{MemoryStorage, TempDir, joined_channel, unlocked};
    use std::sync::Arc;

    #[test]
    fn a_lost_queue_reply_cannot_revive_the_sent_draft_or_mint_another_intent() {
        let dir = TempDir::new();
        let mut client = unlocked(&dir.0, false, None);
        let channel = "a1".repeat(32);
        joined_channel(&mut client, &channel);
        let stamp = DraftStamp {
            writer: "ab".repeat(16),
            revision: 1,
        };
        client
            .save_stamped_draft(&channel, "last keystroke", &stamp)
            .unwrap();
        let id = client
            .queue_stamped_message(&channel, "last keystroke", &stamp, None, None)
            .unwrap();
        // The queue committed but its UI reply was lost before an explicit lock flush.
        client
            .save_stamped_message_drafts(&[(&channel, "last keystroke", Some(&stamp))])
            .unwrap();
        assert!(client.channel_view(&channel).unwrap().draft.is_empty());
        assert_eq!(
            client
                .queue_stamped_message(&channel, "last keystroke", &stamp, None, None)
                .unwrap(),
            id
        );
        assert_eq!(client.message_intents(&channel).unwrap().len(), 1);
        client.forget_message_intent(&channel, &id).unwrap();
        assert_eq!(
            client
                .queue_stamped_message(&channel, "last keystroke", &stamp, None, None)
                .unwrap(),
            id
        );
        assert!(client.message_intents(&channel).unwrap().is_empty());
    }

    #[test]
    fn an_old_save_cannot_replace_new_typing_and_equal_text_can_be_a_new_intent() {
        let dir = TempDir::new();
        let mut client = unlocked(&dir.0, false, None);
        let channel = "a1".repeat(32);
        joined_channel(&mut client, &channel);
        let first = DraftStamp {
            writer: "ab".repeat(16),
            revision: 1,
        };
        let id = client
            .queue_stamped_message(&channel, "repeat", &first, None, None)
            .unwrap();
        let next = DraftStamp {
            revision: 2,
            ..first.clone()
        };
        assert_eq!(
            client.save_stamped_draft(&channel, "repeat", &next),
            Ok(DraftSave::Saved)
        );
        assert_eq!(
            client.save_stamped_draft(&channel, "repeat", &first),
            Ok(DraftSave::Consumed)
        );
        assert_eq!(client.channel_view(&channel).unwrap().draft, "repeat");
        assert_eq!(
            client.queue_stamped_message(&channel, "repeat", &first, None, None),
            Ok(id.clone())
        );
        assert_ne!(
            client
                .queue_stamped_message(&channel, "repeat", &next, None, None)
                .unwrap(),
            id
        );
        assert_eq!(client.message_intents(&channel).unwrap().len(), 2);
    }

    #[test]
    fn stamped_draft_replay_cannot_change_text_and_a_new_writer_can_resume() {
        let dir = TempDir::new();
        let mut client = unlocked(&dir.0, false, None);
        let channel = "a1".repeat(32);
        joined_channel(&mut client, &channel);
        let stamp = DraftStamp {
            writer: "ab".repeat(16),
            revision: 20,
        };
        client.save_stamped_draft(&channel, "kept", &stamp).unwrap();
        assert_eq!(
            client.save_stamped_draft(&channel, "changed", &stamp),
            Err(Error::IdempotencyConflict)
        );
        assert_eq!(client.channel_view(&channel).unwrap().draft, "kept");
        let restarted = DraftStamp {
            writer: "cd".repeat(16),
            revision: 1,
        };
        client
            .save_stamped_draft(&channel, "after restart", &restarted)
            .unwrap();
        assert_eq!(
            client.channel_view(&channel).unwrap().draft,
            "after restart"
        );
    }

    #[tokio::test]
    async fn queued_text_is_sealed_survives_restart_and_retains_its_id_after_failure() {
        let dir = TempDir::new();
        let storage = Arc::new(MemoryStorage::default());
        let mut client = unlocked(&dir.0, false, Some(storage.clone()));
        let channel = "a1".repeat(32);
        joined_channel(&mut client, &channel);
        client.enable_fast_unlock().unwrap();
        client
            .channel_draft(&channel, "private queued text")
            .unwrap();
        let intent = client
            .queue_message(&channel, "private queued text")
            .unwrap();
        assert!(client.channel_view(&channel).unwrap().draft.is_empty());
        assert!(send(&client.hold(), &channel, &intent.id).await.is_err());
        drop(client);
        let mut client =
            Client::open(crate::testing::config(false), &dir.0, Some(storage)).unwrap();
        client.unlock_fast().await.unwrap();
        let pending = client.message_intents(&channel).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, intent.id);
        assert_eq!(pending[0].text, "private queued text");
        assert!(pending[0].attempted);
        client.lock();
        assert_eq!(client.message_intents(&channel), Err(Error::Locked));
    }

    #[test]
    fn desktop_adoption_and_discard_keep_a_single_identity() {
        let dir = TempDir::new();
        let mut c = unlocked(&dir.0, false, None);
        let channel = "a1".repeat(32);
        let id = "12".repeat(32);
        joined_channel(&mut c, &channel);
        c.channel_queue(
            &channel,
            &id,
            &channel::Draft {
                text: "hello".into(),
                ..Default::default()
            },
            None,
            None,
        )
        .unwrap();
        let now = crate::now_ms();
        for _ in 0..2 {
            c.adopt_channel_outbox(&channel, now).unwrap();
        }
        assert_eq!(c.channel_outbox(&channel).unwrap().len(), 1);
        let ready = c.recovery_page(now, PREFIX).unwrap().ready;
        assert_eq!(ready, [(channel.clone(), vec![id.clone()])]);
        c.channel_discard(&channel, &id).unwrap();
        c.adopt_channel_outbox(&channel, now).unwrap();
        assert!(c.recovery_page(now, PREFIX).unwrap().ready.is_empty());
    }

    #[test]
    fn recovery_scans_past_a_full_channel_without_eligible_intents() {
        let dir = TempDir::new();
        let mut client = unlocked(&dir.0, false, None);
        let (first, second) = ("a1".repeat(32), "b2".repeat(32));
        joined_channel(&mut client, &first);
        joined_channel(&mut client, &second);
        let now = crate::now_ms();
        let mut refused = client.queue_message(&first, "refused").unwrap();
        refused.error = Some("DEVICE_NOT_APPROVED".into());
        for n in 0..LIMIT {
            if n != 0 {
                refused.id = format!("{n:064x}");
            }
            client
                .workspace
                .put_private(client.keys().unwrap(), &refused.key(), &refused)
                .unwrap();
        }
        let pending = client.queue_message(&second, "pending").unwrap();
        let page = client.recovery_page(now, PREFIX).unwrap();
        assert!(page.ready.is_empty());
        let page = client.recovery_page(now, &page.next.unwrap()).unwrap();
        assert_eq!(page.ready, [(second, vec![pending.id])]);
        assert_eq!(client.message_intents(&first).unwrap().len(), LIMIT);
    }

    #[tokio::test]
    async fn a_recovery_scan_cannot_bypass_a_newer_failure() {
        let dir = TempDir::new();
        let mut c = unlocked(&dir.0, false, None);
        let channel = "ab".repeat(32);
        joined_channel(&mut c, &channel);
        let mut row = c.queue_message(&channel, "first").unwrap();
        assert!(
            !c.recovery_page(row.created_at, PREFIX)
                .unwrap()
                .ready
                .is_empty()
        );
        row.retry_at = crate::now_ms() + 60_000;
        row.error = Some("SYNC_BUSY".into());
        c.save_message_intent(&row).unwrap();
        assert_eq!(
            send_pending(&c.hold(), &channel, &row.id).await,
            Err(Error::Pending)
        );
        assert_eq!(c.message_intents(&channel).unwrap(), [row]);
    }

    #[tokio::test]
    async fn a_deleted_local_intent_does_not_stop_recovery_or_reappear() {
        let dir = TempDir::new();
        let mut c = unlocked(&dir.0, false, None);
        let channel = "ab".repeat(32);
        joined_channel(&mut c, &channel);
        let id = c.queue_message(&channel, "first").unwrap().id;
        c.queue_message(&channel, "next").unwrap();
        c.forget_message_intent(&channel, &id).unwrap();
        assert_eq!(send_pending(&c.hold(), &channel, &id).await.unwrap(), None);
        assert_eq!(send(&c.hold(), &channel, &id).await, Err(Error::NotFound));
        let message = channel::Message {
            seq: 1,
            account: c.me().unwrap(),
            message_id: id.clone(),
            ..Default::default()
        };
        c.workspace
            .put_private(
                c.keys().unwrap(),
                &format!("{}{channel}:{:020}", channel::INBOX, message.seq),
                &message,
            )
            .unwrap();
        let settled = send(&c.hold(), &channel, &id).await.unwrap();
        assert_eq!(settled["message"]["message_id"], id);
        assert_eq!(c.message_intents(&channel).unwrap().len(), 1);
    }

    #[test]
    fn a_recovery_page_defers_the_entire_last_channel() {
        let dir = TempDir::new();
        let mut c = unlocked(&dir.0, false, None);
        let (first, last) = ("a1".repeat(32), "b2".repeat(32));
        joined_channel(&mut c, &first);
        joined_channel(&mut c, &last);
        let mut row = c.queue_message(&first, "text").unwrap();
        let now = row.created_at;
        for n in 1..LIMIT - 1 {
            row.id = format!("{n:064x}");
            c.workspace
                .put_private(c.keys().unwrap(), &row.key(), &row)
                .unwrap();
        }
        for _ in 0..3 {
            c.queue_message(&last, "more").unwrap();
        }
        let page = c.recovery_page(now, PREFIX).unwrap();
        assert_eq!(page.ready.len(), 1);
        assert_eq!(
            (&page.ready[0].0, page.ready[0].1.len()),
            (&first, LIMIT - 1)
        );
        let page = c.recovery_page(now, &page.next.unwrap()).unwrap();
        assert!(page.next.is_none());
        assert_eq!((&page.ready[0].0, page.ready[0].1.len()), (&last, 3));
    }

    #[test]
    fn recovery_stops_at_the_first_waiting_message_even_mid_channel() {
        let dir = TempDir::new();
        let mut c = unlocked(&dir.0, false, None);
        let channel = "a1".repeat(32);
        joined_channel(&mut c, &channel);
        let first = c.queue_message(&channel, "first").unwrap();
        let mut limited = c.queue_message(&channel, "limited").unwrap();
        let mut last = c.queue_message(&channel, "last").unwrap();
        let now = first.created_at;
        limited.created_at = now + 1;
        limited.error = Some("SYNC_BUSY".into());
        limited.retry_at = now + 60_000;
        last.created_at = now + 2;
        c.save_message_intent(&limited).unwrap();
        c.save_message_intent(&last).unwrap();

        let page = c.recovery_page(now + 3, PREFIX).unwrap();
        assert_eq!(page.ready, [(channel.clone(), vec![first.id.clone()])]);
        c.forget_message_intent(&channel, &first.id).unwrap();
        assert_eq!(
            c.recovery_page(now + 3, PREFIX).unwrap().due,
            Some(limited.retry_at)
        );
        assert_eq!(
            c.recovery_page(limited.retry_at, PREFIX).unwrap().ready,
            [(channel, vec![limited.id, last.id])]
        );
    }

    #[test]
    fn only_recent_sends_without_a_verdict_are_recovered_and_oldest_first() {
        let dir = TempDir::new();
        let mut client = unlocked(&dir.0, false, None);
        let (first, second) = ("a1".repeat(32), "b2".repeat(32));
        joined_channel(&mut client, &first);
        joined_channel(&mut client, &second);
        let stored = |channel: &str, created_at: u64, error: Option<&str>| {
            let mut intent = client.queue_message(channel, "text").unwrap();
            intent.created_at = created_at;
            intent.error = error.map(str::to_string);
            let keys = client.keys().unwrap();
            client
                .workspace
                .put_private(keys, &intent.key(), &intent)
                .unwrap();
            intent.id
        };
        let now = RECOVER_MS * 2;
        let later = stored(&first, now - 1, Some("NETWORK_UNAVAILABLE"));
        let earlier = stored(&second, now - 2, None);
        let interrupted = stored(&first, now - 3, Some("CANCELLED"));
        stored(&first, now - 4, Some("DEVICE_NOT_APPROVED"));
        stored(&first, now - RECOVER_MS, None);
        let ready = client.recovery_page(now, PREFIX).unwrap().ready;
        assert_eq!(
            ready,
            [
                (first.clone(), vec![interrupted.clone(), later]),
                (second.clone(), vec![earlier]),
            ]
        );
        // A rate limited message is not a refusal. It and what follows it wait
        // for its own time, and the other channel goes on.
        let mut limited = client.message_intents(&first).unwrap();
        let limited = limited.iter_mut().find(|i| i.id == interrupted).unwrap();
        limited.error = Some("SYNC_BUSY".into());
        limited.retry_at = now + 60_000;
        client
            .workspace
            .put_private(client.keys().unwrap(), &limited.key(), limited)
            .unwrap();
        let page = client.recovery_page(now, PREFIX).unwrap();
        assert_eq!(page.ready.len(), 1);
        assert_eq!(page.ready[0].0, second);
        assert_eq!(page.due, Some(now + 60_000));
        client.retry_messages_early(RetryCause::Network).unwrap();
        assert_eq!(client.recovery_page(now, PREFIX).unwrap().due, page.due);
    }
}
