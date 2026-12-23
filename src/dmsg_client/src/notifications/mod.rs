//! Content-free two-state notification model shared by desktop and mobile hosts.
//! Business state is the sole source of truth for unread counts and action items;
//! presentation state (`notified`, `stage`, `snoozed_until`) is internal deduplication only.

mod delivery;
pub mod policy;
pub mod preferences;
pub mod remote;
mod runtime;
#[cfg(test)]
mod tests;

use crate::{codec::digest, store::Store};
pub use delivery::{Batch, group_id, next, remote_active, result};
use dmsg_types::{Error, Result, ensure};
pub use runtime::{Badge, GlobalSettings, QuietHours, Runtime};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Policy/wire version. Changing defaults requires new interoperability vectors.
pub const VERSION: u8 = 2;
/// Recent tombstone retention, independent of domain audit retention.
pub const RETENTION_MS: u64 = 30 * 86_400_000;
/// Formal plan contracts enter the action center within 24 hours of expiry.
pub const PLAN_ACTIONABLE_MS: u64 = 86_400_000;

/// Human notification categories; callers cannot supply a free-form urgency.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    /// Certified incidents requiring attention.
    Security,
    /// An action the owner is actually eligible to take.
    Action,
    /// Verified new messages from another author.
    Message,
    /// Verified service deadlines or a blocked user task.
    Service,
}

/// Closed set of navigation destinations, never a URL or an executable command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "id",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Target {
    /// Channel ID.
    Channel(String),
    /// Native PQ email mailbox summary (`None`), or single-message route (`Some`).
    Email(Option<String>),
    /// Legacy private letter order ID (read-only historical route compatibility).
    Inbox(Option<String>),
    /// Local approval request ID.
    Approval(String),
    /// Certified pending recovery digest.
    Recovery(String),
    /// Hosted Agent ID.
    AgentMail(String),
    /// A local task ID.
    Task(String),
    /// Service contract ID.
    Plan(String),
    /// A fixed service issue and its persistent episode ID.
    Service(String),
    /// A verified multisig wallet proposal, always re-read before any action.
    Wallet {
        /// Wallet canister Principal.
        wallet: String,
        /// Canonical decimal proposal ID.
        proposal: String,
    },
    /// A content-free category awaiting reconciliation or representing a merged batch.
    Summary(Category),
}

impl Target {
    /// Category fixed by the trusted domain adapter.
    pub fn category(&self) -> Category {
        match self {
            Self::Recovery(_) => Category::Security,
            Self::Approval(_) | Self::Wallet { .. } => Category::Action,
            Self::Task(_) | Self::Plan(_) | Self::Service(_) => Category::Service,
            Self::Summary(category) => *category,
            _ => Category::Message,
        }
    }

    /// The service never projects these, so this device alone reminds of them:
    /// Agent mail, approvals, wallet proposals, sync tasks and service issues.
    pub fn local_only(&self) -> bool {
        matches!(
            self,
            Self::Approval(_)
                | Self::Wallet { .. }
                | Self::Task(_)
                | Self::AgentMail(_)
                | Self::Service(_)
        )
    }
}

/// Stable, account-bound identity; no display text or observation time enters it.
pub fn item_id(account: &str, target: &Target) -> String {
    hex::encode(*digest("dmsg/notification/item/v1", &(account, target)))
}

/// Unsigned sequence numbers cross JSON as canonical decimal strings.
pub mod decimal {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    /// Encode without losing JavaScript integer precision.
    pub fn serialize<S: Serializer>(value: &u64, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&value.to_string())
    }

    /// Accept only the canonical decimal representation.
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
        let text = String::deserialize(d)?;
        let value = text.parse::<u64>().map_err(D::Error::custom)?;
        if value.to_string() != text {
            return Err(D::Error::custom("noncanonical sequence"));
        }
        Ok(value)
    }
}

