//! `dmsg daemon`: the only process that holds keys and state.
//!
//! It listens on a loopback port. `/daemon/status`, `/app/v1` (JSON-RPC 2.0
//! over HTTP POST) and `/ws/app/v1` (the same methods over a WebSocket, with
//! events) need the owner credential and refuse any request with an
//! `Origin`, so web pages cannot even learn whether it runs. The login
//! callback is open only while a login is pending, accepts one POST from its
//! own loopback origin and then closes (`docs/protocol/login-v1_zh.md` §4).
//!
//! Idle for `idle_lock_minutes`, the daemon locks (agents' calls are not
//! the person's activity and never hold it off); versions already signed
//! for submission are still sent by a keyless flush, and with
//! `background_online` the device key stays for sending what needs no reseal.
//! `sync_interval_minutes` paces automatic sync (zero leaves it to explicit
//! requests); while the hint channel is connected a scheduled pass only backs
//! up a lost hint.
//!
//! `daemon/stop` with `if_idle` (updates and restarts) first refuses new
//! requests and background passes, waits for the running operation, and
//! then stops only if nothing approved, no account update and no root
//! rotation is left unsettled; otherwise it answers what is in flight and
//! keeps running (plan DT10). Without `if_idle` it stops after the running
//! operation; unsettled work resumes after the restart either way.
//!
//! Approval requests are answered only through `approval/respond` with
//! `human: true`, which only the desktop approval window and an interactive
//! terminal send. An agent's MCP session (`dmsg mcp`) presents its own
//! credential instead of the owner's, which reaches only `mcp/tools` and
//! `mcp/call` as that Agent ID. The daemon keeps a WebSocket to the relay's
//! hint channel with a bearer token that receives content-free hints, locked
//! or not: a `connect` hint fetches the mailbox, and a `channel` or `inbox`
//! hint, locked, tells the desktop to notify the user.
//!
//! Its run log ([`crate::logs`]) names each call's method, outcome and
//! duration, and each change of a background task's outcome.

use crate::home::{Discovery, Home, Settings};
use crate::params::{absolute, account, hash, optional, parse, source, text, to_json};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{
        DefaultBodyLimit, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::{any, get, post},
};
use base64::Engine;
use dmsg_client::{
    Client,
    account::login_targets,
    approval::{Ask, Decision},
    attest::{Bundle, FileSource, StatementInput},
    client::Warm,
    error_code,
    hold::{Hold, Unlocked},
    library::{Check, VersionCheck, blobs::Blobs},
    login::{DEFAULT_TTL_MS, InteractiveLogin, LoginSession},
    now_ms,
    principal::{self as profile, PrincipalDocument},
};
use dmsg_types::{Error, Result, ensure, user::ControllerRole};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, Notify, broadcast};

#[path = "daemon_sync.rs"]
mod content_sync;
pub(crate) use content_sync::Trigger as SyncTrigger;

/// How often presigned submissions are flushed.
const FLUSH_MS: u64 = 10_000;
/// How often the relay mailbox is polled, and how seldom while hints arrive.
const CONNECT_POLL_MS: u64 = 30_000;
const CONNECT_POLL_HINTED_MS: u64 = 300_000;
/// The library's daily self-check waits for this much quiet at the device.
const CHECK_IDLE_MS: u64 = 60_000;
/// A self-check that could not finish is tried again after this long.
const CHECK_RETRY_MS: u64 = 3_600_000;
/// The app protocol `initialize` reports.
const APP_PROTOCOL: &str = "dmsg-app/1";
/// The largest request body and WebSocket message: an agent's 8 MiB
/// `dmsg_files_write` is about 11 MiB as base64 in JSON.
const MAX_REQUEST: usize = 16 * 1024 * 1024;

/// The JSON-RPC methods of `/app/v1` and `/ws/app/v1`.
const METHODS: [&str; 80] = [
    "session/status",
    "session/login",
    "session/login_result",
    "session/accounts",
    "session/switch",
    "session/unlock",
    "session/local_counts",
    "session/local_create",
    "session/local_unlock",
    "session/local_password",
    "session/local_delete",
    "local_import/preview",
    "local_import/commit",
    "local_import/status",
    "local_import/cancel",
    "session/lock",
    "session/logout",
    "session/fast_unlock",
    "session/device_bound",
    "session/migrate_device_bound",
    "account/create",
    "account/show",
    "device/pair_request",
    "device/pair_inspect",
    "device/pair_scan",
    "qr/png",
    "device/pair_invite",
    "device/join_invitation",
    "device/saved_invitation",
    "device/pair_invite_status",
    "device/pair_invite_cancel",
    "device/approve",
    "device/moved_list",
    "device/moved_set_aside",
    "device/moved_discard",
    "device/moved_import",
    "device/moved_approve_successor",
    "sync/run",
    "sync/status",
    "profile/show",
    "profile/display",
    "cache/status",
    "cache/clear",
    "profile/pending",
    "profile/publish",
    "profile/retry",
    "profile/resolve",
    "profile/avatar",
    "profile/avatar_image",
    "profile/avatar_legacy",
    "workspace/reset",
    "daemon/stop",
    "approval/list",
    "approval/show",
    "approval/respond",
    "approval/cancel",
    "approval/reconcile",
    "approval/check_file",
    "attest/request",
    "attest/readiness",
    "attest/action",
    "attest/history",
    "attest/export",
    "attest/verify",
    "device/capabilities",
    "device/formal_approve",
    "device/revoke",
    "connect/invite",
    "connect/candidates",
    "connect/grant",
    "connect/pairings",
    "connect/revoke",
    "connect/sync",
    "connect/status",
    "hint/status",
    "app/initialize",
    "app/activity",
    "app/network",
    "daemon/status",
    "events/poll",
];

/// The module that serves a method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Module {
    Daemon,
    More,
    Account,
    Legacy,
    Agents,
    /// The methods an agent's credential reaches.
    Agent,
    McpEvents,
    Files,
    Mount,
    Wallet,
    Vault,
    Contacts,
    Email,
    Secrets,
    Notifications,
    Transfer,
    Nearby,
}

/// The module that serves `method`; `None` for an unknown method.
fn route(method: &str) -> Option<Module> {
    let modules: [(Module, &[&str]); 17] = [
        (Module::Daemon, &METHODS),
        (Module::More, &crate::methods::METHODS),
        (Module::Account, &crate::account_methods::METHODS),
        (Module::Legacy, &crate::legacy_methods::METHODS),
        (Module::Agents, &crate::agents::METHODS),
        (Module::Agent, &crate::agents::AGENT_METHODS),
        (Module::McpEvents, &crate::mcp_events::METHODS),
        (Module::Files, &crate::files_methods::METHODS),
        (Module::Mount, &crate::mount::METHODS),
        (Module::Wallet, &crate::wallet_methods::METHODS),
        (Module::Vault, &crate::vault_methods::METHODS),
        (Module::Contacts, &crate::contacts_methods::METHODS),
        (Module::Email, &crate::email_methods::METHODS),
        (Module::Secrets, &crate::secret_methods::METHODS),
        (Module::Notifications, &crate::notifications::METHODS),
        (Module::Transfer, &crate::transfer::METHODS),
        (Module::Nearby, &crate::nearby::METHODS),
    ];
    modules
        .into_iter()
        .find(|(_, methods)| methods.contains(&method))
        .map(|(module, _)| module)
}

const CALLBACK_PAGE: &str = r#"<!doctype html>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width">
<title>dMsg</title>
<p id="m">Connecting to dMsg…</p>
<script>
(async () => {
  const m = document.getElementById('m')
  const text = location.hash.slice(1).replace(/-/g, '+').replace(/_/g, '/')
  history.replaceState(null, '', location.pathname)
  try {
    const body = Uint8Array.from(atob(text), (c) => c.charCodeAt(0))
    const r = await fetch('/auth/callback', {
      method: 'POST',
      headers: { 'content-type': 'application/cbor' },
      body
    })
    m.textContent = r.ok ? 'Signed in to dMsg. You can close this page.' : 'Login failed: ' + (await r.text())
  } catch {
    m.textContent = 'Login failed.'
  }
})()
</script>
"#;

#[derive(Default)]
struct LoginState {
    revision: u64,
    session: Option<InteractiveLogin>,
    generation: Option<u64>,
    /// A login started to bind another identity to the unlocked account,
    /// with the source of the approval it asks for.
    bind: Option<String>,
    /// Capacity recovery clears the selected credential, keeping this workspace.
    resetting: bool,
    credential_id: Option<String>,
    /// The callback is checking what the browser returned.
    checking: bool,
    outcome: Option<Result<()>>,
    /// The approval request a binding login created.
    approval: Option<Value>,
}

pub(crate) struct Daemon {
    token: String,
    instance: String,
    port: u16,
    pub(crate) secret_mounts: crate::secret_mounts::Manager,
    pub(crate) ssh_path: std::sync::Mutex<Option<std::path::PathBuf>>,
    pub(crate) ssh_error: std::sync::Mutex<Option<String>>,
    settings: Settings,
    client: Arc<Mutex<Client>>,
    enrollment: dmsg_client::enrollment::Enrollment,
    login: std::sync::Mutex<LoginState>,
    activity: AtomicU64,
    /// Set while a stop decides; new requests and background passes wait it out.
    stopping: AtomicBool,
    stop: Notify,
    events: broadcast::Sender<Value>,
    seq: AtomicU64,
    hints: std::sync::Mutex<HintState>,
    hints_changed: Notify,
    hints_redial: Notify,
    pub(crate) deliveries: Notify,
    wake: Notify,
    sync_requested: AtomicBool,
    sync_resumed: AtomicBool,
    syncing: AtomicBool,
    sync_revision: AtomicU64,
    sync_wake: Notify,
    sync_progress: std::sync::Mutex<Option<(u64, dmsg_client::sync::SyncProgress)>>,
    sync_result: std::sync::Mutex<Option<(u64, bool, Result<dmsg_client::sync::SyncReport>)>>,
    /// The latest mailbox pass, refusal codes included; nothing secret.
    last_connect: std::sync::Mutex<Option<Value>>,
    /// The Agent Protocols connectors of the hosted Agent IDs.
    agents: dmsg_agent::Runtime,
    /// Counts the connector calls, for agents watching their resources.
    connectors: tokio::sync::watch::Sender<u64>,
    /// MCP Events: the fetch loop's signals and upstream keys.
    mcp: crate::mcp_events::McpEvents,
    mail_push: crate::mail_push::MailPush,
    /// The last outcome each background task logged.
    outcomes: std::sync::Mutex<std::collections::BTreeMap<&'static str, String>>,
    /// The file library's loopback WebDAV mount, while mounted.
    pub(crate) mount: std::sync::Mutex<Option<crate::mount::Mount>>,
    /// Whether the mount is allowed: `config.toml` or `preferences.json`.
    pub(crate) files_mount: AtomicBool,
    /// How long idle before locking: `preferences.json`'s, else `config.toml`'s.
    pub(crate) idle_lock_ms: AtomicU64,
    /// Stops the file imports under way; set without the client's lock.
    pub(crate) import_cancel: Arc<AtomicBool>,
    /// Channels the relay hinted at, for the channel loop; `*` reads all.
    channel_hints: tokio::sync::mpsc::UnboundedSender<String>,
    /// When each channel was last read ahead for a list on screen.
    read_ahead: std::sync::Mutex<BTreeMap<String, Instant>>,
    /// The loop's end of `channel_hints`, until it takes it.
    channel_hinted: std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<String>>>,
    /// What operations waiting on the network without the client take
    /// turns on.
    turns: crate::held::Turns,
    pub(crate) display: crate::display::Display,
    pub(crate) snapshots: crate::snapshots::Snapshots,
    pub(crate) mailbox: crate::mailbox::Mailbox,
    pub(crate) notifications: crate::notifications::Notifications,
    /// Wakes the loops that wait out a standalone workspace.
    session_changed: Notify,
    /// The device transfer, running or last.
    pub(crate) transfers: crate::transfer::Transfers,
    /// Face-to-face nearby share coordinator.
    pub(crate) nearby: crate::nearby::Nearby,
    pub(crate) pairing: dmsg_client::pairing::InvitationHost,
}

/// Who presented a credential.
enum Session {
    /// The owner: the CLI and the desktop.
    Owner,
    /// A hosted Agent ID's MCP session.
    Agent(dmsg_client::agents::AgentEntry),
}

/// Where the hint channel stands; nothing secret.
#[derive(Default, Clone, serde::Serialize)]
pub(crate) struct HintState {
    pub(crate) connected: bool,
    pub(crate) received: u64,
    pub(crate) last_error: Option<String>,
}

#[derive(Deserialize)]
struct RpcRequest {
    jsonrpc: String,
    id: Value,
    method: String,
    #[serde(default)]
    params: Value,
}

impl RpcRequest {
    fn pairing_poll(&self) -> bool {
        self.method == "session/unlock" && self.params["pairing_poll"] == true
    }
}

async fn local_auth(
    daemon: &Daemon,
    request: dmsg_client::local::Challenge,
    params: &Value,
) -> Result<dmsg_client::local::Access> {
    let password = params["password"]
        .as_str()
        .map(|v| zeroize::Zeroizing::new(v.to_owned()));
    let instance = request.instance();
    let result = tokio::task::spawn_blocking(move || {
        request.authenticate(password.as_ref().map(|v| v.as_str()))
    })
    .await
    .map_err(|_| Error::Unavailable("local authentication".into()))?;
    if let Err(error) = &result {
        daemon
            .hold()
            .with(|c| c.local_key_failure(instance, error))
            .await?;
    }
    result
}

/// The same owner RPC serves desktop and CLI. Check before dispatching work or preparing approvals.
fn local_method(method: &str) -> bool {
    method.starts_with("vault/")
        || method.starts_with("nearby/")
        || method.starts_with("secrets/mounts/")
        || method.starts_with("secrets/discovery/")
        || method.starts_with("mount/")
        || matches!(
            method,
            "app/initialize"
                | "app/activity"
                | "app/network"
                | "qr/png"
                | "events/poll"
                | "daemon/status"
                | "daemon/stop"
                | "session/status"
                | "session/accounts"
                | "session/switch"
                | "session/lock"
                | "session/logout"
                | "session/unlock"
                | "session/local_counts"
                | "session/local_unlock"
                | "session/local_password"
                | "session/local_delete"
                | "device/moved_list"
                | "device/moved_set_aside"
                | "device/moved_discard"
                | "approval/list"
                | "approval/show"
                | "approval/respond"
                | "approval/cancel"
                | "files/mount_status"
                | "files/preferences"
                | "files/preferences_reload"
                | "files/mount"
                | "files/unmount"
                | "files/list"
                | "files/tree"
                | "files/show"
                | "files/search"
                | "files/tags"
                | "files/mkdir"
                | "files/rename"
                | "files/move"
                | "files/update"
                | "files/import"
                | "files/import_cancel"
                | "files/export"
                | "files/preview"
                | "files/open"
                | "files/open_list"
                | "files/open_cleanup"
                | "files/versions"
                | "files/version_use"
                | "files/version_delete"
                | "files/trash"
                | "files/restore"
                | "files/purge"
                | "files/verify"
                | "files/usage"
                | "files/local_only"
                | "secrets/health"
                | "secrets/health/dismiss"
                | "secrets/ref"
                | "secrets/references"
                | "secrets/packages/import"
                | "secrets/shares/get"
                | "secrets/shares/list"
                | "cache/status"
                | "cache/clear"
        )
}

/// Run the daemon in the foreground until stopped.
///
/// # Errors
/// Returns `Error::Locked` when another daemon serves this home.
pub async fn run(home: Home, port: u16) -> Result<()> {
    // Two TLS providers are linked; the hint channel takes the default one.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let settings = home.settings()?;
    let _lock = home.lock()?;
    crate::logs::open(&home.dir).map_err(|e| Error::Unavailable(format!("logs: {e}")))?;
    let token = home.owner_token(&settings, true)?;
    #[allow(unused_mut)]
    let mut client = Client::open(
        settings.config.clone(),
        &home.workspace(&settings.config),
        Home::secure(&settings),
    )?;
    #[cfg(target_os = "macos")]
    client.set_backup_exclusion(crate::home::exclude_from_backup);
    // With the system keystore, the Secure Enclave keeps cosigner keys,
    // approval keys and the fast-unlock and device-bound keys, and asks for
    // Touch ID or the login password. Its anchors, which ask nothing, find
    // the workspaces copied here from another Mac before anything listens.
    #[cfg(target_os = "macos")]
    if settings.storage == crate::home::Storage::System {
        let enclave = std::sync::Arc::new(crate::enclave::SecureEnclave);
        client.set_cosign_provider(enclave.clone());
        client.set_approval_keys(enclave.clone());
        client.set_presence_key(enclave.clone());
        client.set_hardware_anchor(enclave)?;
    }
    // Existing anchors still have to answer when Hello or the TPM is
    // unavailable at startup. Only enrollment needs both capabilities.
    #[cfg(windows)]
    {
        let hardware = std::sync::Arc::new(
            crate::windows_hardware::WindowsHardware::detect(
                settings.storage == crate::home::Storage::System,
            )
            .await?,
        );
        if hardware.can_enroll() {
            client.set_presence_key(hardware.clone());
        }
        client.set_hardware_anchor(hardware)?;
    }
    let local_roots = match &settings.agent_ca {
        Some(path) => {
            vec![std::fs::read(path).map_err(|e| Error::InvalidInput(format!("agent_ca: {e}")))?]
        }
        None => Vec::new(),
    };
    let mcp = crate::mcp_events::McpEvents::new(&local_roots)?;
    let agents = dmsg_agent::Runtime::new(&dmsg_agent::Options {
        hosts: settings.agent_hosts.clone(),
        blocked_senders: settings.agent_blocked_senders.clone(),
        local_roots,
        local: settings.config.environment == dmsg_types::Environment::Local,
    })?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|e| Error::Unavailable(format!("listen: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| Error::Unavailable(format!("listen: {e}")))?
        .port();
    let daemon = Arc::new(Daemon::new(token, port, settings, client, agents, mcp));
    daemon.secret_mounts.bind(Arc::downgrade(&daemon));
    daemon.transfers.bind(Arc::downgrade(&daemon));
    daemon.nearby.bind(Arc::downgrade(&daemon));
    daemon.read_preferences().await?;
    home.publish(&Discovery {
        port,
        pid: std::process::id(),
        instance: daemon.instance.clone(),
    })?;
    tokio::spawn(background(daemon.clone()));
    tokio::spawn(crate::files_methods::transfers(daemon.clone()));
    tokio::spawn(content_sync::run(daemon.clone()));
    tokio::spawn(crate::hints::run(daemon.clone()));
    tokio::spawn(crate::channels::run(daemon.clone()));
    tokio::spawn(crate::display::run(daemon.clone()));
    tokio::spawn(crate::snapshots::run(daemon.clone()));
    tokio::spawn(crate::recovery_watch::run(daemon.clone()));
    tokio::spawn(crate::notifications::run(daemon.clone()));
    tokio::spawn(crate::notifications::inbox_run(daemon.clone()));
    tokio::spawn(crate::mailbox::run(daemon.clone()));
    tokio::spawn(crate::channels::deliveries(daemon.clone()));
    tokio::spawn(crate::notifications::services_run(daemon.clone()));
    tokio::spawn(crate::notifications::receive_run(daemon.clone()));
    tokio::spawn(crate::mcp_events::run(daemon.clone()));
    tokio::spawn(crate::agents::run_mail(daemon.clone()));
    tokio::spawn(crate::mail_push::run(daemon.clone()));
    #[cfg(unix)]
    let _ssh = match crate::ssh_agent::start(daemon.clone(), &home.dir) {
        Ok(socket) => Some(socket),
        Err(error) => {
            *daemon.ssh_error.lock().expect("SSH status") = Some(match error {
                Error::Unavailable(reason) => reason,
                _ => "SSH_SOCKET_DIRECTORY_UNSAFE".into(),
            });
            None
        }
    };
    let app = app(daemon.clone());
    eprintln!("dmsg daemon listening on 127.0.0.1:{port}");
    crate::logs::write(
        "daemon/start",
        &[
            ("version", &env!("CARGO_PKG_VERSION")),
            ("port", &port),
            ("pid", &std::process::id()),
        ],
    );
    let stopping = daemon.clone();
    let served = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminated() => {}
                _ = stopping.stop.notified() => {}
            }
            stopping.stopping.store(true, Ordering::SeqCst);
            stopping.mcp.arrived.notify_waiters();
            // The system unmounts while the share still answers.
            stopping.nearby.cancel_all().await;
            stopping.stop_secret_mounts().await;
            let _ = stopping.unmount_library().await;
        })
        .await;
    daemon.client.lock().await.shutdown();
    home.unpublish();
    crate::logs::write("daemon/stop", &[]);
    served.map_err(|e| Error::Unavailable(format!("serve: {e}")))
}

