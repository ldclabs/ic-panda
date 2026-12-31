//! Async network operations for `dmsg-email/1`, Screener decisions, encrypted multi-device sync,
//! privacy aliases, and BYOD custom domain settings.
//!
//! Strictly follows the daemon lock invariant: all network I/O runs on `Hold` with zero client
//! locks held across `.await`.

use super::*;
#[path = "outbox.rs"]
pub(super) mod outbox;
use crate::client::peers_security;
use crate::cloud::{Cloud, Evidence};
use crate::files::{CHUNK, Source};
use crate::hold::{Hold, Unlocked};
use crate::retry::{Retry, RetryCause, ends_pass};
use crate::upload::{ChunkRef, UploadPlan, random_hex};
use crate::workspace::unreadable;
use dmsg_protocol::email::{
    MAX_EMAIL_INLINE_BYTES, email_dedup_key, verify_email_key_descriptor, verify_email_sig,
};
use futures_util::stream::{self, StreamExt, TryStreamExt};
use pqmail_core::discovery::DnsPqmailPolicy;
use serde_json::{Value as Json, json};

/// Maximum number of emails accepted by a single batch email operation.
pub const MAX_EMAIL_BATCH_ITEMS: usize = 200;

const EMAIL_BATCH_CONCURRENCY: usize = 4;

/// Item skipped during a batch email operation because it does not support the requested action.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct EmailBatchSkip {
    /// Local email ID that was skipped.
    pub email_id: String,
    /// Machine-readable reason (`unsupported_action`, `not_found`, `invalid_id`, `screener_requires_decision`, `not_in_screener`).
    pub reason: String,
}

/// Item that failed during a batch email operation.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct EmailBatchFailure {
    /// Local email ID that failed.
    pub email_id: String,
    /// Short error code derived from `dmsg_types::Error`.
    pub code: String,
    /// Diagnostic error message.
    pub message: String,
}

/// Summary returned by [`mark_emails_batch`] and [`decide_screener_batch`].
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct EmailBatchReport {
    /// Number of unique email IDs processed.
    pub requested: usize,
    /// Email IDs updated (or already in the requested target state).
    pub succeeded: Vec<String>,
    /// Subset of local successes still waiting for a remote acknowledgement.
    #[serde(default)]
    pub pending: Vec<String>,
    /// Email IDs skipped because they do not support the action.
    pub skipped: Vec<EmailBatchSkip>,
    /// Email IDs whose relay or local update failed.
    pub failed: Vec<EmailBatchFailure>,
}

const CMD_EMAIL_KEY: &str = "dmsg/email/key/v1";
const CMD_EMAIL_DELIVER: &str = "dmsg/email/deliver/v1";
const CMD_EMAIL_SEND_EXTERNAL: &str = "dmsg/email/send-external/v1";
const CMD_EMAIL_SCREENER: &str = "dmsg/email/screener/v1";
const CMD_EMAIL_MARK: &str = "dmsg/email/mark/v1";
const CMD_EMAIL_INDEX: &str = "dmsg/email/index/v1";
const CMD_EMAIL_SENT: &str = "dmsg/email/sent/v1";
const CMD_EMAIL_EMPTY_SENT: &str = "dmsg/email/empty-sent/v1";
const CMD_EMAIL_EMPTY_TRASH: &str = "dmsg/email/empty-trash/v1";
const CMD_EMAIL_SETTINGS: &str = "dmsg/email/settings/v1";
const CMD_EMAIL_ALIAS: &str = "dmsg/email/alias/v1";
const CMD_EMAIL_DOMAIN: &str = "dmsg/email/domain/v1";
const CMD_EMAIL_DOMAIN_MEMBER: &str = "dmsg/email/domain-member/v1";

const VRK_EMAIL_INDEX_DOMAIN: &str = "dmsg/email-header-index/1";
const VRK_EMAIL_SENT_DOMAIN: &str = "dmsg/email-sent-meta/1";
/// LDK-sealed `emails-sent` payloads not yet stored by the relay.
pub(super) const EMAIL_SENT_JOB_PREFIX: &str = "email-sent-job:";
/// LDK-sealed fixed-ID internal delivery payloads kept for idempotent retry within the dedup window.
const EMAIL_FIXED_PREFIX: &str = "email-fixed:";
/// Leave a small safety margin against client clocks running slightly behind the relay's 72h dedup TTL.
const DEDUP_REPLAY_SKEW_MARGIN_MS: u64 = 15 * 60 * 1000;
const DEDUP_REPLAY_WINDOW_MS: u64 =
    dmsg_protocol::email::EMAIL_DEDUP_WINDOW_MS - DEDUP_REPLAY_SKEW_MARGIN_MS;

/// Outcome of [`send_email_fixed`], distinguishing local replay expiry from transient relay errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FixedSendOutcome {
    /// Relay confirmed acceptance (initial delivery or deduplicated receipt).
    Sent,
    /// Local replay window expired or no original encrypted request was retained.
    ReplayExpired,
}

fn within_dedup_replay_window(sent_at_ms: u64, now: u64) -> bool {
    now.saturating_sub(sent_at_ms) < DEDUP_REPLAY_WINDOW_MS
}

async fn post_signed_command<H: Hold>(
    h: &Unlocked<'_, H>,
    path: &str,
    action: &str,
    payload: &Json,
) -> Result<Json> {
    use crate::cache::Kind;
    let result = h
        .post(
            path,
            action,
            payload,
            &Hash::new(crate::crypto::random_id()),
        )
        .await?;
    let kinds: &[Kind] = match action {
        CMD_EMAIL_SETTINGS | CMD_EMAIL_ALIAS | CMD_EMAIL_DOMAIN | CMD_EMAIL_DOMAIN_MEMBER => {
            &[Kind::EmailSettings, Kind::Outbound, Kind::EmailPublication]
        }
        CMD_EMAIL_KEY => &[Kind::EmailPublication],
        _ => &[],
    };
    if !kinds.is_empty() {
        // A failed cache write cannot turn an accepted command into a retry.
        let _ = h.with(|c| c.cache_invalidate(kinds)).await;
    }
    Ok(result)
}

pub(super) async fn public_email_key(relay: &Cloud, account: &AccountId) -> Result<Option<Json>> {
    relay
        .public(&format!("/public/inboxes/{account}/email-key"))
        .await
}

fn verified_public_key(
    descriptor: &Json,
    security: &crate::account::Security,
) -> Result<dmsg_protocol::email::VerifiedEmailKeyDescriptor> {
    let bytes = unb64(
        descriptor["cose_sign"]
            .as_str()
            .ok_or(Error::IntegrityFailed)?,
    )?;
    let pq_key = decode_optional_pq_sig_pub(descriptor["pq_sig_pub"].as_str())?;
    verify_email_key_descriptor(
        &bytes,
        &security.snapshot,
        &security.devices,
        security.pq.as_ref(),
        Some(&security.pq_commitments),
        pq_key.as_deref(),
    )
}

/// Check what senders can fetch now, independently of this device's cached key ring.
pub async fn email_key_publication<H: Hold>(h: &H) -> Result<Json> {
    let h = Unlocked::new(h).await?;
    let (relay, device) = h.with(|c| Ok((c.relay(), c.device_id()?))).await?;
    let (_, security) = crate::client::read_peers_security(&h, &[h.account])
        .await?
        .pop()
        .ok_or(Error::NotFound)?;
    let can_publish = maintenance::is_root_administrator(&security, &device);
    let public = public_email_key(&relay, &h.account)
        .await
        .and_then(|value| {
            value
                .as_ref()
                .map(|descriptor| verified_public_key(descriptor, &security))
                .transpose()
        });
    let (status, generation) = match public {
        Ok(Some(verified)) => ("published", Some(verified.payload.email_key_gen)),
        Ok(None) => ("missing", None),
        Err(Error::RekeyRequired) => ("needs_update", None),
        Err(error) => return Err(error),
    };
    h.with(|_| {
        Ok(json!({ "status": status, "generation": generation, "can_publish": can_publish }))
    })
    .await
}

/// Publish the account's synced `EmailKeyDescriptor` (`dmsg/email/key/v1`) to `InboxDO`,
/// and the directory bundles that follow from it.
pub async fn publish_email_key<H: Hold>(
    h: &H,
    grace_prev_gen: Option<u64>,
    grace_until_ms: Option<u64>,
) -> Result<Json> {
    let h = Unlocked::new(h).await?;
    let (published, publish_pqmail) =
        publish_descriptor(&h, grace_prev_gen, grace_until_ms).await?;
    if publish_pqmail {
        publish_pqmail_bundles(&h).await?;
    }
    Ok(published)
}

/// Publish the descriptor alone. Returns whether this device can sign directory bundles.
pub(super) async fn publish_descriptor<H: Hold>(
    h: &Unlocked<'_, H>,
    grace_prev_gen: Option<u64>,
    grace_until_ms: Option<u64>,
) -> Result<(Json, bool)> {
    let (_, (cose_sign, pq_sig_pub, publish_pqmail)) = h
        .signed(|c| {
            let (row, _) = c.current(&email_key_object(&h.account.to_string()))?;
            ensure(row.state == crate::store::SYNCED, Error::RekeyRequired)?;
            let (cose_sign, pq_sig_pub) =
                c.sign_current_email_key_descriptor(grace_prev_gen, grace_until_ms)?;
            let publish_pqmail = c.pqmail_signing_private_key().is_ok();
            Ok((cose_sign, pq_sig_pub, publish_pqmail))
        })
        .await?;
    let mut payload = json!({ "cose_sign": cose_sign });
    if let Some(pub_b64) = pq_sig_pub {
        payload["pq_sig_pub"] = Json::String(pub_b64);
    }
    let published = post_signed_command(
        h,
        &format!("/v1/inboxes/{}/email-key", h.account),
        CMD_EMAIL_KEY,
        &payload,
    )
    .await?;
    Ok((published, publish_pqmail))
}

/// Publish directory bundles for v1 handles and active BYOD prefixes, and record
/// when to publish again: `prepare_pqmail_key_bundle` reissues a bundle once a quarter of its
/// validity remains, and a handle registered later is picked up within that quarter.
///
/// Newly minted `SelfBundleRecord` entries are only persisted after the directory accepts them.
/// On `VERSION_CONFLICT`, the device aligns to the directory's verified live bundle (and retries
/// once if its own active email key ring is newer or the directory bundle is due for renewal).
pub(super) async fn publish_pqmail_bundles<H: Hold>(h: &Unlocked<'_, H>) -> Result<()> {
    let quarter = PQMAIL_DEFAULT_BUNDLE_TTL_SECS / 4;
    let mut renew_at = (now_ms() / 1000) as i64 + quarter;
    let mut saw_address = false;
    let mut published_locally = false;
    let mut failure = None;
    for handle in crate::handle::mine(h).await? {
        if handle["version"] != 1 {
            continue;
        }
        saw_address = true;
        let local = handle["name"].as_str().ok_or(Error::IntegrityFailed)?;
        let address = format!("{local}@dmsg.net");
        match publish_one_pqmail_bundle(h, "dmsg.net", local, &address).await {
            Ok((bundle, won_publish)) => {
                published_locally |= won_publish;
                renew_at = renew_at.min(bundle.expires_at - quarter);
            }
            Err(error) if ends_pass(&error) => return Err(error),
            Err(error) => failure = failure.or(Some(error)),
        }
    }
    let (_, byod_prefixes) = load_email_settings(h, false).await?;
    let mut retry_missing_byod = false;
    for (domain, local) in byod_prefixes {
        let address = format!("{local}@{domain}");
        match publish_one_pqmail_bundle(h, &domain, &local, &address).await {
            Ok((bundle, won_publish)) => {
                saw_address = true;
                published_locally |= won_publish;
                renew_at = renew_at.min(bundle.expires_at - quarter);
            }
            Err(Error::Forbidden | Error::NotFound) => {
                retry_missing_byod = true;
                renew_at = renew_at.min((now_ms() / 1000) as i64 + 300);
            }
            Err(error) if ends_pass(&error) => return Err(error),
            Err(error) => failure = failure.or(Some(error)),
        }
    }
    if let Some(error) = failure {
        // The other addresses are published. Look at this one again in a while.
        let retry_at = (now_ms() / 1000) as i64 + 300;
        h.with(|c| {
            c.workspace
                .store
                .set_meta(maintenance::PQMAIL_RENEW_META, &retry_at)
        })
        .await?;
        return Err(error);
    }
    if saw_address && !published_locally && !retry_missing_byod {
        // Another administrator device already holds the active published bundle; stay on the
        // synced 1/8 standby cadence instead of racing at the same 1/4 renewal time.
        h.with(|c| {
            c.workspace
                .store
                .delete_meta(maintenance::PQMAIL_RENEW_META)
        })
        .await
    } else {
        h.with(|c| {
            c.workspace
                .store
                .set_meta(maintenance::PQMAIL_RENEW_META, &renew_at)
        })
        .await
    }
}

pub(super) async fn publish_one_pqmail_bundle<H: Hold>(
    h: &Unlocked<'_, H>,
    domain: &str,
    local: &str,
    address: &str,
) -> Result<(ExportedPqmailKeyBundle, bool)> {
    let mut adopted_from_directory = false;
    loop {
        let prepared = h
            .with(|c| {
                let (row, _) = c.current(&email_key_object(&h.account.to_string()))?;
                ensure(row.state == crate::store::SYNCED, Error::RekeyRequired)?;
                c.prepare_pqmail_key_bundle(address, PQMAIL_DEFAULT_BUNDLE_TTL_SECS, None, &[])
            })
            .await?;
        if adopted_from_directory && prepared.is_reused() {
            return Ok((prepared.exported, false));
        }
        let wire = base64::Engine::decode(
            &base64::engine::general_purpose::STANDARD,
            &prepared.exported.bundle_cose_b64,
        )
        .map_err(|_| Error::IntegrityFailed)?;
        match post_signed_command(
            h,
            &format!("/v1/inboxes/{}/pqmail-key-bundle", h.account),
            "dmsg/email/pqmail-bundle/v1",
            &json!({"action": "publish", "local_part": local, "domain": domain,
                "bundle_b64": b64(&wire), "version": prepared.exported.bundle_version,
                "expires_at": prepared.exported.expires_at}),
        )
        .await
        {
            Ok(_) => {
                h.with(|c| c.commit_prepared_pqmail_bundle(&prepared))
                    .await?;
                return Ok((prepared.exported, true));
            }
            Err(Error::VersionConflict) if !adopted_from_directory => {
                let id = pqmail_core::identity::normalize_smtp(address)
                    .map_err(|_| Error::IntegrityFailed)?;
                let Ok(disc) = discover_pqmail_via_relay(h, &id, true).await else {
                    return Err(Error::VersionConflict);
                };
                let Some(live_wire) = disc.bundle_bytes else {
                    return Err(Error::VersionConflict);
                };
                let adopted = h
                    .with(|c| c.adopt_published_pqmail_bundle(address, &live_wire))
                    .await;
                if adopted.is_err() {
                    return Err(Error::VersionConflict);
                }
                adopted_from_directory = true;
            }
            Err(err) => return Err(err),
        }
    }
}

/// Ensure (or emergency-rotate) `EmailKeyRecord`, sync it to `AccountDO` (`SYNCED`),
/// and ONLY THEN publish the signed `EmailKeyDescriptor` (strictly preserving synced-before-publish).
pub async fn ensure_and_publish_email_key<H: Hold>(raw_h: &H, rotate: bool) -> Result<Json> {
    let h = Unlocked::new(raw_h).await?;
    h.signed(|c| {
        let security = c.fresh()?;
        ensure(
            maintenance::is_root_administrator(&security, &c.device_id()?),
            Error::Forbidden,
        )?;
        ensure(
            security.snapshot.content_root_generation == c.roots()?.generation
                && security.snapshot.vault_write_state == dmsg_types::user::VaultWriteState::Ready,
            Error::RekeyRequired,
        )?;
        c.ensure_email_key_ring(rotate)?;
        Ok(())
    })
    .await?;
    crate::sync::sync(&h).await?;
    publish_email_key(&h, None, None).await
}

/// Fetch external outbound quota and reputation status (`GET /v1/inboxes/:account/outbound-status`).
pub async fn outbound_status<H: Hold>(h: &H) -> Result<Json> {
    let h = Unlocked::new(h).await?;
    h.get(&format!("/v1/inboxes/{}/outbound-status", h.account))
        .await
}

pub(super) fn is_external_email_address(raw: &str) -> bool {
    let trimmed = raw.trim().to_ascii_lowercase();
    let Some((local, domain)) = trimmed.rsplit_once('@') else {
        return false;
    };
    if local.is_empty()
        || domain.is_empty()
        || !domain.contains('.')
        || trimmed.contains(char::is_whitespace)
    {
        return false;
    }
    if domain == "dmsg.net" {
        // Privacy aliases on @dmsg.net contain `-` or `.` and route externally.
        let base = local.split('+').next().unwrap_or(local);
        return base.contains('-') || base.contains('.');
    }
    true
}

pub(super) fn extract_dmsg_handle_candidate(raw: &str) -> Option<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    let candidate = if let Some(rest) = trimmed.strip_prefix('@') {
        rest
    } else {
        let local = trimmed.strip_suffix("@dmsg.net")?;
        let base = local.split('+').next().unwrap_or(local);
        if base.contains('-') || base.contains('.') {
            return None;
        }
        base
    };
    dmsg_protocol::normalize_handle(candidate).ok()
}

/// Mark a `PQMail/1` copy re-sealed to a recipient its signed headers omit (Section 3.3).
fn flag_resealed_forward(summary: &mut EmailMessageSummary) {
    let warning = EmailSpoofWarning::ResealedForwardDetected {
        recipient: summary.rcpt_to.clone().unwrap_or_default(),
    };
    if !summary.spoof_warnings.contains(&warning) {
        summary.spoof_warnings.push(warning);
    }
}

/// Pick the first v1 handle owned by the account as its default `@dmsg.net` sender address.
fn first_v1_handle_address(handles: &[Json]) -> Option<String> {
    handles.iter().find_map(|record| {
        (record["version"] == 1)
            .then(|| record["name"].as_str())
            .flatten()
            .map(|name| format!("{name}@dmsg.net"))
    })
}

/// Distinguish Free-plan external outbound restriction from a missing paid-plan sender address.
async fn missing_outbound_sender_error<H: Hold>(h: &Unlocked<'_, H>) -> Error {
    if email_settings(h)
        .await
        .ok()
        .and_then(|s| s["outbound_allowed"].as_bool())
        == Some(false)
    {
        return dmsg_types::invalid("EMAIL_OUTBOUND_PLAN_REQUIRED");
    }
    dmsg_types::invalid("EMAIL_SENDER_REQUIRED")
}

fn uses_markdown(input: &ComposeEmailInput) -> Result<bool> {
    match input.body_format.as_deref() {
        None | Some("") | Some("plain") => Ok(false),
        Some("markdown") => Ok(true),
        Some(_) => Err(dmsg_types::invalid("body_format")),
    }
}

/// Render once before sending, keeping attachments in the original allocation.
pub(super) fn resolve_compose_input(mut input: ComposeEmailInput) -> Result<ComposeEmailInput> {
    if uses_markdown(&input)?
        && input
            .html
            .as_deref()
            .is_none_or(|html| html.trim().is_empty())
        && !input.text.trim().is_empty()
    {
        input.html = Some(mime::render_email_markdown(&input.text)?);
    }
    Ok(input)
}

/// Discover first-contact SMTP keys (and refresh expired pins) through the authenticated
/// `dmsg-core` relay proxy (`GET /v1/emails/pqmail-discover`), never contacting external
/// domains directly from the client.
///
/// Pinned recipients whose bundle expired and cannot be refreshed are surfaced in
/// `plan.expired_pqmail` (never silently downgraded); directory rollback/tampering conflicts
/// are surfaced in `plan.conflicted_pqmail` (blocked from one-click send downgrade).
pub async fn plan_email_send<H: Hold>(
    raw_h: &H,
    input: &ComposeEmailInput,
) -> Result<RecipientDeliveryPlan> {
    uses_markdown(input)?;
    let h = Unlocked::new(raw_h).await?;
    if !pqmail::pqmail_allowed(input) {
        return h.with(|c| c.plan_recipient_groups(input)).await;
    }
    let mut absent_or_err_domains: BTreeMap<String, DnsPqmailPolicy> = BTreeMap::new();
    let mut conflicted_addrs: BTreeSet<String> = BTreeSet::new();
    for raw in input.to.iter().chain(&input.cc).chain(&input.bcc) {
        let trimmed = raw.trim();
        let Some(addr) = pqmail::recipient_smtp(trimmed) else {
            continue;
        };
        let pinned = h.with(|c| Ok(c.pqmail_get_pin(&addr)?.is_some())).await?;
        if pinned && h.with(|c| c.pqmail_delivery_key(&addr)).await.is_ok() {
            continue;
        }
        let id = match pqmail_core::identity::normalize_smtp(&addr) {
            Ok(id) if pinned || is_external_email_address(&addr) => id,
            _ => continue,
        };
        if pinned {
            if let Ok(disc) = discover_pqmail_via_relay(&h, &id, true).await
                && let Some(wire) = disc.bundle_bytes
                && h.with(|c| c.accept_directory_bundle(&addr, &wire)).await
                    == Err(Error::IntegrityFailed)
            {
                conflicted_addrs.insert(trimmed.to_owned());
            }
            continue;
        }
        if let Some(&cached_policy) = absent_or_err_domains.get(&id.domain) {
            if cached_policy == DnsPqmailPolicy::Absent {
                h.with(|c| c.accept_pending_header(&addr, cached_policy, None))
                    .await?;
            }
            continue;
        }
        let Ok(disc) = discover_pqmail_via_relay(&h, &id, false).await else {
            absent_or_err_domains.insert(id.domain.clone(), DnsPqmailPolicy::Error);
            continue;
        };
        match disc.policy {
            DnsPqmailPolicy::Absent => {
                absent_or_err_domains.insert(id.domain.clone(), DnsPqmailPolicy::Absent);
                h.with(|c| c.accept_pending_header(&addr, disc.policy, None))
                    .await?;
            }
            DnsPqmailPolicy::Error => {
                absent_or_err_domains.insert(id.domain.clone(), DnsPqmailPolicy::Error);
            }
            DnsPqmailPolicy::Optional | DnsPqmailPolicy::Directory => {
                if let Some(wire) = disc.bundle_bytes {
                    let _ = h.with(|c| c.accept_directory_bundle(&addr, &wire)).await;
                } else if disc.bundle_status == Some(404) {
                    h.with(|c| c.accept_pending_header(&addr, disc.policy, Some(404)))
                        .await?;
                }
            }
        }
    }
    let mut plan = h.with(|c| c.plan_recipient_groups(input)).await?;
    if !conflicted_addrs.is_empty() {
        plan.expired_pqmail
            .retain(|addr| !conflicted_addrs.contains(addr));
        plan.conflicted_pqmail = conflicted_addrs.into_iter().collect();
    }
    Ok(plan)
}