/// Minimal two-state projection, intentionally readable while the content root is locked.
/// A field added by a later service is ignored, so it cannot stop the feed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    /// Stable account-bound ID.
    pub id: String,
    /// Originating account, never inferred from the current UI account.
    pub account: String,
    /// Restricted navigation target.
    pub target: Target,
    /// Opaque verified source for action grouping; no origin/name in plaintext.
    pub group: String,
    /// Domain alert watermark (advances only on alert-eligible arrivals/versions).
    #[serde(with = "decimal")]
    pub version: u64,
    /// Monotonic outbox/sync cursor to guard against out-of-order updates at the same version.
    #[serde(default, with = "decimal")]
    pub sync_seq: u64,
    /// Authoritative business unresolved state.
    pub open: bool,
    /// Known ordinary unread count; None means awaiting verification.
    pub unread: Option<u64>,
    /// Last trusted count is retained while newer metadata awaits decryption.
    #[serde(default)]
    pub unverified: bool,
    /// Optional single-item hint (e.g. sole unread email ID); excluded from `item_id`.
    #[serde(default)]
    pub hint_id: Option<String>,
    /// First observation of this incident, in UTC milliseconds.
    pub first_at: u64,
    /// Last domain change in UTC milliseconds.
    pub updated_at: u64,
    /// Business-verified deadline; never guessed from a recovery observation.
    pub deadline: Option<u64>,
    /// Last attempted message alert watermark (internal deduplication only).
    #[serde(with = "decimal")]
    pub notified: u64,
    /// Last attempted reminder phase (0 means none).
    pub stage: u8,
    /// Last presentation attempt, not a delivery or read receipt.
    pub attempted_at: Option<u64>,
    /// Start of the current aggregation window; later messages do not extend it.
    pub pending_since: u64,
    /// User-selected reminder time, bounded by the business deadline.
    pub snoozed_until: Option<u64>,
    /// Resource mute, including hidden/left/archived channels.
    pub muted: bool,
    /// Optional mute expiry. Expiry does not replay old unread messages.
    pub muted_until: Option<u64>,
    /// Initial history, Screener allows, and legacy untyped hints stay quiet.
    pub quiet: bool,
}

/// Strict storage decoder accepting v1 legacy fields during in-place upgrade.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StoredItem {
    id: String,
    account: String,
    target: Target,
    group: String,
    #[serde(with = "decimal")]
    version: u64,
    #[serde(default, with = "decimal")]
    sync_seq: u64,
    open: bool,
    #[serde(default, rename = "actionable")]
    _actionable: Option<bool>,
    unread: Option<u64>,
    #[serde(default)]
    unverified: bool,
    #[serde(default)]
    hint_id: Option<String>,
    first_at: u64,
    updated_at: u64,
    deadline: Option<u64>,
    #[serde(default, with = "decimal", rename = "observed")]
    _observed: u64,
    #[serde(default, with = "decimal", rename = "read_version")]
    _read_version: u64,
    #[serde(with = "decimal")]
    notified: u64,
    stage: u8,
    attempted_at: Option<u64>,
    pending_since: u64,
    snoozed_until: Option<u64>,
    muted: bool,
    muted_until: Option<u64>,
    quiet: bool,
}

impl From<StoredItem> for Item {
    fn from(s: StoredItem) -> Self {
        Self {
            id: s.id,
            account: s.account,
            target: s.target,
            group: s.group,
            version: s.version,
            sync_seq: s.sync_seq,
            open: s.open,
            unread: s.unread,
            unverified: s.unverified,
            hint_id: s.hint_id,
            first_at: s.first_at,
            updated_at: s.updated_at,
            deadline: s.deadline,
            notified: s.notified,
            stage: s.stage,
            attempted_at: s.attempted_at,
            pending_since: s.pending_since,
            snoozed_until: s.snoozed_until,
            muted: s.muted,
            muted_until: s.muted_until,
            quiet: s.quiet,
        }
    }
}

impl Item {
    /// Construct a verified domain projection; merge with `upsert` before display.
    pub fn new(account: String, target: Target, version: u64, now: u64) -> Self {
        let id = item_id(&account, &target);
        Self {
            group: id.clone(),
            id,
            account,
            target,
            version,
            sync_seq: 0,
            open: true,
            unread: Some(0),
            unverified: false,
            hint_id: None,
            first_at: now,
            updated_at: now,
            deadline: None,
            notified: 0,
            stage: 0,
            attempted_at: None,
            pending_since: now,
            snoozed_until: None,
            muted: false,
            muted_until: None,
            quiet: false,
        }
    }

    /// The category is derived, never accepted separately from a payload.
    pub fn category(&self) -> Category {
        self.target.category()
    }

    /// Whether a resource mute applies at this instant.
    pub fn is_muted(&self, now: u64) -> bool {
        self.muted && self.muted_until.is_none_or(|until| until > now)
    }

    /// A recovery deadline starts an action window; it does not expire the incident.
    pub fn expired(&self, now: u64) -> bool {
        (self.category() == Category::Action || matches!(self.target, Target::Plan(_)))
            && self.deadline.is_some_and(|at| at <= now)
    }