/// The loopback routes.
pub(crate) fn app(daemon: Arc<Daemon>) -> Router {
    Router::new()
        .route("/daemon/status", get(status))
        .route(
            "/app/v1",
            post(rpc).layer(DefaultBodyLimit::max(MAX_REQUEST)),
        )
        .route("/app/v1/preview", post(preview))
        .route("/ws/app/v1", get(socket))
        .route("/auth/callback", get(callback_page).post(callback))
        .route("/dav/{token}/{volume}", any(crate::mount::serve))
        .route("/dav/{token}/{volume}/", any(crate::mount::serve))
        .route("/dav/{token}/{volume}/{*rest}", any(crate::mount::serve))
        .with_state(daemon)
}

/// A failed pass stays in its account's workspace. Every failure retries
/// automatically, after a pause and while content is unlocked.
/// Idle lock, mailbox, file and mount maintenance. Content sync and
/// presigned submissions have an independent scheduler. Neither is activity.
async fn background(daemon: Arc<Daemon>) {
    let mut polled = 0;
    // Requests waiting at the last pass; one that expires changes the count.
    let mut waiting = 0;
    // When the last self-check began, finished or not.
    let mut checking = 0;
    loop {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(FLUSH_MS)) => {}
            _ = daemon.wake.notified() => polled = 0,
        }
        if daemon.stopping() {
            continue;
        }
        let now = now_ms();
        let session = {
            let mut client = daemon.client.lock().await;
            dmsg_client::vault::backup::direct::expire(&mut client, now);
            let before = client.session_state().state;
            if now
                > daemon.activity.load(Ordering::Relaxed)
                    + daemon.idle_lock_ms.load(Ordering::Relaxed)
            {
                client.lock_idle();
            }
            let session = client.session_state();
            if session.state != before {
                crate::logs::write("session/changed", &[("state", &session.state)]);
                daemon.emit("session/changed", json!({"state": session.state}));
            }
            session
        };
        if session.state != "unlocked" {
            daemon.nearby.cancel_all().await;
        }
        daemon.check_mount().await;
        daemon.check_secret_mounts().await;
        let unlocked = session.state == "unlocked";
        let ready = unlocked || session.resident;
        let every = if daemon.hints_connected() {
            CONNECT_POLL_HINTED_MS
        } else {
            CONNECT_POLL_MS
        };
        if ready && now >= polled + every && !daemon.local_mode().await {
            polled = now;
            let report = daemon.connect_pass().await;
            daemon.note_result("connect", &report);
            if let Ok(report) = report {
                if report.fetched > 0 {
                    *daemon.last_connect.lock().expect("connect report") = Some(to_json(&report));
                }
                // A request put off has waited long enough by the next flush.
                if !report.deferred.is_empty() {
                    polled = 0;
                }
                if report.queued + report.refused + report.replied > 0 || report.sealed > 0 {
                    daemon.emit("approval/changed", json!({"connect": report}));
                }
            }
            // Only news is announced: windows reload on this event.
            if unlocked {
                let reconciled = daemon.reconcile_pass().await.unwrap_or(0);
                let count = daemon
                    .client
                    .lock()
                    .await
                    .approvals_waiting()
                    .unwrap_or(waiting);
                if reconciled > 0 || count != waiting {
                    daemon.emit("approval/changed", Value::Null);
                }
                waiting = count;
            }
        }
        // The library's self-check, once a day while nobody is at the
        // device.
        let quiet = now > daemon.activity.load(Ordering::Relaxed) + CHECK_IDLE_MS;
        let check = {
            let mut client = daemon.client.lock().await;
            if unlocked {
                // The file library's housekeeping: expired trash and
                // unreferenced chunks every ten minutes, opened copies every
                // pass.
                let maintained = client.files_maintain(now);
                daemon.note_result("files", &maintained);
                if let Ok(Some(report)) = &maintained
                    && report.purged_files + report.purged_folders > 0
                {
                    daemon.emit("files/changed", json!({"maintenance": report}));
                }
            }
            quiet
                && now >= checking + CHECK_RETRY_MS
                && client.files_check_due(now).unwrap_or(false)
        };
        if unlocked && let Ok(changed) = dmsg_client::library::open::sweep(&daemon.hold()).await {
            for copy in changed {
                daemon.emit("files/open_changed", to_json(&copy));
            }
        }
        if check {
            checking = now;
            let checked = daemon.check_library().await;
            daemon.note_result("check", &checked);
            if let Ok((check, _)) = checked {
                crate::logs::write(
                    "files/check",
                    &[
                        ("blobs", &check.blobs_checked),
                        ("versions", &check.versions_checked),
                        ("bad", &(check.blobs_bad.len() + check.versions_bad.len())),
                    ],
                );
                daemon.emit("files/changed", json!({"check": check}));
            }
        }
    }
}

/// SIGTERM from a service manager; never on other platforms.
async fn terminated() {
    #[cfg(unix)]
    if let Ok(mut signal) =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        signal.recv().await;
        return;
    }
    std::future::pending::<()>().await
}

impl Daemon {
    /// Keep login/account authorization serialized, but let lock and account
    /// switching invalidate a hardware answer while the person is deciding.
    pub(crate) async fn finish_login_unlock(
        &self,
        prepared: Option<dmsg_client::client::LoginUnlock>,
    ) -> Result<dmsg_client::Status> {
        let Some(prepared) = prepared else {
            return self.hold().with(|client| client.status()).await;
        };
        let (prepared, key) = blocking(move || {
            let key = prepared.open();
            Ok((prepared, key))
        })
        .await?;
        self.under_lock(async |client| client.complete_login_unlock(prepared, key).await)
            .await
    }

    pub(crate) async fn finish_setup_login_unlock(
        &self,
        session: u64,
        prepared: Option<dmsg_client::client::LoginUnlock>,
        retries: &dmsg_client::account::SetupRetries,
    ) -> Result<dmsg_client::Status> {
        let Some(prepared) = prepared else {
            return self.hold().with(|client| client.status()).await;
        };
        let (prepared, key) = blocking(move || {
            let key = prepared.open();
            Ok((prepared, key))
        })
        .await?;
        let pending = std::sync::Mutex::new(Some((prepared, key)));
        retries
            .run(|| async {
                let mut item = pending.lock().unwrap_or_else(|e| e.into_inner()).take();
                let result = self
                    .under_lock(async |client| {
                        dmsg_types::ensure(client.session_generation() == session, Error::Locked)?;
                        client.try_complete_login_unlock(&mut item).await
                    })
                    .await;
                if result.is_err() {
                    *pending.lock().unwrap_or_else(|e| e.into_inner()) = item;
                }
                result
            })
            .await
    }

    async fn finish_fast_setup(
        &self,
        prepared: dmsg_client::client::DevicePresence,
        optional: bool,
    ) -> Result<dmsg_client::Status> {
        let (prepared, key) = blocking(move || {
            let key = prepared.open();
            Ok((prepared, key))
        })
        .await?;
        self.hold()
            .with(|client| {
                if optional {
                    client.complete_optional_fast_unlock(prepared, key)
                } else {
                    client.complete_enable_fast_unlock(prepared, key)
                }
            })
            .await
    }

    /// After any sign-out: the account's mounts and connect report go at once
    /// rather than at the next background check.
    async fn signed_out(&self) {
        self.nearby.cancel_all().await;
        *self.last_connect.lock().expect("connect report") = None;
        self.stop_secret_mounts().await;
        let _ = self.unmount_library().await;
    }

    /// Announcements for local transports waiting on a person's decision.
    #[cfg(any(unix, test))]
    pub(crate) fn subscribe_events(&self) -> broadcast::Receiver<Value> {
        self.events.subscribe()
    }

    pub(crate) fn new(
        token: String,
        port: u16,
        settings: Settings,
        mut client: Client,
        agents: dmsg_agent::Runtime,
        mcp: crate::mcp_events::McpEvents,
    ) -> Self {
        crate::secret_mounts::configure_clock(&mut client);
        let settings_mount = settings.files_mount;
        let settings_idle = settings.idle_lock_ms;
        let (channel_hints, channel_hinted) = tokio::sync::mpsc::unbounded_channel();
        Self {
            token,
            instance: hex::encode(&dmsg_client::crypto::random_id()[..8]),
            port,
            settings,
            ssh_path: std::sync::Mutex::new(None),
            ssh_error: std::sync::Mutex::new(None),
            secret_mounts: Default::default(),
            enrollment: client.enrollment(),
            client: Arc::new(Mutex::new(client)),
            login: std::sync::Mutex::new(LoginState::default()),
            activity: AtomicU64::new(now_ms()),
            stopping: AtomicBool::new(false),
            stop: Notify::new(),
            events: broadcast::channel(256).0,
            seq: AtomicU64::new(0),
            hints: std::sync::Mutex::new(HintState::default()),
            hints_changed: Notify::new(),
            hints_redial: Notify::new(),
            deliveries: Notify::new(),
            wake: Notify::new(),
            sync_requested: AtomicBool::new(false),
            sync_resumed: AtomicBool::new(false),
            syncing: AtomicBool::new(false),
            sync_revision: AtomicU64::new(0),
            sync_wake: Notify::new(),
            sync_progress: std::sync::Mutex::new(None),
            sync_result: std::sync::Mutex::new(None),
            last_connect: std::sync::Mutex::new(None),
            agents,
            connectors: tokio::sync::watch::channel(0).0,
            mcp,
            mail_push: Default::default(),
            outcomes: Default::default(),
            mount: std::sync::Mutex::new(None),
            files_mount: AtomicBool::new(settings_mount),
            idle_lock_ms: AtomicU64::new(settings_idle),
            import_cancel: Arc::new(AtomicBool::new(false)),
            channel_hints,
            read_ahead: Default::default(),
            channel_hinted: std::sync::Mutex::new(Some(channel_hinted)),
            turns: Default::default(),
            display: Default::default(),
            snapshots: Default::default(),
            mailbox: Default::default(),
            notifications: Default::default(),
            session_changed: Notify::new(),
            transfers: Default::default(),
            nearby: Default::default(),
            pairing: Default::default(),
        }
    }

    /// Meaningful local use, including file reads/writes outside the app,
    /// moves the idle-lock deadline. DAV metadata polling does not.
    pub(crate) fn note_activity(&self) {
        self.activity.store(now_ms(), Ordering::Relaxed);
    }

    /// Have the channel loop read `channel`, or every channel for `*`.
    /// Whether a channel's read-ahead may run, which then counts as run.
    pub(crate) fn read_ahead_due(&self, channel: &str, every: Duration) -> bool {
        let mut read = self.read_ahead.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if read
            .get(channel)
            .is_some_and(|at| now.duration_since(*at) < every)
        {
            return false;
        }
        read.insert(channel.to_string(), now);
        true
    }

    pub(crate) fn hint_channel(&self, channel: &str) {
        let _ = self.channel_hints.send(channel.to_string());
    }

    /// The channel loop's end of [`Self::hint_channel`], once.
    pub(crate) fn take_channel_hints(
        &self,
    ) -> Option<tokio::sync::mpsc::UnboundedReceiver<String>> {
        self.channel_hinted.lock().expect("channel hints").take()
    }

    /// Check the whole library: every chunk file against its name beside
    /// the client, which needs no key, then every local version through
    /// its key while unlocked; the check is recorded.
    pub(crate) async fn check_library(&self) -> Result<(Check, Vec<VersionCheck>)> {
        let h = self.hold();
        let dir = h.with(|c| c.files_blobs_dir()).await?;
        let (count, bad) = tokio::task::spawn_blocking(move || Blobs::new(dir).verify())
            .await
            .map_err(|e| Error::Unavailable(format!("check: {e}")))??;
        dmsg_client::library::reading::verify_library(&h, count, bad).await
    }

    /// Publish an event to every WebSocket client.
    pub(crate) fn emit(&self, kind: &str, data: Value) {
        if kind == "session/changed" {
            self.session_changed.notify_waiters();
            self.display.clear();
            self.snapshots.clear();
            self.hints_changed.notify_one();
            self.wake_outgoing();
            self.notifications.inbox.notify_one();
            self.notifications.receive.notify_one();
        }
        if matches!(
            kind,
            "session/changed"
                | "approval/changed"
                | "channel/changed"
                | "channel/read"
                | "inbox/changed"
                | "email/changed"
                | "contacts/changed"
                | "recovery/changed"
                | "agent/mail"
                | "wallet/changed"
                | "cache/changed"
                | "sync/changed"
                | "sync/finished"
        ) {
            self.notifications.wake.notify_one();
        }
        // A mute or hide uploads its preference now. Ordinary channel reads do
        // not poll the remote feed; its own hints wake that.
        if kind == "channel/changed" && data["method"] == "channel/settings" {
            self.notifications.receive.notify_one();
        }
        if matches!(
            kind,
            "agent/changed" | "approval/changed" | "session/changed"
        ) {
            self.mail_push.maintain.notify_one();
        }
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = self
            .events
            .send(json!({"seq": seq, "type": kind, "data": data}));
    }

    pub(crate) fn session_token(&self, generation: u64) -> String {
        format!("{}:{generation}", self.instance)
    }

    /// Whether service traffic is suspended for a standalone workspace.
    pub(crate) async fn local_mode(&self) -> bool {
        self.client.lock().await.offline_mode()
    }

    /// Wait out a standalone workspace: a service loop has nothing to do until
    /// the session changes to one that uses the service.
    pub(crate) async fn service_mode(&self) {
        loop {
            let changed = self.session_changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if !self.local_mode().await {
                return;
            }
            // The timeout only covers a change that no event announced.
            let _ = tokio::time::timeout(Duration::from_secs(30), changed).await;
        }
    }

    /// Whether a stop is deciding or decided.
    pub(crate) fn stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    /// Stop after the running operation. With `if_idle`, keep running and
    /// answer what is in flight when anything is.
    async fn stop(&self, if_idle: bool, locked_session: Option<&str>) -> Result<Value> {
        ensure(
            !self.stopping.swap(true, Ordering::SeqCst),
            Error::Unavailable("the daemon is stopping".into()),
        )?;
        let unlock_turn = locked_session.and_then(|_| self.try_turn("session/unlock"));
        let unlocking = locked_session.is_some() && unlock_turn.is_none();
        // Waiting readers return now instead of at their deadline.
        self.mcp.arrived.notify_waiters();
        let in_flight = {
            let client = self.client.lock().await;
            if locked_session.is_some_and(|expected| {
                client.session_state().state != "locked"
                    || self.session_token(client.session_generation()) != expected
            }) {
                Err(Error::Locked)
            } else {
                client.in_flight()
            }
        }
        .inspect_err(|_| self.stopping.store(false, Ordering::SeqCst))?;
        if unlocking || (if_idle && in_flight.any()) {
            self.stopping.store(false, Ordering::SeqCst);
            let mut in_flight = to_json(&in_flight);
            if unlocking {
                in_flight["unlock"] = true.into();
            }
            return Ok(json!({"stopped": false, "in_flight": in_flight}));
        }
        self.stop.notify_one();
        Ok(json!({"stopped": true, "in_flight": in_flight}))
    }

    /// Log a background task's outcome when it differs from the last one,
    /// so a task failing every round while offline logs once.
    pub(crate) fn note(&self, task: &'static str, outcome: &str) {
        let mut outcomes = self.outcomes.lock().expect("outcomes");
        if outcomes.get(task).map(String::as_str) != Some(outcome) {
            outcomes.insert(task, outcome.to_string());
            crate::logs::write(task, &[("outcome", &outcome)]);
        }
    }

    /// Like `note`, retaining only a fixed cause category for failures.
    pub(crate) fn note_result<T>(&self, task: &'static str, result: &Result<T>) {
        let diagnostic = result
            .as_ref()
            .err()
            .map(dmsg_client::diagnostic::Diagnostic::error);
        let signature = format!("{} {diagnostic:?}", outcome(result));
        let mut outcomes = self.outcomes.lock().expect("outcomes");
        if outcomes.get(task) != Some(&signature) {
            outcomes.insert(task, signature);
            crate::logs::result(task, &[], result);
        }
    }

    /// Wake the background loop, such as on a hint.
    pub(crate) fn wake(&self) {
        self.wake.notify_one();
        self.sync_wake.notify_one();
    }

    pub(crate) fn client(&self) -> &Mutex<Client> {
        &self.client
    }

    /// What keeps a new device's key enrollment apart from approvals.
    pub(crate) fn enrollment(&self) -> &dmsg_client::enrollment::Enrollment {
        &self.enrollment
    }

    /// The client, to share with a task that outlives a call.
    pub(crate) fn client_handle(&self) -> Arc<Mutex<Client>> {
        self.client.clone()
    }

    /// [`dmsg_client::sync::flush`], each submission sent without holding
    /// the client.
    async fn flush_pass(&self) -> Result<usize> {
        let Some(_turn) = self.try_turn("sync") else {
            return Ok(0);
        };
        dmsg_client::sync::flush(&self.hold()).await
    }

    /// The automatic unlock sync starts after local content can be read,
    /// even when periodic sync is disabled.
    fn request_sync(&self) {
        self.sync_resumed.store(true, Ordering::Relaxed);
        self.sync_requested.store(true, Ordering::Relaxed);
        self.wake();
    }

    pub(crate) fn automatic_sync(&self) -> bool {
        self.settings.sync_interval_ms > 0
    }

    /// A reconnected hint source wakes automatic account sync, never file backups.
    pub(crate) fn request_content_sync(&self) {
        if self.automatic_sync() {
            self.sync_requested.store(true, Ordering::Relaxed);
            self.wake();
        }
    }

    /// Read the dmsg-connect mailbox without holding the client, then handle
    /// its entries ([`Client::connect_entries`]), which reply and verify
    /// under it while there are any.
    pub(crate) async fn connect_pass(&self) -> Result<dmsg_client::connect::ConnectReport> {
        let h = self.hold();
        h.with(|c| Ok(c.session_state())).await?;
        let _turn = self.turn("connect-read").await;
        let fetched = dmsg_client::connect::fetch_mailbox(&h).await?;
        dmsg_client::connect::entries(&h, fetched).await
    }

    pub(crate) fn turns(&self) -> &crate::held::Turns {
        &self.turns
    }

    /// One pass over the backup jobs, in the turn the caller took: each
    /// chunk waits on the relay without the client; with `budget_ms`, a
    /// slice of it.
    pub(crate) async fn backup_pass(
        &self,
        _turn: tokio::sync::OwnedMutexGuard<()>,
    ) -> Result<dmsg_client::library::backup::BackupRun> {
        let started = std::time::Instant::now();
        let mut last = (String::new(), String::new(), 0u64);
        let mut progress = |job: &dmsg_client::library::backup::BackupJobView| {
            if last.0 != job.upload_id
                || last.1 != job.stage
                || job.updated_at >= last.2.saturating_add(5_000)
            {
                crate::logs::write(
                    "files/upload_progress",
                    &[
                        ("upload", &job.upload_id),
                        ("stage", &job.stage),
                        ("bytes", &job.bytes),
                        ("total", &job.total_bytes),
                        ("attempt", &job.attempts),
                        ("ms", &started.elapsed().as_millis()),
                    ],
                );
                last = (job.upload_id.clone(), job.stage.clone(), job.updated_at);
            }
            let mut data = to_json(job);
            data["job"] = "backup".into();
            data["path"] = job.file.clone().into();
            data["done"] = job.sent.into();
            data["total"] = job.chunks.into();
            self.emit("files/progress", data);
        };
        dmsg_client::library::backup::backup_run(&self.hold(), &mut progress).await
    }

