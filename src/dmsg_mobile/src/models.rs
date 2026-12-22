use dmsg_client::{Status, vault::VaultEntry};

#[derive(Clone, uniffi::Record)]
pub struct SessionSnapshot {
    pub generation: u64,
    pub sequence: u64,
    pub state: String,
    pub account: Option<String>,
    pub device_id: Option<String>,
    pub pending_sync: u64,
    pub conflicts: u64,
    pub approvals_waiting: u64,
    pub fast_unlock: bool,
    /// Online authorization expires independently of the local unlocked session.
    pub login_expires_at_ms: Option<u64>,
    pub login_renewable: bool,
    pub passkey_available: bool,
    pub setup_pending: bool,
    pub last_sync_at_ms: Option<u64>,
    pub sync_error: Option<String>,
    #[uniffi(default = "cloud")]
    pub account_kind: String,
    #[uniffi(default = "unavailable")]
    pub local_unlock_method: String,
    #[uniffi(default = None)]
    pub principal: Option<String>,
}

impl SessionSnapshot {
    pub fn from_status(value: Status, generation: u64, sequence: u64) -> Self {
        Self {
            generation,
            sequence,
            state: value.state.into(),
            account_kind: value.account_kind.into(),
            local_unlock_method: value.local_unlock_method.into(),
            account: value.account,
            principal: value.principal,
            device_id: value.device_id,
            pending_sync: value.pending_sync,
            conflicts: value.conflicts,
            approvals_waiting: value.approvals_waiting,
            fast_unlock: value.fast_unlock,
            login_expires_at_ms: value.login_expires_at,
            login_renewable: value.login_renewable,
            passkey_available: value.passkey_available,
            setup_pending: value.setup_pending,
            last_sync_at_ms: value.last_sync.as_ref().and_then(|s| s.succeeded_at()),
            sync_error: value.last_sync.and_then(|s| s.error.or(s.upload_error)),
        }
    }
}

#[derive(uniffi::Record)]
pub struct LoginStart {
    pub url: String,
    pub deadline_ms: u64,
}

#[derive(Clone, Copy, uniffi::Enum)]
pub enum PasskeyOperation {
    Login,
    Register,
    Bind,
    /// Authenticate a saved credential to bind it to the current account.
    BindExisting,
    LogoutAll,
    /// Clear the selected credential's full sessions without logging out this workspace.
    ResetSessions,
}

#[derive(uniffi::Record)]
pub struct PasskeyStart {
    pub state: Vec<u8>,
    pub challenge: Vec<u8>,
    pub user_id: Vec<u8>,
    pub credential_id: Option<Vec<u8>>,
    pub operation: PasskeyOperation,
    pub deadline_ms: u64,
}

#[derive(uniffi::Record)]
pub struct NativePasskeyResponse {
    pub credential_id: Vec<u8>,
    pub client_data_json: Vec<u8>,
    pub authenticator_data: Vec<u8>,
    pub signature: Vec<u8>,
}

#[derive(Clone, uniffi::Record)]
pub struct VaultField {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub section: String,
    pub value: String,
    pub concealed: bool,
}

#[derive(Clone, uniffi::Record)]
pub struct VaultItem {
    pub id: String,
    pub revision: String,
    pub kind: String,
    pub title: String,
    pub subtitle: String,
    pub notes: String,
    pub favorite: bool,
    pub tags: Vec<String>,
    pub synced: bool,
    pub conflict: bool,
    pub reserved: bool,
    pub files: Vec<String>,
    pub fields: Vec<VaultField>,
    pub deleted: bool,
    pub created_at: u64,
    pub updated_at: u64,
    #[uniffi(default = "")]
    pub save_state: String,
}

impl VaultItem {
    pub fn summary(entry: VaultEntry) -> Self {
        let mut item = Self::from(entry);
        item.subtitle = item.subtitle.chars().take(160).collect();
        item.fields.clear();
        item.notes.clear();
        item
    }
}

