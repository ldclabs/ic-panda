//! Formal attestations (`docs/protocol/README.md`): text, digest and file
//! statements, and registered application actions, signed by this device
//! and recorded by the user home with a certified execution receipt.
//!
//! Approving one signs the exact COSE Sig_structure and the device approval,
//! writes both to an encrypted journal, then submits them. A lost reply is
//! reconciled by the execution ID with `get_attestation`; the device never
//! signs the same intent twice. Each finished attestation keeps its artifact
//! and receipt, so it can be exported as a self-contained bundle that
//! [`verify_bundle`] checks without the device.
//!
//! The account keeps every finished attestation as an [`ATTESTATION`]
//! content object, encrypted under the content root and synced like vault
//! items: the account's other devices, and a device recovered after all
//! were lost, list and export it too.

use crate::approval::{APPROVAL_TTL_MS, Action, AttestFile, file_name, file_stamp};
use crate::client::Client;
use crate::codec::{b64, canonical, decode, unb64};
use crate::content::MAX_OBJECT;
use crate::crypto::sign;
use crate::enrollment::Signing;
use crate::hold::{Hold, Unlocked};
use crate::now_ms;
use candid::Principal;
use dmsg_protocol::{
    ATTEST_APPROVAL_DOMAIN, ATTEST_APPROVAL_DOMAIN_V2, app_action_statement, approval_message,
    attest_approval_command, attest_approval_command_v2, execution_receipt_key,
    execution_request_id, match_execution_receipt, prepare_attestation, prepare_hybrid_attestation,
    statement_purpose, validate_statement, verify_artifact, verify_attestation,
};
use dmsg_types::app_action::{
    ActionArg, ActionLabel, ActionSchema, ActionValue, FieldSchema, FieldType,
};
use dmsg_types::billing::ExecutionUsage;
use dmsg_types::{
    AccountId, AppActionAttestRequest, Approval, AttestRequest, CertifiedBatch, Ed25519Signature,
    Error, ExecutionReceipt, Hash, Result, SignedArtifact, Statement, StatementContent,
    app_action::AppAction,
    ensure,
    user::{Capability, HardwarePurpose},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};
use std::path::Path;

/// An archived month of formal-execution usage, by its YYYYMM.
const USAGE: &str = "usage:";
/// The current month's usage as last read, for review between refreshes.
const USAGE_NOW: &str = "usage-now";
/// Content-object kind of the account's finished attestations.
pub const ATTESTATION: &str = "attestation";
/// Format of an [`ATTESTATION`] object's payload.
const EVIDENCE_FORMAT: &str = "dmsg-attestation-record/1";

/// The application origin of this device's own attestations (plan D-19).
pub const DMSG_ORIGIN: &str = "https://dmsg.net";
/// Format of an exported classical attestation bundle (`COSE_Sign1`, schema 2).
pub const BUNDLE_FORMAT: &str = "dmsg-attestation/1";
/// Format of an exported hybrid PQ attestation bundle (`COSE_Sign`, schema 3).
pub const BUNDLE_FORMAT_V2: &str = "dmsg-attestation/2";
/// A home accepts approvals at most five minutes ahead; leave a skew margin.
const APPROVAL_MS: u64 = 270_000;
const PREFIX: &str = "attest:";

/// What is attested.
#[derive(Clone)]
pub enum Subject {
    /// A document statement under an application origin.
    Statement {
        /// The statement.
        statement: Statement,
        /// The checked origin.
        origin: String,
    },
    /// A registered application action; it carries its own origin.
    Action(Box<AppAction>),
}

/// An approved attestation of this device's own clients, run against a
/// [`Hold`] ([`AttestRun::run`]): read, sign, send and settle, the client
/// taken only to sign and to settle.
pub struct AttestRun {
    /// The person's answer through the approval key, which signs this
    /// attestation where the account protects attestations.
    pub(crate) authorized: Option<Box<dyn crate::secure::Authorized>>,
    request: crate::approval::Request,
    subject: Subject,
    file: Option<AttestFile>,
    ic: crate::ic::Ic,
    home: Principal,
    account: AccountId,
    generation: u64,
    attestation: Option<Attestation>,
}

/// An owner decision awaiting exact-message preparation and hardware confirmation.
/// It exposes no legacy execution path that could skip the hardware step.
pub struct HardwareAttestation {
    run: AttestRun,
}

/// Final signed device statement and hardware commitment, still local and unjournaled.
pub struct PreparedAttestation {
    run: AttestRun,
    attestation: Attestation,
    account_version: u64,
    hardware: crate::approval_key::PreparedHardwareProof,
    signing: Signing,
}

/// Hardware result bound to its original immutable attestation plan.
pub struct ProvedAttestation {
    run: AttestRun,
    attestation: Attestation,
    account_version: u64,
    answer: crate::approval_key::HardwareProofAnswer,
    /// Until the home answered.
    _signing: Signing,
}

impl HardwareAttestation {
    /// Read current certified state before constructing the final hardware message.
    /// # Errors
    /// Refuses expired, changed or invalid requests without prompting or publishing.
    pub async fn prepare<H: Hold>(self, h: &H) -> Result<PreparedAttestation> {
        let h = Unlocked::new(h).await?;
        h.with(|c| c.attest_waiting(&self.run, now_ms())).await?;
        let _ = crate::account::sync_device_pq_keys(&h).await;
        let file = match self.run.file.as_ref().and_then(|file| file.path.as_ref()) {
            Some(path) => {
                let path = std::path::PathBuf::from(path);
                Some(
                    tokio::task::spawn_blocking(move || file_sha256(&path))
                        .await
                        .map_err(|_| Error::Unavailable("file verification stopped".into()))?,
                )
            }
            None => None,
        };
        let signing = crate::enrollment::signing(&h).await?;
        let read = self.run.read(&h, file).await;
        h.with(|c| {
            let now = now_ms();
            c.attest_waiting(&self.run, now)?;
            let state = c.attest_checked_read(&self.run, read, now)?;
            let (attestation, message) = c.attest_unsigned(
                &self.run.request.id,
                self.run.subject.clone(),
                &state,
                self.run.request.expires_at,
                now,
            )?;
            let hardware = c.prepare_hardware_proof(
                &state.info,
                HardwarePurpose::Attestation,
                message,
                attestation.request.approval().expires_at,
                now,
            )?;
            Ok(PreparedAttestation {
                run: self.run,
                attestation,
                account_version: state.info.account_version,
                hardware,
                signing,
            })
        })
        .await
    }
}

impl PreparedAttestation {
    /// Keep this guard in the async owner while its blocking signer runs.
    pub fn cancellation(&self) -> crate::secure::SigningCancellation {
        self.hardware.cancellation()
    }

    /// Blocking hardware authentication over bytes already fixed by prepare.
    /// This consumes the plan and must be called off the client executor.
    pub fn sign(self) -> ProvedAttestation {
        ProvedAttestation {
            run: self.run,
            attestation: self.attestation,
            account_version: self.account_version,
            answer: self.hardware.sign(),
            _signing: self.signing,
        }
    }
}

impl ProvedAttestation {
    /// The host can classify a known hardware failure without relabelling network errors.
    pub fn hardware_error(&self) -> Option<Error> {
        self.answer.error()
    }

    /// Revalidate after authentication, journal the same bytes, then submit once.
    /// # Errors
    /// A changed account version, security epoch, device sequence or request
    /// requires a new review; no automatic reconstruction or re-signing occurs.
    pub async fn commit<H: Hold>(mut self, h: &H) -> Result<Json> {
        let h = Unlocked::new(h).await?;
        if self.answer.error().is_some() {
            return h
                .with(|c| {
                    let now = now_ms();
                    c.attest_waiting(&self.run, now)?;
                    let error = c
                        .complete_hardware_proof(self.answer, now)
                        .err()
                        .ok_or(Error::IntegrityFailed)?;
                    c.approval_unconfirmed(&self.run.request.id, &error)?;
                    Err(error)
                })
                .await;
        }
        let state =
            crate::account::read_known_account(&h, &self.run.ic, self.run.home, &self.run.account)
                .await?;
        h.with(|c| {
            let now = now_ms();
            c.attest_waiting(&self.run, now)?;
            c.observe(&self.run.account, &state.security)?;
            c.observe_hardware(&state.info);
            check_prepared_state(&self.attestation, self.account_version, &state)?;
            c.attest_sequence_available(&self.attestation.execution_id())?;
            let hardware = c.complete_hardware_proof(self.answer, now)?;
            self.attestation.request.approval_mut().hardware = Some(hardware);
            ensure(
                now < self.attestation.request.approval().expires_at,
                Error::Expired,
            )?;
            c.journal_prepared_attestation(&mut self.run.request, &self.attestation, now)?;
            self.run.attestation = Some(self.attestation);
            Ok(())
        })
        .await?;
        let sent = self.run.send().await;
        h.with(|c| c.attest_settle(self.run, sent)).await
    }
}

fn check_prepared_state(
    attestation: &Attestation,
    account_version: u64,
    state: &crate::account::AccountState,
) -> Result<()> {
    let approval = attestation.request.approval();
    let current = state.active(&approval.device_id)?;
    ensure(
        state.info.account_id == attestation.request.account()
            && state.info.account_version == account_version
            && state.info.security_epoch == approval.security_epoch
            && current.next_sequence == approval.sequence,
        Error::PolicyStale,
    )
}

/// What [`AttestRun::read`] found before signing.
struct RunRead {
    file: Option<Result<Hash>>,
    inspected: Option<Result<()>>,
    account: Result<crate::account::AccountState>,
}

