//! Uploads of an account or a channel: a signed plan, ciphertext chunks, a
//! manifest and a finalize command. A retry reuses the stored plan and resumes after
//! the chunks already stored; an upload the relay already holds under the
//! same ID must carry the same plan. Each request waits on the relay
//! without the client ([`Hold`]).

use crate::client::Client;
use crate::cloud::Cloud;
use crate::files::{BlobStore, Source};
use crate::hold::Hold;
use dmsg_types::{Error, Hash, Result, ensure};
use futures_util::{StreamExt, TryStreamExt, stream, stream::FuturesUnordered};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize, Clone)]
pub(crate) struct UploadSlot {
    pub url: String,
    pub digest: String,
    pub size: u64,
    pub signed_headers: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct UploadGrant {
    upload_id: String,
    expires_at: u64,
    manifest: UploadSlot,
    chunks: Vec<UploadSlot>,
}

impl UploadGrant {
    fn slot(&self, plan: &UploadPlan, index: usize) -> Result<UploadSlot> {
        ensure(
            self.upload_id == plan.upload_id && self.chunks.len() == plan.chunks.len(),
            Error::IntegrityFailed,
        )?;
        let (slot, size, digest) = if index == plan.chunks.len() {
            (&self.manifest, plan.manifest_size, &plan.manifest_digest)
        } else {
            let expected = plan.chunks.get(index).ok_or(Error::IntegrityFailed)?;
            let slot = self.chunks.get(index).ok_or(Error::IntegrityFailed)?;
            (slot, expected.size, &expected.digest)
        };
        ensure(
            slot.size == size && slot.digest == *digest,
            Error::IntegrityFailed,
        )?;
        Ok(slot.clone())
    }
}

fn read_part(
    client: &mut Client,
    plan: &UploadPlan,
    manifest: &[u8],
    source: Source,
    index: usize,
) -> Result<Vec<u8>> {
    if index == plan.chunks.len() {
        ensure(
            manifest.len() as u64 == plan.manifest_size,
            Error::IntegrityFailed,
        )?;
        return Ok(manifest.to_vec());
    }
    let chunk = &plan.chunks[index];
    let bytes = client
        .source(source)?
        .chunk(&chunk.digest)?
        .ok_or(Error::RecoveryIncomplete)?;
    ensure(bytes.len() as u64 == chunk.size, Error::IntegrityFailed)?;
    Ok(bytes)
}

async fn fetch_upload_grant<H: Hold>(h: &H, path: &str) -> Result<UploadGrant> {
    let grant = match h.get(&format!("{path}/upload-urls")).await {
        // The relay also answers this when the quota lease behind the
        // reservation has under a second left. Asking for a login would stop
        // every upload for a quarter of an hour; a new reservation gets a new
        // lease, and a login that did end fails there.
        Err(Error::AuthRequired) => return Err(Error::ResultExpired),
        grant => grant?,
    };
    serde_json::from_value(grant).map_err(|_| Error::IntegrityFailed)
}

async fn send_upload_slot(
    client: Cloud,
    pos: usize,
    index: usize,
    grant_version: usize,
    slot: UploadSlot,
    bytes: Vec<u8>,
    delay_ms: u64,
) -> (usize, usize, usize, Result<()>) {
    if delay_ms > 0 {
        futures_timer::Delay::new(std::time::Duration::from_millis(delay_ms)).await;
    }
    (
        pos,
        index,
        grant_version,
        client.upload_slot(&slot, bytes).await,
    )
}

struct UploadBatch<'a> {
    path: &'a str,
    plan: &'a UploadPlan,
    manifest: &'a [u8],
    source: Source,
    parts: &'a [usize],
    width: usize,
}