    /// A person's decision, from the approval window or an interactive
    /// terminal (`via`). The presence check of a high-risk approval, or the
    /// answer through this device's approval key, and an approved
    /// attestation's network steps wait outside the client, so the other
    /// windows' reads go on meanwhile; any other approved request carries
    /// itself out under the client, the key's answer signing it there.
    async fn respond(&self, id: &str, digest: &str, approve: bool, via: &str) -> Result<Value> {
        let h = self.hold();
        if approve && h.with(|c| c.approval_needs_login(id)).await? {
            h.ensure_login().await?;
        }
        let mut confirmed = false;
        let mut authorized = None;
        if approve {
            let ask = self.client.lock().await.approval_presence(id)?;
            if let Some((ask, what)) = ask {
                // The system's prompt waits for the person, off the
                // runtime's threads.
                let answer = tokio::task::spawn_blocking(move || match ask {
                    Ask::Presence(key) => key.confirm(&what).map(|()| None),
                    Ask::Hardware(keys, biometry_only) => {
                        keys.authorize(&what, biometry_only).map(Some)
                    }
                })
                .await
                .map_err(|e| Error::Unavailable(format!("presence: {e}")))?;
                match answer {
                    Ok(answer) => authorized = answer,
                    Err(error) => {
                        self.client.lock().await.approval_unconfirmed(id, &error)?;
                        return Err(error);
                    }
                }
                confirmed = true;
            }
        }
        let decision = self
            .under_lock_signing(async |client| {
                client
                    .approval_decide_with(id, digest, approve, via, confirmed, authorized)
                    .await
            })
            .await?;
        match decision {
            Decision::Done(view) => Ok(view),
            Decision::SecretDiscoveryImport(work) => {
                self.emit("approval/changed", Value::Null);
                let result = self.import_discovered(*work).await;
                self.emit("vault/changed", Value::Null);
                result
            }
            Decision::SecretUse(run) => {
                self.emit("approval/changed", Value::Null);
                run.run(&self.hold()).await
            }
            Decision::Wallet(run) => {
                let _turn = self.turn("wallet-approval").await;
                self.emit("approval/changed", Value::Null);
                let result = run.run(&self.hold()).await;
                self.emit("wallet/changed", Value::Null);
                result
            }
            Decision::Attest(run) => {
                // The windows see it executing while it runs.
                self.emit("approval/changed", Value::Null);
                run.run_with_file_reader(&self.hold(), |path| {
                    blocking(move || dmsg_client::attest::file_sha256(&path))
                })
                .await
            }
        }
    }

    /// Settle the approved requests whose outcome is unknown, one pass at a
    /// time: attestations wait on their user home without the client; the
    /// other requests carry themselves out under it. Returns how many there
    /// were.
    async fn reconcile_pass(&self) -> Result<usize> {
        let _turn = self.turn("reconcile").await;
        let h = self.hold();
        // Renew before the locked runner below; without a login its jobs stay
        // retryable while relay-only reconciliation still proceeds.
        if h.with(|c| c.reconciliation_needs_login()).await? {
            let _ = h.ensure_login().await;
        }
        let attested = dmsg_client::approval::reconcile_attestations(&self.hold()).await?;
        let wallets = {
            let _turn = self.turn("wallet-approval").await;
            dmsg_client::approval::reconcile_wallets(&self.hold()).await?
        };
        let connections = {
            let _turn = self.turn("connect-read").await;
            dmsg_client::connect::reconcile_reads(&self.hold()).await?
        };
        // Approved account/root changes and payment journals still need one
        // exclusive mutation runner; normal mailbox, wallet and display reads
        // above release the client at every network wait.
        let others = self
            .under_lock_signing(async |client| client.approvals_reconcile_others().await)
            .await?;
        Ok(attested + wallets + connections + others)
    }

    /// The loopback port.
    pub(crate) fn port(&self) -> u16 {
        self.port
    }

    pub(crate) fn settings(&self) -> &Settings {
        &self.settings
    }

    pub(crate) fn agents(&self) -> &dmsg_agent::Runtime {
        &self.agents
    }

    pub(crate) fn connectors(&self) -> &tokio::sync::watch::Sender<u64> {
        &self.connectors
    }

    pub(crate) fn mail_push(&self) -> &crate::mail_push::MailPush {
        &self.mail_push
    }

    pub(crate) fn hints_changed(&self) -> &Notify {
        &self.hints_changed
    }

    pub(crate) fn hints_redial(&self) -> &Notify {
        &self.hints_redial
    }

    /// The connection may be back, after a wake or a network change: the hint
    /// channel redials at once and a waiting sync retry starts now.
    async fn network_returned(&self) {
        self.snapshots.network_returned();
        self.emit("network/returned", Value::Null);
        self.hints_redial.notify_waiters();
        let client = self.client.lock().await;
        let _ = dmsg_client::sync::retry_early(&client, dmsg_client::sync::RetryCause::Network);
        drop(client);
        self.wake_outgoing();
        self.request_content_sync();
        self.notifications.inbox.notify_one();
        self.notifications.receive.notify_one();
    }

    pub(crate) fn mcp(&self) -> &crate::mcp_events::McpEvents {
        &self.mcp
    }

    pub(crate) fn set_hints(&self, f: impl FnOnce(&mut HintState)) {
        f(&mut self.hints.lock().expect("hint state"));
    }

    /// The relay is telling this device what moved, so polling is only a backstop.
    pub(crate) fn hints_connected(&self) -> bool {
        self.hints.lock().expect("hint state").connected
    }

    /// The owner credential and no `Origin`.
    fn owner(&self, headers: &HeaderMap) -> bool {
        bearer(headers).is_some_and(|presented| constant_time_eq(presented, &self.token))
    }

    /// The owner's credential, else a hosted agent's; never with an `Origin`.
    async fn session(&self, headers: &HeaderMap) -> Option<Session> {
        let presented = bearer(headers)?;
        if constant_time_eq(presented, &self.token) {
            return Some(Session::Owner);
        }
        let agent = self
            .client
            .lock()
            .await
            .agent_by_credential(presented)
            .ok()??;
        Some(Session::Agent(agent))
    }

    fn pending_login(&self) -> bool {
        let login = self.login.lock().expect("login state");
        login
            .session
            .as_ref()
            .is_some_and(|s| s.deadline() > now_ms())
    }

    async fn status(&self) -> Result<Value> {
        let client = self.client.lock().await;
        let status = client.status()?;
        let offline = client.offline_mode();
        let recovery = client.recovery_warning()?;
        let generation = client.session_generation();
        let initialized = dmsg_client::sync::initialized(&client)?;
        let progress = self.sync_progress_for(generation);
        let session = self.session_token(generation);
        drop(client);
        let mut value = serde_json::to_value(status).expect("status serializes");
        value["offline_mode"] = offline.into();
        value["recovery"] = recovery;
        value["session"] = session.into();
        value["version"] = env!("CARGO_PKG_VERSION").into();
        value["instance"] = self.instance.clone().into();
        value["stopping"] = self.stopping().into();
        value["port"] = self.port.into();
        value["sync_initialized"] = initialized.into();
        value["syncing"] = (progress.is_some() && self.syncing.load(Ordering::Relaxed)).into();
        value["sync_progress"] = to_json(&progress);
        value["hints"] = serde_json::to_value(self.hints.lock().expect("hint state").clone())
            .expect("hint state serializes");
        // While unlocked, when the idle lock comes; the background pass
        // checks it every FLUSH_MS.
        if value["state"] == "unlocked" {
            value["lock_at"] = (self.activity.load(Ordering::Relaxed)
                + self.idle_lock_ms.load(Ordering::Relaxed))
            .into();
            value["draft_checkpoints"] = true.into();
            value["automatic_sync"] = self.automatic_sync().into();
            value["idle_lock_ms"] = self.idle_lock_ms.load(Ordering::Relaxed).into();
        }
        Ok(value)
    }

    async fn start_login(&self, params: &Value) -> Result<Value> {
        let resetting = params["action"] == "reset_sessions";
        if params["bind"] == true && !resetting {
            self.hold().ensure_login().await?;
        }
        let origin = params["origin"].as_str().unwrap_or("https://dmsg.net");
        let (config, relay, generation, available) = self
            .hold()
            .with(|c| {
                ensure(!c.offline_mode(), dmsg_client::local::only())?;
                Ok((
                    c.config().clone(),
                    c.relay(),
                    c.session_generation(),
                    c.passkey_available(),
                ))
            })
            .await?;
        let provider =
            params["provider"]
                .as_str()
                .unwrap_or(if available && origin == "https://dmsg.net" {
                    "passkey"
                } else {
                    "ii"
                });
        let session: InteractiveLogin = match provider {
            "passkey" => {
                use dmsg_types::auth::AuthAction;
                dmsg_types::ensure_valid(origin == "https://dmsg.net", "Passkey origin")?;
                let action = match params["action"]
                    .as_str()
                    .unwrap_or(if params["bind"] == true {
                        "register"
                    } else {
                        "login"
                    }) {
                    "register" => AuthAction::Register,
                    "login" => AuthAction::Login,
                    "logout_all" if params["bind"] != true => AuthAction::LogoutAll,
                    "reset_sessions" => AuthAction::LogoutAll,
                    _ => return Err(dmsg_types::invalid("login action")),
                };
                let credential = match params.get("credential_id").filter(|v| !v.is_null()) {
                    Some(value) => {
                        let value = value
                            .as_str()
                            .ok_or_else(|| dmsg_types::invalid("credential"))?;
                        dmsg_types::ensure_valid(value.len() <= 1368, "credential size")?;
                        Some(dmsg_client::codec::unb64(value)?)
                    }
                    None => None,
                };
                dmsg_types::ensure_valid(
                    !resetting || credential.is_some(),
                    "reset credential required",
                )?;
                dmsg_types::ensure_valid(
                    params["action"] != "logout_all" || credential.is_none(),
                    "unexpected credential",
                )?;
                let setup = self
                    .hold()
                    .with(|c| c.passkey_start(action, credential))
                    .await?;
                InteractiveLogin::Passkey(Box::new(
                    relay
                        .while_online(
                            setup.start(format!("http://127.0.0.1:{}/auth/callback", self.port)),
                        )
                        .await?,
                ))
            }
            "ii" => {
                match params["action"].as_str() {
                    None | Some("login") => {}
                    Some("register") if params["bind"] == true => {}
                    _ => return Err(dmsg_types::invalid("II login action")),
                }
                let targets = relay.while_online(login_targets(&config)).await?;
                LoginSession::new(&targets, origin, self.port, DEFAULT_TTL_MS, now_ms())?.into()
            }
            _ => return Err(dmsg_types::invalid("login provider")),
        };
        self.hold()
            .with(|c| dmsg_types::ensure(c.session_generation() == generation, Error::Locked))
            .await?;
        let reply = json!({"url": session.url(&config), "expires_at": session.deadline(), "provider": provider});
        let bind = match params["bind"] == true {
            true => Some(source(params)?.to_string()),
            false => None,
        };
        let mut login = self.login.lock().expect("login state");
        *login = LoginState {
            revision: login.revision.wrapping_add(1),
            session: Some(session),
            generation: Some(generation),
            bind,
            resetting,
            credential_id: params["credential_id"].as_str().map(str::to_owned),
            ..LoginState::default()
        };
        Ok(reply)
    }

    /// Run one of the owner's methods.
    async fn call(&self, module: Module, method: &str, params: &Value) -> Result<Value> {
        if self.local_mode().await && !local_method(method) {
            return Err(dmsg_client::local::only());
        }
        if crate::snapshots::supports(method) && params.get("mode").is_some() {
            return self.snapshot(method, params).await;
        }
        let plan_refresh = method == "plan/status" && params["refresh"].as_bool().unwrap_or(true);
        let cache_session = if !crate::snapshots::invalidates(method).is_empty() || plan_refresh {
            self.hold()
                .with(|c| {
                    if c.display_session().is_err() {
                        return Ok(None);
                    }
                    if plan_refresh {
                        c.cache_invalidate(&[dmsg_client::cache::Kind::Plan])?;
                    }
                    Ok(Some(c.display_session()?))
                })
                .await?
        } else {
            None
        };
        let result = self.module_call(module, method, params).await;
        // Cloud deletes commit one upload at a time. A later error cannot undo
        // earlier removals, so the cached total can be stale on either outcome.
        if let Some(session) = cache_session
            && (result.is_ok() || method == "files/cloud_delete")
        {
            let saved = self
                .hold()
                .with(|c| {
                    c.check_display_session(session)?;
                    if plan_refresh && let Ok(data) = &result {
                        c.cache_invalidate(&[dmsg_client::cache::Kind::Plan])?;
                        c.cache_save(dmsg_client::cache::Kind::Plan, "", data, now_ms())?;
                        self.emit("cache/changed", json!({"kind":"plan"}));
                    } else if !crate::snapshots::invalidates(method).is_empty() {
                        c.cache_invalidate(crate::snapshots::invalidates(method))?;
                        // Profile and name refreshes have no invalidated kind.
                        self.snapshots.clear();
                        for kind in crate::snapshots::invalidates(method) {
                            self.emit("cache/changed", json!({"kind":kind.name()}));
                        }
                    }
                    Ok(())
                })
                .await;
            if let Err(error) = saved {
                dmsg_client::diagnostic::Diagnostic::error(&error).emit();
            }
        }
        result
    }

    // Construct large module futures outside the dispatch future's poll frame.
    // Account approvals may rotate a root before returning, so nesting their
    // full futures can overflow an ordinary Tokio worker stack in debug builds.
    fn module_call<'a>(
        &'a self,
        module: Module,
        method: &'a str,
        params: &'a Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value>> + Send + 'a>> {
        match module {
            Module::Daemon => Box::pin(self.call_daemon(method, params)),
            Module::More => Box::pin(self.call_more(method, params)),
            Module::Account => Box::pin(self.call_account(method, params)),
            Module::Legacy => Box::pin(self.call_legacy(method, params)),
            Module::Agents => Box::pin(self.call_agents(method, params)),
            Module::McpEvents => Box::pin(self.call_mcp_events(method, params)),
            Module::Files => Box::pin(self.call_files(method, params)),
            Module::Mount => Box::pin(self.call_mount(method, params)),
            Module::Wallet => Box::pin(self.call_wallet(method, params)),
            Module::Vault => Box::pin(self.call_vault(method, params)),
            Module::Contacts => Box::pin(self.call_contacts(method, params)),
            Module::Email => Box::pin(self.call_email(method, params)),
            Module::Secrets => Box::pin(self.call_secrets(method, params)),
            Module::Notifications => Box::pin(self.call_notifications(method, params)),
            Module::Transfer => Box::pin(self.call_transfer(method, params)),
            Module::Nearby => Box::pin(self.call_nearby(method, params)),
            // An agent's credential reaches these, never the owner's.
            Module::Agent => Box::pin(async { Err(Error::Forbidden) }),
        }
    }

