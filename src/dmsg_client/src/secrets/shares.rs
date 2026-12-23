//! Direct secret snapshots. Publication is attempted once; uncertain outcomes only query the original ID.
use super::*;
use crate::{
    files::{CHUNK, Source as BlobSource},
    hold::{Hold, Session, Unlocked},
    library::link::{self, LinkRecord, LinkSource},
    upload::UploadPlan,
};
use dmsg_types::{DAY, Hash, MINUTE};
use std::collections::BTreeSet;
use std::sync::Arc;
const PREFIX: &str = "secret-share:";

/// Explicit attachment selection, never "whatever is current when uploaded".
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AttachmentInput {
    /// Selected Files object identifier.
    pub file_id: String,
    /// Exact immutable Files version.
    pub version_id: String,
}

/// The exact fields, notes and file versions selected by the sender.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ShareInput {
    /// Selected source Vault item.
    pub item_id: String,
    /// Exact source Vault revision.
    pub revision: String,
    /// Explicit selected field IDs, without their values.
    pub field_ids: Vec<String>,
    /// Whether the owner explicitly selected notes.
    pub include_notes: bool,
    /// Explicit selected attachments; never an implicit all-files choice.
    pub attachments: Vec<AttachmentInput>,
    #[serde(default)]
    /// Requested lifetime, bounded to six minutes through seven days.
    pub expires_in_ms: Option<u64>,
    #[serde(default)]
    /// Maximum counted download sessions, not individual reads.
    pub max_download_sessions: Option<u64>,
}

/// A pinned attachment, with its display name frozen at preparation.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AttachmentPlan {
    /// Pinned content source, with no decryption key.
    pub source: process::Source,
    /// Untrusted display name; never an output path.
    pub name: String,
    /// Declared media type.
    pub mime: String,
    /// Exact byte length.
    pub size: u64,
    /// Complete plaintext attachment digest.
    pub sha256: String,
}

/// Fixed nearby delivery target bound to the verified handshake transcript.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NearbyTarget {
    /// Hex SHA-256 of the nearby handshake transcript.
    pub transcript: String,
    /// 6-digit visual confirmation code shown on both devices.
    pub sas: String,
    /// Display alias of the nearby peer (untrusted label for review).
    pub peer_label: String,
}

/// The complete, value-free approval plan.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Plan {
    /// Explicit owner selection.
    pub input: ShareInput,
    /// Fixed channel destination; absent for a public share link or nearby share.
    pub channel: Option<crate::channel::snapshot::Target>,
    /// Fixed nearby session destination; absent for a public share link or channel share.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nearby: Option<NearbyTarget>,
    /// Owning account.
    pub account_id: String,
    /// Owning device; grants never synchronize.
    pub device_id: String,
    /// Untrusted source title shown for review.
    pub title: String,
    /// Source Vault template type.
    pub item_type: String,
    /// Explicit field selection or value-free field metadata.
    pub fields: Vec<Value>,
    /// Explicit selected attachments; never an implicit all-files choice.
    pub attachments: Vec<AttachmentPlan>,
    /// Random snapshot identity independent of the source item.
    pub snapshot_id: String,
    /// Original share publication identity, retained across interruptions.
    pub share_id: String,
    /// Original immutable upload identity, retained across interruptions.
    pub upload_id: String,
    /// Independent snapshot file version.
    pub file_version: String,
    /// Creation time in Unix milliseconds.
    pub created_at: u64,
    /// Absolute expiry in Unix milliseconds.
    pub expires_at: u64,
    /// Absolute deadline to upload and publish this original plan.
    pub publish_before: u64,
    /// Maximum counted download sessions, not individual reads.
    pub max_download_sessions: u64,
    /// Whether the independently generated package key is password-wrapped.
    pub password: bool,
    /// Exact package plaintext length.
    pub plain_bytes: u64,
    /// Conservative ciphertext/upload estimate, not a billing quote.
    pub estimated_ciphertext_bytes: u64,
}
impl Plan {
    fn view(&self) -> Value {
        let mut view = json!(self);
        if self.channel.is_some() {
            view["expires_at"] = Value::Null;
            view["max_download_sessions"] = Value::Null;
            view["delivery"] = json!("channel_attachment");
            view["recipient_scope"] = json!(
                "members with access to this epoch, including later joins and history grants"
            );
            view["warning"] = json!(
                "Recipients can retain plaintext. Channel copies have no link expiry, session limit or recall."
            );
        } else if self.nearby.is_some() {
            view["expires_at"] = Value::Null;
            view["max_download_sessions"] = Value::Null;
            view["delivery"] = json!("nearby_share");
            view["recipient_scope"] =
                json!("verified nearby device matching this session confirmation code");
            view["warning"] = json!(
                "Recipient receives an independent copy. Nearby delivery has no link expiry or recall."
            );
        }
        view
    }

    fn digest(&self) -> String {
        hex::encode(Sha256::digest(canonical(&(
            "dmsg/secret-share-plan/1",
            self,
        ))))
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Job {
    id: String,
    plan: Plan,
    key: String,
    key_wrap: Option<String>,
    phase: String,
    request: Option<String>,
    boot: String,
    session: u64,
    upload: Option<UploadPlan>,
    manifest: Option<String>,
    channel_reference: Option<crate::channel::FileRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    nearby_manifest: Option<crate::files::FileManifest>,
    receipt: Option<Value>,
    publish_attempted: bool,
    uploaded_chunks: usize,
    cancel_requested: bool,
    error: Option<String>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.key.zeroize();
        if let Some(reference) = &mut self.channel_reference {
            reference.key.zeroize();
        }
        if let Some(manifest) = &mut self.nearby_manifest {
            manifest.key.zeroize();
        }
    }
}

/// Opaque preparation passed to a blocking password worker, never serialized to clients.
pub struct Preparation {
    job: Job,
}
impl Preparation {
    /// Exact plaintext size of the package this preparation builds.
    pub(crate) fn plain_bytes(&self) -> u64 {
        self.job.plan.plain_bytes
    }