struct RelayPqmailDiscovery {
    policy: DnsPqmailPolicy,
    bundle_status: Option<u16>,
    bundle_bytes: Option<Vec<u8>>,
}

async fn discover_pqmail_via_relay<H: Hold>(
    h: &Unlocked<'_, H>,
    id: &pqmail_core::identity::MailboxIdentity,
    always_fetch_bundle: bool,
) -> Result<RelayPqmailDiscovery> {
    let mode = if always_fetch_bundle {
        "always"
    } else {
        "policy_gated"
    };
    let path = format!(
        "/v1/emails/pqmail-discover?domain={}&local_hash={}&mode={mode}",
        id.domain, id.local_hash_hex
    );
    let data = h.get(&path).await?;
    let policy = match data["policy"].as_str() {
        Some("absent") => DnsPqmailPolicy::Absent,
        Some("optional") => DnsPqmailPolicy::Optional,
        Some("directory") => DnsPqmailPolicy::Directory,
        _ => DnsPqmailPolicy::Error,
    };
    let bundle_status = data["bundle_status"]
        .as_u64()
        .and_then(|s| u16::try_from(s).ok());
    let bundle_bytes = match (bundle_status, data["bundle_b64"].as_str()) {
        (Some(200), Some(encoded)) => Some(unb64(encoded)?),
        _ => None,
    };
    Ok(RelayPqmailDiscovery {
        policy,
        bundle_status,
        bundle_bytes,
    })
}

/// A fixed-ID internal send can be retried with the original ciphertext and Sent copy.
pub(crate) struct FixedInternalDelivery<'a> {
    pub(crate) email_id: &'a str,
    pub(crate) on_before_deliver: fn(&Client, &str) -> Result<()>,
    pub(crate) previously_submitted: bool,
    pub(crate) on_rejected: fn(&Client, &str) -> Result<()>,
}

#[derive(Serialize, Deserialize)]
struct PendingInternalEmail {
    request: Json,
    sent: SentCopy,
}

#[derive(Serialize, Deserialize)]
struct SentCopy {
    meta: SentMeta,
    body: CachedEmailBody,
    post_quantum_signed: bool,
    wire_format: Option<String>,
}

impl SentCopy {
    /// Queue the remote record and make its complete body available offline in the same commit.
    /// `outbound` are the external requests a mail service took.
    fn store(&self, c: &Client, outbound: &[String]) -> Result<Json> {
        let meta = &self.meta;
        let (generation, sealed) = c.seal_vrk_email_record(VRK_EMAIL_SENT_DOMAIN, meta)?;
        let mut job = json!({
            "email_id": meta.email_id, "root_generation": generation, "ciphertext": sealed,
            "bytes": meta.bytes,
        });
        if let Some(id) = &meta.upload_id {
            job["upload_id"] = json!(id);
        }
        if !outbound.is_empty() {
            job["outbound_requests"] = json!(outbound);
        }
        let id = c.local_sent_id(&meta.email_id)?;
        // A late receipt extends an existing Sent copy. Keep the owner's
        // folder, read/star marks and any bounces already seen on that copy.
        let mut item = match c.known_email(&id)? {
            Some(mut item) => {
                if meta.message_id.is_some() {
                    item.message_id.clone_from(&meta.message_id);
                }
                item
            }
            None => sent_cache_item(c, id.clone(), &Json::Null, meta.clone())?,
        };
        item.body_cached = true;
        item.summary.post_quantum_signed = self.post_quantum_signed;
        item.summary.wire_format.clone_from(&self.wire_format);
        c.workspace.store.atomic(|_| {
            c.workspace.put_private(
                c.keys()?,
                &format!("{EMAIL_SENT_JOB_PREFIX}{}", meta.email_id),
                &job,
            )?;
            c.save_cached_email(&item)?;
            c.save_cached_email_body(&id, &self.body)
        })?;
        c.mail.archive.request(&meta.email_id);
        Ok(job)
    }
}