    /// Run one of [`METHODS`].
    async fn call_daemon(&self, method: &str, params: &Value) -> Result<Value> {
        match method {
            "session/status" => self.status().await,
            "session/login" => self.start_login(params).await,
            "session/login_result" => {
                let (waiting, checking, outcome, approval, credential_id) = {
                    let login = self.login.lock().expect("login state");
                    let waiting = login
                        .session
                        .as_ref()
                        .is_some_and(|s| s.deadline() > now_ms());
                    let outcome = login.outcome.clone();
                    (
                        waiting,
                        login.checking,
                        outcome,
                        login.approval.clone(),
                        login.credential_id.clone(),
                    )
                };
                let pending = waiting || checking;
                let done = outcome.is_some();
                let error = outcome.and_then(|o| o.err());
                // The check holds the client until it ends, and the status
                // would wait for it.
                let status = match pending {
                    true => Value::Null,
                    false => self.status().await?,
                };
                Ok(json!({
                    "pending": pending,
                    "checking": checking,
                    "done": done,
                    "error": error.map(|e| json!({"code": error_code(&e), "message": e.to_string()})),
                    "approval": approval,
                    "credential_id": credential_id,
                    "status": status,
                }))
            }
            "session/accounts" => Ok(to_json(&self.client.lock().await.accounts()?)),
            "device/moved_list" => Ok(to_json(&self.client.lock().await.moved_copies()?)),
            "device/moved_set_aside" => {
                self.nearby.cancel_all().await;
                self.stop_secret_mounts().await;
                self.unmount_library().await?;
                let status = self.client.lock().await.set_aside_moved()?;
                self.sync_requested.store(false, Ordering::Relaxed);
                *self.last_connect.lock().expect("connect report") = None;
                Ok(to_json(&status))
            }
            "device/moved_discard" => {
                let id = text(params, "id")?;
                self.client.lock().await.discard_moved(&id)?;
                Ok(Value::Null)
            }
            // Boxed: each holds the copy's client, which would otherwise sit
            // in every call's future.
            "device/moved_import" => {
                let id = text(params, "id")?;
                let succession = optional(params, "succession", hash)?;
                let report =
                    Box::pin(dmsg_client::moved::import(&self.hold(), &id, succession)).await?;
                Ok(to_json(&report))
            }
            "device/moved_approve_successor" => {
                let id = text(params, "id")?;
                let source = source(params)?;
                Box::pin(dmsg_client::moved::approve_successor(
                    &self.hold(),
                    source,
                    &id,
                ))
                .await
            }
            "session/switch" => {
                let account = account(params, "account")?;
                self.nearby.cancel_all().await;
                let status = self.client.lock().await.switch_account(&account)?;
                self.sync_requested.store(false, Ordering::Relaxed);
                *self.last_connect.lock().expect("connect report") = None;
                Ok(to_json(&status))
            }
            "local_import/preview" => {
                let request = self.hold().with(|c| c.prepare_local_import()).await?;
                let access = local_auth(self, request, params).await?;
                self.hold()
                    .with(|c| dmsg_client::vault::backup::direct::preview(c, access))
                    .await
            }
            "local_import/commit" => {
                let items = parse(params, "items")?;
                let files = parse(params, "files")?;
                dmsg_client::vault::backup::direct::commit(
                    &self.hold(),
                    &text(params, "id")?,
                    items,
                    files,
                    params["folder"].as_str().unwrap_or("root"),
                )
                .await
            }
            "local_import/status" => {
                self.hold()
                    .with(|c| dmsg_client::vault::backup::direct::status(c, &text(params, "id")?))
                    .await
            }
            "local_import/cancel" => {
                self.hold()
                    .with(|c| {
                        dmsg_client::vault::backup::direct::cancel(c, &text(params, "id")?);
                        Ok(Value::Null)
                    })
                    .await
            }
            "session/local_counts" => self.hold().with(|c| c.local_counts()).await,
            "session/local_delete" => {
                let request = self
                    .hold()
                    .with(|c| {
                        ensure(c.status()?.state == "unlocked", Error::Locked)?;
                        c.prepare_local_unlock()
                    })
                    .await?;
                let access = local_auth(self, request, params).await?;
                self.nearby.cancel_all().await;
                self.stop_secret_mounts().await;
                self.unmount_library().await?;
                self.hold()
                    .with(|c| Ok(to_json(&c.delete_local(access)?)))
                    .await
            }
            "session/local_create" | "session/local_unlock" | "session/local_password" => {
                let create = method == "session/local_create";
                let change = method == "session/local_password";
                let _turn = if method == "session/local_unlock" {
                    let turn = self.turn("session/unlock").await;
                    ensure(
                        !self.stopping(),
                        Error::Unavailable("the daemon is stopping".into()),
                    )?;
                    Some(turn)
                } else {
                    None
                };
                let next = params["new_password"]
                    .as_str()
                    .map(|v| zeroize::Zeroizing::new(v.to_owned()));
                if create {
                    self.stop_secret_mounts().await;
                    self.unmount_library().await?;
                }
                self.activity.store(now_ms(), Ordering::Relaxed);
                let request = self
                    .hold()
                    .with(|c| {
                        if create {
                            c.prepare_local_create()
                        } else {
                            c.prepare_local_unlock()
                        }
                    })
                    .await?;
                let access = local_auth(self, request, params).await?;
                let status = if change {
                    let changed = tokio::task::spawn_blocking(move || {
                        access.change_password(
                            next.as_deref().map(String::as_str).unwrap_or_default(),
                        )
                    })
                    .await
                    .map_err(|_| Error::Unavailable("local password".into()))??;
                    self.hold()
                        .with(|c| c.complete_password_change(changed))
                        .await?
                } else {
                    self.hold()
                        .with(|c| {
                            if create {
                                c.complete_local_create(access)
                            } else {
                                c.complete_local_unlock(access)
                            }
                        })
                        .await?
                };
                Ok(to_json(&status))
            }
            "session/unlock" => {
                let selected = optional(params, "account", account)?;
                let fast = params["fast"].as_bool().unwrap_or(false);
                let pairing_poll = params["pairing_poll"].as_bool() == Some(true);
                enum Unlock {
                    Ready(Value),
                    Local(dmsg_client::local::Challenge),
                    Fast(dmsg_client::client::FastUnlock),
                    Login(u64),
                }
                let queued = self.client.lock().await.session_generation();
                let _turn = self.turn("session/unlock").await;
                ensure(
                    !self.stopping(),
                    Error::Unavailable("the daemon is stopping".into()),
                )?;
                // Starting an unlock is activity too: an expired idle deadline
                // must not invalidate its off-lock system presence prompt.
                if !pairing_poll {
                    self.activity.store(now_ms(), Ordering::Relaxed);
                }
                // Preparation can switch/lock the workspace before failing.
                // Shared emits the session change even when no unlock follows,
                // so owner windows and display schedulers discard old content.
                let unlock = self
                    .hold()
                    .with(|client| {
                        let session = client.session_state();
                        if pairing_poll
                            && !matches!(session.state, "pairing_required" | "root_required")
                        {
                            return Ok(Unlock::Ready(to_json(&client.status()?)));
                        }
                        if session.state == "unlocked"
                            && selected.as_ref().is_none_or(|account| {
                                session.account.as_deref() == Some(account.to_string().as_str())
                            })
                        {
                            return Ok(Unlock::Ready(to_json(&client.status()?)));
                        }
                        ensure(client.session_generation() == queued, Error::Locked)?;
                        if let Some(account) = &selected {
                            client.switch_account(account)?;
                            *self.last_connect.lock().expect("connect report") = None;
                        }
                        if client.is_local() {
                            client.prepare_local_unlock().map(Unlock::Local)
                        } else if fast {
                            client.prepare_fast_unlock().map(Unlock::Fast)
                        } else {
                            Ok(Unlock::Login(client.session_generation()))
                        }
                    })
                    .await?;
                let status = match unlock {
                    Unlock::Ready(status) => return Ok(status),
                    Unlock::Local(request) => {
                        let access = local_auth(self, request, params).await?;
                        self.hold()
                            .with(|c| c.complete_local_unlock(access))
                            .await?
                    }
                    Unlock::Fast(prepared) => {
                        let (prepared, key) = blocking(move || {
                            let key = prepared.open();
                            Ok((prepared, key))
                        })
                        .await?;
                        self.under_lock(async |client| {
                            client.complete_fast_unlock(prepared, key).await
                        })
                        .await?
                    }
                    Unlock::Login(generation) => {
                        self.hold().ensure_login().await?;
                        let prepared = self
                            .under_lock(async |client| {
                                ensure(client.session_generation() == generation, Error::Locked)?;
                                client.prepare_pairing_refresh().await
                            })
                            .await?;
                        self.finish_login_unlock(prepared).await?
                    }
                };
                // Unlocking is the person's activity: a window that asks for
                // Touch ID as it comes to the front has no input to report.
                if !pairing_poll {
                    self.activity.store(now_ms(), Ordering::Relaxed);
                }
                if status.account_kind == "cloud" && status.state == "unlocked" {
                    self.request_sync();
                }
                Ok(to_json(&status))
            }
            "session/lock" => {
                self.client.lock().await.lock();
                self.nearby.cancel_all().await;
                self.sync_requested.store(false, Ordering::Relaxed);
                // Versions already signed for submission still go out.
                self.wake();
                self.stop_secret_mounts().await;
                let _ = self.unmount_library().await;
                self.status().await
            }
            "session/logout" => {
                {
                    let mut login = self.login.lock().expect("login state");
                    // A callback already accepted must finish before signing
                    // out; a browser page still waiting loses its session.
                    if login.checking {
                        return Err(Error::Pending);
                    }
                    *login = LoginState {
                        revision: login.revision.wrapping_add(1),
                        ..LoginState::default()
                    };
                }
                let local = self
                    .hold()
                    .with(|c| {
                        if c.is_local() {
                            c.leave_local()?;
                            Ok(true)
                        } else {
                            Ok(false)
                        }
                    })
                    .await?;
                if !local {
                    dmsg_client::passkey::logout(&self.hold()).await?;
                }
                self.signed_out().await;
                self.status().await
            }
            "session/fast_unlock" => {
                let enable = params["enable"]
                    .as_bool()
                    .ok_or_else(|| Error::InvalidInput("missing enable".into()))?;
                let generation = self.client.lock().await.session_generation();
                let _turn = self.turn("session/fast_unlock").await;
                let (prepared, status) = self
                    .hold()
                    .with(|client| {
                        ensure(client.session_generation() == generation, Error::Locked)?;
                        if enable {
                            Ok((client.prepare_enable_fast_unlock()?, client.status()?))
                        } else {
                            Ok((None, client.disable_fast_unlock()?))
                        }
                    })
                    .await?;
                let status = match prepared {
                    Some(prepared) => self.finish_fast_setup(prepared, false).await?,
                    None => status,
                };
                Ok(to_json(&status))
            }
            // Prompt outside the client. Commit and account authorization are
            // serialized after checking that the original session still owns the answer.
            "session/device_bound" => {
                self.hold().ensure_login().await?;
                match params["enable"].as_bool() {
                    Some(true) => {
                        let biometry_only = params["biometry_only"].as_bool().unwrap_or(false);
                        let prepared = self
                            .hold()
                            .with(|client| client.prepare_device_binding(biometry_only))
                            .await?;
                        let opened = blocking(move || prepared.open()).await?;
                        self.under_lock(async |client| client.complete_device_binding(opened).await)
                            .await
                    }
                    Some(false) => {
                        let (prepared, status) = self
                            .under_lock(async |client| {
                                Ok((client.prepare_unbind_device().await?, client.status()?))
                            })
                            .await?;
                        let status = match prepared {
                            Some(prepared) => self.finish_fast_setup(prepared, true).await?,
                            None => status,
                        };
                        // Unbinding a Passkey login also signs this device out.
                        if status.state == "logged_out" {
                            self.signed_out().await;
                        }
                        Ok(to_json(&status))
                    }
                    None => Err(Error::InvalidInput("missing enable".into())),
                }
            }
            "session/migrate_device_bound" => {
                self.hold().ensure_login().await?;
                let prepared = self
                    .hold()
                    .with(|client| client.prepare_migrate_device_binding())
                    .await?;
                let opened = blocking(move || prepared.open()).await?;
                self.under_lock(async |client| client.complete_migrate_device_binding(opened).await)
                    .await
            }
            "account/create" => self.initialize_account().await,
            "account/show" => {
                let state = self
                    .hold()
                    .warm(Warm::Home)
                    .await?
                    .ok_or(Error::PolicyStale)?;
                let view = self.client.lock().await.account_view_of(&state)?;
                Ok(to_json(&view))
            }
            "device/pair_request" => {
                let role = match params["role"].as_str() {
                    Some("member") => ControllerRole::Member,
                    _ => ControllerRole::Administrator,
                };
                let h = self.hold();
                let request = dmsg_client::account::pair_request(&h, role).await?;
                let qr = dmsg_client::qr::png_data(&request.token).ok();
                Ok(
                    json!({"token": request.token, "device_id": hex::encode(*request.device_id), "qr": qr, "expires_at": request.expires_at}),
                )
            }
            "device/pair_scan" => {
                let encoded = text(params, "image")?;
                ensure(encoded.len() <= 12 * 1024 * 1024, Error::QuotaExceeded)?;
                let image = base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .map_err(|_| Error::InvalidInput("image".into()))?;
                ensure(image.len() <= 8 * 1024 * 1024, Error::QuotaExceeded)?;
                let h = self.hold();
                let session = h.with(|c| Ok(c.session_generation())).await?;
                let token = tokio::task::spawn_blocking(move || dmsg_client::qr::scan(&image))
                    .await
                    .map_err(|e| Error::Unavailable(e.to_string()))??;
                h.with(|c| ensure(c.session_generation() == session, Error::Locked))
                    .await?;
                let mut preview = if params["invitation"] == true {
                    dmsg_client::pairing::account_invitation(&h, &token, None, false).await?
                } else {
                    self.device_request_preview(&token).await?
                };
                h.with(|c| ensure(c.session_generation() == session, Error::Locked))
                    .await?;
                preview["token"] = json!(token);
                Ok(preview)
            }
            "qr/png" => {
                let payload = text(params, "text")?;
                let qr = tokio::task::spawn_blocking(move || dmsg_client::qr::png_data(&payload))
                    .await
                    .map_err(|e| Error::Unavailable(e.to_string()))??;
                Ok(json!({ "qr": qr }))
            }
            "device/pair_inspect" => self.device_request_preview(&text(params, "token")?).await,
            "device/join_invitation" => {
                let h = self.hold();
                let before = h
                    .with(|c| {
                        let s = c.session_state();
                        Ok((s.state, s.account))
                    })
                    .await?;
                let result = dmsg_client::pairing::account_invitation(
                    &h,
                    &text(params, "invitation")?,
                    params["principal"].as_str(),
                    params["bind_login"] == true,
                )
                .await;
                if let Ok(after) = h
                    .with(|c| {
                        let s = c.session_state();
                        Ok((s.state, s.account))
                    })
                    .await
                    && after != before
                {
                    self.emit("session/changed", json!({"state": after.0}));
                }
                result
            }
            "device/saved_invitation" => Ok(json!(
                self.hold()
                    .with(|c| dmsg_client::pairing::saved_invitation(c))
                    .await?
            )),
            "device/pair_invite" => {
                let replaces = optional(params, "replaces", hash)?;
                let single_enroll = params["single_enroll"] == true || replaces.is_some();
                self.pairing
                    .start_with_options(
                        &self.hold(),
                        params["with_login"] == true,
                        single_enroll,
                        replaces,
                    )
                    .await
            }
            "device/pair_invite_status" => {
                self.pairing
                    .status(&self.hold(), &text(params, "id")?)
                    .await
            }
            "device/pair_invite_cancel" => {
                self.pairing
                    .cancel(&self.hold(), &text(params, "id")?)
                    .await?;
                Ok(Value::Null)
            }
            "device/approve" => {
                let token = text(params, "token")?;
                let expected_device = params["device"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let role = match params["role"].as_str() {
                    Some("administrator" | "Administrator") => Some(ControllerRole::Administrator),
                    Some("member" | "Member") => Some(ControllerRole::Member),
                    None => None,
                    Some(_) => return Err(Error::InvalidInput("role".into())),
                };
                let capabilities: Option<Vec<dmsg_types::user::Capability>> =
                    optional(params, "capabilities", parse)?;
                // Left out, the request decides; null only adds the device.
                let replaces = params
                    .get("replaces")
                    .map(|_| optional(params, "replaces", hash))
                    .transpose()?;
                dmsg_client::approval::enroll_device_request(
                    &self.hold(),
                    source(params)?,
                    &token,
                    expected_device,
                    role,
                    capabilities,
                    replaces,
                )
                .await
            }
            "sync/run" => {
                let report = self
                    .sync_pass(SyncTrigger::Manual, None)
                    .await?
                    .ok_or(Error::Pending)?;
                Ok(to_json(&report))
            }
            "sync/status" => {
                let client = self.client.lock().await;
                let status = client.status()?;
                Ok(json!({
                    "pending": status.pending_sync,
                    "conflicts": status.conflicts,
                    "last_sync": status.last_sync,
                    "resident": status.resident,
                    "interval_ms": self.settings.sync_interval_ms,
                    "sync_initialized": dmsg_client::sync::initialized(&client)?,
                    "syncing": self.sync_progress_for(client.session_generation()).is_some() && self.syncing.load(Ordering::Relaxed),
                    "sync_progress": self.sync_progress_for(client.session_generation()),
                }))
            }
            "cache/status" => self.hold().with(|c| c.cache_status()).await,
            "cache/clear" => {
                dmsg_client::cache::clear(&self.hold()).await?;
                self.display.clear();
                self.snapshots.clear();
                self.emit("profile/changed", Value::Null);
                self.emit("names/changed", Value::Null);
                self.emit("cache/changed", json!({"kind":"all"}));
                Ok(Value::Null)
            }
            "profile/display" => self.profile_display().await,
            "profile/show" => Ok(to_json(&profile::show(&self.hold()).await?)),
            "profile/pending" => Ok(json!(self.hold().with(|c| c.document_pending()).await?)),
            "profile/publish" => {
                self.hold().ensure_login().await?;
                let document: PrincipalDocument = serde_json::from_value(params.clone())
                    .map_err(|e| Error::InvalidInput(format!("profile: {e}")))?;
                let _turn = self.turn("profile").await;
                // The account's mutation journal and approval sequence must settle
                // together; use the existing serialized account-mutation path.
                let info = self
                    .under_lock_signing(async |client| client.publish_document(&document).await)
                    .await?;
                if info.state.version == info.published_version {
                    self.emit("profile/changed", Value::Null);
                }
                Ok(
                    json!({"version": info.state.version, "published_version": info.published_version, "published": info.state.version == info.published_version}),
                )
            }
            "profile/retry" => {
                self.hold().ensure_login().await?;
                let _turn = self.turn("profile").await;
                // Settles the same account mutation journal before republishing.
                let info = self
                    .under_lock_signing(async |client| client.retry_document().await)
                    .await?;
                if info.state.version == info.published_version {
                    self.emit("profile/changed", Value::Null);
                }
                Ok(
                    json!({"version": info.state.version, "published_version": info.published_version, "published": info.state.version == info.published_version}),
                )
            }
            "profile/resolve" => {
                let account = account(params, "account")?;
                Ok(to_json(
                    &profile::resolve_account(&self.hold(), &account).await?,
                ))
            }
            "profile/avatar" => {
                let shared = self.hold();
                let h = Unlocked::new(&shared).await?;
                let path = absolute(params, "path")?;
                let image = blocking(move || {
                    let size = std::fs::metadata(&path)
                        .map_err(|e| Error::InvalidInput(format!("path: {e}")))?
                        .len();
                    if size > dmsg_client::principal::MAX_AVATAR as u64 {
                        return Err(Error::InvalidInput("avatar".into()));
                    }
                    std::fs::read(&path).map_err(|e| Error::InvalidInput(format!("path: {e}")))
                })
                .await?;
                let _turn = self.turn("profile").await;
                Ok(to_json(&profile::upload_avatar(&h, &image).await?))
            }
            "profile/avatar_legacy" => {
                let archive = text(params, "archive")?;
                let source = text(params, "source")?;
                // The archive read and the upload stay on the same account.
                let hold = self.hold();
                let bytes = hold.with(|c| c.legacy_avatar(&archive, &source)).await?;
                let _turn = self.turn("profile").await;
                Ok(to_json(&profile::upload_avatar(&hold, &bytes).await?))
            }
            "profile/avatar_image" => {
                let url = text(params, "avatar_url")?;
                let shared = self.hold();
                let h = Unlocked::new(&shared).await?;
                if let Some(cached) = h.with(|c| c.profile_avatar(&url)).await? {
                    return Ok(crate::display::image(&cached.mime, &cached.bytes));
                }
                let image = profile::avatar(&h, &url).await?;
                h.with(|_| Ok(())).await?;
                // A data URL the desktop shows without fetching anything.
                Ok(image.map_or(Value::Null, |(mime, bytes)| {
                    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
                    json!({"mime": mime, "url": format!("data:{mime};base64,{data}")})
                }))
            }
            "workspace/reset" => {
                self.stop_secret_mounts().await;
                self.unmount_library().await?;
                let mut client = self.client.lock().await;
                // The caller names this device, as shown in the status.
                if Some(text(params, "device")?) != client.status()?.device_id {
                    return Err(Error::InvalidInput("device does not match".into()));
                }
                Ok(to_json(&client.reset()?))
            }
            "daemon/stop" => {
                let session = optional(params, "locked_session", text)?;
                self.stop(params["if_idle"] == true, session.as_deref())
                    .await
            }
            "daemon/status" => self.status().await,
            "app/initialize" => {
                if params["device_label"].is_string() || params["device_platform"].is_string() {
                    let label = params["device_label"].as_str();
                    let platform = params["device_platform"].as_str();
                    let _ = self
                        .hold()
                        .with(|c| c.set_local_device_hint(label, platform))
                        .await;
                }
                Ok(json!({
                    "protocol": APP_PROTOCOL,
                    "daemonVersion": env!("CARGO_PKG_VERSION"),
                    "instanceId": self.instance,
                    "status": self.status().await?,
                }))
            }
            "app/activity" => Ok(Value::Null),
            "app/network" => {
                if !self.local_mode().await {
                    self.network_returned().await;
                }
                Ok(Value::Null)
            }
            "events/poll" => Ok(json!({"seq": self.seq.load(Ordering::Relaxed)})),
            "approval/list" => {
                let all = params["all"].as_bool().unwrap_or(false);
                if params["ids_only"] == true {
                    return Ok(to_json(
                        &dmsg_client::approval::waiting_ids(&self.hold()).await?,
                    ));
                }
                Ok(Value::Array(
                    dmsg_client::approval::list(&self.hold(), all).await?,
                ))
            }
            // The CLI names a request by a unique prefix.
            "approval/show" => {
                let mut client = self.client.lock().await;
                let id = client.approval_id(&text(params, "id")?)?;
                client.approval(&id)
            }
            "approval/respond" => {
                // Only a person answers: the desktop approval window or an
                // interactive terminal says so; scripts, agents and web
                // pages never do.
                if params["human"] != true {
                    return Err(Error::Forbidden);
                }
                let approve = params["approve"]
                    .as_bool()
                    .ok_or_else(|| Error::InvalidInput("approve".into()))?;
                let id = text(params, "id")?;
                let digest = text(params, "digest")?;
                let via = source(params)?;
                if approve {
                    let request = self
                        .hold()
                        .with(|c| {
                            if c.is_local()
                                && c.status()?.local_unlock_method == "password"
                                && c.approval(&id)?["type"] == "vault_backup"
                            {
                                return c.prepare_local_unlock().map(Some);
                            }
                            Ok(None)
                        })
                        .await?;
                    if let Some(request) = request {
                        let access = local_auth(self, request, params).await?;
                        self.hold().with(|c| c.verify_local(&access)).await?;
                    }
                }
                let outcome = self.respond(&id, &digest, approve, via).await;
                // Who decided, through which way in, on whose request.
                let mut client = self.client.lock().await;
                let request = client.approval(&id).unwrap_or_default();
                let detail = format!(
                    "{} from {}",
                    request["type"].as_str().unwrap_or("?"),
                    request["source"].as_str().unwrap_or("?")
                );
                let action = if approve {
                    "approval/approve"
                } else {
                    "approval/reject"
                };
                let code = outcome.as_ref().err().map_or("ok".into(), error_code);
                client.audit("owner", via, action, Some(&id), Some(&detail), &code);
                // A failure changes the request too: its state or its error.
                if outcome.is_err() {
                    self.emit("approval/changed", Value::Null);
                }
                outcome
            }
            "approval/cancel" => {
                let mut client = self.client.lock().await;
                let id = client.approval_id(&text(params, "id")?)?;
                client.approval_cancel(&id)
            }
            "approval/reconcile" => {
                self.reconcile_pass().await?;
                Ok(Value::Array(self.client.lock().await.approvals(false)?))
            }
            // A file compared with a request's digest: hashed here, outside
            // the client, since it may be large.
            "approval/check_file" => {
                let id = text(params, "id")?;
                let path = absolute(params, "path")?;
                let shared = self.hold();
                let h = Unlocked::new(&shared).await?;
                let id = h.with(|c| c.approval_id(&id)).await?;
                let (name, size, sha256) = blocking(move || {
                    let (size, _) = dmsg_client::approval::file_stamp(&path)?;
                    Ok((
                        dmsg_client::approval::file_name(&path),
                        size,
                        dmsg_client::attest::file_sha256(&path)?,
                    ))
                })
                .await?;
                h.with(|c| c.approval_file_checked(&id, &name, size, sha256))
                    .await
            }
            "attest/request" => {
                let shared = self.hold();
                let h = Unlocked::new(&shared).await?;
                let input: StatementInput = parse(params, "statement")?;
                let file = optional(params, "file", absolute)?;
                let library = match &params["library"] {
                    Value::Null => None,
                    value => Some((text(value, "file")?, text(value, "version")?)),
                };
                let source_file = match (&file, &library) {
                    // Hashed here, outside the client, since it may be large.
                    (Some(path), None) => {
                        let path = path.clone();
                        Some(blocking(move || dmsg_client::attest::local_file(&path)).await?)
                    }
                    (None, Some((file, version))) => Some(FileSource::Library(file, version)),
                    (None, None) => None,
                    _ => {
                        return Err(Error::InvalidInput(
                            "give a file or a library version".into(),
                        ));
                    }
                };
                h.with(|c| c.attest_request(source(params)?, input, source_file))
                    .await
            }
            "attest/readiness" => {
                dmsg_client::attest::attest_readiness(&self.hold(), params["id"].as_str()).await
            }
            "attest/action" => {
                let action = dmsg_client::codec::unb64(&text(params, "action")?)?;
                dmsg_client::attest::action_request(&self.hold(), source(params)?, &action).await
            }
            "attest/history" => Ok(Value::Array(
                dmsg_client::attest::history(&self.hold()).await?,
            )),
            "attest/export" => {
                let bundle = self
                    .client
                    .lock()
                    .await
                    .attest_bundle(&text(params, "execution")?)?;
                Ok(to_json(&bundle))
            }
            "attest/verify" => {
                let bundle: Bundle = parse(params, "bundle")?;
                let file = optional(params, "file", absolute)?;
                let (ic, homes) = dmsg_client::attest::verification_context(&self.hold()).await?;
                let root = ic.root_key();
                let report = blocking(move || {
                    dmsg_client::attest::verify_bundle(&bundle, file.as_deref(), &root, &homes)
                })
                .await?;
                Ok(to_json(
                    &dmsg_client::attest::verify_current(&ic, report).await?,
                ))
            }
            "device/capabilities" => {
                let device = hash(params, "device")?;
                let capabilities = params["capabilities"]
                    .as_array()
                    .ok_or_else(|| Error::InvalidInput("capabilities".into()))?
                    .iter()
                    .map(|c| capability(c.as_str().unwrap_or_default()))
                    .collect::<Result<Vec<_>>>()?;
                let via = source(params)?;
                dmsg_client::approval::capabilities_request(&self.hold(), via, device, capabilities)
                    .await
            }
            "device/formal_approve" => {
                let enable = params["enable"]
                    .as_bool()
                    .ok_or_else(|| Error::InvalidInput("enable".into()))?;
                dmsg_client::approval::formal_approve_request(&self.hold(), source(params)?, enable)
                    .await
            }
            "device/revoke" => {
                let device = hash(params, "device")?;
                dmsg_client::approval::revoke_request(&self.hold(), source(params)?, device).await
            }
            "connect/invite" => dmsg_client::connect::invite(&self.hold()).await,
            "connect/candidates" => {
                dmsg_client::connect::candidates(&self.hold(), &text(params, "invite")?).await
            }
            "connect/grant" => {
                if params["human"] != true {
                    return Err(Error::Forbidden);
                }
                let (invite, pairing) = (text(params, "invite")?, text(params, "pairing")?);
                let shared = self.hold();
                let h = Unlocked::new(&shared).await?;
                let _turn = self.turn(&format!("connect/invite:{invite}")).await;
                dmsg_client::connect::grant(&h, &invite, &pairing).await
            }
            "connect/pairings" => dmsg_client::connect::pairings(&self.hold()).await,
            "connect/revoke" => {
                dmsg_client::connect::revoke(&self.hold(), &text(params, "pairing")?).await
            }
            "connect/sync" => {
                let report = to_json(&self.connect_pass().await?);
                *self.last_connect.lock().expect("connect report") = Some(report.clone());
                Ok(report)
            }
            "connect/status" => {
                let status = self.client.lock().await.status()?;
                Ok(json!({
                    "approvals_waiting": status.approvals_waiting,
                    "sealed_requests": status.sealed_requests,
                    "hints": self.hints.lock().expect("hint state").clone(),
                    "last_sync": self.last_connect.lock().expect("connect report").clone(),
                }))
            }
            "hint/status" => Ok(to_json(&self.hints.lock().expect("hint state").clone())),
            _ => Err(Error::NotFound),
        }
    }
}

fn capability(name: &str) -> Result<dmsg_types::user::Capability> {
    use dmsg_types::user::Capability;
    match name {
        "content_sign" | "ContentSign" => Ok(Capability::ContentSign),
        "vault_unlock" | "VaultUnlock" => Ok(Capability::VaultUnlock),
        "root_manage" | "RootManage" => Ok(Capability::RootManage),
        "formal_approve" | "FormalApprove" => Ok(Capability::FormalApprove),
        "wallet_approve" | "WalletApprove" => Ok(Capability::WalletApprove),
        _ => Err(Error::InvalidInput(format!("capability {name}"))),
    }
}

/// The events a method's success announces; reads announce none, since
/// windows reload on them.
fn events_of(module: Module, method: &str, params: &Value) -> &'static [&'static str] {
    match module {
        Module::Daemon => match method {
            "session/logout" => &["session/changed", "approval/changed", "login/changed"],
            "session/switch"
            | "session/local_delete"
            | "session/local_create"
            | "session/local_unlock"
            | "session/local_password"
            | "session/unlock"
            | "session/lock"
            | "workspace/reset"
            | "account/create"
            | "device/moved_set_aside" => &["session/changed", "approval/changed"],
            // sync_pass announces both progress and completion, including errors.
            "sync/run" => &[],
            "approval/respond"
            | "approval/cancel"
            | "approval/reconcile"
            | "approval/check_file"
            | "attest/request"
            | "attest/action"
            | "device/capabilities"
            | "device/formal_approve"
            | "device/approve"
            | "device/revoke"
            | "device/moved_approve_successor"
            | "connect/sync" => &["approval/changed"],
            "device/moved_import" => &["files/changed"],
            "local_import/commit" => &["vault/changed", "files/changed"],
            "connect/grant" | "connect/revoke" => &["connect/changed"],
            "session/fast_unlock" | "session/device_bound" | "session/migrate_device_bound" => {
                &["session/changed"]
            }
            _ => &[],
        },
        Module::More => crate::methods::events_of(method),
        Module::Account => crate::account_methods::events_of(method),
        Module::Legacy => crate::legacy_methods::events_of(method),
        Module::Agents | Module::Agent => crate::agents::events_of(method),
        Module::McpEvents => &[],
        Module::Notifications => &[],
        Module::Transfer => crate::transfer::events_of(method),
        Module::Nearby => crate::nearby::events_of(method),
        Module::Files => crate::files_methods::events_of(method),
        Module::Mount => crate::mount::events_of(method),
        Module::Wallet => crate::wallet_methods::events_of(method),
        Module::Vault => crate::vault_methods::events_of(method),
        Module::Contacts => crate::contacts_methods::events_of(method),
        Module::Email => crate::email_methods::events_of(method, params),
        Module::Secrets => match method {
            "secrets/packages/import" => &["vault/changed", "files/changed"],
            "secrets/shares/publish" | "secrets/shares/revoke" | "secrets/shares/reconcile" => {
                &["files/changed"]
            }
            "secrets/discovery/import_request"
            | "secrets/mounts/save_request"
            | "secrets/mounts/start"
            | "secrets/mounts/stop"
            | "secrets/mounts/remove"
            | "secrets/mounts/revoke_reads"
            | "secrets/ssh/binding_request"
            | "secrets/ssh/disable"
            | "secrets/run/request"
            | "secrets/run/claim"
            | "secrets/run/report"
            | "secrets/policies/save_request"
            | "secrets/policies/delete_request"
            | "secrets/policies/disable"
            | "secrets/uses/cancel"
            | "secrets/uses/mark_reviewed" => &["approval/changed", "agent/changed"],
            _ => &[],
        },
    }
}

