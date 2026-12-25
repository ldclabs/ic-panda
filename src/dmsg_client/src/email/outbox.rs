//! Every submission is sealed here before it leaves, whether the composer waits
//! for it or the queue sends it later. The editor receipt survives consumption.
use super::*;
use crate::contacts::{ContactSafetyReport, ContactSafetyWarning};
use crate::email::lanes::{MailPass, Requests};
use crate::retry::{Retry, RetryCause, ends_pass};
use crate::workspace::unreadable;

const JOB: &str = "email-outbox:v1:";
const PREPARED: &str = "email-prepared:v1:";
/// The Sent body of a prepared message, apart from the progress that each
/// batch writes. Records of an earlier build hold it themselves.
const PREPARED_BODY: &str = "email-prepared-body:v1:";
const RECEIPT: &str = "email-queued:v1:";
/// How long a consumed composition stays recognizable after a lost reply.
const RECEIPT_MS: u64 = 30 * 24 * 60 * 60 * 1000;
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
    /// The composer submitted it while the owner waited. Turning automatic
    /// sending off leaves its next attempt to the owner.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    online: bool,
    /// Its text or files are only in the sealed copy, not in `input`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    sealed_only: bool,
    /// The contact handle each account was reached under, for `online` jobs.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pins: BTreeMap<String, String>,
}

/// The job a composer revision became. Receipts had no date before 2.2.9.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Receipt {
    Dated(Hash, String, u64),
    Undated(Hash, String),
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
    /// Recipients the relay refused while it took the others, with the reason.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    missed: Vec<(String, String)>,
    /// What the relay answered, for the composer that waits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reply: Option<Json>,
}

#[derive(Serialize, Deserialize)]
struct Prepared {
    sent: SentCopy,
    batches: Vec<Batch>,
}

impl Batch {
    fn new(recipients: Vec<String>, external: bool, payload: Json) -> Self {
        Self {
            recipients,
            external,
            payload,
            request_id: Hash::new(crate::crypto::random_id()),
            attempted: false,
            accepted: false,
            rejected: None,
            missed: Vec::new(),
            reply: None,
        }
    }

    fn settled(&self) -> bool {
        self.accepted || self.rejected.is_some()
    }

    /// A permanent refusal matters only if no account took the message.
    /// A missing answer still needs a retry even when others did take it.
    fn answered(&mut self, id: &str, result: Json) -> Result<Option<Error>> {
        let rows = result["results"]
            .as_array()
            .filter(|rows| rows.len() == self.recipients.len())
            .ok_or(Error::IntegrityFailed)?;
        let mut missed = Vec::new();
        let mut refusal = None;
        for (recipient, row) in self.recipients.iter().zip(rows) {
            ensure(row["recipient"] == *recipient, Error::IntegrityFailed)?;
            match row["ok"].as_bool() {
                Some(true) if row["email_id"] == *id => {}
                Some(false) => {
                    let error = crate::cloud::relay_error(
                        row["code"].as_str().unwrap_or_default(),
                        row["message"].as_str().unwrap_or_default(),
                    );
                    missed.push((recipient.clone(), crate::error_code(&error)));
                    // A transient error on any recipient means their service may have stored
                    // the message; do not treat the whole batch as definitively refused.
                    if refusal.as_ref().is_none_or(|prev| {
                        !Retry::of(prev).automatic() && Retry::of(&error).automatic()
                    }) {
                        refusal = Some(error);
                    }
                }
                _ => return Err(Error::ExecutionUnknown),
            }
        }
        if missed.len() == self.recipients.len() {
            return Ok(refusal);
        }
        self.missed = missed;
        self.reply = Some(result);
        self.accepted = true;
        Ok(refusal.filter(|error| Retry::of(error).automatic()))
    }

    /// Keep the confirmed deliveries here. Only the unanswered accounts need
    /// another attempt, with the same body, envelopes and delivery dedup key.
    fn split_unanswered(&mut self) -> Result<Self> {
        let mut pending = BTreeSet::new();
        self.missed.retain(|(account, code)| {
            if Retry::of_code(code).automatic() {
                pending.insert(account.clone());
                false
            } else {
                true
            }
        });
        let mut payload = self.payload.take();
        let rows = payload["recipients"]
            .as_array_mut()
            .ok_or(Error::IntegrityFailed)?;
        rows.retain(|row| {
            row["recipient"]
                .as_str()
                .is_some_and(|id| pending.contains(id))
        });
        let recipients = self
            .recipients
            .extract_if(.., |id| pending.contains(id))
            .collect();
        Ok(Self {
            attempted: true,
            ..Self::new(recipients, false, payload)
        })
    }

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