    /// Dynamic action-center membership so plan expiry transitions without a refresh.
    pub fn is_actionable(&self, now: u64) -> bool {
        if !self.open || self.expired(now) {
            return false;
        }
        match self.target {
            Target::Recovery(_)
            | Target::Approval(_)
            | Target::Wallet { .. }
            | Target::Task(_)
            | Target::Service(_) => true,
            Target::Plan(_) => self
                .deadline
                .is_some_and(|at| now >= at.saturating_sub(PLAN_ACTIONABLE_MS)),
            Target::Channel(_)
            | Target::Email(_)
            | Target::Inbox(_)
            | Target::AgentMail(_)
            | Target::Summary(_) => false,
        }
    }
}

/// Per-category device preferences.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CategorySettings {
    /// Allow system presentation, independently of badge counts.
    pub enabled: bool,
    /// Request sound, subject to the global sound budget and OS settings.
    pub sound: bool,
}

/// Account/device settings. Resource preferences stay account-scoped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Optimistic concurrency revision.
    pub revision: u64,
    /// Explicit opt-in for this account on this installation.
    pub enabled: bool,
    /// All four categories must be present.
    pub categories: BTreeMap<Category, CategorySettings>,
    /// Explicit owner opt-ins, not the connector's Mail watch setting.
    pub agent_mail: BTreeMap<String, bool>,
    /// Last remote-acknowledged local revision (zero until supported/confirmed).
    pub remote_revision: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredSettings {
    revision: u64,
    enabled: bool,
    categories: BTreeMap<Category, CategorySettings>,
    #[serde(default, rename = "merge_devices")]
    _merge_devices: Option<bool>,
    agent_mail: BTreeMap<String, bool>,
    remote_revision: u64,
}

impl From<StoredSettings> for Settings {
    fn from(s: StoredSettings) -> Self {
        Self {
            revision: s.revision,
            enabled: s.enabled,
            categories: s.categories,
            agent_mail: s.agent_mail,
            remote_revision: s.remote_revision,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            revision: 0,
            enabled: false,
            remote_revision: 0,
            agent_mail: BTreeMap::new(),
            categories: [
                Category::Security,
                Category::Action,
                Category::Message,
                Category::Service,
            ]
            .into_iter()
            .map(|category| {
                (
                    category,
                    CategorySettings {
                        enabled: true,
                        sound: category == Category::Security,
                    },
                )
            })
            .collect(),
        }
    }
}

/// Independent, strictly business-derived badge counts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts {
    /// Unique unresolved owner-actionable items shown in the Action Center (bell).
    pub actionable: u64,
    /// Ordinary unread messages (channels + email including legacy letters),
    /// excluding muted/hidden channels, Screener, and Agent Mail.
    pub unread: u64,
    /// A generic hint or unverified watermark awaits reconciliation.
    pub unverified: bool,
}

/// A presentation attempt covers exact versions, even for a merged summary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Covered {
    /// Stable item ID.
    pub id: String,
    /// Covered domain sequence.
    #[serde(with = "decimal")]
    pub version: u64,
    /// Covered reminder phase.
    pub stage: u8,
}

/// Stable platform plan, persisted before the host calls an OS API.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    /// Account- and group-bound system ID.
    pub system_id: String,
    /// Identity of this exact coverage; repeated queries return the same ID.
    pub delivery_id: String,
    /// Original account.
    pub account: String,
    /// Fixed text selection, not user-controlled body text.
    pub category: Category,
    /// Original target, or a typed summary for multiple items.
    pub target: Target,
    /// Covered versions/phases.
    pub covered: Vec<Covered>,
    /// Verified count, None for an unverified hint.
    pub count: Option<u64>,
    /// Sound is reserved once; reconsumption always turns it off.
    pub sound: bool,
    /// Foreground plans update the application, never the OS.
    pub in_app: bool,
    /// Replace the existing native group without requesting a new alert.
    pub update: bool,
    /// UTC time of the first reservation.
    pub attempted_at: u64,
    /// Earliest retry, if the platform actually reported a failure.
    pub next_at: Option<u64>,
    /// Number of attempts, bounded by the policy.
    pub attempts: u8,
    /// Independent presentation state.
    pub result: DeliveryResult,
}

/// OS submission is not proof the user saw or acted on anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryResult {
    /// Persisted reservation awaiting host response.
    Pending,
    /// OS/provider accepted the request.
    Submitted,
    /// Platform explicitly reported a failure.
    Failed,
    /// Newer context or preferences suppressed the pending plan.
    Suppressed,
    /// A platform with a reliable callback reported display.
    Shown,
}

