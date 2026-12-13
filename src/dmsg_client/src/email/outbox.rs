//! Sealed queue for explicit owner submissions. The editor receipt survives consumption.
use super::*;

const JOB: &str = "email-outbox:v1:";
const PREPARED: &str = "email-prepared:v1:";
const RECEIPT: &str = "email-queued:v1:";
const MAX_JOBS: usize = 64;
const MAX_DRAFT: usize = 1024 * 1024;
const MAX_PREPARED: usize = 56 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Job {
    id: String,
    input: ComposeEmailInput,
    created_at: u64,
    // None means we have never observed a reset generation for this address.
    accounts: BTreeMap<String, (String, Option<u64>)>,
    // Direct account IDs may still be anchored to a contact's handle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pinned_handle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paused_from: Option<String>,
    state: String,
    error: Option<String>,
    retry_at: u64,
    attempts: u32,
    /// Sticky across retries, including when the prepared record is unreadable.
    #[serde(default)]
    submitted: bool,
}

#[derive(Serialize, Deserialize)]
struct Batch {
    recipients: Vec<String>,
    external: bool,
    payload: Json,
    request_id: Hash,
    attempted: bool,
    accepted: bool,
    rejected: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Prepared {
    sent: SentCopy,
    batches: Vec<Batch>,
}

impl Batch {
    fn check_window(&self, prepared_at: u64, now: u64) -> Result<()> {
        ensure(
            !self.attempted || within_dedup_replay_window(prepared_at, now),
            Error::Expired,
        )
    }
}

impl Job {
    fn save(&self, c: &Client) -> Result<()> {
        c.workspace
            .put_private(c.keys()?, &format!("{JOB}{}", self.id), self)
    }

    fn load(c: &Client, id: &str) -> Result<Self> {
        validate_email_id(id)?;
        c.workspace
            .private(c.keys()?, &format!("{JOB}{id}"))?
            .ok_or(Error::NotFound)
    }

    fn failed(&mut self, error: &Error, code: String, now: u64) {
        let unknown = self.submitted;
        let retry = crate::sync::transient(&code)
            || (unknown && *error == Error::ExecutionUnknown)
            || matches!(code.as_str(), "SYNC_BUSY" | "TIMEOUT")
            || (unknown && *error == Error::NotFound);
        let next = if code == "AUTH_REQUIRED" {
            "waiting_login"
        } else if !retry {
            "action_required"
        } else if unknown {
            "outcome_unknown"
        } else {
            "retry_wait"
        }
        .into();
        if self.state == "paused" {
            self.paused_from = Some(next);
        } else {
            self.state = next;
        }
        self.error = Some(code);
        self.attempts = self.attempts.saturating_add(1);
        let delay = crate::transport::retry_after(error)
            .unwrap_or_else(|| (5_000u64 << self.attempts.min(6)).min(300_000));
        self.retry_at = now.saturating_add(delay);
    }

    fn effective_state(&self) -> &str {
        self.paused_from.as_deref().unwrap_or(&self.state)
    }

    fn can_pause(&self) -> bool {
        !matches!(
            self.state.as_str(),
            "paused" | "rejected" | "partial_success"
        )
    }

    fn can_resume(&self) -> bool {
        self.paused_from
            .as_deref()
            .is_some_and(|s| !matches!(s, "rejected" | "partial_success"))
            || matches!(
                self.state.as_str(),
                "action_required" | "retry_wait" | "waiting_login" | "outcome_unknown"
            )
    }

    fn can_cancel(&self) -> bool {
        !self.submitted
            && matches!(
                self.effective_state(),
                "queued" | "retry_wait" | "action_required" | "waiting_login" | "prepared"
            )
    }

    fn can_edit(&self) -> bool {
        (self.can_cancel()
            && matches!(
                self.state.as_str(),
                "action_required" | "paused" | "waiting_login" | "retry_wait"
            ))
            || self.effective_state() == "rejected"
    }

    fn summary(&self) -> Json {
        json!({"id":self.id,"subject":self.input.subject,"to":self.input.to,
            "created_at":self.created_at,"state":self.state,"paused_from":self.paused_from,"error":self.error,"retry_at":self.retry_at,
            "can_resume":self.can_resume(),
            "can_cancel":self.can_cancel(), "can_edit":self.can_edit()})
    }
}

impl Client {
    /// Shared preflight for all hosts. Only the ordinary online composer may
    /// promote a file to a cloud share or select a new sender or recipient.
    pub fn can_queue_email(&mut self, input: &ComposeEmailInput) -> Result<bool> {
        if self.is_local()
            || !self.mail_automation()?.send
            || input.to.len() != 1
            || parse_account_recipient(&input.to[0]).is_none()
            || !input.cc.is_empty()
            || !input.bcc.is_empty()
            || input.from_address.as_deref().is_some_and(|s| !s.is_empty())
            || !input.attachments.is_empty()
            || !input.cloud_attachments.is_empty()
            || !input.structured_parts.is_empty()
            || input.cloud_attachment_expires_in_ms.is_some()
            || input.confirm_plaintext_recipients
            || input.confirm_safety_warnings
            || input.reset_expired_pqmail_pins
        {
            return Ok(false);
        }
        let resolved = resolve_compose_input(input.clone())?;
        let mut sizes = Vec::with_capacity(input.library_attachments.len());
        for file in &input.library_attachments {
            let Some(version) = file.version.as_deref().filter(|v| !v.is_empty()) else {
                return Ok(false);
            };
            let (_, stored, manifest) = self.library_manifest(&file.file, Some(version))?;
            if !stored.local || manifest.version != version {
                return Ok(false);
            }
            sizes.push(manifest.size);
        }
        Ok(
            plan_attachment_modes(&sizes, compose_base_size(&resolved), false)?
                .iter()
                .all(|m| matches!(m, AttachmentDeliveryMode::Native)),
        )
    }