    /// Record a failure and when, if ever, the queue tries again by itself.
    fn failed(&mut self, error: &Error, now: u64) {
        let retry = Retry::of(error);
        let next = if retry == Retry::Login {
            "waiting_login"
        } else if !retry.automatic() {
            "action_required"
        } else if self.submitted {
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
        self.error = Some(crate::error_code(error));
        self.attempts = self.attempts.saturating_add(1);
        self.retry_at = now.saturating_add(retry.delay(self.attempts));
    }

    fn pin(&self, account: &str) -> Option<&String> {
        self.pins.get(account).or(self.pinned_handle.as_ref())
    }

    /// What a pass may do with it. A message the owner sent themself goes out again
    /// when they ask or when automatic sending is on. Its receipt is always looked for.
    fn submit(&self, automation: MailAutomation, requests: &Requests) -> Option<Submit> {
        let named = requests.named(&self.id);
        if automation.send && (named || requests.automatic()) || self.online && named {
            return Some(Submit::Queued);
        }
        (self.online && self.submitted && requests.automatic()).then_some(Submit::Receipts)
    }

    /// The queue may work on it without asking the owner.
    fn runnable(&self) -> bool {
        matches!(
            self.state.as_str(),
            "queued"
                | "prepared"
                | "retry_wait"
                | "submitting"
                | "outcome_unknown"
                | "waiting_login"
        )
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
            // The app closed while the composer waited.
            || (self.online && matches!(self.state.as_str(), "prepared" | "submitting"))
    }

    fn can_cancel(&self) -> bool {
        !self.submitted
            && matches!(
                self.effective_state(),
                "queued" | "retry_wait" | "action_required" | "waiting_login" | "prepared"
            )
    }

    fn can_edit(&self) -> bool {
        !self.sealed_only
            && ((self.can_cancel()
                && matches!(
                    self.state.as_str(),
                    "action_required" | "paused" | "waiting_login" | "retry_wait"
                ))
                || self.effective_state() == "rejected")
    }

    /// Give up on a message that may have left. It never claims a cancellation.
    fn can_dismiss(&self) -> bool {
        self.submitted
    }

    /// Only an unresolved submission can be recorded as sent by the owner.
    fn can_settle(&self) -> bool {
        self.submitted && !matches!(self.effective_state(), "rejected" | "partial_success")
    }

    fn summary(&self) -> Json {
        json!({"id":self.id,"subject":self.input.subject,"to":self.input.to,
            "created_at":self.created_at,"state":self.state,"paused_from":self.paused_from,"error":self.error,"retry_at":self.retry_at,
            "can_resume":self.can_resume(), "can_pause":self.can_pause(),
            "can_cancel":self.can_cancel(), "can_edit":self.can_edit(),
            "can_dismiss":self.can_dismiss(), "can_settle":self.can_settle()})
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
        if let Some(Receipt::Dated(old, id, _) | Receipt::Undated(old, id)) =
            self.workspace.private(self.keys()?, &receipt)?
        {
            ensure(digest == old, Error::IdempotencyConflict)?;
            return Ok(json!({"id":id,"queued":true}));
        }
        ensure(self.mail_automation()?.send, Error::Forbidden)?;
        ensure(canonical(&input).len() <= MAX_DRAFT, too_large())?;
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
            count < MAX_JOBS as u64
                && bytes + store.sealed_usage(PREPARED)?.1 + store.sealed_usage(PREPARED_BODY)?.1
                    < 128 * 1024 * 1024,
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
        let now = now_ms();
        let job = Job {
            id: id.clone(),
            input,
            accounts,
            pinned_handle,
            paused_from: None,
            created_at: now,
            state: "queued".into(),
            retry_at: 0,
            attempts: 0,
            submitted: false,
            error: None,
            online: false,
            sealed_only: false,
            pins: BTreeMap::new(),
        };
        self.workspace.store.atomic(|_| {
            job.save(self)?;
            self.consume_editor(revision, &editor)?;
            self.workspace
                .put_private(self.keys()?, &receipt, &(digest, &id, now))?;
            self.prune_receipts(revision, now)?;
            self.mail.delivery.request(&id);
            Ok(json!({"id":id,"queued":true}))
        })
    }

    /// Pending owner messages. Never send bodies or BCC lists in invalidations.
    pub fn email_outbox(&self) -> Result<Json> {
        let mut rows = Vec::new();
        for name in self.workspace.store.sealed_keys(JOB)? {
            let id = &name[JOB.len()..];
            // The open composer shows its progress.
            if self.mail.is_online(id) {
                continue;
            }
            rows.push(match Job::load(self, id) {
                Ok(job) => job.summary(),
                // Show a damaged record so it can be removed; the others stay usable.
                Err(error) if unreadable(&error) => json!({"id":id,"subject":"","to":[],
                    "created_at":0,"state":"action_required","error":"INTEGRITY_FAILED","retry_at":0,
                    "can_resume":false,"can_cancel":false,"can_edit":false,
                    "can_dismiss":true,"can_settle":false}),
                Err(error) => return Err(error),
            });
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
        let prepared = Prepared::load(self, id)?;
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
            json!({"to":input.to.join(", "), "cc":input.cc.join(", "), "bcc":input.bcc.join(", "),
            "from_address":input.from_address, "subject":input.subject,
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
            self.consume_editor(revision, &editor)?;
            self.forget_mail_job(id)
        })
    }

    /// Apply the owner's decision to a waiting message or mark. None of them
    /// implies that an attempted delivery was cancelled: `dismiss` only stops
    /// asking about it and `sent` keeps the Sent copy the owner vouches for.
    pub fn mail_job_action(&self, id: &str, action: &str) -> Result<()> {
        if id.starts_with("mark:") {
            ensure_valid(
                matches!(action, "keep_remote" | "retry_change"),
                "mark action",
            )?;
            return self.resolve_mark(id, action == "retry_change");
        }
        let mut job = match Job::load(self, id) {
            Err(error) if action == "dismiss" && unreadable(&error) => {
                return self.forget_mail_job(id);
            }
            job => job?,
        };
        match action {
            "pause" => {
                ensure(job.can_pause(), Error::Forbidden)?;
                job.paused_from = Some(std::mem::replace(&mut job.state, "paused".into()));
                job.save(self)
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
                job.save(self)?;
                self.mail.delivery.request(id);
                Ok(())
            }
            "dismiss" => {
                ensure(job.can_dismiss(), Error::Forbidden)?;
                self.forget_mail_job(id)
            }
            "sent" => {
                ensure(job.can_settle(), Error::Forbidden)?;
                let mut prepared = Prepared::load(self, id)?.ok_or(Error::NotFound)?;
                self.workspace.store.atomic(|_| {
                    prepared.store_sent(self, id)?;
                    self.forget_mail_job(id)
                })
            }
            _ => Err(dmsg_types::invalid("mail job action")),
        }
    }

    fn forget_mail_job(&self, id: &str) -> Result<()> {
        validate_email_id(id)?;
        self.workspace.store.atomic(|_| {
            for prefix in [PREPARED, PREPARED_BODY, JOB] {
                self.workspace.delete_private(&format!("{prefix}{id}"))?;
            }
            Ok(())
        })
    }

    pub(in crate::email) fn retry_jobs_early(&self, cause: RetryCause) -> Result<()> {
        for (_, mut job) in self.workspace.readable::<Job>(self.keys()?, JOB)? {
            if job.retry_at > 0
                && job.runnable()
                && job
                    .error
                    .as_deref()
                    .is_some_and(|code| Retry::of_code(code).early(cause))
            {
                job.retry_at = 0;
                job.save(self)?;
            }
        }
        Ok(())
    }

    /// Cancellation is only possible before any submission may have reached a relay.
    pub fn cancel_queued_email(&self, id: &str) -> Result<()> {
        let job = Job::load(self, id)?;
        ensure(!job.submitted, Error::ExecutionUnknown)?;
        ensure(job.can_cancel(), Error::Forbidden)?;
        if let Some(p) = Prepared::load(self, id)? {
            ensure(
                !p.batches.iter().any(|b| b.attempted),
                Error::ExecutionUnknown,
            )?;
        }
        self.forget_mail_job(id)
    }

    /// Consumed revisions only matter while a lost reply can still be retried.
    fn prune_receipts(&self, keep: u64, now: u64) -> Result<()> {
        let keys = self.keys()?;
        for name in self.workspace.store.sealed_keys(RECEIPT)? {
            let revision = name[RECEIPT.len()..].parse::<u64>().unwrap_or(0);
            // Records written before receipts were dated count from now.
            let at = match self.workspace.private::<Receipt>(keys, &name) {
                Ok(Some(Receipt::Dated(_, _, at))) => at,
                Ok(Some(Receipt::Undated(digest, id))) => {
                    self.workspace
                        .put_private(keys, &name, &Receipt::Dated(digest, id, now))?;
                    continue;
                }
                Ok(None) => continue,
                Err(error) if unreadable(&error) => 0,
                Err(error) => return Err(error),
            };
            if revision != keep && at.saturating_add(RECEIPT_MS) <= now {
                self.workspace.delete_private(&name)?;
            }
        }
        Ok(())
    }
}

impl Prepared {
    fn load(c: &Client, id: &str) -> Result<Option<Self>> {
        c.workspace
            .private_bounded(c.keys()?, &format!("{PREPARED}{id}"), MAX_PREPARED)
    }

    fn save(&self, c: &Client, id: &str) -> Result<()> {
        c.workspace
            .put_private_bounded(c.keys()?, &format!("{PREPARED}{id}"), self, MAX_PREPARED)
    }

    /// Keep the Sent copy. Doing it again changes nothing.
    fn store_sent(&mut self, c: &Client, id: &str) -> Result<()> {
        if let Some(body) =
            c.workspace
                .private_bounded(c.keys()?, &format!("{PREPARED_BODY}{id}"), MAX_PREPARED)?
        {
            self.sent.body = body;
        }
        let outbound: Vec<String> = self
            .batches
            .iter()
            .filter(|b| b.external && b.accepted)
            .map(|b| hex::encode(*b.request_id))
            .collect();
        self.sent.store(c, &outbound).map(|_| ())
    }
}

/// An approved composition of the online composer, checked against its
/// recipients a moment ago.
pub(super) struct Approved {
    pub(super) input: ComposeEmailInput,
    /// What the owner typed for each account, with its history reset.
    pub(super) accounts: BTreeMap<String, (String, Option<u64>)>,
    pub(super) pins: BTreeMap<String, String>,
}

/// Seal every batch before the first one leaves.
pub(super) fn prepare(
    c: &Client,
    id: &str,
    approved: Option<Approved>,
    mut sent: SentCopy,
    internal: Option<Json>,
    external: Vec<(Vec<String>, Json)>,
) -> Result<()> {
    let mut job = match approved {
        // No room check here: the owner is waiting, and what is stuck in the
        // outbox must not keep new mail from leaving.
        Some(approved) => Job::online(id, approved),
        None => {
            let job = Job::load(c, id)?;
            ensure(
                job.state != "paused" && c.mail_automation()?.send,
                Error::Pending,
            )?;
            job
        }
    };
    let mut batches = Vec::new();
    if let Some(payload) = internal {
        // One request carries one body to all of them.
        let recipients = payload["recipients"]
            .as_array()
            .ok_or(Error::IntegrityFailed)?
            .iter()
            .map(|row| {
                let recipient = row["recipient"].as_str().ok_or(Error::IntegrityFailed)?;
                ensure(
                    job.accounts
                        .values()
                        .any(|(account, _)| account == recipient),
                    Error::Forbidden,
                )?;
                Ok(recipient.to_string())
            })
            .collect::<Result<Vec<_>>>()?;
        batches.push(Batch::new(recipients, false, payload));
    }
    for (recipients, payload) in external {
        batches.push(Batch::new(recipients, true, payload));
    }
    ensure(!batches.is_empty(), Error::IntegrityFailed)?;
    let body = std::mem::take(&mut sent.body);
    let p = Prepared { sent, batches };
    job.state = "prepared".into();
    c.workspace.store.atomic(|_| {
        c.workspace.put_private_bounded(
            c.keys()?,
            &format!("{PREPARED_BODY}{id}"),
            &body,
            MAX_PREPARED,
        )?;
        p.save(c, id)?;
        job.save(c)
    })
}

impl Job {
    fn online(id: &str, approved: Approved) -> Self {
        let Approved {
            mut input,
            accounts,
            pins,
        } = approved;
        let mut sealed_only = !input.attachments.is_empty()
            || !input.cloud_attachments.is_empty()
            || !input.structured_parts.is_empty();
        input.structured_parts.clear();
        // The sealed copy holds the text as well; a second one must stay small.
        if input.text.len() + input.html.as_ref().map_or(0, String::len) > MAX_DRAFT / 2 {
            sealed_only = true;
            input.text.clear();
            input.html = None;
        }
        Self {
            id: id.into(),
            input,
            accounts,
            pins,
            pinned_handle: None,
            paused_from: None,
            created_at: now_ms(),
            state: "prepared".into(),
            retry_at: 0,
            attempts: 0,
            submitted: false,
            error: None,
            online: true,
            sealed_only,
        }
    }
}

pub(super) fn check_before_upload(
    c: &Client,
    id: &str,
    account: &str,
    pin: Option<&String>,
    reset: Option<u64>,
    report: &ContactSafetyReport,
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
        reason(HANDLE_CHANGED),
    )?;
    let (_, generation) = job
        .accounts
        .values()
        .find(|(target, _)| target == account)
        .ok_or(Error::Forbidden)?;
    ensure(
        generation.is_none_or(|expected| reset.unwrap_or_default() == expected),
        reason(RESET),
    )?;
    recipient_verdict(report, false)
}

/// Why a queued message waits for the owner. The outbox names the reason
/// instead of a bare conflict; see [`crate::error_code`].
const HANDLE_CHANGED: &str = "EMAIL_RECIPIENT_HANDLE_CHANGED";
const RESET: &str = "EMAIL_RECIPIENT_RESET";
const BLOCKED: &str = "EMAIL_RECIPIENT_BLOCKED";
const PLAN_CHANGED: &str = "EMAIL_RECIPIENT_PLAN_CHANGED";
/// The relay sends nothing outside for this account or address now: a used up
/// limit, a plan or a suspension. No recipient decided it.
const OUTBOUND_REFUSED: &str = "EMAIL_OUTBOUND_REFUSED";

/// A pinned @handle that no longer names the account it was pinned to.
pub(super) fn handle_changed() -> Error {
    reason(HANDLE_CHANGED)
}

fn reason(code: &str) -> Error {
    Error::InvalidInput(code.into())
}

/// `confirmed` accepts a changed contact, never a blocked one.
pub(super) fn recipient_verdict(report: &ContactSafetyReport, confirmed: bool) -> Result<()> {
    ensure(!report.blocked, reason(BLOCKED))?;
    match report.warnings.first().filter(|_| !confirmed) {
        None => Ok(()),
        Some(ContactSafetyWarning::HandleTransferred { .. }) => Err(reason(HANDLE_CHANGED)),
        Some(ContactSafetyWarning::ContentRootReset { .. }) => Err(reason(RESET)),
    }
}

/// A sealed batch still needs the same contact checks as an online send.
/// Keep the observed name and owner together across the remaining network reads.
struct RecipientCheck {
    account: String,
    handle: Option<(String, String)>,
    reset: Option<u64>,
    /// The message key for a mail key published since the batch was sealed.
    renewed: Option<(u64, String)>,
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
                    .pin(&self.account)
                    .is_none_or(|saved| Some(saved) == observed),
            reason(HANDLE_CHANGED),
        )?;
        let owner = self.handle.as_ref().map(|(_, owner)| owner.as_str());
        let report = c.check_contact_safety(&self.account, owner, self.reset)?;
        recipient_verdict(&report, job.input.confirm_safety_warnings)
    }
}

