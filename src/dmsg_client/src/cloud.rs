//! The dmsg-cloud/1 device API (`docs/protocol/cloud_zh.md`): certified
//! security evidence, device-signed commands and HTTP proof of possession
//! (COSE_Sign1), and ciphertext chunks.
//!
//! Requests carry no `Origin` and no cookies, follow no redirects and bound
//! every response. Safe reads retry within a bounded budget; callers reconcile mutations by
//! their request ID. A [`Presigned`] command carries its own proofs, so it
//! can be submitted, and its outcome read, without the device key until its
//! deadline.

use crate::codec::{CLIENT_CBOR, b64, canonical, decode, sha256, unb64};
use crate::crypto::Key;
use cose2::{
    Header, Label, Sign1Message, Verifier as CoseVerifier,
    cwt::Claims,
    ed25519::{Ed25519Signer, Ed25519Verifier},
    iana,
};
use dmsg_types::{Error, Hash, Result, ensure, user::Device};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_bytes::{ByteBuf, Bytes};
use serde_json::Value as Json;
use std::collections::BTreeMap;
use url::Url;

/// Protocol identifier inside every signed payload.
pub const CLOUD_PROTOCOL: &str = "dmsg-cloud/1";
/// COSE `typ` of a device command.
pub const COMMAND_PROFILE: &str = "application/vnd.dmsg.command+cose;v=1";
/// COSE `typ` of an HTTP proof of possession.
pub const HTTP_PROFILE: &str = "application/vnd.dmsg.http-pop+cose;v=1";
/// Largest ciphertext chunk: 1 MiB of plaintext plus the AEAD framing.
pub const MAX_CHUNK: usize = 1024 * 1024 + 64;
/// Largest security evidence the relay accepts.
pub const MAX_EVIDENCE: usize = 256 * 1024;
/// A signed request is valid for at most this long.
pub const FRESHNESS_MS: u64 = 60_000;
/// Deadline the client gives its own requests.
const REQUEST_MS: u64 = 45_000;
const MAX_JSON: usize = 2 * 1024 * 1024;

/// A device signing cloud requests for one account.
pub struct Signer<'a> {
    /// The account's issuer URI.
    pub issuer: &'a str,
    /// The signing device.
    pub device_id: Hash,
    /// Security epoch of the evidence in use.
    pub security_epoch: u64,
    /// The device's Ed25519 seed.
    pub seed: &'a Key,
    /// When the evidence in use stops being fresh, in Unix milliseconds.
    pub expires_at: u64,
}

impl Signer<'_> {
    /// The deadline of a request signed at `now`, within the evidence lifetime.
    ///
    /// # Errors
    /// Returns `Error::PolicyStale` when the evidence leaves no valid deadline.
    pub fn deadline(&self, now: u64) -> Result<u64> {
        let deadline = (now + REQUEST_MS).min(self.expires_at);
        check_deadline(deadline, now)?;
        Ok(deadline)
    }
}

/// `now < deadline <= now + 60 s`.
///
/// # Errors
/// Returns `Error::PolicyStale` otherwise.
pub fn check_deadline(deadline: u64, now: u64) -> Result<()> {
    ensure(
        now < deadline && deadline <= now + FRESHNESS_MS,
        Error::PolicyStale,
    )
}

// The optional public route can be absent or refused by an older relay or an
// edge proxy. Only a successful response provides bytes to verify.
fn pq_key_http_error(status: reqwest::StatusCode) -> Error {
    if status == reqwest::StatusCode::NOT_FOUND {
        Error::NotFound
    } else {
        Error::Unavailable(format!("relay: HTTP {status}"))
    }
}

/// One raw post-quantum public-key blob mirrored to the relay's
/// content-addressed public store (`POST /v1/accounts/{account}/pq-keys`).
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub(crate) struct PqKeyUploadItem {
    /// 64-character lowercase hex device ID.
    pub device_id: String,
    /// `"kem"` or `"sig"`.
    pub kind: &'static str,
    /// Protocol suite identifier.
    pub suite: String,
    /// Full raw public key bytes.
    pub public_key: ByteBuf,
}

/// Certified account evidence the relay verifies before trusting a device.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Evidence {
    /// Always 1.
    pub schema: u8,
    /// The user home, as Principal text.
    pub canister: String,
    /// The IC certificate, base64url.
    pub certificate: String,
    /// One entry per account.
    pub entries: Vec<EvidenceEntry>,
}

/// One account's certified leaf, with optional companion `pq/<account>` proof.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct EvidenceEntry {
    /// Account ID text.
    pub account_id: String,
    /// The certified security snapshot, base64url.
    pub value: String,
    /// The hash-tree witness, base64url.
    pub witness: String,
    /// Canonical CBOR of the complete device map, base64url.
    pub devices: String,
    /// Certified `pq/<account>` leaf (`PqSnapshot`), base64url; absent when
    /// the account has no PQ leaf yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_value: Option<String>,
    /// Hash-tree witness for `pq/<account>` under the same IC certificate
    /// (proves either presence of `pq_value` or certified absence).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_witness: Option<String>,
    /// Canonical CBOR of `BTreeMap<Hash, DevicePqCommitment>` matching
    /// `PqSnapshot.pq_keys_root`, base64url.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_commitments: Option<String>,
}

#[derive(Serialize)]
struct Command<'a, P> {
    protocol: &'a str,
    action: &'a str,
    security_epoch: u64,
    request_id: &'a str,
    deadline: u64,
    payload: &'a P,
}

#[derive(Serialize)]
struct HttpProof<'a> {
    protocol: &'a str,
    security_epoch: u64,
    request_id: &'a str,
    deadline: u64,
    audience: &'a str,
    method: &'a str,
    target: &'a str,
    body_digest: &'a str,
}

const PROFILE_CRITICAL: [Label; 2] = [
    Label::Int(iana::HeaderParameterCwtClaims),
    Label::Int(iana::HeaderParameterTyp),
];

struct ProfileVerifier(Ed25519Verifier);

impl CoseVerifier for ProfileVerifier {
    fn alg(&self) -> Option<Label> {
        self.0.alg()
    }

    fn understood_critical_headers(&self) -> &[Label] {
        &PROFILE_CRITICAL
    }

    fn verify(&self, data: &[u8], signature: &[u8]) -> std::result::Result<(), cose2::Error> {
        self.0.verify(data, signature)
    }
}

/// The protected header `{1: -19, 2: [15, 16], 3: "application/cbor",
/// 4: kid, 15: {1: issuer}, 16: typ}`.
fn profile_header(kid: &[u8], issuer: &str, typ: &str) -> Header {
    let mut claims = Claims::new();
    claims.issuer = Some(issuer.into());
    let mut header = Header::new();
    header
        .set_alg(iana::AlgorithmEd25519)
        .set_crit([iana::HeaderParameterCwtClaims, iana::HeaderParameterTyp])
        .set_content_type("application/cbor")
        .set_kid(kid.to_vec())
        .set_typ(typ);
    header
        .set_cwt_claims(&claims)
        .expect("issuer CWT claim encodes");
    header
}

/// Tagged COSE_Sign1 (Ed25519, empty external AAD) over a canonical payload,
/// as base64url.
fn sign_profile<T: Serialize>(signer: &Signer<'_>, typ: &str, body: &T) -> String {
    let ed = Ed25519Signer::from_secret_key(signer.seed, None)
        .expect("32-byte device Ed25519 signing seed");
    let mut msg = Sign1Message::new(Some(canonical(body)));
    msg.protected = profile_header(signer.device_id.as_slice(), signer.issuer, typ);
    b64(&msg
        .sign_and_encode(&ed, None)
        .expect("valid profile Sign1Message"))
}