/// Who submits a composition once it is sealed.
enum Mode<'a> {
    /// The composer waits for the answer.
    Online,
    /// A caller with its own record of the operation.
    Fixed(FixedInternalDelivery<'a>),
    /// The delivery lane, for a message queued under this ID.
    Queued(&'a str),
}

/// Compose, verify recipients, encrypt, upload (inline or `InboxDO` `ContentDO` R2 chunks),
/// deliver internal (`POST /v1/emails/deliver`) and/or external (`POST /v1/emails/send-external`),
/// and write `VRK_g`-encrypted `SentMeta`.
///
/// The whole message is sealed in the outbox before any of it leaves. An error means that
/// no recipient got it. When an answer is lost, the reply says `pending` and the outbox
/// goes on with the same envelope.
pub async fn send_email<H: Hold>(raw_h: &H, input: ComposeEmailInput) -> Result<Json> {
    let h = Unlocked::new(raw_h).await?;
    let mut shares = Vec::new();
    let result = send_email_inner(&h, input, Mode::Online, &mut shares).await;
    // Nobody received the links of a message that never left. Without a relay
    // they expire by themselves, and the composer need not wait for that.
    if let Err(error) = &result
        && !ends_pass(error)
    {
        for share in shares {
            let _ = crate::library::link::share_revoke(&h, &share).await;
        }
    }
    result
}

/// Compose and deliver an internal `dmsg-email/1` message with a fixed `email_id` and
/// deterministic `dedup_key`, so retries after an ambiguous relay reply reconcile cleanly.
pub(crate) async fn send_email_fixed<H: Hold>(
    raw_h: &H,
    input: ComposeEmailInput,
    fixed: FixedInternalDelivery<'_>,
) -> Result<FixedSendOutcome> {
    validate_email_id(fixed.email_id)?;
    let h = Unlocked::new(raw_h).await?;
    let key = fixed_delivery_key(fixed.email_id);
    if let Some(pending) = h
        .with(|c| c.workspace.private::<PendingInternalEmail>(c.keys()?, &key))
        .await?
    {
        if !within_dedup_replay_window(pending.sent.meta.date_ms, now_ms()) {
            return Ok(FixedSendOutcome::ReplayExpired);
        }
        deliver_fixed_email(&h, &fixed, &pending, false).await?;
        return Ok(FixedSendOutcome::Sent);
    }
    // Older clients recorded submission without retaining its ciphertext or timestamp.
    if fixed.previously_submitted {
        return Ok(FixedSendOutcome::ReplayExpired);
    }
    send_email_inner(&h, input, Mode::Fixed(fixed), &mut Vec::new()).await?;
    Ok(FixedSendOutcome::Sent)
}

async fn send_email_inner<H: Hold>(
    h: &Unlocked<'_, H>,
    mut input: ComposeEmailInput,
    mode: Mode<'_>,
    shares: &mut Vec<String>,
) -> Result<Json> {
    let queued = match mode {
        Mode::Queued(id) => Some(id),
        _ => None,
    };
    // What the editor gets back if every recipient refuses. The bytes of loose
    // files stay in the sealed copy.
    let mut composition = matches!(mode, Mode::Online).then(|| {
        let files = std::mem::take(&mut input.attachments);
        let names = files.iter().map(|file| ComposeAttachmentInput {
            filename: file.filename.clone(),
            content_type: file.content_type.clone(),
            data_b64: String::new(),
        });
        let composition = ComposeEmailInput {
            attachments: names.collect(),
            ..input.clone()
        };
        input.attachments = files;
        composition
    });
    let mut input = resolve_compose_input(input)?;
    let recipient_count = input
        .to
        .iter()
        .chain(&input.cc)
        .chain(&input.bcc)
        .filter(|address| !address.trim().is_empty())
        .count();
    ensure_valid(
        (1..=MAX_EMAIL_RECIPIENTS).contains(&recipient_count),
        "recipients",
    )?;

    let preview = plan_email_send(h, &input).await?;
    let (plan, delivery_keys) = h
        .with(|c| {
            let plan = c.authorize_email_plan(&input, &preview)?;
            let mut keys = BTreeMap::new();
            for raw in plan.pqmail_verified.iter().chain(&plan.pqmail_tofu) {
                let smtp = pqmail::recipient_smtp(raw).ok_or(Error::IntegrityFailed)?;
                keys.insert(raw.clone(), c.pqmail_delivery_key(&smtp)?);
            }
            Ok((plan, keys))
        })
        .await?;
    if let Some(composition) = &mut composition {
        composition.delivery_plan_id = Some(plan.delivery_plan_id.clone());
    }
    let mut pqmail_targets = [Vec::new(), Vec::new(), Vec::new()];
    let mut safety_accounts = BTreeSet::new();
    // Partition recipients into internal dMsg accounts vs external SMTP addresses.
    let mut resolved_accounts: Vec<(String, AccountId)> = Vec::new();
    let mut seen_accounts: BTreeSet<AccountId> = BTreeSet::new();
    let mut external_to: Vec<String> = Vec::new();
    let mut external_cc: Vec<String> = Vec::new();
    let mut external_bcc: Vec<String> = Vec::new();
    let explicit_from = input
        .from_address
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(crate::contacts::normalize_external_email)
        .transpose()?;
    let is_privacy_alias = pqmail::is_privacy_alias(explicit_from.as_deref());
    let local_contacts = h.with(|c| c.contacts_list(false)).await?;
    let mut pins: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for link in local_contacts
        .iter()
        .filter_map(|entry| entry.record.dmsg.as_ref())
    {
        if let Some(handle) = link.pinned_handle.as_deref() {
            pins.entry(handle).or_default().insert(&link.account_id);
        }
    }
    let mut handle_owners = BTreeMap::new();

    // Native mail keeps stable addresses for subsequent replies, including on devices
    // that have no contact record for a handle's original owner.
    let mut headers = [input.to.clone(), input.cc.clone(), input.bcc.clone()];
    for (bucket, list) in headers.iter_mut().enumerate() {
        for raw in list {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let target = delivery_keys.get(trimmed);
            let use_pqmail = target.is_some();
            if let Some(target) = target {
                pqmail_targets[bucket].push(target.clone());
            }
            if is_external_email_address(trimmed)
                || (is_privacy_alias && trimmed.contains('@') && !trimmed.starts_with('@'))
            {
                if use_pqmail {
                    continue;
                }
                let norm = crate::contacts::normalize_external_email(trimmed)
                    .map_err(|_| dmsg_types::invalid("EMAIL_RECIPIENT_INVALID"))?;
                match bucket {
                    0 => external_to.push(norm),
                    1 => external_cc.push(norm),
                    _ => external_bcc.push(norm),
                }
                continue;
            }
            let lower = trimmed.to_ascii_lowercase();
            let acc = if let Some(acc) = parse_account_recipient(&lower) {
                acc
            } else {
                let handle = extract_dmsg_handle_candidate(trimmed)
                    .or_else(|| pins.contains_key(lower.as_str()).then_some(lower))
                    .ok_or_else(|| dmsg_types::invalid("EMAIL_RECIPIENT_INVALID"))?;
                let pinned = pins
                    .get(handle.as_str())
                    .filter(|_| !input.confirm_safety_warnings);
                ensure(
                    pinned.is_none_or(|owners| owners.len() == 1),
                    outbox::handle_changed(),
                )?;
                let owner = crate::handle::resolve(h, &handle)
                    .await?
                    .ok_or_else(|| dmsg_types::invalid("EMAIL_RECIPIENT_NOT_FOUND"))?
                    .owner_account;
                ensure(
                    pinned.is_none_or(|owners| owners.contains(owner.to_string().as_str())),
                    outbox::handle_changed(),
                )?;
                handle_owners.insert(handle, owner.to_string());
                owner
            };
            safety_accounts.insert(acc);
            if !use_pqmail {
                if seen_accounts.insert(acc) {
                    resolved_accounts.push((trimmed.to_string(), acc));
                }
                *raw = acc.to_string();
            }
        }
    }

    let has_internal = !resolved_accounts.is_empty();
    let has_plaintext =
        !external_to.is_empty() || !external_cc.is_empty() || !external_bcc.is_empty();
    let has_pqmail = pqmail_targets.iter().any(|group| !group.is_empty());
    let has_external = has_plaintext || has_pqmail;
    ensure_valid(
        input.structured_parts.is_empty() || (has_pqmail && !has_plaintext && !has_internal),
        "structured parts require PQMail for every recipient",
    )?;
    ensure_valid(has_internal || has_external, "recipients")?;
    ensure_valid(
        !matches!(mode, Mode::Fixed(_)) || (resolved_accounts.len() == 1 && !has_external),
        "fixed delivery requires one internal recipient",
    )?;

    // Resolve the identity selected by the composer before delivering to anyone.
    let from_address = match (explicit_from, has_external) {
        (Some(address), _) => Some(address),
        (None, true) => Some(
            match first_v1_handle_address(&crate::handle::mine(h).await?) {
                Some(address) => address,
                None => return Err(missing_outbound_sender_error(h).await),
            },
        ),
        (None, false) => None,
    };
    ensure_valid(
        !(is_privacy_alias && has_internal),
        "privacy aliases require SMTP recipients",
    )?;
    if let Some(expires_in) = input.cloud_attachment_expires_in_ms {
        ensure_valid(
            (1..=crate::library::link::LINK_MAX_MS).contains(&expires_in),
            "cloud_attachment_expires_in_ms",
        )?;
    }

    let mut weakest_pq = !has_plaintext;
    let mut verified_recipients = Vec::new();
    // What a later attempt checks its recipients against.
    let mut observed_accounts = BTreeMap::new();
    let mut observed_pins = BTreeMap::new();
    if !safety_accounts.is_empty() {
        // Fetch certified security snapshots and verify recipient keys + contact safety warnings
        // before publishing any encrypted ShareDO cloud attachments.
        let account_ids: Vec<AccountId> = safety_accounts.iter().copied().collect();
        let peer_sec_map: BTreeMap<AccountId, crate::account::Security> =
            peers_security(h, &account_ids).await?.into_iter().collect();

        for acc in &safety_accounts {
            let id = acc.to_string();
            let pin = local_contacts
                .iter()
                .filter_map(|e| e.record.dmsg.as_ref())
                .find(|link| link.account_id == id)
                .and_then(|link| link.pinned_handle.as_ref());
            if !input.confirm_safety_warnings
                && let Some(pin) = pin
                && !handle_owners.contains_key(pin)
            {
                let owner = crate::handle::resolve(h, pin)
                    .await?
                    .ok_or(Error::NotFound)?
                    .owner_account;
                handle_owners.insert(pin.clone(), owner.to_string());
            }
            let owner = pin
                .and_then(|pin| handle_owners.get(pin))
                .map(String::as_str);
            let reset = peer_sec_map
                .get(acc)
                .and_then(|s| s.pq.as_ref())
                .and_then(|p| p.content_root_reset_generation);
            let report = h
                .with(|c| {
                    let report = c.check_contact_safety(&id, owner, reset)?;
                    if let Some(job_id) = queued {
                        outbox::check_before_upload(c, job_id, &id, pin, reset, &report)?;
                    }
                    Ok(report)
                })
                .await?;
            outbox::recipient_verdict(&report, input.confirm_safety_warnings)?;
            if let Some(pin) = pin {
                observed_pins.insert(id.clone(), pin.clone());
            }
            if let Some((typed, _)) = resolved_accounts.iter().find(|(_, to)| to == acc) {
                observed_accounts.insert(typed.clone(), (id, Some(reset.unwrap_or_default())));
            }
        }

        // Fetch and verify every recipient's Tag 98 EmailKeyDescriptor against certified security!
        verified_recipients.reserve(resolved_accounts.len());
        let relay = h.with(|c| Ok(c.relay())).await?;
        for (_, acc) in &resolved_accounts {
            let peer_sec = peer_sec_map
                .get(acc)
                .ok_or_else(|| dmsg_types::invalid("EMAIL_RECIPIENT_NOT_FOUND"))?;
            let desc_json = public_email_key(&relay, acc)
                .await?
                .ok_or_else(|| dmsg_types::invalid("EMAIL_RECIPIENT_KEY_MISSING"))?;
            let verified = verified_public_key(&desc_json, peer_sec)?;
            weakest_pq &= verified.pq_effective && verified.post_quantum_signed;
            verified_recipients.push((*acc, verified));
        }
    }

    // Resolve inline and library attachments, automatically converting 25–100 MiB files (or
    // files overflowing the native email / external control budget) into encrypted ShareDO links.
    let (mut attachments, mut native_library_files, mut cloud_attachments) =
        resolve_compose_attachments(h, &mut input, has_external, false, queued.is_some(), shares)
            .await?;

    let mut external_requests = Vec::new();
    let mut signed_message_id = None;
    if has_external {
        let from_addr = from_address.as_deref().ok_or(Error::IntegrityFailed)?;
        // The relay needs a To and writes it into the header every recipient sees. A Cc is
        // visible anyway and may stand in; a Bcc never may, so Bcc-only mail goes one copy
        // per address.
        let batches = if !external_to.is_empty() {
            vec![(external_to, external_cc, external_bcc)]
        } else if !external_cc.is_empty() {
            let to = external_cc.drain(..1).collect();
            vec![(to, external_cc, external_bcc)]
        } else {
            external_bcc
                .into_iter()
                .map(|addr| (vec![addr], Vec::new(), Vec::new()))
                .collect()
        };

        // Decision #3: attach Profile 0 PQMail-Key header by default for regular addresses;
        // privacy aliases opt out unless explicitly enabled.
        let pqmail_key_header =
            if should_attach_pqmail_key_header(is_privacy_alias, input.include_pqmail_key_header) {
                h.with(|c| {
                    match c.export_pqmail_key_bundle(
                        from_addr,
                        PQMAIL_DEFAULT_BUNDLE_TTL_SECS,
                        None,
                        &[],
                    ) {
                        Ok(bundle) => bundle.outbound_header().map(Some),
                        // Ordinary SMTP also supports accounts without a key ring and non-PQMail From addresses.
                        Err(Error::NotFound | Error::InvalidInput(_))
                            if !has_pqmail && input.include_pqmail_key_header != Some(true) =>
                        {
                            Ok(None)
                        }
                        Err(err) => Err(err),
                    }
                })
                .await?
            } else {
                None
            };

        loop {
            let mut external_input = ComposeEmailInput {
                attachments: attachments
                    .iter()
                    .map(|a| {
                        Ok(ComposeAttachmentInput {
                            filename: a.filename.clone(),
                            content_type: a.content_type.clone(),
                            data_b64: a.data_b64.clone().ok_or(Error::IntegrityFailed)?,
                        })
                    })
                    .collect::<Result<_>>()?,
                library_attachments: Vec::new(),
                cloud_attachments: cloud_attachments.clone(),
                ..input.clone()
            };
            let prepared = h.with(|c| {
                let mut requests = Vec::new();
                let mut inner_id = None;
                if has_pqmail {
                    let copies = c.pqmail_outbound_copies(&external_input, from_addr, is_privacy_alias, &pqmail_targets, pqmail_key_header.as_deref())?;
                    inner_id = copies.first().map(|copy| copy.message_id.clone());
                    for copy in copies {
                        ensure_valid(copy.raw_eml.len() <= EMAIL_EXTERNAL_MIME_LIMIT, TOO_LARGE)?;
                        let mut request = json!({"from_address": from_addr, "to": copy.recipients, "raw_mime_b64": b64(copy.raw_eml.as_bytes())});
                        if is_privacy_alias { request["allow_alias_pqmail"] = json!(true); }
                        requests.push((copy.recipients, request));
                    }
                }
                for (to, cc, bcc) in &batches {
                    let request = mime::outbound_request(&external_input, from_addr, is_privacy_alias, to, cc, bcc, pqmail_key_header.as_deref())?;
                    requests.push((to.iter().chain(cc).chain(bcc).cloned().collect(), request));
                }
                Ok((requests, inner_id))
            }).await;
            match prepared {
                Ok((requests, inner_id)) => {
                    external_requests = requests;
                    signed_message_id = inner_id;
                    break;
                }
                Err(Error::InvalidInput(reason))
                    if queued.is_none() && reason == TOO_LARGE && !attachments.is_empty() =>
                {
                    // Promote the largest remaining attachment once, preserving its original library version.
                    let idx = attachments
                        .iter()
                        .enumerate()
                        .max_by_key(|(_, a)| a.size)
                        .unwrap()
                        .0;
                    let library_file = native_library_files.remove(idx);
                    attachments.remove(idx);
                    let mut promoted = ComposeEmailInput {
                        attachments: Vec::new(),
                        library_attachments: Vec::new(),
                        cloud_attachments: Vec::new(),
                        ..input.clone()
                    };
                    if let Some(file) = library_file {
                        promoted.library_attachments.push(file);
                    } else {
                        promoted
                            .attachments
                            .push(external_input.attachments.remove(idx));
                    }
                    let (_, _, links) =
                        resolve_compose_attachments(h, &mut promoted, true, true, false, shares)
                            .await?;
                    cloud_attachments.extend(links);
                }
                Err(err) => return Err(err),
            }
        }
    }

    let email_id = match &mode {
        Mode::Online => random_hex(),
        Mode::Fixed(fixed) => fixed.email_id.to_owned(),
        Mode::Queued(id) => (*id).to_owned(),
    };
    let date_ms = now_ms();
    let sender_label = from_address
        .clone()
        .unwrap_or_else(|| h.account.to_string());

    let [to, cc, bcc] = headers;
    // Sign daily dmsg/email-sig/1 and encrypt payload under random 32-byte MEK (for internal delivery & SentMeta).
    let (_, (mut payload, mek, ciphertext, sender_pq_signed)) = h
        .signed(|c| {
            let mut payload = EmailPayload {
                v: 1,
                email_id: email_id.clone(),
                from: sender_label.clone(),
                to: to.clone(),
                cc: cc.clone(),
                subject: input.subject.clone(),
                text: input.text.clone(),
                html: input.html.clone(),
                date_ms,
                in_reply_to: input.in_reply_to.clone(),
                thread_id: input.thread_id.clone(),
                structured_parts: input.structured_parts.clone(),
                attachments: attachments.clone(),
                cloud_attachments: cloud_attachments.clone(),
                email_sig: None,
                pq_sig_pub: None,
            };
            let (sig_b64, pq_pub_b64) = c.sign_email_payload(&payload)?;
            let security = c.fresh_state().ok_or(Error::PolicyStale)?;
            let commitment = security
                .pq_commitments
                .get(&c.device_id()?)
                .and_then(|k| k.sig_digest);
            let pq_signed = match (pq_pub_b64.as_deref(), commitment) {
                (Some(key), Some(expected)) => {
                    ensure(
                        crate::pqc::pq_sig_key_digest(crate::pqc::MLDSA65_SUITE, &unb64(key)?)
                            == expected,
                        Error::IntegrityFailed,
                    )?;
                    true
                }
                (None, Some(_)) => return Err(Error::RekeyRequired),
                _ => false,
            };
            payload.email_sig = Some(sig_b64);
            payload.pq_sig_pub = pq_pub_b64;
            let (mek, ciphertext) = c.encrypt_email_payload(&payload)?;
            Ok((payload, mek, ciphertext, pq_signed))
        })
        .await?;

    ensure(ciphertext.len() <= MAX_EMAIL_NATIVE_BYTES, too_large())?;

    let (security_tier, pq_effective) = h
        .with(|c| {
            let pq_effective = !has_plaintext
                && (!has_internal
                    || (weakest_pq
                        && sender_pq_signed
                        && c.email_root_is_pq(c.roots()?.generation)));
            let security_tier = if has_plaintext {
                EmailSecurityTier::ExternalTls
            } else if has_pqmail && pq_effective {
                if !plan.pqmail_tofu.is_empty() {
                    EmailSecurityTier::PqmailE2eeTofu
                } else {
                    EmailSecurityTier::PqmailE2eeVerified
                }
            } else if pq_effective {
                EmailSecurityTier::DmsgE2eePq
            } else {
                EmailSecurityTier::DmsgE2eeClassic
            };
            Ok((security_tier, pq_effective))
        })
        .await?;

    // The sender's own encrypted copy is stored before anyone accepts the message.
    let inline = ciphertext.len() <= MAX_EMAIL_INLINE_BYTES;
    let (upload_id, stored_bytes) = if inline {
        (None, ciphertext.len() as u64)
    } else {
        let (id, bytes) = upload_email_ciphertext(h, &h.account, &email_id, &ciphertext).await?;
        (Some(id), bytes)
    };

    let internal = if has_internal {
        // Wrap per-recipient MEK with X-Wing bound to (recipient, email_id, email_key_gen).
        let mut recipient_envelopes = Vec::with_capacity(verified_recipients.len());
        for (acc, verified) in &verified_recipients {
            let acc_str = acc.to_string();
            let wrapped = Client::wrap_email_mek(
                &verified.payload.email_xwing_pub,
                &acc_str,
                &email_id,
                verified.payload.email_key_gen,
                &mek,
            )?;
            let mut entry = json!({
                "recipient": acc_str,
                "email_key_gen": verified.payload.email_key_gen,
                "wrapped_mek": wrapped,
            });
            if let Some(ref inv) = input.invitation {
                entry["invitation"] = Json::String(inv.clone());
            }
            recipient_envelopes.push(entry);
        }
        let account = h.account.to_string();
        let dedup_source = match &mode {
            Mode::Fixed(fixed) => fixed.email_id.to_owned(),
            _ => hex::encode(*sha256(&ciphertext)),
        };
        let mut request = json!({
            "email_id": email_id,
            "dedup_key": hex::encode(*email_dedup_key(&account, "dmsg_internal", &account, &dedup_source)),
            "bytes": stored_bytes,
            "recipients": recipient_envelopes,
        });
        match &upload_id {
            Some(id) => request["source_upload_id"] = json!(id),
            None => request["inline_ciphertext"] = json!(b64(&ciphertext)),
        }
        Some(request)
    } else {
        None
    };

    let mut meta = Client::build_sent_meta(
        &payload,
        bcc,
        &mek,
        upload_id,
        stored_bytes,
        security_tier,
        pq_effective,
        signed_message_id,
    );
    meta.inline_ciphertext = inline.then(|| ByteBuf::from(ciphertext));
    let sent = SentCopy {
        meta,
        body: CachedEmailBody::from_payload(&mut payload),
        post_quantum_signed: !has_plaintext && sender_pq_signed,
        wire_format: if has_pqmail && !has_internal && !has_plaintext {
            Some("pqmail/1".into())
        } else {
            (!has_external).then(|| "dmsg-email/1".into())
        },
    };

    match mode {
        Mode::Online => {
            let approved = outbox::Approved {
                input: composition.ok_or(Error::IntegrityFailed)?,
                accounts: observed_accounts,
                pins: observed_pins,
            };
            let _online = h
                .with(|c| {
                    let online = lanes::Online::new(&c.mail, &email_id);
                    outbox::prepare(
                        c,
                        &email_id,
                        Some(approved),
                        sent,
                        internal,
                        external_requests,
                    )?;
                    Ok(online)
                })
                .await?;
            outbox::deliver_online(h, &email_id).await
        }
        Mode::Fixed(fixed) => {
            let pending = PendingInternalEmail {
                request: internal.ok_or(Error::IntegrityFailed)?,
                sent,
            };
            deliver_fixed_email(h, &fixed, &pending, true).await
        }
        Mode::Queued(id) => {
            h.with(|c| outbox::prepare(c, id, None, sent, internal, external_requests))
                .await?;
            Ok(Json::Null)
        }
    }
}

pub(crate) fn fixed_delivery_key(id: &str) -> String {
    format!("{EMAIL_FIXED_PREFIX}{id}")
}

/// A retry signs a fresh relay command around exactly the same delivery payload.
async fn deliver_fixed_email<H: Hold>(
    h: &Unlocked<'_, H>,
    fixed: &FixedInternalDelivery<'_>,
    pending: &PendingInternalEmail,
    prepare: bool,
) -> Result<Json> {
    let id = fixed.email_id;
    let key = fixed_delivery_key(id);
    let nonce = Hash::new(crate::crypto::random_id());
    let (relay, request) = h
        .signed(|c| {
            let request = c.signed_post(
                "/v1/emails/deliver",
                CMD_EMAIL_DELIVER,
                &pending.request,
                &nonce,
            )?;
            if prepare {
                c.workspace.store.atomic(|_| {
                    c.workspace.put_private(c.keys()?, &key, pending)?;
                    (fixed.on_before_deliver)(c, id)
                })?;
            }
            Ok(request)
        })
        .await?;
    let mut receipt_missed = false;
    let delivery = relay.send(request).await.and_then(|reply| {
        let [row] = reply["results"]
            .as_array()
            .ok_or(Error::IntegrityFailed)?
            .as_slice()
        else {
            return Err(Error::IntegrityFailed);
        };
        ensure(
            row["recipient"] == pending.request["recipients"][0]["recipient"],
            Error::IntegrityFailed,
        )?;
        if row["ok"] == false {
            let code = row["code"].as_str().unwrap_or_default();
            // The recipient checks its dedup receipt before validating the receiving key.
            receipt_missed = matches!(code, "REKEY_REQUIRED" | "NOT_FOUND")
                && within_dedup_replay_window(pending.sent.meta.date_ms, now_ms());
            return Err(crate::cloud::relay_error(
                code,
                row["message"].as_str().unwrap_or_default(),
            ));
        }
        ensure(
            row["ok"] == true && row["email_id"] == id,
            Error::IntegrityFailed,
        )?;
        Ok(reply)
    });
    let reply = match delivery {
        Ok(reply) => reply,
        Err(error) => {
            // An unavailable recipient backend or malformed/lost reply can follow acceptance.
            if (!fixed.previously_submitted || receipt_missed)
                && matches!(
                    error,
                    Error::NotFound
                        | Error::Forbidden
                        | Error::QuotaExceeded
                        | Error::RekeyRequired
                        | Error::PolicyStale
                        | Error::AuthRequired
                        | Error::DeviceNotApproved
                        | Error::InvalidInput(_)
                )
            {
                h.with(|c| {
                    c.workspace.store.atomic(|_| {
                        (fixed.on_rejected)(c, id)?;
                        c.workspace.delete_private(&key)
                    })
                })
                .await?;
            }
            return Err(error);
        }
    };
    let job = h
        .with(|c| {
            c.workspace.store.atomic(|_| {
                let job = pending.sent.store(c, &[])?;
                c.workspace.delete_private(&key)?;
                Ok(job)
            })
        })
        .await?;
    let _ = post_sent_meta(h, id, &job).await;
    Ok(json!({"email_id": id, "delivery": reply}))
}

fn compose_base_size(input: &ComposeEmailInput) -> usize {
    input
        .subject
        .len()
        .saturating_add(input.text.len())
        .saturating_add(input.html.as_deref().map_or(0, str::len))
        .saturating_add(input.cloud_attachments.len().saturating_mul(256))
}

async fn resolve_compose_attachments<H: Hold>(
    h: &Unlocked<'_, H>,
    input: &mut ComposeEmailInput,
    has_external: bool,
    force_cloud: bool,
    native_only: bool,
    shares: &mut Vec<String>,
) -> Result<(
    Vec<EmailAttachment>,
    Vec<Option<ComposeLibraryAttachmentInput>>,
    Vec<CloudAttachmentRef>,
)> {
    struct RawResolved {
        filename: String,
        content_type: String,
        data_b64: String,
        raw: Vec<u8>,
    }

    struct LibraryResolved {
        file: String,
        version: String,
        filename: String,
        content_type: String,
        size: u64,
        sha256: String,
        local: bool,
        has_backup: bool,
    }

    let mut raw_items = Vec::with_capacity(input.attachments.len());
    for att in std::mem::take(&mut input.attachments) {
        ensure_valid(!att.filename.trim().is_empty(), "filename")?;
        let raw = unb64(&att.data_b64)?;
        ensure(
            raw.len() as u64 <= EMAIL_CLOUD_ATTACHMENT_MAX_BYTES,
            too_large(),
        )?;
        raw_items.push(RawResolved {
            filename: att.filename,
            content_type: att.content_type,
            data_b64: att.data_b64,
            raw,
        });
    }

    let library_items: Vec<LibraryResolved> = if input.library_attachments.is_empty() {
        Vec::new()
    } else {
        let reqs = input.library_attachments.clone();
        h.with(|c| {
            let mut out = Vec::with_capacity(reqs.len());
            for item in &reqs {
                let (_, version_rec, manifest) =
                    c.library_manifest(&item.file, item.version.as_deref())?;
                ensure(
                    manifest.size <= EMAIL_CLOUD_ATTACHMENT_MAX_BYTES,
                    too_large(),
                )?;
                out.push(LibraryResolved {
                    file: manifest.id,
                    version: manifest.version,
                    filename: manifest.name,
                    content_type: manifest.mime,
                    size: manifest.size,
                    sha256: manifest.sha256,
                    local: version_rec.local,
                    has_backup: version_rec.backup.is_some(),
                });
            }
            Ok(out)
        })
        .await?
    };

    let mut sizes = Vec::with_capacity(raw_items.len() + library_items.len());
    for item in &raw_items {
        sizes.push(item.raw.len() as u64);
    }
    for item in &library_items {
        sizes.push(item.size);
    }
    let base_payload_bytes = compose_base_size(input);
    let mut modes = plan_attachment_modes(&sizes, base_payload_bytes, has_external)?;

    if force_cloud {
        modes.fill(AttachmentDeliveryMode::Cloud);
    }

    // Cloud-only library files (chunks freed locally but backed up) always publish via ShareDO
    // so `share_link` streams their backup directly into a fresh encrypted edition.
    for (idx, item) in library_items.iter().enumerate() {
        if !item.local {
            ensure(item.has_backup, Error::RecoveryIncomplete)?;
            modes[raw_items.len() + idx] = AttachmentDeliveryMode::Cloud;
        }
    }

    if native_only {
        ensure_valid(
            modes
                .iter()
                .all(|mode| matches!(mode, AttachmentDeliveryMode::Native)),
            "review cloud attachment online",
        )?;
    }

    let terms = crate::library::link::LinkTerms {
        expires_in_ms: input.cloud_attachment_expires_in_ms,
        max_downloads: 0,
        password: None,
        show_profile: false,
    };

    let mut native_attachments = Vec::new();
    let mut native_library_files = Vec::new();
    let mut cloud_attachments = input.cloud_attachments.clone();

    let loose = raw_items.len();
    for (item, mode) in raw_items.into_iter().zip(modes.iter().copied()) {
        match mode {
            AttachmentDeliveryMode::Native => {
                native_library_files.push(None);
                native_attachments.push(EmailAttachment {
                    filename: item.filename,
                    content_type: item.content_type,
                    size: item.raw.len() as u64,
                    sha256: hex::encode(*sha256(&item.raw)),
                    data_b64: Some(item.data_b64),
                });
            }
            AttachmentDeliveryMode::Cloud => {
                let sha_hex = hex::encode(*sha256(&item.raw));
                let size = item.raw.len() as u64;
                let imported =
                    crate::library::import::bytes(h, &item.filename, &item.raw, "root").await?;
                let link = crate::library::link::share_link(
                    h,
                    &imported.file.id,
                    Some(&imported.version),
                    terms,
                    &mut |_, _, _| {},
                )
                .await?;
                shares.push(link.share_id);
                cloud_attachments.push(CloudAttachmentRef {
                    filename: item.filename,
                    content_type: item.content_type,
                    size,
                    sha256: sha_hex,
                    share_url: link.url.ok_or(Error::IntegrityFailed)?,
                    expires_at: link.expires_at,
                });
            }
        }
    }

    for (item, mode) in library_items
        .into_iter()
        .zip(modes[loose..].iter().copied())
    {
        match mode {
            AttachmentDeliveryMode::Native => {
                let bytes = crate::library::reading::saved_attachment_bytes(
                    h,
                    &item.file,
                    &item.version,
                    EMAIL_CLOUD_ATTACHMENT_THRESHOLD as u64,
                )
                .await?;
                native_library_files.push(Some(ComposeLibraryAttachmentInput {
                    file: item.file,
                    version: Some(item.version),
                }));
                native_attachments.push(EmailAttachment {
                    filename: item.filename.clone(),
                    content_type: item.content_type.clone(),
                    size: bytes.len() as u64,
                    sha256: item.sha256,
                    data_b64: Some(b64(&bytes)),
                });
            }
            AttachmentDeliveryMode::Cloud => {
                let link = crate::library::link::share_link(
                    h,
                    &item.file,
                    Some(&item.version),
                    terms,
                    &mut |_, _, _| {},
                )
                .await?;
                shares.push(link.share_id);
                cloud_attachments.push(CloudAttachmentRef {
                    filename: item.filename,
                    content_type: item.content_type,
                    size: item.size,
                    sha256: item.sha256,
                    share_url: link.url.ok_or(Error::IntegrityFailed)?,
                    expires_at: link.expires_at,
                });
            }
        }
    }

    Ok((native_attachments, native_library_files, cloud_attachments))
}

/// Best-effort upload of a locally queued `SentMeta` record after a confirmed delivery.
pub(crate) async fn flush_sent_meta_job<H: Hold>(h: &Unlocked<'_, H>, email_id: &str) {
    let key = format!("{EMAIL_SENT_JOB_PREFIX}{email_id}");
    let job = h
        .with(|c| c.workspace.private::<Json>(c.keys()?, &key))
        .await
        .ok()
        .flatten();
    if let Some(job) = job {
        let _ = post_sent_meta(h, email_id, &job).await;
    }
}

/// Between two looks for the receipt of an external recipient.
const RECEIPT_WAIT_MS: u64 = 30_000;
/// Local bookkeeping of a Sent copy job, never part of the relay's record.
const JOB_ATTEMPTS: &str = "attempts";
const JOB_ERROR: &str = "error";
const JOB_RETRY_AT: &str = "retry_at";

/// Store a sealed `SentMeta` with the relay and drop its local retry job.
/// `Error::Pending` means that no relay has confirmed the message yet.
async fn post_sent_meta<H: Hold>(
    h: &Unlocked<'_, H>,
    email_id: &str,
    payload: &Json,
) -> Result<Vec<(String, Json)>> {
    let mut wire = payload.clone();
    let fields = wire.as_object_mut().ok_or(Error::IntegrityFailed)?;
    for local in [JOB_ATTEMPTS, JOB_ERROR, JOB_RETRY_AT] {
        fields.remove(local);
    }
    // Builds before 2026-12-24 kept unanswered external sends here instead of in the outbox.
    let pending: Vec<String> = fields
        .remove("pending_receipts")
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| Error::IntegrityFailed)?
        .unwrap_or_default();
    let awaiting = fields.remove("awaiting_acceptance") == Some(Json::Bool(true));
    let mut synced = fields.remove("sent_synced") == Some(Json::Bool(true));
    let mut confirmed = Vec::new();
    let mut remaining = Vec::new();
    for id in pending {
        validate_email_id(&id)?;
        // A stored receipt confirms acceptance; a standby relay may not report a Message-ID.
        match h
            .get(&format!("/v1/inboxes/{}/outbound-receipts/{id}", h.account))
            .await
        {
            Ok(receipt) => confirmed.push((id, receipt)),
            Err(_) => remaining.push(id),
        }
    }
    if awaiting && confirmed.is_empty() {
        return Err(Error::Pending);
    }
    if let Some(mid) = confirmed
        .iter()
        .find_map(|(_, receipt)| receipt["message_id"].as_str())
    {
        let updated = h
            .with(|c| {
                let mut meta: SentMeta = c.open_vrk_email_record(
                    VRK_EMAIL_SENT_DOMAIN,
                    wire["root_generation"]
                        .as_u64()
                        .ok_or(Error::IntegrityFailed)?,
                    wire["ciphertext"].as_str().ok_or(Error::IntegrityFailed)?,
                )?;
                if meta.message_id.is_some() {
                    return Ok(None);
                }
                meta.message_id = Some(mid.to_owned());
                let local = c.local_sent_id(email_id)?;
                if let Some(mut item) = c.load_cached_email(&local)? {
                    item.message_id = Some(mid.to_owned());
                    c.save_cached_email(&item)?;
                }
                c.seal_vrk_email_record(VRK_EMAIL_SENT_DOMAIN, &meta)
                    .map(Some)
            })
            .await?;
        if let Some((generation, ciphertext)) = updated {
            wire["root_generation"] = json!(generation);
            wire["ciphertext"] = json!(ciphertext);
            synced = false;
        }
    }
    if !synced {
        post_signed_command(
            h,
            &format!("/v1/inboxes/{}/emails-sent", h.account),
            CMD_EMAIL_SENT,
            &wire,
        )
        .await?;
    }
    h.with(|c| {
        let key = format!("{EMAIL_SENT_JOB_PREFIX}{email_id}");
        // Delivery can add another request ID while this archive is in flight.
        // Only acknowledge the version that was actually uploaded.
        if c.workspace.private::<Json>(c.keys()?, &key)?.as_ref() != Some(payload) {
            return Ok(());
        }
        if remaining.is_empty() {
            let id = c.local_sent_id(email_id)?;
            c.workspace.store.atomic(|_| {
                c.workspace.delete_private(&key)?;
                c.confirm_body_source(&id, wire["upload_id"].as_str())
            })?;
            Ok(())
        } else {
            wire["pending_receipts"] = json!(remaining);
            wire["sent_synced"] = json!(true);
            wire[JOB_RETRY_AT] = json!(now_ms().saturating_add(RECEIPT_WAIT_MS));
            c.workspace.put_private(c.keys()?, &key, &wire)
        }
    })
    .await?;
    Ok(confirmed)
}

/// Store every Sent copy the relay does not hold yet. A copy it refuses waits
/// on its own; only a failure all of them share ends the pass.
pub(super) async fn archive_sent<H: Hold>(
    h: &Unlocked<'_, H>,
    requests: &lanes::Requests,
) -> Result<MailPass> {
    let mut pass = MailPass::default();
    let mut cursor = Some(String::new());
    while let Some(after) = cursor {
        let (rows, next) = h
            .with(|c| {
                c.workspace
                    .readable_after::<Json>(c.keys()?, EMAIL_SENT_JOB_PREFIX, &after, 32)
            })
            .await?;
        cursor = next;
        for (name, mut job) in rows {
            let id = &name[EMAIL_SENT_JOB_PREFIX.len()..];
            if !requests.automatic() && !requests.named(id) {
                continue;
            }
            let retry_at = job[JOB_RETRY_AT].as_u64().unwrap_or(0);
            if retry_at > now_ms() {
                pass.wait(retry_at);
                continue;
            }
            let mut result = post_sent_meta(h, id, &job).await;
            // The root changed since this copy was sealed. Seal it again, once.
            if result == Err(Error::RekeyRequired)
                && let Some(renewed) = h.with(|c| c.reseal_sent_copy(&name, &job)).await?
            {
                job = renewed;
                result = post_sent_meta(h, id, &job).await;
            }
            match result {
                Ok(confirmed) => {
                    pass.changed |= !confirmed.is_empty();
                    let left = h
                        .with(|c| c.workspace.private::<Json>(c.keys()?, &name))
                        .await?;
                    if let Some(at) = left.and_then(|job| job[JOB_RETRY_AT].as_u64()) {
                        pass.wait(at);
                    }
                }
                Err(error) => {
                    if let Some(at) = h
                        .with(|c| c.sent_copy_failed(&name, &job, &error, now_ms()))
                        .await?
                    {
                        pass.wait(at);
                        if ends_pass(&error) {
                            return Ok(pass);
                        }
                    }
                }
            }
        }
    }
    Ok(pass)
}

impl Client {
    fn reseal_sent_copy(&self, name: &str, job: &Json) -> Result<Option<Json>> {
        let sealed = job["root_generation"]
            .as_u64()
            .ok_or(Error::IntegrityFailed)?;
        if sealed == self.roots()?.generation
            || self.workspace.private::<Json>(self.keys()?, name)?.as_ref() != Some(job)
        {
            return Ok(None);
        }
        let meta: SentMeta = self.open_vrk_email_record(
            VRK_EMAIL_SENT_DOMAIN,
            sealed,
            job["ciphertext"].as_str().ok_or(Error::IntegrityFailed)?,
        )?;
        let (generation, ciphertext) = self.seal_vrk_email_record(VRK_EMAIL_SENT_DOMAIN, &meta)?;
        let mut job = job.clone();
        job["root_generation"] = json!(generation);
        job["ciphertext"] = json!(ciphertext);
        self.workspace.put_private(self.keys()?, name, &job)?;
        Ok(Some(job))
    }