    /// Reject a host-specific payload budget before persisting a preparation.
    pub fn limit_size(self, max_plain_bytes: u64) -> Result<Self> {
        ensure_valid(
            max_plain_bytes > 0 && max_plain_bytes <= crate::files::MAX_FILE,
            "package limit",
        )?;
        ensure(
            self.job.plan.plain_bytes <= max_plain_bytes,
            Error::QuotaExceeded,
        )?;
        Ok(self)
    }
    /// Password derivation runs outside the client lock; the password is not retained.
    pub fn wrap_password(mut self, password: Option<&str>) -> Result<Self> {
        if let Some(password) = password {
            ensure(self.job.plan.channel.is_none(), Error::Forbidden)?;
            link::check_password(password)?;
            let key = Zeroizing::new(crate::codec::unb64(&self.job.key)?);
            let key: &[u8; 32] = key
                .as_slice()
                .try_into()
                .map_err(|_| Error::IntegrityFailed)?;
            self.job.key_wrap = Some(link::wrap_key(key, password, &self.job.plan.share_id)?);
            self.job.plan.password = true;
        }
        Ok(self)
    }
}

/// Snapshot work run without holding the client during network IO.
struct ShareRun {
    id: Arc<str>,
}

impl Client {
    /// The caller owns the strong reference until it finishes or its future is dropped.
    pub(super) fn track_snapshot_work(&mut self, id: &str) -> Arc<str> {
        self.active_snapshots.retain(|work| work.strong_count() > 0);
        let id = Arc::<str>::from(id);
        self.active_snapshots.push(Arc::downgrade(&id));
        id
    }

    fn snapshot_running(&self, id: &str) -> bool {
        self.active_snapshots
            .iter()
            .any(|work| work.upgrade().as_deref() == Some(id))
    }