/// What [`AttestRun::send`] got back.
struct RunSent {
    reply: Result<Result<SignedArtifact>>,
    receipt: Option<Result<Result<CertifiedBatch>>>,
}

impl AttestRun {
    /// The approval request's ID.
    pub fn id(&self) -> &str {
        &self.request.id
    }

    /// Read what signing needs, sign and journal under the client, send,
    /// then settle the request under it.
    ///
    /// # Errors
    /// As [`Client::approval_respond`].
    pub async fn run<H: Hold>(self, h: &H) -> Result<Json> {
        self.run_with_file_reader(h, |path| async move { file_sha256(&path) })
            .await
    }

    /// Run with the host's file reader, so a daemon can hash on a blocking
    /// worker. The path comes from the approved request; its digest is still
    /// compared before signing. Account state is fetched after hashing.
    /// # Errors
    /// As [`Self::run`].
    pub async fn run_with_file_reader<H, F, R>(mut self, h: &H, file_reader: F) -> Result<Json>
    where
        H: Hold,
        F: FnOnce(std::path::PathBuf) -> R + Send,
        R: std::future::Future<Output = Result<Hash>> + Send,
    {
        let h = Unlocked::new(h).await?;
        h.with(|c| {
            ensure(
                c.account()?.id == self.account && c.session_generation == self.generation,
                Error::Locked,
            )
        })
        .await?;
        let file = match self.file.as_ref().and_then(|f| f.path.as_ref()) {
            Some(path) => Some(file_reader(path.into()).await),
            None => None,
        };
        let _ = crate::account::sync_device_pq_keys(&h).await;
        let _signing = match crate::enrollment::signing(&h).await {
            Ok(signing) => signing,
            Err(error) => {
                return h
                    .with(|c| {
                        c.running.remove(&self.request.id);
                        c.finish_approval(&mut self.request, Err(error))
                    })
                    .await;
            }
        };
        let mut read = self.read(&h, file).await;
        // An account that protects attestations needs the approval key; ask
        // the person now, without the client, unless the decision brought
        // the answer, then read the account again.
        if self.authorized.is_none()
            && let Ok(state) = &read.account
            && let Some((keys, biometry_only)) = h
                .with(|c| c.required_answer(&state.info, HardwarePurpose::Attestation))
                .await?
        {
            match keys.authorize("attestation", biometry_only) {
                Ok(answer) => {
                    self.authorized = Some(answer);
                    read.account =
                        crate::account::read_known_account(&h, &self.ic, self.home, &self.account)
                            .await;
                }
                Err(error) => read.account = Err(error),
            }
        }
        h.with(|c| c.attest_sign(&mut self, read)).await?;
        let sent = self.send().await;
        h.with(|c| c.attest_settle(self, sent)).await
    }

    /// Independent product preflight and fresh account-state reads. A file
    /// has already been hashed, so a slow disk cannot age the account read.
    async fn read<H: Hold>(&self, h: &H, file: Option<Result<Hash>>) -> RunRead {
        let inspect = async {
            match &self.subject {
                Subject::Action(action) => Some(
                    self.ic
                        .update::<_, Result<()>>(
                            self.home,
                            "inspect_app_action",
                            (self.account, action.as_ref()),
                        )
                        .await
                        .and_then(|verdict| verdict),
                ),
                Subject::Statement { .. } => None,
            }
        };
        let (inspected, account) = futures_util::join!(
            inspect,
            crate::account::read_known_account(h, &self.ic, self.home, &self.account)
        );
        RunRead {
            file,
            inspected,
            account,
        }
    }

    /// Submit the signed attestation and read its receipt.
    async fn send(&self) -> RunSent {
        let Some(attestation) = &self.attestation else {
            return RunSent {
                reply: Err(Error::Expired),
                receipt: None,
            };
        };
        let reply: Result<Result<SignedArtifact>> = match &attestation.request {
            Signed::Document(request) => self.ic.update(self.home, "attest", (request,)).await,
            Signed::Action(request) => {
                self.ic
                    .update(self.home, "attest_app_action", (request,))
                    .await
            }
        };
        let receipt = match &reply {
            Ok(Ok(_)) => Some(
                self.ic
                    .query(
                        self.home,
                        "get_execution_receipt",
                        (self.account, attestation.request.approval().request_id),
                    )
                    .await,
            ),
            _ => None,
        };
        RunSent { reply, receipt }
    }
}

/// The signed request, as journaled before it is sent.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Signed {
    /// `attest`.
    Document(AttestRequest),
    /// `attest_app_action`.
    Action(AppActionAttestRequest),
}

impl Signed {
    pub(crate) fn approval(&self) -> &Approval {
        match self {
            Signed::Document(r) => &r.approval,
            Signed::Action(r) => &r.approval,
        }
    }

    pub(crate) fn approval_mut(&mut self) -> &mut Approval {
        match self {
            Signed::Document(request) => &mut request.approval,
            Signed::Action(request) => &mut request.approval,
        }
    }

    fn account(&self) -> AccountId {
        match self {
            Signed::Document(r) => r.account_id,
            Signed::Action(r) => r.account_id,
        }
    }

    fn origin(&self) -> &str {
        match self {
            Signed::Document(r) => &r.origin,
            Signed::Action(r) => &r.action.origin,
        }
    }

    fn pq_signature(&self) -> Option<&[u8]> {
        match self {
            Signed::Document(r) => r.pq_signature.as_ref().map(|b| b.as_slice()),
            Signed::Action(r) => r.pq_signature.as_ref().map(|b| b.as_slice()),
        }
    }
}

/// Where an attestation stands.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// Signed and journaled; the home's answer is not known.
    Unknown,
    /// The home recorded it; artifact and receipt are kept.
    Complete,
    /// The home refused it.
    Failed,
    /// Its approval lapsed without ever executing.
    Expired,
    /// Its sequence was used, but the home no longer keeps the result: it
    /// may have been recorded, and its evidence is gone.
    Lost,
}

/// A finished attestation as the account keeps it, in an [`ATTESTATION`]
/// object named by its execution ID.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
struct Evidence {
    /// [`EVIDENCE_FORMAT`].
    format: String,
    /// The user home that certified the receipt.
    home: String,
    /// The journal, with its artifact and receipt.
    attestation: Attestation,
}

/// The journal of one attestation, sealed under the LDK.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Attestation {
    /// The approval request.
    pub approval: String,
    /// The signed request.
    pub request: Signed,
    /// Where it stands.
    pub stage: Stage,
    /// The recorded artifact.
    pub artifact: Option<SignedArtifact>,
    /// The certified execution receipt.
    pub receipt: Option<CertifiedBatch>,
    /// The home's refusal.
    pub error: Option<String>,
    /// Unix milliseconds.
    pub created_at: u64,
}

impl Attestation {
    /// The execution ID, hex.
    pub fn execution_id(&self) -> String {
        hex::encode(*self.request.approval().request_id)
    }
}

/// A self-contained attestation: the artifact and the certified receipt
/// that binds it to the account. Byte fields are base64url.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Bundle {
    /// [`BUNDLE_FORMAT`] (`dmsg-attestation/1`) or [`BUNDLE_FORMAT_V2`] (`dmsg-attestation/2`).
    pub format: String,
    /// The signing account.
    pub account: String,
    /// The account's user home, which certified the receipt.
    pub home: String,
    /// The execution ID, hex.
    pub request_id: String,
    /// Tagged COSE_Sign1 (`dmsg-attestation/1`) or tagged hybrid COSE_Sign (`dmsg-attestation/2`).
    pub cose_sign1: String,
    /// Public classical Ed25519 COSE_Key of the device.
    pub cose_key: String,
    /// Public ML-DSA-65 AKP COSE_Key of the device (`dmsg-attestation/2` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_cose_key: Option<String>,
    /// Canonical CBOR of the certified receipt batch.
    pub receipt: String,
}

/// An action argument's value as plain text, without its schema.
fn plain_value(value: &ActionValue) -> String {
    match value {
        ActionValue::Nat(n) => n.to_string(),
        ActionValue::Bool(b) => b.to_string(),
        ActionValue::Text(text) | ActionValue::Choice(text) => text.clone(),
        ActionValue::Hash(hash) => hex::encode(**hash),
        ActionValue::Principal(principal) => principal.to_text(),
        ActionValue::Artifact(a) => format!("{} (sha256 {})", a.uri, hex::encode(*a.sha256)),
        ActionValue::Null => "-".into(),
        ActionValue::List(items) => items.iter().map(plain_value).collect::<Vec<_>>().join(", "),
        ActionValue::Record(args) => args
            .0
            .iter()
            .map(|a| format!("{}: {}", a.name, plain_value(&a.value)))
            .collect::<Vec<_>>()
            .join(", "),
    }
}

/// Labels by locale.
fn labels(labels: &[ActionLabel]) -> Json {
    Json::Object(
        labels
            .iter()
            .map(|l| (l.locale.clone(), Json::String(l.text.clone())))
            .collect(),
    )
}

fn rendered_fields(schema: &[FieldSchema], args: &[ActionArg]) -> Vec<Json> {
    schema
        .iter()
        .zip(args)
        .map(|(field, arg)| {
            json!({
                "name": field.name,
                "label": labels(&field.label),
                "value": rendered_value(&field.ty, &arg.value),
            })
        })
        .collect()
}