/// Check a batch again that waited, and seal its message key anew for each
/// recipient whose mail key changed meanwhile.
async fn verify_targets<H: Hold>(
    h: &Unlocked<'_, H>,
    job: &Job,
    prepared: &Prepared,
    batch: &Batch,
) -> Result<Vec<RecipientCheck>> {
    let current = plan_email_send(h, &job.input).await?;
    ensure(
        job.input.delivery_plan_id.as_ref() == Some(&current.delivery_plan_id)
            && current.conflicted_pqmail.is_empty()
            && current.expired_pqmail.is_empty(),
        reason(PLAN_CHANGED),
    )?;
    if batch.external {
        return Ok(Vec::new());
    }
    let ids = batch
        .recipients
        .iter()
        .map(|account| parse_account_recipient(account).ok_or(Error::IntegrityFailed))
        .collect::<Result<Vec<_>>>()?;
    let peers: BTreeMap<AccountId, crate::account::Security> =
        peers_security(h, &ids).await?.into_iter().collect();
    let relay = h.with(|c| Ok(c.relay())).await?;
    let mek: [u8; 32] = prepared
        .sent
        .meta
        .mek
        .as_slice()
        .try_into()
        .map_err(|_| Error::IntegrityFailed)?;
    let mek = Zeroizing::new(mek);
    let mut checks = Vec::with_capacity(ids.len());
    for (index, (account, id)) in batch.recipients.iter().zip(ids).enumerate() {
        let (_, generation) = job
            .accounts
            .values()
            .find(|(target, _)| target == account)
            .ok_or(Error::IntegrityFailed)?;
        let pin = h
            .with(|c| {
                Ok(c.contact_find_by_account(account)?
                    .and_then(|e| e.record.dmsg?.pinned_handle))
            })
            .await?;
        let handle = if let Some(pin) = pin {
            let owner = crate::handle::resolve(h, &pin)
                .await?
                .ok_or_else(|| reason(HANDLE_CHANGED))?
                .owner_account;
            Some((pin, owner.to_string()))
        } else {
            None
        };
        let security = peers.get(&id).ok_or(Error::Forbidden)?;
        let reset = security
            .pq
            .as_ref()
            .and_then(|s| s.content_root_reset_generation);
        ensure(
            generation.is_none_or(|expected| reset.unwrap_or_default() == expected),
            reason(RESET),
        )?;
        let row = &batch.payload["recipients"][index];
        ensure(row["recipient"] == *account, Error::IntegrityFailed)?;
        let descriptor = public_email_key(&relay, &id)
            .await?
            .ok_or(Error::RekeyRequired)?;
        let verified = verified_public_key(&descriptor, security)?;
        let next = verified.payload.email_key_gen;
        let renewed = (row["email_key_gen"] != next)
            .then(|| {
                Client::wrap_email_mek(
                    &verified.payload.email_xwing_pub,
                    account,
                    &job.id,
                    next,
                    &mek,
                )
                .map(|wrapped| (next, wrapped))
            })
            .transpose()?;
        checks.push(RecipientCheck {
            account: account.clone(),
            handle,
            reset,
            renewed,
        });
    }
    Ok(checks)
}