    /// When a refused Sent copy goes again, or `None` once it is settled.
    fn sent_copy_failed(
        &self,
        name: &str,
        sent: &Json,
        error: &Error,
        now: u64,
    ) -> Result<Option<u64>> {
        let keys = self.keys()?;
        if self.workspace.private::<Json>(keys, name)?.as_ref() != Some(sent) {
            return Ok(None);
        }
        let mut job = sent.clone();
        // The relay dropped this copy, or already keeps another upload of it.
        if matches!(error, Error::ResultExpired | Error::VersionConflict) {
            self.workspace.delete_private(name)?;
            return Ok(None);
        }
        let attempts = job[JOB_ATTEMPTS].as_u64().unwrap_or(0).saturating_add(1) as u32;
        // A receipt may take minutes, and after that hardly ever comes.
        let retry = match error {
            Error::Pending if attempts <= 10 => Retry::Transient,
            _ => Retry::of(error),
        };
        let at = now.saturating_add(retry.delay(attempts));
        job[JOB_ATTEMPTS] = json!(attempts);
        job[JOB_ERROR] = json!(crate::error_code(error));
        job[JOB_RETRY_AT] = json!(at);
        self.workspace.put_private(keys, name, &job)?;
        Ok(Some(at))
    }

    pub(super) fn retry_sent_early(&self, cause: RetryCause) -> Result<()> {
        crate::journal::retry_records_early::<Json>(
            &self.workspace,
            self.keys()?,
            EMAIL_SENT_JOB_PREFIX,
            |job| {
                let wake = job[JOB_RETRY_AT].as_u64().is_some_and(|at| at > 0)
                    && job[JOB_ERROR]
                        .as_str()
                        .is_some_and(|code| Retry::of_code(code).early(cause));
                if wake {
                    job[JOB_RETRY_AT] = json!(0);
                }
                wake
            },
        )
        .map(|_| ())
    }
}

fn email_upload_plan(
    email_id: &str,
    ciphertext: &[u8],
    root_generation: u64,
) -> Result<(UploadPlan, Vec<u8>, u64)> {
    let upload_id = random_hex();
    let chunks: Vec<_> = ciphertext
        .chunks(CHUNK)
        .map(|part| ChunkRef {
            digest: hex::encode(*sha256(part)),
            size: part.len() as u64,
        })
        .collect();
    ensure(
        !chunks.is_empty() && chunks.len() <= EMAIL_MAX_CHUNKS,
        too_large(),
    )?;
    let manifest = canonical(&json!({
        "v": 1,
        "format": "dmsg-email/1",
        "email_id": email_id,
        "bytes": ciphertext.len() as u64,
        "chunks": chunks.len(),
    }));
    let manifest_digest = hex::encode(*sha256(&manifest));
    let stored_bytes = ciphertext.len() + manifest.len();
    ensure(stored_bytes <= MAX_EMAIL_NATIVE_BYTES, too_large())?;
    let plan = UploadPlan {
        upload_id: upload_id.clone(),
        object_id: email_id.to_string(),
        version_id: upload_id,
        root_generation,
        epoch: 0,
        control_head: None,
        kind: "email".into(),
        chunks,
        manifest_size: manifest.len() as u64,
        manifest_digest,
        expires_at: now_ms() + 15 * 60 * 1000,
        management: None,
    };
    Ok((plan, manifest, stored_bytes as u64))
}

impl Client {
    /// Store an email's chunks for its upload, held so that a sync running
    /// beside it does not collect them.
    fn stage_email_upload(&self, plan: &UploadPlan, ciphertext: &[u8]) -> Result<()> {
        let digests = plan.chunks.iter().map(|c| c.digest.clone()).collect();
        self.workspace.store.atomic(|store| {
            for (chunk, part) in plan.chunks.iter().zip(ciphertext.chunks(CHUNK)) {
                store.put_chunk(&chunk.digest, part)?;
            }
            self.hold_chunks([(plan.upload_id.clone(), plan.expires_at, digests)])
        })
    }
}

async fn upload_email_ciphertext<H: Hold>(
    h: &H,
    account: &AccountId,
    email_id: &str,
    ciphertext: &[u8],
) -> Result<(String, u64)> {
    let base = format!("/v1/inboxes/{account}");
    let mut renewed = false;
    loop {
        let root_generation = h.with(|c| Ok(c.roots()?.generation)).await?;
        let (plan, manifest, stored_bytes) =
            email_upload_plan(email_id, ciphertext, root_generation)?;
        h.with(|c| c.stage_email_upload(&plan, ciphertext)).await?;
        let uploaded = crate::upload::upload_with_fresh(
            h,
            &base,
            &plan,
            &manifest,
            0,
            true,
            Source::Store,
            |_, _| Ok(()),
        )
        .await;
        // The staged chunks exist only for this upload.
        let digests: Vec<_> = plan.chunks.into_iter().map(|c| c.digest).collect();
        h.with(|c| {
            c.release_chunks(&plan.upload_id)?;
            c.workspace.store.delete_chunks(&digests)
        })
        .await?;
        match uploaded {
            Ok(_) => return Ok((plan.upload_id, stored_bytes)),
            // The relay ended the upload before it was complete.
            Err(Error::ResultExpired) if !renewed => renewed = true,
            // To callers an expired result is the email's own; this only
            // means the upload has to go again.
            Err(Error::ResultExpired) => {
                return Err(Error::Unavailable("the upload took too long".into()));
            }
            Err(error) => return Err(error),
        }
    }
}

/// Chunks of one body fetched side by side.
const CHUNK_DOWNLOADS: usize = 4;

async fn download_email_chunks<H: Hold>(
    h: &Unlocked<'_, H>,
    upload_id: &str,
) -> Result<Vec<Vec<u8>>> {
    crate::upload::hex_id(upload_id)?;
    let grant = h
        .get(&format!(
            "/v1/inboxes/{}/objects/{upload_id}/download",
            h.account
        ))
        .await?;
    ensure(grant["upload_id"] == upload_id, Error::IntegrityFailed)?;
    let slots: Vec<crate::downloads::Slot> =
        serde_json::from_value(grant["chunks"].clone()).map_err(|_| Error::IntegrityFailed)?;
    ensure(
        !slots.is_empty() && slots.len() <= EMAIL_MAX_CHUNKS,
        Error::IntegrityFailed,
    )?;
    let mut total = 0u64;
    for slot in &slots {
        ensure(
            slot.size > 0 && slot.size <= crate::cloud::MAX_CHUNK as u64,
            Error::IntegrityFailed,
        )?;
        total += slot.size;
    }
    ensure(
        total <= (MAX_EMAIL_NATIVE_BYTES + EMAIL_MAX_CHUNKS * 16) as u64,
        Error::IntegrityFailed,
    )?;
    let relay = h.with(|c| Ok(c.relay())).await?;
    let fetch = async |slot: &crate::downloads::Slot| {
        relay
            .while_online(relay.download_slot(slot, &slot.digest))
            .await
    };
    stream::iter(&slots)
        .map(fetch)
        .buffered(CHUNK_DOWNLOADS)
        .try_collect()
        .await
}

fn concat_chunks(chunks: &[Vec<u8>]) -> Vec<u8> {
    let total: usize = chunks.iter().map(Vec::len).sum();
    let mut out = Vec::with_capacity(total);
    for c in chunks {
        out.extend_from_slice(c);
    }
    out
}

/// Check a delivered payload's `dmsg/email-sig/1` signature against the sender state
/// certified by the `InboxDO` evidence, returning `(verified, post_quantum_signed)`.
fn verify_delivered_signature(
    trust: Option<&crate::evidence::Trust>,
    evidence: Option<&Json>,
    sender: Option<&str>,
    stored_at: u64,
    now: u64,
    payload: &EmailPayload,
) -> (bool, bool) {
    let pq_pub = decode_optional_pq_sig_pub(payload.pq_sig_pub.as_deref())
        .ok()
        .flatten();
    if let (Some(trust), Some(evidence), Some(sender), Some(sig_b64)) =
        (trust, evidence, sender, payload.email_sig.as_deref())
        && let Ok(sender_id) = sender.parse::<AccountId>()
        && let Ok(ev) = serde_json::from_value::<Evidence>(evidence.clone())
        && let Ok(sig_bytes) = unb64(sig_b64)
        && let Ok(sec) = trust.account(&ev, &sender_id, stored_at, now)
        && let Ok(sig) = verify_email_sig(
            &sig_bytes,
            &sec.snapshot,
            &sec.devices,
            Some(&sec.pq_commitments),
            pq_pub.as_deref(),
        )
        && sig.claims.email_id == payload.email_id
        && sig.claims.payload_canonical_sha256 == payload_canonical_sha256(payload)
        && sig.claims.attachments_merkle_root
            == compute_attachments_root(&payload.attachments, &payload.cloud_attachments)
    {
        (true, sig.post_quantum_signed)
    } else {
        (false, false)
    }
}

/// The name shown for internal mail: the attested sender's contact or public name,
/// else its account ID. The payload's own `from` is only the sender's claim.
fn internal_sender_label(c: &Client, sender: &str) -> String {
    c.resolve_display_name(sender, Some(sender))
        .unwrap_or_else(|| sender.to_string())
}

#[derive(Deserialize)]
struct EmailPage {
    entries: Vec<Json>,
    next_cursor: u64,
    #[serde(default)]
    has_more: bool,
}

async fn email_page<H: Hold>(h: &Unlocked<'_, H>, stream: &str, after: u64) -> Result<EmailPage> {
    let path = format!("/v1/inboxes/{}/{stream}?after={after}&limit=100", h.account);
    let page: EmailPage =
        serde_json::from_value(h.get(&path).await?).map_err(|_| Error::IntegrityFailed)?;
    let mut cursor = after;
    for entry in &page.entries {
        let next = entry["cursor"].as_u64().ok_or(Error::IntegrityFailed)?;
        ensure(next > cursor, Error::IntegrityFailed)?;
        cursor = next;
    }
    ensure(
        page.entries.len() <= 100
            && page.next_cursor == cursor
            && (!page.has_more || !page.entries.is_empty()),
        Error::IntegrityFailed,
    )?;
    Ok(page)
}

/// Pages a stream may take in one pass, so a first sync shows its progress.
const PASS_PAGES: usize = 10;
/// Rows applied in one client step and one commit.
const PAGE_ROWS: usize = 10;
/// Cached messages judged again in one pass after an engine upgrade.
const STALE_ROWS: usize = 500;

/// Read what the relay has for this mailbox: messages, the header indexes other
/// devices wrote, then Sent copies. Each stream resumes from its last completed
/// page. `more` asks the host for another pass; [`run_mail`] does the rest.
pub async fn receive_mail<H: Hold>(raw_h: &H) -> Result<Json> {
    let h = Unlocked::new(raw_h).await?;
    let lanes = h
        .with(|c| {
            c.migrate_email_cache()?;
            Ok(c.mail.clone())
        })
        .await?;
    let _turn = lanes.receive.lock().await;
    let cache_generation = h.with(|c| Ok(c.email_body_generation())).await?;
    let trust = h.trust().await.ok();

    let mut incoming = 0;
    let mut sent = 0;
    let mut changed = false;
    let mut inbox_cursor = 0;
    let mut more = false;
    for (stream, key) in [
        ("emails", EMAIL_CURSOR_KEY),
        ("emails-index", EMAIL_INDEX_CURSOR_KEY),
        ("emails-sent", EMAIL_SENT_CURSOR_KEY),
    ] {
        let saved = h.with(|c| c.stream_cursor(key)).await?;
        let pending_before = if key == EMAIL_CURSOR_KEY {
            h.with(|c| c.pending_email_update()).await?
        } else {
            None
        };
        let mut cursor = saved.unwrap_or(0);
        for pages in 1.. {
            lanes.begin_page();
            let page = email_page(&h, stream, cursor).await?;
            changed |= !page.entries.is_empty();
            let full = page.has_more || page.entries.len() == 100;
            if key == EMAIL_CURSOR_KEY {
                inbox_cursor = page.next_cursor;
                // The list contains only the latest row for each ID. A gap can hide a
                // Screener allow or mark-unread. Only the v2 feed knows that arrival watermark.
                let contiguous = inbox_cursor - cursor == page.entries.len() as u64;
                let catchup = h
                    .with(|c| {
                        Ok(c.workspace
                            .store
                            .meta::<bool>(EMAIL_CATCHUP)?
                            .unwrap_or(saved.is_none())
                            || !contiguous)
                    })
                    .await?;
                if !page.entries.is_empty()
                    || saved.is_none()
                    || catchup
                    || pending_before.is_some()
                {
                    incoming += apply_incoming_page(
                        &h,
                        trust.as_ref(),
                        page.entries,
                        !catchup,
                        cache_generation,
                    )
                    .await?;
                    changed |= h
                        .with(|c| {
                            c.workspace.store.atomic(|store| {
                                save_email_cursor(c, key, cursor, inbox_cursor)?;
                                if full && catchup {
                                    store.set_meta(EMAIL_CATCHUP, &true)?;
                                } else {
                                    store.delete_meta(EMAIL_CATCHUP)?;
                                }
                                let arrival = store.meta::<(u64, String)>(EMAIL_PENDING_ARRIVAL)?;
                                let before = if full { None } else { pending_before };
                                if let Some(updated) =
                                    c.project_email_notification(now_ms(), arrival, before)?
                                {
                                    store.delete_meta(EMAIL_PENDING_ARRIVAL)?;
                                    return Ok(updated);
                                }
                                Ok(false)
                            })
                        })
                        .await?;
                }
            } else {
                sent += h
                    .with(|c| {
                        c.workspace.store.atomic(|_| {
                            let mut count = 0;
                            // Read once per page, not per row.
                            let mut guard = None;
                            for entry in &page.entries {
                                count += apply_stream_row(c, key, || {
                                    apply_record(c, key, entry, &mut guard)
                                })?;
                            }
                            save_email_cursor(c, key, cursor, page.next_cursor)?;
                            Ok(count)
                        })
                    })
                    .await?;
            }
            cursor = page.next_cursor;
            if !full {
                break;
            }
            if pages == PASS_PAGES {
                more = true;
                break;
            }
        }
        // An index only fits a message that is already here.
        if more {
            break;
        }
    }
    if !more {
        lanes.index.request(INDEX_JOB);
        lanes.bodies.request(bodies::WANTED);
    }
    // The budget is housekeeping. Its failure does not undo what was received.
    let _ = bodies::trim(&h, false, None).await;
    let should_sync_legacy = h
        .with(|c| {
            let store = &c.workspace.store;
            Ok(store.meta::<u64>("inbox-cursor")?.unwrap_or(0) > 0
                || !store.sealed_after("inbox-letter:", "", 1)?.is_empty())
        })
        .await
        .unwrap_or(false);
    if should_sync_legacy && let Ok(report) = crate::inbox::sync_all(&h).await {
        changed |= !report.changed.is_empty();
    }
    if !more {
        changed |= refresh_stale_guards(&h).await;
    }
    Ok(
        json!({"synced_incoming": incoming, "synced_sent": sent, "cursor": inbox_cursor, "changed": changed, "more": more}),
    )
}

/// Judge Inbox mail again that an older engine judged. It is local work, so what one pass leaves
/// waits for the next one, and a failure does not undo what was received.
async fn refresh_stale_guards<H: Hold>(h: &Unlocked<'_, H>) -> bool {
    let Ok(stale) = h.with(|c| c.stale_mail_guards(STALE_ROWS)).await else {
        return false;
    };
    let mut changed = false;
    for page in stale.chunks(100) {
        let mut guard = None;
        for ids in page.chunks(PAGE_ROWS) {
            match h.with(|c| c.refresh_mail_guards(ids, &mut guard)).await {
                Ok(updated) => changed |= updated,
                Err(_) => return changed,
            }
        }
    }
    changed
}

/// This build, noted where it had to skip a record it could not read.
const BUILD: &str = env!("DMSG_EMAIL_READER");

pub(super) fn skipped(key: &str) -> String {
    format!("{key}:skipped")
}

impl Client {
    /// Where to continue a stream. Records an earlier build could not read are
    /// read again once by another one; applying a record twice changes nothing.
    fn stream_cursor(&self, key: &str) -> Result<Option<u64>> {
        let store = &self.workspace.store;
        if store
            .meta::<String>(&skipped(key))?
            .is_some_and(|build| build != BUILD)
        {
            store.atomic(|store| {
                store.delete_meta(&skipped(key))?;
                store.set_meta(key, &0u64)
            })?;
        }
        store.meta(key)
    }
}

/// Roll back only the unreadable row and revisit it on the next build.
/// Missing keys and storage failures still stop the page before its cursor advances.
fn apply_stream_row(c: &Client, key: &str, apply: impl FnOnce() -> Result<bool>) -> Result<usize> {
    match c.workspace.store.atomic(|_| apply()) {
        Ok(new) => Ok(usize::from(new)),
        Err(error) if unreadable(&error) => {
            c.workspace.store.set_meta(&skipped(key), &BUILD)?;
            Ok(0)
        }
        Err(error) => Err(error),
    }
}

/// Apply one header index or Sent copy. Returns whether a message is new here.
fn apply_record(
    c: &Client,
    key: &str,
    entry: &Json,
    guard: &mut Option<super::guard::GuardContext>,
) -> Result<bool> {
    let id = entry["email_id"].as_str().ok_or(Error::IntegrityFailed)?;
    if key == EMAIL_SENT_CURSOR_KEY && entry["deleted"] == true {
        c.apply_email_deletion(id, true)?;
        return Ok(false);
    }
    let rg = entry["root_generation"]
        .as_u64()
        .ok_or(Error::IntegrityFailed)?;
    let ct = entry["ciphertext"].as_str().ok_or(Error::IntegrityFailed)?;
    // A deliberate history reset discards earlier roots. Other missing roots
    // may still be in flight; leave the cursor in place to retry.
    if c.roots()?.key(rg).is_none()
        && c.security
            .as_ref()
            .and_then(|s| s.pq.as_ref())
            .and_then(|pq| pq.content_root_reset_generation)
            .is_some_and(|reset| rg < reset)
    {
        return Ok(false);
    }
    if key == EMAIL_INDEX_CURSOR_KEY {
        let idx = c.open_vrk_email_record::<EmailHeaderIndex>(VRK_EMAIL_INDEX_DOMAIN, rg, ct)?;
        ensure(id == idx.email_id, Error::IntegrityFailed)?;
        // Another device wrote it; this one need not.
        c.workspace.delete_private(&format!("{INDEX_JOB}{id}"))?;
        apply_header_index(c, idx, guard)?;
        Ok(false)
    } else {
        let meta = c.open_vrk_email_record::<SentMeta>(VRK_EMAIL_SENT_DOMAIN, rg, ct)?;
        ensure(id == meta.email_id, Error::IntegrityFailed)?;
        apply_sent_meta(c, entry, meta)
    }
}

fn save_email_cursor(c: &Client, key: &str, previous: u64, next: u64) -> Result<()> {
    ensure(
        c.workspace.store.meta::<u64>(key)?.unwrap_or(0) == previous,
        Error::VersionConflict,
    )?;
    c.workspace.store.set_meta(key, &next)
}

struct OpenedSmtpInbound {
    transport: EmailSecurityTier,
    dmarc_pass: bool,
    meta: Json,
    mail_from: Option<String>,
    rcpt_to: Option<String>,
    parsed: Option<ParsedMimeEmail>,
    raw_mime: Option<Vec<u8>>,
}

#[allow(clippy::too_many_arguments)]
fn open_smtp_inbound(
    c: &Client,
    recipient: &str,
    email_id: &str,
    email_key_gen: u64,
    val: &Json,
    wrapped_mek: Option<&str>,
    inline_ciphertext: Option<&str>,
    upload_id: Option<&str>,
) -> Result<OpenedSmtpInbound> {
    validate_email_id(email_id)?;
    ensure(
        val["suite"] == inbound::SUITE && val["email_key_gen"].as_u64().is_some(),
        Error::UnsupportedProtocol,
    )?;
    ensure(
        inline_ciphertext.is_some() != upload_id.is_some(),
        Error::IntegrityFailed,
    )?;
    let ctx = InboundContext {
        recipient,
        email_id,
        generation: email_key_gen,
    };
    let keys = c.inbound_keys(&ctx, wrapped_mek.ok_or(Error::IntegrityFailed)?)?;
    let sealed = unb64(val["sealed_meta"].as_str().ok_or(Error::IntegrityFailed)?)?;
    let json = keys
        .open_meta(&ctx, &sealed)
        .map_err(|_| Error::IntegrityFailed)?;
    let meta: Json = serde_json::from_slice(&json).map_err(|_| Error::IntegrityFailed)?;
    ensure(meta["v"] == 1, Error::UnsupportedProtocol)?;
    let transport = match (meta["tls"]["active"].as_bool(), meta["tls"]["pq"].as_bool()) {
        (Some(false), Some(false)) => EmailSecurityTier::ExternalPlain,
        (Some(true), Some(false)) => EmailSecurityTier::ExternalTls,
        (Some(true), Some(true)) => EmailSecurityTier::ExternalTlsPq,
        _ => return Err(Error::IntegrityFailed),
    };
    // A domain that publishes no DMARC record can still answer for its author by an
    // aligned signature.
    let dmarc_pass =
        meta["dmarc_pass"].as_bool().ok_or(Error::IntegrityFailed)? || meta["author_pass"] == true;
    let mail_from = meta["mail_from"].as_str().map(str::to_string);
    let rcpt_to = meta["rcpt_tos"]
        .as_array()
        .and_then(|list| list.first())
        .and_then(Json::as_str)
        .map(str::to_string);
    let (parsed, raw_mime) = if let Some(inline) = inline_ciphertext {
        let bytes = unb64(inline)?;
        ensure(bytes.len() <= inbound::INLINE_LIMIT, Error::IntegrityFailed)?;
        let raw = decrypt_inbound_chunks(&keys, &ctx, std::slice::from_ref(&bytes))?;
        let parsed = parse_inbound_mime(&raw, &meta)?;
        (Some(parsed), Some(raw))
    } else {
        (None, None)
    };
    Ok(OpenedSmtpInbound {
        transport,
        dmarc_pass,
        meta,
        mail_from,
        rcpt_to,
        parsed,
        raw_mime,
    })
}

const EMAIL_CATCHUP: &str = "email:quiet-catchup";
const EMAIL_PENDING_ARRIVAL: &str = "email:pending-arrival";

async fn apply_incoming_page<H: Hold>(
    h: &Unlocked<'_, H>,
    trust: Option<&crate::evidence::Trust>,
    entries: Vec<Json>,
    infer_arrivals: bool,
    cache_generation: u64,
) -> Result<usize> {
    let mut applied = 0;
    // Contacts, Sent correspondents and the learner are read once per page, not per row.
    let mut guard = None;
    for rows in entries.chunks(PAGE_ROWS) {
        applied += h
            .with(|c| {
                c.workspace.store.atomic(|_| {
                    let mut applied = 0;
                    for row in rows {
                        applied += apply_stream_row(c, EMAIL_CURSOR_KEY, || {
                            apply_incoming_row(
                                c,
                                trust,
                                row,
                                infer_arrivals,
                                cache_generation,
                                &mut guard,
                            )
                        })?;
                    }
                    if let Some(ctx) = guard.as_mut() {
                        c.save_guard_context(ctx);
                    }
                    Ok(applied)
                })
            })
            .await?;
    }
    Ok(applied)
}