    /// Seal an approved composition and consume just that editor revision, atomically.
    pub fn queue_email(
        &mut self,
        mut input: ComposeEmailInput,
        draft: &str,
        revision: u64,
    ) -> Result<Json> {
        ensure(!self.is_local(), Error::Forbidden)?;
        ensure_valid(
            !draft.is_empty() && draft.len() <= 1024 && revision > 0,
            "editor",
        )?;
        let receipt = format!("{RECEIPT}{revision}");
        let digest = sha256(&canonical(&(draft, &input)));
        if let Some((old, id)) = self
            .workspace
            .private::<(Hash, String)>(self.keys()?, &receipt)?
        {
            ensure(digest == old, Error::IdempotencyConflict)?;
            return Ok(json!({"id":id,"queued":true}));
        }
        ensure(self.mail_automation()?.send, Error::Forbidden)?;
        ensure(canonical(&input).len() <= MAX_DRAFT, Error::QuotaExceeded)?;
        ensure_valid(self.can_queue_email(&input)?, "online review required")?;
        ensure_valid(
            !input.subject.trim().is_empty()
                || !input.text.trim().is_empty()
                || input
                    .html
                    .as_deref()
                    .is_some_and(|html| !html.trim().is_empty())
                || !input.library_attachments.is_empty(),
            "empty email",
        )?;
        let account = parse_account_recipient(&input.to[0])
            .ok_or(Error::IntegrityFailed)?
            .to_string();
        let (current, state) = self
            .email_editor_checkpoint()?
            .ok_or(Error::VersionConflict)?;
        ensure(current == revision, Error::VersionConflict)?;
        let mut editor: Json = serde_json::from_str(&state).map_err(|_| Error::IntegrityFailed)?;
        ensure(
            editor["drafts"]
                .as_object_mut()
                .and_then(|m| m.remove(draft))
                .is_some(),
            Error::VersionConflict,
        )?;
        editor
            .as_object_mut()
            .ok_or(Error::IntegrityFailed)?
            .remove("active");
        let store = &self.workspace.store;
        let (count, bytes) = store.sealed_usage(JOB)?;
        ensure(
            count < MAX_JOBS as u64 && bytes + store.sealed_usage(PREPARED)?.1 < 128 * 1024 * 1024,
            Error::QuotaExceeded,
        )?;
        let plan = self.plan_recipient_groups(&input)?;
        ensure(
            plan.expired_pqmail.is_empty() && plan.conflicted_pqmail.is_empty(),
            Error::Forbidden,
        )?;
        ensure(!plan.requires_plaintext_confirmation, Error::Forbidden)?;
        ensure(
            input
                .delivery_plan_id
                .as_ref()
                .is_none_or(|id| id == &plan.delivery_plan_id),
            Error::VersionConflict,
        )?;
        input.delivery_plan_id = Some(plan.delivery_plan_id);
        let report = self.check_contact_safety(&account, None, None)?;
        ensure(!report.blocked, Error::Forbidden)?;
        let contact = self
            .contact_find_by_account(&account)?
            .and_then(|e| e.record.dmsg);
        let generation = contact.as_ref().and_then(|d| d.known_reset_generation);
        let pinned_handle = contact.and_then(|d| d.pinned_handle);
        // Retain the existing sealed representation for queued revisions.
        let accounts = BTreeMap::from([(input.to[0].clone(), (account, generation))]);
        let id = random_hex();
        let job = Job {
            id: id.clone(),
            input,
            accounts,
            pinned_handle,
            paused_from: None,
            created_at: now_ms(),
            state: "queued".into(),
            retry_at: 0,
            attempts: 0,
            submitted: false,
            error: None,
        };
        self.workspace.store.atomic(|_| {
            job.save(self)?;
            self.save_email_editor_checkpoint(
                revision.checked_add(1).ok_or(Error::VersionConflict)?,
                &editor.to_string(),
            )?;
            self.workspace
                .put_private(self.keys()?, &receipt, &(digest, &id))?;
            Ok(json!({"id":id,"queued":true}))
        })
    }