/// The bearer credential of a request without an `Origin`: web pages
/// cannot even learn whether the daemon runs.
fn bearer(headers: &HeaderMap) -> Option<&str> {
    if headers.contains_key(header::ORIGIN) {
        return None;
    }
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

/// Compare a presented secret without leaking where it differs.
pub(crate) fn constant_time_eq(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

async fn status(State(daemon): State<Arc<Daemon>>, headers: HeaderMap) -> Response {
    if !daemon.owner(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match daemon.status().await {
        Ok(value) => Json(value).into_response(),
        Err(error) => (StatusCode::SERVICE_UNAVAILABLE, error.to_string()).into_response(),
    }
}

async fn rpc(State(daemon): State<Arc<Daemon>>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(session) = daemon.session(&headers).await else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Ok(request) = serde_json::from_slice::<RpcRequest>(&body) else {
        return Json(reply_error(&Value::Null, -32700, "parse error")).into_response();
    };
    Json(daemon.dispatch(request, &session, false).await).into_response()
}

#[derive(Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
enum PreviewRequest {
    Library {
        id: String,
        #[serde(default)]
        version: Option<String>,
    },
    Channel {
        channel: String,
        seq: u64,
    },
}

/// Binary/JSON in-memory fullscreen preview endpoint for the owner desktop app.
/// Images stream as raw bytes (avoiding base64 inflation and WS frame caps);
/// Markdown, text, and fallbacks return structured JSON.
async fn preview(State(daemon): State<Arc<Daemon>>, headers: HeaderMap, body: Bytes) -> Response {
    if !daemon.owner(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if daemon.stopping() {
        return preview_error(Error::Unavailable("the daemon is stopping".into()));
    }
    let Ok(request) = serde_json::from_slice::<PreviewRequest>(&body) else {
        return preview_error(Error::InvalidInput("preview request".into()));
    };
    let h = daemon.hold();
    let result = match request {
        PreviewRequest::Library { id, version } => {
            dmsg_client::library::reading::preview_full(&h, &id, version.as_deref()).await
        }
        PreviewRequest::Channel { channel, seq } => {
            dmsg_client::channel::preview_attachment(&h, &channel, seq, &mut |_, _| {}).await
        }
    };
    let value = match result {
        Ok(value) => value,
        Err(error) => return preview_error(error),
    };
    match value.content {
        dmsg_client::preview::PreviewContent::Image(bytes) => {
            let meta_json = serde_json::to_vec(&value.meta).unwrap_or_default();
            let meta_header = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(meta_json);
            let mut resp = Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, value.meta.mime.as_str())
                .header(header::CACHE_CONTROL, "no-store")
                .header("x-dmsg-preview-kind", "image")
                .header("x-dmsg-preview-meta", meta_header);
            if resp.headers_ref().is_none() {
                resp = Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "application/octet-stream")
                    .header(header::CACHE_CONTROL, "no-store")
                    .header("x-dmsg-preview-kind", "image");
            }
            resp.body(axum::body::Body::from(bytes.to_vec()))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
        _ => {
            let mut response = Json(value.to_json()).into_response();
            response.headers_mut().insert(
                header::CACHE_CONTROL,
                axum::http::HeaderValue::from_static("no-store"),
            );
            response.headers_mut().insert(
                axum::http::HeaderName::from_static("x-dmsg-preview-kind"),
                axum::http::HeaderValue::from_static("json"),
            );
            response
        }
    }
}

fn preview_error(error: Error) -> Response {
    let status = match &error {
        Error::Locked => StatusCode::LOCKED,
        Error::NotFound => StatusCode::NOT_FOUND,
        Error::Forbidden | Error::UnsupportedProtocol => StatusCode::FORBIDDEN,
        Error::InvalidInput(_) => StatusCode::BAD_REQUEST,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (
        status,
        Json(json!({"error": {"code": error_code(&error), "message": error.to_string()}})),
    )
        .into_response()
}

/// A JSON-RPC error reply.
fn reply_error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// A method's failure, with the dMsg error code in `data`.
fn reply_failure(id: &Value, error: &Error) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": -32000, "message": error.to_string(), "data": {"code": error_code(error)}},
    })
}

/// Whether an owner's request moves the idle lock. Waiting readers do not:
/// a stream would otherwise keep the device unlocked forever. A client that
/// `reports` its person's activity moves it only with `app/activity`. An
/// agent's requests never do: an agent that polls is not the person, and a
/// resident Agent ID works while locked.
fn is_activity(request: &RpcRequest, reports: bool) -> bool {
    let method = request.method.as_str();
    if method.starts_with("notifications/") || request.pairing_poll() {
        return false;
    }
    if reports {
        return method == "app/activity";
    }
    !matches!(
        method,
        "events/poll" | "daemon/status" | "app/initialize" | "app/network" | "mcp-events/poll"
    )
}

impl Daemon {
    /// Run one request and announce what it changed. An agent's session
    /// reaches only the agent methods, and the owner's never does.
    async fn dispatch(&self, request: RpcRequest, session: &Session, reports: bool) -> Value {
        let id = &request.id;
        if request.jsonrpc != "2.0" {
            return reply_error(id, -32600, "invalid request");
        }
        let method = request.method.as_str();
        if self.stopping()
            && !matches!(
                method,
                "daemon/status" | "session/status" | "app/initialize" | "events/poll"
            )
        {
            return reply_failure(id, &Error::Unavailable("the daemon is stopping".into()));
        }
        let Some(module) = route(method) else {
            return reply_error(id, -32601, "method not found");
        };
        let agent_method = module == Module::Agent;
        if agent_method != matches!(session, Session::Agent(_)) {
            return reply_failure(id, &Error::Forbidden);
        }
        if matches!(
            method,
            "notifications/next"
                | "notifications/context"
                | "notifications/result"
                | "notifications/migrate"
        ) && !reports
        {
            return reply_failure(id, &Error::Forbidden);
        }
        if !agent_method && is_activity(&request, reports) {
            self.activity.store(now_ms(), Ordering::Relaxed);
        }
        let before = if request.pairing_poll() {
            let client = self.client.lock().await;
            Some((client.session_generation(), client.session_state().state))
        } else {
            None
        };
        let started = std::time::Instant::now();
        let outcome = match session {
            Session::Owner => self.call(module, method, &request.params).await,
            Session::Agent(agent) => self.call_agent(agent, method, &request.params).await,
        };
        log_call(
            method,
            &request.params,
            agent_method,
            &outcome,
            started.elapsed(),
        );
        match outcome {
            Ok(result) => {
                // A no-op poll must not discard the desktop's joining request.
                let changed = if let Some(before) = before {
                    let client = self.client.lock().await;
                    before != (client.session_generation(), client.session_state().state)
                } else {
                    true
                };
                if changed {
                    for kind in events_of(module, method, &request.params) {
                        self.emit(kind, json!({"method": method}));
                    }
                }
                json!({"jsonrpc": "2.0", "id": id, "result": result})
            }
            Err(error) => {
                // A failed decision may still have changed the request.
                if method == "approval/respond" {
                    self.emit("approval/changed", Value::Null);
                } else if method == "files/cloud_delete" {
                    self.emit("files/changed", json!({"method": method}));
                }
                reply_failure(id, &error)
            }
        }
    }
}

/// `ok`, or the error code.
pub(crate) fn outcome<T>(result: &Result<T>) -> String {
    result.as_ref().err().map_or("ok".into(), error_code)
}

/// Log a call by its method, the tool an agent ran, its outcome and how
/// long it took; the steady polls only when they fail.
fn log_call(
    method: &str,
    params: &Value,
    agent: bool,
    result: &Result<Value>,
    elapsed: std::time::Duration,
) {
    let code = outcome(result);
    // An unknown method or tool may be arbitrary user input.
    let method = if route(method).is_some() {
        method
    } else {
        "unknown"
    };
    let tool = params["tool"]
        .as_str()
        .filter(|_| matches!(method, "mcp/call" | "ap/call"))
        .filter(|t| dmsg_agent::tools::is_standard(t) || dmsg_agent::tools::is_dmsg(t));
    let quiet = matches!(
        method,
        "session/status"
            | "session/login_result"
            | "daemon/status"
            | "app/initialize"
            | "app/activity"
            | "app/network"
            | "events/poll"
            | "hint/status"
            | "connect/status"
            | "sync/status"
            | "mcp-events/poll"
            | "mcp/changed"
    ) || tool == Some("dmsg_events_next");
    if quiet && code == "ok" {
        return;
    }
    let by = if agent { "agent" } else { "owner" };
    let ms = elapsed.as_millis();
    match tool {
        Some(tool) => crate::logs::result(
            "call",
            &[
                ("method", &method),
                ("tool", &tool),
                ("by", &by),
                ("ms", &ms),
            ],
            result,
        ),
        None => crate::logs::result(
            "call",
            &[("method", &method), ("by", &by), ("ms", &ms)],
            result,
        ),
    }
}

/// `/ws/app/v1`: JSON-RPC requests in, replies and `event` notifications out.
async fn socket(
    State(daemon): State<Arc<Daemon>>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if !daemon.owner(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    upgrade
        .max_message_size(MAX_REQUEST)
        .on_upgrade(move |socket| serve_socket(daemon, socket))
}

async fn serve_socket(daemon: Arc<Daemon>, socket: WebSocket) {
    let (mut sink, mut stream) = socket.split();
    let mut events = daemon.events.subscribe();
    let (replies, mut outgoing) = tokio::sync::mpsc::channel::<Value>(64);
    // `app/initialize {activity: "reported"}`: the client, such as the
    // desktop with its reads on events, reports its person's activity.
    let mut reports = false;
    loop {
        tokio::select! {
            message = stream.next() => {
                let Some(Ok(message)) = message else { break };
                let Message::Text(text) = message else { continue };
                let Ok(request) = serde_json::from_str::<RpcRequest>(&text) else {
                    let _ = replies.send(reply_error(&Value::Null, -32700, "parse error")).await;
                    continue;
                };
                if request.method == "app/initialize" {
                    reports = request.params["activity"] == "reported";
                }
                // Requests run concurrently so a slow one never stalls events.
                let daemon = daemon.clone();
                let replies = replies.clone();
                tokio::spawn(async move {
                    let _ = replies.send(daemon.dispatch(request, &Session::Owner, reports).await).await;
                });
            }
            Some(reply) = outgoing.recv() => {
                if sink.send(Message::Text(reply.to_string().into())).await.is_err() {
                    break;
                }
            }
            event = events.recv() => {
                let note = match event {
                    Ok(event) => json!({"jsonrpc": "2.0", "method": "event", "params": event}),
                    // Missed events: the client fetches a fresh snapshot.
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        json!({"jsonrpc": "2.0", "method": "event", "params": {"type": "resync"}})
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                if sink.send(Message::Text(note.to_string().into())).await.is_err() {
                    break;
                }
            }
        }
    }
}

async fn callback_page(State(daemon): State<Arc<Daemon>>) -> Response {
    if !daemon.pending_login() {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        [
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; script-src 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'",
            ),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        Html(CALLBACK_PAGE),
    )
        .into_response()
}

/// The check runs in its own task: a browser that leaves before the answer
/// drops the request, which would leave the login checking and half applied.
async fn callback(State(daemon): State<Arc<Daemon>>, headers: HeaderMap, body: Bytes) -> Response {
    tokio::spawn(check_callback(daemon, headers, body))
        .await
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn check_callback(daemon: Arc<Daemon>, headers: HeaderMap, body: Bytes) -> Response {
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    let own = [
        format!("http://127.0.0.1:{}", daemon.port),
        format!("http://[::1]:{}", daemon.port),
    ];
    let cbor = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        == Some("application/cbor");
    if !origin.is_some_and(|o| own.iter().any(|x| x == o)) || !cbor {
        return (StatusCode::FORBIDDEN, "refused").into_response();
    }
    let now = now_ms();
    let (accepted, mut session, bind, generation, resetting, revision) = {
        let mut login = daemon.login.lock().expect("login state");
        let Some(session) = login.session.as_ref().filter(|s| s.deadline() > now) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let accepted = session.accept(&body, now);
        match &accepted {
            // Unavailable is a login-page error whose version and state
            // accept has checked. It ends the login just like a result.
            Ok(_) | Err(Error::Unavailable(_)) => {}
            Err(error) => return (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
        }
        // Validate and claim atomically: foreign/malformed callbacks leave
        // the real session intact, and only one matching callback wins.
        let session = login.session.take().expect("claimed callback");
        login.checking = true;
        (
            accepted,
            session,
            login.bind.clone(),
            login.generation,
            login.resetting,
            login.revision,
        )
    };
    daemon.emit("login/changed", Value::Null);
    let selected_credential = match &accepted {
        Ok(dmsg_client::login::LoginProof::Passkey(response)) => {
            Some(dmsg_client::codec::b64(&response.credential_id))
        }
        _ => None,
    };
    let accepted = match accepted {
        Ok(proof) => session.complete(proof).await,
        Err(error) => Err(error),
    };
    let full_credential = matches!(&accepted, Err(Error::SessionLimitExceeded))
        .then_some(selected_credential)
        .flatten();
    let outcome = match accepted {
        // A second login for the unlocked account: it waits for the
        // person to approve binding it. Either checks the login on the
        // IC under the client, which `session/login_result` answers
        // beside.
        Ok(Some(delegated)) => match bind {
            Some(source) => daemon
                .under_lock(async |client| {
                    dmsg_types::ensure(
                        daemon.login.lock().expect("login state").revision == revision,
                        Error::Expired,
                    )?;
                    dmsg_types::ensure(
                        generation.is_none_or(|g| client.session_generation() == g),
                        Error::Locked,
                    )?;
                    client.bind_delegated_login(&source, delegated).await
                })
                .await
                .and_then(|approval| {
                    let mut login = daemon.login.lock().expect("login state");
                    dmsg_types::ensure(login.revision == revision, Error::Expired)?;
                    login.approval = Some(approval);
                    drop(login);
                    daemon.emit("approval/changed", Value::Null);
                    Ok(())
                }),
            None => {
                let login = async {
                    let prepared = daemon
                        .under_lock(async |client| {
                            dmsg_types::ensure(
                                daemon.login.lock().expect("login state").revision == revision,
                                Error::Expired,
                            )?;
                            dmsg_types::ensure(
                                generation.is_none_or(|g| client.session_generation() == g),
                                Error::Locked,
                            )?;
                            client.prepare_login(delegated).await
                        })
                        .await?;
                    daemon.finish_login_unlock(prepared).await.map(|_| ())
                }
                .await;
                let state = daemon.client.lock().await.session_state().state;
                // The login may have selected another account.
                *daemon.last_connect.lock().expect("connect report") = None;
                // No method call carries it, so the windows hear of it
                // here, as they hear of `session/unlock`; a failed login
                // has dropped the one before.
                crate::logs::write("session/changed", &[("state", &state)]);
                daemon.emit("session/changed", json!({"state": state}));
                daemon.emit("approval/changed", Value::Null);
                if login.is_ok() && state == "unlocked" {
                    daemon.request_sync();
                }
                login
            }
        },
        Ok(None) => {
            let signed_out = daemon
                .hold()
                .with(|c| {
                    dmsg_types::ensure(
                        daemon.login.lock().expect("login state").revision == revision,
                        Error::Expired,
                    )?;
                    dmsg_types::ensure(
                        generation.is_none_or(|g| c.session_generation() == g),
                        Error::Locked,
                    )?;
                    if !resetting {
                        c.logout()?;
                        daemon.emit("session/changed", Value::Null);
                    }
                    Ok(())
                })
                .await;
            if signed_out.is_ok() && !resetting {
                daemon.signed_out().await;
            }
            signed_out
        }
        Err(error) => Err(error),
    };
    // The person acted in the browser, where no client reports activity.
    if outcome.is_ok() {
        daemon.activity.store(now_ms(), Ordering::Relaxed);
    }
    {
        let mut login = daemon.login.lock().expect("login state");
        // A callback from a replaced flow must not retarget its recovery action.
        if login.revision != revision {
            return (StatusCode::CONFLICT, "superseded").into_response();
        }
        login.checking = false;
        login.outcome = Some(outcome.clone());
        if full_credential.is_some() {
            login.credential_id = full_credential;
        }
    }
    daemon.emit("login/changed", Value::Null);
    match outcome {
        Ok(()) => (StatusCode::OK, "ok").into_response(),
        Err(Error::Forbidden) => (StatusCode::FORBIDDEN, "refused").into_response(),
        Err(error) => (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
    }
}

/// CPU-heavy file work belongs on the blocking pool, outside both the
/// shared client and the async executor's worker threads.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| Error::Unavailable(format!("file worker: {e}")))?
}

#[cfg(test)]
#[path = "display_tests.rs"]
mod display_tests;

#[cfg(test)]
#[path = "recovery_watch_tests.rs"]
mod recovery_watch_tests;

#[cfg(test)]
#[path = "notifications_tests.rs"]
mod notifications_tests;

#[cfg(test)]
#[path = "daemon_sync_tests.rs"]
mod sync_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::Remote;

    /// What the scheduler decides with only the latest attempt to go on.
    fn sync_retry_due(client: &Client, now: u64) -> bool {
        use dmsg_client::sync::{Due, Moment, Schedule};
        let last = client.last_sync().ok().flatten();
        client.session_state().state == "unlocked"
            && Schedule::new(now).due(&Moment {
                now,
                last: last.as_ref(),
                ..Moment::default()
            }) == Due::Now
    }

    #[tokio::test]
    async fn failure_logs_keep_causes_without_private_messages_or_rpc_input() {
        use dmsg_client::diagnostic::{Diagnostic, TARGET};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        const PRIVATE: &str = "private_diagnostic_canary";
        let dir = dmsg_client::testing::TempDir::new();
        let default_panic = std::panic::take_hook();
        crate::logs::open(&dir.0).unwrap();
        assert!(std::panic::catch_unwind(|| panic!("{PRIVATE}")).is_err());
        // Only the synthetic panic uses the redacting hook. Keep failures in
        // the remaining assertions visible to the test runner.
        std::panic::set_hook(default_panic);
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let cloud = dmsg_client::cloud::Cloud::new(
            &format!("http://{}", listener.local_addr().unwrap()),
            true,
        )
        .unwrap();
        let server = tokio::spawn(async move {
            for attempt in 0..7 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut buffer = [0; 8192];
                loop {
                    let count = socket.read(&mut buffer).await.unwrap();
                    assert!(count > 0, "request ended before its body");
                    request.extend_from_slice(&buffer[..count]);
                    let Some(end) = request.windows(4).position(|v| v == b"\r\n\r\n") else {
                        continue;
                    };
                    let headers = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                    let length = headers
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .map(|value| value.trim().parse::<usize>().unwrap())
                        .unwrap_or(0);
                    if request.len() >= end + 4 + length {
                        break;
                    }
                }
                if attempt >= 3 {
                    // Evidence publication retries the same safe operation;
                    // a business mutation is sent only once. Lose each reply.
                    let path = if attempt < 6 {
                        "POST /v1/security/evidence "
                    } else {
                        "POST /v1/accounts/test/mobile/purchase "
                    };
                    assert!(request.starts_with(path.as_bytes()));
                    continue;
                }
                let body = json!({"ok": false, "error": {"code": PRIVATE, "message": format!("Bearer {PRIVATE} /Users/{PRIVATE} {PRIVATE}@example.com")}}).to_string();
                socket.write_all(format!("HTTP/1.1 503 Unavailable\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            }
        });
        let error = cloud
            .public(&format!("/public/{PRIVATE}?token={PRIVATE}"))
            .await
            .unwrap_err();
        assert!(matches!(
            cloud
                .publish_security(&dmsg_client::cloud::Evidence {
                    schema: 1,
                    canister: PRIVATE.into(),
                    certificate: PRIVATE.into(),
                    entries: vec![],
                })
                .await,
            Err(Error::Unavailable(_))
        ));
        let seed = [7; 32];
        let signer = dmsg_client::cloud::Signer {
            issuer: "https://dmsg.test/u/040g2081040g2081040g",
            device_id: dmsg_types::Hash::new([7; 32]),
            security_epoch: 1,
            seed: &seed,
            expires_at: u64::MAX,
        };
        assert_eq!(
            cloud
                .post(
                    &signer,
                    "/v1/accounts/test/mobile/purchase",
                    "dmsg/mobile/purchase/v1",
                    &json!({"receipt": PRIVATE}),
                    &dmsg_types::Hash::new([3; 32]),
                    dmsg_client::now_ms(),
                )
                .await,
            Err(Error::ExecutionUnknown)
        );
        server.await.unwrap();
        let failed: Result<Value> = Err(error);
        log_call(
            PRIVATE,
            &json!({"token": PRIVATE}),
            false,
            &failed,
            Duration::from_millis(12),
        );
        log_call(
            "mcp/call",
            &json!({"tool": PRIVATE, "input": {"secret": PRIVATE}}),
            true,
            &failed,
            Duration::from_millis(13),
        );
        crate::logs::failure(
            "files/unmount",
            &[],
            &Error::Unavailable(format!("mount: /Users/{PRIVATE}")),
        );
        Diagnostic::io(
            "hints",
            &std::io::Error::new(std::io::ErrorKind::UnexpectedEof, PRIVATE),
        )
        .emit();
        // Neither a dependency debug message nor malformed data on our own
        // target may reach the run log.
        log::error!(target: "reqwest", "Authorization: Bearer {PRIVATE}");
        log::warn!(target: TARGET, "relay http 503 {PRIVATE}");
        let logged = crate::logs::tail(&dir.0, 10_000).unwrap().join("\n");
        assert!(
            !logged.contains(PRIVATE),
            "private data reached the run log"
        );
        assert!(logged.contains("failure source=relay reason=http http_status=503"));
        assert!(logged.contains("failure source=hints reason=connection_closed"));
        assert!(logged.contains("method=unknown"));
        assert!(logged.contains("source=mount reason=unavailable"));
    }

    #[test]
    fn routes_methods_and_reads_announce_nothing() {
        assert_eq!(route("vault/list"), Some(Module::Vault));
        assert_eq!(route("channel/list"), Some(Module::More));
        assert_eq!(route("channel/delete_legacy_draft"), Some(Module::More));
        assert_eq!(route("legacy/delete_channel"), Some(Module::Legacy));
        assert_eq!(route("profile/pending"), Some(Module::Daemon));
        for retired in [
            "legacy/shared_prepare",
            "legacy/shared_activate",
            "legacy/shared_claim",
            "legacy/shared_receive",
        ] {
            assert_eq!(route(retired), None);
        }
        assert_eq!(route("mcp/call"), Some(Module::Agent));
        assert_eq!(route("no/such"), None);
        let modules = [
            &METHODS[..],
            &crate::methods::METHODS,
            &crate::account_methods::METHODS,
            &crate::legacy_methods::METHODS,
            &crate::agents::METHODS,
            &crate::agents::AGENT_METHODS,
            &crate::mcp_events::METHODS,
            &crate::files_methods::METHODS,
            &crate::mount::METHODS,
            &crate::wallet_methods::METHODS,
            &crate::vault_methods::METHODS,
            &crate::contacts_methods::METHODS,
            &crate::email_methods::METHODS,
            &crate::secret_methods::METHODS,
            &crate::transfer::METHODS,
        ];
        let mut seen = std::collections::BTreeSet::new();
        for method in modules.into_iter().flatten() {
            assert!(seen.insert(method), "{method} is listed twice");
        }
        // Windows reload on these events: a read announcing one would loop.
        for read in [
            "profile/pending",
            "vault/list",
            "vault/show",
            "vault/reveal",
            "vault/history",
            "vault/conflicts",
            "vault/otp",
            "vault/health",
            "vault/import_preview",
            "files/list",
            "files/search",
            "files/tags",
            "files/preferences",
            "channel/list",
            "channel/pq_status",
            "qr/png",
            "secrets/ref",
            "secrets/policies/list",
            "secrets/uses/get",
            "secrets/uses/list",
            "email/guard_config",
            "email/category_config",
            "email/category_rules",
        ] {
            assert!(
                events_of(route(read).unwrap(), read, &Value::Null).is_empty(),
                "{read}"
            );
        }
        assert!(
            events_of(
                Module::Email,
                "email/category_rules",
                &json!({"action": "list"})
            )
            .is_empty()
        );
        for (method, params) in [
            ("email/category_config", json!({"enabled": false})),
            ("email/category_config", json!({"enabled_categories": []})),
            ("email/category_rules", json!({"action": "set"})),
            ("email/category_rules", json!({"action": "remove"})),
        ] {
            assert_eq!(
                events_of(Module::Email, method, &params),
                ["email/settings_changed", "email/changed"]
            );
        }
        assert_eq!(
            events_of(Module::Vault, "vault/create", &Value::Null),
            ["vault/changed"]
        );
        // A tool call announces only its audit entry, sent as it is made:
        // a polling agent has no window read the principal again.
        assert!(events_of(Module::Agent, "mcp/call", &Value::Null).is_empty());
        assert!(events_of(Module::Agents, "ap/call", &Value::Null).is_empty());
        assert!(events_of(Module::Agents, "ap/read", &Value::Null).is_empty());
        assert_eq!(
            events_of(Module::Agents, "agent/remove", &Value::Null),
            ["agent/changed"]
        );
        // The windows show whether fast unlock is on from the session status.
        assert_eq!(
            events_of(Module::Daemon, "session/fast_unlock", &Value::Null),
            ["session/changed"]
        );
    }

    #[tokio::test]
    async fn review_secret_owner_methods_are_inaccessible_with_an_agent_credential() {
        let dir = dmsg_client::testing::TempDir::new();
        let home = Home {
            dir: dir.0.join("home"),
        };
        let mut c = dmsg_client::testing::unlocked(&dir.0.join("workspace"), false, None);
        let actor = c.test_host_agent("boundary").unwrap();
        let credential = c.agent_credential(&actor.agent_id).unwrap();
        let daemon = Arc::new(Daemon::new(
            "owner-token".into(),
            0,
            home.settings().unwrap(),
            c,
            dmsg_agent::Runtime::new(&dmsg_agent::Options::default()).unwrap(),
            crate::mcp_events::McpEvents::new(&[]).unwrap(),
        ));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move { axum::serve(listener, app(daemon)).await });
        std::fs::create_dir_all(&home.dir).unwrap();
        home.publish(&Discovery {
            port,
            pid: 0,
            instance: "review".into(),
        })
        .unwrap();
        let agent = Remote::agent(&home, &credential).unwrap();
        for method in crate::secret_methods::METHODS
            .into_iter()
            .chain(["approval/respond", "grants/add"])
        {
            assert_eq!(
                agent
                    .call(method, json!({"human":true,"source":"gui","approve":true}))
                    .await
                    .unwrap_err()
                    .code,
                "FORBIDDEN",
                "{method}"
            );
        }
        let owner = Remote::agent(&home, "owner-token").unwrap();
        assert_eq!(
            owner
                .call("secrets/policies/list", json!({}))
                .await
                .unwrap()["policies"],
            json!([])
        );
        let origin = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/app/v1"))
            .header("authorization", "Bearer owner-token")
            .header("origin", "https://untrusted.example")
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"secrets/policies/list","params":{}}))
            .send()
            .await
            .unwrap();
        assert_eq!(origin.status(), StatusCode::UNAUTHORIZED);
        server.abort();
    }

    #[tokio::test]
    async fn only_signing_requests_wait_for_the_devices_own_changes() {
        let dir = dmsg_client::testing::TempDir::new();
        let home = Home {
            dir: dir.0.join("home"),
        };
        let client = dmsg_client::testing::unlocked(&dir.0.join("workspace"), false, None);
        let daemon = Daemon::new(
            "owner-token".into(),
            0,
            home.settings().unwrap(),
            client,
            dmsg_agent::Runtime::new(&dmsg_agent::Options::default()).unwrap(),
            crate::mcp_events::McpEvents::new(&[]).unwrap(),
        );
        let wait = Duration::from_secs(5);
        let alone = daemon.enrollment().alone().await.unwrap();
        let state = daemon.under_lock(async |client| Ok(client.session_state().state));
        assert_eq!(
            tokio::time::timeout(wait, state).await.unwrap().unwrap(),
            "unlocked"
        );
        let mut signing = Box::pin(daemon.under_lock_signing(async |_| Ok(())));
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut signing)
                .await
                .is_err()
        );
        drop(alone);
        tokio::time::timeout(wait, signing).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn takes_large_requests_and_refuses_other_credentials() {
        let dir = dmsg_client::testing::TempDir::new();
        let home = Home {
            dir: dir.0.join("home"),
        };
        let client = dmsg_client::testing::unlocked(&dir.0.join("workspace"), false, None);
        let daemon = Arc::new(Daemon::new(
            "owner-token".into(),
            0,
            home.settings().unwrap(),
            client,
            dmsg_agent::Runtime::new(&dmsg_agent::Options::default()).unwrap(),
            crate::mcp_events::McpEvents::new(&[]).unwrap(),
        ));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app(daemon)).await });
        std::fs::create_dir_all(&home.dir).unwrap();
        home.publish(&Discovery {
            port,
            pid: 0,
            instance: "test".into(),
        })
        .unwrap();
        // An agent's 8 MiB file write is about 11 MiB as base64 in JSON.
        let owner = Remote::agent(&home, "owner-token").unwrap();
        let padding = "a".repeat(11 * 1024 * 1024);
        assert_eq!(
            owner
                .call("app/activity", json!({"padding": padding}))
                .await
                .unwrap(),
            Value::Null
        );
        // A larger one is refused as such, not as a missing credential.
        let padding = "a".repeat(MAX_REQUEST);
        let refused = owner
            .call("app/activity", json!({"padding": padding}))
            .await
            .unwrap_err();
        assert_ne!(refused.code, "AUTH_REQUIRED", "{refused:?}");
        let stranger = Remote::agent(&home, "not-the-owner").unwrap();
        assert_eq!(
            stranger
                .call("app/activity", Value::Null)
                .await
                .unwrap_err()
                .code,
            "AUTH_REQUIRED"
        );
    }

    #[tokio::test]
    async fn audit_invalid_login_callbacks_preserve_the_pending_session() {
        use dmsg_client::codec::{canonical, decode, unb64};
        use dmsg_types::login::{LoginCallback, LoginError, LoginErrorCode, LoginRequest};
        let dir = dmsg_client::testing::TempDir::new();
        let home = Home {
            dir: dir.0.join("home"),
        };
        let client = dmsg_client::testing::unlocked(&dir.0.join("workspace"), false, None);
        let session = LoginSession::new(
            &[candid::Principal::anonymous()],
            "https://dmsg.net",
            1234,
            DEFAULT_TTL_MS,
            now_ms(),
        )
        .unwrap();
        let url = session.url(&dmsg_client::config::Config::production().unwrap());
        let request: LoginRequest =
            decode(&unb64(url.split_once('#').unwrap().1).unwrap(), 65536).unwrap();
        let daemon = Arc::new(Daemon::new(
            "owner".into(),
            1234,
            home.settings().unwrap(),
            client,
            dmsg_agent::Runtime::new(&dmsg_agent::Options::default()).unwrap(),
            crate::mcp_events::McpEvents::new(&[]).unwrap(),
        ));
        daemon.login.lock().unwrap().session = Some(session.into());
        let mut headers = HeaderMap::new();
        headers.insert(header::ORIGIN, "http://127.0.0.1:1234".parse().unwrap());
        headers.insert(header::CONTENT_TYPE, "application/cbor".parse().unwrap());
        let cancelled = |state| {
            Bytes::from(canonical(&LoginCallback::Error(LoginError {
                v: 1,
                state,
                error: LoginErrorCode::UserCancelled,
            })))
        };
        for (request_headers, body, status) in [
            (HeaderMap::new(), Bytes::new(), StatusCode::FORBIDDEN),
            (
                headers.clone(),
                Bytes::from_static(b"bad cbor"),
                StatusCode::BAD_REQUEST,
            ),
            (
                headers.clone(),
                cancelled(dmsg_types::Hash::new([0; 32])),
                StatusCode::BAD_REQUEST,
            ),
        ] {
            assert_eq!(
                check_callback(daemon.clone(), request_headers, body)
                    .await
                    .status(),
                status
            );
            let login = daemon.login.lock().unwrap();
            assert!(login.session.is_some());
            assert!(!login.checking);
            assert!(login.outcome.is_none());
        }
        let (first, second) = tokio::join!(
            check_callback(daemon.clone(), headers.clone(), cancelled(request.state)),
            check_callback(daemon.clone(), headers, cancelled(request.state)),
        );
        assert_eq!(
            [first.status(), second.status()],
            [StatusCode::BAD_REQUEST, StatusCode::NOT_FOUND]
        );
        let login = daemon.login.lock().unwrap();
        assert!(login.session.is_none());
        assert!(!login.checking);
        assert_eq!(
            login.outcome,
            Some(Err(Error::Unavailable("login: user_cancelled".into())))
        );
    }

    #[tokio::test]
    #[expect(
        clippy::await_holding_invalid_type,
        reason = "the test holds the client as a login check does"
    )]
    async fn login_result_answers_while_the_callback_checks() {
        let dir = dmsg_client::testing::TempDir::new();
        let home = Home {
            dir: dir.0.join("home"),
        };
        let client = dmsg_client::testing::unlocked(&dir.0.join("workspace"), false, None);
        let daemon = Daemon::new(
            "owner-token".into(),
            0,
            home.settings().unwrap(),
            client,
            dmsg_agent::Runtime::new(&dmsg_agent::Options::default()).unwrap(),
            crate::mcp_events::McpEvents::new(&[]).unwrap(),
        );
        // The callback holds the client while it checks a login.
        daemon.login.lock().expect("login state").checking = true;
        let held = daemon.client.lock().await;
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            daemon.call_daemon("session/login_result", &Value::Null),
        )
        .await
        .expect("an answer while the check holds the client")
        .unwrap();
        assert_eq!(
            (&result["pending"], &result["checking"], &result["status"]),
            (&json!(true), &json!(true), &Value::Null)
        );
        drop(held);
        daemon.login.lock().expect("login state").checking = false;
        let result = daemon
            .call_daemon("session/login_result", &Value::Null)
            .await
            .unwrap();
        assert_eq!(
            (
                &result["pending"],
                &result["done"],
                &result["status"]["state"]
            ),
            (&json!(false), &json!(false), &json!("unlocked"))
        );
        {
            let mut login = daemon.login.lock().expect("login state");
            login.revision = 7;
            login.outcome = Some(Err(Error::SessionLimitExceeded));
            login.credential_id = Some(dmsg_client::codec::b64(b"passkey-B"));
        }
        let full = daemon
            .call_daemon("session/login_result", &Value::Null)
            .await
            .unwrap();
        assert_eq!(full["error"]["code"], "SESSION_LIMIT_EXCEEDED");
        assert_eq!(full["credential_id"], dmsg_client::codec::b64(b"passkey-B"));
        assert_eq!(full["status"]["state"], "unlocked");
        assert!(
            matches!(
                daemon
                    .start_login(&json!({"provider":"passkey", "action":"reset_sessions"}))
                    .await,
                Err(Error::InvalidInput(_))
            ),
            "A missing recovery target must not fall back to the current account"
        );
        daemon.login.lock().expect("login state").checking = true;
        assert_eq!(
            daemon.call_daemon("session/logout", &Value::Null).await,
            Err(Error::Pending)
        );
        {
            let mut login = daemon.login.lock().expect("login state");
            login.checking = false;
            login.session = Some(
                LoginSession::new(
                    &[candid::Principal::anonymous()],
                    "https://dmsg.net",
                    1234,
                    DEFAULT_TTL_MS,
                    now_ms(),
                )
                .unwrap()
                .into(),
            );
        }
        assert_eq!(
            daemon
                .call_daemon("session/logout", &Value::Null)
                .await
                .unwrap()["state"],
            "logged_out"
        );
        assert!(daemon.login.lock().expect("login state").session.is_none());
        assert!(
            daemon
                .login
                .lock()
                .expect("login state")
                .credential_id
                .is_none()
        );
        assert_eq!(daemon.login.lock().expect("login state").revision, 8);
        assert_eq!(
            events_of(Module::Daemon, "session/logout", &Value::Null),
            ["session/changed", "approval/changed", "login/changed"]
        );
    }

    /// A daemon whose relay and user homes take connections and never
    /// answer, with their listeners; its client holds fresh relay state, so
    /// its relay requests sign at once.
    pub(super) async fn stalled(
        dir: &dmsg_client::testing::TempDir,
    ) -> (
        Arc<Daemon>,
        tokio::net::TcpListener,
        tokio::net::TcpListener,
    ) {
        let home = Home {
            dir: dir.0.join("home"),
        };
        let relay = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let ic = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let mut client = dmsg_client::testing::unlocked(&dir.0.join("workspace"), false, None);
        let origin = |l: &tokio::net::TcpListener| format!("http://{}", l.local_addr().unwrap());
        dmsg_client::testing::relay_to(&mut client, &origin(&relay));
        dmsg_client::testing::ic_to(&mut client, &origin(&ic));
        dmsg_client::testing::warm(&mut client);
        let daemon = Arc::new(Daemon::new(
            "owner-token".into(),
            0,
            home.settings().unwrap(),
            client,
            dmsg_agent::Runtime::new(&dmsg_agent::Options::default()).unwrap(),
            crate::mcp_events::McpEvents::new(&[]).unwrap(),
        ));
        (daemon, relay, ic)
    }

    #[tokio::test]
    async fn partial_cloud_delete_invalidates_usage_and_reloads_the_inventory() {
        use dmsg_client::cache::Kind;
        use std::sync::atomic::AtomicUsize;

        let dir = dmsg_client::testing::TempDir::new();
        let (daemon, relay, _ic) = stalled(&dir).await;
        let attempts = Arc::new(AtomicUsize::new(0));
        let api = Router::new().fallback(post({
            let attempts = attempts.clone();
            move || {
                let first = attempts.fetch_add(1, Ordering::SeqCst) == 0;
                async move {
                    if first {
                        Json(json!({"ok":true,"data":{"accepted":true}}))
                    } else {
                        Json(json!({"ok":false,"error":{"code":"FORBIDDEN"}}))
                    }
                }
            }
        }));
        let server = tokio::spawn(axum::serve(relay, api).into_future());
        daemon
            .client
            .lock()
            .await
            .cache_save(Kind::Usage, "", &json!({"backups":2}), now_ms())
            .unwrap();
        let mut events = daemon.events.subscribe();
        let reply = daemon
            .dispatch(
                request(
                    "files/cloud_delete",
                    json!({"upload_ids":["aa".repeat(32), "bb".repeat(32)]}),
                ),
                &Session::Owner,
                true,
            )
            .await;
        server.abort();
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        assert!(reply["error"].is_object(), "{reply}");
        let usage = daemon
            .snapshot("files/cloud_usage", &json!({"mode":"local"}))
            .await
            .unwrap();
        assert_eq!(usage["stale"], true);
        assert!(
            std::iter::from_fn(|| events.try_recv().ok()).any(|e| e["type"] == "files/changed")
        );
    }

    /// The library answers while `work` waits on `server`, which took its
    /// connection and never answers.
    async fn answers_beside<T>(
        daemon: &Daemon,
        server: &tokio::net::TcpListener,
        work: tokio::task::JoinHandle<T>,
    ) {
        let (_stalled, _) = server.accept().await.unwrap();
        tokio::time::timeout(
            Duration::from_secs(5),
            daemon.call_files("files/tree", &Value::Null),
        )
        .await
        .expect("an answer while the network is waited on")
        .unwrap();
        work.abort();
    }

    #[tokio::test]
    async fn the_library_answers_while_the_network_is_waited_on() {
        let account = dmsg_client::testing::account().id.to_string();
        let dir = dmsg_client::testing::TempDir::new();
        let (daemon, relay, ic) = stalled(&dir).await;
        // A public avatar download.
        let params = json!({"avatar_url": format!("http://{}/public/accounts/{account}/avatar/{}", relay.local_addr().unwrap(), "ab".repeat(32))});
        let work = tokio::spawn({
            let daemon = daemon.clone();
            async move { daemon.call_daemon("profile/avatar_image", &params).await }
        });
        answers_beside(&daemon, &relay, work).await;
        // A certified directory read, the document the shell shows on unlock.
        let work = tokio::spawn({
            let daemon = daemon.clone();
            async move { daemon.call_daemon("profile/show", &Value::Null).await }
        });
        answers_beside(&daemon, &ic, work).await;
        // The background pass reading the dmsg-connect mailbox.
        let work = tokio::spawn({
            let daemon = daemon.clone();
            async move { daemon.connect_pass().await }
        });
        answers_beside(&daemon, &relay, work).await;
        // The user home's certified security, for the account's page.
        let work = tokio::spawn({
            let daemon = daemon.clone();
            async move { daemon.call_daemon("account/show", &Value::Null).await }
        });
        answers_beside(&daemon, &ic, work).await;
    }

    #[tokio::test]
    async fn local_reads_edits_and_lock_finish_while_sync_waits_on_the_relay() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = dmsg_client::testing::TempDir::new();
        let (daemon, relay, _ic) = stalled(&dir).await;
        let work = tokio::spawn({
            let daemon = daemon.clone();
            async move { daemon.call_daemon("sync/run", &Value::Null).await }
        });
        let (mut socket, _) = tokio::time::timeout(Duration::from_secs(2), relay.accept())
            .await
            .unwrap()
            .unwrap();
        let mut request = [0; 8192];
        assert!(socket.read(&mut request).await.unwrap() > 0);
        let started = std::time::Instant::now();
        tokio::time::timeout(Duration::from_secs(2), async {
            assert_eq!(daemon.status().await.unwrap()["syncing"], true);
            daemon.call_files("files/tree", &Value::Null).await.unwrap();
            daemon.call_vault("vault/list", &Value::Null).await.unwrap();
            daemon
                .client
                .lock()
                .await
                .vault_create(
                    "note",
                    &dmsg_client::vault::Changes {
                        title: Some("written during sync".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            assert_eq!(
                daemon
                    .call_vault("vault/list", &Value::Null)
                    .await
                    .unwrap()
                    .as_array()
                    .unwrap()
                    .len(),
                1
            );
            assert_eq!(
                daemon
                    .call_daemon("session/lock", &Value::Null)
                    .await
                    .unwrap()["state"],
                "locked"
            );
        })
        .await
        .expect("local work and lock must not wait for the export response");
        eprintln!(
            "local reads, edit and lock during stalled sync: {:?}",
            started.elapsed()
        );
        // The late export response cannot be applied or start another request.
        let body = json!({"through": 0, "account": dmsg_client::testing::account().id.to_string(), "scope": "cloud_snapshot", "counts": []}).to_string();
        socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), work)
                .await
                .unwrap()
                .unwrap(),
            Err(Error::Locked)
        );
        let status = daemon.status().await.unwrap();
        assert_eq!(status["syncing"], false);
        assert!(status["last_sync"].is_null());
        assert_eq!(status["pending_sync"], 1);
    }

    #[tokio::test]
    async fn simultaneous_sync_requests_share_the_verified_pass() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        tokio::time::timeout(Duration::from_secs(10), async {
            let dir = dmsg_client::testing::TempDir::new();
            let (daemon, relay, _ic) = stalled(&dir).await;
            let first = tokio::spawn({ let daemon = daemon.clone(); async move { daemon.sync_pass(SyncTrigger::Manual, None).await } });
            let (mut socket, _) = relay.accept().await.unwrap();
            let mut request = [0;8192];
            assert!(socket.read(&mut request).await.unwrap() > 0);
            let second = tokio::spawn({ let daemon = daemon.clone(); async move { daemon.sync_pass(SyncTrigger::Manual, None).await } });
            tokio::task::yield_now().await;
            let data = json!({"account":dmsg_client::testing::account().id.to_string(),"scope":"cloud_snapshot","through":0,"counts":[],"content_sync":1,"export_id":"aa".repeat(32),"expires_at":now_ms()+60000});
            let body = json!({"ok":true,"data":data}).to_string();
            socket.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
            for data in [
                json!({"entries":[],"next_cursor":0,"inventory_end":true}),
                json!({"applied_contact_updated_at":0}),
                json!({"closed":true}),
            ] {
                let (mut socket, _) = relay.accept().await.unwrap();
                assert!(socket.read(&mut request).await.unwrap() > 0);
                let body = json!({"ok":true,"data":data}).to_string();
                socket.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
            }
            assert_eq!(first.await.unwrap().unwrap(), second.await.unwrap().unwrap());
            assert!(tokio::time::timeout(Duration::from_millis(100),relay.accept()).await.is_err());
        }).await.expect("coalesced sync must finish without another snapshot");
    }

    #[tokio::test]
    async fn failed_sync_retries_without_periodic_sync_but_stops_when_locked_or_recovered() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        tokio::time::timeout(Duration::from_secs(10), async {
            for code in ["UNAVAILABLE", "EXECUTION_UNKNOWN", "INTEGRITY_FAILED"] {
                let dir = dmsg_client::testing::TempDir::new();
                let (daemon, relay, _ic) = stalled(&dir).await;
                assert_eq!(daemon.settings.sync_interval_ms, dmsg_types::MINUTE);
                let work = tokio::spawn({
                    let daemon = daemon.clone();
                    async move { daemon.sync_pass(SyncTrigger::Manual, None).await }
                });
                let (mut socket, _) = relay.accept().await.unwrap();
                let mut request = [0; 8192];
                assert!(socket.read(&mut request).await.unwrap() > 0);
                let body = json!({"ok": false, "error": {"code": code}}).to_string();
                socket.write_all(format!("HTTP/1.1 503 Unavailable\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
                assert!(work.await.unwrap().is_err());
                {
                    let mut client = daemon.client.lock().await;
                    let last = client.last_sync().unwrap().unwrap();
                    assert_eq!(last.error.as_deref(), Some(code));
                    assert_eq!(last.stage, Some(dmsg_client::sync::SyncStage::ExportStart));
                    let due = last.retry_at.unwrap();
                    assert!(!sync_retry_due(&client, due - 1));
                    assert!(sync_retry_due(&client, due));
                    if code != "UNAVAILABLE" {
                        client.lock();
                        assert!(!sync_retry_due(&client, due));
                        continue;
                    }
                }
                // A successful pass removes the trigger, including when checked later.
                let work = tokio::spawn({
                    let daemon = daemon.clone();
                    async move { daemon.sync_pass(SyncTrigger::Manual, None).await }
                });
                for data in [
                    json!({"found":false}),
                    json!({"account": dmsg_client::testing::account().id.to_string(), "scope": "cloud_snapshot", "through": 0, "counts": [], "content_sync": 1, "export_id":"aa".repeat(32), "expires_at":now_ms()+60_000}),
                    json!({"entries": [], "next_cursor": 0, "inventory_end": true}),
                    json!({"applied_contact_updated_at":0}),
                    json!({"closed":true}),
                ] {
                    let (mut socket, _) = relay.accept().await.unwrap();
                    let mut request = [0; 8192];
                    assert!(socket.read(&mut request).await.unwrap() > 0);
                    let body = json!({"ok": true, "data": data}).to_string();
                    socket.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
                }
                work.await.unwrap().unwrap();
                let client = daemon.client.lock().await;
                let last = client.last_sync().unwrap().unwrap();
                assert_eq!(last.error, None);
                assert!(!sync_retry_due(&client, last.at + 600_000));
            }
        })
        .await
        .expect("sync failure and recovery must finish");
    }

    #[tokio::test]
    async fn an_already_open_account_does_not_unlock_again() {
        let dir = dmsg_client::testing::TempDir::new();
        let (daemon, _relay, _ic) = stalled(&dir).await;
        // No keystore or login is configured: redoing the unlock would fail.
        for params in [
            json!({"fast": true}),
            json!({"fast": true, "account": dmsg_client::testing::account().id.to_string()}),
        ] {
            assert_eq!(
                daemon.call_daemon("session/unlock", &params).await.unwrap()["state"],
                "unlocked"
            );
        }
        assert!(!daemon.sync_requested.load(Ordering::Relaxed));
    }

    #[tokio::test]
    async fn failed_unlock_preparation_notifies_after_dropping_the_previous_workspace() {
        let dir = dmsg_client::testing::TempDir::new();
        let (daemon, _relay, _ic) = stalled(&dir).await;
        let account: dmsg_types::AccountId = "140g2081040g2081040g".parse().unwrap();
        let target = dir.0.join("workspace/accounts").join(account.to_string());
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("workspace.sqlite"), b"corrupt workspace").unwrap();
        let mut events = daemon.events.subscribe();
        assert!(
            daemon
                .call_daemon(
                    "session/unlock",
                    &json!({"fast": true, "account": account.to_string()})
                )
                .await
                .is_err()
        );
        let event = events
            .try_recv()
            .expect("failed preparation must clear owner views");
        assert_eq!(event["type"], "session/changed");
        assert_ne!(event["data"]["state"], "unlocked");
        assert!(daemon.call_vault("vault/list", &Value::Null).await.is_err());
    }

    /// Its own daemon, so the user home's first connection is the profile's.
    #[tokio::test]
    async fn the_library_answers_while_another_profile_resolves() {
        let account = dmsg_client::testing::account().id.to_string();
        let dir = dmsg_client::testing::TempDir::new();
        let (daemon, _relay, ic) = stalled(&dir).await;
        // Another account's profile: its user home certifies its devices.
        let params = json!({"account": account});
        let work = tokio::spawn({
            let daemon = daemon.clone();
            async move { daemon.call_daemon("profile/resolve", &params).await }
        });
        answers_beside(&daemon, &ic, work).await;
    }

    #[tokio::test]
    async fn channel_readers_keep_running_while_scheduler_waits_for_client() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = dmsg_client::testing::TempDir::new();
        let (daemon, relay, _ic) = stalled(&dir).await;
        let mut ledgers = std::collections::BTreeMap::new();
        {
            let mut client = daemon.client().lock().await;
            for n in 1..=5 {
                let id = format!("{n:064x}");
                ledgers.insert(
                    id.clone(),
                    dmsg_client::testing::joined_channel(&mut client, &id),
                );
            }
        }
        let background = tokio::spawn(crate::channels::run(daemon.clone()));
        let mut sockets = vec![];
        for _ in 0..4 {
            let (mut socket, _) = tokio::time::timeout(Duration::from_secs(5), relay.accept())
                .await
                .expect("four channels should start without waiting for each other's response")
                .unwrap();
            let mut bytes = vec![];
            loop {
                let mut buffer = [0; 4096];
                let n = socket.read(&mut buffer).await.unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&buffer[..n]);
                if bytes.windows(4).any(|b| b == b"\r\n\r\n") {
                    break;
                }
            }
            let request = String::from_utf8(bytes).unwrap();
            let path = request.split_whitespace().nth(1).unwrap();
            let id = path.strip_prefix("/v1/channels/").unwrap();
            sockets.push((socket, ledgers[id].clone()));
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(50), relay.accept())
                .await
                .is_err(),
            "the fifth channel waits for a slot"
        );
        let (mut socket, ledger) = sockets.pop().unwrap();
        // Deliberately hold the client until a reader has queued to settle
        // its reply, then make the scheduler queue for the same client.
        daemon.under_lock(async |_| {
            let body = json!({"ok": true, "data": ledger}).to_string();
            socket.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            daemon.hint_channel("*");
            tokio::time::sleep(Duration::from_millis(50)).await;
            Ok(())
        }).await.unwrap();
        tokio::time::timeout(
            Duration::from_secs(2),
            daemon.call_files("files/tree", &Value::Null),
        )
        .await
        .expect("reader and scheduler must not deadlock on the queued mutex permit")
        .unwrap();
        background.abort();
        let _ = background.await;
    }

    #[tokio::test]
    async fn channel_invites_and_rotations_do_not_block_local_reads() {
        for method in ["channel/invite", "channel/rotate", "channel/rekey"] {
            let dir = dmsg_client::testing::TempDir::new();
            let (daemon, relay, _ic) = stalled(&dir).await;
            let params = json!({"id": "c".repeat(64), "account": dmsg_client::testing::account().id.to_string()});
            let work = tokio::spawn({
                let daemon = daemon.clone();
                async move { daemon.call_more(method, &params).await }
            });
            tokio::time::timeout(
                Duration::from_secs(10),
                answers_beside(&daemon, &relay, work),
            )
            .await
            .expect("channel network waits must leave the client available");
        }
    }

    #[tokio::test]
    async fn the_library_answers_while_channel_images_names_and_receipts_load() {
        let account = dmsg_client::testing::account().id.to_string();
        let dir = dmsg_client::testing::TempDir::new();
        let (daemon, relay, ic) = stalled(&dir).await;
        let channel = "c".repeat(64);
        dmsg_client::testing::shared_image(&*daemon.client().lock().await, &channel, 7);
        // An image shown in place: the relay holds its upload.
        let params = json!({"id": channel, "seq": 7});
        let work = tokio::spawn({
            let daemon = daemon.clone();
            async move { daemon.call_more("channel/preview", &params).await }
        });
        answers_beside(&daemon, &relay, work).await;
        // Names return local data immediately; only the background worker waits.
        let params = json!({"accounts": [account]});
        let work = tokio::spawn(crate::display::run(daemon.clone()));
        assert_eq!(
            daemon.call_more("channel/names", &params).await.unwrap(),
            json!({})
        );
        answers_beside(&daemon, &ic, work).await;
        // How far the members took and read the messages: a signed relay read.
        let params = json!({"id": channel});
        let work = tokio::spawn({
            let daemon = daemon.clone();
            async move { daemon.call_more("channel/receipts", &params).await }
        });
        answers_beside(&daemon, &relay, work).await;
    }

    /// Each call has its own daemon, so the server's first connection is
    /// the call's.
    #[tokio::test]
    async fn the_library_answers_while_wallets_plans_events_and_letters_load() {
        let cases = [
            // The relay: the cloud's room, the event endpoints, the letters.
            ("files/cloud_usage", Value::Null, false),
            ("files/cloud_breakdown", Value::Null, false),
            ("mcp-events/list", Value::Null, false),
            ("inbox/list", Value::Null, false),
            ("inbox/policy", Value::Null, false),
            ("agent/credentials", Value::Null, false),
            ("inbox/configure", json!({"mode":"free"}), false),
            (
                "inbox/mark",
                json!({"order":"ab".repeat(32),"read":true}),
                false,
            ),
            (
                "inbox/order",
                json!({"recipient":dmsg_client::testing::account().id.to_string(),"order":"ab".repeat(32)}),
                false,
            ),
            (
                "inbox/send",
                json!({"recipient":dmsg_client::testing::account().id.to_string(),"text":"hello"}),
                true,
            ),
            // The IC: a multisig wallet, the plan.
            ("wallet/show", json!({"wallet": "aaaaa-aa"}), true),
            ("wallet/freeze", json!({"wallet":"aaaaa-aa"}), true),
            (
                "wallet/execute",
                json!({"wallet":"aaaaa-aa","proposal":1,"source":"gui"}),
                true,
            ),
            (
                "wallet/settle",
                json!({"wallet":"aaaaa-aa","proposal":1}),
                true,
            ),
            ("plan/status", json!({"refresh": false}), true),
        ];
        for (method, params, on_ic) in cases {
            let dir = dmsg_client::testing::TempDir::new();
            let (daemon, relay, ic) = stalled(&dir).await;
            let work = tokio::spawn({
                let daemon = daemon.clone();
                async move {
                    let module = route(method).expect("a method");
                    daemon.call(module, method, &params).await
                }
            });
            answers_beside(&daemon, if on_ic { &ic } else { &relay }, work).await;
        }
    }

    #[tokio::test]
    async fn browser_pairing_waits_leave_local_reads_and_lock_available() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for method in [
            "connect/invite",
            "connect/candidates",
            "connect/grant",
            "connect/revoke",
        ] {
            let dir = dmsg_client::testing::TempDir::new();
            let (daemon, relay, _ic) = stalled(&dir).await;
            let invite = if matches!(method, "connect/candidates" | "connect/grant") {
                let creating = tokio::spawn({
                    let daemon = daemon.clone();
                    async move { daemon.call_daemon("connect/invite", &Value::Null).await }
                });
                let (mut socket, _) = tokio::time::timeout(Duration::from_secs(3), relay.accept())
                    .await
                    .unwrap()
                    .unwrap();
                let mut bytes = [0; 8192];
                assert!(socket.read(&mut bytes).await.unwrap() > 0);
                socket
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 21\r\nConnection: close\r\n\r\n{\"ok\":true,\"data\":{}}",
                    )
                    .await
                    .unwrap();
                drop(socket);
                creating.await.unwrap().unwrap()["invite_id"]
                    .as_str()
                    .unwrap()
                    .to_string()
            } else {
                "ab".repeat(32)
            };
            let work = tokio::spawn({
                let daemon = daemon.clone();
                async move {
                    daemon
                        .call_daemon(
                            method,
                            &json!({"invite":invite,"pairing":"cd".repeat(32),"human":true}),
                        )
                        .await
                }
            });
            let (mut socket, _) = tokio::time::timeout(Duration::from_secs(3), relay.accept())
                .await
                .expect(method)
                .unwrap();
            let mut bytes = [0; 8192];
            assert!(socket.read(&mut bytes).await.unwrap() > 0);
            tokio::time::timeout(Duration::from_secs(1), async {
                daemon.call_vault("vault/list", &Value::Null).await.unwrap();
                daemon.client().lock().await.lock();
            })
            .await
            .expect(method);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 21\r\nConnection: close\r\n\r\n{\"ok\":true,\"data\":{}}")
                .await
                .unwrap();
            drop(socket);
            let result = work.await.unwrap();
            if method == "connect/revoke" {
                assert!(result.is_ok());
            } else {
                assert_eq!(result, Err(Error::Locked), "{method}");
            }
        }
    }

    #[tokio::test]
    async fn agent_queries_and_approval_preparation_leave_reads_and_lock_available() {
        let account = dmsg_client::testing::account().id.to_string();
        let subject = dmsg_client::agent::agent_id(&[7; 32]);
        for (method, params, on_ic) in [
            ("agent/quota", Value::Null, false),
            ("agent/create", json!({"label":"research"}), false),
            ("agent/principal", Value::Null, true),
            (
                "agent/register",
                json!({"source":"gui", "unrestricted":true}),
                true,
            ),
            ("agent/enable", json!({"source":"gui"}), true),
            (
                "agent/rename",
                json!({"source":"gui", "generation":1, "name":"Agent"}),
                true,
            ),
            ("agent/refresh", Value::Null, false),
            (
                "agent/grant",
                json!({"source":"gui", "subject":subject, "scopes":["app.read"], "audiences":["https://example.com"]}),
                true,
            ),
            (
                "agent/revoke",
                json!({"source":"gui", "id":format!("{account}.test")}),
                false,
            ),
        ] {
            let dir = dmsg_client::testing::TempDir::new();
            let (daemon, relay, ic) = stalled(&dir).await;
            let work = tokio::spawn({
                let daemon = daemon.clone();
                async move { daemon.call_agents(method, &params).await }
            });
            let server = if on_ic { &ic } else { &relay };
            let (_socket, _) = tokio::time::timeout(Duration::from_secs(3), server.accept())
                .await
                .expect(method)
                .unwrap();
            tokio::time::timeout(Duration::from_secs(1), async {
                daemon.call_agents("agent/ids", &Value::Null).await.unwrap();
                daemon.call_vault("vault/list", &Value::Null).await.unwrap();
                daemon.client().lock().await.lock();
            })
            .await
            .expect(method);
            work.abort();
        }
    }

    #[tokio::test]
    async fn plan_quotes_and_name_preparation_leave_local_reads_and_lock_available() {
        use base64::Engine;
        let account = dmsg_client::testing::account().id.to_string();
        for (method, params) in [
            (
                "plan/quote",
                json!({"sku":"plus","method":"cash","selection":"aaaaa-aa"}),
            ),
            (
                "handle/register",
                json!({"name":"test_name","source":"gui"}),
            ),
            (
                "handle/transfer",
                json!({"name":"test_name","target":account}),
            ),
            ("handle/price", json!({"name":"test_name"})),
        ] {
            let dir = dmsg_client::testing::TempDir::new();
            let (daemon, _relay, ic) = stalled(&dir).await;
            // A deterministic test-only Ed25519 payer; connecting it uses the
            // fixture's root key and does not ask the blocked IC endpoint.
            let mut der = vec![
                0x30, 0x2e, 0x02, 0x01, 0, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22,
                0x04, 0x20,
            ];
            der.extend([7; 32]);
            let pem = dir.0.join("payer.pem");
            std::fs::write(
                &pem,
                format!(
                    "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
                    base64::engine::general_purpose::STANDARD.encode(der)
                ),
            )
            .unwrap();
            daemon
                .under_lock(async |c| c.payer_use(Some(&pem)).await)
                .await
                .unwrap();
            let work = tokio::spawn({
                let daemon = daemon.clone();
                async move { daemon.call(route(method).unwrap(), method, &params).await }
            });
            let (_socket, _) = tokio::time::timeout(Duration::from_secs(5), ic.accept())
                .await
                .expect(method)
                .unwrap();
            let parallel = match method {
                "handle/price" => 3,
                "handle/register" => 4,
                _ => 1,
            };
            let mut connections = Vec::new();
            for _ in 1..parallel {
                connections.push(
                    tokio::time::timeout(Duration::from_secs(2), ic.accept())
                        .await
                        .expect("independent name queries must start together")
                        .unwrap()
                        .0,
                );
            }
            tokio::time::timeout(Duration::from_secs(2), async {
                daemon.call_vault("vault/list", &Value::Null).await.unwrap();
                daemon.client().lock().await.lock();
            })
            .await
            .expect("local reads and locking must not wait for a quote or a name");
            work.abort();
        }
    }

    #[tokio::test]
    async fn a_large_statement_hash_leaves_the_executor_and_lock_available() {
        let dir = dmsg_client::testing::TempDir::new();
        let (daemon, _relay, _ic) = stalled(&dir).await;
        let path = dir.0.join("large.bin");
        std::fs::write(&path, vec![7; 32 * 1024 * 1024]).unwrap();
        let work = tokio::spawn({
            let daemon = daemon.clone();
            async move {
                daemon
                    .call_daemon(
                        "attest/request",
                        &json!({"source":"gui", "file":path, "statement":{"profile":"digest"}}),
                    )
                    .await
            }
        });
        tokio::task::yield_now().await;
        assert!(
            !work.is_finished(),
            "hashing must not monopolize the async executor"
        );
        tokio::time::timeout(Duration::from_secs(1), async {
            daemon.call_vault("vault/list", &Value::Null).await.unwrap();
            daemon.client().lock().await.lock();
        })
        .await
        .expect("the user must be able to read and lock while hashing");
        assert_eq!(work.await.unwrap(), Err(Error::Locked));
        assert_eq!(daemon.client().lock().await.approvals_waiting().unwrap(), 0);
    }

    /// A queued wallet action belongs to the account that submitted it,
    /// even when the selected workspace changes before its resource turn.
    #[tokio::test]
    async fn queued_wallet_work_does_not_follow_an_account_switch() {
        let dir = dmsg_client::testing::TempDir::new();
        let (daemon, _relay, _ic) = stalled(&dir).await;
        let turn = daemon.turn("wallet:aaaaa-aa").await;
        // Deliberately hold the client until the test operation queues its
        // first step; this synchronization wait uses the explicit exception.
        let work = daemon
            .under_lock(async |_client| {
                let (started, ready) = tokio::sync::oneshot::channel();
                let work = tokio::spawn({
                    let daemon = daemon.clone();
                    async move {
                        started.send(()).unwrap();
                        daemon
                            .call_wallet("wallet/freeze", &json!({"wallet":"aaaaa-aa"}))
                            .await
                    }
                });
                ready.await.unwrap();
                Ok(work)
            })
            .await
            .unwrap();
        // The first client acquisition is already queued. Tokio's FIFO mutex
        // lets it pin the account, then gives this task the following turn.
        {
            let mut client = daemon.client().lock().await;
            *client = Client::open(
                dmsg_client::testing::config(false),
                &dir.path("other-account"),
                None,
            )
            .unwrap();
        }
        drop(turn);
        let result = tokio::time::timeout(Duration::from_secs(5), work)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            result.err(),
            Some(Error::Unavailable("the account changed".into()))
        );
    }

    #[tokio::test]
    async fn queued_channel_controls_do_not_follow_an_account_switch() {
        for method in ["channel/invite", "channel/rotate", "channel/rekey"] {
            let dir = dmsg_client::testing::TempDir::new();
            let (daemon, _relay, _ic) = stalled(&dir).await;
            let channel = "c".repeat(64);
            let turn = daemon.turn(&format!("channel-control:{channel}")).await;
            let params = json!({
                "id": channel,
                "account": dmsg_client::testing::account().id.to_string(),
            });
            let mut work = Box::pin(daemon.call_more(method, &params));
            assert!(futures_util::poll!(&mut work).is_pending());
            {
                let mut client = daemon.client().lock().await;
                *client = Client::open(
                    dmsg_client::testing::config(false),
                    &dir.path("other-account"),
                    None,
                )
                .unwrap();
            }
            drop(turn);
            assert_eq!(
                work.await,
                Err(Error::Unavailable("the account changed".into())),
                "{method} must stay bound to the submitting account",
            );
        }
    }

    /// Each call has its own daemon, as above.
    #[tokio::test]
    async fn the_library_answers_while_approvals_are_asked() {
        use dmsg_types::Hash;
        use dmsg_types::app_action::{ActionArgs, ActionCommand, AppAction};
        let action = AppAction {
            version: 1,
            environment: dmsg_types::Environment::Local,
            app_id: "token-list".into(),
            app_config_version: 1,
            origin: "https://app.example".into(),
            receiver: candid::Principal::from_slice(&[9; 10]),
            actor: vec![8; 12].into(),
            signing_account: dmsg_client::testing::account().id,
            operation_id: Hash::new([1; 32]),
            intent_hash: Hash::new([2; 32]),
            schema_hash: Hash::new([3; 32]),
            issued_at_ms: 1,
            expires_at_ms: u64::MAX,
            command: ActionCommand {
                name: "Publish".into(),
                args: ActionArgs(vec![]),
            },
            files: vec![],
        };
        let action = dmsg_client::codec::b64(&dmsg_client::codec::canonical(&action));
        let cases = [
            // An application action: its registration, before it waits.
            ("attest/action", json!({"action": action})),
            // The account's certified devices, before asking to revoke one.
            ("device/revoke", json!({"device": "11".repeat(32)})),
        ];
        for (method, params) in cases {
            let dir = dmsg_client::testing::TempDir::new();
            let (daemon, _relay, ic) = stalled(&dir).await;
            let work = tokio::spawn({
                let daemon = daemon.clone();
                async move {
                    let module = route(method).expect("a method");
                    daemon.call(module, method, &params).await
                }
            });
            answers_beside(&daemon, &ic, work).await;
        }
    }

    #[tokio::test]
    async fn file_import_leaves_local_reads_and_lock_available() {
        let dir = dmsg_client::testing::TempDir::new();
        let (daemon, _relay, _ic) = stalled(&dir).await;
        let path = dir.0.join("import.bin");
        std::fs::File::create(&path)
            .unwrap()
            .set_len(2 * dmsg_client::files::CHUNK as u64)
            .unwrap();
        let blobs = Blobs::new(daemon.client().lock().await.files_blobs_dir().unwrap());
        let params = json!({"path": path});
        let mut work = Box::pin(daemon.call_files("files/import", &params));
        let mut read = Box::pin(daemon.call_files("files/tree", &Value::Null));
        // Queue the import, then the reader, behind the held client. Tokio's
        // FIFO mutex makes each reader stop the import at its next client step.
        // No file size or progress deadline stands in for synchronization.
        daemon
            .under_lock(async |_client| {
                assert!(futures_util::poll!(&mut work).is_pending());
                assert!(futures_util::poll!(&mut read).is_pending());
                Ok(())
            })
            .await
            .unwrap();
        // `work` runs `import_start` and parks at chunk 0's `import_check` behind `read`.
        assert!(
            futures_util::poll!(&mut work).is_pending(),
            "local reads must finish before the import does"
        );
        let std::task::Poll::Ready(result) = futures_util::poll!(&mut read) else {
            panic!("local reads must run between import steps");
        };
        result.unwrap();
        // The blocking pool seals and writes the chunk without the client, so
        // local reads answer beside it until the first chunk is stored.
        while blobs.entries().unwrap().is_empty() {
            assert!(futures_util::poll!(&mut work).is_pending());
            daemon.call_files("files/tree", &Value::Null).await.unwrap();
            tokio::task::yield_now().await;
        }
        // Put locking ahead of the client step that names the second chunk.
        let mut lock = Box::pin(daemon.call_daemon("session/lock", &Value::Null));
        daemon
            .under_lock(async |_client| {
                assert!(futures_util::poll!(&mut lock).is_pending());
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(blobs.entries().unwrap().len(), 1);
        let (locked, imported) = tokio::join!(lock, work);
        assert_eq!(locked.unwrap()["state"], "locked");
        assert_eq!(imported, Err(Error::Locked));
        assert_eq!(blobs.entries().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn synchronous_download_failures_publish_a_terminal_progress_event() {
        let dir = dmsg_client::testing::TempDir::new();
        let (daemon, _relay, _ic) = stalled(&dir).await;
        let mut events = daemon.subscribe_events();
        let upload = "ab".repeat(32);
        for (method, kind) in [
            ("files/cloud_fetch", "fetch"),
            ("files/cloud_verify", "verify"),
        ] {
            assert_eq!(
                daemon
                    .call_files(method, &json!({"upload_id":upload}))
                    .await,
                Err(Error::NotFound)
            );
            let event = events
                .try_recv()
                .expect("failed transfer must end its card");
            assert_eq!(event["type"], "files/progress");
            assert_eq!(event["data"]["job"], kind);
            assert_eq!(event["data"]["stage"], "failed");
            assert_eq!(event["data"]["error"], "NOT_FOUND");
            assert_eq!(event["data"]["path"], upload);
        }
    }

    #[tokio::test]
    async fn the_library_answers_while_a_backup_starts() {
        let dir = dmsg_client::testing::TempDir::new();
        let (daemon, relay, _ic) = stalled(&dir).await;
        let path = dir.0.join("note.txt");
        std::fs::write(&path, b"a note").unwrap();
        let imported = daemon
            .call_files("files/import", &json!({"path": path}))
            .await
            .unwrap();
        // The backup reads the cloud's room, then uploads.
        let params = json!({"ids": [imported[0]["file"]["id"]]});
        let work = tokio::spawn({
            let daemon = daemon.clone();
            async move { daemon.call_files("files/backup", &params).await }
        });
        answers_beside(&daemon, &relay, work).await;
    }

    #[tokio::test]
    async fn restart_only_stops_the_displayed_locked_session() {
        let dir = dmsg_client::testing::TempDir::new();
        let (daemon, _relay, _ic) = stalled(&dir).await;
        let old = daemon.status().await.unwrap()["session"].clone();
        let stop = |session| json!({"if_idle": true, "locked_session": session});
        assert_eq!(
            daemon.call_daemon("daemon/stop", &stop(old.clone())).await,
            Err(Error::Locked)
        );
        daemon
            .call_daemon("session/lock", &Value::Null)
            .await
            .unwrap();
        assert_eq!(
            daemon.call_daemon("daemon/stop", &stop(old)).await,
            Err(Error::Locked)
        );
        assert!(!daemon.stopping());
        let current = daemon.status().await.unwrap()["session"].clone();
        let params = stop(current);
        let unlocking = daemon.turn("session/unlock").await;
        let reply = daemon.call_daemon("daemon/stop", &params).await.unwrap();
        assert_eq!(reply["stopped"], false);
        assert_eq!(reply["in_flight"]["unlock"], true);
        assert!(!daemon.stopping());
        drop(unlocking);
        let reply = daemon.call_daemon("daemon/stop", &params).await.unwrap();
        assert_eq!(reply["stopped"], true);
        assert!(daemon.call_daemon("daemon/stop", &params).await.is_err());
        assert!(daemon.stopping());
    }

    #[tokio::test]
    async fn an_unlock_moves_the_idle_lock() {
        let dir = dmsg_client::testing::TempDir::new();
        let home = Home {
            dir: dir.0.join("home"),
        };
        let storage = Arc::new(dmsg_client::testing::MemoryStorage::default());
        let mut client =
            dmsg_client::testing::unlocked(&dir.0.join("workspace"), false, Some(storage));
        client.enable_fast_unlock().unwrap();
        client.lock();
        let daemon = Daemon::new(
            "owner-token".into(),
            0,
            home.settings().unwrap(),
            client,
            dmsg_agent::Runtime::new(&dmsg_agent::Options::default()).unwrap(),
            crate::mcp_events::McpEvents::new(&[]).unwrap(),
        );
        let mut events = daemon.events.subscribe();
        daemon.activity.store(0, Ordering::Relaxed);
        let reply = daemon
            .dispatch(
                request("session/unlock", json!({"pairing_poll": true})),
                &Session::Owner,
                false,
            )
            .await;
        assert_eq!(reply["result"]["state"], "locked");
        assert_eq!(daemon.activity.load(Ordering::Relaxed), 0);
        assert!(matches!(
            events.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        // The desktop reports only input in its windows, and a window that
        // asks for Touch ID as it comes to the front has none.
        let status = daemon
            .call_daemon("session/unlock", &json!({"fast": true}))
            .await
            .unwrap();
        assert_eq!(status["state"], "unlocked");
        assert!(daemon.sync_requested.load(Ordering::Relaxed));
        assert!(status["last_sync"].is_null());
        assert!(
            daemon.activity.load(Ordering::Relaxed) + daemon.idle_lock_ms.load(Ordering::Relaxed)
                > now_ms()
        );
    }

    fn request(method: &str, params: Value) -> RpcRequest {
        RpcRequest {
            jsonrpc: "2.0".into(),
            id: 1.into(),
            method: method.into(),
            params,
        }
    }

    #[tokio::test]
    async fn standalone_maintenance_detects_edits_without_contacting_services() {
        let _fixture = crate::PASSWORD_FIXTURE.acquire().await.unwrap();
        let dir = dmsg_client::testing::TempDir::new();
        let (daemon, relay, ic) = stalled(&dir).await;
        let created = daemon
            .call_daemon(
                "session/local_create",
                &json!({"password":"local maintenance fixture"}),
            )
            .await
            .unwrap();
        let generation = daemon.client.lock().await.session_generation();
        let ready = daemon
            .call_daemon("session/unlock", &Value::Null)
            .await
            .unwrap();
        assert_eq!(ready["account"], created["account"]);
        assert_eq!(daemon.client.lock().await.session_generation(), generation);
        for method in ["files/preferences", "files/preferences_reload"] {
            let reply = daemon
                .dispatch(request(method, Value::Null), &Session::Owner, true)
                .await;
            assert!(reply["result"]["files_mount"].is_boolean(), "{reply}");
        }
        let input = dir.path("sample.txt");
        std::fs::write(&input, b"original").unwrap();
        let copy = {
            let mut client = daemon.client.lock().await;
            let file = client
                .files_import(&input, "root", true, &mut |_, _| {})
                .unwrap();
            client.files_open(&file.file.id, None).unwrap()
        };
        std::fs::write(&copy.path, b"edited").unwrap();
        let mut events = daemon.events.subscribe();
        let worker = tokio::spawn(background(daemon.clone()));
        daemon.wake();
        let change = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let event = events.recv().await.unwrap();
                if event["type"] == "files/open_changed" {
                    return event;
                }
            }
        })
        .await;
        worker.abort();
        assert_eq!(change.unwrap()["data"]["nonce"], copy.nonce);
        assert!(
            tokio::time::timeout(Duration::from_millis(30), relay.accept())
                .await
                .is_err()
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(30), ic.accept())
                .await
                .is_err()
        );
        assert_eq!(
            events_of(Module::Daemon, "local_import/commit", &Value::Null),
            ["vault/changed", "files/changed"]
        );
    }

    #[test]
    fn activity_of_requests() {
        assert!(is_activity(&request("vault/list", Value::Null), false));
        assert!(!is_activity(&request("daemon/status", Value::Null), false));
        assert!(is_activity(&request("session/unlock", json!({})), false));
        assert!(!is_activity(
            &request("session/unlock", json!({"pairing_poll": true})),
            false
        ));
        // A client that reports its person's activity: only the reports count.
        assert!(!is_activity(&request("vault/list", Value::Null), true));
        assert!(is_activity(&request("app/activity", Value::Null), true));
        assert!(is_activity(&request("app/activity", Value::Null), false));
    }
}