/// Store one received row with whatever its inline copy reveals. An uploaded
/// body is left to the download lane.
fn apply_incoming_row(
    c: &Client,
    trust: Option<&crate::evidence::Trust>,
    row: &Json,
    infer_arrivals: bool,
    cache_generation: u64,
    guard: &mut Option<super::guard::GuardContext>,
) -> Result<bool> {
    let me = c.account()?.id.to_string();
    let val = &row["value"];
    let row_cursor = row["cursor"].as_u64().ok_or(Error::IntegrityFailed)?;
    let email_id = val["email_id"].as_str().ok_or(Error::IntegrityFailed)?;
    validate_email_id(email_id)?;
    if val["deleted"] == true {
        c.apply_email_deletion(email_id, false)?;
        return Ok(true);
    }
    let folder = val["folder"].as_str().unwrap_or("inbox").to_string();
    let source = val["source"]
        .as_str()
        .unwrap_or("dmsg_internal")
        .to_string();
    let sender_account = val["sender_account"].as_str().map(str::to_string);
    let mut mail_from = val["mail_from"].as_str().map(str::to_string);
    let mut rcpt_to = val["rcpt_to"].as_str().map(str::to_string);
    let mut dmarc_pass = val["dmarc_pass"].as_bool();
    let mut auth_results = if val["auth_results"].is_null() {
        None
    } else {
        Some(val["auth_results"].clone())
    };
    let email_key_gen = val["email_key_gen"].as_u64().unwrap_or(1);
    let wrapped_mek = val["wrapped_mek"].as_str().map(str::to_string);
    let inline_ciphertext = val["inline_ciphertext"].as_str().map(str::to_string);
    let upload_id = val["upload_id"].as_str().map(str::to_string);
    let bytes_len = val["bytes"].as_u64().unwrap_or(0);
    let stored_at = val["stored_at"].as_u64().unwrap_or(0);
    let expires_at = val["expires_at"].as_u64();
    let read = val["read"].as_bool().unwrap_or(false);
    let starred = val["starred"].as_bool().unwrap_or(false);
    let evidence_val = val["evidence"].clone();

    // A mark or Screener move re-emits the row under a new cursor: keep the decrypted
    // copy and take only the state the relay owns.
    let mut cached = c.received_email_cache(email_id)?;
    if let Some(item) = &mut cached
        && (item.body_cached || c.body_evicted(email_id)?)
    {
        item.summary.folder.clone_from(&folder);
        item.summary.read = read;
        item.summary.starred = starred;
        item.summary.expires_at = expires_at;
        c.observe_email_flags(item)?;
        c.save_cached_email(item)?;
        return Ok(true);
    }
    let new_mail = infer_arrivals && cached.is_none();

    // An inline copy came with the row. An uploaded one needs the network.
    let maybe_inline: Option<Vec<u8>> = inline_ciphertext.as_deref().and_then(|s| unb64(s).ok());
    let mut mek: Option<Zeroizing<Key>> = None;
    let mut recipient_pq = false;
    let mut decrypted: Option<EmailPayload> = None;
    let mut parsed_external: Option<ParsedMimeEmail> = None;
    let mut raw_external_mime: Option<Vec<u8>> = None;

    let mut transport = EmailSecurityTier::ExternalPlain;
    let mut inbound_unrecoverable = false;
    if source == "smtp_inbound" {
        // Isolate unreadable, rotated-out or newer-suite copies so one entry never stalls
        // sync. A generation newer than the local key ring has not synced yet: retry it.
        match open_smtp_inbound(
            c,
            &me,
            email_id,
            email_key_gen,
            val,
            wrapped_mek.as_deref(),
            inline_ciphertext.as_deref(),
            upload_id.as_deref(),
        ) {
            Ok(opened) => {
                transport = opened.transport;
                dmarc_pass = Some(opened.dmarc_pass);
                if let Some(auth_from) = opened.mail_from {
                    mail_from = Some(auth_from);
                }
                if let Some(auth_rcpt) = opened.rcpt_to {
                    rcpt_to = Some(auth_rcpt);
                }
                auth_results = Some(opened.meta);
                parsed_external = opened.parsed;
                raw_external_mime = opened.raw_mime;
            }
            Err(Error::RecoveryIncomplete) if c.awaits_email_key(email_key_gen) => {
                return Err(Error::RecoveryIncomplete);
            }
            Err(_) => {
                inbound_unrecoverable = true;
                dmarc_pass = Some(false);
                auth_results = None;
            }
        }
    } else if let (Some(wrapped), Some(ct)) = (wrapped_mek.as_deref(), &maybe_inline) {
        match c.open_email_mek(email_id, email_key_gen, wrapped) {
            Ok((key, is_pq)) => {
                decrypted = c.decrypt_email_payload(email_id, &key, ct).ok();
                mek = Some(key);
                recipient_pq = is_pq;
            }
            Err(Error::RecoveryIncomplete) if c.awaits_email_key(email_key_gen) => {
                return Err(Error::RecoveryIncomplete);
            }
            Err(_) => {}
        }
    }
    // Without the certified homes there is no verdict on the signature yet.
    // Show the headers and let the body lane verify the copy before keeping it.
    let unverified = decrypted.is_some() && source == "dmsg_internal" && trust.is_none();

    // Verify sender certified evidence + daily dmsg/email-sig/1 signature!
    let (sig_verified, pq_signed) = match decrypted.as_ref() {
        Some(payload) if source == "dmsg_internal" => verify_delivered_signature(
            trust,
            Some(&evidence_val),
            sender_account.as_deref(),
            stored_at,
            now_ms(),
            payload,
        ),
        _ => (false, false),
    };

    // Dual-format inbound PQMail/1 check for SMTP pass-through ciphertext.
    let mut resealed = false;
    let opened_pqmail = match (raw_external_mime.as_deref(), auth_results.as_ref()) {
        (Some(raw), Some(meta)) => match c.open_inbound_pqmail(raw, meta, false) {
            Ok(opened) => opened,
            Err(error) => {
                // Keep the ciphertext retryable when keys are missing or verification fails.
                resealed = error == Error::Forbidden;
                parsed_external = None;
                inbound_unrecoverable = true;
                None
            }
        },
        _ => None,
    };
    let pqmail_tier = opened_pqmail.as_ref().map(|m| m.security_tier);
    let is_bcc_copy = opened_pqmail.as_ref().is_some_and(|m| m.is_bcc_copy)
        || decrypted.as_ref().is_some_and(|p| native_bcc_copy(p, &me));

    let references = opened_pqmail
        .as_ref()
        .map(|m| m.references.clone())
        .or_else(|| {
            parsed_external
                .as_mut()
                .map(|mime| std::mem::take(&mut mime.references))
        })
        .or_else(|| cached.as_ref().map(|item| item.references.clone()))
        .unwrap_or_default();
    let (
        from,
        to,
        cc,
        subject,
        snippet,
        date_ms,
        has_attachments,
        thread_id,
        in_reply_to,
        message_id,
        body_opt,
        spoof_warnings,
    ) = if let Some(mut pqm) = opened_pqmail {
        let body = CachedEmailBody::from_pqmail(&mut pqm);
        (
            pqm.from,
            pqm.to,
            pqm.cc,
            pqm.subject,
            make_snippet(&body.text),
            pqm.date_ms,
            body.has_attachments(),
            None,
            pqm.in_reply_to,
            Some(pqm.message_id),
            Some(body),
            pqm.spoof_warnings,
        )
    } else if let Some(mut payload) = decrypted {
        let body = CachedEmailBody::from_payload(&mut payload);
        (
            payload.from,
            payload.to,
            payload.cc,
            payload.subject,
            make_snippet(&body.text),
            payload.date_ms,
            body.has_attachments(),
            payload.thread_id,
            payload.in_reply_to,
            None,
            Some(body),
            Vec::new(),
        )
    } else if let Some(mut parsed) = parsed_external {
        let body = CachedEmailBody::from_mime(&mut parsed);
        let from_str = if !parsed.from.is_empty() {
            parsed.from
        } else {
            mail_from.clone().unwrap_or_default()
        };
        let to_list = if !parsed.to.is_empty() {
            parsed.to
        } else {
            vec![rcpt_to.clone().unwrap_or_else(|| me.clone())]
        };
        let warns = detect_spoof_warnings(&from_str, mail_from.as_deref(), dmarc_pass);
        (
            from_str,
            to_list,
            parsed.cc,
            parsed.subject,
            make_snippet(&body.text),
            stored_at,
            body.has_attachments(),
            None,
            parsed.in_reply_to,
            parsed.message_id,
            Some(body),
            warns,
        )
    } else if let Some(prev) = cached.as_ref() {
        // Keep the headers another device indexed until this one has the body.
        (
            prev.summary.from.clone(),
            prev.summary.to.clone(),
            prev.cc.clone(),
            prev.summary.subject.clone(),
            prev.summary.snippet.clone(),
            prev.summary.date_ms,
            prev.summary.has_attachments,
            prev.summary.thread_id.clone(),
            prev.in_reply_to.clone(),
            prev.message_id.clone(),
            None,
            prev.summary.spoof_warnings.clone(),
        )
    } else {
        let fallback_from = sender_account
            .clone()
            .or_else(|| mail_from.clone())
            .unwrap_or_default();
        let warns = if source == "smtp_inbound" {
            detect_spoof_warnings(&fallback_from, mail_from.as_deref(), dmarc_pass)
        } else {
            Vec::new()
        };
        (
            fallback_from,
            vec![rcpt_to.clone().unwrap_or_else(|| me.clone())],
            Vec::new(),
            String::new(),
            String::new(),
            stored_at,
            upload_id.is_some(),
            None,
            None,
            None,
            None,
            warns,
        )
    };

    let is_pqmail = pqmail_tier.is_some();
    let pq_effective =
        is_pqmail || (source == "dmsg_internal" && sig_verified && pq_signed && recipient_pq);
    let security_tier = if let Some(tier) = pqmail_tier {
        tier
    } else if source == "smtp_inbound" {
        transport
    } else if pq_effective {
        EmailSecurityTier::DmsgE2eePq
    } else {
        EmailSecurityTier::DmsgE2eeClassic
    };
    let wire_format = if is_pqmail {
        Some("pqmail/1".to_owned())
    } else if source == "dmsg_internal" {
        Some("dmsg-email/1".to_owned())
    } else {
        None
    };
    // The payload's `from` is the sender's own claim; name internal mail by the
    // account `InboxDO` attested instead.
    let from = match sender_account.as_deref() {
        Some(sender) if source == "dmsg_internal" => internal_sender_label(c, sender),
        _ => from,
    };
    let evidence =
        (source == "dmsg_internal" && !evidence_val.is_null()).then(|| evidence_val.clone());

    let mut summary = EmailMessageSummary {
        email_id: email_id.to_string(),
        folder,
        source,
        from,
        sender_account,
        mail_from,
        rcpt_to,
        to,
        subject,
        snippet,
        date_ms,
        stored_at,
        read,
        starred,
        has_attachments,
        bytes: bytes_len,
        security_tier,
        pq_effective,
        signature_verified: is_pqmail || sig_verified,
        post_quantum_signed: is_pqmail || pq_signed,
        dmarc_pass,
        expires_at,
        thread_id,
        legacy_body_unrecoverable: inbound_unrecoverable,
        spoof_warnings,
        wire_format,
        is_bcc_copy,
        bounced: Vec::new(),
        mail_guard: None,
        effective_category: mail_model::MailCategory::Primary,
        raw_category: mail_model::MailCategory::Primary,
        category_source: CategorySource::Model,
    };
    if resealed {
        flag_resealed_forward(&mut summary);
    }

    let mut item = CachedEmailItem {
        summary,
        upload_id: upload_id.clone(),
        email_key_gen: Some(email_key_gen),
        wrapped_mek: wrapped_mek.clone(),
        mek_b64: mek.as_ref().map(|k| b64(&k[..])),
        inline_ciphertext: inline_ciphertext.clone(),
        auth_results,
        evidence,
        cc,
        bcc: Vec::new(),
        in_reply_to,
        message_id,
        references,
        body_cached: body_opt.is_some()
            && !unverified
            && c.email_body_generation() == cache_generation
            && !c.body_evicted(email_id)?,
    };
    item.summary.mail_guard = cached
        .as_ref()
        .and_then(|prev| prev.summary.mail_guard.clone());
    let first_body = item
        .summary
        .mail_guard
        .as_ref()
        .is_none_or(|g| !g.body_evaluated);
    if body_opt.is_some() || first_body {
        let ctx = match guard {
            Some(ctx) => ctx,
            None => guard.insert(c.guard_context()?),
        };
        item.summary.mail_guard = ctx.evaluate(&item, body_opt.as_ref(), first_body);
    }
    if item.body_cached
        && let Some(body) = &body_opt
    {
        c.save_cached_email_body(email_id, body)?;
    }
    c.observe_email_flags(&mut item)?;
    c.save_cached_email(&item)?;
    if item.body_cached {
        c.confirm_body_source(email_id, item.upload_id.as_deref())?;
    }
    if body_opt.is_some() {
        c.workspace
            .put_private(c.keys()?, &format!("{INDEX_JOB}{email_id}"), &true)?;
    } else if cached.is_none() && upload_id.is_some() {
        c.want_email_body(email_id, stored_at, bytes_len)?;
    }
    if unverified {
        // Its copy came with the row, so there is nothing to download.
        c.want_email_body(email_id, stored_at, 0)?;
    }
    if new_mail && item.summary.is_inbox_unread(&me, &c.blocked_account_set()?) {
        // Keep the arrival with its cached row if a later row fails and the page is retried.
        c.workspace
            .store
            .set_meta(EMAIL_PENDING_ARRIVAL, &(row_cursor, email_id))?;
    }
    Ok(true)
}

/// A native payload names every visible recipient by account. One that omits
/// the reader was a blind copy, and answering all would reveal it.
fn native_bcc_copy(payload: &EmailPayload, me: &str) -> bool {
    !payload.to.iter().chain(&payload.cc).any(|to| to == me)
}

/// Messages this device opened first. The value only marks the row.
pub(super) const INDEX_JOB: &str = "email-index-job:";

/// Write the header indexes no other device wrote, so theirs need no bodies.
/// Best effort: a refused index costs another device a download, and what a
/// lost connection leaves goes after the next receive.
pub(super) async fn write_index<H: Hold>(h: &Unlocked<'_, H>) -> Result<MailPass> {
    let mut cursor = Some(String::new());
    while let Some(after) = cursor {
        let (rows, next) = h
            .with(|c| {
                c.workspace
                    .readable_after::<bool>(c.keys()?, INDEX_JOB, &after, 32)
            })
            .await?;
        cursor = next;
        for (name, _) in rows {
            let email_id = &name[INDEX_JOB.len()..];
            let sealed = h
                .with(|c| {
                    let Some(item) = c.load_cached_email(email_id)? else {
                        return Ok(None);
                    };
                    let idx = Client::build_header_index(&item.summary);
                    Ok(c.seal_vrk_email_record(VRK_EMAIL_INDEX_DOMAIN, &idx).ok())
                })
                .await?;
            if let Some((root_generation, ciphertext)) = sealed
                && let Err(error) = post_signed_command(
                    h,
                    &format!("/v1/inboxes/{}/emails-index", h.account),
                    CMD_EMAIL_INDEX,
                    &json!({
                        "email_id": email_id,
                        "root_generation": root_generation,
                        "ciphertext": ciphertext,
                    }),
                )
                .await
                && ends_pass(&error)
            {
                return Ok(MailPass::default());
            }
            h.with(|c| c.workspace.delete_private(&name)).await?;
        }
    }
    Ok(MailPass::default())
}

fn apply_header_index(
    c: &Client,
    idx: EmailHeaderIndex,
    guard: &mut Option<super::guard::GuardContext>,
) -> Result<()> {
    if let Some(mut existing) = c.known_email(&idx.email_id)?
        && !existing.body_cached
        && !c.body_evicted(&idx.email_id)?
    {
        existing.summary.subject = idx.subject;
        existing.summary.snippet = idx.snippet;
        existing.summary.from = match existing.summary.sender_account.as_deref() {
            Some(sender) if existing.summary.source == "dmsg_internal" => {
                internal_sender_label(c, sender)
            }
            _ => idx.from,
        };
        existing.summary.to = idx.to;
        existing.summary.has_attachments = idx.has_attachments;
        existing.summary.thread_id = idx.thread_id;
        if existing
            .summary
            .mail_guard
            .as_ref()
            .is_none_or(|g| !g.body_evaluated)
        {
            let ctx = match guard {
                Some(ctx) => ctx,
                None => guard.insert(c.guard_context()?),
            };
            existing.summary.mail_guard = ctx.evaluate(&existing, None, false);
        }
        c.save_cached_email(&existing)?;
    }
    Ok(())
}

fn apply_sent_meta(c: &Client, entry: &Json, meta: SentMeta) -> Result<bool> {
    let local_id = c.local_sent_id(&meta.email_id)?;
    let folder = entry["folder"].as_str().unwrap_or("sent");
    let read = entry["read"].as_bool().unwrap_or(true);
    let starred = entry["starred"].as_bool().unwrap_or(false);
    let bounced = bounced_recipients(entry, &meta);
    if let Some(mut item) = c.known_email(&local_id)? {
        if !bounced.is_empty() {
            item.summary.bounced = bounced;
        }
        item.summary.folder = folder.into();
        item.summary.read = read;
        item.summary.starred = starred;
        // A re-stored SentMeta may carry the Message-ID recovered from a late receipt.
        if meta.message_id.is_some() {
            item.message_id = meta.message_id;
        }
        c.observe_email_flags(&mut item)?;
        c.save_cached_email(&item)?;
        return Ok(false);
    }
    let mut item = sent_cache_item(c, local_id, entry, meta)?;
    item.summary.bounced = bounced;
    c.save_cached_email(&item)?;
    Ok(true)
}

/// Whom a mail service returned the message for. The relay keeps no recipient
/// addresses and names them by a digest of its request and the address.
fn bounced_recipients(entry: &Json, meta: &SentMeta) -> Vec<String> {
    let Some(failures) = entry["undelivered"].as_array() else {
        return Vec::new();
    };
    meta.to
        .iter()
        .chain(&meta.cc)
        .chain(&meta.bcc)
        .filter(|address| {
            pqmail::recipient_smtp(address).is_some_and(|smtp| {
                failures.iter().any(|row| {
                    row["request_id"].as_str().is_some_and(|request| {
                        row["recipient"] == outbound_recipient_digest(request, &smtp)
                    })
                })
            })
        })
        .cloned()
        .collect()
}

pub(super) fn outbound_recipient_digest(request: &str, address: &str) -> String {
    let address = address.trim().to_ascii_lowercase();
    hex::encode(*sha256(
        format!("dmsg/outbound-recipient/1:{request}:{address}").as_bytes(),
    ))
}

fn sent_cache_item(
    c: &Client,
    local_id: String,
    entry: &Json,
    meta: SentMeta,
) -> Result<CachedEmailItem> {
    let summary = EmailMessageSummary {
        email_id: local_id,
        folder: entry["folder"].as_str().unwrap_or("sent").into(),
        source: "sent".into(),
        from: meta.from,
        sender_account: Some(c.account()?.id.to_string()),
        mail_from: None,
        rcpt_to: None,
        to: meta.to,
        subject: meta.subject,
        snippet: meta.snippet,
        date_ms: meta.date_ms,
        stored_at: entry["stored_at"].as_u64().unwrap_or(meta.date_ms),
        read: entry["read"].as_bool().unwrap_or(true),
        starred: entry["starred"].as_bool().unwrap_or(false),
        has_attachments: meta.has_attachments,
        bytes: meta.bytes,
        security_tier: parse_security_tier(&meta.security_tier),
        pq_effective: meta.pq_effective,
        signature_verified: matches!(
            meta.security_tier.as_str(),
            "pqmail_e2ee_verified" | "pqmail_e2ee_tofu" | "dmsg_e2ee_pq" | "dmsg_e2ee_classic"
        ),
        post_quantum_signed: meta.pq_effective,
        dmarc_pass: None,
        expires_at: None,
        thread_id: meta.thread_id,
        legacy_body_unrecoverable: false,
        spoof_warnings: Vec::new(),
        wire_format: match meta.security_tier.as_str() {
            "pqmail_e2ee_verified" | "pqmail_e2ee_tofu" => Some("pqmail/1".into()),
            "dmsg_e2ee_pq" | "dmsg_e2ee_classic" => Some("dmsg-email/1".into()),
            _ => None,
        },
        is_bcc_copy: false,
        bounced: Vec::new(),
        mail_guard: None,
        effective_category: mail_model::MailCategory::Primary,
        raw_category: mail_model::MailCategory::Primary,
        category_source: CategorySource::Model,
    };
    Ok(CachedEmailItem {
        summary,
        upload_id: meta.upload_id,
        email_key_gen: None,
        wrapped_mek: None,
        mek_b64: Some(b64(&meta.mek)),
        inline_ciphertext: meta.inline_ciphertext.as_ref().map(|ct| b64(ct)),
        auth_results: None,
        evidence: None,
        cc: meta.cc,
        bcc: meta.bcc,
        in_reply_to: meta.in_reply_to,
        message_id: meta.message_id,
        references: Vec::new(),
        body_cached: false,
    })
}

pub(super) fn restore_verification(
    summary: &mut EmailMessageSummary,
    verified: bool,
    pq_signed: bool,
    recipient_pq: bool,
) -> Result<()> {
    let pq = verified && pq_signed && recipient_pq;
    // Never bless the newly decrypted bytes using a previous verdict. Reproduce
    // the original trust level or leave both the header and eviction marker intact.
    ensure(
        (!summary.signature_verified || verified)
            && (!summary.post_quantum_signed || pq_signed)
            && (!(summary.pq_effective || summary.security_tier == EmailSecurityTier::DmsgE2eePq)
                || pq),
        Error::IntegrityFailed,
    )?;
    summary.signature_verified = verified;
    summary.post_quantum_signed = pq_signed;
    summary.pq_effective = pq;
    summary.security_tier = if pq {
        EmailSecurityTier::DmsgE2eePq
    } else {
        EmailSecurityTier::DmsgE2eeClassic
    };
    Ok(())
}