/// A device command `{protocol, action, security_epoch, request_id, deadline, payload}`.
pub fn sign_command<P: Serialize>(
    signer: &Signer<'_>,
    action: &str,
    payload: &P,
    request_id: &str,
    deadline: u64,
) -> String {
    sign_profile(
        signer,
        COMMAND_PROFILE,
        &Command {
            protocol: CLOUD_PROTOCOL,
            action,
            security_epoch: signer.security_epoch,
            request_id,
            deadline,
            payload,
        },
    )
}

/// A device command as signed.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CommandBody<P> {
    /// Always [`CLOUD_PROTOCOL`].
    pub protocol: String,
    /// The action, such as `dmsg/channel/control/v1`.
    pub action: String,
    /// Security epoch of the evidence the device signed with.
    pub security_epoch: u64,
    /// Request ID, hex.
    pub request_id: String,
    /// Submission deadline in Unix milliseconds.
    pub deadline: u64,
    /// The action's payload.
    pub payload: P,
}

/// A tagged COSE_Sign1 device command, parsed once. The issuer and device
/// it claims are read without trusting them: the caller finds the device
/// among the issuer's certified devices, then [`Self::verify`]s it.
pub struct SignedCommand {
    msg: Sign1Message,
    /// The issuer the header claims.
    pub issuer: String,
    /// The device the header claims.
    pub kid: Hash,
}

impl SignedCommand {
    /// Parse a command whose header is exactly the one its claimed signer
    /// would produce.
    ///
    /// # Errors
    /// A malformed command returns `Error::IntegrityFailed`.
    pub fn parse(cose: &str) -> Result<Self> {
        let bytes = unb64(cose)?;
        let msg = Sign1Message::from_tagged_canonical_slice_with_options(
            &bytes,
            &CLIENT_CBOR.with_max_bytes(262_144),
        )
        .map_err(|_| Error::IntegrityFailed)?;
        ensure(
            msg.unprotected.is_empty() && msg.payload.is_some(),
            Error::IntegrityFailed,
        )?;
        let kid = Hash::new(
            msg.protected
                .kid()
                .ok()
                .flatten()
                .ok_or(Error::IntegrityFailed)?
                .try_into()
                .map_err(|_| Error::IntegrityFailed)?,
        );
        let issuer = msg
            .protected
            .cwt_claims()
            .ok()
            .flatten()
            .and_then(|claims| claims.issuer)
            .ok_or(Error::IntegrityFailed)?;
        // The whole header must be the one this signer would produce.
        let expected = profile_header(kid.as_slice(), &issuer, COMMAND_PROFILE)
            .to_vec()
            .map_err(|_| Error::IntegrityFailed)?;
        ensure(msg.protected_raw() == expected, Error::IntegrityFailed)?;
        Ok(Self { msg, issuer, kid })
    }

    /// Verify the command with its device's signing key and return the
    /// whole body; `action`, when given, must be the command's. A historical
    /// command stays valid after its deadline; only submission checks
    /// freshness.
    ///
    /// # Errors
    /// Another action or a bad signature returns `Error::IntegrityFailed`.
    pub fn verify<P: DeserializeOwned + Serialize>(
        &self,
        signing_pub: &Hash,
        action: Option<&str>,
    ) -> Result<CommandBody<P>> {
        let verifier = ProfileVerifier(
            Ed25519Verifier::from_public_key(signing_pub.as_slice(), None)
                .map_err(|_| Error::IntegrityFailed)?,
        );
        self.msg
            .verify(&verifier, None)
            .map_err(|_| Error::IntegrityFailed)?;
        let payload = self.msg.payload.as_deref().ok_or(Error::IntegrityFailed)?;
        let body: CommandBody<P> = decode(payload, 262_144)?;
        ensure(
            body.protocol == CLOUD_PROTOCOL && action.is_none_or(|a| body.action == a),
            Error::IntegrityFailed,
        )?;
        Ok(body)
    }
}

/// Verify a stored device command of `action` from one of the account's
/// certified devices and return its payload. A historical command stays
/// valid after its deadline; only submission checks freshness.
///
/// # Errors
/// An unknown device, another issuer or action, or a bad signature returns
/// `Error::IntegrityFailed`.
pub fn verify_command<P: DeserializeOwned + Serialize>(
    cose: &str,
    issuer: &str,
    devices: &BTreeMap<Hash, Device>,
    action: &str,
) -> Result<P> {
    verify_signed_command(cose, issuer, devices, action).map(|(_, payload)| payload)
}

/// [`verify_command`], also returning the signing device.
///
/// # Errors
/// As [`verify_command`].
pub fn verify_signed_command<P: DeserializeOwned + Serialize>(
    cose: &str,
    issuer: &str,
    devices: &BTreeMap<Hash, Device>,
    action: &str,
) -> Result<(Hash, P)> {
    let command = SignedCommand::parse(cose)?;
    ensure(command.issuer == issuer, Error::IntegrityFailed)?;
    let device = devices.get(&command.kid).ok_or(Error::IntegrityFailed)?;
    let body = command.verify(&device.input.signing_pub, Some(action))?;
    Ok((command.kid, body.payload))
}

/// The `X-Dmsg-Pop` proof over the exact request bytes.
///
/// # Errors
/// A URL with a fragment, credentials, encoded slashes or a repeated query
/// key returns `Error::InvalidInput`.
pub fn sign_http(
    signer: &Signer<'_>,
    url: &Url,
    method: &str,
    body: &[u8],
    request_id: &str,
    deadline: u64,
) -> Result<String> {
    let target = canonical_target(url)?;
    Ok(sign_profile(
        signer,
        HTTP_PROFILE,
        &HttpProof {
            protocol: CLOUD_PROTOCOL,
            security_epoch: signer.security_epoch,
            request_id,
            deadline,
            audience: &url.origin().ascii_serialization(),
            method,
            target: &target,
            body_digest: &hex::encode(*sha256(body)),
        },
    ))
}

/// Path plus sorted query, as the HTTP proof signs it.
///
/// # Errors
/// Returns `Error::InvalidInput` for a URL the relay would refuse.
pub fn canonical_target(url: &Url) -> Result<String> {
    let path = url.path();
    let lower = path.to_ascii_lowercase();
    ensure(
        url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && !lower.contains("%2f")
            && !lower.contains("%5c")
            && !path.contains('\\'),
        dmsg_types::invalid("target"),
    )?;
    let mut pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    let mut keys: Vec<&String> = pairs.iter().map(|(k, _)| k).collect();
    keys.sort();
    keys.dedup();
    ensure(keys.len() == pairs.len(), dmsg_types::invalid("query"))?;
    pairs.sort();
    if pairs.is_empty() {
        return Ok(path.to_string());
    }
    let query = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish();
    Ok(format!("{path}?{query}"))
}

/// A device command signed ahead together with the proofs to submit it and
/// to read its operation; none of it is secret.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Presigned {
    /// The request ID, hex.
    pub request_id: String,
    /// The deadline of the command and both proofs.
    pub deadline: u64,
    /// Path of the POST.
    pub path: String,
    /// Canonical CBOR `{cose_sign1}`.
    pub body: ByteBuf,
    /// Proof of the POST.
    pub post: String,
    /// Path of the operation the request creates.
    pub status_path: String,
    /// Proof of the GET of that operation.
    pub status: String,
}

#[derive(Serialize)]
struct WireBody<'a> {
    cose_sign1: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    sealed: Option<&'a Bytes>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notification: Option<PublishNotification>,
}

