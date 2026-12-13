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
        self.state = if code == "AUTH_REQUIRED" {
            "waiting_login"
        } else if !retry {
            "action_required"
        } else if unknown {
            "outcome_unknown"
        } else {
            "retry_wait"
        }
        .into();
        self.error = Some(code);
        self.attempts = self.attempts.saturating_add(1);
        let delay = crate::transport::retry_after(error)
            .unwrap_or_else(|| (5_000u64 << self.attempts.min(6)).min(300_000));
        self.retry_at = if self.state == "waiting_login" {
            0
        } else {
            now.saturating_add(delay)
        };
    }

    fn summary(&self) -> Json {
        json!({"id":self.id,"subject":self.input.subject,"to":self.input.to,
            "created_at":self.created_at,"state":self.state,"paused_from":self.paused_from,"error":self.error,"retry_at":self.retry_at,
            "can_resume":self.paused_from.as_deref().is_some_and(|s| !matches!(s,"rejected"|"partial_success"))
                || matches!(self.state.as_str(),"action_required"|"retry_wait"|"waiting_login"|"outcome_unknown"),
            "can_cancel":!self.submitted && matches!(self.state.as_str(), "queued" | "retry_wait" | "action_required" | "waiting_login" | "prepared")})
    }
}

impl Client {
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
        // Enable each delivery class only after its reconciliation tests pass.
        ensure_valid(
            input.to.len() == 1
                && input.cc.is_empty()
                && input.bcc.is_empty()
                && input.from_address.as_deref().is_none_or(str::is_empty),
            "online review required",
        )?;
        let account = parse_account_recipient(&input.to[0])
            .ok_or_else(|| dmsg_types::invalid("online review required"))?
            .to_string();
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
        // Cloud promotion is an independent publication. Keep it on the reviewed online path.
        ensure_valid(
            input.attachments.is_empty()
                && input.cloud_attachments.is_empty()
                && input.cloud_attachment_expires_in_ms.is_none()
                && !input.confirm_safety_warnings
                && !input.reset_expired_pqmail_pins,
            "online review required",
        )?;
        ensure(canonical(&input).len() <= MAX_DRAFT, Error::QuotaExceeded)?;
        let store = &self.workspace.store;
        let (count, bytes) = store.sealed_usage(JOB)?;
        ensure(
            count < MAX_JOBS as u64 && bytes + store.sealed_usage(PREPARED)?.1 < 128 * 1024 * 1024,
            Error::QuotaExceeded,
        )?;
        for file in &mut input.library_attachments {
            ensure_valid(file.version.is_some(), "file version")?;
            let (_, version, manifest) =
                self.library_manifest(&file.file, file.version.as_deref())?;
            ensure(version.local, Error::RecoveryIncomplete)?;
            file.version = Some(manifest.version);
        }
        let plan = self.plan_recipient_groups(&input)?;
        ensure(
            plan.expired_pqmail.is_empty() && plan.conflicted_pqmail.is_empty(),
            Error::Forbidden,
        )?;
        ensure(
            !plan.requires_plaintext_confirmation
                || input.confirm_plaintext_recipients
                    && input.delivery_plan_id.as_ref() == Some(&plan.delivery_plan_id),
            Error::Forbidden,
        )?;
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