/// Read an email detail, lazily fetching and decrypting R2 chunks on demand when not yet cached locally.
pub async fn get_email<H: Hold>(
    raw_h: &H,
    email_id: &str,
    allow_remote_images: bool,
) -> Result<EmailMessageDetail> {
    let h = Unlocked::new(raw_h).await?;
    ensure_email_body_ready(&h, email_id).await?;
    h.with(|c| c.email_get_local(email_id, allow_remote_images))
        .await
}

/// Read an email for interactive viewing in a single pass, resolving contact image
/// rules before HTML sanitization and optionally omitting non-inline attachment bytes.
pub async fn get_email_for_reader<H: Hold>(
    raw_h: &H,
    email_id: &str,
    allow_remote_images: bool,
    strip_attachments: bool,
) -> Result<Json> {
    let h = Unlocked::new(raw_h).await?;
    ensure_email_body_ready(&h, email_id).await?;
    h.with(|c| c.email_reader_local(email_id, allow_remote_images, strip_attachments))
        .await
}

async fn ensure_email_body_ready<H: Hold>(h: &Unlocked<'_, H>, email_id: &str) -> Result<()> {
    match load_body(h, email_id).await {
        Ok(false) => Ok(()),
        Ok(true) => {
            let _ = bodies::trim(h, false, Some(email_id)).await;
            Ok(())
        }
        // An older copy is still readable while a complete one is out of reach.
        Err(error) => {
            let readable = h
                .with(|c| {
                    Ok(c.load_cached_email(email_id)?
                        .is_some_and(|item| item.body_cached))
                })
                .await?;
            ensure(readable, error)
        }
    }
}

/// Fetch, verify and keep a body this device does not hold yet. Returns
/// whether it had to.
pub(super) async fn load_body<H: Hold>(h: &Unlocked<'_, H>, email_id: &str) -> Result<bool> {
    let maybe_need_fetch = h
        .with(|c| {
            if email_id.starts_with("legacy:") || email_id.starts_with("legacy-sent:") {
                return Ok(None);
            }
            let Some(cached) = c.load_cached_email(email_id)? else {
                return Ok(None);
            };
            // The same encrypted copy may be stored inline or as an upload.
            if (cached.body_cached && !c.partial_body(&cached)?)
                || (cached.upload_id.is_none() && cached.inline_ciphertext.is_none())
            {
                return Ok(None);
            }
            Ok(Some((cached, c.body_stamp(email_id)?)))
        })
        .await?;

    let Some((cached, generation)) = maybe_need_fetch else {
        return Ok(false);
    };
    {
        let smtp = cached.summary.source == "smtp_inbound";
        if smtp {
            validate_email_id(email_id)?;
        }
        let inline = match cached.inline_ciphertext.as_deref() {
            Some(ct) => {
                let bytes = unb64(ct)?;
                if smtp {
                    ensure(bytes.len() <= inbound::INLINE_LIMIT, Error::IntegrityFailed)?;
                }
                Some(bytes)
            }
            _ => None,
        };
        let chunks = match (&inline, cached.upload_id.as_deref()) {
            (None, Some(upload_id)) => match download_email_chunks(h, upload_id).await {
                Err(error) if generation.1 && matches!(error, Error::Unavailable(_)) => {
                    return Err(Error::InvalidInput("EMAIL_BODY_EVICTED".into()));
                }
                result => result?,
            },
            (None, None) => return Err(Error::IntegrityFailed),
            (Some(_), _) => Vec::new(),
        };
        let smtp_content = if smtp {
            Some(
                h.with(|c| {
                    let cached = c.load_cached_email(email_id)?.ok_or(Error::NotFound)?;
                    let ctx = InboundContext {
                        recipient: &h.account.to_string(),
                        email_id,
                        generation: cached.email_key_gen.ok_or(Error::IntegrityFailed)?,
                    };
                    let keys = c.inbound_keys(
                        &ctx,
                        cached
                            .wrapped_mek
                            .as_deref()
                            .ok_or(Error::IntegrityFailed)?,
                    )?;
                    let parts = inline.as_ref().map(std::slice::from_ref).unwrap_or(&chunks);
                    let raw_mime = decrypt_inbound_chunks(&keys, &ctx, parts)?;
                    let meta = cached.auth_results.as_ref().ok_or(Error::IntegrityFailed)?;
                    let local = c.open_inbound_pqmail(&raw_mime, meta, false);
                    // Consult the directory only for an approved, authenticated PQMail copy whose
                    // local key could not open it. Use the folder read after the download.
                    let may_refresh =
                        matches!(&local, Err(Error::RekeyRequired | Error::IntegrityFailed))
                            && !matches!(cached.summary.folder.as_str(), "screener" | "trash")
                            && meta["pqmail_passthrough"] == true
                            && meta["dmarc_pass"] == true
                            && !(meta["pqmail_dns_absent"] == true
                                && meta["pqmail_dkim_domain"].is_string());
                    let sender =
                        meta["header_from"]
                            .as_str()
                            .filter(|_| may_refresh)
                            .map(|address| {
                                (address.to_owned(), meta["pqmail_dkim_domain"].is_string())
                            });
                    Ok((raw_mime, local, sender))
                })
                .await?,
            )
        } else {
            None
        };
        let mut refreshed = false;
        let mut optional_404 = false;
        if let Some((sender, signed_header)) = smtp_content
            .as_ref()
            .and_then(|(_, _, sender)| sender.as_ref())
            && let Ok(id) = pqmail_core::identity::normalize_smtp(sender)
            && let Ok(disc) = discover_pqmail_via_relay(h, &id, true).await
        {
            if let Some(wire) = disc.bundle_bytes {
                match h.with(|c| c.accept_directory_bundle(sender, &wire)).await {
                    Err(Error::PolicyStale) => {}
                    // Another read may have stored this bundle while discovery was pending.
                    Ok(()) => refreshed = true,
                    Err(err) => return Err(err),
                }
            } else if disc.bundle_status == Some(404)
                && disc.policy == DnsPqmailPolicy::Optional
                && *signed_header
            {
                optional_404 = true;
            }
        }
        let trust = if cached.summary.source == "dmsg_internal" {
            // An already verified header must survive a cold/offline trust store.
            match h.trust().await {
                Ok(trust) => Some(trust),
                Err(error)
                    if cached.summary.signature_verified
                        && generation.1
                        && matches!(error, Error::Unavailable(_)) =>
                {
                    return Err(Error::InvalidInput("EMAIL_BODY_EVICTED".into()));
                }
                // Without it there is no verdict to keep with the body.
                Err(e) => return Err(e),
            }
        } else {
            None
        };
        h.with(|c| {
            let current = c.body_stamp(email_id)?;
            ensure(generation.0 == current.0, Error::VersionConflict)?;
            // Another reader may have restored this same copy while we waited.
            let latest = c.load_cached_email(email_id)?.ok_or(Error::NotFound)?;
            ensure(
                latest.summary.source == cached.summary.source
                    && latest.upload_id == cached.upload_id
                    && latest.inline_ciphertext == cached.inline_ciphertext,
                Error::VersionConflict,
            )?;
            if latest.body_cached && !current.1 && !c.partial_body(&latest)? {
                return Ok(());
            }
            ensure(generation == current, Error::VersionConflict)?;
            let mut cached = latest;
            // The headers of an unopened message come from another device's index.
            let indexed = current.1
                || !cached.summary.subject.is_empty()
                || !cached.summary.snippet.is_empty();
            let body = if smtp {
                let (raw_mime, local, _) = smtp_content.ok_or(Error::IntegrityFailed)?;
                let meta = cached.auth_results.as_ref().ok_or(Error::IntegrityFailed)?;
                let attempt = if refreshed || optional_404 {
                    c.open_inbound_pqmail(&raw_mime, meta, optional_404)
                } else {
                    local
                };
                let opened = match attempt {
                    Err(Error::Forbidden) => {
                        // The copy stays unreadable; show the warning with its headers.
                        flag_resealed_forward(&mut cached.summary);
                        c.save_cached_email(&cached)?;
                        return Ok(());
                    }
                    opened => opened?,
                };
                if let Some(mut opened) = opened {
                    let body = CachedEmailBody::from_pqmail(&mut opened);
                    cached.summary.security_tier = opened.security_tier;
                    cached.summary.wire_format = Some("pqmail/1".into());
                    cached.summary.pq_effective = true;
                    cached.summary.signature_verified = true;
                    cached.summary.post_quantum_signed = true;
                    cached.summary.is_bcc_copy = opened.is_bcc_copy;
                    cached.summary.legacy_body_unrecoverable = false;
                    cached.summary.from = opened.from;
                    cached.summary.to = opened.to;
                    cached.summary.subject = opened.subject;
                    cached.summary.date_ms = opened.date_ms;
                    cached.summary.snippet = make_snippet(&body.text);
                    cached.summary.has_attachments = body.has_attachments();
                    cached.summary.spoof_warnings = opened.spoof_warnings;
                    cached.cc = opened.cc;
                    cached.references = opened.references;
                    cached.message_id = Some(opened.message_id);
                    cached.in_reply_to = opened.in_reply_to;
                    body
                } else {
                    let mut parsed = parse_inbound_mime(
                        &raw_mime,
                        cached.auth_results.as_ref().ok_or(Error::IntegrityFailed)?,
                    )?;
                    let body = CachedEmailBody::from_mime(&mut parsed);
                    cached.summary.subject = parsed.subject;
                    cached.summary.snippet = make_snippet(&body.text);
                    if !parsed.from.is_empty() {
                        cached.summary.from = parsed.from.clone();
                    }
                    if !parsed.to.is_empty() {
                        cached.summary.to = parsed.to;
                    }
                    cached.summary.spoof_warnings = detect_spoof_warnings(
                        &cached.summary.from,
                        cached.summary.mail_from.as_deref(),
                        cached.summary.dmarc_pass,
                    );
                    cached.cc = parsed.cc;
                    cached.in_reply_to = parsed.in_reply_to;
                    cached.message_id = parsed.message_id;
                    cached.references = parsed.references;
                    cached.summary.has_attachments = body.has_attachments();
                    body
                }
            } else {
                let (mek, recipient_pq) = if let (Some(gen_num), Some(wrapped)) =
                    (cached.email_key_gen, &cached.wrapped_mek)
                {
                    c.open_email_mek(email_id, gen_num, wrapped)?
                } else if let Some(ref mek_b64) = cached.mek_b64 {
                    let raw = unb64(mek_b64)?;
                    let arr: [u8; 32] = raw.try_into().map_err(|_| Error::IntegrityFailed)?;
                    (Zeroizing::new(arr), false)
                } else {
                    return Err(Error::IntegrityFailed);
                };
                let ciphertext = inline.unwrap_or_else(|| concat_chunks(&chunks));
                let wire_id = wire_email_id(email_id);
                let mut payload = c.decrypt_email_payload(wire_id, &mek, &ciphertext)?;
                let summary = &mut cached.summary;
                if summary.source == "dmsg_internal" {
                    let (verified, pq_signed) = verify_delivered_signature(
                        trust.as_ref(),
                        cached.evidence.as_ref(),
                        summary.sender_account.as_deref(),
                        summary.stored_at,
                        now_ms(),
                        &payload,
                    );
                    restore_verification(summary, verified, pq_signed, recipient_pq)?;
                    summary.is_bcc_copy = native_bcc_copy(&payload, &h.account.to_string());
                    summary.from = match summary.sender_account.as_deref() {
                        Some(sender) => internal_sender_label(c, sender),
                        None => payload.from.clone(),
                    };
                } else {
                    summary.from = payload.from.clone();
                }
                let body = CachedEmailBody::from_payload(&mut payload);
                summary.subject = payload.subject;
                summary.snippet = make_snippet(&body.text);
                summary.to = payload.to;
                summary.date_ms = payload.date_ms;
                summary.thread_id = payload.thread_id;
                summary.has_attachments = body.has_attachments();
                cached.cc = payload.cc;
                cached.in_reply_to = payload.in_reply_to;
                body
            };

            cached.body_cached = true;
            let first_body = !current.1
                && cached
                    .summary
                    .mail_guard
                    .as_ref()
                    .is_none_or(|g| !g.body_evaluated);
            cached.summary.mail_guard = c.evaluate_item_guard(&cached, Some(&body), first_body)?;
            c.workspace.store.atomic(|_| {
                c.save_cached_email_body(email_id, &body)?;
                c.save_cached_email(&cached)?;
                c.confirm_body_source(email_id, cached.upload_id.as_deref())?;
                if !indexed && cached.summary.source != "sent" {
                    let name = format!("{INDEX_JOB}{email_id}");
                    c.workspace.put_private(c.keys()?, &name, &true)?;
                    c.mail.index.request(INDEX_JOB);
                }
                Ok(())
            })
        })
        .await?;
    }
    Ok(true)
}

/// Allow, block, or delete an email in the Screener isolation pool (`dmsg/email/screener/v1`).
pub async fn decide_screener<H: Hold>(
    h: &H,
    email_id: &str,
    decision: &str,
    allow_sender: Option<bool>,
) -> Result<Json> {
    let h = Unlocked::new(h).await?;
    decide_screener_inner(&h, email_id, decision, allow_sender, true).await
}

async fn decide_screener_inner<H: Hold>(
    h: &Unlocked<'_, H>,
    email_id: &str,
    decision: &str,
    allow_sender: Option<bool>,
    project_notice: bool,
) -> Result<Json> {
    validate_email_id(email_id)?;
    ensure_valid(matches!(decision, "allow" | "block" | "delete"), "decision")?;
    let mut payload = json!({
        "email_id": email_id,
        "decision": decision,
    });
    if let Some(flag) = allow_sender {
        payload["allow_sender"] = Json::Bool(flag);
    }
    let path = format!("/v1/inboxes/{}/emails/screener", h.account);
    // The relay replays a decision by its request ID and exact signed command.
    // Another device moving or deleting the message cannot confirm our choice.
    let request_id = random_hex();
    let mut signed = None;
    let mut prepare = |c: &mut Client| {
        let now = now_ms();
        let signer = c.signer(c.fresh_state().ok_or(Error::PolicyStale)?)?;
        let deadline = signer.deadline(now)?;
        let (command, deadline) = signed.get_or_insert_with(|| {
            let command = crate::cloud::sign_command(
                &signer,
                CMD_EMAIL_SCREENER,
                &payload,
                &request_id,
                deadline,
            );
            (command, deadline)
        });
        c.cloud
            .prepare_signed(&signer, &path, command, &request_id, *deadline, now)
    };
    let mut decided = h.send(&mut prepare).await;
    if decided == Err(Error::ExecutionUnknown) {
        decided = match h.send(prepare).await {
            // The app was away until the signature ran out. Deleting a message that is
            // already gone does no harm, so sign that again. The others stay unknown.
            Err(Error::Expired) if decision == "delete" => {
                post_signed_command(h, &path, CMD_EMAIL_SCREENER, &payload).await
            }
            Err(Error::Expired) => Err(Error::ExecutionUnknown),
            decided => decided,
        };
    }
    let res = match decided {
        // Already gone: it expired, another device removed it, or the first request did.
        Err(Error::NotFound) if decision == "delete" => {
            json!({"email_id": email_id, "decision": decision})
        }
        Err(Error::ExecutionUnknown) => {
            return Err(crate::transport::unavailable("relay", "result_unknown"));
        }
        decided => decided?,
    };

    h.with(|c| {
        let _ = c.cache_invalidate(&[crate::cache::Kind::Screener]);
        c.workspace.store.atomic(|_| {
            let before = if project_notice {
                c.pending_email_update()?
            } else {
                None
            };
            if decision == "allow" {
                if let Some(mut item) = c.load_cached_email(email_id)? {
                    item.summary.folder = "inbox".into();
                    item.summary.expires_at = None;
                    item.summary.mail_guard = c.learn_screener_decision(&item, "allow");
                    c.save_cached_email(&item)?;
                }
            } else {
                if decision == "block"
                    && let Ok(Some(item)) = c.load_cached_email(email_id)
                {
                    c.learn_screener_decision(&item, "block");
                }
                c.delete_cached_email(email_id)?;
            }
            if project_notice {
                c.project_email_notification(now_ms(), None, before)?;
            }
            Ok(())
        })
    })
    .await?;
    Ok(res)
}

/// Update folder (`inbox`/`archive`/`trash`), `read`, or `starred` state on an email (`dmsg/email/mark/v1`).
///
/// Legacy received letters (`legacy:<order_id>`) are bridged to `dmsg/inbox/mark/v1` with
/// `reopen_contact = false` for `read` and `inbox`/`archive` folder transitions.
pub async fn mark_email<H: Hold>(
    h: &H,
    email_id: &str,
    folder: Option<&str>,
    read: Option<bool>,
    starred: Option<bool>,
) -> Result<Json> {
    let h = Unlocked::new(h).await?;
    mark_email_inner(&h, email_id, folder, read, starred).await
}

async fn mark_email_inner<H: Hold>(
    h: &Unlocked<'_, H>,
    email_id: &str,
    folder: Option<&str>,
    read: Option<bool>,
    starred: Option<bool>,
) -> Result<Json> {
    if let Some(order_id) = email_id.strip_prefix("legacy:") {
        ensure_valid(crate::channel_log::is_hash(order_id), "email_id")?;
        ensure_valid(starred.is_none(), "starred")?;
        if let Some(f) = folder {
            ensure_valid(matches!(f, "inbox" | "archive"), "folder")?;
        }
        let _turn = crate::inbox::mark_turn(h, order_id).await?;
        let (current_read, current_archived) = h
            .with(|c| {
                let key = format!("inbox-letter:{order_id}");
                let letter = c
                    .workspace
                    .private::<crate::inbox::Letter>(c.keys()?, &key)?
                    .ok_or(Error::NotFound)?;
                ensure(letter.state == "visible", Error::VersionConflict)?;
                Ok((letter.read, letter.archived))
            })
            .await?;
        let next_read = read.unwrap_or(current_read);
        let next_archived = match folder {
            Some("archive") => true,
            Some("inbox") => false,
            _ => current_archived,
        };
        if next_read != current_read || next_archived != current_archived {
            crate::inbox::mark_contact_bound(h, order_id, next_read, next_archived, false).await?;
        }
        return Ok(json!({
            "email_id": email_id,
            "folder": if next_archived { "archive" } else { "inbox" },
            "read": next_read,
            "starred": false,
        }));
    }

    let wire_id = wire_email_id(email_id);
    validate_email_id(wire_id)?;
    if let Some(f) = folder {
        ensure_valid(matches!(f, "inbox" | "archive" | "trash"), "folder")?;
    }
    // The change is saved and visible from here on. A lane submits it.
    if let Some(pending) = h
        .with(|c| c.queue_email_patch(email_id, folder, read, starred))
        .await?
    {
        return Ok(json!({"email_id":email_id,"pending":pending}));
    }
    // Preserve the explicit, online-only CLI operation on uncached received IDs.
    ensure(!email_id.starts_with("sent:"), Error::NotFound)?;
    let mut payload = json!({"email_id":wire_id});
    if let Some(f) = folder {
        payload["folder"] = f.into();
    }
    if let Some(r) = read {
        payload["read"] = r.into();
    }
    if let Some(s) = starred {
        payload["starred"] = s.into();
    }
    post_signed_command(
        h,
        &format!("/v1/inboxes/{}/emails/mark", h.account),
        CMD_EMAIL_MARK,
        &payload,
    )
    .await
}

fn batch_error_code(error: &Error) -> &'static str {
    match error {
        Error::Locked => "LOCKED",
        Error::Forbidden => "FORBIDDEN",
        Error::NotFound => "NOT_FOUND",
        Error::VersionConflict => "VERSION_CONFLICT",
        Error::QuotaExceeded => "QUOTA_EXCEEDED",
        Error::InvalidInput(_) => "INVALID_INPUT",
        Error::Unavailable(_) => "UNAVAILABLE",
        Error::ExecutionUnknown => "EXECUTION_UNKNOWN",
        Error::IntegrityFailed => "INTEGRITY_FAILED",
        Error::AuthRequired => "AUTH_REQUIRED",
        Error::DeviceNotApproved => "DEVICE_NOT_APPROVED",
        Error::PolicyStale => "POLICY_STALE",
        Error::Expired => "EXPIRED",
        _ => "ERROR",
    }
}

fn dedup_email_ids(email_ids: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut unique = Vec::with_capacity(email_ids.len());
    for raw in email_ids {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
            unique.push(trimmed.to_string());
        }
    }
    unique
}