/// The relay answered that it did not take the command. A lost, unreadable or
/// unavailable answer can follow acceptance.
fn refused_outright(error: &Error) -> bool {
    crate::transport::retry_after(error).is_some()
        || match error {
            Error::InvalidInput(reason) => reason != "RESPONSE_TOO_LARGE",
            Error::NotFound
            | Error::Forbidden
            | Error::QuotaExceeded
            | Error::RekeyRequired
            | Error::PolicyStale
            | Error::AuthRequired
            | Error::DeviceNotApproved
            | Error::FeeBlocked
            | Error::MembershipStale => true,
            _ => false,
        }
}

/// What a pass over one sealed message came to.
#[derive(Default)]
struct Outcome {
    progressed: bool,
    /// Every batch, once each has an answer.
    settled: Option<Prepared>,
    /// Why the first refused batch was refused.
    refusal: Option<Error>,
}

/// What a delivery may do about a batch that has no answer yet.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Submit {
    /// Send it. The composer checked its recipients in this same call.
    Checked,
    /// Check its recipients again and send it.
    Queued,
    /// Only look for the receipt of an earlier attempt.
    Receipts,
}

/// Submit what is left of a sealed message. An error means that some batch has
/// no answer yet.
async fn deliver<H: Hold>(h: &Unlocked<'_, H>, job: &Job, submit: Submit) -> Result<Outcome> {
    let id = &job.id;
    let read = |c: &mut Client| Prepared::load(c, id);
    let mut outcome = Outcome::default();
    let mut prepared = if let Some(p) = h.with(read).await? {
        p
    } else {
        // A job that might already have reached the relay must never be encrypted afresh.
        ensure(
            !job.submitted
                && !job.online
                && matches!(
                    job.state.as_str(),
                    "queued" | "retry_wait" | "waiting_login"
                ),
            Error::IntegrityFailed,
        )?;
        // The queue takes no files that need a share link.
        let mut shares = Vec::new();
        let sealing = send_email_inner(h, job.input.clone(), Mode::Queued(id), &mut shares);
        match Box::pin(sealing).await {
            Ok(_) => {}
            // Paused or switched off meanwhile.
            Err(Error::Pending) => return Ok(outcome),
            Err(error) => return Err(error),
        }
        h.with(read).await?.ok_or(Error::IntegrityFailed)?
    };
    let mut waiting: Option<Error> = None;
    for i in 0..prepared.batches.len() {
        let batch = &prepared.batches[i];
        if batch.settled() {
            continue;
        }
        let fresh = !batch.attempted;
        let mut receipt = None;
        if batch.external && batch.attempted {
            match h
                .get(&format!(
                    "/v1/inboxes/{}/outbound-receipts/{}",
                    h.account,
                    hex::encode(*batch.request_id)
                ))
                .await
            {
                Ok(found) => receipt = Some(Ok(found)),
                // The relay keeps every request it hands to a provider, so this
                // one never went out. It refuses the same request ID twice.
                Err(Error::NotFound)
                    if within_dedup_replay_window(prepared.sent.meta.date_ms, now_ms()) =>
                {
                    if submit == Submit::Receipts {
                        receipt = Some(Err(Error::ExecutionUnknown));
                    }
                }
                Err(Error::NotFound) => receipt = Some(Err(Error::Expired)),
                Err(error) => receipt = Some(Err(error)),
            }
        }
        let failure = if let Some(receipt) = receipt {
            match receipt {
                Ok(receipt) => {
                    prepared.took_external(i, receipt);
                    None
                }
                Err(error) => Some(error),
            }
        } else if submit == Submit::Receipts {
            // Internal or unattempted batches have no external receipt to poll.
            continue;
        } else {
            batch.check_window(prepared.sent.meta.date_ms, now_ms())?;
            let checks = if submit == Submit::Checked {
                Vec::new()
            } else {
                verify_targets(h, job, &prepared, batch).await?
            };
            // Warm evidence and finish local signing before recording a possible POST.
            // A paused/disabled job keeps its previous state if no request left.
            let (relay, request) = h
                .signed(|c| {
                    let mut current = Job::load(c, id)?;
                    if current.state == "paused" || !(job.online || c.mail_automation()?.send) {
                        return Ok(None);
                    }
                    let now = now_ms();
                    for check in &checks {
                        check.check_local(c, &current)?;
                    }
                    let b = &mut prepared.batches[i];
                    b.check_window(prepared.sent.meta.date_ms, now)?;
                    b.renew(&checks);
                    let (path, command) = if b.external {
                        ("/v1/emails/send-external", CMD_EMAIL_SEND_EXTERNAL)
                    } else {
                        ("/v1/emails/deliver", CMD_EMAIL_DELIVER)
                    };
                    let signed = c.signed_post(path, command, &b.payload, &b.request_id)?;
                    b.attempted = true;
                    current.state = "submitting".into();
                    current.submitted = true;
                    c.workspace.store.atomic(|_| {
                        prepared.save(c, id)?;
                        current.save(c)
                    })?;
                    Ok(Some(signed))
                })
                .await?;
            let Some(request) = request else {
                return Ok(outcome);
            };
            outcome.progressed = true;
            let external = prepared.batches[i].external;
            let answer = relay.send(request).await.map_err(|error| match error {
                Error::Forbidden | Error::QuotaExceeded if external => reason(OUTBOUND_REFUSED),
                error => error,
            });
            match answer {
                Ok(reply) if external => {
                    prepared.took_external(i, reply);
                    None
                }
                Ok(reply) => match prepared.batches[i].answered(id, reply) {
                    Ok(None) => None,
                    // An account's own service may be away after it stored the message.
                    // The relay did answer, so the other batches and messages still go.
                    Ok(Some(error)) if Retry::of(&error).automatic() => {
                        if prepared.batches[i].accepted {
                            let pending = prepared.batches[i].split_unanswered()?;
                            prepared.batches.push(pending);
                            h.with(|c| prepared.save(c, id)).await?;
                        }
                        Some(Error::ExecutionUnknown)
                    }
                    Ok(Some(error)) => {
                        prepared.refuse(i, error, &mut outcome);
                        None
                    }
                    Err(error) => Some(error),
                },
                Err(error) if fresh && refused_outright(&error) => {
                    if Retry::of(&error).automatic() {
                        // Nothing left: the message can still be changed or cancelled.
                        prepared.batches[i].attempted = false;
                        h.with(|c| {
                            let mut current = Job::load(c, id)?;
                            current.submitted = prepared.batches.iter().any(|b| b.attempted);
                            c.workspace.store.atomic(|_| {
                                prepared.save(c, id)?;
                                current.save(c)
                            })
                        })
                        .await?;
                        Some(error)
                    } else {
                        prepared.refuse(i, error, &mut outcome);
                        None
                    }
                }
                Err(error) => Some(error),
            }
        };
        match failure {
            Some(error) => {
                let stop = ends_pass(&error);
                waiting.get_or_insert(error);
                if stop {
                    break;
                }
            }
            None => {
                outcome.progressed = true;
                h.with(|c| prepared.save(c, id)).await?;
            }
        }
    }
    let open = prepared.batches.iter().any(|b| !b.settled());
    let any = prepared.batches.iter().any(|b| b.accepted);
    let complete = prepared
        .batches
        .iter()
        .all(|b| b.accepted && b.missed.is_empty());
    h.with(|c| {
        c.workspace.store.atomic(|_| {
            // A restart can find the final answer already saved but no Sent
            // copy yet. Finish the archive and consume the job atomically.
            if any && (outcome.progressed || !open) {
                // The archive lane owns the network write and its retry deadline.
                prepared.store_sent(c, id)?;
            }
            if open {
                return Ok(());
            }
            outcome.progressed = true;
            if complete {
                return c.forget_mail_job(id);
            }
            let Some(mut current) = c
                .workspace
                .private::<Job>(c.keys()?, &format!("{JOB}{id}"))?
            else {
                // The owner stopped asking about it while the reply was on its way.
                return c.forget_mail_job(id);
            };
            let verdict = if any { "partial_success" } else { "rejected" }.to_string();
            if current.state == "paused" {
                current.paused_from = Some(verdict);
            } else {
                current.state = verdict;
            }
            current.error = prepared.batches.iter().find_map(|b| {
                b.rejected
                    .clone()
                    .or_else(|| b.missed.first().map(|(_, code)| code.clone()))
            });
            current.save(c)
        })
    })
    .await?;
    if open {
        if submit == Submit::Receipts && waiting.is_none() {
            return Ok(outcome);
        }
        return Err(waiting.unwrap_or(Error::ExecutionUnknown));
    }
    outcome.settled = Some(prepared);
    Ok(outcome)
}