fn rendered_value(ty: &FieldType, value: &ActionValue) -> Json {
    match (ty, value) {
        (FieldType::Optional { .. }, ActionValue::Null) => json!({"type": "null"}),
        (FieldType::Optional { item }, value) => rendered_value(item, value),
        (FieldType::Bool { yes, no }, ActionValue::Bool(b)) => {
            json!({"type": "bool", "label": labels(if *b { yes } else { no })})
        }
        (FieldType::Text { multiline, .. }, ActionValue::Text(text)) => {
            json!({"type": "text", "text": text, "multiline": multiline})
        }
        (FieldType::Choice { options }, ActionValue::Choice(choice)) => json!({
            "type": "choice",
            "text": choice,
            "label": options.iter().find(|o| o.value == *choice).map(|o| labels(&o.label)),
        }),
        (FieldType::Artifact, ActionValue::Artifact(a)) => json!({
            "type": "artifact",
            "uri": a.uri,
            "sha256": hex::encode(*a.sha256),
            "content_type": a.content_type,
            "size": a.size,
        }),
        (FieldType::List { item, .. }, ActionValue::List(items)) => json!({
            "type": "list",
            "items": items.iter().map(|v| rendered_value(item, v)).collect::<Vec<_>>(),
        }),
        (FieldType::Record { fields }, ActionValue::Record(args)) => {
            json!({"type": "record", "fields": rendered_fields(&fields.0, &args.0)})
        }
        (FieldType::Hash, _) => json!({"type": "hash", "text": plain_value(value)}),
        (FieldType::Principal, _) => json!({"type": "principal", "text": plain_value(value)}),
        _ => json!({"type": "nat", "text": plain_value(value)}),
    }
}

/// An application action as its certified registration's schema renders it
/// (`docs/protocol/app-action.md`): the command's title, each argument's
/// label and typed value, and the files, every label by locale. `null`
/// when no schema came with the action or it is not the one the action
/// names: then only the raw command can be shown.
pub fn render_action(action: &AppAction, schema: Option<&[u8]>) -> Json {
    let Some(schema) = schema.and_then(|b| dmsg_protocol::decode_canonical::<ActionSchema>(b).ok())
    else {
        return Json::Null;
    };
    if dmsg_protocol::app_action::action_schema_hash(&schema) != action.schema_hash
        || dmsg_protocol::app_action::validate_action_command(action, &schema).is_err()
    {
        return Json::Null;
    }
    let Some(command) = schema
        .commands
        .iter()
        .find(|c| c.name == action.command.name)
    else {
        return Json::Null;
    };
    json!({
        "title": labels(&command.title),
        "fields": rendered_fields(&command.fields.0, &action.command.args.0),
        "files": action.files.iter().map(|f| json!({
            "name": f.display_name.clone().unwrap_or_else(|| f.file_id.clone()),
            "revision": f.revision,
            "sha256": hex::encode(*f.sha256),
            "size": f.byte_length,
            "media_type": f.media_type,
            "encrypted": matches!(f.representation, dmsg_types::app_action::ActionFileRepresentation::Encrypted),
        })).collect::<Vec<_>>(),
    })
}

/// A JSON rendering of a statement for review.
pub fn statement_view(statement: &Statement) -> Json {
    let (profile, content) = match &statement.content {
        StatementContent::Text(text) => ("text", json!({"text": text})),
        StatementContent::Digest {
            sha256,
            content_type,
            location,
        } => (
            "digest",
            json!({"sha256": hex::encode(**sha256), "content_type": content_type, "location": location}),
        ),
        StatementContent::FileStatement {
            text,
            sha256,
            content_type,
            location,
        } => (
            "file_statement",
            json!({"text": text, "sha256": hex::encode(**sha256), "content_type": content_type, "location": location}),
        ),
        StatementContent::AppAction(action) => (
            "app_action",
            json!({
                "app_id": action.app_id,
                "origin": action.origin,
                "command": action.command.name,
                "args": action.command.args.0.iter().map(|a| json!({"name": a.name, "value": plain_value(&a.value)})).collect::<Vec<_>>(),
                "operation_id": hex::encode(*action.operation_id),
                "expires_at": action.expires_at_ms,
            }),
        ),
    };
    json!({
        "profile": profile,
        "issuer": statement.issuer,
        "subject": statement.subject,
        "issued_at": statement.issued_at,
        "content": content,
    })
}

/// SHA-256 of a file, read in 1 MiB blocks.
///
/// # Errors
/// Returns `Error::NotFound` or `Error::Unavailable` when the file cannot be read.
pub fn file_sha256(path: &Path) -> Result<Hash> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => Error::NotFound,
        _ => Error::Unavailable(format!("file: {e}")),
    })?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let n = file
            .read(&mut buffer)
            .map_err(|e| Error::Unavailable(format!("file: {e}")))?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(Hash::new(hasher.finalize().into()))
}

/// The file a digest or file statement is about.
#[derive(Clone, Debug)]
pub enum FileSource<'a> {
    /// A local file and its SHA-256 as [`local_file`] read them, hashed
    /// again on approval.
    Local(Hash, AttestFile),
    /// A version in the file library: the file's ID and the version's.
    Library(&'a str, &'a str),
}

/// A local file a digest or file statement names, hashed now; a caller that
/// shares the client reads it without holding the client, since it may be
/// large.
///
/// # Errors
/// Returns `Error::NotFound` or `Error::Unavailable` when the file cannot be read.
pub fn local_file(path: &Path) -> Result<FileSource<'static>> {
    let path = std::path::absolute(path).map_err(|e| Error::InvalidInput(format!("file: {e}")))?;
    let (size, modified) = file_stamp(&path)?;
    let sha256 = file_sha256(&path)?;
    Ok(FileSource::Local(
        sha256,
        AttestFile {
            name: file_name(&path),
            path: Some(path.to_string_lossy().into_owned()),
            library: None,
            size,
            modified,
        },
    ))
}

/// A statement this device's clients may ask it to attest.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "profile", rename_all = "snake_case", deny_unknown_fields)]
pub enum StatementInput {
    /// Text, 1 to 4,096 bytes.
    Text {
        /// The text.
        text: String,
        /// What the text is about.
        subject: Option<String>,
    },
    /// A SHA-256 digest of a file, given as the file or its hex digest.
    Digest {
        /// Hex SHA-256 when no file is given.
        sha256: Option<String>,
        /// Optional media type.
        content_type: Option<String>,
        /// Optional URI of the original.
        location: Option<String>,
        /// What the file is about.
        subject: Option<String>,
    },
    /// Text about one file, given as the file or its hex digest.
    FileStatement {
        /// The text.
        text: String,
        /// Hex SHA-256 when no file is given, such as a library version's.
        sha256: Option<String>,
        /// Optional media type.
        content_type: Option<String>,
        /// Optional URI of the file.
        location: Option<String>,
        /// What the file is about.
        subject: Option<String>,
    },
}

/// What [`verify_bundle`] found, check by check (PRD S05): a failed check
/// is reported with the others, and a device revoked later never undoes a
/// signature that verifies.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Verification {
    /// Every check passed, and the content does not contradict the file.
    pub valid: bool,
    /// The statement, once its signature verifies.
    pub statement: Option<Json>,
    /// `matches_file`, `mismatch`, `text`, `digest_only`, `action`, or
    /// `unknown` while the signature does not verify.
    pub content: &'static str,
    /// The device's signature over the statement verifies.
    pub signature: bool,
    /// A user home of the deployment certified the receipt.
    pub evidence: bool,
    /// The receipt names this artifact, its key, account and request.
    pub binding: bool,
    /// RFC 9679 thumbprint of the classical Ed25519 signing key, hex.
    pub key_fingerprint: Option<String>,
    /// RFC 9679 / RFC 9964 thumbprint of the ML-DSA-65 signing key (schema 3), hex.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pq_key_fingerprint: Option<String>,
    /// True when the verified artifact and schema 3 receipt both carry hybrid PQ signatures.
    pub post_quantum: bool,
    /// The account the bundle names.
    pub account: String,
    /// The user home the bundle names.
    pub home: String,
    /// The approving device, hex.
    pub device_id: Option<String>,
    /// The account's security epoch at approval.
    pub security_epoch: Option<u64>,
    /// Approval time, Unix milliseconds.
    pub approved_at: Option<u64>,
    /// The origin the device checked.
    pub origin: Option<String>,
    /// The receipt certificate's time, Unix milliseconds.
    pub certified_at: Option<u64>,
    /// The device's status now: `active`, `revoked` or `unknown` (not checked).
    pub current: String,
}