async fn upload_via_presigned<H: Hold>(
    h: &H,
    relay: &Cloud,
    batch: &UploadBatch<'_>,
    progress: &mut (impl FnMut(&mut Client, PartProgress) -> Result<()> + Send),
) -> Result<bool> {
    let UploadBatch {
        path,
        plan,
        manifest,
        source,
        parts,
        width,
    } = *batch;
    let mut grant = match fetch_upload_grant(h, path).await {
        Ok(grant) => grant,
        Err(Error::NotFound | Error::UnsupportedProtocol) => return Ok(false),
        Err(error) => return Err(error),
    };
    // If the local clock is ahead of the server's clock, rely on 403 renewal
    // instead of refetching upload-urls before every chunk.
    let mut grant_proactive = grant.expires_at > crate::now_ms() + 1_000;
    let count = plan.chunks.len();
    let mut pending = FuturesUnordered::new();
    let mut next = 0;
    // Several grants may share the same expiry when capped by the same lease.
    let mut grant_version = 0;
    let mut attempts = vec![0u8; parts.len()];
    let mut renewed = vec![false; parts.len()];
    let mut first_error: Option<Error> = None;
    while (first_error.is_none() && next < parts.len()) || !pending.is_empty() {
        while first_error.is_none() && next < parts.len() && pending.len() < width {
            if grant_proactive && grant.expires_at <= crate::now_ms() + 1_000 {
                grant = fetch_upload_grant(h, path).await?;
                grant_proactive = grant.expires_at > crate::now_ms() + 1_000;
                grant_version += 1;
            }
            let pos = next;
            let index = parts[pos];
            let slot = grant.slot(plan, index)?;
            let bytes = h
                .with(|c| read_part(c, plan, manifest, source, index))
                .await?;
            pending.push(send_upload_slot(
                relay.clone(),
                pos,
                index,
                grant_version,
                slot,
                bytes,
                0,
            ));
            next += 1;
        }
        let Some((pos, index, sent_version, result)) = pending.next().await else {
            break;
        };
        match result {
            Ok(()) => {
                if index < count {
                    h.with(|c| progress(c, PartProgress::Stored(index))).await?;
                }
            }
            Err(Error::Expired) if !renewed[pos] && first_error.is_none() => {
                renewed[pos] = true;
                if grant_version == sent_version {
                    grant = fetch_upload_grant(h, path).await?;
                    grant_proactive = grant.expires_at > crate::now_ms() + 1_000;
                    grant_version += 1;
                }
                let slot = grant.slot(plan, index)?;
                let bytes = h
                    .with(|c| read_part(c, plan, manifest, source, index))
                    .await?;
                pending.push(send_upload_slot(
                    relay.clone(),
                    pos,
                    index,
                    grant_version,
                    slot,
                    bytes,
                    0,
                ));
            }
            Err(ref error @ Error::Unavailable(_))
                if attempts[pos] < 2
                    && first_error.is_none()
                    && crate::transport::retry_after(error).is_none() =>
            {
                let delay = 500u64 << attempts[pos];
                attempts[pos] += 1;
                if grant_proactive && grant.expires_at <= crate::now_ms() + delay + 1_000 {
                    grant = fetch_upload_grant(h, path).await?;
                    grant_proactive = grant.expires_at > crate::now_ms() + 1_000;
                    grant_version += 1;
                }
                let slot = grant.slot(plan, index)?;
                let bytes = h
                    .with(|c| read_part(c, plan, manifest, source, index))
                    .await?;
                pending.push(send_upload_slot(
                    relay.clone(),
                    pos,
                    index,
                    grant_version,
                    slot,
                    bytes,
                    delay,
                ));
            }
            Err(error) => {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
    }
    if let Some(error) = first_error {
        return Err(error);
    }
    Ok(true)
}

/// One ciphertext chunk of a plan.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ChunkRef {
    /// SHA-256 of the chunk, lowercase hex.
    pub digest: String,
    /// Chunk length in bytes.
    pub size: u64,
}

/// Account-root-encrypted source and recovery information; opaque to the relay.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ManagementEnvelope {
    /// The account root generation used to encrypt the metadata.
    pub generation: u64,
    /// Authenticated encrypted metadata, base64url.
    pub ciphertext: String,
}