/// Merge a domain projection while preserving internal presentation state.
/// Message items allow same-version `open`/`unread` flips (e.g. mark unread) without
/// resetting `notified`, guarded by `sync_seq` against out-of-order arrivals.
pub fn upsert(store: &Store, mut item: Item) -> Result<bool> {
    ensure(
        item.id == item_id(&item.account, &item.target)
            && (item.version > 0 || item.target == Target::Email(None)),
        Error::InvalidInput("notification identity".into()),
    )?;
    if item.category() == Category::Message && item.unread.is_none() {
        item.unverified = true;
    }
    if let Some(old) = store.notification_item(&item.id)? {
        if item.version < old.version {
            return Ok(false);
        }
        if item.sync_seq < old.sync_seq
            && (item.target == Target::Email(None)
                || (item.version == old.version && item.sync_seq > 0))
        {
            return Ok(false);
        }
        if item.version == old.version && old.sync_seq > item.sync_seq {
            item.sync_seq = old.sync_seq;
        }
        item.first_at = old.first_at;
        item.notified = old.notified.max(item.notified);
        item.stage = old.stage.max(item.stage);
        item.attempted_at = old.attempted_at;
        item.snoozed_until = old.snoozed_until;
        if item.category() == Category::Message && item.unread.is_none() {
            item.unread = old.unread;
        }
        // A delayed unverified hint for a watermark already verified locally
        // cannot revive a read message or downgrade its known count.
        if item.category() == Category::Message
            && item.version == old.version
            && item.unverified
            && !old.unverified
            && old.unread.is_some()
        {
            item.open = old.open;
            item.unread = old.unread;
            item.unverified = false;
        }
        if matches!(item.target, Target::Recovery(_)) && item.deadline.is_none() {
            item.deadline = old.deadline;
        }
        item.quiet |= old.quiet && old.notified < old.version;
        item.pending_since = if item.version == old.version || old.notified < old.version {
            old.pending_since
        } else {
            item.updated_at
        };
        if !old.open && item.version == old.version && item.category() != Category::Message {
            item.open = false;
        }
        if item.version == old.version
            && item.sync_seq == old.sync_seq
            && item.open == old.open
            && item.unread == old.unread
            && item.unverified == old.unverified
            && item.hint_id == old.hint_id
            && item.deadline == old.deadline
            && item.muted == old.muted
            && item.muted_until == old.muted_until
            && item.quiet == old.quiet
        {
            item.updated_at = old.updated_at;
        }
        if item == old {
            return Ok(false);
        }
    }
    // Muted arrivals and resolved message items advance `notified` so unmuting
    // or marking an email unread later does not re-trigger an old alert.
    if item.category() == Category::Message {
        if item.unread == Some(0) && !item.unverified {
            item.open = false;
        }
        if item.is_muted(item.updated_at) || !item.open {
            item.notified = item.version;
        }
    }
    store.set_notification_item(&item)?;
    Ok(true)
}

/// Compute one workspace's counts, including a locked v1 workspace which has
/// not received or rebuilt its combined mailbox projection yet.
pub fn counts(items: &[Item], now: u64) -> Counts {
    let mut result = Counts::default();
    let has_mailbox = items.iter().any(|item| item.target == Target::Email(None));
    for item in items.iter().filter(|item| item.open) {
        result.actionable += u64::from(item.is_actionable(now));
        if item.category() == Category::Message
            && !item.is_muted(now)
            && !matches!(item.target, Target::AgentMail(_) | Target::Inbox(None))
            && !(has_mailbox && matches!(item.target, Target::Inbox(Some(_))))
        {
            result.unread = result.unread.saturating_add(item.unread.unwrap_or(0));
            result.unverified |= item.unread.is_none() || item.unverified;
        }
    }
    result
}

/// Page of unresolved actionable items for the Action Center (bell).
#[derive(Serialize)]
pub struct Page {
    /// Content-free actionable items in priority order.
    pub items: Vec<Item>,
    /// Offset of the next bounded page.
    pub next: Option<usize>,
}

/// Shared desktop/mobile Action Center query (security, approvals, wallet, tasks, service).
pub fn list(store: &Store, offset: usize, limit: usize, now: u64) -> Result<Page> {
    let mut items: Vec<Item> = store
        .open_notification_items(u64::MAX)?
        .into_iter()
        .filter(|item| item.is_actionable(now))
        .collect();
    items.sort_by_key(|i| {
        (
            i.category() != Category::Security,
            i.deadline.unwrap_or(u64::MAX),
            std::cmp::Reverse(i.first_at),
        )
    });
    let limit = limit.clamp(1, 100);
    let end = offset.saturating_add(limit);
    let next = (end < items.len()).then_some(end);
    Ok(Page {
        items: items.into_iter().skip(offset).take(limit).collect(),
        next,
    })
}