impl Batch {
    fn renew(&mut self, checks: &[RecipientCheck]) {
        for (index, check) in checks.iter().enumerate() {
            if let Some((generation, wrapped)) = &check.renewed {
                let row = &mut self.payload["recipients"][index];
                if row["wrapped_mek"] != **wrapped {
                    row["email_key_gen"] = json!(generation);
                    row["wrapped_mek"] = json!(wrapped);
                    // Another command. The recipients still know the message.
                    self.request_id = Hash::new(crate::crypto::random_id());
                }
            }
        }
    }
}

impl Prepared {
    fn took_external(&mut self, index: usize, reply: Json) {
        if self.sent.meta.message_id.is_none() {
            self.sent.meta.message_id = reply["message_id"].as_str().map(str::to_owned);
        }
        self.batches[index].accepted = true;
        self.batches[index].reply = Some(reply);
    }

    fn refuse(&mut self, index: usize, error: Error, outcome: &mut Outcome) {
        self.batches[index].rejected = Some(crate::error_code(&error));
        outcome.refusal.get_or_insert(error);
    }

    /// What the waiting composer learns about a message that went out.
    fn report(self, c: &Client, job: &Job) -> Result<Json> {
        // Name each refused recipient as the sender knows it: contact, public name, or what was typed.
        let undelivered = self
            .batches
            .iter()
            .flat_map(|b| {
                let refused = b
                    .rejected
                    .iter()
                    .flat_map(|code| b.recipients.iter().map(move |to| (to, code)));
                refused.chain(b.missed.iter().map(|(to, code)| (to, code)))
            })
            .map(|(recipient, code)| {
                let typed = job
                    .accounts
                    .iter()
                    .find(|(_, (account, _))| account == recipient)
                    .map(|(raw, _)| raw.as_str());
                let name = c
                    .resolve_display_name(recipient, typed)
                    .unwrap_or_else(|| recipient.clone());
                json!({"recipient": recipient, "name": name, "code": code})
            })
            .collect::<Vec<_>>();
        let (mut external, mut internal) = (Vec::new(), None);
        for batch in self.batches {
            match batch.reply {
                Some(reply) if batch.external => external.push(reply),
                Some(reply) => internal = Some(reply),
                None => {}
            }
        }
        Ok(json!({
            "email_id": job.id,
            "security_tier": self.sent.meta.security_tier,
            "pq_effective": self.sent.meta.pq_effective,
            "delivery": internal,
            "undelivered": undelivered,
            "external_delivery": match external.len() {
                0 => Json::Null,
                1 => external.remove(0),
                _ => Json::Array(external),
            },
            "message_id": self.sent.meta.message_id,
            "cloud_attachments": self.sent.body.cloud_attachments,
        }))
    }
}

/// Submit what the composer just sealed. A refusal is an error and leaves the
/// draft with the editor. A message that may have left stays in the outbox and
/// goes on from there with the same envelope.
pub(super) async fn deliver_online<H: Hold>(h: &Unlocked<'_, H>, id: &str) -> Result<Json> {
    let job = h.with(|c| Job::load(c, id)).await?;
    let result = Box::pin(deliver(h, &job, Submit::Checked)).await;
    h.with(|c| {
        let error = match result {
            Ok(Outcome {
                settled: Some(prepared),
                refusal,
                ..
            }) => {
                // It has been delivered or refused, whether or not its record goes.
                let _ = c.forget_mail_job(id);
                return match refusal {
                    Some(error) if !prepared.batches.iter().any(|b| b.accepted) => Err(error),
                    _ => prepared.report(c, &job),
                };
            }
            // Only a queued message can be paused before it leaves.
            Ok(_) => Error::IntegrityFailed,
            Err(error) => error,
        };
        let mut current = Job::load(c, id)?;
        if !current.submitted {
            c.forget_mail_job(id)?;
            return Err(error);
        }
        current.failed(&error, now_ms());
        current.save(c)?;
        Ok(json!({"email_id": id, "pending": true, "error": crate::error_code(&error)}))
    })
    .await
}

/// Oldest first. A damaged record is left to the outbox view.
fn pending_jobs(c: &Client) -> Result<Vec<Job>> {
    let mut jobs: Vec<Job> = c
        .workspace
        .readable(c.keys()?, JOB)?
        .into_iter()
        .map(|(_, job)| job)
        .collect();
    jobs.sort_unstable_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
    Ok(jobs)
}