#[derive(Serialize)]
struct InlineUploadBody<'a> {
    cose_sign1: &'a str,
    chunks: Vec<&'a Bytes>,
    manifest: &'a Bytes,
    #[serde(skip_serializing_if = "Option::is_none")]
    evidence: Option<&'a Evidence>,
}

/// Content-free channel publication classification, bound by the HTTP PoP.
/// It never changes the original v1 message/COSE bytes or declares urgency.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishNotification {
    /// Version 1 only.
    pub version: u8,
    /// The sender's verified operation kind, not a recipient preference.
    pub kind: PublishKind,
}

/// Permitted message publication hints; no security/action escalation exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PublishKind {
    /// A new message, attachment or reply.
    Message,
    /// Edit/retraction of an existing message.
    Update,
    /// Background collaboration/control payload.
    Silent,
}

fn command_body(
    path: &str,
    cose: &str,
    sealed: Option<&Bytes>,
    notification: Option<PublishNotification>,
) -> Result<Vec<u8>> {
    if let Some(notice) = notification {
        let channel = path
            .strip_prefix("/v1/channels/")
            .and_then(|s| s.strip_suffix("/messages"));
        ensure(
            notice.version == 1
                && sealed.is_none()
                && channel.is_some_and(crate::channel_log::is_hash),
            Error::InvalidInput("notification publication".into()),
        )?;
    }
    Ok(canonical(&WireBody {
        cose_sign1: cose,
        sealed,
        notification,
    }))
}

/// Largest command body: a connect reply carries up to 512 KiB beside its command.
const MAX_BODY: usize = 640 * 1024;

/// The relay's error code mapped onto the client errors.
pub(crate) fn relay_error(code: &str, message: &str) -> Error {
    match code {
        "NOT_FOUND" => Error::NotFound,
        "POLICY_STALE" => Error::PolicyStale,
        "AUTH_REQUIRED" => Error::AuthRequired,
        "FORBIDDEN" => Error::Forbidden,
        "VERSION_CONFLICT" => Error::VersionConflict,
        "IDEMPOTENCY_CONFLICT" => Error::IdempotencyConflict,
        "QUOTA_EXCEEDED" => Error::QuotaExceeded,
        "INTEGRITY_FAILED" => Error::IntegrityFailed,
        "EXPIRED" => Error::Expired,
        "RESULT_EXPIRED" => Error::ResultExpired,
        "REKEY_REQUIRED" => Error::RekeyRequired,
        "RECOVERY_INCOMPLETE" => Error::RecoveryIncomplete,
        "UNSUPPORTED_PROTOCOL" => Error::UnsupportedProtocol,
        "PENDING" => Error::Pending,
        "LOCKED" => Error::Locked,
        "EXECUTION_UNKNOWN" => Error::ExecutionUnknown,
        "DEVICE_NOT_APPROVED" => Error::DeviceNotApproved,
        "FEE_BLOCKED" => Error::FeeBlocked,
        "TOO_LARGE" => Error::InvalidInput("REQUEST_TOO_LARGE".into()),
        "RESPONSE_TOO_LARGE" => Error::InvalidInput("RESPONSE_TOO_LARGE".into()),
        "SYNC_BUSY" => crate::transport::busy(60_000),
        "MEMBERSHIP_STALE" => Error::MembershipStale,
        "MEMBERSHIP_CLOSING" => Error::MembershipClosing,
        // The channel waits for a new epoch key before anything is published.
        "EPOCH_ROTATING" => Error::RekeyRequired,
        // The channel's head moved since the command was built.
        "UNVERIFIED_HEAD" => Error::VersionConflict,
        "INVALID_INPUT" => Error::InvalidInput(message.into()),
        _ => Error::Unavailable(format!("relay {code}: {message}")),
    }
}

/// A device-signed relay request, signed under the client and sent after
/// it: it holds a proof of possession until its deadline, never the key,
/// so the daemon can wait on the network without holding the client.
pub struct Prepared {
    method: reqwest::Method,
    url: Url,
    /// Canonical CBOR of a POST, or the ciphertext of a PUT.
    body: Option<Vec<u8>>,
    pop: String,
}

impl Prepared {
    pub(crate) fn is_read(&self) -> bool {
        self.method == reqwest::Method::GET
    }
}