/// Snooze a still-actionable item without extending its business deadline, or
/// take an earlier snooze back without another alert.
pub fn snooze(store: &Store, id: &str, version: u64, until: Option<u64>, now: u64) -> Result<()> {
    let mut item = store.notification_item(id)?.ok_or(Error::NotFound)?;
    ensure(item.version == version, Error::VersionConflict)?;
    ensure(
        item.is_actionable(now)
            && until.is_none_or(|until| {
                until > now && item.deadline.is_none_or(|deadline| until < deadline)
            }),
        Error::InvalidInput("notification snooze".into()),
    )?;
    item.snoozed_until = until;
    store.atomic(|store| {
        store.set_notification_item(&item)?;
        if !item.target.local_only() {
            store.set_meta(
                &format!("notification:snooze:{}", item.id),
                &(version, until),
            )?;
        }
        Ok(())
    })
}

/// Read local account/device preferences without decrypting content (v1 compatible).
pub fn settings(store: &Store) -> Result<Settings> {
    Ok(store
        .meta::<StoredSettings>("notification:settings")?
        .map(Into::into)
        .unwrap_or_default())
}

/// Commit a complete allowlisted preference draft at its expected revision.
/// Remote acknowledgment is never accepted from a UI draft.
pub fn configure(store: &Store, expected: u64, mut draft: Settings) -> Result<Settings> {
    let previous = settings(store)?;
    ensure(previous.revision == expected, Error::VersionConflict)?;
    ensure(
        draft.categories.len() == 4 && draft.agent_mail.len() <= 256,
        Error::InvalidInput("notification settings".into()),
    )?;
    draft.revision = expected.checked_add(1).ok_or(Error::VersionConflict)?;
    draft.remote_revision = previous.remote_revision;
    store.atomic(|store| {
        store.set_meta("notification:settings", &draft)?;
        // The restricted receiver can stop remote delivery even for a locked or
        // inactive account, without waiting for device signing authority.
        if !draft.enabled {
            store.set_meta("notification:revoke_pending", &true)?;
            clear_email_feed_pending(store)?;
        } else if store
            .meta::<serde_json::Value>("notification:receive")?
            .is_none()
        {
            store.delete_meta("notification:revoke_pending")?;
        }
        Ok(())
    })?;
    Ok(draft)
}

const EMAIL_FEED: &str = "notification:email-feed";

#[derive(Serialize, Deserialize)]
struct EmailFeed {
    seq: u64,
    pending: bool,
}

pub(super) fn clear_email_feed_pending(store: &Store) -> Result<()> {
    if let Some(mut feed) = store.meta::<EmailFeed>(EMAIL_FEED)?
        && feed.pending
    {
        feed.pending = false;
        store.set_meta(EMAIL_FEED, &feed)?;
    }
    Ok(())
}

impl crate::Client {
    /// Project the connector host's committed receive watermark. The Mail watch
    /// does not opt the owner into system alerts; that is a separate preference.
    pub fn project_agent_mail_notification(
        &self,
        agent: &str,
        watermark: u64,
        unread: u64,
        now: u64,
    ) -> Result<()> {
        self.agent_find(agent)?;
        if watermark == 0 {
            return Ok(());
        }
        let mut item = Item::new(
            self.account()?.id.to_string(),
            Target::AgentMail(agent.into()),
            watermark,
            now,
        );
        item.unread = Some(unread);
        item.open = unread > 0;
        upsert(&self.workspace.store, item)?;
        Ok(())
    }

    /// Remote email feed sequence awaiting local mailbox synchronization, if any.
    pub fn notification_email_feed_pending(&self) -> Result<Option<u64>> {
        Ok(self
            .workspace
            .store
            .meta::<EmailFeed>(EMAIL_FEED)?
            .filter(|feed| feed.pending)
            .map(|feed| feed.seq))
    }

    /// Capture the feed revision and local unread count before a mailbox write or sync.
    pub(crate) fn pending_email_update(&self) -> Result<Option<(u64, u64)>> {
        match self.workspace.store.meta::<EmailFeed>(EMAIL_FEED)? {
            Some(feed) if feed.pending => Ok(Some((feed.seq, self.email_inbox_unread()?))),
            _ => Ok(None),
        }
    }