enum BatchPlan {
    NoopSuccess,
    Skip(&'static str),
    /// Saved on this device, with whether the relay still has to take it.
    Marked(Result<bool>),
    Run,
}

/// Apply folder, read, or starred updates across a batch of emails with bounded concurrency.
///
/// Unsupported items in mixed selections (for example, `legacy:` letters moved to `trash` or
/// `legacy-sent:` records) are reported in `skipped`; individual failures are collected in
/// `failed` without aborting remaining items.
pub async fn mark_emails_batch<H: Hold>(
    h: &H,
    email_ids: &[String],
    folder: Option<&str>,
    read: Option<bool>,
    starred: Option<bool>,
) -> Result<EmailBatchReport> {
    ensure_valid(
        folder.is_some() || read.is_some() || starred.is_some(),
        "patch",
    )?;
    if let Some(f) = folder {
        ensure_valid(matches!(f, "inbox" | "archive" | "trash"), "folder")?;
    }
    let unique = dedup_email_ids(email_ids);
    ensure_valid(
        !unique.is_empty() && unique.len() <= MAX_EMAIL_BATCH_ITEMS,
        "email_ids",
    )?;

    let unlocked = Unlocked::new(h).await?;
    let plans = unlocked
        .with(|c| {
            let keys = c.keys()?;
            let mut out = Vec::with_capacity(unique.len());
            for id in &unique {
                if id.starts_with("legacy-sent:") {
                    out.push((id.clone(), BatchPlan::Skip("unsupported_action")));
                    continue;
                }
                if let Some(order_id) = id.strip_prefix("legacy:") {
                    if !crate::channel_log::is_hash(order_id) {
                        out.push((id.clone(), BatchPlan::Skip("invalid_id")));
                        continue;
                    }
                    if starred.is_some() || folder == Some("trash") {
                        out.push((id.clone(), BatchPlan::Skip("unsupported_action")));
                        continue;
                    }
                    let key = format!("inbox-letter:{order_id}");
                    let Some(letter) = c.workspace.private::<crate::inbox::Letter>(keys, &key)?
                    else {
                        out.push((id.clone(), BatchPlan::Skip("not_found")));
                        continue;
                    };
                    if letter.state != "visible" {
                        out.push((id.clone(), BatchPlan::Skip("unsupported_action")));
                        continue;
                    }
                    let next_read = read.unwrap_or(letter.read);
                    let next_archived = match folder {
                        Some("archive") => true,
                        Some("inbox") => false,
                        _ => letter.archived,
                    };
                    if next_read == letter.read && next_archived == letter.archived {
                        out.push((id.clone(), BatchPlan::NoopSuccess));
                    } else {
                        out.push((id.clone(), BatchPlan::Run));
                    }
                    continue;
                }

                let wire_id = wire_email_id(id);
                if validate_email_id(wire_id).is_err() {
                    out.push((id.clone(), BatchPlan::Skip("invalid_id")));
                    continue;
                }
                match c.load_cached_email(id)? {
                    Some(item) => {
                        if item.summary.folder == "screener" {
                            out.push((id.clone(), BatchPlan::Skip("screener_requires_decision")));
                            continue;
                        }
                        let target_folder = folder.map(|f| {
                            if item.summary.source == "sent" && f == "inbox" {
                                "sent"
                            } else {
                                f
                            }
                        });
                        let unchanged = target_folder.is_none_or(|f| item.summary.folder == f)
                            && read.is_none_or(|r| item.summary.read == r)
                            && starred.is_none_or(|s| item.summary.starred == s);
                        if unchanged {
                            out.push((id.clone(), BatchPlan::NoopSuccess));
                        } else {
                            out.push((id.clone(), BatchPlan::Marked(Ok(true))));
                        }
                    }
                    None if id.starts_with("sent:") => {
                        out.push((id.clone(), BatchPlan::Skip("not_found")));
                    }
                    None => {
                        out.push((id.clone(), BatchPlan::Run));
                    }
                }
            }
            // One commit for every message this device holds.
            c.workspace.store.atomic(|_| {
                for (id, plan) in &mut out {
                    if let BatchPlan::Marked(result) = plan {
                        *result = c
                            .queue_email_patch(id, folder, read, starred)
                            .map(|pending| pending == Some(true));
                    }
                }
                Ok(())
            })?;
            Ok(out)
        })
        .await?;

    let bound = &unlocked;
    run_email_batch(bound, plans, |id| async move {
        let result = mark_email_inner(bound, &id, folder, read, starred).await;
        (id, result)
    })
    .await
}

/// Apply an `allow` or `delete` Screener decision across a batch of Screener emails.
///
/// Global blocking (`block`) is intentionally excluded from batch actions to prevent accidental
/// mass-blocking of legitimate senders.
pub async fn decide_screener_batch<H: Hold>(
    h: &H,
    email_ids: &[String],
    decision: &str,
    allow_sender: Option<bool>,
) -> Result<EmailBatchReport> {
    ensure_valid(matches!(decision, "allow" | "delete"), "decision")?;
    let unique = dedup_email_ids(email_ids);
    ensure_valid(
        !unique.is_empty() && unique.len() <= MAX_EMAIL_BATCH_ITEMS,
        "email_ids",
    )?;

    let unlocked = Unlocked::new(h).await?;
    let plans = unlocked
        .with(|c| {
            let mut out = Vec::with_capacity(unique.len());
            for id in &unique {
                if validate_email_id(id).is_err() {
                    out.push((id.clone(), BatchPlan::Skip("not_in_screener")));
                    continue;
                }
                match c.load_cached_email(id)? {
                    Some(item) if item.summary.folder == "screener" => {
                        out.push((id.clone(), BatchPlan::Run));
                    }
                    _ => out.push((id.clone(), BatchPlan::Skip("not_in_screener"))),
                }
            }
            Ok(out)
        })
        .await?;

    let bound = &unlocked;
    run_email_batch(bound, plans, |id| async move {
        let result = decide_screener_inner(bound, &id, decision, allow_sender, false).await;
        (id, result)
    })
    .await
}

fn batch_failure(email_id: String, error: &Error) -> EmailBatchFailure {
    EmailBatchFailure {
        email_id,
        code: batch_error_code(error).into(),
        message: error.to_string(),
    }
}

async fn run_email_batch<H: Hold, F: std::future::Future<Output = (String, Result<Json>)>>(
    unlocked: &Unlocked<'_, H>,
    plans: Vec<(String, BatchPlan)>,
    apply: impl Fn(String) -> F,
) -> Result<EmailBatchReport> {
    let mut report = EmailBatchReport {
        requested: plans.len(),
        succeeded: Vec::new(),
        pending: Vec::new(),
        skipped: Vec::new(),
        failed: Vec::new(),
    };
    let mut queued = Vec::new();
    for (id, plan) in plans {
        match plan {
            BatchPlan::NoopSuccess => report.succeeded.push(id),
            BatchPlan::Skip(reason) => report.skipped.push(EmailBatchSkip {
                email_id: id,
                reason: reason.into(),
            }),
            BatchPlan::Marked(Ok(pending)) => {
                if pending {
                    report.pending.push(id.clone());
                }
                report.succeeded.push(id);
            }
            BatchPlan::Marked(Err(error)) => report.failed.push(batch_failure(id, &error)),
            BatchPlan::Run => queued.push(id),
        }
    }

    if queued.is_empty() {
        return Ok(report);
    }
    let before = unlocked.with(|c| c.pending_email_update()).await?;
    let mut mutated = false;
    let outcomes = stream::iter(queued.into_iter().map(apply))
        .buffered(EMAIL_BATCH_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;

    for (id, res) in outcomes {
        match res {
            Ok(value) => {
                if value["pending"] == true {
                    report.pending.push(id.clone());
                }
                mutated = true;
                report.succeeded.push(id);
            }
            Err(error) => report.failed.push(batch_failure(id, &error)),
        }
    }

    if mutated {
        unlocked
            .with(|c| {
                c.workspace.store.atomic(|_| {
                    c.project_email_notification(now_ms(), None, before)?;
                    Ok(())
                })
            })
            .await?;
    }

    Ok(report)
}

/// Permanently purge trashed emails (`dmsg/email/empty-trash/v1`).
pub async fn empty_trash<H: Hold>(h: &H, before_ms: Option<u64>) -> Result<Json> {
    empty_folder(h, before_ms, false).await
}

/// Permanently erase the sender's Sent copies through the current cutoff.
pub async fn empty_sent<H: Hold>(h: &H, before_ms: Option<u64>) -> Result<Json> {
    empty_folder(h, before_ms, true).await
}

async fn empty_folder<H: Hold>(holder: &H, before_ms: Option<u64>, sent: bool) -> Result<Json> {
    let h = Unlocked::new(holder).await?;
    let (suffix, action) = if sent {
        ("emails-sent/empty", CMD_EMAIL_EMPTY_SENT)
    } else {
        ("emails/empty-trash", CMD_EMAIL_EMPTY_TRASH)
    };
    let result = post_signed_command(
        &h,
        &format!("/v1/inboxes/{}/{suffix}", h.account),
        action,
        &json!({"before_ms":before_ms.unwrap_or_else(now_ms)}),
    )
    .await?;
    // Consume the relay's actual deletions, including moves made on another device.
    while receive_mail(&h).await?["more"] == true {}
    Ok(result)
}

/// Fetch Screener isolation pool utilization and tier limits.
pub async fn screener_status<H: Hold>(h: &H) -> Result<Json> {
    let h = Unlocked::new(h).await?;
    h.get(&format!("/v1/inboxes/{}/screener-status", h.account))
        .await
}

fn active_byod_prefixes(account: &str, settings: &Json) -> Vec<(String, String)> {
    let mut active_prefixes = BTreeSet::new();
    if let Some(domains) = settings["domains"].as_array() {
        for d in domains {
            let domain = d["domain_norm"].as_str().unwrap_or("");
            let status = d["status"].as_str().unwrap_or("");
            let is_active = status == "active_full" || status == "active_inbound_only";
            if let Some(members) = d["members"].as_array() {
                for m in members {
                    if is_active
                        && m["member_account"].as_str() == Some(account)
                        && m["status"].as_str() == Some("active")
                        && let Some(local) = m["local_part"].as_str()
                    {
                        active_prefixes.insert((domain.to_owned(), local.to_owned()));
                    }
                }
            } else if is_active && let Some(senders) = d["senders"].as_array() {
                for s in senders {
                    if let Some(local) = s.as_str() {
                        active_prefixes.insert((domain.to_owned(), local.to_owned()));
                    }
                }
            }
        }
    }
    if let Some(bindings) = settings["domain_bindings"].as_array() {
        for b in bindings {
            let domain = b["domain_norm"].as_str().unwrap_or("");
            let status = b["domain_status"].as_str().unwrap_or("");
            if status != "active_full" && status != "active_inbound_only" {
                continue;
            }
            if let Some(prefixes) = b["prefixes"].as_array() {
                for p in prefixes {
                    if p["status"].as_str() == Some("active")
                        && let Some(local) = p["local_part"].as_str()
                    {
                        active_prefixes.insert((domain.to_owned(), local.to_owned()));
                    }
                }
            }
        }
    }
    active_prefixes.into_iter().collect()
}

/// Fetch email external receive policy, aliases, custom domains, and shared domain bindings.
pub async fn email_settings<H: Hold>(h: &H) -> Result<Json> {
    let h = Unlocked::new(h).await?;
    Ok(load_email_settings(&h, false).await?.0)
}

async fn load_email_settings<H: Hold>(
    h: &Unlocked<'_, H>,
    refresh: bool,
) -> Result<(Json, Vec<(String, String)>)> {
    let path = if refresh {
        format!("/v1/inboxes/{}/email-settings?refresh=1", h.account)
    } else {
        format!("/v1/inboxes/{}/email-settings", h.account)
    };
    let kind = crate::cache::Kind::EmailSettings;
    let scope = h.with(|c| c.cache_scope(kind)).await?;
    let settings = h.get(&path).await?;
    let prefixes = active_byod_prefixes(&h.account.to_string(), &settings);
    h.with(|c| {
        ensure(c.cache_scope(kind)? == scope, Error::VersionConflict)?;
        let synced_at = (now_ms() / 1000) as i64;
        let store = &c.workspace.store;
        let previous = store
            .meta::<Vec<(String, String)>>(maintenance::BYOD_PQMAIL_PREFIXES_META)?
            .unwrap_or_default();
        if prefixes != previous {
            if prefixes.iter().any(|prefix| !previous.contains(prefix)) {
                store.set_meta(maintenance::PQMAIL_RENEW_META, &0i64)?;
            }
            store.set_meta(maintenance::BYOD_PQMAIL_PREFIXES_META, &prefixes)?;
        }
        store.set_meta(maintenance::BYOD_PQMAIL_SYNCED_AT_META, &synced_at)?;
        Ok(())
    })
    .await?;
    Ok((settings, prefixes))
}

/// Update external receive policy or self-select outbound aliases/domains during downgrade (`dmsg/email/settings/v1`).
pub async fn update_email_settings<H: Hold>(
    h: &H,
    external_policy: Option<&str>,
    inbound_tls: Option<&str>,
    outbound_aliases: Option<Vec<String>>,
    outbound_domains: Option<Vec<String>>,
) -> Result<Json> {
    let h = Unlocked::new(h).await?;
    let mut payload = json!({});
    if let Some(pol) = external_policy {
        ensure_valid(
            matches!(pol, "external_off" | "external_screener" | "external_open"),
            "external_policy",
        )?;
        payload["external_policy"] = Json::String(pol.into());
    }
    if let Some(tls) = inbound_tls {
        ensure_valid(matches!(tls, "any" | "tls" | "pq_tls"), "inbound_tls")?;
        payload["inbound_tls"] = Json::String(tls.into());
    }
    if let Some(aliases) = outbound_aliases {
        payload["outbound_aliases"] = Json::from(aliases);
    }
    if let Some(domains) = outbound_domains {
        payload["outbound_domains"] = Json::from(domains);
    }
    post_signed_command(
        &h,
        &format!("/v1/inboxes/{}/email-settings", h.account),
        CMD_EMAIL_SETTINGS,
        &payload,
    )
    .await
}

/// Create, pause, resume, or permanently tombstone a privacy alias (`dmsg/email/alias/v1`).
pub async fn manage_email_alias<H: Hold>(h: &H, action: &str, alias: &str) -> Result<Json> {
    ensure_valid(
        matches!(action, "create" | "pause" | "resume" | "destroy"),
        "action",
    )?;
    let h = Unlocked::new(h).await?;
    post_signed_command(
        &h,
        &format!("/v1/inboxes/{}/email-aliases", h.account),
        CMD_EMAIL_ALIAS,
        &json!({ "action": action, "alias": alias }),
    )
    .await
}

/// Claim, verify, update, or unbind a BYOD custom domain (`dmsg/email/domain/v1`).
pub async fn manage_email_domain<H: Hold>(
    h: &H,
    action: &str,
    domain: &str,
    catch_all: Option<bool>,
    senders: Option<Vec<String>>,
    force: Option<bool>,
) -> Result<Json> {
    ensure_valid(
        matches!(action, "claim" | "verify" | "update" | "unbind"),
        "action",
    )?;
    let h = Unlocked::new(h).await?;
    let mut payload = json!({
        "action": action,
        "domain": domain,
    });
    if let Some(ca) = catch_all {
        payload["catch_all"] = Json::Bool(ca);
    }
    let has_senders = senders.is_some();
    if let Some(list) = senders {
        payload["senders"] = Json::from(list);
    }
    if action == "update" {
        let (settings, _) = load_email_settings(&h, true).await?;
        let domain = domain.trim().trim_end_matches('.').to_ascii_lowercase();
        let entry = owned_domain(&settings, &domain)?;
        add_domain_manifest(&h, entry, &mut payload, false).await?;
    }
    if let Some(f) = force {
        payload["force"] = Json::Bool(f);
    }
    let result = post_signed_command(
        &h,
        &format!("/v1/inboxes/{}/email-domains", h.account),
        CMD_EMAIL_DOMAIN,
        &payload,
    )
    .await?;
    if action == "verify" || (action == "update" && has_senders) {
        h.with(|c| {
            c.workspace
                .store
                .set_meta(maintenance::PQMAIL_RENEW_META, &0i64)
        })
        .await?;
    }
    Ok(result)
}

async fn resolve_member_account<H: Hold>(h: &H, raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    ensure_valid(!trimmed.is_empty(), "member_account")?;
    if let Ok(parsed) = trimmed.parse::<AccountId>() {
        return Ok(parsed.to_string());
    }
    let handle_name = trimmed.strip_prefix('@').unwrap_or(trimmed).to_lowercase();
    let rec = crate::handle::resolve(h, &handle_name)
        .await?
        .ok_or(Error::NotFound)?;
    Ok(rec.owner_account.to_string())
}

fn routes_from_domain_json(domain_obj: &Json, owner_account: &str) -> BTreeMap<String, String> {
    let mut routes = BTreeMap::new();
    if let Some(members) = domain_obj["members"].as_array() {
        for m in members {
            if let (Some(local), Some(member)) =
                (m["local_part"].as_str(), m["member_account"].as_str())
            {
                routes.insert(local.to_owned(), member.to_owned());
            }
        }
    } else if let Some(senders) = domain_obj["senders"].as_array() {
        for s in senders {
            if let Some(local) = s.as_str() {
                routes.insert(local.to_owned(), owner_account.to_owned());
            }
        }
    }
    routes
}

fn owned_domain<'a>(settings: &'a Json, domain: &str) -> Result<&'a Json> {
    settings["domains"]
        .as_array()
        .and_then(|domains| domains.iter().find(|d| d["domain_norm"] == domain))
        .ok_or(Error::NotFound)
}

/// Build the exact route snapshot that the registry will commit with this owner command.
async fn add_domain_manifest<H: Hold>(
    h: &Unlocked<'_, H>,
    entry: &Json,
    payload: &mut Json,
    force: bool,
) -> Result<()> {
    let owner = h.account.to_string();
    let mut routes = routes_from_domain_json(entry, &owner);
    let mut catch_target = payload
        .get("catch_all_target")
        .unwrap_or(&entry["catch_all_target"])
        .as_str();
    let mut postmaster = entry["postmaster_target"].as_str();
    let catch_all = payload["catch_all"]
        .as_bool()
        .or(entry["catch_all"].as_bool())
        .unwrap_or(true);
    let was_delegated = routes.values().any(|target| target != &owner);
    if let Some(senders) = payload["senders"].as_array() {
        routes.retain(|_, account| account != &owner);
        for local in senders {
            let local = local
                .as_str()
                .ok_or(Error::IntegrityFailed)?
                .trim()
                .to_ascii_lowercase();
            routes.insert(local, owner.clone());
        }
    }
    if let Some(prefixes) = payload["prefixes"].as_array() {
        for prefix in prefixes {
            let prefix = prefix.as_str().ok_or(Error::IntegrityFailed)?;
            if let Some(member) = payload["member_account"].as_str() {
                routes.insert(prefix.to_owned(), member.to_owned());
            } else if let Some(removed) = routes.remove(prefix)
                && removed != owner
                && !routes.values().any(|account| account == &removed)
            {
                if catch_target == Some(&removed) {
                    catch_target = None;
                }
                if postmaster == Some(&removed) {
                    postmaster = None;
                }
            }
        }
    }
    let delegated = routes.values().any(|target| target != &owner)
        || (catch_all && catch_target.is_some_and(|t| t != owner))
        || postmaster.is_some_and(|t| t != owner);
    if !force && !was_delegated && !delegated {
        return Ok(());
    }
    let domain = entry["domain_norm"]
        .as_str()
        .ok_or(Error::IntegrityFailed)?;
    let token = entry["verify_token"]
        .as_str()
        .ok_or(Error::IntegrityFailed)?;
    let version = entry["manifest_version"]
        .as_u64()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or(Error::VersionConflict)?;
    let (_, (cose, pq)) = h
        .signed(|c| {
            c.sign_domain_routing_manifest(
                domain,
                token,
                version,
                routes.clone(),
                catch_all.then(|| catch_target.unwrap_or(&owner).to_owned()),
                postmaster.map(str::to_owned),
            )
        })
        .await?;
    payload["manifest_cose"] = Json::String(cose);
    payload["manifest_pq_pub"] = Json::String(pq.ok_or(Error::RekeyRequired)?);
    Ok(())
}

/// Manage multi-account BYOD prefix delegation (`dmsg/email/domain-member/v1`).
///
/// For owner actions (`assign`, `revoke`, `update_manifest`), automatically builds and
/// hybrid-signs a fresh `DomainRoutingManifest` with this `root_administrator` device.
/// For member actions (`accept`, `decline`, `leave`), sends the member's signed decision directly.
pub async fn manage_email_domain_member<H: Hold>(
    h: &H,
    action: &str,
    domain: &str,
    member_account: Option<&str>,
    prefixes: Option<Vec<String>>,
    catch_all: Option<bool>,
    catch_all_target: Option<Option<&str>>,
) -> Result<Json> {
    ensure_valid(
        matches!(
            action,
            "assign" | "revoke" | "update_manifest" | "accept" | "decline" | "leave"
        ),
        "action",
    )?;
    let norm_domain = domain.trim().to_lowercase();
    let norm_domain = norm_domain.strip_suffix('.').unwrap_or(&norm_domain);
    let h = Unlocked::new(h).await?;

    if matches!(action, "accept" | "decline" | "leave") {
        let mut payload = json!({
            "action": action,
            "domain": norm_domain,
        });
        if let Some(list) = prefixes {
            let cleaned: Vec<String> = list
                .into_iter()
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
            ensure_valid(!cleaned.is_empty(), "prefixes")?;
            payload["prefixes"] = Json::from(cleaned);
        }
        let result = post_signed_command(
            &h,
            &format!("/v1/inboxes/{}/email-domain-members", h.account),
            CMD_EMAIL_DOMAIN_MEMBER,
            &payload,
        )
        .await?;
        if action == "accept" {
            h.with(|c| {
                c.workspace
                    .store
                    .set_meta(maintenance::PQMAIL_RENEW_META, &0i64)
            })
            .await?;
        }
        return Ok(result);
    }

    // Owner actions: load authoritative domain state, apply delta, sign updated DomainRoutingManifest.
    let (settings, _) = load_email_settings(&h, true).await?;
    let domain_obj = owned_domain(&settings, norm_domain)?;
    let mut payload = json!({
        "action": action,
        "domain": norm_domain,
    });

    if let Some(ca) = catch_all {
        payload["catch_all"] = Json::Bool(ca);
    }
    if let Some(target) = catch_all_target {
        payload["catch_all_target"] = match target {
            Some(raw) => Json::String(resolve_member_account(&h, raw).await?),
            None => Json::Null,
        };
    }

    match action {
        "assign" => {
            let resolved_member = resolve_member_account(
                &h,
                member_account.ok_or_else(|| Error::InvalidInput("member_account".into()))?,
            )
            .await?;
            let list: Vec<String> = prefixes
                .unwrap_or_default()
                .into_iter()
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
            ensure_valid(!list.is_empty(), "prefixes")?;
            for p in &list {
                ensure_valid(dmsg_protocol::email::is_valid_domain_prefix(p), "prefixes")?;
            }
            payload["member_account"] = Json::String(resolved_member);
            payload["prefixes"] = Json::from(list);
        }
        "revoke" => {
            let list: Vec<String> = prefixes
                .unwrap_or_default()
                .into_iter()
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
            ensure_valid(!list.is_empty(), "prefixes")?;
            payload["prefixes"] = Json::from(list);
        }
        _ => {}
    }

    add_domain_manifest(&h, domain_obj, &mut payload, action == "update_manifest").await?;

    let result = post_signed_command(
        &h,
        &format!("/v1/inboxes/{}/email-domain-members", h.account),
        CMD_EMAIL_DOMAIN_MEMBER,
        &payload,
    )
    .await?;
    if action == "assign" && payload["member_account"].as_str() == Some(&h.account.to_string()) {
        h.with(|c| {
            c.workspace
                .store
                .set_meta(maintenance::PQMAIL_RENEW_META, &0i64)
        })
        .await?;
    }
    Ok(result)
}