    fn share_phase<'a>(&self, job: &'a Job) -> &'a str {
        match job.phase.as_str() {
            "encrypting" | "uploading" if !self.snapshot_running(&job.id) => "interrupted",
            "publishing" if !self.snapshot_running(&job.id) => "unknown",
            phase => phase,
        }
    }

    fn share_job(&self, id: &str) -> Result<Job> {
        ensure_valid(hex_id(id, 64), "share job")?;
        self.workspace
            .private(self.keys()?, &format!("{PREFIX}{id}"))?
            .ok_or(Error::NotFound)
    }

    fn save_share_job(&self, job: &Job) -> Result<()> {
        self.workspace
            .put_private(self.keys()?, &format!("{PREFIX}{}", job.id), job)
    }

    fn snapshot(&self, plan: &Plan) -> Result<package::Manifest> {
        let mut entry = self.vault_show(&plan.input.item_id)?;
        let result = (|| {
            ensure(
                !entry.deleted && !entry.item.reserved() && entry.revision == plan.input.revision,
                failure("SECRET_VERSION_STALE"),
            )?;
            ensure(
                !self
                    .workspace
                    .store
                    .conflicts(crate::content::VAULT)?
                    .iter()
                    .any(|c| c.item == entry.id),
                Error::VersionConflict,
            )?;
            let fields = plan
                .input
                .field_ids
                .iter()
                .enumerate()
                .map(|(i, id)| {
                    let mut field = entry
                        .item
                        .fields
                        .iter()
                        .find(|f| &f.id == id)
                        .cloned()
                        .ok_or(Error::NotFound)?;
                    let role = crate::vault::template(&entry.item.kind)
                        .iter()
                        .find(|(id, kind)| field.id == *id && field.kind == *kind)
                        .map(|(id, _)| *id);
                    field.id = role.map_or_else(|| format!("f{i}"), |role| format!("f{i}_{role}"));
                    Ok(field)
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(package::Manifest {
                format: package::FORMAT.into(),
                snapshot_id: plan.snapshot_id.clone(),
                created_at: plan.created_at,
                item: package::Snapshot {
                    kind: entry.item.kind.clone(),
                    title: entry.item.title.clone(),
                    fields,
                    notes: plan.input.include_notes.then(|| entry.item.notes.clone()),
                },
                attachments: plan
                    .attachments
                    .iter()
                    .map(|a| package::Attachment {
                        name: a.name.clone(),
                        mime: a.mime.clone(),
                        size: a.size,
                        sha256: a.sha256.clone(),
                    })
                    .collect(),
            })
        })();
        for f in &mut entry.item.fields {
            f.value.zeroize();
        }
        entry.item.notes.zeroize();
        result
    }

    /// Validate a local snapshot and allocate stable identities; no network or ciphertext upload.
    pub fn secret_share_prepare(&mut self, mut input: ShareInput) -> Result<Preparation> {
        self.keys()?;
        let now = now_ms();
        ensure_valid(
            hex_id(&input.item_id, 64)
                && hex_id(&input.revision, 64)
                && input.field_ids.len() <= 64
                && input.attachments.len() <= 20,
            "snapshot selection",
        )?;
        ensure_valid(
            input.field_ids.iter().collect::<BTreeSet<_>>().len() == input.field_ids.len(),
            "duplicate field",
        )?;
        let expires = input.expires_in_ms.unwrap_or(DAY);
        let count = input.max_download_sessions.unwrap_or(1);
        ensure_valid(
            (6 * MINUTE..=7 * DAY).contains(&expires) && (1..=100).contains(&count),
            "share lifetime or sessions",
        )?;
        ensure(
            self.workspace.store.sealed_keys(PREFIX)?.len() < 256,
            Error::QuotaExceeded,
        )?;
        let mut entry = self.vault_show(&input.item_id)?;
        let title = entry.item.title.clone();
        let item_type = entry.item.kind.clone();
        let files = entry.item.files.clone();
        // Older senders can select unused template slots. Keep unknown IDs for validation.
        input.field_ids.retain(|id| {
            !entry
                .item
                .fields
                .iter()
                .any(|f| &f.id == id && f.value.is_empty())
        });
        input.include_notes &= !entry.item.notes.is_empty();
        let metadata = input
            .field_ids
            .iter()
            .map(|id| {
                let f = entry
                    .item
                    .fields
                    .iter()
                    .find(|f| &f.id == id)
                    .ok_or(Error::NotFound)?;
                Ok(json!({"id":f.id,"type":f.kind,"label":f.label,"section":f.section}))
            })
            .collect::<Result<Vec<_>>>();
        for f in &mut entry.item.fields {
            f.value.zeroize();
        }
        entry.item.notes.zeroize();
        let metadata = metadata?;
        ensure_valid(
            !metadata.is_empty() || input.include_notes || !input.attachments.is_empty(),
            "snapshot selection is empty",
        )?;
        let mut selected = BTreeSet::new();
        let mut attachments = Vec::new();
        for a in &input.attachments {
            ensure(
                files.contains(&a.file_id) && selected.insert((&a.file_id, &a.version_id)),
                Error::Forbidden,
            )?;
            let (source, size) = self.secret_source(
                &format!("dmsg-file://{}/{}", a.file_id, a.version_id),
                crate::files::MAX_FILE,
            )?;
            let (_, _, mut file) = self.library_manifest(&a.file_id, Some(&a.version_id))?;
            file.key.zeroize();
            attachments.push(AttachmentPlan {
                source,
                name: file.name,
                mime: file.mime,
                size,
                sha256: file.sha256,
            });
        }
        let mut plan = Plan {
            input,
            channel: None,
            nearby: None,
            account_id: self.content_id()?.to_string(),
            device_id: self.secret_device(),
            title,
            item_type,
            fields: metadata,
            attachments,
            snapshot_id: hex::encode(random_id()),
            share_id: hex::encode(random_id()),
            upload_id: hex::encode(random_id()),
            file_version: hex::encode(random_id()),
            created_at: now,
            expires_at: now + expires,
            publish_before: (now + DAY).min(now + expires - 1),
            max_download_sessions: count,
            password: false,
            plain_bytes: 0,
            estimated_ciphertext_bytes: 0,
        };
        let header = self.snapshot(&plan)?.header()?;
        plan.plain_bytes = plan
            .attachments
            .iter()
            .try_fold(header.len() as u64, |n, a| {
                n.checked_add(a.size).ok_or(Error::QuotaExceeded)
            })?;
        ensure(
            plan.plain_bytes <= crate::files::MAX_FILE,
            Error::QuotaExceeded,
        )?;
        plan.estimated_ciphertext_bytes =
            plan.plain_bytes + plan.plain_bytes.div_ceil(CHUNK as u64) * 16 + 65536;
        Ok(Preparation {
            job: Job {
                id: hex::encode(random_id()),
                plan,
                key: crate::codec::b64(&crate::crypto::random_key()),
                key_wrap: None,
                phase: "prepared".into(),
                request: None,
                boot: self.secret_boot.clone(),
                session: self.session_generation,
                upload: None,
                manifest: None,
                channel_reference: None,
                nearby_manifest: None,
                receipt: None,
                publish_attempted: false,
                uploaded_chunks: 0,
                cancel_requested: false,
                error: None,
            },
        })
    }

    pub(crate) fn secret_channel_preparation(
        &mut self,
        input: ShareInput,
        target: crate::channel::snapshot::Target,
    ) -> Result<Preparation> {
        ensure(
            input.expires_in_ms.is_none() && input.max_download_sessions.is_none(),
            Error::InvalidInput("channel delivery has no link lifetime or session limit".into()),
        )?;
        self.snapshot_channel_check(&target)?;
        let mut prepared = self.secret_share_prepare(input)?;
        prepared.job.plan.channel = Some(target);
        Ok(prepared)
    }

    /// Prepare a `dmsg-secret-package/1` snapshot bound to a verified nearby
    /// handshake transcript and 6-digit SAS, without touching the cloud relay.
    pub fn secret_nearby_preparation(
        &mut self,
        input: ShareInput,
        target: NearbyTarget,
    ) -> Result<Preparation> {
        ensure(
            input.expires_in_ms.is_none() && input.max_download_sessions.is_none(),
            Error::InvalidInput("nearby delivery has no link lifetime or session limit".into()),
        )?;
        ensure_valid(
            hex_id(&target.transcript, 64)
                && target.sas.len() == 6
                && target.sas.bytes().all(|b| b.is_ascii_digit()),
            "nearby target",
        )?;
        let mut prepared = self.secret_share_prepare(input)?;
        prepared.job.plan.nearby = Some(target);
        let now = now_ms();
        prepared.job.plan.publish_before = now + 2 * crate::approval::HIGH_RISK_TTL_MS;
        prepared.job.plan.expires_at = prepared.job.plan.publish_before + MINUTE;
        Ok(prepared)
    }

    /// Claim an approved nearby secret package for one-time streaming on the
    /// exact handshake `transcript` and unlock session that approved it.
    pub(crate) fn secret_nearby_claim(
        &mut self,
        id: &str,
        expected_transcript: &str,
    ) -> Result<crate::files::FileManifest> {
        self.keys()?;
        let mut job = self.share_job(id)?;
        let Some(target) = &job.plan.nearby else {
            return Err(Error::Forbidden);
        };
        ensure(
            target.transcript == expected_transcript
                && job.phase == "ready_for_nearby"
                && !job.publish_attempted
                && !job.cancel_requested
                && job.boot == self.secret_boot
                && job.session == self.session_generation
                && now_ms() < job.plan.publish_before,
            Error::Forbidden,
        )?;
        let manifest = job
            .nearby_manifest
            .clone()
            .ok_or(Error::RecoveryIncomplete)?;
        job.publish_attempted = true;
        job.phase = "delivering".into();
        self.save_share_job(&job)?;
        Ok(manifest)
    }

    /// Settle a claimed nearby secret share after streaming succeeds or fails,
    /// releasing its temporary staged chunks immediately.
    pub(crate) fn secret_nearby_finish(
        &mut self,
        id: &str,
        delivered: bool,
        digest: Option<String>,
        error: Option<String>,
    ) -> Result<()> {
        let mut job = self.share_job(id)?;
        ensure(job.plan.nearby.is_some(), Error::Forbidden)?;
        job.phase = if delivered { "delivered" } else { "failed" }.into();
        job.error = error;
        if let Some(digest) = digest {
            job.receipt = Some(json!({"delivery": "nearby_share", "digest": digest}));
        }
        job.nearby_manifest = None;
        self.save_share_job(&job)?;
        self.release_chunks(&job.plan.share_id)?;
        Ok(())
    }

    /// Release a stopped nearby send and its temporary staged chunks.
    pub(crate) fn secret_nearby_stop(&mut self, id: &str, error: String) -> Result<()> {
        let mut job = self.share_job(id)?;
        ensure(job.plan.nearby.is_some(), Error::Forbidden)?;
        if matches!(job.phase.as_str(), "delivered" | "failed" | "cancelled") {
            return Ok(());
        }
        if job.publish_attempted {
            return self.secret_nearby_finish(id, false, None, Some(error));
        }
        if let Some(request) = &job.request
            && self.approval_record(request)?.state.terminal()
        {
            return self.secret_nearby_finish(id, false, None, Some(error));
        }
        job.nearby_manifest = None;
        self.save_share_job(&job)?;
        self.secret_share_cancel(id).map(|_| ())
    }

    /// Device-local source associations for dependency inspection, without any package keys.
    pub(crate) fn secret_snapshot_dependencies(
        &self,
        reference: &SecretRef,
        now: u64,
    ) -> Result<Vec<references::Dependency>> {
        let links = self.link_records()?;
        let mut entries = Vec::new();
        for key in self.workspace.store.sealed_keys(PREFIX)? {
            if let Some(job) = self.workspace.private::<Job>(self.keys()?, &key)?
                && job.plan.input.item_id == reference.item_id
                && job.plan.input.field_ids.contains(&reference.field_id)
            {
                let state = if job.plan.channel.is_none() && job.plan.nearby.is_none() {
                    links
                        .iter()
                        .find(|r| r.share_id == job.plan.share_id)
                        .map(|r| self.link_view(r, now).state.to_owned())
                        .unwrap_or_else(|| self.share_phase(&job).into())
                } else {
                    self.share_phase(&job).into()
                };
                entries.push(references::Dependency {
                    kind: if job.plan.channel.is_some() {
                        "snapshot_channel"
                    } else if job.plan.nearby.is_some() {
                        "snapshot_nearby"
                    } else {
                        "snapshot_link"
                    }
                    .into(),
                    id: job.id.clone(),
                    label: job
                        .plan
                        .channel
                        .as_ref()
                        .map(|t| t.name.clone())
                        .or_else(|| job.plan.nearby.as_ref().map(|n| n.peer_label.clone()))
                        .unwrap_or_else(|| job.plan.title.clone()),
                    revision: job.plan.input.revision.clone(),
                    state,
                    action: if job.plan.channel.is_some() || job.plan.nearby.is_some() {
                        "recipients_may_retain_snapshot_rotate_upstream"
                    } else {
                        "review_old_snapshot_and_revoke_link"
                    }
                    .into(),
                });
            }
        }
        Ok(entries)
    }

    /// Seal the prepared key/wrap and metadata after the worker returns to the same session.
    pub fn secret_share_save_preparation(&mut self, prepared: Preparation) -> Result<Value> {
        self.share_check(&prepared.job, true, now_ms())?;
        self.save_share_job(&prepared.job)?;
        self.share_job_view(&prepared.job, false)
    }

    fn share_check(&self, job: &Job, session: bool, now: u64) -> Result<()> {
        self.keys()?;
        ensure(
            job.plan.account_id == self.content_id()?.to_string()
                && job.plan.device_id == self.secret_device(),
            Error::Forbidden,
        )?;
        if let Some(current) = self
            .workspace
            .private::<Job>(self.keys()?, &format!("{PREFIX}{}", job.id))?
        {
            ensure(
                !current.cancel_requested && current.plan.digest() == job.plan.digest(),
                Error::Expired,
            )?;
            if session && matches!(job.phase.as_str(), "encrypting" | "uploading") {
                ensure(
                    matches!(current.phase.as_str(), "encrypting" | "uploading"),
                    Error::Expired,
                )?;
            }
        }
        if session {
            ensure(
                job.boot == self.secret_boot && job.session == self.session_generation,
                failure("SECRET_SESSION_ENDED"),
            )?;
        }
        ensure(
            !job.cancel_requested && now < job.plan.publish_before && now < job.plan.expires_at,
            Error::Expired,
        )?;
        if let Some(target) = &job.plan.channel {
            self.snapshot_channel_check(target)?;
        }
        let _ = self.snapshot(&job.plan)?;
        for attachment in &job.plan.attachments {
            self.secret_source_check(&attachment.source)?;
        }
        Ok(())
    }

    /// Recheck a running step against the live session, source revision and cancellation state.
    fn share_step(&mut self, job: &Job, now: u64) -> Result<()> {
        self.share_check(job, true, now)
    }

    fn share_job_view(&self, job: &Job, include_link: bool) -> Result<Value> {
        let mut value = json!({"id":job.id,"state":self.share_phase(job),"plan":job.plan.view(),"request_id":job.request,"error":job.error,"cancel_requested":job.cancel_requested,"device_local":true,"receipt":job.receipt});
        let total = job.upload.as_ref().map_or(0, |p| p.chunks.len());
        value["uploaded_chunks"] =
            json!(if matches!(job.phase.as_str(), "published" | "revoked") {
                total
            } else {
                job.uploaded_chunks
            });
        value["total_chunks"] = json!(total);
        if include_link
            && job.plan.channel.is_none()
            && job.plan.nearby.is_none()
            && job.phase == "published"
            && !job.cancel_requested
        {
            let record = self
                .link_records()?
                .into_iter()
                .find(|r| r.share_id == job.plan.share_id)
                .ok_or(Error::RecoveryIncomplete)?;
            let link = self.link_view(&record, now_ms());
            if link.state == "active" {
                value["link"] = json!(link);
            }
        }
        Ok(value)
    }

    /// Inspect metadata; a link is returned only after confirmed publication and explicit request.
    pub fn secret_share_get(&self, id: &str, include_link: bool) -> Result<Value> {
        self.share_job_view(&self.share_job(id)?, include_link)
    }

    /// Device-local snapshot jobs, without link keys.
    pub fn secret_shares(&self) -> Result<Value> {
        let mut jobs = Vec::new();
        for key in self.workspace.store.sealed_keys(PREFIX)? {
            if let Some(job) = self.workspace.private::<Job>(self.keys()?, &key)? {
                let mut view = self.share_job_view(&job, false)?;
                view["plan"] = json!({"title":job.plan.title,"item_id":job.plan.input.item_id,"share_id":job.plan.share_id,"expires_at":if job.plan.channel.is_none() && job.plan.nearby.is_none(){Some(job.plan.expires_at)}else{None},"plain_bytes":job.plan.plain_bytes,"channel":job.plan.channel,"nearby":job.plan.nearby});
                jobs.push(view);
            }
        }
        Ok(json!({"shares":jobs,"device_local":true}))
    }

    /// Validate a prepared or unpublished interrupted job and start direct publication.
    fn secret_share_start(&mut self, id: &str, nearby: bool) -> Result<ShareRun> {
        let mut job = self.share_job(id)?;
        ensure(job.plan.nearby.is_some() == nearby, Error::Forbidden)?;
        ensure(!self.snapshot_running(id), Error::Pending)?;
        ensure(
            !job.publish_attempted
                && !matches!(
                    job.phase.as_str(),
                    "published"
                        | "publishing"
                        | "unknown"
                        | "ready_for_nearby"
                        | "delivering"
                        | "delivered"
                ),
            Error::ExecutionUnknown,
        )?;
        // A standalone workspace shares a snapshot only face to face.
        ensure(
            !self.is_local() || job.plan.nearby.is_some(),
            crate::local::only(),
        )?;
        let now = now_ms();
        self.share_check(&job, false, now)?;
        let old_request = job.request.take();
        job.boot = self.secret_boot.clone();
        job.session = self.session_generation;
        job.error = None;
        job.phase = if job.upload.is_some() {
            "uploading"
        } else {
            "encrypting"
        }
        .into();
        self.workspace.store.atomic(|_| {
            if let Some(old_request) = &old_request
                && let Ok(mut r) = self.approval_record(old_request)
                && !r.state.terminal()
            {
                r.state = State::Cancelled;
                r.updated_at = now;
                self.write_approval(&r)?;
            }
            self.save_share_job(&job)
        })?;
        Ok(ShareRun {
            id: self.track_snapshot_work(id),
        })
    }

    pub(crate) fn secret_share_detail(&self, id: &str, digest: &str) -> Result<Value> {
        let job = self.share_job(id)?;
        ensure(job.plan.digest() == digest, Error::IntegrityFailed)?;
        Ok(job.plan.view())
    }

    fn share_settle(
        &mut self,
        id: &str,
        phase: &str,
        error: Option<String>,
        state: State,
    ) -> Result<Value> {
        let mut job = self.share_job(id)?;
        let (phase, state) = if job.cancel_requested && !job.publish_attempted {
            ("cancelled", State::Cancelled)
        } else {
            (phase, state)
        };
        let (phase, state) = if job.phase == "revoked" {
            ("revoked", State::Done)
        } else if job.cancel_requested && job.publish_attempted && phase != "revoked" {
            ("revoke_pending", State::Lost)
        } else {
            (phase, state)
        };
        job.phase = phase.into();
        job.error = error.clone();
        if let Some(request) = &job.request {
            let mut r = self.approval_record(request)?;
            r.state = state;
            r.error = error;
            r.updated_at = now_ms();
            r.delivery_report = Some(json!({"share_id":job.plan.share_id,"state":phase}));
            self.workspace.store.atomic(|_| {
                self.save_share_job(&job)?;
                self.write_approval(&r)
            })?;
            self.running.remove(request);
        } else {
            self.save_share_job(&job)?;
        }
        self.share_job_view(&job, false)
    }

    /// Stop unpublished work. After publication is attempted, cancellation remains pending until revoke is confirmed.
    pub fn secret_share_cancel(&mut self, id: &str) -> Result<Value> {
        let mut job = self.share_job(id)?;
        ensure(
            (job.plan.channel.is_none() && job.plan.nearby.is_none()) || !job.publish_attempted,
            Error::Forbidden,
        )?;
        job.cancel_requested = true;
        self.save_share_job(&job)?;
        if !job.publish_attempted {
            self.release_chunks(&job.plan.share_id)?;
            return self.share_settle(id, "cancelled", None, State::Cancelled);
        }
        self.share_job_view(&job, false)
    }

    /// Mark interruption for explicit continuation; never let generic approval reconciliation publish.
    pub(crate) fn secret_share_interrupted(&mut self, r: &mut Request) -> Result<()> {
        let Action::SecretShare { id, .. } = &r.action else {
            return Err(Error::Forbidden);
        };
        let job = self.share_job(id)?;
        if job.request.as_deref() != Some(&r.id) {
            return self.secret_reconcile(r);
        }
        let phase = if job.publish_attempted {
            "unknown"
        } else {
            "needs_approval"
        };
        let state = if job.publish_attempted {
            State::Lost
        } else {
            State::Failed
        };
        self.share_settle(
            id,
            phase,
            Some(
                if job.publish_attempted {
                    "EXECUTION_UNKNOWN"
                } else {
                    "SECRET_SESSION_ENDED"
                }
                .into(),
            ),
            state,
        )?;
        Ok(())
    }
}

fn share_record(job: &Job) -> LinkRecord {
    LinkRecord {
        source: LinkSource::VaultSnapshot {
            item_id: job.plan.input.item_id.clone(),
            item_revision: job.plan.input.revision.clone(),
            snapshot_id: job.plan.snapshot_id.clone(),
        },
        name: job.plan.title.clone(),
        size: job.plan.plain_bytes,
        share_id: job.plan.share_id.clone(),
        upload_id: job.plan.upload_id.clone(),
        key: job.key.clone(),
        expires_at: job.plan.expires_at,
        max_downloads: job.plan.max_download_sessions,
        password: job.plan.password,
        show_profile: false,
        created_at: job.plan.created_at,
        last_checked_at: None,
        revoked_at: None,
        downloads: 0,
    }
}

async fn append<H: Hold>(
    h: &H,
    job: &Job,
    staged: &mut staging::StagedFile,
    pending: &mut Zeroizing<Vec<u8>>,
    bytes: &[u8],
) -> Result<()> {
    pending.extend_from_slice(bytes);
    while pending.len() >= CHUNK {
        h.with(|c| {
            c.share_step(job, now_ms())?;
            c.secret_stage_part(staged, &pending[..CHUNK])
        })
        .await?;
        let remainder = Zeroizing::new(pending[CHUNK..].to_vec());
        pending.zeroize();
        pending.extend_from_slice(&remainder);
    }
    Ok(())
}

/// Encrypt and publish a prepared snapshot directly without approval-center gating.
/// Publication is attempted at most once; uncertain outcomes settle as `unknown` for reconciliation.
pub async fn publish<H: Hold>(h: &H, id: &str) -> Result<Value> {
    let bound = Session::new(h).await?;
    let run = bound.with(|c| c.secret_share_start(id, false)).await?;
    run.run(&bound).await
}

/// Stage a snapshot for the nearby sender that owns its verified handshake.
pub(crate) async fn stage_nearby<H: Hold>(h: &H, id: &str) -> Result<Value> {
    let bound = Session::new(h).await?;
    let run = bound.with(|c| c.secret_share_start(id, true)).await?;
    run.run(&bound).await
}

impl ShareRun {
    /// Encrypt a snapshot in bounded chunks, upload immutable ciphertext, then publish at most once.
    async fn run<H: Hold>(self, bound: &H) -> Result<Value> {
        let outcome = self.execute(bound).await;
        match outcome {
            Ok(()) => {
                let (cancel, is_nearby) = bound
                    .with(|c| {
                        let job = c.share_job(&self.id)?;
                        Ok((job.cancel_requested, job.plan.nearby.is_some()))
                    })
                    .await?;
                if is_nearby {
                    if cancel {
                        bound
                            .with(|c| {
                                let job = c.share_job(&self.id)?;
                                c.release_chunks(&job.plan.share_id)?;
                                c.share_settle(&self.id, "cancelled", None, State::Cancelled)
                            })
                            .await
                    } else {
                        bound
                            .with(|c| {
                                c.share_settle(&self.id, "ready_for_nearby", None, State::Done)
                            })
                            .await
                    }
                } else if cancel {
                    revoke(bound, &self.id).await
                } else {
                    bound
                        .with(|c| c.share_settle(&self.id, "published", None, State::Done))
                        .await
                }
            }
            Err(error) => {
                let (publish_attempted, cancel_requested, view) = bound
                    .with(|c| {
                        let job = c.share_job(&self.id)?;
                        if job.publish_attempted {
                            let view = c.share_settle(
                                &self.id,
                                "unknown",
                                Some("EXECUTION_UNKNOWN".into()),
                                State::Lost,
                            )?;
                            Ok((true, job.cancel_requested, view))
                        } else {
                            let view = c.share_settle(
                                &self.id,
                                "failed",
                                Some(crate::error_code(&error)),
                                State::Failed,
                            )?;
                            Ok((false, job.cancel_requested, view))
                        }
                    })
                    .await?;
                if publish_attempted || cancel_requested {
                    Ok(view)
                } else {
                    Err(error)
                }
            }
        }
    }

    async fn execute<H: Hold>(&self, h: &H) -> Result<()> {
        let mut job = h
            .with(|c| {
                let job = c.share_job(&self.id)?;
                c.share_step(&job, now_ms())?;
                ensure(!job.publish_attempted, Error::Forbidden)?;
                Ok(job)
            })
            .await?;
        if job.upload.is_none() {
            let (header, mut staged) = h
                .with(|c| {
                    c.share_step(&job, now_ms())?;
                    let header = c.snapshot(&job.plan)?.header()?;
                    let mut staged = c.secret_stage_start(
                        "secret.dmsg-package",
                        package::MIME,
                        job.plan.plain_bytes,
                    )?;
                    staged.manifest.id = job.plan.share_id.clone();
                    staged.manifest.version = job.plan.file_version.clone();
                    staged.manifest.key.zeroize();
                    staged.manifest.key = job.key.clone();
                    Ok((header, staged))
                })
                .await?;
            let mut pending = Zeroizing::new(Vec::with_capacity(2 * CHUNK));
            append(h, &job, &mut staged, &mut pending, &header).await?;
            for attachment in &job.plan.attachments {
                let process::Source::Library {
                    file_id,
                    version_id,
                    ..
                } = &attachment.source
                else {
                    return Err(Error::Forbidden);
                };
                let mut digest = Sha256::new();
                for index in 0..crate::files::chunk_count(attachment.size) {
                    let bytes = h
                        .with(|c| {
                            c.share_step(&job, now_ms())?;
                            let (_, _, mut source) =
                                c.library_manifest(file_id, Some(version_id))?;
                            let bytes = crate::files::read_chunk(c.blobs()?, &source, index);
                            source.key.zeroize();
                            bytes
                        })
                        .await?;
                    digest.update(&*bytes);
                    append(h, &job, &mut staged, &mut pending, &bytes).await?;
                }
                ensure(
                    hex::encode(digest.finalize()) == attachment.sha256,
                    Error::IntegrityFailed,
                )?;
            }
            h.with(|c| {
                c.share_step(&job, now_ms())?;
                if !pending.is_empty() {
                    c.secret_stage_part(&mut staged, &pending)?;
                }
                c.secret_stage_finish(&mut staged, None)
            })
            .await?;
            if job.plan.nearby.is_some() {
                return h
                    .with(|c| {
                        c.share_step(&job, now_ms())?;
                        let digests: Vec<String> = staged
                            .manifest
                            .chunks
                            .iter()
                            .map(|chunk| chunk.digest.clone())
                            .collect();
                        job.nearby_manifest = Some(staged.manifest.clone());
                        job.phase = "ready_for_nearby".into();
                        c.workspace.store.atomic(|_| {
                            c.save_share_job(&job)?;
                            c.hold_chunks([(
                                job.plan.share_id.clone(),
                                job.plan.publish_before,
                                digests,
                            )])
                        })
                    })
                    .await;
            }
            h.with(|c|{
                c.share_step(&job, now_ms())?;
                let edition=staged.manifest.clone();
                let (mut plan, bytes) = if let Some(target) = &job.plan.channel {
                    let (reference, plan, bytes) = c.snapshot_channel_upload(target, &edition, &job.plan.upload_id)?;
                    job.channel_reference = Some(reference);
                    (plan, bytes)
                } else {
                    let prepared=c.share_edition_upload(edition.public(),edition,job.key_wrap.clone(),Some(job.plan.upload_id.clone()))?;
                    (prepared.plan, prepared.manifest_bytes)
                };
                plan.expires_at=job.plan.publish_before;
                let intent = if job.plan.channel.is_some() {json!({"kind":"secret_channel","job_id":job.id})} else {json!({"kind":"secret_link","record":share_record(&job),"key_wrap":job.key_wrap})};
                plan.management=Some(c.seal_management(&plan,&json!({"name":job.plan.title,"plain_bytes":job.plan.plain_bytes,"source_type":"vault_snapshot","intent":intent}))?);
                job.upload=Some(plan);job.manifest=Some(crate::codec::b64(&bytes));job.phase="uploading".into();
                c.workspace.store.atomic(|_|{c.save_share_job(&job)?;c.hold_chunks([(job.plan.share_id.clone(),job.plan.publish_before,job.upload.as_ref().ok_or(Error::IntegrityFailed)?.chunks.iter().map(|c|c.digest.clone()).collect())])})
            }).await?;
        }
        let plan = job.upload.as_ref().ok_or(Error::IntegrityFailed)?;
        let manifest = crate::codec::unb64(job.manifest.as_ref().ok_or(Error::IntegrityFailed)?)?;
        let base = h
            .with(|c| match &job.plan.channel {
                Some(t) => Ok(format!("/v1/channels/{}", t.channel_id)),
                None => c.base(),
            })
            .await?;
        crate::upload::upload(
            h,
            &base,
            plan,
            &manifest,
            0,
            BlobSource::Library,
            |c, count| {
                c.share_step(&job, now_ms())?;
                let mut current = c.share_job(&job.id)?;
                current.uploaded_chunks = count;
                c.save_share_job(&current)
            },
        )
        .await?;
        let (relay, prepared) = if let Some(target) = &job.plan.channel {
            let prepared = crate::channel::snapshot::publication(
                h,
                target,
                job.channel_reference
                    .as_ref()
                    .ok_or(Error::IntegrityFailed)?,
                &job.plan.snapshot_id,
            )
            .await?;
            (h.with(|c| Ok(c.relay())).await?, prepared)
        } else {
            let payload = json!({"share_id":job.plan.share_id,"upload_id":job.plan.upload_id,"expires_at":job.plan.expires_at,"max_downloads":job.plan.max_download_sessions,"key_wrap":job.key_wrap});
            let request_id = Hash::new(random_id());
            h.signed(|c| {
                c.signed_post(
                    &format!("{base}/shares"),
                    "dmsg/share/create/v1",
                    &payload,
                    &request_id,
                )
            })
            .await?
        };
        h.with(|c| {
            let now = now_ms();
            c.share_step(&job, now)?;
            let mut current = c.share_job(&job.id)?;
            ensure(!current.publish_attempted, Error::Forbidden)?;
            current.publish_attempted = true;
            current.phase = "publishing".into();
            c.save_share_job(&current)
        })
        .await?;
        // From this point any failure is uncertain. There is no publication retry path.
        if let Some(target) = &job.plan.channel {
            let reply = relay.send(prepared).await;
            let receipt =
                crate::channel::snapshot::settle(h, target, &job.plan.snapshot_id, reply).await?;
            return h
                .with(|c| {
                    let mut current = c.share_job(&job.id)?;
                    current.receipt = Some(receipt);
                    c.save_share_job(&current)?;
                    c.release_chunks(&current.plan.share_id)
                })
                .await;
        }
        let result = relay.send(prepared).await?;
        ensure(
            result["share_id"] == job.plan.share_id,
            Error::IntegrityFailed,
        )?;
        h.with(|c| {
            let current = c.share_job(&job.id)?;
            if !c
                .link_records()?
                .iter()
                .any(|r| r.share_id == current.plan.share_id)
            {
                c.save_link(&share_record(&current))?;
            }
            c.release_chunks(&current.plan.share_id)
        })
        .await
    }
}

/// Query the original share identity after an uncertain publish; never sends another create.
pub async fn reconcile<H: Hold>(h: &H, id: &str) -> Result<Value> {
    let bound = Unlocked::new(h).await?;
    let job = bound.with(|c| c.share_job(id)).await?;
    if let Some(target) = &job.plan.channel {
        ensure(job.publish_attempted, Error::Forbidden)?;
        if let Some(receipt) =
            crate::channel::snapshot::reconcile(&bound, target, &job.plan.snapshot_id).await?
        {
            return bound
                .with(|c| {
                    let mut current = c.share_job(id)?;
                    current.receipt = Some(receipt);
                    c.save_share_job(&current)?;
                    c.release_chunks(&current.plan.share_id)?;
                    c.share_settle(id, "published", None, State::Done)
                })
                .await;
        }
        return bound
            .with(|c| c.share_job_view(&c.share_job(id)?, false))
            .await;
    }
    if job.cancel_requested {
        return revoke(&bound, id).await;
    }
    ensure(job.publish_attempted, Error::Forbidden)?;
    let links = link::share_links_remote(&bound).await?;
    if let Some(remote) = links.iter().find(|l| l.share_id == job.plan.share_id) {
        bound
            .with(|c| {
                let current = c.share_job(id)?;
                let mut record = share_record(&current);
                record.revoked_at = remote.revoked_at;
                record.downloads = remote.downloads;
                record.last_checked_at = remote.last_checked_at;
                c.save_link(&record)?;
                c.release_chunks(&current.plan.share_id)?;
                c.share_settle(
                    id,
                    if remote.revoked_at.is_some() {
                        "revoked"
                    } else {
                        "published"
                    },
                    None,
                    State::Done,
                )
            })
            .await
    } else {
        bound
            .with(|c| c.share_job_view(&c.share_job(id)?, false))
            .await
    }
}

/// Revoke an existing original share. Unknown publication is queried before any revoke attempt.
pub async fn revoke<H: Hold>(h: &H, id: &str) -> Result<Value> {
    let bound = Unlocked::new(h).await?;
    bound.with(|c| c.secret_share_cancel(id)).await?;
    let job = bound.with(|c| c.share_job(id)).await?;
    if !job.publish_attempted {
        return bound.with(|c| c.share_job_view(&job, false)).await;
    }
    let links = link::share_links_remote(&bound).await?;
    if links.iter().any(|l| l.share_id == job.plan.share_id) {
        link::share_revoke(&bound, &job.plan.share_id).await?;
        bound
            .with(|c| c.share_settle(id, "revoked", None, State::Done))
            .await
    } else {
        bound.with(|c| c.share_job_view(&job, false)).await
    }
}

#[cfg(test)]
#[path = "share_tests.rs"]
mod tests;

/// Prepare a one-time delivery to a freshly verified channel, without uploading bytes.
pub async fn prepare_channel<H: Hold>(h: &H, channel: &str, input: ShareInput) -> Result<Value> {
    prepare_channel_limited(h, channel, input, crate::files::MAX_FILE).await
}

/// Prepare a channel snapshot within a constrained host's payload budget.
pub async fn prepare_channel_limited<H: Hold>(
    h: &H,
    channel: &str,
    input: ShareInput,
    max_plain_bytes: u64,
) -> Result<Value> {
    let bound = Unlocked::new(h).await?;
    let target = crate::channel::snapshot::prepare(&bound, channel).await?;
    bound
        .with(|c| {
            let prepared = c
                .secret_channel_preparation(input, target)?
                .limit_size(max_plain_bytes)?;
            c.secret_share_save_preparation(prepared)
        })
        .await
}