    /// Stop retries without deleting receipts or implying that an attempted delivery was cancelled.
    pub fn mail_job_action(&self, id: &str, action: &str) -> Result<()> {
        if id.starts_with("mark:") {
            ensure_valid(
                matches!(action, "keep_remote" | "retry_change"),
                "mark action",
            )?;
            return self.resolve_mark(id, action == "retry_change");
        }
        let mut job = Job::load(self, id)?;
        match action {
            "pause" if job.state != "paused" => {
                job.paused_from = Some(std::mem::replace(&mut job.state, "paused".into()));
            }
            "resume" => {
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
        job.save(self)
    }

    /// Cancellation is only possible before any submission may have reached a relay.
    pub fn cancel_queued_email(&self, id: &str) -> Result<()> {
        let job = Job::load(self, id)?;
        ensure(!job.submitted, Error::ExecutionUnknown)?;
        ensure(
            matches!(
                job.state.as_str(),
                "queued" | "retry_wait" | "action_required" | "waiting_login" | "prepared"
            ),
            Error::Forbidden,
        )?;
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
        Error::Forbidden,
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
    batch: Option<&Batch>,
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
    if let Some(batch) = batch.filter(|b| !b.external) {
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

async fn deliver<H: Hold>(h: &Unlocked<'_, H>, job: &Job) -> Result<()> {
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
        let check = verify_target(h, job, None).await?;
        h.with(|c| check.check_local(c, job)).await?;
        Box::pin(send_email_inner(h, job.input.clone(), None, Some(id))).await?;
        h.with(read).await?.ok_or(Error::IntegrityFailed)?
    };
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
        } else {
            batch.check_window(prepared.sent.meta.date_ms, now_ms())?;
            let check = verify_target(h, job, Some(batch)).await?;
            // Security and identity checks can wait on several remote reads.
            batch.check_window(prepared.sent.meta.date_ms, now_ms())?;
            prepared.batches[i].attempted = true;
            h.with(|c| {
                let mut current = Job::load(c, id)?;
                ensure(
                    current.state != "paused" && c.mail_automation()?.send,
                    Error::Forbidden,
                )?;
                check.check_local(c, &current)?;
                current.state = "submitting".into();
                current.submitted = true;
                c.workspace.store.atomic(|_| {
                    c.workspace.put_private(c.keys()?, &k, &prepared)?;
                    current.save(c)
                })
            })
            .await?;
            let b = &mut prepared.batches[i];
            if b.external {
                let result = h
                    .post(
                        "/v1/emails/send-external",
                        CMD_EMAIL_SEND_EXTERNAL,
                        &b.payload,
                        &b.request_id,
                    )
                    .await?;
                if prepared.sent.meta.message_id.is_none() {
                    prepared.sent.meta.message_id =
                        result["message_id"].as_str().map(str::to_owned);
                }
                b.accepted = true;
            } else {
                let result = h
                    .post(
                        "/v1/emails/deliver",
                        CMD_EMAIL_DELIVER,
                        &b.payload,
                        &b.request_id,
                    )
                    .await?;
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
    Ok(())
}

pub(super) async fn drain<H: Hold>(h: &Unlocked<'_, H>) -> Result<bool> {
    let names = h.with(|c| c.workspace.store.sealed_keys(JOB)).await?;
    let mut changed = false;
    for name in names {
        if !h.with(|c| Ok(c.mail_automation()?.send)).await? {
            break;
        }
        let id = &name[JOB.len()..];
        let Some(job) = h
            .with(|c| c.workspace.private::<Job>(c.keys()?, &name))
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
        changed = true;
        if let Err(error) = deliver(h, &job).await {
            h.with(|c| {
                let Some(mut current) = c.workspace.private::<Job>(c.keys()?, &name)? else {
                    return Ok(());
                };
                ensure(current.id == id, Error::IntegrityFailed)?;
                let code = crate::error_code(&error);
                if current.state == "paused" || !c.mail_automation()?.send {
                    return Ok(());
                }
                current.failed(&error, code, now_ms());
                current.save(c)
            })
            .await?;
            if matches!(
                crate::error_code(&error).as_str(),
                "NETWORK_UNAVAILABLE" | "UNAVAILABLE" | "AUTH_REQUIRED" | "SYNC_BUSY" | "TIMEOUT"
            ) {
                break;
            }
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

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
            assert_eq!(job.retry_at, 0);
            assert_eq!(job.summary()["can_cancel"], !submitted);
            job.save(&c).unwrap();
            c.mail_job_action(id, "pause").unwrap();
            c.mail_job_action(id, "resume").unwrap();
            assert_eq!(Job::load(&c, id).unwrap().submitted, submitted);
        }
        assert_eq!(c.cancel_queued_email(id), Err(Error::ExecutionUnknown));
    }
}