pub(in crate::email) async fn drain<H: Hold>(
    h: &Unlocked<'_, H>,
    requests: &Requests,
) -> Result<MailPass> {
    let jobs = h.with(|c| pending_jobs(c)).await?;
    let mut pass = MailPass::default();
    for id in jobs.into_iter().map(|job| job.id) {
        let name = format!("{JOB}{id}");
        let Some((job, submit)) = h
            .with(|c| {
                // A waiting composer submits its message itself.
                if c.mail.is_online(&id) {
                    return Ok(None);
                }
                let automation = c.mail_automation()?;
                let job = c.workspace.private::<Job>(c.keys()?, &name)?;
                Ok(job
                    .filter(Job::runnable)
                    .and_then(|job| Some((job.submit(automation, requests)?, job)))
                    .map(|(submit, job)| (job, submit)))
            })
            .await?
        else {
            continue;
        };
        if job.retry_at > now_ms() {
            pass.wait(job.retry_at);
            continue;
        }
        match Box::pin(deliver(h, &job, submit)).await {
            Ok(outcome) => pass.changed |= outcome.progressed,
            Err(error) => {
                pass.changed = true;
                let retry_at = h
                    .with(|c| {
                        let Some(mut current) = c.workspace.private::<Job>(c.keys()?, &name)?
                        else {
                            c.forget_mail_job(&id)?;
                            return Ok(None);
                        };
                        ensure(current.id == id, Error::IntegrityFailed)?;
                        current.failed(&error, now_ms());
                        current.save(c)?;
                        Ok(current.runnable().then_some(current.retry_at))
                    })
                    .await?;
                if let Some(at) = retry_at {
                    pass.wait(at);
                    if ends_pass(&error) {
                        break;
                    }
                }
            }
        }
    }
    Ok(pass)
}