    /// Project local business unread. `None` leaves a pending arrival for the
    /// next sync when newer remote data still precedes the local mailbox;
    /// `Some(changed)` reports whether the stored summary row actually changed.
    pub(crate) fn project_email_notification(
        &self,
        now: u64,
        arrival: Option<(u64, String)>,
        before: Option<(u64, u64)>,
    ) -> Result<Option<bool>> {
        let Some(account) = self
            .workspace
            .meta
            .account
            .as_ref()
            .map(|a| a.id.to_string())
        else {
            return Ok(Some(false));
        };
        let target = Target::Email(None);
        let id = item_id(&account, &target);
        let store = &self.workspace.store;
        let old = store.notification_item(&id)?;
        let cursor = store
            .meta::<u64>(crate::email::EMAIL_CURSOR_KEY)?
            .unwrap_or(0);
        if old.as_ref().is_some_and(|item| item.version > cursor) {
            return Ok(None);
        }
        if store
            .meta::<remote::ReceiveContext>("notification:receive")?
            .is_some_and(|ctx| ctx.expires_at <= now)
        {
            clear_email_feed_pending(store)?;
        }
        let pending = store
            .meta::<EmailFeed>(EMAIL_FEED)?
            .filter(|feed| feed.pending);
        if let Some(feed) = &pending
            && old.is_some()
            && before.map(|(seq, _)| seq) != Some(feed.seq)
        {
            return Ok(None);
        }
        let previous = old.as_ref().map_or(0, |item| item.version);
        let arrival = match arrival {
            Some((seq, id)) if seq > previous && self.is_unread_email(&id)? => Some((seq, id)),
            _ => None,
        };
        let native_unread = self.native_email_unread()?;
        let unread = native_unread.saturating_add(self.inbox_unread()?);
        if let Some(mut feed) = pending {
            // A native sync cannot by itself verify missing legacy letters or blocks.
            // Keep the feed unless the counts agree or a verified newer arrival supersedes it.
            if let Some(remote) = old.as_ref().and_then(|item| item.unread)
                && before.map(|(_, count)| count) != Some(remote)
                && unread != remote
                && arrival.is_none()
            {
                return Ok(None);
            }
            feed.pending = false;
            store.set_meta(EMAIL_FEED, &feed)?;
        }
        if old.is_none() && arrival.is_none() && unread == 0 {
            return Ok(Some(false));
        }
        // A quiet local baseline has no arrival watermark yet. In particular,
        // legacy unread must not consume native mail cursor 1.
        let version = arrival.as_ref().map_or(previous, |(seq, _)| *seq);
        let mut item = Item::new(account, target, version, now);
        item.sync_seq = old.as_ref().map_or(0, |item| item.sync_seq);
        item.quiet = old
            .as_ref()
            .is_some_and(|old| old.version == version && old.quiet);
        item.unread = Some(unread);
        item.open = unread > 0;
        if native_unread == 0 {
            item.notified = version;
        }
        if unread == 1 && native_unread == 1 {
            if let Some((_, id)) = arrival {
                item.hint_id = Some(id);
            } else if let Some(id) = old.as_ref().and_then(|item| item.hint_id.as_ref())
                && self.is_unread_email(id)?
            {
                item.hint_id = Some(id.clone());
            }
        }
        Ok(Some(upsert(store, item)?))
    }

    /// Rebuild the unlocked account's projections from local authoritative data,
    /// migrating legacy v1 metadata in place without replaying past alerts.
    pub fn reconcile_notifications(&self, now: u64) -> Result<()> {
        self.keys()?;
        self.workspace.store.migrate_notifications_v2()?;
        self.reconcile_channel_notifications(now)?;
        for row in self.workspace.store.approvals(&[])? {
            self.project_approval_notification(&self.approval_record(&row.id)?)?;
        }
        self.project_email_notification(now, None, None)?;
        // Close legacy per-letter items (now represented by Target::Email(None))
        // and unlocked summary placeholders.
        for mut item in self.workspace.store.open_notification_items(u64::MAX)? {
            if matches!(item.target, Target::Summary(_) | Target::Inbox(_)) {
                item.open = false;
                item.unread = Some(0);
                item.unverified = false;
                item.notified = item.version;
                item.stage = 0;
                item.updated_at = now;
                self.workspace.store.set_notification_item(&item)?;
            }
        }
        self.workspace
            .store
            .prune_notifications(now.saturating_sub(RETENTION_MS))
    }