    /// Pending owner messages. Never send bodies or BCC lists in invalidations.
    pub fn email_outbox(&self) -> Result<Json> {
        let mut rows = Vec::new();
        for name in self.workspace.store.sealed_keys(JOB)? {
            let job = Job::load(self, &name[JOB.len()..])?;
            rows.push(job.summary());
        }
        rows.sort_by_key(|r| r["created_at"].as_u64());
        rows.extend(self.email_patch_issues()?);
        Ok(Json::Array(rows))
    }

    // A transport error does not establish rejection. Only a recorded refusal
    // of every batch can release a submitted message for a new composition.
    fn editable_job(&self, id: &str) -> Result<Job> {
        let job = Job::load(self, id)?;
        ensure(job.can_edit(), Error::ExecutionUnknown)?;
        let prepared = self.workspace.private_bounded::<Prepared>(
            self.keys()?,
            &format!("{PREPARED}{id}"),
            MAX_PREPARED,
        )?;
        if job.submitted {
            ensure(
                prepared.is_some_and(|p| {
                    !p.batches.is_empty()
                        && p.batches
                            .iter()
                            .all(|b| !b.accepted && b.rejected.is_some())
                }),
                Error::ExecutionUnknown,
            )?;
        } else {
            ensure(
                prepared.is_none_or(|p| p.batches.iter().all(|b| !b.attempted)),
                Error::ExecutionUnknown,
            )?;
        }
        Ok(job)
    }

    /// Owner-only editor input. Never copy consent, plans, request IDs or signatures.
    pub fn queued_email_draft(&mut self, id: &str) -> Result<Json> {
        let input = self.editable_job(id)?.input;
        let mut files = Vec::new();
        for file in input.library_attachments {
            let version = file.version.ok_or(Error::IntegrityFailed)?;
            let (name, size) = match self.library_manifest(&file.file, Some(&version)) {
                Ok((_, _, manifest)) => (manifest.name, manifest.size),
                Err(Error::NotFound) => (file.file.clone(), 0),
                Err(error) => return Err(error),
            };
            files.push(json!({"file":file.file,"version":version,"name":name,"size":size}));
        }
        Ok(
            json!({"to":input.to.first().ok_or(Error::IntegrityFailed)?, "subject":input.subject,
            "text":input.text,"body_format":input.body_format, "in_reply_to":input.in_reply_to,
            "thread_id":input.thread_id,"attachments":files}),
        )
    }