/// A relay answer with an absent resource as `None`.
///
/// # Errors
/// Relay errors other than `NotFound`.
pub fn found(reply: Result<Json>) -> Result<Option<Json>> {
    match reply {
        Ok(value) => Ok(Some(value)),
        Err(Error::NotFound) => Ok(None),
        Err(error) => Err(error),
    }
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Network {
    Online,
    Paused,
    Offline,
}

/// Resume the original workspace if creation ends before a new transport is selected.
pub(crate) struct NetworkPause(tokio::sync::watch::Sender<Network>);

impl Drop for NetworkPause {
    fn drop(&mut self) {
        self.0.send_if_modified(|state| {
            if *state == Network::Paused {
                *state = Network::Online;
                return true;
            }
            false
        });
    }
}

/// HTTP client of one relay origin; a clone shares its connections.
#[derive(Clone)]
pub struct Cloud {
    enabled: tokio::sync::watch::Sender<Network>,
    http: reqwest::Client,
    origin: Url,
    local: bool,
    inline_upload_unsupported: std::sync::Arc<std::sync::atomic::AtomicBool>,
    upload_urls_unsupported: std::sync::Arc<std::sync::atomic::AtomicBool>,
    #[cfg(test)]
    scripted: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Cloud {
    /// A client of `origin`, which must be HTTPS or, locally, loopback HTTP.
    ///
    /// # Errors
    /// Returns `Error::InvalidInput` for any other origin.
    pub fn new(origin: &str, local: bool) -> Result<Self> {
        let url = Url::parse(origin).map_err(|_| dmsg_types::invalid("relay"))?;
        let loopback = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
        ensure(
            url.origin().ascii_serialization() == origin.trim_end_matches('/')
                && (url.scheme() == "https" || (local && loopback && url.scheme() == "http")),
            dmsg_types::invalid("relay"),
        )?;
        let http =
            crate::transport::client().map_err(|e| Error::Unavailable(format!("http: {e}")))?;
        Ok(Self {
            http,
            origin: url,
            enabled: tokio::sync::watch::channel(Network::Online).0,
            local,
            inline_upload_unsupported: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            )),
            upload_urls_unsupported: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            #[cfg(test)]
            scripted: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        })
    }

    #[cfg(test)]
    pub(crate) fn set_scripted(&self) {
        self.scripted
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn is_scripted(&self) -> bool {
        self.scripted.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn supports_inline_upload(&self) -> bool {
        !self
            .inline_upload_unsupported
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn disable_inline_upload(&self) {
        self.inline_upload_unsupported
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    pub(crate) fn supports_upload_urls(&self) -> bool {
        !self
            .upload_urls_unsupported
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn disable_upload_urls(&self) {
        self.upload_urls_unsupported
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Anonymous HTTP transport for relay services and public images: no
    /// default credentials or cookies, no redirects, and a request timeout.
    pub(crate) fn http(&self) -> Result<reqwest::Client> {
        ensure(self.network_enabled(), crate::local::only())?;
        Ok(self.http.clone())
    }

    /// Completes when this workspace's outgoing requests must stop, including handles already in flight.
    pub async fn when_offline(&self) {
        let mut enabled = self.enabled.subscribe();
        let _ = enabled.wait_for(|state| *state != Network::Online).await;
    }

    /// Bind direct platform transports to the same workspace boundary as relay requests.
    pub async fn while_online<T>(
        &self,
        work: impl std::future::Future<Output = Result<T>>,
    ) -> Result<T> {
        tokio::select! {
            biased;
            _ = self.when_offline() => Err(crate::local::only()),
            result = work => result,
        }
    }

    pub(crate) fn network_enabled(&self) -> bool {
        *self.enabled.borrow() == Network::Online
    }

    pub(crate) fn network(&mut self, enabled: bool) {
        self.replace_network(if enabled {
            Network::Online
        } else {
            Network::Offline
        });
    }

    pub(crate) fn pause_network(&mut self) -> NetworkPause {
        self.replace_network(Network::Paused);
        NetworkPause(self.enabled.clone())
    }

    fn replace_network(&mut self, state: Network) {
        self.enabled.send_replace(Network::Offline);
        self.enabled = tokio::sync::watch::channel(state).0;
    }

    fn url(&self, path: &str) -> Result<Url> {
        ensure(self.network_enabled(), crate::local::only())?;
        ensure(
            (path.starts_with("/v1/") || path.starts_with("/v2/notifications/"))
                && !path.contains("//")
                && !path.contains('\\'),
            dmsg_types::invalid("path"),
        )?;
        let target = path.split('?').next().unwrap_or(path);
        let local = dmsg_types::LOCAL_ACCOUNT_ID.to_string();
        let mut segments = target.split('/');
        while let Some(kind) = segments.next() {
            if matches!(kind, "accounts" | "users" | "profiles")
                && segments.clone().next() == Some(&local)
            {
                return Err(crate::local::only());
            }
        }
        let url = self
            .origin
            .join(path)
            .map_err(|_| dmsg_types::invalid("path"))?;
        ensure(url.origin() == self.origin.origin(), Error::Forbidden)?;
        canonical_target(&url)?;
        Ok(url)
    }

    async fn exchange(
        &self,
        method: reqwest::Method,
        url: Url,
        body: Option<(Vec<u8>, &str)>,
        pop: Option<String>,
        binary: bool,
    ) -> Result<Reply> {
        self.exchange_authorized(method, url, body, pop, None, binary)
            .await
    }

    async fn exchange_authorized(
        &self,
        method: reqwest::Method,
        url: Url,
        body: Option<(Vec<u8>, &str)>,
        pop: Option<String>,
        receiver: Option<&str>,
        binary: bool,
    ) -> Result<Reply> {
        let finalize =
            url.path().ends_with("/uploads/finalize") || url.path().ends_with("/uploads/inline");
        // Issuing a short-lived admission signature does not create an account
        // or consume the ticket. It is safe to retry despite using POST.
        let admission = method == reqwest::Method::POST && url.path() == "/v1/account-admission";
        // Publishing an identical certified snapshot only refreshes the relay's
        // verified evidence. It changes no account authority or business state.
        // A lost reply must not turn the following read/preflight into an
        // uncertain mutation. The relay still rejects stale/conflicting proofs.
        let evidence = method == reqwest::Method::POST && url.path() == "/v1/security/evidence";
        let promo_preview =
            method == reqwest::Method::POST && url.path() == "/public/promos/preview";
        let mutation = method != reqwest::Method::GET && !admission && !evidence && !promo_preview;
        let inventory = !mutation && url.path().contains("/exports/");
        let upload_urls = method == reqwest::Method::GET && url.path().ends_with("/upload-urls");
        let pq_key_read =
            method == reqwest::Method::GET && url.path().starts_with("/public/pq-keys/");
        let mut request = self.http.request(method, url);
        if let Some((bytes, content_type)) = body {
            request = request
                .header(reqwest::header::CONTENT_TYPE, content_type)
                .body(bytes);
        }
        if let Some(pop) = pop {
            request = request.header("x-dmsg-pop", pop);
        }
        if let Some(receiver) = receiver {
            request = request.bearer_auth(receiver);
        }
        let request = request
            .build()
            .map_err(|_| dmsg_types::invalid("request"))?;
        let limit = if pq_key_read {
            4096
        } else if binary {
            MAX_CHUNK
        } else {
            MAX_JSON
        };
        let policy = if finalize {
            crate::transport::FINALIZE
        } else if mutation {
            crate::transport::WRITE
        } else if pq_key_read {
            crate::transport::READ
        } else if binary {
            crate::transport::BULK
        } else if inventory {
            crate::transport::SNAPSHOT_READ
        } else if upload_urls {
            crate::transport::Policy {
                attempts: 1,
                ..crate::transport::READ
            }
        } else {
            crate::transport::READ
        };
        let mut permission = self.enabled.subscribe();
        ensure(
            *permission.borrow_and_update() == Network::Online,
            crate::local::only(),
        )?;
        let response = tokio::select! {
            biased;
            _ = permission.changed() => return Err(if mutation { Error::ExecutionUnknown } else { crate::local::only() }),
            result = crate::transport::send(&self.http, request, "relay", policy, limit) => result,
        }
        .map_err(|e| match e {
            crate::transport::Failure::TooLarge(status) if pq_key_read && !status.is_success() => {
                pq_key_http_error(status)
            }
            crate::transport::Failure::TooLarge(_) => Error::InvalidInput("RESPONSE_TOO_LARGE".into()),
            crate::transport::Failure::Request(_) if mutation => Error::ExecutionUnknown,
            crate::transport::Failure::Request(e) if crate::transport::transient(&e) => {
                crate::transport::unavailable(
                    "relay",
                    crate::diagnostic::Diagnostic::request("relay", &e).reason,
                )
            }
            crate::transport::Failure::Request(_) => {
                Error::Unavailable("relay: transport rejected".into())
            }
        })?;
        let status = response.status();
        if pq_key_read && !status.is_success() {
            return Err(pq_key_http_error(status));
        }
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|h| h.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            .map(|s| s.saturating_mul(1000));
        let octets = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.starts_with("application/octet-stream")
                    || (!pq_key_read && v.starts_with("image/"))
            });
        let data = response.into_body().to_vec();
        if binary && status.is_success() && octets {
            return Ok(Reply::Bytes(data));
        }
        let envelope: Json = match serde_json::from_slice(&data) {
            Ok(envelope) => envelope,
            // An error page of the edge, not the relay's answer: as a lost reply.
            Err(_) if !status.is_success() => {
                if status.as_u16() == 429 {
                    return Err(crate::transport::busy(retry_after.unwrap_or(60_000)));
                }
                return Err(match mutation {
                    true => Error::ExecutionUnknown,
                    false if crate::transport::transient_status(status.as_u16()) => {
                        crate::transport::unavailable("relay", "http")
                    }
                    false => Error::Unavailable(format!("relay: HTTP {status}")),
                });
            }
            Err(_) => {
                crate::diagnostic::Diagnostic::new("relay", "decode").emit();
                return Err(Error::IntegrityFailed);
            }
        };
        match envelope.get("ok").and_then(Json::as_bool) {
            Some(true) if status.is_success() => envelope
                .get("data")
                .cloned()
                .map(Reply::Json)
                .ok_or(Error::IntegrityFailed),
            Some(false) => {
                if status.is_success() {
                    crate::diagnostic::Diagnostic::new("relay", "remote_error").emit();
                }
                let error = &envelope["error"];
                let code = error["code"].as_str().ok_or(Error::IntegrityFailed)?;
                let message = error["message"].as_str().unwrap_or_default();
                // This optional capability has an authenticated chunk-PUT fallback.
                // Preserve its explicit configuration response before normalizing 5xx errors.
                if upload_urls
                    && status.as_u16() == 503
                    && code == "UNAVAILABLE"
                    && message == "R2 upload PUT configuration"
                {
                    return Err(Error::UnsupportedProtocol);
                }
                if code == "SYNC_BUSY" || (status.as_u16() == 429 && code != "QUOTA_EXCEEDED") {
                    return Err(crate::transport::busy(
                        error["retry_after_ms"]
                            .as_u64()
                            .or(retry_after)
                            .unwrap_or(60_000),
                    ));
                }
                let error = relay_error(code, message);
                if !mutation
                    && matches!(error, Error::Unavailable(_))
                    && crate::transport::transient_status(status.as_u16())
                {
                    return Err(crate::transport::unavailable("relay", "http"));
                }
                Err(error)
            }
            _ if status.as_u16() == 429 => {
                Err(crate::transport::busy(retry_after.unwrap_or(60_000)))
            }
            _ => Err(Error::IntegrityFailed),
        }
    }

    /// An admission ticket for `principal` to create an account at `home`,
    /// for a home that requires one.
    ///
    /// # Errors
    /// Relay errors as returned; transient failures are retryable, not an
    /// unknown account creation. A malformed ticket is `Error::IntegrityFailed`.
    pub async fn admission(
        &self,
        home: candid::Principal,
        principal: candid::Principal,
    ) -> Result<dmsg_types::user::AdmissionTicket> {
        #[derive(Serialize)]
        struct Body {
            home: candid::Principal,
            principal: candid::Principal,
        }
        let url = self.url("/v1/account-admission")?;
        let data = self
            .exchange(
                reqwest::Method::POST,
                url,
                Some((canonical(&Body { home, principal }), "application/cbor")),
                None,
                false,
            )
            .await?
            .json()?;
        let signature = crate::codec::unb64(data["signature"].as_str().unwrap_or_default())?;
        Ok(dmsg_types::user::AdmissionTicket {
            expires_at: data["expires_at"].as_u64().ok_or(Error::IntegrityFailed)?,
            signature: dmsg_types::Ed25519Signature::new(
                signature.try_into().map_err(|_| Error::IntegrityFailed)?,
            ),
        })
    }

    /// A public, unauthenticated GET under `/public/`; `None` when absent.
    ///
    /// # Errors
    /// Relay errors other than `NotFound`.
    pub async fn public(&self, path: &str) -> Result<Option<Json>> {
        ensure(
            path.starts_with("/public/") && !path.contains("//") && !path.contains('\\'),
            dmsg_types::invalid("path"),
        )?;
        let url = self
            .origin
            .join(path)
            .map_err(|_| dmsg_types::invalid("path"))?;
        ensure(url.origin() == self.origin.origin(), Error::Forbidden)?;
        match self
            .exchange(reqwest::Method::GET, url, None, None, false)
            .await
            .and_then(Reply::json)
        {
            Ok(value) => Ok(Some(value)),
            Err(Error::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Preview a public promotion code without authenticating a device.
    ///
    /// # Errors
    /// Returns `Error::InvalidInput` for malformed codes and relay errors as returned.
    pub async fn public_promo_preview(&self, code: &str) -> Result<Json> {
        let code = crate::commerce::normalize_promo_code(code)?;
        let url = self
            .origin
            .join("/public/promos/preview")
            .map_err(|_| dmsg_types::invalid("path"))?;
        ensure(url.origin() == self.origin.origin(), Error::Forbidden)?;
        let body = serde_json::to_vec(&serde_json::json!({
            "code": code,
            "surface": "landing",
        }))
        .map_err(|_| dmsg_types::invalid("code"))?;
        self.exchange(
            reqwest::Method::POST,
            url,
            Some((body, "application/json")),
            None,
            false,
        )
        .await?
        .json()
    }

    /// A counted public-share session. POST is idempotent for the same share/session IDs.
    pub(crate) async fn public_share_session(
        &self,
        share: &str,
        session: &str,
        renew: bool,
    ) -> Result<Json> {
        crate::upload::hex_id(share)?;
        crate::upload::hex_id(session)?;
        let path = format!("/public/shares/{share}/downloads/{session}");
        let url = self
            .origin
            .join(&path)
            .map_err(|_| Error::IntegrityFailed)?;
        self.exchange(
            if renew {
                reqwest::Method::GET
            } else {
                reqwest::Method::POST
            },
            url,
            None,
            None,
            false,
        )
        .await
        .and_then(Reply::json)
        .map_err(|e| match e {
            Error::Unavailable(_) => Error::Unavailable("share session unavailable".into()),
            e => e,
        })
    }

    /// Submit one opaque device-pairing candidate using the invitation's
    /// independent bearer credential. The decryption key never crosses HTTP.
    pub(crate) async fn pairing_submit(
        &self,
        account: &dmsg_types::AccountId,
        invite: &Hash,
        submit_token: &Hash,
        sealed: &[u8],
    ) -> Result<Json> {
        #[derive(Serialize)]
        struct Submission<'a> {
            submit_token: &'a Hash,
            sealed: &'a Bytes,
        }
        let path = format!("/v1/device-invites/{account}/{}", hex::encode(**invite));
        self.exchange(
            reqwest::Method::POST,
            self.url(&path)?,
            Some((
                canonical(&Submission {
                    submit_token,
                    sealed: Bytes::new(sealed),
                }),
                "application/cbor",
            )),
            None,
            false,
        )
        .await
        .and_then(Reply::json)
    }

    /// Fetch an immutable raw post-quantum public-key blob from the relay's
    /// public content-addressed store. Callers must validate suite syntax and
    /// domain-separated digest against the account's IC-certified commitment.
    ///
    /// Returns `Ok(None)` when the relay has no copy (`404 NotFound`).
    ///
    /// # Errors
    /// Returns `Error::InvalidInput` for an unknown `kind`,
    /// `Error::IntegrityFailed` for oversized or non-binary replies, and
    /// `Error::Unavailable` on transport errors.
    pub async fn public_pq_key(&self, kind: &str, digest: &Hash) -> Result<Option<Vec<u8>>> {
        ensure(self.network_enabled(), crate::local::only())?;
        ensure(
            matches!(kind, "kem" | "sig"),
            Error::InvalidInput("pq key kind".into()),
        )?;
        let path = format!("/public/pq-keys/{kind}/{}", hex::encode(**digest));
        let url = self
            .origin
            .join(&path)
            .map_err(|_| Error::IntegrityFailed)?;
        match self
            .exchange(reqwest::Method::GET, url, None, None, true)
            .await
        {
            Ok(Reply::Bytes(bytes)) => Ok(Some(bytes)),
            Ok(Reply::Json(_)) | Err(Error::InvalidInput(_)) => Err(Error::IntegrityFailed),
            Err(Error::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Prepare a device-authenticated upload of committed PQ public-key blobs
    /// (`POST /v1/accounts/{account}/pq-keys`) for sending outside the client lock.
    pub(crate) fn prepare_publish_pq_keys(
        &self,
        signer: &Signer<'_>,
        account: &dmsg_types::AccountId,
        items: &[PqKeyUploadItem],
        evidence: Option<&Evidence>,
        now: u64,
    ) -> Result<Prepared> {
        #[derive(Serialize)]
        struct Body<'a> {
            items: &'a [PqKeyUploadItem],
            #[serde(skip_serializing_if = "Option::is_none")]
            evidence: Option<&'a Evidence>,
        }
        ensure(
            !items.is_empty() && items.len() <= 32,
            Error::InvalidInput("pq key upload items".into()),
        )?;
        let path = format!("/v1/accounts/{account}/pq-keys");
        self.prepare_raw(signer, &path, &Body { items, evidence }, now)
    }

    /// Hand the relay certified account evidence.
    ///
    /// # Errors
    /// Relay errors as returned. Transient transport failures use the bounded
    /// read retry policy with the same certificate and return `Unavailable`.
    pub async fn publish_security(&self, evidence: &Evidence) -> Result<()> {
        let body = canonical(evidence);
        ensure(body.len() <= MAX_EVIDENCE, Error::QuotaExceeded)?;
        let url = self.url("/v1/security/evidence")?;
        self.exchange(
            reqwest::Method::POST,
            url,
            Some((body, "application/cbor")),
            None,
            false,
        )
        .await
        .map(|_| ())
    }

    /// A device-authenticated GET.
    ///
    /// # Errors
    /// Relay errors as returned; `Error::NotFound` for an absent resource.
    pub async fn get(&self, signer: &Signer<'_>, path: &str, now: u64) -> Result<Json> {
        self.send(self.prepare_get(signer, path, now)?).await
    }

    /// [`Self::get`] reporting an absent resource as `None`.
    ///
    /// # Errors
    /// Relay errors other than `NotFound`.
    pub async fn find(&self, signer: &Signer<'_>, path: &str, now: u64) -> Result<Option<Json>> {
        found(self.get(signer, path, now).await)
    }

    /// [`Self::get`] signed now and sent later with [`Self::send`].
    pub(crate) fn prepare_get(
        &self,
        signer: &Signer<'_>,
        path: &str,
        now: u64,
    ) -> Result<Prepared> {
        self.prepare_empty(signer, reqwest::Method::GET, path, now)
    }

    /// A device-authenticated POST without a body, as [`Self::prepare_get`]:
    /// a request that asks the relay to act on what it already holds.
    pub(crate) fn prepare_empty_post(
        &self,
        signer: &Signer<'_>,
        path: &str,
        now: u64,
    ) -> Result<Prepared> {
        self.prepare_empty(signer, reqwest::Method::POST, path, now)
    }

    fn prepare_empty(
        &self,
        signer: &Signer<'_>,
        method: reqwest::Method,
        path: &str,
        now: u64,
    ) -> Result<Prepared> {
        let url = self.url(path)?;
        let request_id = hex::encode(crate::crypto::random_id());
        let deadline = signer.deadline(now)?;
        let pop = sign_http(signer, &url, method.as_str(), &[], &request_id, deadline)?;
        Ok(Prepared {
            method,
            url,
            body: None,
            pop,
        })
    }

    /// Send a request signed earlier, within its deadline.
    ///
    /// # Errors
    /// Relay errors as returned; `Error::NotFound` for an absent resource, and
    /// a lost response to a POST is `Error::ExecutionUnknown`.
    pub async fn send(&self, request: Prepared) -> Result<Json> {
        let put = request.method == reqwest::Method::PUT;
        let kind = match put {
            true => "application/octet-stream",
            false => "application/cbor",
        };
        let body = request.body.map(|bytes| (bytes, kind));
        let reply = self
            .exchange(request.method, request.url, body, Some(request.pop), put)
            .await?;
        match put {
            // A stored chunk is all a PUT says.
            true => Ok(Json::Null),
            false => reply.json(),
        }
    }

    /// Sign and post a device command. The HTTP proof and the command share
    /// the request ID and deadline.
    ///
    /// # Errors
    /// Relay errors as returned; a lost response is `Error::ExecutionUnknown`.
    pub async fn post<P: Serialize>(
        &self,
        signer: &Signer<'_>,
        path: &str,
        action: &str,
        payload: &P,
        request_id: &Hash,
        now: u64,
    ) -> Result<Json> {
        self.post_sealed(signer, path, action, payload, request_id, None, now)
            .await
    }

    /// [`Self::post`] with a sealed reply beside the command; the command
    /// commits to its digest.
    ///
    /// # Errors
    /// Relay errors as returned; a lost response is `Error::ExecutionUnknown`.
    #[allow(clippy::too_many_arguments)]
    pub async fn post_sealed<P: Serialize>(
        &self,
        signer: &Signer<'_>,
        path: &str,
        action: &str,
        payload: &P,
        request_id: &Hash,
        sealed: Option<&[u8]>,
        now: u64,
    ) -> Result<Json> {
        let request = self.prepare_post(signer, path, action, payload, request_id, sealed, now)?;
        self.send(request).await
    }

    /// [`Self::post_sealed`] signed now and sent later with [`Self::send`].
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_post<P: Serialize>(
        &self,
        signer: &Signer<'_>,
        path: &str,
        action: &str,
        payload: &P,
        request_id: &Hash,
        sealed: Option<&[u8]>,
        now: u64,
    ) -> Result<Prepared> {
        self.prepare_post_notification(signer, path, action, payload, request_id, sealed, None, now)
    }

    /// Prepare the optional, HTTP-authenticated publication sidecar.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_post_notification<P: Serialize>(
        &self,
        signer: &Signer<'_>,
        path: &str,
        action: &str,
        payload: &P,
        request_id: &Hash,
        sealed: Option<&[u8]>,
        notification: Option<PublishNotification>,
        now: u64,
    ) -> Result<Prepared> {
        ensure(
            notification.is_none() || action == "dmsg/channel/message/v1",
            Error::InvalidInput("notification action".into()),
        )?;
        let url = self.url(path)?;
        let request_id = hex::encode(**request_id);
        let deadline = signer.deadline(now)?;
        let command = sign_command(signer, action, payload, &request_id, deadline);
        let body = command_body(path, &command, sealed.map(Bytes::new), notification)?;
        ensure(
            body.len() <= if sealed.is_some() { MAX_BODY } else { 262_144 },
            Error::QuotaExceeded,
        )?;
        let pop = sign_http(signer, &url, "POST", &body, &request_id, deadline)?;
        Ok(Prepared {
            method: reqwest::Method::POST,
            url,
            body: Some(body),
            pop,
        })
    }

    /// Prepare an inline small-object upload: standard `dmsg/upload/reserve/v1`
    /// command beside its ciphertext chunks, manifest and optional certified evidence.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_inline_upload<P: Serialize>(
        &self,
        signer: &Signer<'_>,
        path: &str,
        plan: &P,
        chunks: &[Vec<u8>],
        manifest: &[u8],
        evidence: Option<&Evidence>,
        request_id: &Hash,
        now: u64,
    ) -> Result<Prepared> {
        let url = self.url(path)?;
        let request_id = hex::encode(**request_id);
        let deadline = signer.deadline(now)?;
        let command = sign_command(
            signer,
            "dmsg/upload/reserve/v1",
            plan,
            &request_id,
            deadline,
        );
        let body = canonical(&InlineUploadBody {
            cose_sign1: &command,
            chunks: chunks.iter().map(|c| Bytes::new(c)).collect(),
            manifest: Bytes::new(manifest),
            evidence,
        });
        ensure(body.len() <= 262_144, Error::QuotaExceeded)?;
        let pop = sign_http(signer, &url, "POST", &body, &request_id, deadline)?;
        Ok(Prepared {
            method: reqwest::Method::POST,
            url,
            body: Some(body),
            pop,
        })
    }

    /// [`Self::post_signed`] as a request to send later, within the
    /// command's deadline.
    ///
    /// # Errors
    /// Returns `Error::Expired` past the deadline.
    pub(crate) fn prepare_signed(
        &self,
        signer: &Signer<'_>,
        path: &str,
        cose: &str,
        request_id: &str,
        deadline: u64,
        now: u64,
    ) -> Result<Prepared> {
        self.prepare_signed_notification(signer, path, cose, request_id, deadline, None, now)
    }

    /// Repost the original command and its original optional sidecar.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_signed_notification(
        &self,
        signer: &Signer<'_>,
        path: &str,
        cose: &str,
        request_id: &str,
        deadline: u64,
        notification: Option<PublishNotification>,
        now: u64,
    ) -> Result<Prepared> {
        ensure(now < deadline, Error::Expired)?;
        let url = self.url(path)?;
        let proof = signer.deadline(now)?.min(deadline);
        let body = command_body(path, cose, None, notification)?;
        ensure(body.len() <= 262_144, Error::QuotaExceeded)?;
        let pop = sign_http(signer, &url, "POST", &body, request_id, proof)?;
        Ok(Prepared {
            method: reqwest::Method::POST,
            url,
            body: Some(body),
            pop,
        })
    }

    /// Post a command signed earlier, such as one whose exact bytes another
    /// account approved, with a fresh proof of possession.
    ///
    /// # Errors
    /// Returns `Error::Expired` past the command's deadline; relay errors as
    /// returned, a lost response is `Error::ExecutionUnknown`.
    pub async fn post_signed(
        &self,
        signer: &Signer<'_>,
        path: &str,
        cose: &str,
        request_id: &str,
        deadline: u64,
        now: u64,
    ) -> Result<Json> {
        self.send(self.prepare_signed(signer, path, cose, request_id, deadline, now)?)
            .await
    }

    /// A POST of a canonical CBOR body that is not a command, such as a
    /// payment proof, with a proof of possession.
    ///
    /// # Errors
    /// Relay errors as returned; a lost response is `Error::ExecutionUnknown`.
    pub async fn post_raw<B: Serialize>(
        &self,
        signer: &Signer<'_>,
        path: &str,
        body: &B,
        now: u64,
    ) -> Result<Json> {
        let request = self.prepare_raw(signer, path, body, now)?;
        self.send(request).await
    }

    /// Prepare a raw CBOR POST for sending outside the client lock.
    pub(crate) fn prepare_raw<B: Serialize>(
        &self,
        signer: &Signer<'_>,
        path: &str,
        body: &B,
        now: u64,
    ) -> Result<Prepared> {
        self.prepare_raw_id(
            signer,
            path,
            body,
            &hex::encode(crate::crypto::random_id()),
            now,
        )
    }

    /// An installation proof binds the same request ID as the outer HTTP PoP.
    pub(crate) fn prepare_raw_id<B: Serialize>(
        &self,
        signer: &Signer<'_>,
        path: &str,
        body: &B,
        request_id: &str,
        now: u64,
    ) -> Result<Prepared> {
        let url = self.url(path)?;
        let body = canonical(body);
        ensure(body.len() <= 262_144, Error::QuotaExceeded)?;
        let deadline = signer.deadline(now)?;
        let pop = sign_http(signer, &url, "POST", &body, request_id, deadline)?;
        Ok(Prepared {
            method: reqwest::Method::POST,
            url,
            body: Some(body),
            pop,
        })
    }

    /// Purpose-limited metadata transport. Never accepts a content path or a
    /// preference write; normal business calls still require device HTTP PoP.
    pub(crate) async fn notification_receive(
        &self,
        path: &str,
        receiver: &str,
        body: Option<&Json>,
    ) -> Result<Json> {
        let action = path.split('?').next().unwrap_or("");
        ensure(
            matches!(
                action,
                "/v2/notifications/feed" | "/v2/notifications/revoke" | "/v1/notifications/revoke"
            ) || action.starts_with("/v2/notifications/routes/")
                || action.starts_with("/v1/notifications/routes/"),
            Error::Forbidden,
        )?;
        let body = body.map(canonical);
        let reply = self
            .exchange_authorized(
                if body.is_some() {
                    reqwest::Method::POST
                } else {
                    reqwest::Method::GET
                },
                self.url(path)?,
                body.map(|b| (b, "application/cbor")),
                None,
                Some(receiver),
                false,
            )
            .await?;
        reply.json()
    }

    /// Sign a command for `path` and the proofs to post it and to read its
    /// operation at `status_path`, all valid until the same deadline.
    ///
    /// # Errors
    /// Returns `Error::PolicyStale` when the evidence leaves no deadline.
    #[allow(clippy::too_many_arguments)]
    pub fn presign<P: Serialize>(
        &self,
        signer: &Signer<'_>,
        path: &str,
        action: &str,
        payload: &P,
        request_id: &Hash,
        status_path: &str,
        now: u64,
    ) -> Result<Presigned> {
        self.presign_notification(
            signer,
            path,
            action,
            payload,
            request_id,
            status_path,
            None,
            now,
        )
    }

    /// Presign with a capability-negotiated sidecar. The stored body and PoP
    /// preserve it on every subsequent submission, including while locked.
    #[allow(clippy::too_many_arguments)]
    pub fn presign_notification<P: Serialize>(
        &self,
        signer: &Signer<'_>,
        path: &str,
        action: &str,
        payload: &P,
        request_id: &Hash,
        status_path: &str,
        notification: Option<PublishNotification>,
        now: u64,
    ) -> Result<Presigned> {
        ensure(
            notification.is_none() || action == "dmsg/channel/message/v1",
            Error::InvalidInput("notification action".into()),
        )?;
        let url = self.url(path)?;
        let status_url = self.url(status_path)?;
        let request_id = hex::encode(**request_id);
        let deadline = signer.deadline(now)?;
        let command = sign_command(signer, action, payload, &request_id, deadline);
        let body = command_body(path, &command, None, notification)?;
        ensure(body.len() <= 262_144, Error::QuotaExceeded)?;
        Ok(Presigned {
            post: sign_http(signer, &url, "POST", &body, &request_id, deadline)?,
            status: sign_http(signer, &status_url, "GET", &[], &request_id, deadline)?,
            request_id,
            deadline,
            path: path.into(),
            body: ByteBuf::from(body),
            status_path: status_path.into(),
        })
    }

    /// The outcome of a presigned command: the stored operation's result,
    /// or, when the relay has none, the result of posting it now.
    ///
    /// # Errors
    /// Returns `Error::Expired` past the deadline; relay errors as returned,
    /// a lost response is `Error::ExecutionUnknown`.
    pub async fn submit(&self, presigned: &Presigned, now: u64) -> Result<Json> {
        self.submit_with_probe(presigned, now, true).await
    }

    /// Post a freshly minted presigned command whose `request_id` has never
    /// been sent before, skipping the redundant initial operation-status GET.
    ///
    /// # Errors
    /// As [`Self::submit`].
    pub async fn submit_fresh(&self, presigned: &Presigned, now: u64) -> Result<Json> {
        self.submit_with_probe(presigned, now, false).await
    }

    async fn submit_with_probe(
        &self,
        presigned: &Presigned,
        now: u64,
        probe_first: bool,
    ) -> Result<Json> {
        ensure(now < presigned.deadline, Error::Expired)?;
        if probe_first {
            let status = self
                .exchange(
                    reqwest::Method::GET,
                    self.url(&presigned.status_path)?,
                    None,
                    Some(presigned.status.clone()),
                    false,
                )
                .await;
            match status.and_then(Reply::json) {
                Ok(found) if found["found"] == true => return Ok(found["result"].clone()),
                Ok(_) | Err(Error::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        self.exchange(
            reqwest::Method::POST,
            self.url(&presigned.path)?,
            Some((presigned.body.to_vec(), "application/cbor")),
            Some(presigned.post.clone()),
            false,
        )
        .await?
        .json()
    }

    /// Upload one ciphertext chunk or manifest.
    ///
    /// # Errors
    /// Relay errors as returned.
    pub async fn put_chunk(
        &self,
        signer: &Signer<'_>,
        path: &str,
        bytes: &[u8],
        now: u64,
    ) -> Result<()> {
        self.send(self.prepare_put(signer, path, bytes, now)?)
            .await
            .map(|_| ())
    }

    /// [`Self::put_chunk`] signed now and sent later with [`Self::send`].
    pub(crate) fn prepare_put(
        &self,
        signer: &Signer<'_>,
        path: &str,
        bytes: &[u8],
        now: u64,
    ) -> Result<Prepared> {
        ensure(
            !bytes.is_empty() && bytes.len() <= MAX_CHUNK,
            Error::QuotaExceeded,
        )?;
        let url = self.url(path)?;
        let request_id = hex::encode(crate::crypto::random_id());
        let deadline = signer.deadline(now)?;
        let pop = sign_http(signer, &url, "PUT", bytes, &request_id, deadline)?;
        Ok(Prepared {
            method: reqwest::Method::PUT,
            url,
            body: Some(bytes.to_vec()),
            pop,
        })
    }

    /// Download one chunk or manifest and check its SHA-256.
    ///
    /// # Errors
    /// A digest mismatch returns `Error::IntegrityFailed`.
    pub async fn get_chunk(
        &self,
        signer: &Signer<'_>,
        path: &str,
        digest: &str,
        now: u64,
    ) -> Result<Vec<u8>> {
        self.send_chunk(self.prepare_get(signer, path, now)?, digest)
            .await
    }

    fn check_storage_url(&self, raw: &str) -> Result<Url> {
        let url = Url::parse(raw).map_err(|_| Error::IntegrityFailed)?;
        let host = url.host_str().unwrap_or_default();
        let s3 = host
            .strip_suffix(".r2.cloudflarestorage.com")
            .is_some_and(|p| {
                let account = p
                    .strip_suffix(".eu")
                    .or_else(|| p.strip_suffix(".fedramp"))
                    .unwrap_or(p);
                account.len() == 32
                    && account
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            });
        ensure(
            url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none()
                && ((url.scheme() == "https" && url.port().is_none() && s3)
                    || (self.local
                        && url.origin() == self.origin.origin()
                        && url.path().starts_with("/__r2/"))),
            Error::IntegrityFailed,
        )?;
        Ok(url)
    }

    /// Fetch ciphertext from an authenticated control response. Never send the
    /// device proof, cookies or URL-bearing network errors to callers/logs.
    pub(crate) async fn download_slot(
        &self,
        slot: &crate::downloads::Slot,
        digest: &str,
    ) -> Result<Vec<u8>> {
        let url = self.check_storage_url(&slot.url)?;
        ensure(
            slot.digest == digest && slot.size <= MAX_CHUNK as u64,
            Error::IntegrityFailed,
        )?;
        let request = self
            .http
            .get(url)
            .build()
            .map_err(|_| Error::IntegrityFailed)?;
        let response = crate::transport::send(
            &self.http,
            request,
            "download",
            crate::transport::BULK,
            slot.size as usize,
        )
        .await
        .map_err(|error| match error {
            crate::transport::Failure::TooLarge(_) => Error::IntegrityFailed,
            crate::transport::Failure::Request(error) if crate::transport::transient(&error) => {
                crate::transport::unavailable(
                    "download",
                    crate::diagnostic::Diagnostic::request("download", &error).reason,
                )
            }
            _ => Error::Unavailable("file download".into()),
        })?;
        match response.status().as_u16() {
            200 => {}
            403 => return Err(Error::Expired),
            404 => return Err(Error::NotFound),
            n if crate::transport::transient_status(n) => {
                return Err(crate::transport::unavailable("download", "http"));
            }
            _ => return Err(Error::IntegrityFailed),
        }
        let bytes = response.into_body().to_vec();
        ensure(
            bytes.len() as u64 == slot.size && hex::encode(*sha256(&bytes)) == digest,
            Error::IntegrityFailed,
        )?;
        Ok(bytes)
    }

    /// Upload immutable ciphertext directly to a short-lived presigned storage URL.
    /// Never sends device proofs, cookies, or URL-bearing errors to callers/logs.
    pub(crate) async fn upload_slot(
        &self,
        slot: &crate::upload::UploadSlot,
        bytes: Vec<u8>,
    ) -> Result<()> {
        use base64::Engine as _;

        let url = self.check_storage_url(&slot.url)?;
        ensure(
            slot.size >= 1 && slot.size <= MAX_CHUNK as u64 && bytes.len() as u64 == slot.size,
            Error::IntegrityFailed,
        )?;
        let actual = sha256(&bytes);
        ensure(hex::encode(*actual) == slot.digest, Error::IntegrityFailed)?;
        let checksum = base64::engine::general_purpose::STANDARD.encode(*actual);
        let size_header = slot.size.to_string();
        ensure(
            slot.signed_headers.len() == 3
                && slot
                    .signed_headers
                    .get("content-length")
                    .map(String::as_str)
                    == Some(size_header.as_str())
                && slot.signed_headers.get("if-none-match").map(String::as_str) == Some("*")
                && slot
                    .signed_headers
                    .get("x-amz-checksum-sha256")
                    .map(String::as_str)
                    == Some(checksum.as_str()),
            Error::IntegrityFailed,
        )?;
        let mut builder = self.http.put(url);
        for (key, value) in &slot.signed_headers {
            builder = builder.header(key.as_str(), value.as_str());
        }
        let request = builder
            .body(bytes)
            .build()
            .map_err(|_| Error::IntegrityFailed)?;
        // The upload scheduler owns retries and refreshes expiring slots between attempts.
        let response = self
            .while_online(async {
                crate::transport::send(
                    &self.http,
                    request,
                    "upload",
                    crate::transport::WRITE,
                    16 * 1024,
                )
                .await
                .map_err(|error| match error {
                    crate::transport::Failure::TooLarge(_) => Error::IntegrityFailed,
                    crate::transport::Failure::Request(error)
                        if crate::transport::transient(&error) =>
                    {
                        crate::transport::unavailable(
                            "upload",
                            crate::diagnostic::Diagnostic::request("upload", &error).reason,
                        )
                    }
                    _ => Error::Unavailable("file upload".into()),
                })
            })
            .await?;
        match response.status().as_u16() {
            // 412 means the immutable content-addressed slot already exists; finalize checks metadata.
            200 | 204 | 412 => Ok(()),
            403 => Err(Error::Expired),
            429 => {
                let seconds = response
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
                    .unwrap_or(60);
                Err(crate::transport::busy(seconds.saturating_mul(1000)))
            }
            400 | 422 => Err(Error::IntegrityFailed),
            n if crate::transport::transient_status(n) => {
                Err(crate::transport::unavailable("upload", "http"))
            }
            _ => Err(Error::Unavailable("file upload".into())),
        }
    }

    /// [`Self::get_chunk`] signed earlier with [`Self::prepare_get`], sent
    /// within its deadline.
    ///
    /// # Errors
    /// As [`Self::get_chunk`].
    pub async fn send_chunk(&self, request: Prepared, digest: &str) -> Result<Vec<u8>> {
        let Reply::Bytes(bytes) = self
            .exchange(request.method, request.url, None, Some(request.pop), true)
            .await?
        else {
            return Err(Error::IntegrityFailed);
        };
        ensure(
            hex::encode(*sha256(&bytes)) == digest,
            Error::IntegrityFailed,
        )?;
        Ok(bytes)
    }
}

enum Reply {
    Json(Json),
    Bytes(Vec<u8>),
}

impl Reply {
    fn json(self) -> Result<Json> {
        match self {
            Reply::Json(value) => Ok(value),
            Reply::Bytes(_) => Err(Error::IntegrityFailed),
        }
    }
}

#[cfg(test)]
#[path = "cloud_tests.rs"]
mod tests;