    /// Installation counts for the app badge, Action Center, and account switcher.
    /// The selected account counts whether or not it alerts; other local accounts
    /// count once opted in.
    pub fn notification_status(&self, runtime: &Runtime, now: u64) -> Result<serde_json::Value> {
        let selected = self.session_state().account;
        let mut total = Counts::default();
        let mut accounts = Vec::new();
        self.each_notification_store(|local, store| {
            let settings = settings(store)?;
            let mut open = store.open_notification_items(u64::MAX)?;
            if open
                .iter()
                .any(|item| matches!(item.target, Target::Inbox(Some(_))))
                && !open.iter().any(|item| item.target == Target::Email(None))
                && let Some(mailbox) =
                    store.notification_item(&item_id(&local.account, &Target::Email(None)))?
            {
                open.push(mailbox);
            }
            let mut counts = counts(&open, now);
            let waiting =
                self.waiting_work(store, selected.as_deref() == Some(local.account.as_str()))?;
            counts.actionable = counts.actionable.saturating_add(waiting);
            if settings.enabled || selected.as_deref() == Some(local.account.as_str()) {
                total.actionable = total.actionable.saturating_add(counts.actionable);
                total.unread = total.unread.saturating_add(counts.unread);
                total.unverified |= counts.unverified;
            }
            accounts.push(serde_json::json!({
                "account": local.account,
                "enabled": settings.enabled,
                "counts": counts,
                "pending_sync": settings.revision > settings.remote_revision
            }));
            Ok(())
        })?;
        let badge = match runtime.settings.badge {
            Badge::All => total.actionable.saturating_add(total.unread),
            Badge::Actions => total.actionable,
            Badge::Off => 0,
        };
        Ok(serde_json::json!({
            "counts": total,
            "accounts": accounts,
            "badge": badge,
            "enabled": runtime.settings.enabled,
        }))
    }

    /// Unsent work that only its owner can move on, as the last unlocked read
    /// found it: a locked account keeps its count.
    fn waiting_work(&self, store: &Store, selected: bool) -> Result<u64> {
        const WAITING: &str = "notification:waiting";
        let stored = store.meta::<u64>(WAITING)?.unwrap_or(0);
        if !selected {
            return Ok(stored);
        }
        let waiting = match self.pending_work() {
            Ok(rows) => rows.as_array().map_or(0, |rows| {
                rows.iter().filter(|row| row["attention"] == true).count() as u64
            }),
            Err(Error::Locked) => return Ok(stored),
            Err(error) => return Err(error),
        };
        if waiting != stored {
            store.set_meta(WAITING, &waiting)?;
        }
        Ok(waiting)
    }

    /// Project local user work requiring intervention. A transient failed sync
    /// is not a notification; an unfinished task blocked for 15 minutes is.
    pub fn notification_health(&self, now: u64) -> Result<Option<u64>> {
        if self.offline_mode() || self.keys.is_none() || self.root.is_none() {
            return Ok(None);
        }
        let account = self.account()?.id.to_string();
        let store = &self.workspace.store;
        let last_sync = self.last_sync()?;
        let failure = last_sync
            .as_ref()
            .and_then(|sync| sync.error.as_deref().or(sync.upload_error.as_deref()));
        let pending = store.count_in(crate::store::LOCAL)? > 0;
        let conflicts = store.count_conflicts(crate::content::VAULT)?;
        let temporary = pending && matches!(failure, Some("NETWORK_UNAVAILABLE" | "UNAVAILABLE"));
        let since: Option<u64> = store.meta("notification:network_since")?;
        let since = if temporary {
            Some(since.unwrap_or_else(|| last_sync.as_ref().map_or(now, |s| s.at)))
        } else {
            None
        };
        match since {
            Some(at) => store.set_meta("notification:network_since", &at)?,
            None => store.delete_meta("notification:network_since")?,
        }
        let due = since.map(|at| at.saturating_add(900_000));
        self.notification_health_episode(
            &account,
            "network",
            due.is_some_and(|at| at <= now),
            true,
            now,
        )?;
        self.notification_health_episode(&account, "conflicts", conflicts > 0, false, now)?;
        self.notification_health_episode(
            &account,
            "sync_failed",
            pending
                && matches!(
                    failure,
                    Some("INTEGRITY_FAILED" | "FORBIDDEN" | "QUOTA_EXCEEDED")
                ),
            false,
            now,
        )?;
        Ok(due.filter(|at| *at > now))
    }