impl Verification {
    /// The checks that failed, by name.
    pub fn failed(&self) -> Vec<&'static str> {
        [
            (!self.signature).then_some("signature"),
            (!self.evidence).then_some("evidence"),
            (!self.binding).then_some("binding"),
            (self.content == "mismatch").then_some("content"),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

/// Verify a bundle as kept evidence, check by check: the device's
/// signature; the receipt's certificate under `root_key` by one of the
/// deployment's user `homes` (any canister can certify a receipt); the
/// receipt's binding to the artifact, its key, account and request; and the
/// statement against `file` when given. The device's present status is the
/// caller's to add.
///
/// # Errors
/// Returns `Error::UnsupportedProtocol` for another format,
/// `Error::InvalidInput` for a malformed bundle, and the file's read
/// errors; a check that fails is reported, not returned.
pub fn verify_bundle(
    bundle: &Bundle,
    file: Option<&Path>,
    root_key: &[u8],
    homes: &[Principal],
) -> Result<Verification> {
    let expected_schema = match bundle.format.as_str() {
        BUNDLE_FORMAT => {
            ensure(
                bundle.pq_cose_key.is_none(),
                dmsg_types::invalid("pq_cose_key"),
            )?;
            2u16
        }
        BUNDLE_FORMAT_V2 => {
            ensure(
                bundle.pq_cose_key.is_some(),
                dmsg_types::invalid("pq_cose_key"),
            )?;
            3u16
        }
        _ => return Err(Error::UnsupportedProtocol),
    };
    let account: AccountId = bundle
        .account
        .parse()
        .map_err(|_| dmsg_types::invalid("account"))?;
    let home = Principal::from_text(&bundle.home).map_err(|_| dmsg_types::invalid("home"))?;
    let request = Hash::new(
        hex::decode(&bundle.request_id)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| dmsg_types::invalid("request_id"))?,
    );
    let artifact = SignedArtifact {
        cose_sign1: unb64(&bundle.cose_sign1)?.into(),
        cose_key: unb64(&bundle.cose_key)?.into(),
        pq_cose_key: bundle
            .pq_cose_key
            .as_deref()
            .map(unb64)
            .transpose()?
            .map(Into::into),
    };
    let receipt: CertifiedBatch = decode(&unb64(&bundle.receipt)?, 262_144)?;
    let statement = verify_artifact(&artifact).ok();
    let key = execution_receipt_key(&account, request);
    let leaf = homes
        .contains(&home)
        .then(|| {
            dmsg_protocol::authentication::verify_recorded_leaf(&receipt, &key, home, root_key)
        })
        .and_then(|found| found.ok())
        .and_then(|(value, at)| {
            dmsg_protocol::decode_canonical::<ExecutionReceipt>(&value)
                .ok()
                .map(|leaf| (leaf, at))
        });
    let binding = match (&statement, &leaf) {
        (Some(statement), Some((leaf, _))) => {
            leaf.schema == expected_schema
                && match_execution_receipt(&artifact, leaf).is_ok()
                && leaf.account_id == account
                && leaf.request_id == request
                && statement.issuer.ends_with(&account.to_string())
                && leaf.issuer == statement.issuer
        }
        _ => false,
    };
    let content = match (statement.as_ref().map(|s| &s.content), file) {
        (None, _) => "unknown",
        (
            Some(
                StatementContent::Digest { sha256, .. }
                | StatementContent::FileStatement { sha256, .. },
            ),
            Some(path),
        ) => match file_sha256(path)? == *sha256 {
            true => "matches_file",
            false => "mismatch",
        },
        (Some(StatementContent::Digest { .. } | StatementContent::FileStatement { .. }), None) => {
            "digest_only"
        }
        (Some(StatementContent::Text(_)), _) => "text",
        (Some(StatementContent::AppAction(_)), _) => "action",
    };
    let mut report = Verification {
        valid: false,
        statement: statement.as_ref().map(statement_view),
        content,
        signature: statement.is_some(),
        evidence: leaf.is_some(),
        binding,
        key_fingerprint: leaf
            .as_ref()
            .map(|(l, _)| hex::encode(*l.public_key_fingerprint)),
        pq_key_fingerprint: leaf
            .as_ref()
            .and_then(|(l, _)| l.pq_public_key_fingerprint.map(|h| hex::encode(*h))),
        post_quantum: binding && expected_schema == 3,
        account: account.to_string(),
        home: home.to_text(),
        device_id: leaf.as_ref().map(|(l, _)| hex::encode(*l.device_id)),
        security_epoch: leaf.as_ref().map(|(l, _)| l.security_epoch),
        approved_at: leaf.as_ref().map(|(l, _)| l.approved_at),
        origin: leaf.as_ref().map(|(l, _)| l.origin.clone()),
        certified_at: leaf.as_ref().map(|(_, at)| *at),
        current: "unknown".into(),
    };
    report.valid = report.failed().is_empty();
    Ok(report)
}

impl Client {
    pub(crate) fn attestation(&self, execution: &str) -> Result<Option<Attestation>> {
        self.workspace
            .private(self.keys()?, &format!("{PREFIX}{execution}"))
    }

    pub(crate) fn save_attestation(&self, attestation: &Attestation) -> Result<()> {
        self.workspace.put_private(
            self.keys()?,
            &format!("{PREFIX}{}", attestation.execution_id()),
            attestation,
        )
    }

    /// The SHA-256 of a library file's version and the file it describes.
    fn library_file(&mut self, file: &str, version: &str) -> Result<(Hash, AttestFile)> {
        let record = self.file_record(file)?;
        let found = self.version(file, version)?;
        let sha256 = hex::decode(&found.sha256)
            .ok()
            .and_then(|b| b.try_into().ok())
            .map(Hash::new)
            .ok_or(Error::IntegrityFailed)?;
        Ok((
            sha256,
            AttestFile {
                path: None,
                library: Some((file.into(), version.into())),
                name: record.name,
                size: found.size,
                modified: None,
            },
        ))
    }

    /// Check that the file a statement describes still has its digest: a
    /// local file hashed again, a library version by its record.
    ///
    /// # Errors
    /// Returns `Error::IntegrityFailed` when the file changed.
    pub(crate) fn check_attest_file(&self, statement: &Statement, file: &AttestFile) -> Result<()> {
        let expected = crate::approval::statement_digest(statement)
            .ok_or_else(|| Error::InvalidInput("file".into()))?;
        let found = match (&file.path, &file.library) {
            (Some(path), _) => file_sha256(Path::new(path))?,
            (None, Some((id, version))) => {
                let found = self.version(id, version)?;
                hex::decode(&found.sha256)
                    .ok()
                    .and_then(|b| b.try_into().ok())
                    .map(Hash::new)
                    .ok_or(Error::IntegrityFailed)?
            }
            (None, None) => return Err(Error::InvalidInput("file".into())),
        };
        ensure(found == expected, Error::IntegrityFailed)
    }

    /// Whether the file a statement describes looks as it did when hashed,
    /// without reading it: a local file by its size and time, a library
    /// version by its record.
    pub(crate) fn attest_file_unchanged(&self, statement: &Statement, file: &AttestFile) -> bool {
        match &file.path {
            Some(path) => {
                file_stamp(Path::new(path)).is_ok_and(|stamp| stamp == (file.size, file.modified))
            }
            None => self.check_attest_file(statement, file).is_ok(),
        }
    }

    /// Ask this device to attest a statement under [`DMSG_ORIGIN`]; the
    /// request waits in the approval center. A digest or file statement
    /// names its file by `file`, a local one hashed by [`local_file`] and
    /// checked again on approval, or gives the digest itself.
    ///
    /// # Errors
    /// Returns `Error::Locked` while locked and statement validation errors.
    pub fn attest_request(
        &mut self,
        source: &str,
        input: StatementInput,
        file: Option<FileSource<'_>>,
    ) -> Result<Json> {
        self.keys()?;
        let issuer = self.account()?.issuer.clone();
        let described = match file {
            Some(FileSource::Local(sha256, file)) => Some((sha256, file)),
            Some(FileSource::Library(id, version)) => Some(self.library_file(id, version)?),
            None => None,
        };
        let digest_of = |sha256: Option<String>| -> Result<Hash> {
            match (&described, sha256) {
                (Some((sha256, _)), None) => Ok(*sha256),
                (None, Some(text)) => hex::decode(&text)
                    .ok()
                    .and_then(|b| b.try_into().ok())
                    .map(Hash::new)
                    .ok_or_else(|| dmsg_types::invalid("sha256")),
                _ => Err(dmsg_types::invalid("give either a file or a sha256")),
            }
        };
        let (subject, content) = match input {
            StatementInput::Text { text, subject } => {
                ensure(described.is_none(), dmsg_types::invalid("file"))?;
                (subject, StatementContent::Text(text))
            }
            StatementInput::Digest {
                sha256,
                content_type,
                location,
                subject,
            } => (
                subject,
                StatementContent::Digest {
                    sha256: digest_of(sha256)?,
                    content_type,
                    location,
                },
            ),
            StatementInput::FileStatement {
                text,
                sha256,
                content_type,
                location,
                subject,
            } => (
                subject,
                StatementContent::FileStatement {
                    text,
                    sha256: digest_of(sha256)?,
                    content_type,
                    location,
                },
            ),
        };
        let statement = Statement {
            issuer,
            subject,
            issued_at: None,
            content,
        };
        validate_statement(&statement)?;
        let request = self.approval_create(
            source,
            Action::Attest {
                statement,
                origin: DMSG_ORIGIN.into(),
                file: described.map(|(_, file)| file),
            },
            now_ms() + APPROVAL_TTL_MS,
        )?;
        self.approval_view(&request)
    }

    /// The product authority's verdict on an application action before
    /// this device signs it (`inspect_app_action`).
    pub(crate) async fn inspect_action(&mut self, action: &AppAction) -> Result<()> {
        let account = self.account()?.clone();
        let ic = self.session()?.ic.clone();
        let inspected: Result<()> = ic
            .update(account.home, "inspect_app_action", (account.id, action))
            .await?;
        inspected
    }

    /// Sign an attestation for an approved request and journal it; nothing
    /// is sent yet. Needs a login: the home accepts attestations only from a
    /// Principal bound to the account.
    ///
    /// # Errors
    /// Returns `Error::AuthRequired` without a login, `Error::Forbidden` for
    /// a device without `FormalApprove` or a purpose the account does not
    /// allow, and `Error::Locked` while the account freezes executions.
    pub(crate) async fn attest_prepare(
        &mut self,
        approval: &str,
        subject: Subject,
    ) -> Result<Attestation> {
        self.session()?;
        let account = self.account()?.clone();
        let state = self.refresh(account.home, &account.id).await?;
        self.attest_sign_with(approval, subject, &state, now_ms())
    }

    /// [`Self::attest_prepare`] with the account's state already read.
    fn attest_sign_with(
        &mut self,
        approval: &str,
        subject: Subject,
        state: &crate::account::AccountState,
        now: u64,
    ) -> Result<Attestation> {
        let (mut attestation, message) =
            self.attest_unsigned(approval, subject, state, u64::MAX, now)?;
        attestation.request.approval_mut().hardware =
            self.hardware_proof(&state.info, Some(HardwarePurpose::Attestation), message)?;
        self.save_attestation(&attestation)?;
        Ok(attestation)
    }