/// The upload plan the device signs with `dmsg/upload/reserve/v1`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UploadPlan {
    /// Optional encrypted management information of the uploader.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub management: Option<ManagementEnvelope>,
    /// Upload ID, lowercase hex.
    pub upload_id: String,
    /// Object ID: the item, file or root bundle digest.
    pub object_id: String,
    /// Version ID of the object.
    pub version_id: String,
    /// Content-root generation the manifest is sealed under.
    pub root_generation: u64,
    /// Always 0 for account uploads.
    pub epoch: u64,
    /// Always null for account uploads.
    pub control_head: Option<String>,
    /// `root`, `vault` or `file`.
    pub kind: String,
    /// The chunks, in order.
    pub chunks: Vec<ChunkRef>,
    /// SHA-256 of the manifest bytes.
    pub manifest_digest: String,
    /// Manifest length in bytes.
    pub manifest_size: u64,
    /// When an unfinished upload lapses, in Unix milliseconds.
    pub expires_at: u64,
}

#[derive(Deserialize)]
struct UploadStatus {
    status: String,
    plan: UploadPlan,
    #[serde(default)]
    quota_state: Option<String>,
    #[serde(default)]
    public_url: Option<String>,
    #[serde(default)]
    lease_expires_at: Option<u64>,
}

#[derive(Serialize)]
struct UploadRef<'a> {
    upload_id: &'a str,
}

/// A new plan should leave this much time to start. Existing reservations
/// remain resumable until their actual deadline; their leases may be shorter.
const UPLOAD_MARGIN_MS: u64 = 300_000;
/// Largest ciphertext total (chunks + manifest) eligible for single-request inline upload.
pub(crate) const INLINE_UPLOAD_MAX_BYTES: u64 = 64 * 1024;

/// Leave five minutes below the relay's 24-hour limit. This exceeds the
/// clock skew permitted by the account certificates and request proofs;
/// upload plans must not depend on network latency to fit below that limit.
pub(crate) fn expires_at(now: u64) -> u64 {
    now + dmsg_types::DAY - 5 * dmsg_types::MINUTE
}

/// A random nonzero ID as lowercase hex.
pub fn random_hex() -> String {
    hex::encode(crate::crypto::random_id())
}

/// Parse a 64-character lowercase hex ID.
///
/// # Errors
/// Returns `Error::IntegrityFailed` for any other text or an all-zero ID.
pub fn hex_id(text: &str) -> Result<Hash> {
    ensure(
        text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        Error::IntegrityFailed,
    )?;
    let bytes: [u8; 32] = hex::decode(text)
        .map_err(|_| Error::IntegrityFailed)?
        .try_into()
        .map_err(|_| Error::IntegrityFailed)?;
    ensure(bytes.iter().any(|b| *b != 0), Error::IntegrityFailed)?;
    Ok(Hash::new(bytes))
}

impl Client {
    /// The chunk store an upload reads from.
    pub(crate) fn source(&self, source: Source) -> Result<&dyn BlobStore> {
        Ok(match source {
            Source::Store => &self.workspace.store,
            Source::Library => self.blobs()?,
        })
    }

    /// [`upload`] by a caller that holds the client throughout.
    pub(crate) async fn upload(
        &mut self,
        base: &str,
        plan: &UploadPlan,
        manifest: &[u8],
        source: Source,
        fresh: bool,
    ) -> Result<()> {
        upload_with_fresh(
            &self.hold(),
            base,
            plan,
            manifest,
            0,
            fresh,
            source,
            |_, _| Ok(()),
        )
        .await
        .map(|_| ())
    }
}

pub(crate) fn can_upload_inline(base: &str, plan: &UploadPlan) -> Result<bool> {
    let total = plan
        .chunks
        .iter()
        .try_fold(plan.manifest_size, |acc, c| acc.checked_add(c.size))
        .ok_or(Error::QuotaExceeded)?;
    Ok(base.starts_with("/v1/accounts/")
        && matches!(plan.kind.as_str(), "root" | "vault" | "file")
        && total <= INLINE_UPLOAD_MAX_BYTES)
}