    /// Move one safe job into the host's encrypted editor without replacing
    /// another draft. The original enqueue receipt remains idempotent.
    pub fn return_email_to_editor(&self, id: &str, revision: u64, draft: &Json) -> Result<()> {
        self.editable_job(id)?;
        let (current, state) = self
            .email_editor_checkpoint()?
            .unwrap_or_else(|| (0, r#"{"version":1,"drafts":{}}"#.into()));
        ensure(current == revision, Error::VersionConflict)?;
        let mut editor: Json = serde_json::from_str(&state).map_err(|_| Error::IntegrityFailed)?;
        let key = draft["key"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 1024)
            .ok_or_else(|| dmsg_types::invalid("draft key"))?;
        ensure_valid(
            !draft["active"].is_null() && draft["value"].is_object(),
            "draft",
        )?;
        ensure(editor["active"].is_null(), Error::VersionConflict)?;
        let drafts = editor["drafts"]
            .as_object_mut()
            .ok_or(Error::IntegrityFailed)?;
        ensure(!drafts.contains_key(key), Error::VersionConflict)?;
        drafts.insert(key.to_string(), draft["value"].clone());
        editor["active"] = draft["active"].clone();
        self.workspace.store.atomic(|_| {
            self.save_email_editor_checkpoint(
                revision.checked_add(1).ok_or(Error::VersionConflict)?,
                &editor.to_string(),
            )?;
            self.workspace.delete_private(&format!("{PREPARED}{id}"))?;
            self.workspace.delete_private(&format!("{JOB}{id}"))
        })
    }

    /// Stop retries without deleting receipts or implying that an attempted delivery was cancelled.
    pub fn mail_job_action(&self, id: &str, action: &str) -> Result<Option<String>> {
        if id.starts_with("mark:") {
            ensure_valid(
                matches!(action, "keep_remote" | "retry_change"),
                "mark action",
            )?;
            return self.resolve_mark(id, action == "retry_change");
        }
        let mut job = Job::load(self, id)?;
        match action {
            "pause" => {
                ensure(job.can_pause(), Error::Forbidden)?;
                job.paused_from = Some(std::mem::replace(&mut job.state, "paused".into()));
            }
            "resume" => {
                ensure(job.can_resume(), Error::Forbidden)?;
                let state = job.paused_from.take().unwrap_or_else(|| job.state.clone());
                ensure(
                    !matches!(state.as_str(), "partial_success" | "rejected"),
                    Error::Forbidden,
                )?;
                // Do not bypass a relay cooldown. Attempted batches keep their exact envelope.
                if job.error.as_deref() != Some("SYNC_BUSY") {
                    job.retry_at = 0;
                }
                job.state = if job.submitted {
                    "outcome_unknown"
                } else {
                    "retry_wait"
                }
                .into();
            }
            _ => return Err(dmsg_types::invalid("mail job action")),
        }
        job.save(self)?;
        Ok((action == "resume").then(|| id.to_string()))
    }

    /// Cancellation is only possible before any submission may have reached a relay.
    pub fn cancel_queued_email(&self, id: &str) -> Result<()> {
        let job = Job::load(self, id)?;
        ensure(!job.submitted, Error::ExecutionUnknown)?;
        ensure(job.can_cancel(), Error::Forbidden)?;
        if let Some(p) = self.workspace.private_bounded::<Prepared>(
            self.keys()?,
            &format!("{PREPARED}{id}"),
            MAX_PREPARED,
        )? {
            ensure(
                !p.batches.iter().any(|b| b.attempted),
                Error::ExecutionUnknown,
            )?;
        }
        self.workspace.store.atomic(|_| {
            self.workspace.delete_private(&format!("{PREPARED}{id}"))?;
            self.workspace.delete_private(&format!("{JOB}{id}"))
        })
    }
}

/// Called instead of dispatching from the online composer. All batches exist before the first POST.
pub(super) fn prepare(
    c: &Client,
    id: &str,
    sent: SentCopy,
    internal: Option<Json>,
    external: Vec<(Vec<String>, Json)>,
) -> Result<Json> {
    let mut job = Job::load(c, id)?;
    ensure(
        job.state != "paused" && c.mail_automation()?.send,
        Error::Pending,
    )?;
    let mut batches = Vec::new();
    if let Some(mut payload) = internal {
        let recipients = payload["recipients"].take();
        for row in recipients.as_array().ok_or(Error::IntegrityFailed)? {
            let recipient = row["recipient"].as_str().ok_or(Error::IntegrityFailed)?;
            ensure(
                job.accounts
                    .values()
                    .any(|(account, _)| account == recipient),
                Error::Forbidden,
            )?;
            payload["recipients"] = json!([row]);
            batches.push(Batch {
                recipients: vec![recipient.to_string()],
                external: false,
                payload: payload.clone(),
                request_id: Hash::new(crate::crypto::random_id()),
                attempted: false,
                accepted: false,
                rejected: None,
            });
        }
    }
    for (recipients, payload) in external {
        batches.push(Batch {
            recipients,
            external: true,
            payload,
            request_id: Hash::new(crate::crypto::random_id()),
            attempted: false,
            accepted: false,
            rejected: None,
        });
    }
    ensure(!batches.is_empty(), Error::IntegrityFailed)?;
    let p = Prepared { sent, batches };
    ensure(
        canonical(&p).len() + 1024 < MAX_PREPARED,
        Error::QuotaExceeded,
    )?;
    job.state = "prepared".into();
    c.workspace.store.atomic(|_| {
        c.workspace
            .put_private(c.keys()?, &format!("{PREPARED}{id}"), &p)?;
        job.save(c)
    })?;
    Ok(Json::Null)
}

pub(super) fn check_before_upload(
    c: &Client,
    id: &str,
    account: &str,
    pin: Option<&String>,
    reset: Option<u64>,
) -> Result<()> {
    let job = Job::load(c, id)?;
    ensure(
        job.state != "paused" && c.mail_automation()?.send,
        Error::Pending,
    )?;
    ensure(
        job.pinned_handle
            .as_ref()
            .is_none_or(|saved| Some(saved) == pin),
        Error::VersionConflict,
    )?;
    let (_, generation) = job
        .accounts
        .values()
        .find(|(target, _)| target == account)
        .ok_or(Error::Forbidden)?;
    ensure(
        generation.is_none_or(|expected| reset.unwrap_or_default() == expected),
        Error::RekeyRequired,
    )
}

/// A sealed batch still needs the same contact checks as an online send.
/// Keep the observed name and owner together across the remaining network reads.
struct RecipientCheck {
    account: String,
    handle: Option<(String, String)>,
    reset: Option<u64>,
}

impl RecipientCheck {
    fn check_local(&self, c: &Client, job: &Job) -> Result<()> {
        let pin = c
            .contact_find_by_account(&self.account)?
            .and_then(|e| e.record.dmsg?.pinned_handle);
        let observed = self.handle.as_ref().map(|(name, _)| name);
        ensure(
            pin.as_ref() == observed
                && job
                    .pinned_handle
                    .as_ref()
                    .is_none_or(|saved| Some(saved) == observed),
            Error::VersionConflict,
        )?;
        let owner = self.handle.as_ref().map(|(_, owner)| owner.as_str());
        let report = c.check_contact_safety(&self.account, owner, self.reset)?;
        ensure(
            !report.blocked && report.warnings.is_empty(),
            Error::Forbidden,
        )
    }
}

async fn verify_target<H: Hold>(
    h: &Unlocked<'_, H>,
    job: &Job,
    batch: &Batch,
) -> Result<RecipientCheck> {
    let current = plan_email_send(h, &job.input).await?;
    ensure(
        job.input.delivery_plan_id.as_ref() == Some(&current.delivery_plan_id)
            && current.conflicted_pqmail.is_empty()
            && current.expired_pqmail.is_empty(),
        Error::VersionConflict,
    )?;
    let [raw] = job.input.to.as_slice() else {
        return Err(Error::IntegrityFailed);
    };
    let (account, generation) = job.accounts.get(raw).ok_or(Error::IntegrityFailed)?;
    let id = parse_account_recipient(raw).ok_or(Error::IntegrityFailed)?;
    ensure(
        id.to_string() == *account && job.accounts.len() == 1,
        Error::IntegrityFailed,
    )?;
    let pin = h
        .with(|c| {
            Ok(c.contact_find_by_account(account)?
                .and_then(|e| e.record.dmsg?.pinned_handle))
        })
        .await?;
    let handle = if let Some(pin) = pin {
        let owner = crate::handle::resolve(h, &pin)
            .await?
            .ok_or(Error::Forbidden)?
            .owner_account;
        Some((pin, owner.to_string()))
    } else {
        None
    };
    let (peer, security) = peers_security(h, &[id])
        .await?
        .pop()
        .ok_or(Error::Forbidden)?;
    ensure(peer == id, Error::IntegrityFailed)?;
    let reset = security
        .pq
        .as_ref()
        .and_then(|s| s.content_root_reset_generation);
    ensure(
        generation.is_none_or(|expected| reset.unwrap_or_default() == expected),
        Error::RekeyRequired,
    )?;
    if !batch.external {
        let row = &batch.payload["recipients"][0];
        ensure(
            batch.recipients.as_slice() == [account.as_str()] && row["recipient"] == *account,
            Error::IntegrityFailed,
        )?;
        let descriptor = public_email_key(&h.with(|c| Ok(c.relay())).await?, &id)
            .await?
            .ok_or(Error::RekeyRequired)?;
        let verified = verified_public_key(&descriptor, &security)?;
        ensure(
            row["email_key_gen"] == verified.payload.email_key_gen,
            Error::RekeyRequired,
        )?;
    }
    Ok(RecipientCheck {
        account: account.clone(),
        handle,
        reset,
    })
}

async fn deliver<H: Hold>(h: &Unlocked<'_, H>, job: &Job) -> Result<bool> {
    let id = &job.id;
    let k = format!("{PREPARED}{id}");
    let read = |c: &mut Client| {
        c.workspace
            .private_bounded::<Prepared>(c.keys()?, &k, MAX_PREPARED)
    };
    let mut prepared = if let Some(p) = h.with(read).await? {
        p
    } else {
        // A job that might already have reached the relay must never be encrypted afresh.
        ensure(
            !job.submitted
                && matches!(
                    job.state.as_str(),
                    "queued" | "retry_wait" | "waiting_login"
                ),
            Error::IntegrityFailed,
        )?;
        match Box::pin(send_email_inner(h, job.input.clone(), None, Some(id))).await {
            Ok(_) => {}
            Err(Error::Pending) => return Ok(false),
            Err(error) => return Err(error),
        }
        h.with(read).await?.ok_or(Error::IntegrityFailed)?
    };
    let mut progressed = false;
    for i in 0..prepared.batches.len() {
        let batch = &prepared.batches[i];
        if batch.accepted || batch.rejected.is_some() {
            continue;
        }
        if batch.external && batch.attempted {
            // Even a missing receipt does not prove the SMTP provider did not accept.
            let receipt = h
                .get(&format!(
                    "/v1/inboxes/{}/outbound-receipts/{}",
                    h.account,
                    hex::encode(*batch.request_id)
                ))
                .await?;
            if prepared.sent.meta.message_id.is_none() {
                prepared.sent.meta.message_id = receipt["message_id"].as_str().map(str::to_owned);
            }
            prepared.batches[i].accepted = true;
            progressed = true;
        } else {
            batch.check_window(prepared.sent.meta.date_ms, now_ms())?;
            let check = verify_target(h, job, batch).await?;
            // Warm evidence and finish local signing before recording a possible POST.
            // A paused/disabled job keeps its previous state if no request left.
            let (relay, request) = h
                .signed(|c| {
                    let mut current = Job::load(c, id)?;
                    if current.state == "paused" || !c.mail_automation()?.send {
                        return Ok(None);
                    }
                    let now = now_ms();
                    check.check_local(c, &current)?;
                    let b = &prepared.batches[i];
                    b.check_window(prepared.sent.meta.date_ms, now)?;
                    let (path, command) = if b.external {
                        ("/v1/emails/send-external", CMD_EMAIL_SEND_EXTERNAL)
                    } else {
                        ("/v1/emails/deliver", CMD_EMAIL_DELIVER)
                    };
                    let signed = c.signed_post(path, command, &b.payload, &b.request_id)?;
                    prepared.batches[i].attempted = true;
                    current.state = "submitting".into();
                    current.submitted = true;
                    c.workspace.store.atomic(|_| {
                        c.workspace.put_private(c.keys()?, &k, &prepared)?;
                        current.save(c)
                    })?;
                    Ok(Some(signed))
                })
                .await?;
            let Some(request) = request else {
                return Ok(progressed);
            };
            progressed = true;
            let result = relay.send(request).await?;
            let b = &mut prepared.batches[i];
            if b.external {
                if prepared.sent.meta.message_id.is_none() {
                    prepared.sent.meta.message_id =
                        result["message_id"].as_str().map(str::to_owned);
                }
                b.accepted = true;
            } else {
                let row = &result["results"][0];
                ensure(row["recipient"] == b.recipients[0], Error::IntegrityFailed)?;
                if row["ok"] == true && row["email_id"] == *id {
                    b.accepted = true;
                } else if row["ok"] == false {
                    let err =
                        crate::cloud::relay_error(row["code"].as_str().unwrap_or_default(), "");
                    let code = crate::error_code(&err);
                    if crate::sync::transient(&code)
                        || matches!(code.as_str(), "AUTH_REQUIRED" | "SYNC_BUSY" | "TIMEOUT")
                    {
                        return Err(err);
                    }
                    b.rejected = Some(code);
                } else {
                    return Err(Error::ExecutionUnknown);
                }
            }
        }
        h.with(|c| c.workspace.put_private(c.keys()?, &k, &prepared))
            .await?;
    }
    let any = prepared.batches.iter().any(|b| b.accepted);
    let all = prepared.batches.iter().all(|b| b.accepted);
    let sent = h
        .with(|c| {
            c.workspace.store.atomic(|_| {
                let stored = any
                    .then(|| prepared.sent.store(c, &[], false))
                    .transpose()?;
                if all {
                    c.workspace.delete_private(&format!("{JOB}{id}"))?;
                    c.workspace.delete_private(&k)?;
                } else {
                    let mut current = Job::load(c, id)?;
                    let verdict = if any { "partial_success" } else { "rejected" }.to_string();
                    if current.state == "paused" {
                        current.paused_from = Some(verdict);
                    } else {
                        current.state = verdict;
                    }
                    current.error = prepared.batches.iter().find_map(|b| b.rejected.clone());
                    current.save(c)?;
                }
                Ok(stored)
            })
        })
        .await?;
    if let Some(copy) = sent {
        let _ = post_sent_meta(h, id, &copy).await;
    }
    Ok(true)
}

fn pending_ids(c: &Client) -> Result<Vec<String>> {
    if !c.mail_automation()?.send {
        return Ok(Vec::new());
    }
    let mut pending = Vec::new();
    for name in c.workspace.store.sealed_keys(JOB)? {
        let job = Job::load(c, &name[JOB.len()..])?;
        pending.push((job.created_at, job.id));
    }
    pending.sort_unstable();
    Ok(pending.into_iter().map(|(_, id)| id).collect())
}

pub(super) async fn drain<H: Hold>(
    h: &Unlocked<'_, H>,
    selected: Option<&BTreeSet<String>>,
) -> Result<bool> {
    let ids = h.with(|c| pending_ids(c)).await?;
    let mut changed = false;
    for id in &ids {
        if selected.is_some_and(|ids| !ids.contains(id)) {
            continue;
        }
        let name = format!("{JOB}{id}");
        let Some(job) = h
            .with(|c| {
                if !c.mail_automation()?.send {
                    return Ok(None);
                }
                c.workspace.private::<Job>(c.keys()?, &name)
            })
            .await?
        else {
            continue;
        };
        if !matches!(
            job.state.as_str(),
            "queued"
                | "prepared"
                | "retry_wait"
                | "submitting"
                | "outcome_unknown"
                | "waiting_login"
        ) || job.retry_at > now_ms()
        {
            continue;
        }
        match deliver(h, &job).await {
            Ok(updated) => changed |= updated,
            Err(error) => {
                changed = true;
                h.with(|c| {
                    let Some(mut current) = c.workspace.private::<Job>(c.keys()?, &name)? else {
                        return Ok(());
                    };
                    ensure(current.id == *id, Error::IntegrityFailed)?;
                    let code = crate::error_code(&error);
                    current.failed(&error, code, now_ms());
                    current.save(c)
                })
                .await?;
                if matches!(
                    crate::error_code(&error).as_str(),
                    "NETWORK_UNAVAILABLE"
                        | "UNAVAILABLE"
                        | "AUTH_REQUIRED"
                        | "SYNC_BUSY"
                        | "TIMEOUT"
                ) {
                    break;
                }
            }
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pausing_during_submission_keeps_the_real_failure_and_cooldown() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let to = c.account().unwrap().id.to_string();
        c.set_mail_automation("send", true).unwrap();
        c.save_email_editor_checkpoint(1, r#"{"version":1,"active":"a","drafts":{"a":{}}}"#)
            .unwrap();
        let receipt = c
            .queue_email(
                serde_json::from_value(json!({"to":[to],"subject":"test","text":"test"})).unwrap(),
                "a",
                1,
            )
            .unwrap();
        let id = receipt["id"].as_str().unwrap();
        // Relay delivery uses the unlocked device key and must not require an II login.
        assert_eq!(pending_ids(&c).unwrap(), vec![id.to_string()]);
        assert_eq!(c.mail_job_action(id, "resume"), Err(Error::Forbidden));
        let mut job = Job::load(&c, id).unwrap();
        job.state = "submitting".into();
        job.submitted = true;
        job.save(&c).unwrap();
        assert_eq!(c.mail_job_action(id, "resume"), Err(Error::Forbidden));
        c.mail_job_action(id, "pause").unwrap();
        c.set_mail_automation("send", false).unwrap();
        assert_eq!(
            check_before_upload(&c, id, &to, None, None),
            Err(Error::Pending)
        );
        let mut paused = Job::load(&c, id).unwrap();
        let err = Error::Unavailable("busy: 42000".into());
        paused.failed(&err, crate::error_code(&err), 100);
        paused.save(&c).unwrap();
        assert_eq!(paused.state, "paused");
        assert_eq!(paused.paused_from.as_deref(), Some("outcome_unknown"));
        assert_eq!(paused.error.as_deref(), Some("SYNC_BUSY"));
        c.mail_job_action(id, "resume").unwrap();
        let mut resumed = Job::load(&c, id).unwrap();
        assert_eq!(resumed.retry_at, 42100);
        resumed.failed(&Error::Expired, "EXPIRED".into(), 120);
        assert_eq!(resumed.state, "action_required");
        assert!(!resumed.can_cancel() && !resumed.can_edit());
        assert_eq!(c.queued_email_draft(id), Err(Error::ExecutionUnknown));
        resumed.state = "rejected".into();
        resumed.save(&c).unwrap();
        assert!(!resumed.can_pause());
        assert_eq!(c.mail_job_action(id, "pause"), Err(Error::Forbidden));
    }

    #[test]
    fn queued_editor_validates_before_consumption_and_returns_only_safe_drafts() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let to = c.account().unwrap().id.to_string();
        c.set_mail_automation("send", true).unwrap();
        let initial = r#"{"version":1,"active":"a","drafts":{"a":{},"keep":{"text":"existing"}}}"#;
        c.save_email_editor_checkpoint(1, initial).unwrap();
        let input: ComposeEmailInput =
            serde_json::from_value(json!({"to":[to],"subject":"","text":"only body"})).unwrap();
        for invalid in [
            json!({"text":"  "}),
            json!({"body_format":"bad"}),
            json!({"confirm_safety_warnings":true}),
            json!({"confirm_plaintext_recipients":true}),
            json!({"library_attachments":[{"file":"no-version"}]}),
        ] {
            let mut value = json!(input);
            value
                .as_object_mut()
                .unwrap()
                .extend(invalid.as_object().unwrap().clone());
            assert!(
                c.queue_email(serde_json::from_value(value).unwrap(), "a", 1)
                    .is_err()
            );
            assert_eq!(c.email_editor_checkpoint().unwrap().unwrap().1, initial);
        }
        let receipt = c.queue_email(input.clone(), "a", 1).unwrap();
        let id = receipt["id"].as_str().unwrap();
        c.mail_job_action(id, "pause").unwrap();
        assert!(Job::load(&c, id).unwrap().can_cancel());
        let original = c.queued_email_draft(id).unwrap();
        assert_eq!(original["text"], "only body");
        let mut draft = json!({"key":"keep","active":"a","value":original});
        assert_eq!(
            c.return_email_to_editor(id, 2, &draft),
            Err(Error::VersionConflict)
        );
        draft["key"] = "a".into();
        assert_eq!(
            c.return_email_to_editor(id, 1, &draft),
            Err(Error::VersionConflict)
        );
        c.return_email_to_editor(id, 2, &draft).unwrap();
        let (revision, value) = c.email_editor_checkpoint().unwrap().unwrap();
        let restored: Json = serde_json::from_str(&value).unwrap();
        assert_eq!(revision, 3);
        assert_eq!(restored["drafts"]["keep"]["text"], "existing");
        assert_eq!(restored["drafts"]["a"]["text"], "only body");
        assert_eq!(c.queue_email(input.clone(), "a", 1).unwrap(), receipt);
        assert_eq!(c.email_outbox().unwrap(), json!([]));
        let next = c.queue_email(input.clone(), "a", revision).unwrap();
        let next = next["id"].as_str().unwrap();
        assert_ne!(next, id);
        c.mail_job_action(next, "pause").unwrap();
        c.cancel_queued_email(next).unwrap();
        // Returning a queued email also works when no editor checkpoint exists yet.
        let next_rev = c.email_editor_checkpoint().unwrap().unwrap().0 + 1;
        c.save_email_editor_checkpoint(next_rev, r#"{"version":1,"active":"b","drafts":{"b":{}}}"#)
            .unwrap();
        let fresh = c.queue_email(input, "b", next_rev).unwrap();
        let fresh = fresh["id"].as_str().unwrap();
        c.workspace.delete_private("email-editor:v1").unwrap();
        c.mail_job_action(fresh, "pause").unwrap();
        let draft = json!({"key":"b","active":"b","value":c.queued_email_draft(fresh).unwrap()});
        assert_eq!(
            c.return_email_to_editor(fresh, 1, &draft),
            Err(Error::VersionConflict)
        );
        c.return_email_to_editor(fresh, 0, &draft).unwrap();
        assert_eq!(c.email_editor_checkpoint().unwrap().unwrap().0, 1);
    }

    #[test]
    fn queued_account_checks_the_pinned_handle_again_before_submission() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let account = "dbckt3mu97gecq800000";
        let other = "dbrt466u97gecq800000";
        let contact = |pin: &str| {
            serde_json::from_value(json!({
                "dmsg":{"account_id":account, "pinned_handle":pin}
            }))
            .unwrap()
        };
        let entry = c.contact_upsert(None, None, contact("@Alice")).unwrap();
        c.set_mail_automation("send", true).unwrap();
        c.save_email_editor_checkpoint(1, r#"{"version":1,"active":"a","drafts":{"a":{}}}"#)
            .unwrap();
        let input = serde_json::from_value(json!({
            "to":[format!("{account}@dmsg.net")], "subject":"pinned", "text":"draft"
        }))
        .unwrap();
        let receipt = c.queue_email(input, "a", 1).unwrap();
        let job = Job::load(&c, receipt["id"].as_str().unwrap()).unwrap();
        assert_eq!(job.pinned_handle.as_deref(), Some("alice"));
        let observed = |name: &str, owner: &str| RecipientCheck {
            account: account.into(),
            handle: Some((name.into(), owner.into())),
            reset: None,
        };
        let checked = observed("alice", account);
        checked.check_local(&c, &job).unwrap();
        assert_eq!(
            observed("alice", other).check_local(&c, &job),
            Err(Error::Forbidden)
        );

        // Old envelopes lack the pin. They still have to verify the current contact.
        let mut legacy = json!(job);
        legacy.as_object_mut().unwrap().remove("pinned_handle");
        let legacy: Job = serde_json::from_value(legacy).unwrap();
        assert_eq!(
            observed("alice", other).check_local(&c, &legacy),
            Err(Error::Forbidden)
        );
        c.contact_upsert(Some(&entry.id), Some(&entry.revision), contact("@Betty"))
            .unwrap();
        // A local edit during resolution invalidates the result. A subsequent pass must
        // not silently adopt the new name for the original queued operation either.
        assert_eq!(checked.check_local(&c, &job), Err(Error::VersionConflict));
        assert_eq!(
            observed("betty", account).check_local(&c, &job),
            Err(Error::VersionConflict)
        );
        assert!(job.summary()["can_cancel"].as_bool().unwrap());
    }

    #[test]
    fn first_attempt_and_login_recovery_do_not_reset_replay_safety() {
        let mut batch = Batch {
            recipients: Vec::new(),
            external: false,
            payload: Json::Null,
            request_id: Hash::new([1; 32]),
            attempted: false,
            accepted: false,
            rejected: None,
        };
        let expired = dmsg_protocol::email::EMAIL_DEDUP_WINDOW_MS + 1;
        assert!(batch.check_window(1, expired).is_ok());
        batch.attempted = true;
        assert_eq!(batch.check_window(1, expired), Err(Error::Expired));
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let to = c.account().unwrap().id.to_string();
        c.set_mail_automation("send", true).unwrap();
        c.save_email_editor_checkpoint(1, r#"{"version":1,"active":"a","drafts":{"a":{}}}"#)
            .unwrap();
        let input =
            serde_json::from_value(json!({"to":[to],"subject":"pending","text":"test"})).unwrap();
        let receipt = c.queue_email(input, "a", 1).unwrap();
        let id = receipt["id"].as_str().unwrap();
        let mut job = Job::load(&c, id).unwrap();
        assert_eq!(job.accounts[&to].1, None);
        for submitted in [false, true] {
            job.submitted = submitted;
            job.failed(
                &Error::AuthRequired,
                crate::error_code(&Error::AuthRequired),
                1,
            );
            assert_eq!(job.state, "waiting_login");
            assert!(job.retry_at > 1);
            assert_eq!(job.summary()["can_cancel"], !submitted);
            job.save(&c).unwrap();
            c.mail_job_action(id, "pause").unwrap();
            c.mail_job_action(id, "resume").unwrap();
            assert_eq!(Job::load(&c, id).unwrap().submitted, submitted);
        }
        assert_eq!(c.cancel_queued_email(id), Err(Error::ExecutionUnknown));
    }
}