    /// Construct final protocol bytes without asking for presence or journaling.
    pub(crate) fn attest_unsigned(
        &mut self,
        approval: &str,
        subject: Subject,
        state: &crate::account::AccountState,
        deadline: u64,
        now: u64,
    ) -> Result<(Attestation, Hash)> {
        let account = self.account()?.clone();
        let device_id = self.workspace.meta.device_id;
        let device = state.active(&device_id)?;
        ensure(
            device
                .input
                .capabilities
                .contains(&Capability::FormalApprove),
            Error::Forbidden,
        )?;
        let policy = &state.info.sensitive_policy;
        ensure(!policy.frozen, Error::Locked)?;
        let mut approval_fields = Approval {
            device_id,
            security_epoch: state.info.security_epoch,
            sequence: device.next_sequence,
            request_id: execution_request_id(
                &account.id,
                state.info.security_epoch,
                device_id,
                device.next_sequence,
            ),
            expires_at: (now + APPROVAL_MS).min(deadline),
            signature: Ed25519Signature::new([0; 64]),
            hardware: None,
        };
        // The state may have been read before another attestation took this
        // sequence: one still open or recorded keeps its journal, and this
        // one waits for a fresh read. A sequence the home refused is free.
        self.attest_sequence_available(&hex::encode(*approval_fields.request_id))?;
        let (statement, origin) = match &subject {
            Subject::Statement { statement, origin } => (statement.clone(), origin.clone()),
            Subject::Action(action) => {
                approval_fields.expires_at = approval_fields.expires_at.min(action.expires_at_ms);
                (
                    Statement {
                        issuer: state.info.issuer.clone(),
                        subject: None,
                        issued_at: None,
                        content: StatementContent::AppAction(action.clone()),
                    },
                    action.origin.clone(),
                )
            }
        };
        ensure(now < approval_fields.expires_at, Error::Expired)?;
        ensure(statement.issuer == state.info.issuer, Error::Forbidden)?;
        let registered_pq_sig = state.security.pq_commitments.get(&device_id).and_then(|c| {
            (c.sig_suite.as_deref() == Some(crate::pqc::MLDSA65_SUITE))
                .then_some(c.sig_digest)
                .flatten()
        });
        let keys = self.keys()?;
        let (signature, pq_signature, pq_signing_pub, message) =
            if let Some(expected_sig_digest) = registered_pq_sig {
                let pq_sig_seed = keys.pq_signing.as_deref().ok_or(Error::PolicyStale)?;
                let pq_sig_pub = crate::pqc::mldsa65_public(pq_sig_seed);
                ensure(
                    crate::pqc::pq_sig_key_digest(crate::pqc::MLDSA65_SUITE, &pq_sig_pub)
                        == expected_sig_digest,
                    Error::PolicyStale,
                )?;
                let prepared = prepare_hybrid_attestation(
                    &statement,
                    &self.workspace.meta.signing_pub,
                    &pq_sig_pub,
                )?;
                ensure(
                    policy.allowed_purposes.contains(&prepared.purpose),
                    Error::Forbidden,
                )?;
                let signature =
                    Ed25519Signature::new(sign(&keys.signing, &prepared.classical_to_be_signed));
                let pq_sig = crate::pqc::mldsa65_sign(pq_sig_seed, &prepared.pq_to_be_signed)?;
                let message = approval_message(
                    account.home,
                    &account.id,
                    ATTEST_APPROVAL_DOMAIN_V2,
                    &attest_approval_command_v2(&statement, &origin, &signature, &pq_sig),
                    &approval_fields,
                );
                (
                    signature,
                    Some(serde_bytes::ByteBuf::from(pq_sig)),
                    Some(serde_bytes::ByteBuf::from(pq_sig_pub.to_vec())),
                    message,
                )
            } else {
                let prepared = prepare_attestation(&statement, &self.workspace.meta.signing_pub)?;
                ensure(
                    policy.allowed_purposes.contains(&prepared.purpose),
                    Error::Forbidden,
                )?;
                let signature = Ed25519Signature::new(sign(&keys.signing, &prepared.to_be_signed));
                let message = approval_message(
                    account.home,
                    &account.id,
                    ATTEST_APPROVAL_DOMAIN,
                    &attest_approval_command(&statement, &origin, &signature),
                    &approval_fields,
                );
                (signature, None, None, message)
            };
        approval_fields.signature = Ed25519Signature::new(sign(&keys.signing, message.as_slice()));
        let request = match subject {
            Subject::Statement { statement, origin } => Signed::Document(AttestRequest {
                account_id: account.id,
                statement,
                origin,
                signature,
                approval: approval_fields,
                pq_signature,
                pq_signing_pub,
            }),
            Subject::Action(action) => {
                let request = AppActionAttestRequest {
                    account_id: account.id,
                    issuer: state.info.issuer.clone(),
                    action: *action,
                    signature,
                    approval: approval_fields,
                    pq_signature,
                    pq_signing_pub,
                };
                ensure(
                    app_action_statement(&request)? == statement,
                    Error::IntegrityFailed,
                )?;
                Signed::Action(request)
            }
        };
        let attestation = Attestation {
            approval: approval.into(),
            request,
            stage: Stage::Unknown,
            artifact: None,
            receipt: None,
            error: None,
            created_at: now,
        };
        Ok((attestation, message))
    }

    pub(crate) fn attest_sequence_available(&self, execution: &str) -> Result<()> {
        let held = self.attestation(execution)?.is_some_and(|attestation| {
            matches!(
                attestation.stage,
                Stage::Unknown | Stage::Complete | Stage::Lost
            )
        });
        ensure(!held, Error::PolicyStale)
    }

    /// Check an artifact and its receipt against what was signed and keep
    /// both.
    fn attest_complete(
        &mut self,
        mut attestation: Attestation,
        artifact: SignedArtifact,
        receipt: CertifiedBatch,
    ) -> Result<Attestation> {
        let account = self.account()?.clone();
        let approval = attestation.request.approval().clone();
        let root_key = self.session()?.ic.root_key();
        let (_, leaf, _) = verify_attestation(
            &artifact,
            &receipt,
            &attestation.request.account(),
            approval.request_id,
            account.home,
            &root_key,
        )?;
        let pq_ok = if attestation.request.pq_signature().is_some() {
            let pq_pub = self
                .workspace
                .meta
                .pq_signing_pub
                .as_ref()
                .ok_or(Error::IntegrityFailed)?;
            leaf.schema == 3
                && leaf.pq_public_key_fingerprint
                    == Some(prepare_pq_attestation_thumbprint(pq_pub.as_slice())?)
        } else {
            leaf.schema == 2
        };
        ensure(
            pq_ok
                && leaf.device_id == approval.device_id
                && leaf.security_epoch == approval.security_epoch
                && leaf.expires_at == approval.expires_at
                && leaf.origin == attestation.request.origin()
                && leaf.public_key_fingerprint
                    == prepare_attestation_thumbprint(&self.workspace.meta.signing_pub)?,
            Error::IntegrityFailed,
        )?;
        attestation.stage = Stage::Complete;
        attestation.artifact = Some(artifact);
        attestation.receipt = Some(receipt);
        self.save_attestation(&attestation)?;
        // The account keeps it for its other devices; when it cannot yet,
        // such as while the root is being replaced, the next reconcile
        // pass does.
        let _ = self.attest_keep(&attestation);
        Ok(attestation)
    }

    /// Begin exact-message hardware preparation while the request stays undecided.
    /// Cancelling before a proved plan commits leaves no executable journal.
    /// # Errors
    /// Refuses changed/expired requests and requests without a hardware-key answer.
    pub fn prepare_hardware_attestation(
        &mut self,
        id: &str,
        shown: &str,
        via: &str,
    ) -> Result<HardwareAttestation> {
        ensure(matches!(via, "gui" | "cli"), Error::Forbidden)?;
        let now = now_ms();
        self.expire_approvals(now)?;
        let request = self.approval_record(id)?;
        ensure(
            hex::encode(*request.digest()) == shown,
            Error::IntegrityFailed,
        )?;
        ensure(
            matches!(
                request.action,
                Action::Attest { .. } | Action::AttestAction { .. }
            ),
            Error::UnsupportedProtocol,
        )?;
        ensure(
            matches!(
                self.approval_presence(id)?,
                Some((crate::approval::Ask::Hardware(..), _))
            ),
            Error::Forbidden,
        )?;
        let mut run = self.attest_run(&request)?;
        self.attest_waiting(&run, now)?;
        run.request.decided_via = Some(via.into());
        Ok(HardwareAttestation { run })
    }

    fn journal_prepared_attestation(
        &mut self,
        request: &mut crate::approval::Request,
        attestation: &Attestation,
        now: u64,
    ) -> Result<()> {
        request.state = crate::approval::State::Executing;
        request.decided_at = Some(now);
        request.updated_at = now;
        request.started = true;
        request.error = None;
        request.execution = Some(attestation.execution_id());
        self.workspace.store.atomic(|_| {
            self.save_attestation(attestation)?;
            self.write_approval(request)
        })?;
        self.running.insert(request.id.clone(), now);
        Ok(())
    }

    fn attest_waiting(&self, run: &AttestRun, now: u64) -> Result<()> {
        self.keys()?;
        ensure(
            self.account()?.id == run.account && self.session_generation == run.generation,
            Error::Locked,
        )?;
        let current = self.approval_record(&run.request.id)?;
        ensure(
            current.state == crate::approval::State::AwaitingUser && now < current.expires_at,
            Error::Expired,
        )?;
        ensure(
            current.expires_at == run.request.expires_at,
            Error::IntegrityFailed,
        )?;
        ensure(
            current.digest() == run.request.digest(),
            Error::IntegrityFailed,
        )
    }