impl From<VaultEntry> for VaultItem {
    fn from(entry: VaultEntry) -> Self {
        let reserved = entry.item.reserved();
        let entry = entry.masked(false);
        let subtitle = dmsg_client::vault::reading::subtitle(&entry.item);
        Self {
            id: entry.id,
            revision: entry.revision,
            kind: entry.item.kind,
            title: entry.item.title,
            subtitle,
            notes: entry.item.notes,
            favorite: entry.item.favorite,
            tags: entry.item.tags,
            synced: entry.synced,
            save_state: entry.save_state,
            conflict: entry.conflict,
            reserved,
            deleted: entry.deleted,
            created_at: entry.item.created_at,
            updated_at: entry.item.updated_at,
            files: entry.item.files,
            fields: entry
                .item
                .fields
                .into_iter()
                .map(|f| {
                    let concealed = f.hidden();
                    VaultField {
                        id: f.id,
                        kind: f.kind,
                        label: f.label,
                        section: f.section,
                        value: f.value,
                        concealed,
                    }
                })
                .collect(),
        }
    }
}

#[derive(uniffi::Record)]
pub struct VaultPage {
    pub generation: u64,
    pub items: Vec<VaultItem>,
    pub has_more: bool,
}

#[derive(uniffi::Record)]
pub struct VaultDetail {
    pub generation: u64,
    pub item: VaultItem,
}

#[cfg(test)]
mod vault_display_tests {
    use super::*;
    use dmsg_client::{
        testing::{TempDir, unlocked},
        vault::{Changes, FieldChange},
    };