/// Re-sign `DomainRoutingManifest` for every owned domain with delegated routes after admin
/// root rotation / device recovery.
pub(super) async fn refresh_owned_domain_manifests<H: Hold>(h: &Unlocked<'_, H>) -> Result<()> {
    let (settings, _) = load_email_settings(h, true).await?;
    let domains = settings["domains"]
        .as_array()
        .ok_or(Error::IntegrityFailed)?;
    for entry in domains {
        let mut payload = json!({"action":"update_manifest", "domain":entry["domain_norm"]});
        add_domain_manifest(h, entry, &mut payload, false).await?;
        if payload.get("manifest_cose").is_none() {
            continue;
        }
        post_signed_command(
            h,
            &format!("/v1/inboxes/{}/email-domain-members", h.account),
            CMD_EMAIL_DOMAIN_MEMBER,
            &payload,
        )
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_returned_recipient_is_named_as_the_relay_names_it() {
        // The relay's own test computes the same value.
        assert_eq!(
            outbound_recipient_digest(&"a".repeat(64), " Bob@Example.org"),
            "c4201ce24b8426fae83d70f3084e140f754148c5386f6cd7568afaad559e0a05"
        );
    }

    #[test]
    fn a_native_message_that_leaves_out_its_reader_is_a_blind_copy() {
        let mut payload: EmailPayload = serde_json::from_value(json!({
            "v":1, "email_id":"aa", "from":"a", "to":["b"], "cc":["c"], "subject":"", "text":"",
            "date_ms":1
        }))
        .unwrap();
        assert!(!native_bcc_copy(&payload, "b") && !native_bcc_copy(&payload, "c"));
        payload.cc.clear();
        assert!(native_bcc_copy(&payload, "c"));
    }

    #[test]
    fn a_sync_beside_an_email_upload_keeps_its_bytes() {
        let dir = crate::testing::TempDir::new();
        let client = crate::testing::unlocked(&dir.0, false, None);
        let sealed = vec![7; 100];
        let (plan, _, _) = email_upload_plan(&"ab".repeat(32), &sealed, 1).unwrap();
        client.stage_email_upload(&plan, &sealed).unwrap();
        let bytes = || {
            client
                .workspace
                .store
                .chunk(&plan.chunks[0].digest)
                .unwrap()
        };
        client.collect_chunks(now_ms()).unwrap();
        assert_eq!(bytes(), Some(sealed.clone()));
        client.release_chunks(&plan.upload_id).unwrap();
        client.collect_chunks(now_ms()).unwrap();
        assert!(bytes().is_none());
    }

    #[tokio::test]
    async fn a_handle_pinned_to_two_contacts_cannot_select_a_recipient() {
        use crate::{
            contacts::ContactInput,
            testing::{TempDir, unlocked},
        };
        let dir = TempDir::new();
        let mut c = unlocked(&dir.0, false, None);
        for account in ["dbckt3mu97gecq800000", "dbrt466u97gecq800000"] {
            let input: ContactInput = serde_json::from_value(json!({
                "dmsg":{"account_id":account, "pinned_handle":"@Alice"}
            }))
            .unwrap();
            c.contact_upsert(None, None, input).unwrap();
        }
        let input =
            serde_json::from_value(json!({"to":["@Alice"], "subject":"Private", "text":"Hello"}))
                .unwrap();
        assert_eq!(
            send_email(&c.hold(), input).await,
            Err(outbox::handle_changed())
        );
    }

    #[tokio::test]
    async fn fixed_delivery_replays_the_original_envelope_and_records_only_confirmed_mail() {
        use crate::testing::{TempDir, account_state, scripted_relay, unlocked};
        let dir = TempDir::new();
        let mut c = unlocked(&dir.0, false, None);
        let id = random_hex();
        let recipient = crate::feedback::RECIPIENT;
        let from = c.account().unwrap().id.to_string();
        let security = account_state(&c).security;
        let payload: EmailPayload = serde_json::from_value(json!({
            "v": 1, "email_id": id, "from": from, "to": [recipient], "cc": [],
            "subject": "Feedback", "text": "Screenshot attached", "date_ms": now_ms()
        }))
        .unwrap();
        let (mek, ciphertext) = c.encrypt_email_payload(&payload).unwrap();
        let mut meta = Client::build_sent_meta(
            &payload,
            vec![],
            &mek,
            None,
            ciphertext.len() as u64,
            EmailSecurityTier::DmsgE2eeClassic,
            false,
            None,
        );
        meta.inline_ciphertext = Some(ByteBuf::from(ciphertext.clone()));
        let pending = PendingInternalEmail {
            request: json!({"email_id": id, "recipients": [{"recipient": recipient}],
                "inline_ciphertext": b64(&ciphertext), "bytes": ciphertext.len(), "dedup_key": id}),
            sent: SentCopy {
                meta,
                body: CachedEmailBody {
                    text: payload.text.clone(),
                    ..Default::default()
                },
                post_quantum_signed: false,
                wire_format: Some("dmsg-email/1".into()),
            },
        };
        let key = fixed_delivery_key(&id);
        let delivery = "/v1/emails/deliver";
        let server = scripted_relay(&mut c, vec![
            ("post", delivery.into(), Some(json!({"ok":false,"error":{"code":"POLICY_STALE"}}))),
            ("post", delivery.into(), Some(json!({"ok":true,"data":{"results":[{"ok":false,"recipient":recipient,"code":"TOO_LARGE"}]}}))),
            ("post", delivery.into(), Some(json!({"ok":true,"data":{"results":[{"ok":false,"recipient":recipient,"code":"UNAVAILABLE"}]}}))),
            ("post", delivery.into(), Some(json!({"ok":true,"data":{"results":[{"ok":false,"recipient":recipient,"code":"RESULT_EXPIRED"}]}}))),
            ("post", delivery.into(), None),
            ("post", delivery.into(), Some(json!({"ok":true,"data":{"results":[{"ok":true,"recipient":recipient,"email_id":id,"status":"deduped"}]}}))),
            ("post", format!("/v1/inboxes/{from}/emails-sent"), Some(json!({"ok":true,"data":{}}))),
        ]).await;
        let fixed = || FixedInternalDelivery {
            email_id: &id,
            on_before_deliver: |c, _| c.workspace.put_private(c.keys()?, "test-submitted", &true),
            previously_submitted: false,
            on_rejected: |c, _| c.workspace.put_private(c.keys()?, "test-submitted", &false),
        };
        async fn attempt(
            c: &mut Client,
            fixed: FixedInternalDelivery<'_>,
            pending: &PendingInternalEmail,
        ) -> Result<Json> {
            let hold = c.hold();
            deliver_fixed_email(&Unlocked::new(&hold).await?, &fixed, pending, true).await
        }
        assert_eq!(
            attempt(&mut c, fixed(), &pending).await,
            Err(Error::PolicyStale)
        );
        assert_eq!(
            c.workspace
                .private::<bool>(c.keys().unwrap(), "test-submitted")
                .unwrap(),
            Some(false)
        );
        assert!(
            c.workspace
                .open_sealed(c.keys().unwrap(), &key)
                .unwrap()
                .is_none()
        );
        // Confirmed first-attempt TOO_LARGE (InvalidInput("REQUEST_TOO_LARGE")) also rolls back.
        assert_eq!(
            attempt(&mut c, fixed(), &pending).await,
            Err(Error::InvalidInput("REQUEST_TOO_LARGE".into()))
        );
        assert_eq!(
            c.workspace
                .private::<bool>(c.keys().unwrap(), "test-submitted")
                .unwrap(),
            Some(false)
        );
        assert!(
            c.workspace
                .open_sealed(c.keys().unwrap(), &key)
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            attempt(&mut c, fixed(), &pending).await,
            Err(Error::Unavailable(_))
        ));
        assert_eq!(
            c.workspace
                .private::<bool>(c.keys().unwrap(), "test-submitted")
                .unwrap(),
            Some(true)
        );
        let input: ComposeEmailInput = serde_json::from_value(
            json!({"to":[recipient], "subject":"Feedback","text":payload.text}),
        )
        .unwrap();
        let retry = || FixedInternalDelivery {
            previously_submitted: true,
            ..fixed()
        };
        // Transient relay RESULT_EXPIRED inside the dedup window returns Err, keeping replay data.
        assert_eq!(
            send_email_fixed(&c.hold(), input.clone(), retry()).await,
            Err(Error::ResultExpired)
        );
        assert!(
            c.workspace
                .open_sealed(c.keys().unwrap(), &key)
                .unwrap()
                .is_some()
        );
        assert_eq!(
            send_email_fixed(&c.hold(), input.clone(), retry()).await,
            Err(Error::ExecutionUnknown)
        );
        assert!(c.load_cached_email(&id).unwrap().is_none());
        assert_eq!(
            send_email_fixed(&c.hold(), input, retry()).await.unwrap(),
            FixedSendOutcome::Sent
        );
        let item = c.email_get_local(&id, false).unwrap();
        assert_eq!(item.summary.date_ms, payload.date_ms);
        assert_eq!(item.text, payload.text);
        assert!(
            c.workspace
                .open_sealed(c.keys().unwrap(), &key)
                .unwrap()
                .is_none()
        );
        let requests = server.await.unwrap();
        let command = |bytes: &[u8], action: &str| {
            let wrapper: Json = decode(bytes, MAX_RECORD).unwrap();
            crate::cloud::verify_command::<Json>(
                wrapper["cose_sign1"].as_str().unwrap(),
                &security.snapshot.issuer,
                &security.devices,
                action,
            )
            .unwrap()
        };
        for request in &requests[..6] {
            assert_eq!(command(request, CMD_EMAIL_DELIVER), pending.request);
        }
        let sent = command(&requests[6], CMD_EMAIL_SENT);
        let synced: SentMeta = c
            .open_vrk_email_record(
                VRK_EMAIL_SENT_DOMAIN,
                sent["root_generation"].as_u64().unwrap(),
                sent["ciphertext"].as_str().unwrap(),
            )
            .unwrap();
        assert_eq!(synced, pending.sent.meta);
        let mut expired = pending;
        expired.sent.meta.date_ms = now_ms() - DEDUP_REPLAY_WINDOW_MS;
        c.workspace
            .put_private(c.keys().unwrap(), &key, &expired)
            .unwrap();
        let input = serde_json::from_value(
            json!({"to":[recipient], "subject":"Feedback", "text":"Original"}),
        )
        .unwrap();
        assert_eq!(
            send_email_fixed(&c.hold(), input, retry()).await,
            Ok(FixedSendOutcome::ReplayExpired)
        );
    }

    /// An expired result settles a Sent copy for good, so an upload that ran
    /// out of time must never look like one.
    #[tokio::test]
    async fn an_email_upload_the_relay_ends_goes_again_and_stays_retryable() {
        use std::sync::Mutex;

        struct Ending(Mutex<Client>, Mutex<Vec<String>>);
        impl Hold for Ending {
            async fn with<T: Send>(
                &self,
                step: impl FnOnce(&mut Client) -> Result<T> + Send,
            ) -> Result<T> {
                step(&mut self.0.lock().unwrap())
            }

            async fn find(&self, _: &str) -> Result<Option<Json>> {
                Ok(None)
            }

            async fn post<P: Serialize + Sync>(
                &self,
                _: &str,
                domain: &str,
                payload: &P,
                _: &Hash,
            ) -> Result<Json> {
                assert_eq!(domain, "dmsg/upload/reserve/v1");
                let plan = serde_json::to_value(payload).unwrap();
                let id = plan["upload_id"].as_str().unwrap().to_owned();
                self.1.lock().unwrap().push(id);
                Err(Error::ResultExpired)
            }
        }

        let dir = crate::testing::TempDir::new();
        let client = crate::testing::unlocked(&dir.0, false, None);
        let account = client.account().unwrap().id;
        let relay = Ending(Mutex::new(client), Mutex::new(Vec::new()));
        let error = upload_email_ciphertext(&relay, &account, &random_hex(), &[7; 100])
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Unavailable(_)));
        assert_eq!(Retry::of(&error), Retry::Transient);
        let uploads = relay.1.lock().unwrap();
        assert_eq!(uploads.len(), 2);
        assert_ne!(uploads[0], uploads[1]);
        let client = relay.0.lock().unwrap();
        assert!(client.workspace.store.chunk_digests().unwrap().is_empty());
    }

    #[test]
    fn email_upload_bills_manifest_and_fits_the_device_transport() {
        let ciphertext = vec![0x34; CHUNK + 10];
        let (plan, manifest, bytes) = email_upload_plan(&random_hex(), &ciphertext, 1).unwrap();
        assert_eq!(plan.chunks.len(), 2);
        assert!(
            plan.chunks
                .iter()
                .all(|slot| slot.size <= crate::cloud::MAX_CHUNK as u64)
        );
        assert_eq!(plan.manifest_size, manifest.len() as u64);
        assert_eq!(
            bytes,
            plan.manifest_size + plan.chunks.iter().map(|slot| slot.size).sum::<u64>()
        );
        assert_eq!(plan.manifest_digest, hex::encode(*sha256(&manifest)));
    }

    #[tokio::test]
    async fn recovered_administrator_retries_manifest_refresh_independently_of_email_key() {
        use crate::pqc::{MLDSA65_SUITE, XWING_SUITE, pq_sig_key_digest};
        use crate::testing::{TempDir, account_state, scripted_relay, unlocked};
        use dmsg_types::user::DevicePqCommitment;

        let dir = TempDir::new();
        let mut c = unlocked(&dir.0, false, None);
        let owner = c.account().unwrap().id.to_string();
        let member = "dbrt466u97gecq800000";
        let settings_path = format!("/v1/inboxes/{owner}/email-settings?refresh=1");
        let members_path = format!("/v1/inboxes/{owner}/email-domain-members");
        let settings = Some(json!({"ok":true, "data":{"domains":[{
            "domain_norm":"acme.example", "verify_token":"tok-1", "status":"active_full",
            "catch_all": false, "manifest_version": 7,
            "members":[{"local_part":"sales","member_account":member,"status":"active"}]
        }]}}));
        let server = scripted_relay(
            &mut c,
            vec![
                ("get", settings_path.clone(), settings.clone()),
                (
                    "post",
                    members_path.clone(),
                    Some(json!({"ok":false,"error":{"code":"VERSION_CONFLICT","message":"Retry"}})),
                ),
                ("get", settings_path, settings),
                ("post", members_path, Some(json!({"ok":true,"data":{}}))),
            ],
        )
        .await;
        let mut security = account_state(&c).security;
        let device = c.device_id().unwrap();
        let pq_pub = mldsa65_public(c.keys().unwrap().pq_signing.as_deref().unwrap());
        security.pq_commitments.insert(
            device,
            DevicePqCommitment {
                kem_suite: XWING_SUITE.into(),
                kem_digest: Hash::new([0; 32]),
                sig_suite: Some(MLDSA65_SUITE.into()),
                sig_digest: Some(pq_sig_key_digest(MLDSA65_SUITE, &pq_pub)),
            },
        );
        security.certified_at = now_ms();
        c.published = Some(security.certified_at);
        c.security = Some(security.clone());
        assert_eq!(
            maintenance::refresh_domain_manifests(&c.hold()).await,
            Err(Error::VersionConflict)
        );
        maintenance::refresh_domain_manifests(&c.hold())
            .await
            .unwrap();
        maintenance::refresh_domain_manifests(&c.hold())
            .await
            .unwrap();

        let bodies = server.await.unwrap();
        let wrapper: Json = decode(&bodies[3], MAX_RECORD).unwrap();
        let command: Json = crate::cloud::verify_command(
            wrapper["cose_sign1"].as_str().unwrap(),
            &security.snapshot.issuer,
            &security.devices,
            CMD_EMAIL_DOMAIN_MEMBER,
        )
        .unwrap();
        let manifest = dmsg_protocol::email::verify_domain_routing_manifest(
            &unb64(command["manifest_cose"].as_str().unwrap()).unwrap(),
            &security.snapshot,
            &security.devices,
            Some(&security.pq_commitments),
            Some(&pq_pub),
        )
        .unwrap();
        assert!(manifest.post_quantum_signed);
        assert_eq!(manifest.payload.manifest_version, 8);
        assert_eq!(manifest.payload.routes["sales"], member);
    }

    #[tokio::test]
    async fn domain_member_assign_signs_manifest_and_member_accept_skips_manifest() {
        use crate::testing::{TempDir, scripted_relay, unlocked};
        let dir = TempDir::new();
        let mut c = unlocked(&dir.0, false, None);
        let owner = c.account().unwrap().id.to_string();
        let member = "dbrt466u97gecq800000";
        let settings_path = format!("/v1/inboxes/{owner}/email-settings?refresh=1");
        let members_path = format!("/v1/inboxes/{owner}/email-domain-members");

        let server = scripted_relay(
            &mut c,
            vec![
                (
                    "get",
                    settings_path.clone(),
                    Some(json!({
                        "ok": true,
                        "data": {
                            "domains": [{
                                "domain_norm": "acme.example",
                                "verify_token": "tok-1",
                                "status": "active_full",
                                "catch_all": true,
                                "senders": ["ceo"],
                                "members": [{
                                    "domain_norm": "acme.example",
                                    "local_part": "ceo",
                                    "member_account": owner,
                                    "status": "active",
                                    "created_at": 1,
                                    "updated_at": 1
                                }],
                                "manifest_version": 0
                            }],
                            "domain_bindings": []
                        }
                    })),
                ),
                (
                    "post",
                    members_path.clone(),
                    Some(json!({
                        "ok": true,
                        "data": {
                            "domain_norm": "acme.example",
                            "manifest_version": 1
                        }
                    })),
                ),
                (
                    "post",
                    members_path.clone(),
                    Some(json!({
                        "ok": true,
                        "data": {
                            "domain_norm": "partner.example",
                            "prefixes": [{ "local_part": "me", "status": "active" }]
                        }
                    })),
                ),
            ],
        )
        .await;

        let assigned = manage_email_domain_member(
            &c.hold(),
            "assign",
            "acme.example",
            Some(member),
            Some(vec!["alice".into()]),
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(assigned["manifest_version"], 1);
        assert!(matches!(
            manage_email_domain_member(
                &c.hold(),
                "leave",
                "partner.example",
                None,
                Some(vec![" ".into()]),
                None,
                None
            )
            .await,
            Err(Error::InvalidInput(_))
        ));

        let accepted = manage_email_domain_member(
            &c.hold(),
            "accept",
            "partner.example",
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(accepted["domain_norm"], "partner.example");
        assert_eq!(
            c.workspace
                .store
                .meta::<i64>(maintenance::PQMAIL_RENEW_META)
                .unwrap(),
            Some(0)
        );
        drop(server);
    }

    #[tokio::test]
    async fn owner_domain_sender_changes_schedule_immediate_pqmail_publish() {
        use crate::testing::{TempDir, scripted_relay, unlocked};
        let dir = TempDir::new();
        let mut c = unlocked(&dir.0, false, None);
        let owner = c.account().unwrap().id.to_string();
        let settings_path = format!("/v1/inboxes/{owner}/email-settings?refresh=1");
        let domains_path = format!("/v1/inboxes/{owner}/email-domains");
        let members_path = format!("/v1/inboxes/{owner}/email-domain-members");
        let future = (now_ms() / 1000) as i64 + 86_400;
        let domain_settings = Some(json!({
            "ok": true,
            "data": {
                "domains": [{
                    "domain_norm": "acme.example",
                    "verify_token": "tok-1",
                    "status": "active_full",
                    "catch_all": true,
                    "senders": ["ceo"],
                    "members": [{
                        "domain_norm": "acme.example",
                        "local_part": "ceo",
                        "member_account": owner,
                        "status": "active",
                        "created_at": 1,
                        "updated_at": 1
                    }],
                    "manifest_version": 0
                }],
                "domain_bindings": []
            }
        }));
        let server = scripted_relay(
            &mut c,
            vec![
                ("get", settings_path.clone(), domain_settings.clone()),
                (
                    "post",
                    domains_path.clone(),
                    Some(json!({ "ok": true, "data": { "domain_norm": "acme.example" } })),
                ),
                ("get", settings_path, domain_settings),
                (
                    "post",
                    members_path,
                    Some(json!({ "ok": true, "data": { "domain_norm": "acme.example" } })),
                ),
            ],
        )
        .await;

        c.workspace
            .store
            .set_meta(maintenance::PQMAIL_RENEW_META, &future)
            .unwrap();
        manage_email_domain(
            &c.hold(),
            "update",
            "acme.example",
            None,
            Some(vec!["ceo".into(), "billing".into()]),
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            c.workspace
                .store
                .meta::<i64>(maintenance::PQMAIL_RENEW_META)
                .unwrap(),
            Some(0)
        );

        c.workspace
            .store
            .set_meta(maintenance::PQMAIL_RENEW_META, &future)
            .unwrap();
        manage_email_domain_member(
            &c.hold(),
            "assign",
            "acme.example",
            Some(&owner),
            Some(vec!["ops".into()]),
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            c.workspace
                .store
                .meta::<i64>(maintenance::PQMAIL_RENEW_META)
                .unwrap(),
            Some(0)
        );
        drop(server);
    }

    #[tokio::test]
    async fn unresolved_recipients_return_typed_email_recipient_invalid_code() {
        use crate::testing::{TempDir, unlocked};
        let dir = TempDir::new();
        let mut c = unlocked(&dir.0, false, None);
        let input = serde_json::from_value(json!({
            "to": ["not-an-address"],
            "subject": "Hi",
            "text": "Hello"
        }))
        .unwrap();
        let err = send_email(&c.hold(), input).await.unwrap_err();
        assert_eq!(crate::error_code(&err), "EMAIL_RECIPIENT_INVALID");
    }

    #[tokio::test]
    async fn missing_outbound_sender_distinguishes_free_plan_from_unselected_sender() {
        use crate::testing::{TempDir, scripted_relay, unlocked};
        let dir = TempDir::new();
        let mut c = unlocked(&dir.0, false, None);
        let me = c.account().unwrap().id.to_string();
        let settings_path = format!("/v1/inboxes/{me}/email-settings");
        let server = scripted_relay(
            &mut c,
            vec![
                (
                    "get",
                    settings_path.clone(),
                    Some(json!({"ok": true, "data": {"outbound_allowed": false}})),
                ),
                (
                    "get",
                    settings_path.clone(),
                    Some(json!({"ok": true, "data": {"outbound_allowed": true}})),
                ),
                (
                    "get",
                    settings_path,
                    Some(json!({"ok": false, "error": {"code": "UNAVAILABLE"}})),
                ),
            ],
        )
        .await;
        let hold = c.hold();
        let unlocked_hold = Unlocked::new(&hold).await.unwrap();

        let free_err = missing_outbound_sender_error(&unlocked_hold).await;
        assert_eq!(crate::error_code(&free_err), "EMAIL_OUTBOUND_PLAN_REQUIRED");

        let paid_err = missing_outbound_sender_error(&unlocked_hold).await;
        assert_eq!(crate::error_code(&paid_err), "EMAIL_SENDER_REQUIRED");

        let fallback_err = missing_outbound_sender_error(&unlocked_hold).await;
        assert_eq!(crate::error_code(&fallback_err), "EMAIL_SENDER_REQUIRED");

        assert_eq!(
            crate::error_code(&dmsg_types::invalid("EMAIL_RECIPIENT_NOT_FOUND")),
            "EMAIL_RECIPIENT_NOT_FOUND"
        );
        server.await.unwrap();
    }
}