#[cfg(test)]
pub(in crate::email) fn expire_cooldowns(c: &Client) {
    for mut job in pending_jobs(c).unwrap() {
        job.retry_at = 0;
        job.save(c).unwrap();
    }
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
        assert_eq!(pending_jobs(&c).unwrap()[0].id, id);
        assert_eq!(c.mail_job_action(id, "resume"), Err(Error::Forbidden));
        let mut job = Job::load(&c, id).unwrap();
        job.state = "submitting".into();
        job.submitted = true;
        job.save(&c).unwrap();
        assert_eq!(c.mail_job_action(id, "resume"), Err(Error::Forbidden));
        c.mail_job_action(id, "pause").unwrap();
        c.set_mail_automation("send", false).unwrap();
        assert_eq!(
            check_before_upload(&c, id, &to, None, None, &Default::default()),
            Err(Error::Pending)
        );
        let mut paused = Job::load(&c, id).unwrap();
        let err = Error::Unavailable("busy: 42000".into());
        paused.failed(&err, 100);
        paused.save(&c).unwrap();
        assert_eq!(paused.state, "paused");
        assert_eq!(paused.paused_from.as_deref(), Some("outcome_unknown"));
        assert_eq!(paused.error.as_deref(), Some("SYNC_BUSY"));
        c.mail_job_action(id, "resume").unwrap();
        let mut resumed = Job::load(&c, id).unwrap();
        assert_eq!(resumed.retry_at, 42100);
        resumed.failed(&Error::Expired, 120);
        assert_eq!(resumed.state, "action_required");
        assert!(!resumed.can_cancel() && !resumed.can_edit());
        assert_eq!(c.queued_email_draft(id), Err(Error::ExecutionUnknown));
        resumed.state = "rejected".into();
        resumed.save(&c).unwrap();
        assert!(!resumed.can_pause());
        assert_eq!(c.mail_job_action(id, "pause"), Err(Error::Forbidden));
    }

    #[tokio::test]
    async fn a_delivered_messages_sent_copy_does_not_wait_for_body_downloads() {
        use axum::{Router, http::Uri, routing::any};

        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        c.set_mail_automation("send", true).unwrap();
        c.save_email_editor_checkpoint(1, r#"{"version":1,"active":"a","drafts":{"a":{}}}"#)
            .unwrap();
        let input = json!({"to":[account],"subject":"queued offline","text":"test"});
        let receipt = c
            .queue_email(serde_json::from_value(input).unwrap(), "a", 1)
            .unwrap();
        // The relay accepted the message, and this device missed the reply.
        let id = receipt["id"].as_str().unwrap();
        let mut job = Job::load(&c, id).unwrap();
        job.state = "outcome_unknown".into();
        job.submitted = true;
        job.save(&c).unwrap();
        let prepared = Prepared {
            sent: SentCopy {
                meta: SentMeta {
                    v: 1,
                    email_id: id.into(),
                    date_ms: now_ms(),
                    from: "me".into(),
                    to: vec![account.clone()],
                    cc: Vec::new(),
                    bcc: Vec::new(),
                    subject: "queued offline".into(),
                    snippet: "test".into(),
                    mek: ByteBuf::from(vec![1; 32]),
                    upload_id: None,
                    bytes: 4,
                    security_tier: EmailSecurityTier::DmsgE2eePq.as_str().into(),
                    pq_effective: true,
                    message_id: None,
                    in_reply_to: None,
                    thread_id: None,
                    has_attachments: false,
                    inline_ciphertext: None,
                },
                body: CachedEmailBody {
                    text: "test".into(),
                    ..Default::default()
                },
                post_quantum_signed: false,
                wire_format: None,
            },
            batches: vec![Batch {
                attempted: true,
                ..Batch::new(vec![account.clone()], true, Json::Null)
            }],
        };
        c.workspace
            .put_private_bounded(
                c.keys().unwrap(),
                &format!("{PREPARED}{id}"),
                &prepared,
                MAX_PREPARED,
            )
            .unwrap();
        let waiting = "77".repeat(32);
        let mut item = crate::email::tests::sample_email(&account, &waiting, "inbox", false);
        item.body_cached = false;
        item.upload_id = Some("88".repeat(32));
        c.save_cached_email(&item).unwrap();
        c.want_email_body(&waiting, now_ms(), 64).unwrap();

        // The body stays on its way until the relay has the Sent copy.
        let (stored, copy) = tokio::sync::watch::channel(false);
        let stored = std::sync::Arc::new(stored);
        let relay = Router::new().fallback(any(move |uri: Uri| {
            let (stored, mut copy) = (stored.clone(), copy.clone());
            async move {
                let path = uri.path();
                if path.ends_with("/download") {
                    copy.wait_for(|stored| *stored).await.unwrap();
                    let error = json!({"code":"NOT_FOUND","message":"fixture"});
                    return axum::Json(json!({"ok":false,"error":error}));
                }
                if path.ends_with("/emails-sent") {
                    stored.send_replace(true);
                } else {
                    assert!(path.contains("/outbound-receipts/"), "{path}");
                }
                axum::Json(json!({"ok":true,"data":{"message_id":"<1@example.test>"}}))
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        crate::testing::relay_to(&mut c, &origin);
        crate::testing::warm(&mut c);
        let server = tokio::spawn(async move { axum::serve(listener, relay).await.unwrap() });

        let hold = c.hold();
        let pass = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            crate::email::run_mail(&hold, true),
        )
        .await
        .expect("the Sent copy waited for the body")
        .unwrap();
        server.abort();
        assert!(pass.changed);
        for prefix in [JOB, PREPARED, EMAIL_SENT_JOB_PREFIX] {
            assert!(c.workspace.store.sealed_keys(prefix).unwrap().is_empty());
        }
    }

    #[test]
    fn an_unanswered_or_damaged_job_can_be_put_away_without_touching_the_others() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let to = c.account().unwrap().id.to_string();
        c.set_mail_automation("send", true).unwrap();
        let mut ids = Vec::new();
        for revision in [1, 3, 5] {
            c.save_email_editor_checkpoint(revision, r#"{"version":1,"drafts":{"a":{}}}"#)
                .unwrap();
            let input = json!({"to":[to],"subject":revision.to_string(),"text":"test"});
            let receipt = c
                .queue_email(serde_json::from_value(input).unwrap(), "a", revision)
                .unwrap();
            ids.push(receipt["id"].as_str().unwrap().to_string());
        }
        let mut job = Job::load(&c, &ids[0]).unwrap();
        job.submitted = true;
        for _ in 0..3 {
            job.failed(&Error::ExecutionUnknown, 100);
        }
        job.save(&c).unwrap();
        c.workspace
            .store
            .set_sealed(&format!("{JOB}{}", ids[1]), "damaged")
            .unwrap();

        let rows = c.email_outbox().unwrap();
        let row = |id: &str| {
            let rows = rows.as_array().unwrap();
            rows.iter().find(|row| row["id"] == id).unwrap().clone()
        };
        assert_eq!(row(&ids[0])["can_dismiss"], true);
        assert_eq!(row(&ids[0])["can_cancel"], false);
        assert_eq!(row(&ids[1])["error"], "INTEGRITY_FAILED");
        assert_eq!(row(&ids[2])["can_dismiss"], false);
        assert_eq!(pending_jobs(&c).unwrap().len(), 2);

        assert_eq!(c.cancel_queued_email(&ids[0]), Err(Error::ExecutionUnknown));
        assert_eq!(c.mail_job_action(&ids[2], "dismiss"), Err(Error::Forbidden));
        // Nothing prepared to keep as sent.
        assert_eq!(c.mail_job_action(&ids[0], "sent"), Err(Error::NotFound));
        c.mail_job_action(&ids[0], "dismiss").unwrap();
        c.mail_job_action(&ids[1], "dismiss").unwrap();
        let left = c.email_outbox().unwrap();
        assert_eq!(left.as_array().unwrap().len(), 1);
        assert_eq!(left[0]["id"], ids[2]);
    }

    #[test]
    fn old_receipts_are_pruned_once_their_reply_can_no_longer_matter() {
        let dir = crate::testing::TempDir::new();
        let c = crate::testing::unlocked(&dir.0, false, None);
        let keys = c.keys().unwrap();
        let put = |revision: u64, receipt: &Receipt| {
            c.workspace
                .put_private(keys, &format!("{RECEIPT}{revision}"), receipt)
                .unwrap();
        };
        let digest = Hash::new([7; 32]);
        let now = RECEIPT_MS * 2;
        put(1, &Receipt::Undated(digest, "a".into()));
        put(2, &Receipt::Dated(digest, "b".into(), 1));
        put(3, &Receipt::Dated(digest, "c".into(), 1));
        let left = || c.workspace.store.sealed_keys(RECEIPT).unwrap();
        c.prune_receipts(3, now).unwrap();
        assert_eq!(left(), [format!("{RECEIPT}1"), format!("{RECEIPT}3")]);
        c.prune_receipts(3, now + RECEIPT_MS).unwrap();
        assert_eq!(left(), [format!("{RECEIPT}3")]);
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
        c.workspace.delete_private("email-editor:v2").unwrap();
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
            renewed: None,
        };
        let checked = observed("alice", account);
        checked.check_local(&c, &job).unwrap();
        assert_eq!(
            observed("alice", other).check_local(&c, &job),
            Err(reason(HANDLE_CHANGED))
        );

        // Old envelopes lack the pin. They still have to verify the current contact.
        let mut legacy = json!(job);
        legacy.as_object_mut().unwrap().remove("pinned_handle");
        let legacy: Job = serde_json::from_value(legacy).unwrap();
        assert_eq!(
            observed("alice", other).check_local(&c, &legacy),
            Err(reason(HANDLE_CHANGED))
        );
        c.contact_upsert(Some(&entry.id), Some(&entry.revision), contact("@Betty"))
            .unwrap();
        // A local edit during resolution invalidates the result. A subsequent pass must
        // not silently adopt the new name for the original queued operation either.
        assert_eq!(checked.check_local(&c, &job), Err(reason(HANDLE_CHANGED)));
        assert_eq!(
            observed("betty", account).check_local(&c, &job),
            Err(reason(HANDLE_CHANGED))
        );
        assert!(job.summary()["can_cancel"].as_bool().unwrap());
    }

    #[test]
    fn first_attempt_and_login_recovery_do_not_reset_replay_safety() {
        let mut batch = Batch::new(Vec::new(), false, Json::Null);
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
            job.failed(&Error::AuthRequired, 1);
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

    #[test]
    fn mixed_internal_refusal_and_transient_failure_keeps_the_batch_uncertain() {
        let mut batch = Batch::new(vec!["a".into(), "b".into()], false, Json::Null);
        let reply = json!({
            "results": [
                {"recipient": "a", "ok": false, "code": "FORBIDDEN", "message": "blocked"},
                {"recipient": "b", "ok": false, "code": "UNAVAILABLE", "message": "timeout"}
            ]
        });
        let err = batch.answered("id", reply).unwrap().unwrap();
        assert!(Retry::of(&err).automatic(), "{err:?}");
        assert!(!batch.accepted);
    }

    #[test]
    fn mixed_internal_delivery_retries_only_the_unanswered_recipient() {
        let payload = json!({
            "email_id":"id", "dedup_key":"same", "source_upload_id":"upload",
            "recipients":[{"recipient":"a"},{"recipient":"b","wrapped_mek":"b-key"},{"recipient":"c"}]
        });
        let mut batch = Batch::new(vec!["a".into(), "b".into(), "c".into()], false, payload);
        let reply = json!({"results":[
            {"recipient":"a","ok":true,"email_id":"id"},
            {"recipient":"b","ok":false,"code":"UNAVAILABLE"},
            {"recipient":"c","ok":false,"code":"FORBIDDEN"}
        ]});
        let error = batch.answered("id", reply).unwrap().unwrap();
        assert!(Retry::of(&error).automatic());
        let retry = batch.split_unanswered().unwrap();
        assert!(batch.accepted);
        assert_eq!(batch.recipients, ["a", "c"]);
        assert_eq!(batch.missed, [("c".into(), "FORBIDDEN".into())]);
        assert!(retry.attempted && !retry.settled());
        assert_eq!(retry.recipients, ["b"]);
        assert_eq!(
            retry.payload,
            json!({
                "email_id":"id", "dedup_key":"same", "source_upload_id":"upload",
                "recipients":[{"recipient":"b","wrapped_mek":"b-key"}]
            })
        );
    }

    #[tokio::test]
    async fn an_account_without_an_answer_does_not_hold_back_external_mail() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let id = "ab".repeat(32);
        let outside = "bob@example.test";
        let to = [account.as_str(), "away", outside];
        let approved = Approved {
            input: serde_json::from_value(json!({"to":to,"subject":"test","text":"body"})).unwrap(),
            accounts: [&account, "away"]
                .map(|to| (to.to_owned(), (to.to_owned(), None)))
                .into(),
            pins: BTreeMap::new(),
        };
        let internal = json!({"recipients":[{"recipient":account},{"recipient":"away"}]});
        prepare(
            &c,
            &id,
            Some(approved),
            make_sent(&account, &id, now_ms()),
            Some(internal),
            vec![(vec![outside.into()], json!({}))],
        )
        .unwrap();
        // The owner sends by hand: nothing here goes out later by itself.
        assert!(!c.mail_automation().unwrap().send);
        let partly = json!({"ok":true,"data":{"results":[
            {"recipient":account,"ok":true,"email_id":id},
            {"recipient":"away","ok":false,"code":"UNAVAILABLE","message":"Delivery failed"}
        ]}});
        let taken = json!({"ok":true,"data":{"message_id":"<out@example.test>"}});
        let server = crate::testing::scripted_relay(
            &mut c,
            vec![
                ("POST", "/v1/emails/deliver".into(), Some(partly)),
                ("POST", "/v1/emails/send-external".into(), Some(taken)),
            ],
        )
        .await;
        let hold = c.hold();
        let h = Unlocked::new(&hold).await.unwrap();
        let reply = deliver_online(&h, &id).await.unwrap();
        assert_eq!(reply["pending"], true, "{reply}");
        let batches = h
            .with(|c| Ok(Prepared::load(c, &id)?.unwrap().batches))
            .await
            .unwrap();
        // Only the account without an answer is left, for the outbox.
        let left: Vec<_> = batches.iter().filter(|b| !b.settled()).collect();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].recipients, ["away"]);
        assert!(batches.iter().any(|b| b.external && b.accepted));
        server.await.unwrap();
    }

    fn make_sent(account: &str, id: &str, date_ms: u64) -> SentCopy {
        SentCopy {
            meta: SentMeta {
                v: 1,
                email_id: id.into(),
                from: account.to_owned(),
                to: vec![account.to_owned()],
                cc: Vec::new(),
                bcc: Vec::new(),
                subject: "test".into(),
                snippet: "test".into(),
                date_ms,
                mek: ByteBuf::from(vec![1; 32]),
                inline_ciphertext: None,
                upload_id: None,
                bytes: 4,
                security_tier: "dmsg_e2ee_pq".into(),
                pq_effective: true,
                message_id: None,
                in_reply_to: None,
                thread_id: None,
                has_attachments: false,
            },
            body: CachedEmailBody::default(),
            post_quantum_signed: false,
            wire_format: None,
        }
    }

    #[tokio::test]
    async fn restart_after_the_last_answer_keeps_the_sent_copy_without_resending() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let id = "cc".repeat(32);
        let approved = Approved {
            input: serde_json::from_value(json!({"to":[account],"subject":"test","text":"body"}))
                .unwrap(),
            accounts: BTreeMap::new(),
            pins: BTreeMap::new(),
        };
        let mut sent = make_sent(&account, &id, now_ms());
        sent.body.text = "body".into();
        prepare(
            &c,
            &id,
            Some(approved),
            sent,
            None,
            vec![(vec![account], Json::Null)],
        )
        .unwrap();
        let mut job = Job::load(&c, &id).unwrap();
        job.submitted = true;
        job.state = "submitting".into();
        job.save(&c).unwrap();
        let mut prepared = Prepared::load(&c, &id).unwrap().unwrap();
        prepared.batches[0].attempted = true;
        prepared.took_external(0, json!({"message_id":"<accepted@example.test>"}));
        prepared.save(&c, &id).unwrap();

        let hold = c.hold();
        let h = Unlocked::new(&hold).await.unwrap();
        assert!(drain(&h, &Requests::all()).await.unwrap().changed);
        assert!(matches!(Job::load(&c, &id), Err(Error::NotFound)));
        assert_eq!(c.email_get_local(&id, false).unwrap().text, "body");
        assert_eq!(
            c.workspace
                .store
                .sealed_keys(EMAIL_SENT_JOB_PREFIX)
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn late_receipts_keep_sent_marks_and_supersede_in_flight_archives() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let id = "dd".repeat(32);
        let sent = make_sent(&account, &id, now_ms());
        let old = sent.store(&c, &[]).unwrap();
        let mut item = c.load_cached_email(&id).unwrap().unwrap();
        item.summary.folder = "trash".into();
        item.summary.read = false;
        item.summary.starred = true;
        item.summary.bounced = vec!["a@example.test".into()];
        c.save_cached_email(&item).unwrap();
        let latest = sent.store(&c, &["ee".repeat(32)]).unwrap();
        assert_eq!(
            c.load_cached_email(&id).unwrap().unwrap().summary,
            item.summary
        );

        let key = format!("{EMAIL_SENT_JOB_PREFIX}{id}");
        let route = format!("/v1/inboxes/{account}/emails-sent");
        let ok = Some(json!({"ok":true,"data":{}}));
        let server = crate::testing::scripted_relay(
            &mut c,
            vec![("POST", route.clone(), ok.clone()), ("POST", route, ok)],
        )
        .await;
        let hold = c.hold();
        let h = Unlocked::new(&hold).await.unwrap();
        post_sent_meta(&h, &id, &old).await.unwrap();
        let saved = h
            .with(|c| c.workspace.private::<Json>(c.keys()?, &key))
            .await
            .unwrap();
        assert_eq!(saved.as_ref(), Some(&latest));
        post_sent_meta(&h, &id, &latest).await.unwrap();
        assert!(c.workspace.store.sealed(&key).unwrap().is_none());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn receipt_pass_leaves_internal_uncertain_jobs_alone_and_expires_old_external_ones() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let internal_id = "aa".repeat(32);
        let external_id = "bb".repeat(32);
        let mut internal_job = Job::online(
            &internal_id,
            Approved {
                input: serde_json::from_value(json!({"to":[account],"subject":"i","text":"t"}))
                    .unwrap(),
                accounts: BTreeMap::new(),
                pins: BTreeMap::new(),
            },
        );
        internal_job.submitted = true;
        internal_job.state = "outcome_unknown".into();
        internal_job.error = Some("EXECUTION_UNKNOWN".into());
        internal_job.save(&c).unwrap();
        Prepared {
            sent: make_sent(&account, &internal_id, now_ms()),
            batches: vec![Batch {
                attempted: true,
                ..Batch::new(vec![account.clone()], false, Json::Null)
            }],
        }
        .save(&c, &internal_id)
        .unwrap();

        let ext_batch = Batch {
            attempted: true,
            ..Batch::new(vec!["bob@example.test".into()], true, Json::Null)
        };
        let receipt_path = format!(
            "/v1/inboxes/{account}/outbound-receipts/{}",
            hex::encode(*ext_batch.request_id)
        );
        let mut external_job = Job::online(
            &external_id,
            Approved {
                input: serde_json::from_value(
                    json!({"to":["bob@example.test"],"subject":"e","text":"t"}),
                )
                .unwrap(),
                accounts: BTreeMap::new(),
                pins: BTreeMap::new(),
            },
        );
        external_job.submitted = true;
        external_job.state = "outcome_unknown".into();
        external_job.error = Some("EXECUTION_UNKNOWN".into());
        external_job.save(&c).unwrap();
        let old = now_ms().saturating_sub(dmsg_protocol::email::EMAIL_DEDUP_WINDOW_MS + 60_000);
        Prepared {
            sent: make_sent(&account, &external_id, old),
            batches: vec![ext_batch],
        }
        .save(&c, &external_id)
        .unwrap();

        let missing = json!({"ok":false,"error":{"code":"NOT_FOUND","message":"none"}});
        let server =
            crate::testing::scripted_relay(&mut c, vec![("GET", receipt_path, Some(missing))])
                .await;
        let hold = c.hold();
        let pass = run_mail(&hold, true).await.unwrap();
        assert_eq!(pass.due, None);
        let internal_after = Job::load(&c, &internal_id).unwrap();
        assert_eq!(internal_after.state, "outcome_unknown");
        assert_eq!(internal_after.error.as_deref(), Some("EXECUTION_UNKNOWN"));
        assert_eq!(internal_after.attempts, 0);
        let external_after = Job::load(&c, &external_id).unwrap();
        assert_eq!(external_after.state, "action_required");
        assert_eq!(external_after.error.as_deref(), Some("EXPIRED"));
        server.await.unwrap();
    }
}