    fn notification_health_episode(
        &self,
        account: &str,
        kind: &str,
        active: bool,
        service: bool,
        now: u64,
    ) -> Result<bool> {
        self.with_notification_store(
            &account.parse().map_err(|_| Error::IntegrityFailed)?,
            |store| {
                let key = format!("notification:health:{kind}");
                let (mut episode, before): (u64, bool) = store.meta(&key)?.unwrap_or((0, false));
                if active == before {
                    return Ok(false);
                }
                if active {
                    episode = episode.checked_add(1).ok_or(Error::VersionConflict)?;
                }
                let name = format!("{kind}:{episode}");
                let target = if service {
                    Target::Service(name)
                } else {
                    Target::Task(name)
                };
                let mut item = Item::new(account.into(), target, if active { 1 } else { 2 }, now);
                item.open = active;
                store.atomic(|store| {
                    upsert(store, item)?;
                    store.set_meta(&key, &(episode, active))
                })?;
                Ok(true)
            },
        )
    }

    /// Project a successfully authenticated service status. Actionability is
    /// derived dynamically from `deadline` so the final 24h needs no extra refresh.
    /// A store or Stripe subscription renews itself at the end of each term, so
    /// only a term that lapses without the owner is a reminder.
    pub(crate) fn project_plan_notification(
        &self,
        status: &serde_json::Value,
        now: u64,
    ) -> Result<()> {
        let Some(account) = self
            .workspace
            .meta
            .account
            .as_ref()
            .map(|a| a.id.to_string())
        else {
            return Ok(());
        };
        let current = &status["current"];
        let revision = status["notification_revision"].as_u64().unwrap_or(1).max(1);
        let test_term = |term: &serde_json::Value| {
            matches!(term["store_environment"].as_str(), Some("Sandbox" | "Test"))
        };
        let renews = matches!(
            current["method"].as_str(),
            Some("AppStore" | "GooglePlay" | "Stripe")
        );
        let active = current["contract"].as_str().filter(|_| {
            (status["next"].is_null() || test_term(&status["next"]))
                && current["terminated_at_ms"].is_null()
                && !test_term(current)
                && !renews
                && current["ends_at_ms"].as_u64().is_some_and(|at| at > now)
        });
        for mut item in self.workspace.store.open_notification_items(u64::MAX)? {
            if let Target::Plan(id) = &item.target
                && Some(id.as_str()) != active
            {
                item.open = false;
                item.version = item.version.max(revision);
                item.updated_at = now;
                upsert(&self.workspace.store, item)?;
            }
        }
        if let Some(id) = active
            && let Some(deadline) = current["ends_at_ms"].as_u64()
        {
            let mut item = Item::new(account, Target::Plan(id.into()), revision, now);
            item.deadline = Some(deadline);
            let path = self.notification_runtime_path();
            let mut runtime = Runtime::load(&path, now)?;
            if let Some(stage) = runtime.legacy_plans.get(id) {
                item.stage = *stage;
            }
            upsert(&self.workspace.store, item)?;
            if runtime.legacy_plans.remove(id).is_some() {
                runtime.save(&path)?;
            }
        }
        Ok(())
    }
}

/// Refresh the small capability declaration without borrowing Client during I/O.
pub async fn refresh_capabilities(h: &impl crate::hold::Hold) -> Result<()> {
    use crate::hold::{Hold, Unlocked};
    let h = Unlocked::new(h).await?;
    let cloud = h.with(|c| Ok(c.relay())).await?;
    let capabilities = cloud.public("/public/notifications/capabilities").await?;
    h.with(|c| {
        let supports_v2 = capabilities.as_ref().is_some_and(|v| {
            v["protocol"] == "dmsg-notifications/2"
                || v["protocols"]
                    .as_array()
                    .is_some_and(|list| list.iter().any(|p| p == "dmsg-notifications/2"))
        });
        let supports_any = supports_v2
            || capabilities
                .as_ref()
                .is_some_and(|v| v["protocol"] == "dmsg-notifications/1");
        let enabled = supports_any
            && capabilities
                .as_ref()
                .is_some_and(|v| v["publish_metadata"] == true);
        c.workspace
            .store
            .set_meta("notification:publish_v1", &enabled)?;
        let receive = supports_v2
            && capabilities
                .as_ref()
                .is_some_and(|v| v["feed"] == true && v["preferences"] == true);
        let android = receive
            && capabilities.as_ref().is_some_and(|v| {
                v["platforms"]
                    .as_array()
                    .is_some_and(|platforms| platforms.iter().any(|p| p == "android"))
            });
        c.workspace
            .store
            .set_meta("notification:android_v2", &android)?;
        c.workspace
            .store
            .set_meta("notification:remote_v2", &receive)
    })
    .await
}