    #[test]
    fn native_details_preserve_tombstones_and_timestamps_without_revealing_values() {
        let directory = TempDir::new();
        let mut client = unlocked(&directory.0, false, None);
        let entry = client
            .vault_create(
                "login",
                &Changes {
                    title: Some("Example".into()),
                    fields: Some(vec![FieldChange {
                        id: Some("password".into()),
                        value: Some("private value".into()),
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
            )
            .unwrap();
        let created = entry.item.created_at;
        let detail = VaultItem::from(entry.clone());
        assert!(!detail.deleted);
        assert_eq!(detail.created_at, created);
        assert!(detail.fields.iter().all(|f| f.value != "private value"));
        let deleted = VaultItem::from(client.vault_delete(&entry.id).unwrap());
        assert!(deleted.deleted);
        assert_eq!(deleted.created_at, created);
        let restored = VaultItem::from(client.vault_restore(&entry.id).unwrap());
        assert!(!restored.deleted);
        assert_ne!(restored.revision, deleted.revision);
    }
}

#[derive(uniffi::Record)]
pub struct FieldEdit {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub section: String,
    pub value: Option<String>,
}

#[derive(uniffi::Record)]
pub struct VaultEdit {
    pub title: String,
    pub kind: String,
    pub notes: String,
    pub favorite: bool,
    pub tags: Vec<String>,
    pub fields: Vec<FieldEdit>,
    pub files: Option<Vec<String>>,
}

/// Core-produced display JSON for evolving, nested protocol objects (approval
/// payloads, file versions and security state). No arbitrary RPC dispatcher.
#[derive(uniffi::Record)]
pub struct ObjectSnapshot {
    pub generation: u64,
    pub json: String,
}

#[derive(uniffi::Record)]
pub struct SecretValue {
    pub generation: u64,
    pub value: String,
    pub remaining_ms: Option<u64>,
    pub period_ms: Option<u64>,
}

#[derive(uniffi::Record)]
pub struct ChannelItem {
    pub id: String,
    pub name: String,
    pub unread: u64,
    pub draft: String,
    pub preview: String,
    pub last_at: u64,
    pub muted: bool,
    pub status: String,
    pub can_publish: bool,
    pub can_invite: bool,
    pub pending_sends: u64,
    pub read_through: u64,
    /// The relay holds messages this device has yet to read.
    pub news: bool,
}

#[derive(uniffi::Record)]
pub struct ChannelPage {
    pub generation: u64,
    pub items: Vec<ChannelItem>,
}

#[derive(uniffi::Record)]
pub struct MessageItem {
    pub id: String,
    pub sequence: u64,
    pub account: String,
    pub text: String,
    pub created_at_ms: u64,
    pub attachment_name: Option<String>,
    pub attachment_mime: Option<String>,
    pub attachment_size: Option<u64>,
    pub unreadable: bool,
    pub digest: String,
    pub reply_sequence: Option<u64>,
    pub edited: bool,
    pub retracted: bool,
    pub attachment_deleted: bool,
    pub hidden: bool,
}

#[derive(uniffi::Record)]
pub struct MessagePage {
    pub generation: u64,
    pub items: Vec<MessageItem>,
    pub has_more: bool,
    pub next_before: Option<u64>,
}

#[derive(uniffi::Record)]
pub struct MessageWindowPage {
    pub generation: u64,
    pub items: Vec<MessageItem>,
    pub anchor: u64,
    pub has_before: bool,
    pub has_after: bool,
    pub next_before: Option<u64>,
    pub next_after: Option<u64>,
}

#[derive(uniffi::Record)]
pub struct SentMessage {
    pub generation: u64,
    pub message: MessageItem,
}

#[derive(uniffi::Record)]
pub struct OutgoingMessage {
    pub id: String,
    pub text: String,
    pub attachment_name: Option<String>,
    pub attempted: bool,
    pub error: Option<String>,
}

impl From<dmsg_client::outbox::Intent> for OutgoingMessage {
    fn from(intent: dmsg_client::outbox::Intent) -> Self {
        Self {
            id: intent.id,
            text: intent.text,
            attachment_name: intent.attachment.map(|f| f.name),
            attempted: intent.attempted,
            error: intent.error,
        }
    }
}

/// What a pass over this device's own mail or messages did, and when the next
/// one is due, in Unix milliseconds.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct DeliveryPass {
    pub changed: bool,
    pub due: Option<u64>,
}

/// What became of a draft save, the same for mail, vault and channel editors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum DraftState {
    /// This revision is on disk.
    Saved,
    /// A newer revision is already on disk.
    Stale,
    /// The draft was sent, saved or discarded; a late save does not revive it.
    Consumed,
}

impl From<dmsg_client::drafts::DraftSave> for DraftState {
    fn from(save: dmsg_client::drafts::DraftSave) -> Self {
        use dmsg_client::drafts::DraftSave;
        match save {
            DraftSave::Saved => Self::Saved,
            DraftSave::Stale => Self::Stale,
            DraftSave::Consumed => Self::Consumed,
        }
    }
}

#[derive(uniffi::Record)]
pub struct OutboxPage {
    pub generation: u64,
    pub items: Vec<OutgoingMessage>,
}

impl From<dmsg_client::channel::Message> for MessageItem {
    fn from(m: dmsg_client::channel::Message) -> Self {
        Self {
            id: m.message_id,
            sequence: m.seq,
            account: m.account,
            text: m.text,
            created_at_ms: m.created_at,
            attachment_name: m.file.as_ref().map(|f| f.name.clone()),
            attachment_mime: m.file.as_ref().map(|f| f.mime.clone()),
            attachment_size: m.file.as_ref().map(|f| f.size),
            unreadable: m.unreadable,
            digest: m.digest,
            reply_sequence: m.reply_to.map(|r| r.seq),
            edited: m.edited_at.is_some(),
            retracted: m.retracted,
            attachment_deleted: m.file_deleted,
            hidden: m.hidden,
        }
    }
}

#[derive(uniffi::Record, serde::Serialize, serde::Deserialize)]
pub struct MessageDraft {
    pub channel: String,
    pub text: String,
    pub stamp: Option<MessageDraftStamp>,
    pub attachments: Vec<ComposerAttachment>,
    pub reply_sequence: Option<u64>,
    pub reply_digest: Option<String>,
}

#[derive(Clone, uniffi::Record, serde::Serialize, serde::Deserialize)]
pub struct ComposerAttachment {
    pub file: String,
    pub version: String,
    pub name: String,
}

impl MessageDraft {
    pub(super) fn content(&self) -> dmsg_types::Result<dmsg_client::outbox::ComposerDraft> {
        let reply_to = match (self.reply_sequence, &self.reply_digest) {
            (None, None) => None,
            (Some(seq), Some(digest)) => Some(dmsg_client::channel::MessageRef {
                seq,
                digest: digest.clone(),
            }),
            _ => return Err(dmsg_types::invalid("reply")),
        };
        Ok(dmsg_client::outbox::ComposerDraft {
            text: self.text.clone(),
            attachments: self
                .attachments
                .iter()
                .map(|f| dmsg_client::outbox::Attachment {
                    file: f.file.clone(),
                    version: f.version.clone(),
                    name: f.name.clone(),
                })
                .collect(),
            reply_to,
        })
    }
}

/// Authored revision used to fence late autosaves and a lost queue reply.
#[derive(Clone, uniffi::Record, serde::Serialize, serde::Deserialize)]
pub struct MessageDraftStamp {
    pub writer: String,
    pub revision: u64,
}

impl From<MessageDraftStamp> for dmsg_client::outbox::DraftStamp {
    fn from(value: MessageDraftStamp) -> Self {
        Self {
            writer: value.writer,
            revision: value.revision,
        }
    }
}

#[derive(Clone, uniffi::Record)]
pub struct StagingDeployment {
    pub relay: String,
    pub handle: String,
    pub auth: Option<String>,
    pub user_homes: Vec<String>,
    pub wallet_hub: Option<String>,
    pub connect_url: String,
}

/// Verified in-memory fullscreen preview payload returned to native mobile UIs
/// without writing plaintext temporary files.
#[derive(Clone, uniffi::Record)]
pub struct PreviewPayload {
    pub generation: u64,
    /// `"image"`, `"markdown"`, `"text"`, or `"unsupported"`.
    pub kind: String,
    pub mime: String,
    pub name: String,
    pub size: u64,
    pub sha256: Option<String>,
    /// Verified raw image bytes when rendering an image.
    pub image_bytes: Option<Vec<u8>>,
    /// Serialized `MarkdownDocument` JSON when rendering Markdown.
    pub markdown_json: Option<String>,
    /// Original UTF-8 text when rendering Markdown or plain text.
    pub text: Option<String>,
    /// Original text attachment when its bytes differ from the displayed UTF-8 text.
    pub original_text_bytes: Option<Vec<u8>>,
    /// Metadata fallback reason (`unsupported_type`, `too_large`, `cloud_only`, `decode_failed`, `unavailable`).
    pub fallback_reason: Option<String>,
}

impl PreviewPayload {
    pub fn from_full(generation: u64, preview: dmsg_client::preview::FullPreview) -> Self {
        use dmsg_client::preview::{FallbackReason, PreviewClass, PreviewContent};
        let kind = match preview.meta.kind {
            PreviewClass::Image => "image",
            PreviewClass::Markdown => "markdown",
            PreviewClass::Text => "text",
            PreviewClass::Unsupported => "unsupported",
        }
        .to_string();
        let (image_bytes, markdown_json, text, fallback_reason) = match preview.content {
            PreviewContent::Image(bytes) => (Some(bytes.to_vec()), None, None, None),
            PreviewContent::Markdown { document, raw } => {
                (None, serde_json::to_string(&document).ok(), Some(raw), None)
            }
            PreviewContent::Text { text } => (None, None, Some(text), None),
            PreviewContent::Fallback { reason } => {
                let code = match reason {
                    FallbackReason::UnsupportedType => "unsupported_type",
                    FallbackReason::TooLarge => "too_large",
                    FallbackReason::CloudOnly => "cloud_only",
                    FallbackReason::DecodeFailed => "decode_failed",
                    FallbackReason::Unavailable => "unavailable",
                }
                .to_string();
                (None, None, None, Some(code))
            }
        };
        Self {
            generation,
            kind,
            mime: preview.meta.mime,
            name: preview.meta.name,
            size: preview.meta.size,
            sha256: preview.meta.sha256,
            image_bytes,
            markdown_json,
            text,
            original_text_bytes: preview
                .original_text_bytes
                .map(|mut b| std::mem::take(&mut *b)),
            fallback_reason,
        }
    }
}

#[cfg(test)]
mod preview_tests {
    use super::*;
    use dmsg_client::preview::from_verified_bytes;

    #[test]
    fn text_and_markdown_shares_reproduce_the_verified_bytes() {
        for name in ["note.txt", "note.md"] {
            for bytes in [
                b"Hi".as_slice(),
                b"\xef\xbb\xbfHi",
                b"\xff\xfeH\0i\0",
                b"\xfe\xff\0H\0i",
            ] {
                let preview = from_verified_bytes(
                    String::new(),
                    name.into(),
                    bytes.len() as u64,
                    None,
                    bytes.to_vec().into(),
                );
                let payload = PreviewPayload::from_full(1, preview);
                assert_eq!(payload.text.as_deref(), Some("Hi"));
                assert_eq!(
                    payload
                        .original_text_bytes
                        .as_deref()
                        .unwrap_or(payload.text.as_ref().unwrap().as_bytes()),
                    bytes
                );
            }
        }
    }
}