    /// The run of an approved attestation request; needs a login bound to the account.
    pub(crate) fn attest_run(&self, request: &crate::approval::Request) -> Result<AttestRun> {
        let ic = self.session()?.ic.clone();
        let account = self.account()?.clone();
        let (subject, file) = match &request.action {
            Action::Attest {
                statement,
                origin,
                file,
            } => (
                Subject::Statement {
                    statement: statement.clone(),
                    origin: origin.clone(),
                },
                file.clone(),
            ),
            Action::AttestAction { action, .. } => (
                Subject::Action(Box::new(dmsg_protocol::decode_canonical(action)?)),
                None,
            ),
            _ => return Err(Error::InvalidInput("not an attestation".into())),
        };
        Ok(AttestRun {
            authorized: None,
            request: request.clone(),
            subject,
            file,
            ic,
            home: account.home,
            account: account.id,
            generation: self.session_generation,
            attestation: None,
        })
    }

    /// Sign an approved attestation with what [`AttestRun::read`] found,
    /// and journal it before it is sent. A failure settles the request.
    ///
    /// # Errors
    /// Returns `Error::IntegrityFailed` for a file that changed, the product
    /// authority's refusal and [`Self::attest_prepare`]'s errors.
    fn attest_sign(&mut self, run: &mut AttestRun, read: RunRead) -> Result<()> {
        // The person's answer signs within this step only.
        self.authorized = run.authorized.take();
        let signed = self.attest_signed(run, read);
        self.authorized = None;
        match signed {
            Ok(attestation) => {
                run.request.execution = Some(attestation.execution_id());
                run.request.started = true;
                run.attestation = Some(attestation);
                self.save_approval(&run.request)
            }
            Err(error) => {
                self.running.remove(&run.request.id);
                self.finish_approval(&mut run.request, Err(error))
                    .map(|_| ())
            }
        }
    }

    fn attest_signed(&mut self, run: &AttestRun, read: RunRead) -> Result<Attestation> {
        let now = now_ms();
        let state = self.attest_checked_read(run, read, now)?;
        self.attest_sign_with(&run.request.id, run.subject.clone(), &state, now)
    }

    fn attest_checked_read(
        &mut self,
        run: &AttestRun,
        read: RunRead,
        now: u64,
    ) -> Result<crate::account::AccountState> {
        ensure(now < run.request.expires_at, Error::Expired)?;
        if let (Subject::Statement { statement, .. }, Some(file)) = (&run.subject, &run.file) {
            match read.file {
                Some(found) => ensure(
                    Some(found?) == crate::approval::statement_digest(statement),
                    Error::IntegrityFailed,
                )?,
                None => self.check_attest_file(statement, file)?,
            }
        }
        if let Some(inspected) = read.inspected {
            inspected?;
        }
        let state = read.account?;
        self.observe(&run.account, &state.security)?;
        self.observe_hardware(&state.info);
        Ok(state)
    }

    /// Keep what [`AttestRun::send`] got back and settle the request.
    ///
    /// # Errors
    /// Returns the home's refusal, `Error::ExecutionUnknown` while the
    /// outcome is open, and `Error::IntegrityFailed` for an artifact or
    /// receipt that does not match what was signed.
    fn attest_settle(&mut self, run: AttestRun, sent: RunSent) -> Result<Json> {
        let AttestRun {
            mut request,
            attestation,
            ..
        } = run;
        self.running.remove(&request.id);
        let outcome = match (attestation, sent.reply) {
            (None, _) => Err(Error::Expired),
            (Some(_), Err(error)) => Err(error),
            (Some(mut attestation), Ok(Err(refusal))) => {
                attestation.stage = Stage::Failed;
                attestation.error = Some(crate::error_code(&refusal));
                self.save_attestation(&attestation)?;
                Err(refusal)
            }
            // Recorded: a receipt that could not be read yet is read by the
            // reconciler.
            (Some(attestation), Ok(Ok(artifact))) => match sent.receipt {
                Some(Ok(Ok(receipt))) => self
                    .attest_complete(attestation, artifact, receipt)
                    .map(|_| ()),
                _ => Err(Error::ExecutionUnknown),
            },
        };
        self.finish_approval(&mut request, outcome)
    }

    /// Keep a finished attestation as an [`ATTESTATION`] object named by
    /// its execution ID, unless the account already holds it.
    fn attest_keep(&mut self, attestation: &Attestation) -> Result<()> {
        let id = attestation.execution_id();
        if attestation.stage != Stage::Complete || self.workspace.store.head(&id)?.is_some() {
            return Ok(());
        }
        let evidence = Evidence {
            format: EVIDENCE_FORMAT.into(),
            home: self.account()?.home.to_text(),
            attestation: attestation.clone(),
        };
        self.write(ATTESTATION, id, None, false, &canonical(&evidence), None)
            .map(|_| ())
    }

    /// Keep every finished attestation of this device the account does not
    /// hold yet; returns how many were kept.
    ///
    /// # Errors
    /// Returns `Error::Locked` while locked and the content writer's errors.
    pub(crate) fn attest_backfill(&mut self) -> Result<usize> {
        let mut kept = 0;
        for key in self.workspace.store.sealed_keys(PREFIX)? {
            let execution = &key[PREFIX.len()..];
            if self.workspace.store.head(execution)?.is_some() {
                continue;
            }
            if let Some(attestation) = self.workspace.private::<Attestation>(self.keys()?, &key)?
                && attestation.stage == Stage::Complete
            {
                self.attest_keep(&attestation)?;
                kept += 1;
            }
        }
        Ok(kept)
    }

    fn kept_attestation(
        &self,
        id: &str,
        record: &crate::content::EncryptedObject,
    ) -> Result<Evidence> {
        ensure(
            record.kind == ATTESTATION && !record.tombstone,
            Error::NotFound,
        )?;
        ensure(record.id == id, Error::IntegrityFailed)?;
        let evidence: Evidence =
            decode(&record.open(self.environment(), self.roots()?)?, MAX_OBJECT)?;
        ensure(
            evidence.format == EVIDENCE_FORMAT && evidence.attestation.execution_id() == record.id,
            Error::IntegrityFailed,
        )?;
        Ok(evidence)
    }

    fn history_entry(&self, attestation: &Attestation) -> Result<Json> {
        let statement = match &attestation.request {
            Signed::Document(r) => r.statement.clone(),
            Signed::Action(r) => app_action_statement(r)?,
        };
        let device = attestation.request.approval().device_id;
        Ok(json!({
            "execution": attestation.execution_id(), "approval": attestation.approval,
            "stage": attestation.stage, "origin": attestation.request.origin(),
            "created_at": attestation.created_at, "error": attestation.error,
            "device_id": hex::encode(*device), "this_device": device == self.workspace.meta.device_id,
            "statement": statement_view(&statement),
        }))
    }

    /// This device's attestations and those the account keeps from its
    /// other devices, newest first.
    ///
    /// # Errors
    /// Returns `Error::Locked` while locked.
    pub fn attest_history(&self) -> Result<Vec<Json>> {
        let keys = self.keys()?;
        let mut items = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for key in self.workspace.store.sealed_keys(PREFIX)? {
            let Some(attestation) = self.workspace.private::<Attestation>(keys, &key)? else {
                continue;
            };
            seen.insert(attestation.execution_id());
            items.push(self.history_entry(&attestation)?);
        }
        for row in self.workspace.store.head_objects(ATTESTATION)? {
            if seen.contains(&row.item) {
                continue;
            }
            let record = crate::content::record(&row)?;
            if record.tombstone {
                continue;
            }
            let evidence = self.kept_attestation(&row.item, &record)?;
            seen.insert(evidence.attestation.execution_id());
            items.push(self.history_entry(&evidence.attestation)?);
        }
        items.sort_by_key(|i| std::cmp::Reverse(i["created_at"].as_u64()));
        Ok(items)
    }