/// Upload `plan` under `base` (`/v1/accounts/<id>` or `/v1/channels/<id>`):
/// its chunks come from `source` by digest, starting after the `sent`
/// already stored, then `manifest`, then finalize. Each chunk is read and
/// signed under the client and sent without it; `progress` records each
/// stored chunk under the client. An upload the relay already committed
/// under this plan returns at once, except an avatar awaiting public publication.
/// Returns the final public URL for avatars, and `None` for private uploads.
///
/// # Errors
/// A different plan under the same ID returns `Error::IdempotencyConflict`;
/// an ended upload or a new plan too near expiry returns `Error::ResultExpired`, and the
/// caller replans it under a new ID.
pub(crate) async fn upload<H: Hold>(
    h: &H,
    base: &str,
    plan: &UploadPlan,
    manifest: &[u8],
    sent: usize,
    source: Source,
    progress: impl FnMut(&mut Client, usize) -> Result<()> + Send,
) -> Result<Option<String>> {
    upload_with_fresh(h, base, plan, manifest, sent, false, source, progress).await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn upload_with_fresh<H: Hold>(
    h: &H,
    base: &str,
    plan: &UploadPlan,
    manifest: &[u8],
    mut sent: usize,
    fresh: bool,
    source: Source,
    mut progress: impl FnMut(&mut Client, usize) -> Result<()> + Send,
) -> Result<Option<String>> {
    if fresh && sent == 0 && can_upload_inline(base, plan)? {
        return upload_inline(h, base, plan, manifest, source).await;
    }
    let mut acknowledged: BTreeSet<usize> = (0..sent.min(plan.chunks.len())).collect();
    let initial = acknowledged.clone();
    let start = if fresh && sent == 0 {
        UploadStart::Fresh
    } else {
        UploadStart::Resume(&initial)
    };
    upload_parts_with_start(h, base, plan, manifest, start, source, |c, event| {
        match event {
            PartProgress::Reset => {
                acknowledged.clear();
                sent = 0;
                return progress(c, 0);
            }
            PartProgress::Stored(index) => {
                acknowledged.insert(index);
            }
            PartProgress::Committing => return Ok(()),
        }
        let through = (0..plan.chunks.len())
            .take_while(|i| acknowledged.contains(i))
            .count();
        if through != sent {
            sent = through;
            progress(c, through)?;
        }
        Ok(())
    })
    .await
}

pub(crate) enum PartProgress {
    Reset,
    Stored(usize),
    Committing,
}

pub(crate) enum UploadStart<'a> {
    /// Plan was just generated locally and has never been sent to the relay.
    Fresh,
    /// Existing plan that may already be staged or committed on the relay.
    Resume(&'a BTreeSet<usize>),
}

/// Resume independently acknowledged immutable blocks. Only a failed block is
/// retried; successful replies are journaled before another slot is admitted.
pub(crate) async fn upload_parts<H: Hold>(
    h: &H,
    base: &str,
    plan: &UploadPlan,
    manifest: &[u8],
    acknowledged: &BTreeSet<usize>,
    source: Source,
    progress: impl FnMut(&mut Client, PartProgress) -> Result<()> + Send,
) -> Result<Option<String>> {
    upload_parts_with_start(
        h,
        base,
        plan,
        manifest,
        UploadStart::Resume(acknowledged),
        source,
        progress,
    )
    .await
}

async fn upload_parts_with_start<H: Hold>(
    h: &H,
    base: &str,
    plan: &UploadPlan,
    manifest: &[u8],
    start: UploadStart<'_>,
    source: Source,
    mut progress: impl FnMut(&mut Client, PartProgress) -> Result<()> + Send,
) -> Result<Option<String>> {
    let path = format!("{base}/uploads/{}", plan.upload_id);
    let (previous, acknowledged) = match start {
        UploadStart::Fresh => (None, None),
        UploadStart::Resume(acknowledged) => {
            // A pooled connection can close while a large edition is prepared.
            // Recheck this read once with fresh request authentication, keeping the
            // same upload ID. Mutation replies are still reconciled by their caller.
            let status = match h.find(&path).await {
                Err(error @ Error::Unavailable(_))
                    if crate::transport::retry_after(&error).is_none() =>
                {
                    h.find(&path).await?
                }
                result => result?,
            };
            let previous: Option<UploadStatus> = status
                .map(serde_json::from_value)
                .transpose()
                .map_err(|_| Error::IntegrityFailed)?;
            (previous, Some(acknowledged))
        }
    };
    let now = crate::now_ms();
    let reserve = match &previous {
        Some(previous) => {
            ensure(previous.plan == *plan, Error::IdempotencyConflict)?;
            if previous.status == "committed" {
                if plan.kind == "avatar" && previous.public_url.is_none() {
                    return finalize(h, base, plan).await;
                }
                return Ok(previous.public_url.clone());
            }
            ensure(
                previous.status == "staging"
                    && previous.quota_state.as_deref() != Some("released")
                    && plan.expires_at > now
                    && previous.lease_expires_at.is_none_or(|t| t > now),
                Error::ResultExpired,
            )?;
            previous.quota_state.as_deref() == Some("pending")
        }
        None => {
            ensure(
                plan.expires_at > now + UPLOAD_MARGIN_MS,
                Error::ResultExpired,
            )?;
            true
        }
    };
    if reserve {
        h.post(
            &format!("{base}/uploads"),
            "dmsg/upload/reserve/v1",
            plan,
            &Hash::new(crate::crypto::random_id()),
        )
        .await?;
    }
    if previous.is_none() {
        h.with(|c| progress(c, PartProgress::Reset)).await?;
    }
    let width = if plan.kind == "envelopes" { 8 } else { 4 };
    let count = plan.chunks.len();
    let parts: Vec<usize> = (0..=count)
        .filter(|i| {
            previous.is_none() || *i == count || acknowledged.is_none_or(|done| !done.contains(i))
        })
        .collect();
    let relay = h.with(|c| Ok(c.relay())).await?;
    let direct_done = if relay.supports_upload_urls() {
        let batch = UploadBatch {
            path: &path,
            plan,
            manifest,
            source,
            parts: &parts,
            width,
        };
        upload_via_presigned(h, &relay, &batch, &mut progress).await?
    } else {
        false
    };
    if !direct_done {
        // Each part records its own progress. Recording it in a loop over the
        // results would wait for the client while other parts wait for it too,
        // unpolled; see [`Hold::with`].
        let progress = std::sync::Mutex::new(&mut progress);
        stream::iter(parts.into_iter().map(|index| {
            let (path, progress) = (&path, &progress);
            async move {
                let part = if index == count {
                    "manifest".into()
                } else {
                    index.to_string()
                };
                let path = format!("{path}/chunks/{part}");
                let mut result = Ok(serde_json::Value::Null);
                for attempt in 0..3 {
                    result = h
                        .send(|c| {
                            if index == count {
                                return c.signed_put(&path, manifest);
                            }
                            let chunk = &plan.chunks[index];
                            let bytes = c
                                .source(source)?
                                .chunk(&chunk.digest)?
                                .ok_or(Error::RecoveryIncomplete)?;
                            ensure(bytes.len() as u64 == chunk.size, Error::IntegrityFailed)?;
                            c.signed_put(&path, &bytes)
                        })
                        .await;
                    match &result {
                        Err(error @ (Error::Unavailable(_) | Error::ExecutionUnknown))
                            if attempt < 2 && crate::transport::retry_after(error).is_none() =>
                        {
                            futures_timer::Delay::new(std::time::Duration::from_millis(
                                500 << attempt,
                            ))
                            .await;
                        }
                        _ => break,
                    }
                }
                result?;
                if index < count {
                    h.with(|c| {
                        let mut progress = progress.lock().expect("upload progress");
                        (*progress)(c, PartProgress::Stored(index))
                    })
                    .await?;
                }
                Ok(())
            }
        }))
        .buffer_unordered(width)
        .try_collect::<()>()
        .await?;
        // A missing or unauthorized upload alone does not establish the relay's capabilities.
        relay.disable_upload_urls();
    }
    h.with(|c| progress(c, PartProgress::Committing)).await?;
    finalize(h, base, plan).await
}

/// Single-request inline upload for small fresh account objects (such as root bundles).
/// Falls back transparently to three-step upload when an older relay does not serve the route.
pub(crate) async fn upload_inline<H: Hold>(
    h: &H,
    base: &str,
    plan: &UploadPlan,
    manifest: &[u8],
    source: Source,
) -> Result<Option<String>> {
    ensure(
        plan.expires_at > crate::now_ms() + UPLOAD_MARGIN_MS,
        Error::ResultExpired,
    )?;
    let relay = h.with(|c| Ok(c.relay())).await?;
    if !relay.supports_inline_upload() {
        return upload_parts_with_start(
            h,
            base,
            plan,
            manifest,
            UploadStart::Fresh,
            source,
            |_, _| Ok(()),
        )
        .await;
    }
    let path = format!("{base}/uploads/inline");
    let request_id = Hash::new(crate::crypto::random_id());
    let prepare = |c: &mut Client| {
        let store = c.source(source)?;
        let mut chunks = Vec::with_capacity(plan.chunks.len());
        for chunk in &plan.chunks {
            let bytes = store
                .chunk(&chunk.digest)?
                .ok_or(Error::RecoveryIncomplete)?;
            ensure(bytes.len() as u64 == chunk.size, Error::IntegrityFailed)?;
            chunks.push(bytes);
        }
        c.signed_inline_upload(&path, plan, &chunks, manifest, &request_id)
    };
    let (prepared, attached_evidence) = match h.with(prepare).await {
        Ok(ready) => ready,
        Err(Error::PolicyStale) => {
            h.warm(crate::client::Warm::Relay).await?;
            h.with(prepare).await?
        }
        Err(error) => return Err(error),
    };
    let result = match relay.send(prepared).await {
        Err(Error::NotFound | Error::UnsupportedProtocol) => {
            relay.disable_inline_upload();
            return upload_parts_with_start(
                h,
                base,
                plan,
                manifest,
                UploadStart::Fresh,
                source,
                |_, _| Ok(()),
            )
            .await;
        }
        Err(Error::PolicyStale) => {
            h.warm(crate::client::Warm::RelayFresh).await?;
            let acknowledged = BTreeSet::new();
            return upload_parts_with_start(
                h,
                base,
                plan,
                manifest,
                UploadStart::Resume(&acknowledged),
                source,
                |_, _| Ok(()),
            )
            .await;
        }
        result => result,
    };
    let published = result.as_ref().ok().and(attached_evidence);
    let url = finalized_result(h, base, plan, result).await?;
    if let Some(certified_at) = published {
        h.with(|c| {
            if c.security
                .as_ref()
                .is_some_and(|s| s.certified_at == certified_at)
            {
                c.published = Some(certified_at);
            }
            Ok(())
        })
        .await?;
    }
    Ok(url)
}

// A committed avatar may still be waiting for its public object. Reuse the same
// plan and finalize without reserving, uploading or charging again.
pub(crate) async fn finalize<H: Hold>(
    h: &H,
    base: &str,
    plan: &UploadPlan,
) -> Result<Option<String>> {
    // Only large backups need a fresh full authorization window. Ordinary
    // content sync already reconciles its own mutations and keeps its hot path.
    if plan.chunks.len() > 128 {
        h.warm(crate::client::Warm::RelayFresh).await?;
    }
    let result = h
        .post(
            &format!("{base}/uploads/finalize"),
            "dmsg/upload/finalize/v1",
            &UploadRef {
                upload_id: &plan.upload_id,
            },
            &Hash::new(crate::crypto::random_id()),
        )
        .await;
    finalized_result(h, base, plan, result).await
}

/// Verify the committed object, reconciling a lost reply against the same upload plan.
async fn finalized_result<H: Hold>(
    h: &H,
    base: &str,
    plan: &UploadPlan,
    result: Result<serde_json::Value>,
) -> Result<Option<String>> {
    let result = match result {
        Ok(result) => result,
        Err(error @ (Error::ExecutionUnknown | Error::Unavailable(_)))
            if matches!(plan.kind.as_str(), "backup" | "root")
                && crate::transport::retry_after(&error).is_none() =>
        {
            if let Ok(Some(status)) = h.find(&format!("{base}/uploads/{}", plan.upload_id)).await {
                let status: UploadStatus =
                    serde_json::from_value(status).map_err(|_| Error::IntegrityFailed)?;
                ensure(status.plan == *plan, Error::IdempotencyConflict)?;
                if status.status == "committed" {
                    return Ok(status.public_url);
                }
            }
            return Err(error);
        }
        Err(error) => return Err(error),
    };
    ensure(
        result["upload_id"] == plan.upload_id.as_str()
            && result["digest"] == plan.manifest_digest.as_str()
            && result["object_id"] == plan.object_id.as_str()
            && result["version_id"] == plan.version_id.as_str(),
        Error::IntegrityFailed,
    )?;
    if plan.kind == "avatar" {
        Ok(Some(
            result["public_url"]
                .as_str()
                .ok_or(Error::IntegrityFailed)?
                .to_owned(),
        ))
    } else {
        Ok(None)
    }
}

/// Cancel a staging upload of the account that can no longer finish, so
/// its quota returns; an upload already ended stays as it is.
///
/// # Errors
/// Relay errors other than an absent or ended upload.
pub(crate) async fn cancel_upload<H: Hold>(h: &H, upload_id: &str) -> Result<()> {
    let base = h.with(|c| c.base()).await?;
    let found = h.find(&format!("{base}/uploads/{upload_id}")).await?;
    if found.is_some_and(|f| f["status"] == "staging") {
        h.post(
            &format!("{base}/uploads/cancel"),
            "dmsg/upload/cancel/v1",
            &UploadRef { upload_id },
            &Hash::new(crate::crypto::random_id()),
        )
        .await?;
    }
    Ok(())
}

/// Download chunks by `(path, digest)` into `into`, a few side by side,
/// each group signed with fresh evidence; every one is checked against its
/// digest, and `done` hears how many each group stored.
///
/// # Errors
/// A digest mismatch returns `Error::IntegrityFailed`.
pub(crate) async fn download_chunks<H: Hold>(
    h: &H,
    into: Source,
    parts: &[(String, String)],
    mut done: impl FnMut(usize) + Send,
) -> Result<()> {
    h.chunks(parts, |c, group, fetched| {
        for ((_, digest), bytes) in group.iter().zip(fetched) {
            c.source(into)?.put_chunk(digest, &bytes)?;
        }
        done(group.len());
        Ok(())
    })
    .await
}

/// Download ordinary file parts directly, checking each expected digest.
pub(crate) async fn download_file_chunks<H: Hold>(
    h: &H,
    into: Source,
    parts: &[(String, String)],
    mut done: impl FnMut(usize) + Send,
) -> Result<()> {
    crate::downloads::chunks(h, parts, |c, group, fetched| {
        for ((_, digest), bytes) in group.iter().zip(fetched) {
            c.source(into)?.put_chunk(digest, &bytes)?;
        }
        done(group.len());
        Ok(())
    })
    .await
}

/// Download one chunk or the manifest of the account's committed upload
/// and check its digest.
///
/// # Errors
/// A digest mismatch returns `Error::IntegrityFailed`.
pub(crate) async fn download<H: Hold>(
    h: &H,
    upload_id: &str,
    chunk: &str,
    digest: &str,
) -> Result<Vec<u8>> {
    let base = h.with(|c| c.base()).await?;
    h.chunk(
        &format!("{base}/objects/{upload_id}/chunks/{chunk}"),
        digest,
    )
    .await
}

#[cfg(test)]
#[path = "upload_tests.rs"]
mod tests;