    /// The bundle of a finished attestation, this device's or one the
    /// account keeps.
    ///
    /// # Errors
    /// Returns `Error::NotFound` for an unknown or unfinished one.
    pub fn attest_bundle(&self, execution: &str) -> Result<Bundle> {
        let (attestation, home) = match self.attestation(execution)? {
            Some(attestation) => (attestation, self.account()?.home.to_text()),
            None => {
                let (_, record) = self.current(execution)?;
                let evidence = self.kept_attestation(execution, &record)?;
                (evidence.attestation, evidence.home)
            }
        };
        let (Some(artifact), Some(receipt)) = (&attestation.artifact, &attestation.receipt) else {
            return Err(Error::NotFound);
        };
        let (format, pq_cose_key) = match &artifact.pq_cose_key {
            Some(pq_key) => (BUNDLE_FORMAT_V2.into(), Some(b64(pq_key))),
            None => (BUNDLE_FORMAT.into(), None),
        };
        Ok(Bundle {
            format,
            account: attestation.request.account().to_string(),
            home,
            request_id: attestation.execution_id(),
            cose_sign1: b64(&artifact.cose_sign1),
            cose_key: b64(&artifact.cose_key),
            pq_cose_key,
            receipt: b64(&canonical(receipt)),
        })
    }
}

/// Read attestation history in short local steps, opening each execution
/// once even when its device journal and synced evidence both exist.
/// # Errors
/// As [`Client::attest_history`]; locking interrupts the read.
pub async fn history<H: Hold>(h: &H) -> Result<Vec<Json>> {
    let h = Unlocked::new(h).await?;
    let (own, kept) = h
        .with(|c| {
            Ok((
                c.workspace.store.sealed_keys(PREFIX)?,
                c.workspace.store.head_objects(ATTESTATION)?,
            ))
        })
        .await?;
    let mut items = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for key in own {
        h.with(|c| {
            if let Some(a) = c.workspace.private::<Attestation>(c.keys()?, &key)? {
                seen.insert(a.execution_id());
                items.push(c.history_entry(&a)?);
            }
            Ok(())
        })
        .await?;
    }
    for row in kept {
        if seen.contains(&row.item) {
            continue;
        }
        h.with(|c| {
            let record = crate::content::record(&row)?;
            if !record.tombstone {
                let evidence = c.kept_attestation(&row.item, &record)?;
                items.push(c.history_entry(&evidence.attestation)?);
            }
            Ok(())
        })
        .await?;
    }
    h.with(|_| Ok(())).await?;
    items.sort_by_key(|i| std::cmp::Reverse(i["created_at"].as_u64()));
    Ok(items)
}

/// Ask this device to attest an application action its product prepared
/// (`docs/protocol/app-action.md`), given as canonical CBOR, as a page's
/// `signAction` does but from this device: the current registration must
/// admit it and it must name this account. The request waits in the
/// approval center at most until the action expires; approving asks the
/// product authority before signing. The registration is read without the
/// client.
///
/// # Errors
/// Returns `Error::Locked` while locked, `Error::InvalidInput` for bytes
/// that are not an action or an action of another account, and the
/// admission errors of `validate_action_admission`.
pub async fn action_request<H: Hold>(h: &H, source: &str, bytes: &[u8]) -> Result<Json> {
    h.with(|c| c.keys().map(|_| ())).await?;
    let action: AppAction =
        dmsg_protocol::decode_canonical(bytes).map_err(|_| Error::InvalidInput("action".into()))?;
    let (home, environment) = h
        .with(|c| {
            let account = c.account()?;
            ensure(
                action.signing_account == account.id,
                Error::InvalidInput("ACCOUNT_MISMATCH".into()),
            )?;
            Ok((account.home, c.config.environment.clone()))
        })
        .await?;
    // Commerce is outside the login's delegation targets.
    let ic = h.anonymous().await?;
    let app =
        crate::connect::registration(&ic, home, &environment, &mut None, &action.app_id).await?;
    h.with(|c| {
        let now = now_ms();
        dmsg_protocol::app_action::validate_action_admission(&action, &app, now)?;
        let expires_at = (now + APPROVAL_TTL_MS).min(action.expires_at_ms);
        let request = c.approval_create(
            source,
            Action::AttestAction {
                action: bytes.to_vec().into(),
                // The schema the review renders, from the certified
                // registration that admitted the action.
                schema: app.action_schema.as_ref().map(|s| canonical(s).into()),
            },
            expires_at,
        )?;
        c.approval_view(&request)
    })
    .await
}

/// Send a journaled attestation and keep its artifact and receipt, the user
/// home waited on without the client.
///
/// # Errors
/// Returns `Error::ExecutionUnknown` when the reply is lost and the home's
/// refusal otherwise.
pub(crate) async fn dispatch<H: Hold>(h: &H, mut attestation: Attestation) -> Result<Attestation> {
    let (ic, home) = h
        .with(|c| Ok((c.session()?.ic.clone(), c.account()?.home)))
        .await?;
    let reply: Result<SignedArtifact> = match &attestation.request {
        Signed::Document(request) => ic.update(home, "attest", (request,)).await?,
        Signed::Action(request) => ic.update(home, "attest_app_action", (request,)).await?,
    };
    match reply {
        Ok(artifact) => finish(h, attestation, artifact).await,
        Err(error) => {
            attestation.stage = Stage::Failed;
            attestation.error = Some(crate::error_code(&error));
            h.with(|c| c.save_attestation(&attestation)).await?;
            Err(error)
        }
    }
}

/// Check an artifact against what was signed, then fetch and check its
/// receipt.
async fn finish<H: Hold>(
    h: &H,
    attestation: Attestation,
    artifact: SignedArtifact,
) -> Result<Attestation> {
    let (ic, account) = h
        .with(|c| Ok((c.session()?.ic.clone(), c.account()?.clone())))
        .await?;
    let approval = attestation.request.approval();
    let receipt: Result<CertifiedBatch> = ic
        .query(
            account.home,
            "get_execution_receipt",
            (account.id, approval.request_id),
        )
        .await?;
    let receipt = receipt?;
    h.with(|c| c.attest_complete(attestation, artifact, receipt))
        .await
}

/// Settle an attestation whose outcome is unknown, by its execution ID, the
/// user home waited on without the client.
///
/// # Errors
/// Returns `Error::ExecutionUnknown` while the home's answer is still open,
/// `Error::ResultExpired` once it can no longer be known, and the recorded
/// refusal of a failed one.
pub(crate) async fn reconcile<H: Hold>(h: &H, execution: &str) -> Result<Attestation> {
    let mut attestation = h
        .with(|c| c.attestation(execution)?.ok_or(Error::NotFound))
        .await?;
    match attestation.stage {
        Stage::Complete => return Ok(attestation),
        Stage::Failed | Stage::Expired => {
            return Err(match attestation.error.as_deref() {
                Some("EXPIRED") | None => Error::Expired,
                Some(_) => Error::Forbidden,
            });
        }
        Stage::Lost => return Err(Error::ResultExpired),
        Stage::Unknown => {}
    }
    let (ic, account) = h
        .with(|c| Ok((c.session()?.ic.clone(), c.account()?.clone())))
        .await?;
    let approval = attestation.request.approval().clone();
    let found: Result<SignedArtifact> = ic
        .query(
            account.home,
            "get_attestation",
            (account.id, approval.request_id),
        )
        .await?;
    match found {
        Ok(artifact) => finish(h, attestation, artifact).await,
        Err(Error::ResultExpired) => {
            let state = crate::account::refreshed(h).await?;
            let device = state.device(&approval.device_id);
            // A certified time past the deadline with the sequence
            // unconsumed proves it never ran and never can.
            if state.security.certified_at >= approval.expires_at
                && device.map(|d| d.next_sequence) == Some(approval.sequence)
            {
                attestation.stage = Stage::Expired;
                attestation.error = Some("EXPIRED".into());
                h.with(|c| c.save_attestation(&attestation)).await?;
                return Err(Error::Expired);
            }
            if now_ms() < approval.expires_at {
                // Still valid: sending the same signed request again is
                // safe, the home deduplicates it.
                return dispatch(h, attestation).await;
            }
            // Past the deadline with the sequence used: it may have been
            // recorded, and the home no longer says.
            if state.security.certified_at >= approval.expires_at
                && device.is_some_and(|d| d.next_sequence > approval.sequence)
            {
                attestation.stage = Stage::Lost;
                attestation.error = Some("RESULT_EXPIRED".into());
                h.with(|c| c.save_attestation(&attestation)).await?;
                return Err(Error::ResultExpired);
            }
            Err(Error::ExecutionUnknown)
        }
        Err(error) => Err(error),
    }
}

/// [`verify_online`] with the client's reader and the deployment's user
/// homes, read without the client.
///
/// # Errors
/// As [`verify_bundle`].
pub async fn verify<H: Hold>(h: &H, bundle: &Bundle, file: Option<&Path>) -> Result<Verification> {
    let (ic, homes) = verification_context(h).await?;
    verify_online(&ic, &homes, bundle, file).await
}

/// Trust inputs for local verification, also available while locked. Hosts
/// may run [`verify_bundle`] on a blocking worker before checking current status.
/// # Errors
/// As [`crate::client::homes`].
pub async fn verification_context<H: Hold>(h: &H) -> Result<(crate::ic::Ic, Vec<Principal>)> {
    let homes = crate::client::homes(h).await?;
    Ok((h.reader().await?, homes))
}

/// [`verify_bundle`] under the agent's root key and the user `homes`, then
/// the approving device's present status from the account's certified
/// security, when the evidence names the device and it can be read.
///
/// # Errors
/// As [`verify_bundle`].
pub async fn verify_online(
    ic: &crate::ic::Ic,
    homes: &[Principal],
    bundle: &Bundle,
    file: Option<&Path>,
) -> Result<Verification> {
    let report = verify_bundle(bundle, file, &ic.root_key(), homes)?;
    verify_current(ic, report).await
}

/// Add the device's current certified status to a locally verified report.
/// Both status queries run together; unavailable status stays unknown.
/// # Errors
/// Returns `Error::InvalidInput` for invalid account or home identifiers.
pub async fn verify_current(ic: &crate::ic::Ic, mut report: Verification) -> Result<Verification> {
    let account: AccountId = report
        .account
        .parse()
        .map_err(|_| dmsg_types::invalid("account"))?;
    let home = Principal::from_text(&report.home).map_err(|_| dmsg_types::invalid("home"))?;
    let Some(device) = report
        .device_id
        .as_ref()
        .and_then(|id| hex::decode(id).ok())
        .and_then(|b| b.try_into().ok())
        .map(Hash::new)
    else {
        return Ok(report);
    };
    // Offline, the present status stays unknown; the evidence stands alone.
    type Bundled = (
        dmsg_types::user::SecuritySnapshot,
        std::collections::BTreeMap<Hash, dmsg_types::user::Device>,
    );
    let (batch, devices): (Result<Result<CertifiedBatch>>, Result<Result<Bundled>>) = futures_util::join!(
        ic.query(home, "security_snapshot_batch", (vec![account],)),
        ic.query(home, "get_device_bundle", (account,))
    );
    if let (Ok(Ok(batch)), Ok(Ok((_, devices)))) = (batch, devices)
        && let Ok(security) = crate::account::verify_security(
            home,
            &account,
            &batch,
            devices,
            &ic.root_key(),
            now_ms(),
        )
    {
        report.current = match security.device(&device) {
            Some(d) if d.revoked_at.is_none() => "active",
            Some(_) => "revoked",
            None => "unknown",
        }
        .into();
    }
    Ok(report)
}

/// Whether this device can sign now, and for request `id` its purpose:
/// a login, `FormalApprove` on this device, a policy that is not frozen and
/// allows the purpose, and the month's allowance as last read. `blockers`
/// names what stops it (`AUTH_REQUIRED`, `FORMAL_APPROVE`, `FROZEN`,
/// `PURPOSE`); an allowance used up is a `warnings` entry (`QUOTA`), since
/// the plan may have changed since it was read. The user home is waited on
/// without the client.
///
/// # Errors
/// Returns `Error::Locked` while locked and `Error::NotFound` for an
/// unknown request.
pub async fn attest_readiness<H: Hold>(h: &H, id: Option<&str>) -> Result<Json> {
    let bound = Unlocked::new(h).await?;
    let h = &bound;
    let (account, purpose, ic, device_id) = h
        .with(|c| {
            c.keys()?;
            let purpose = match id {
                None => None,
                Some(id) => match c.approval_record(id)?.action {
                    Action::Attest { statement, .. } => Some(statement_purpose(&statement)),
                    Action::AttestAction { .. } => Some(dmsg_types::KeyPurpose::AppAction),
                    Action::Connect { operation, .. } => c.connect_purpose(&operation)?,
                    _ => None,
                },
            };
            let ic = c.session().ok().map(|s| s.ic.clone());
            Ok((
                c.account()?.clone(),
                purpose,
                ic,
                c.workspace.meta.device_id,
            ))
        })
        .await?;
    let formal = |capabilities: &[Capability]| capabilities.contains(&Capability::FormalApprove);
    // An answer the home could not give, or an older one than this device
    // has seen, leaves both unknown.
    let (formal_approve, policy, pq_signing_ready) = match &ic {
        Some(ic) => {
            let state = match crate::account::read_account(ic, account.home, &account.id).await {
                Ok(state) => {
                    h.with(|c| c.observe(&account.id, &state.security).map(|()| state))
                        .await
                }
                Err(error) => Err(error),
            };
            match state {
                Ok(state) => (
                    state
                        .active(&device_id)
                        .ok()
                        .map(|d| formal(&d.input.capabilities)),
                    Some(state.info.sensitive_policy.clone()),
                    state
                        .security
                        .pq_commitments
                        .get(&device_id)
                        .is_some_and(|c| {
                            c.sig_suite.as_deref() == Some(crate::pqc::MLDSA65_SUITE)
                                && c.sig_digest.is_some()
                        }),
                ),
                Err(_) => (None, None, false),
            }
        }
        None => {
            let reader = h.reader().await?;
            let security =
                match crate::account::fetch_security(&reader, account.home, &account.id).await {
                    Ok(security) => {
                        h.with(|c| c.observe(&account.id, &security).map(|()| security))
                            .await
                    }
                    Err(error) => Err(error),
                };
            match security {
                Ok(security) => (
                    security
                        .active(&device_id)
                        .ok()
                        .map(|d| formal(&d.input.capabilities)),
                    None,
                    security.pq_commitments.get(&device_id).is_some_and(|c| {
                        c.sig_suite.as_deref() == Some(crate::pqc::MLDSA65_SUITE)
                            && c.sig_digest.is_some()
                    }),
                ),
                Err(_) => (None, None, false),
            }
        }
    };
    let usage = h
        .with(|c| {
            let month = dmsg_protocol::billing::month_utc(now_ms())?;
            Ok(c.workspace
                .private::<(u64, ExecutionUsage)>(c.keys()?, USAGE_NOW)?
                .filter(|(_, u)| u.month_utc == month && u.account_id == account.id))
        })
        .await?;
    let login = ic.is_some();
    let mut blockers = Vec::new();
    if !login {
        blockers.push("AUTH_REQUIRED");
    }
    if formal_approve == Some(false) {
        blockers.push("FORMAL_APPROVE");
    }
    if let Some(policy) = &policy {
        if policy.frozen {
            blockers.push("FROZEN");
        }
        if purpose
            .as_ref()
            .is_some_and(|p| !policy.allowed_purposes.contains(p))
        {
            blockers.push("PURPOSE");
        }
    }
    let warnings: Vec<&str> = usage
        .as_ref()
        .filter(|(_, u)| u.charged_units >= u.allowed_units)
        .map(|_| "QUOTA")
        .into_iter()
        .collect();
    Ok(json!({
        "ready": blockers.is_empty(),
        "blockers": blockers,
        "warnings": warnings,
        "login": login,
        "formal_approve": formal_approve,
        "pq_signing_ready": pq_signing_ready,
        "purpose": purpose.map(|p| format!("{p:?}")),
        "policy": policy.map(|p| json!({
            "frozen": p.frozen,
            "allowed_purposes": p.allowed_purposes.iter().map(|p| format!("{p:?}")).collect::<Vec<_>>(),
            "daily_executions": p.daily_executions,
        })),
        "usage": usage.map(|(at, u)| json!({
            "allowed": u.allowed_units,
            "charged": u.charged_units,
            "remaining": u.allowed_units.saturating_sub(u.charged_units),
            "read_at": at,
        })),
    }))
}

fn prepare_attestation_thumbprint(signing_pub: &Hash) -> Result<Hash> {
    dmsg_protocol::key_thumbprint(&dmsg_protocol::public_cose_key(
        &[],
        signing_pub.as_slice(),
    )?)
}

fn prepare_pq_attestation_thumbprint(pq_signing_pub: &[u8]) -> Result<Hash> {
    dmsg_protocol::key_thumbprint(&dmsg_protocol::public_pq_cose_key(&[], pq_signing_pub)?)
}

fn usage_view(u: &ExecutionUsage) -> Json {
    json!({"month":u.month_utc,"allowed":u.allowed_units,"charged":u.charged_units,
        "remaining":u.allowed_units.saturating_sub(u.charged_units),"valid_until_ms":u.valid_until_ms})
}

/// Local presentation only. Never refresh a lease from a background cache lookup.
pub fn cached_execution_usage(c: &Client) -> Result<Option<Json>> {
    let now = now_ms();
    let month = dmsg_protocol::billing::month_utc(now)?;
    let account = c.account()?.id;
    Ok(c.workspace
        .private::<(u64, ExecutionUsage)>(c.keys()?, USAGE_NOW)?
        .filter(|(_, u)| u.account_id == account && u.month_utc == month && u.valid_until_ms > now)
        .map(|(_, u)| usage_view(&u)))
}

/// This account's formal-execution allowance for the current month,
/// refreshed from its plan, and the months archived in the workspace, the
/// user home waited on without the client. The home keeps an account's
/// ledgers for this month and the last, and the first refresh of a month
/// drops older ones, so finished months it still holds are archived first.
///
/// # Errors
/// Returns `Error::AuthRequired` without a login.
pub async fn execution_usage<H: Hold>(h: &H) -> Result<Json> {
    let bound = Unlocked::new(h).await?;
    let h = &bound;
    h.ensure_login().await?;
    let (account, ic) = h
        .with(|c| Ok((c.account()?.clone(), c.session()?.ic.clone())))
        .await?;
    let now = now_ms();
    let earlier = |month: u32| {
        if month % 100 == 1 {
            month - 89
        } else {
            month - 1
        }
    };
    let last = earlier(dmsg_protocol::billing::month_utc(now)?);
    let older = earlier(last);
    let (recent, previous, usage) = futures_util::join!(
        ic.query::<_, Result<ExecutionUsage>>(
            account.home,
            "get_execution_usage",
            (account.id, last)
        ),
        ic.query::<_, Result<ExecutionUsage>>(
            account.home,
            "get_execution_usage",
            (account.id, older)
        ),
        ic.update::<_, Result<ExecutionUsage>>(
            account.home,
            "refresh_execution_entitlement",
            (account.id,)
        )
    );
    let usage = usage??;
    let mut archived = Vec::new();
    for (month, found) in [(last, recent), (older, previous)] {
        let found = match found? {
            Err(Error::NotFound) => continue,
            found => found?,
        };
        ensure(
            found.account_id == account.id && found.month_utc == month,
            Error::IntegrityFailed,
        )?;
        archived.push((month, found));
    }
    h.with(|c| {
        let now = now_ms();
        ensure(
            usage.account_id == account.id && usage.valid_until_ms > now,
            Error::IntegrityFailed,
        )?;
        c.workspace.store.atomic(|_| {
            for (month, usage) in &archived {
                c.workspace
                    .put_private(c.keys()?, &format!("{USAGE}{month}"), usage)?;
            }
            c.workspace
                .put_private(c.keys()?, USAGE_NOW, &(now, &usage))
        })?;
        let mut history = c
            .workspace
            .store
            .sealed_keys(USAGE)?
            .iter()
            .map(|key| {
                c.workspace
                    .private::<ExecutionUsage>(c.keys()?, key)?
                    .ok_or(Error::IntegrityFailed)
            })
            .collect::<Result<Vec<_>>>()?;
        history.sort_by_key(|u| std::cmp::Reverse(u.month_utc));
        let mut current = usage_view(&usage);
        current["history"] = history.iter().map(usage_view).collect();
        Ok(current)
    })
    .await
}

#[cfg(test)]
#[path = "attest_tests.rs"]
mod tests;
