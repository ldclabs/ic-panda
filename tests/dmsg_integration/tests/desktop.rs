//! Desktop acceptance (work packages W1–W4a): two `dmsg` daemons with
//! their own homes share one account against the real canisters (PocketIC)
//! and the private relay (workerd); web requests come from the headless
//! bridge page (`src/dmsg_connect/scripts/headless.ts`).
//!
//! The test plays the dmsg.net login page: it reads the daemon's request from
//! the URL fragment, signs a delegation to the session key with a generated
//! Ed25519 login, and posts it through the daemon's callback exactly as the
//! callback page does. No daemon code path is test-only.
//!
//! Approvals are answered through the daemon's `approval/respond` with
//! `human: true`, as the desktop approval window does.
//!
//! Needs the dMsg Wasm (`make build-dmsg`), the `dmsg` binary
//! (`cargo build -p dmsg_cli`, or `DMSG_BIN`), `POCKET_IC_BIN`,
//! `DMSG_CLOUD_DIR` pointing at the private relay checkout, and Node with
//! `pnpm install` done for `src/dmsg_connect`.
#[path = "desktop/android_setup.rs"]
mod android_setup;
#[path = "desktop/connector.rs"]
mod connector;
#[path = "desktop/pairing.rs"]
mod pairing;
#[path = "desktop/payment_preflight.rs"]
mod payment_preflight;
#[path = "desktop/principal_names.rs"]
mod principal_names;
mod support;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use candid::Principal;
use dmsg_protocol::{canonical, login::decode_request};
use dmsg_types::login::{LoginCallback, LoginResult};
use ic_agent::Identity;
use ic_agent::identity::{BasicIdentity, Delegation};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Children stopped when the test ends, however it ends: SIGTERM first, so
/// the relay launcher stops its workerd and daemons lock, then SIGKILL.
struct Children(Vec<Child>);

impl Drop for Children {
    fn drop(&mut self) {
        for child in &self.0 {
            let _ = Command::new("kill")
                .args(["-TERM", &child.id().to_string()])
                .status();
        }
        let started = Instant::now();
        for child in &mut self.0 {
            while started.elapsed() < Duration::from_secs(10) {
                if let Ok(Some(_)) = child.try_wait() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn wait_for(path: &Path, children: &mut Children) -> Value {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(120) {
        if let Ok(bytes) = std::fs::read(path)
            && let Ok(value) = serde_json::from_slice(&bytes)
        {
            return value;
        }
        for child in &mut children.0 {
            if let Ok(Some(status)) = child.try_wait() {
                panic!("a helper exited early: {status}");
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("timeout waiting for {}", path.display());
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

struct Desktop {
    bin: PathBuf,
    home: PathBuf,
}

impl Desktop {
    /// Start this home's daemon and wait until it listens.
    fn spawn(&self, children: &mut Children) -> usize {
        children.0.push(self.launch());
        wait_for(&self.home.join("daemon.json"), children);
        children.0.len() - 1
    }

    fn launch(&self) -> Child {
        let _ = std::fs::remove_file(self.home.join("daemon.json"));
        // `DMSG_TEST_LOGS=1` shows the daemons' diagnostics.
        let logs = std::env::var_os("DMSG_TEST_LOGS").is_some();
        Command::new(&self.bin)
            .arg("--home")
            .arg(&self.home)
            .arg("daemon")
            .stderr(if logs {
                Stdio::inherit()
            } else {
                Stdio::null()
            })
            .spawn()
            .unwrap()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(&self.bin);
        command
            .arg("--home")
            .arg(&self.home)
            .arg("--json")
            .args(args);
        command
    }

    /// Run a command that must succeed; its last stdout line is JSON.
    fn run(&self, args: &[&str]) -> Value {
        self.run_with(args, None)
    }

    fn run_with(&self, args: &[&str], stdin: Option<&str>) -> Value {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.unwrap_or_default().as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(
            output.status.success(),
            "dmsg {args:?} failed: {stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_str(stdout.lines().last().unwrap()).unwrap()
    }

    /// Run a command that must fail; returns its error code.
    fn fail(&self, args: &[&str]) -> String {
        let output = self.command(args).output().unwrap();
        assert!(!output.status.success(), "dmsg {args:?} succeeded");
        let stdout = String::from_utf8(output.stdout).unwrap();
        let line = stdout.lines().last().unwrap_or_else(|| {
            panic!(
                "dmsg {args:?} failed without JSON: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
        let value: Value = serde_json::from_str(line).unwrap();
        value["error"]["code"].as_str().unwrap().to_string()
    }

    fn token(&self) -> String {
        if let Ok(token) = std::fs::read_to_string(self.home.join("owner.token")) {
            return token.trim().into();
        }
        // In the system credential store: read it as the desktop app does.
        let output = Command::new(&self.bin)
            .arg("--home")
            .arg(&self.home)
            .arg("app-token")
            .output()
            .unwrap();
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["token"]
            .as_str()
            .unwrap()
            .into()
    }

    fn port(&self) -> u16 {
        let discovery: Value =
            serde_json::from_slice(&std::fs::read(self.home.join("daemon.json")).unwrap()).unwrap();
        discovery["port"].as_u64().unwrap() as u16
    }

    /// The app WebSocket with the owner credential; a read waits at most a
    /// minute.
    fn app_socket(&self) -> AppSocket {
        use tungstenite::client::IntoClientRequest;
        let mut request = format!("ws://127.0.0.1:{}/ws/app/v1", self.port())
            .into_client_request()
            .unwrap();
        request.headers_mut().insert(
            "authorization",
            format!("Bearer {}", self.token()).parse().unwrap(),
        );
        let socket = tungstenite::connect(request).unwrap().0;
        if let tungstenite::stream::MaybeTlsStream::Plain(stream) = socket.get_ref() {
            stream
                .set_read_timeout(Some(Duration::from_secs(60)))
                .unwrap();
        }
        socket
    }

    /// Wait until the daemon's hint channel is connected.
    fn hints_connected(&self) {
        eventually(60, || {
            (self.run(&["status"])["hints"]["connected"] == true).then_some(())
        });
    }

    /// One JSON-RPC call to the daemon, as the desktop app makes it; the
    /// error is its code.
    fn rpc(
        &self,
        http: &reqwest::blocking::Client,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        let reply: Value = http
            .post(format!("http://127.0.0.1:{}/app/v1", self.port()))
            // A call may move a whole file (a share link re-encrypts and
            // uploads it, about 30 s for 64 MiB in a debug build); the
            // desktop app waits for it, not the client's default 30 s.
            .timeout(Duration::from_secs(300))
            .bearer_auth(self.token())
            .header("content-type", "application/json")
            .body(
                json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string(),
            )
            .send()
            .and_then(|r| r.json())
            // The daemon was stopped or killed mid-request.
            .map_err(|_| "TRANSPORT".to_string())?;
        if std::env::var_os("DMSG_TEST_LOGS").is_some() && reply.get("error").is_some() {
            eprintln!("test RPC {method}: {}", reply["error"]);
        }
        match reply.get("error") {
            Some(error) => Err(error["data"]["code"]
                .as_str()
                .unwrap_or("UNKNOWN")
                .to_string()),
            None => Ok(reply["result"].clone()),
        }
    }

    /// Decide a request as the desktop approval window does.
    fn decide(
        &self,
        http: &reqwest::blocking::Client,
        request: &Value,
        approve: bool,
    ) -> Result<Value, String> {
        self.rpc(
            http,
            "approval/respond",
            json!({"id": request["id"], "digest": request["digest"], "approve": approve, "human": true}),
        )
    }

    /// Approve another device's pairing `request` from this administrator
    /// device as the security view does: a high-risk approval request the
    /// approval window decides. Returns the decided request.
    fn approve_pairing(&self, http: &reqwest::blocking::Client, request: &Value) -> Value {
        let pairing = self.run(&[
            "device",
            "approve",
            request["token"].as_str().unwrap(),
            "--device",
            request["device_id"].as_str().unwrap(),
        ]);
        assert_eq!(
            (pairing["type"].as_str(), pairing["risk"].as_str()),
            (Some("device_pair"), Some("high")),
            "{pairing}"
        );
        self.decide(http, &pairing, true).unwrap()
    }

    /// The single request of `kind` waiting here, after a mailbox pass.
    fn waiting(&self, http: &reqwest::blocking::Client, kind: &str) -> Vec<Value> {
        match self.rpc(http, "connect/sync", Value::Null) {
            Err(error) => eprintln!("connect/sync on {}: {error}", self.home.display()),
            Ok(report)
                if report["refused"] != 0
                    || report["ignored"] != 0
                    || report["deferred"] != json!([]) =>
            {
                eprintln!("connect/sync on {}: {report}", self.home.display())
            }
            Ok(_) => {}
        }
        self.rpc(http, "approval/list", json!({}))
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["type"] == kind && r["state"] == "awaiting_user")
            .cloned()
            .collect()
    }

    /// Start `dmsg login` and return it with the request it printed.
    fn start_login(&self) -> (Child, BufReader<std::process::ChildStdout>, String) {
        self.start_login_with(&[])
    }

    fn start_login_with(
        &self,
        extra: &[&str],
    ) -> (Child, BufReader<std::process::ChildStdout>, String) {
        let mut child = self
            .command(&[&["login", "--no-browser"], extra].concat())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let url = serde_json::from_str::<Value>(&line).unwrap()["url"]
            .as_str()
            .unwrap_or_else(|| panic!("dmsg login: {line}"))
            .to_string();
        (child, reader, url)
    }

    /// Log in as the Ed25519 login `seed`, playing the login page; the
    /// error is the callback's answer.
    fn login(&self, http: &reqwest::blocking::Client, seed: u8) -> Result<Value, String> {
        self.login_with(http, seed, &[])
    }

    /// Log in as `seed` to bind it to the unlocked account; returns the
    /// approval request the binding waits on.
    fn bind_login(&self, http: &reqwest::blocking::Client, seed: u8) -> Value {
        self.login_with(http, seed, &["--bind"]).unwrap()
    }

    fn login_with(
        &self,
        http: &reqwest::blocking::Client,
        seed: u8,
        extra: &[&str],
    ) -> Result<Value, String> {
        let (mut child, mut reader, url) = self.start_login_with(extra);
        let (page, fragment) = url.split_once('#').unwrap();
        assert_eq!(page, "https://dmsg.net/_/login");
        let request = decode_request(&URL_SAFE_NO_PAD.decode(fragment).unwrap()).unwrap();
        let callback = http.get(&request.next_url).send().unwrap();
        assert_eq!(callback.status(), 200);
        assert!(callback.text().unwrap().contains("fetch('/auth/callback'"));

        let body = login_callback(&request, seed);
        let port = self.port();
        let posted = http
            .post(&request.next_url)
            .header("origin", format!("http://127.0.0.1:{port}"))
            .header("content-type", "application/cbor")
            .body(body)
            .send()
            .unwrap();
        let accepted = posted.status() == 200;
        let answer = posted.text().unwrap_or_default();
        // The listener is gone after one POST, whatever its fate.
        assert_eq!(http.get(&request.next_url).send().unwrap().status(), 404);
        let mut rest = String::new();
        reader.read_to_string(&mut rest).unwrap();
        assert_eq!(child.wait().unwrap().success(), accepted, "{rest}");
        if !accepted {
            return Err(answer);
        }
        Ok(serde_json::from_str(rest.lines().last().unwrap()).unwrap())
    }
}

fn login_callback(request: &dmsg_types::login::LoginRequest, seed: u8) -> Vec<u8> {
    // Internet Identity signs no targets; the daemon scopes the chain.
    let login = BasicIdentity::from_raw_key(&[seed; 32]);
    let delegation = Delegation {
        pubkey: request.session_pubkey.to_vec(),
        expiration: (now_ms() + 10 * 60_000) * 1_000_000,
        targets: None,
        permissions: None,
    };
    let signature = login
        .sign_delegation(&delegation)
        .unwrap()
        .signature
        .unwrap();
    let chain = json!({
        "delegations": [{
            "delegation": {
                "expiration": format!("{:x}", delegation.expiration),
                "pubkey": hex::encode(&delegation.pubkey),
            },
            "signature": hex::encode(signature),
        }],
        "publicKey": hex::encode(login.public_key().unwrap()),
    });
    canonical(&LoginCallback::Result(LoginResult {
        v: 1,
        state: request.state,
        delegation: chain.to_string().into_bytes().into(),
    }))
}

/// The Principal of the Ed25519 login `seed`.
fn login_principal(seed: u8) -> String {
    BasicIdentity::from_raw_key(&[seed; 32])
        .sender()
        .unwrap()
        .to_text()
}

/// The titles in a device's vault.
fn titles(device: &Desktop) -> Vec<String> {
    device
        .run(&["vault", "list"])
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["item"]["title"].as_str().unwrap().to_string())
        .collect()
}

/// The value of a vault entry's field `id`; null when it has none.
fn field(entry: &Value, id: &str) -> Value {
    entry["item"]["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|f| f["id"] == id)
        .map_or(Value::Null, |f| f["value"].clone())
}

/// Poll `check` every half second until it returns a value.
type AppSocket = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>;

/// Read the app socket until the daemon announces a `kind` event whose
/// data's `name` is `value`.
fn await_event(socket: &mut AppSocket, kind: &str, name: &str, value: &str) -> Value {
    loop {
        let tungstenite::Message::Text(text) = socket.read().expect("an event within a minute")
        else {
            continue;
        };
        let note: Value = serde_json::from_str(&text).unwrap();
        let event = &note["params"];
        if note["method"] == "event" && event["type"] == kind && event["data"][name] == value {
            return event.clone();
        }
    }
}

fn eventually<T>(seconds: u64, mut check: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(
            started.elapsed() < Duration::from_secs(seconds),
            "timed out after {seconds} s"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// A Node driver of `src/dmsg_connect/scripts`, as one browser: JSON lines
/// over its stdio. `headless.ts` runs the bridge in Node; `browser.ts` runs
/// the bridge pages and an application page in a real browser.
struct Headless {
    child: Child,
    input: std::process::ChildStdin,
    output: BufReader<std::process::ChildStdout>,
    next: u64,
}

impl Headless {
    fn start(env: &Env, relay: &str) -> Self {
        let mut bridge = Self::spawn("headless.ts");
        let d = &env.deployment;
        bridge
            .call(json!({"cmd": "init", "config": {
                "environment": "Local",
                "relay": relay,
                "ic_host": d.gateway.trim_end_matches('/'),
                "root_key_hex": d.root_key_hex,
                "handle": d.handle.to_text(),
                "commerce": d.commerce.to_text(),
            }}))
            .unwrap();
        bridge
    }

    /// A real browser (`chromium`, `firefox` or `webkit`) with a fresh profile.
    fn browser(name: &str, bridge: &str) -> Self {
        let mut driver = Self::spawn("browser.ts");
        // Playwright's own Chromium build, when the installed one is older.
        let executable = match name {
            "chromium" => std::env::var("DMSG_TEST_CHROME").unwrap_or_default(),
            _ => String::new(),
        };
        let started = driver
            .call(json!({"cmd": "init", "browser": name, "bridge": bridge, "executable": executable}))
            .unwrap_or_else(|e| panic!("{name}: {e} (install it with `pnpm --dir src/dmsg_connect exec playwright install {name}`)"));
        eprintln!("{name} {}", started["version"]);
        driver
    }

    fn spawn(script: &str) -> Self {
        let script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../src/dmsg_connect/scripts")
            .join(script);
        let mut child = Command::new("node")
            .arg(&script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            input,
            output,
            next: 0,
        }
    }

    fn call(&mut self, mut command: Value) -> Result<Value, String> {
        self.next += 1;
        command["id"] = self.next.into();
        writeln!(self.input, "{command}").unwrap();
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("bridge: {line}"));
        assert_eq!(reply["id"], self.next);
        match reply["ok"].as_bool() {
            Some(true) => Ok(reply["value"].clone()),
            _ => Err(reply["error"].as_str().unwrap_or("UNKNOWN").to_string()),
        }
    }
}

impl Drop for Headless {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A loopback HTTP/1.1 forwarder in front of the relay or the IC gateway
/// that can lose a reply: it forwards a matching request and then closes
/// the connection without answering, as a network failure after the
/// server committed would. WebSocket upgrades are tunneled as they are.
struct Proxy {
    origin: String,
    state: std::sync::Arc<ProxyState>,
    /// `(method, path fragment)` of requests whose next reply is lost.
    rules: std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>,
    /// One-shot definitive nonce refusals, before forwarding a delegation write.
    nonces: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    /// Lose one IC CommitRoot reply, after forwarding the signed mutation.
    root_commit: std::sync::Arc<std::sync::atomic::AtomicBool>,
    uploads: std::sync::Arc<std::sync::Mutex<UploadFaults>>,
}

struct ProxyState {
    rules: std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>,
    nonces: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    root_commit: std::sync::Arc<std::sync::atomic::AtomicBool>,
    uploads: std::sync::Arc<std::sync::Mutex<UploadFaults>>,
    /// Persistent `(method, path suffix)` rules returning a relay `NOT_FOUND` envelope.
    not_found: std::sync::Mutex<Vec<(String, String)>>,
    counts: std::sync::Mutex<RequestCounts>,
}

#[derive(Default, Clone, Debug)]
struct RequestCounts {
    ic_queries: std::collections::BTreeMap<String, usize>,
    ic_calls: std::collections::BTreeMap<String, usize>,
    ic_read_states: usize,
    relay: std::collections::BTreeMap<(String, String), usize>,
}

impl RequestCounts {
    fn ic_query_total(&self) -> usize {
        self.ic_queries.values().sum()
    }

    fn ic_call_total(&self) -> usize {
        self.ic_calls.values().sum()
    }

    fn relay_total(&self) -> usize {
        self.relay.values().sum()
    }
}

#[derive(Default)]
struct UploadFaults {
    recording: bool,
    expired: usize,
    plans: Vec<dmsg_client::upload::UploadPlan>,
}

impl Proxy {
    fn start(upstream: &str) -> Self {
        let upstream = upstream
            .trim_end_matches('/')
            .trim_start_matches("http://")
            .to_string();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let rules = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let nonces = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let root_commit = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let uploads = std::sync::Arc::new(std::sync::Mutex::new(UploadFaults::default()));
        let state = std::sync::Arc::new(ProxyState {
            rules: rules.clone(),
            nonces: nonces.clone(),
            root_commit: root_commit.clone(),
            uploads: uploads.clone(),
            not_found: std::sync::Mutex::new(Vec::new()),
            counts: std::sync::Mutex::new(RequestCounts::default()),
        });
        let shared = state.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (upstream, state) = (upstream.clone(), shared.clone());
                std::thread::spawn(move || {
                    let _ = Self::serve(stream, &upstream, &state);
                });
            }
        });
        Self {
            origin,
            state,
            rules,
            nonces,
            root_commit,
            uploads,
        }
    }

    /// Match an HTTP method/path fragment, or IC_QUERY and its Candid method.
    fn lose_next(&self, method: &str, path: &str) {
        self.rules
            .lock()
            .unwrap()
            .push((method.into(), path.into()));
    }

    /// Rules not used yet.
    fn pending(&self) -> usize {
        self.rules.lock().unwrap().len()
    }

    fn nonce_conflict_next(&self, max: u64) {
        self.state.nonces.lock().unwrap().push(max.to_string());
    }

    fn lose_root_commit(&self) {
        self.root_commit
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn reject_not_found(&self, method: &str, suffix: &str) {
        self.state
            .not_found
            .lock()
            .unwrap()
            .push((method.into(), suffix.into()));
    }

    fn clear_not_found(&self) {
        self.state.not_found.lock().unwrap().clear();
    }

    fn clear_counts(&self) {
        *self.state.counts.lock().unwrap() = RequestCounts::default();
    }

    fn counts(&self) -> RequestCounts {
        self.state.counts.lock().unwrap().clone()
    }

    fn ic_envelope_method(bytes: &[u8]) -> Option<(String, Vec<u8>)> {
        let bytes = bytes.strip_prefix(&[0xd9, 0xd9, 0xf7]).unwrap_or(bytes);
        let envelope = cbor2::from_slice::<cbor2::Value>(bytes).ok()?;
        let content = envelope
            .as_map()?
            .iter()
            .find_map(|(k, v)| (k.as_text() == Some("content")).then_some(v))?;
        let fields = content.as_map()?;
        let field = |name| {
            fields
                .iter()
                .find_map(|(k, v)| (k.as_text() == Some(name)).then_some(v))
        };
        let name = field("method_name")?.as_text()?.to_string();
        let arg = field("arg")?.as_bytes()?.to_vec();
        Some((name, arg))
    }

    fn normalize_relay_path(path: &str) -> String {
        let base = path.split('?').next().unwrap_or(path);
        let parts: Vec<&str> = base.split('/').collect();
        let mut out = Vec::with_capacity(parts.len());
        let mut i = 0;
        while i < parts.len() {
            let part = parts[i];
            out.push(part);
            if matches!(part, "accounts" | "channels") && i + 1 < parts.len() {
                out.push(if part == "accounts" {
                    ":account"
                } else {
                    ":channel"
                });
                i += 2;
                continue;
            }
            if matches!(part, "uploads" | "objects")
                && i + 1 < parts.len()
                && parts[i + 1].len() == 64
                && parts[i + 1].bytes().all(|b| b.is_ascii_hexdigit())
            {
                out.push(":upload");
                i += 2;
                continue;
            }
            if part == "chunks" && i + 1 < parts.len() {
                out.push(":part");
                i += 2;
                continue;
            }
            i += 1;
        }
        out.join("/")
    }

    fn record_request(state: &ProxyState, method: &str, path: &str, body: &[u8]) {
        let mut counts = state.counts.lock().unwrap();
        if path.ends_with("/query") {
            let key =
                Self::ic_envelope_method(body).map_or_else(|| "unknown".into(), |(name, _)| name);
            *counts.ic_queries.entry(key).or_default() += 1;
        } else if path.ends_with("/call") {
            let key = match Self::ic_envelope_method(body) {
                Some((name, arg)) if name == "mutate_account" => {
                    match candid::decode_args::<(dmsg_types::user::AccountMutation,)>(&arg) {
                        Ok((m,)) => match m.command {
                            dmsg_types::user::AccountCommand::ReserveRoot { .. } => {
                                "mutate_account:ReserveRoot".into()
                            }
                            dmsg_types::user::AccountCommand::CommitRoot { .. } => {
                                "mutate_account:CommitRoot".into()
                            }
                            _ => name,
                        },
                        Err(_) => name,
                    }
                }
                Some((name, _)) => name,
                None => "unknown".into(),
            };
            *counts.ic_calls.entry(key).or_default() += 1;
        } else if path.ends_with("/read_state") {
            counts.ic_read_states += 1;
        } else if path.starts_with("/v1/") || path.starts_with("/public/") {
            let route = Self::normalize_relay_path(path);
            *counts.relay.entry((method.into(), route)).or_default() += 1;
        }
    }

    fn ic_method(bytes: &[u8], name: &str, check: impl FnOnce(&[u8]) -> bool) -> bool {
        // An IC ingress envelope may carry CBOR's self-described tag.
        let bytes = bytes.strip_prefix(&[0xd9, 0xd9, 0xf7]).unwrap_or(bytes);
        let Ok(envelope) = cbor2::from_slice::<cbor2::Value>(bytes) else {
            return false;
        };
        let Some(content) = envelope.as_map().and_then(|entries| {
            entries
                .iter()
                .find(|(k, _)| k.as_text() == Some("content"))
                .map(|(_, v)| v)
        }) else {
            return false;
        };
        let Some(fields) = content.as_map() else {
            return false;
        };
        let field = |name| {
            fields
                .iter()
                .find(|(k, _)| k.as_text() == Some(name))
                .map(|(_, v)| v)
        };
        if field("method_name").and_then(|v| v.as_text()) != Some(name) {
            return false;
        }
        let Some(arg) = field("arg").and_then(|v| v.as_bytes()) else {
            return false;
        };
        check(arg)
    }

    fn is_root_commit(bytes: &[u8]) -> bool {
        Self::ic_method(bytes, "mutate_account", |arg| {
            candid::decode_args::<(dmsg_types::user::AccountMutation,)>(arg).is_ok_and(
                |(mutation,)| {
                    matches!(
                        mutation.command,
                        dmsg_types::user::AccountCommand::CommitRoot { .. }
                    )
                },
            )
        })
    }

    /// One request head and body, or `None` at the end of the stream.
    fn read_message(
        reader: &mut BufReader<impl Read>,
    ) -> std::io::Result<Option<(String, Vec<u8>)>> {
        let mut head = String::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 {
                return Ok(None);
            }
            head.push_str(&line);
            if line == "\r\n" {
                break;
            }
        }
        let header = |name: &str| {
            head.lines()
                .find(|l| l.to_ascii_lowercase().starts_with(&format!("{name}:")))
                .map(|l| l.split_once(':').unwrap().1.trim().to_ascii_lowercase())
        };
        let mut body = Vec::new();
        if header("transfer-encoding").is_some_and(|v| v.contains("chunked")) {
            loop {
                let mut size = String::new();
                reader.read_line(&mut size)?;
                body.extend_from_slice(size.as_bytes());
                let n =
                    usize::from_str_radix(size.trim().split(';').next().unwrap(), 16).unwrap_or(0);
                let mut chunk = vec![0; n + 2];
                reader.read_exact(&mut chunk)?;
                body.extend_from_slice(&chunk);
                if n == 0 {
                    break;
                }
            }
        } else if let Some(length) = header("content-length") {
            body.resize(length.parse().unwrap_or(0), 0);
            reader.read_exact(&mut body)?;
        }
        Ok(Some((head, body)))
    }

    /// `Connection: close` in place of any connection header.
    fn closing(head: &str) -> String {
        let mut lines: Vec<&str> = head
            .trim_end()
            .lines()
            .filter(|l| !l.to_ascii_lowercase().starts_with("connection:"))
            .collect();
        lines.push("Connection: close");
        format!("{}\r\n\r\n", lines.join("\r\n"))
    }

    fn serve(
        client: std::net::TcpStream,
        upstream: &str,
        state: &ProxyState,
    ) -> std::io::Result<()> {
        let mut reader = BufReader::new(client.try_clone()?);
        let Some((head, body)) = Self::read_message(&mut reader)? else {
            return Ok(());
        };
        let first_line = head.lines().next().unwrap_or_default();
        let (method, rest) = first_line.split_once(' ').unwrap_or_default();
        let path = rest.split(' ').next().unwrap_or("");
        Self::record_request(state, method, path, &body);
        if state
            .not_found
            .lock()
            .unwrap()
            .iter()
            .any(|(m, suffix)| m == method && path.ends_with(suffix.as_str()))
        {
            let reply = r#"{"ok":false,"error":{"code":"NOT_FOUND","message":"NOT_FOUND","retryable":false}}"#;
            let mut client = client;
            return write!(
                client,
                "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
        }
        if method == "POST"
            && (path.ends_with("/uploads") || path.ends_with("/uploads/inline"))
            && state.uploads.lock().unwrap().recording
        {
            // Inspect the public signed plan; the real relay still verifies
            // every forwarded command. Refusals happen before any reservation.
            #[derive(serde::Deserialize)]
            struct SignedWire {
                cose_sign1: String,
            }
            let wire: SignedWire = cbor2::from_slice(&body).unwrap();
            let cose = URL_SAFE_NO_PAD.decode(wire.cose_sign1).unwrap();
            let signed: cbor2::Value =
                cbor2::from_slice(cose.strip_prefix(&[0xd2]).unwrap()).unwrap();
            let command: dmsg_client::cloud::CommandBody<dmsg_client::upload::UploadPlan> =
                cbor2::from_slice(signed.as_array().unwrap()[2].as_bytes().unwrap()).unwrap();
            let mut faults = state.uploads.lock().unwrap();
            faults.plans.push(command.payload);
            if faults.expired > 0 {
                faults.expired -= 1;
                let reply =
                    r#"{"ok":false,"error":{"code":"RESULT_EXPIRED","message":"RESULT_EXPIRED"}}"#;
                let mut client = client;
                return write!(
                    client,
                    "HTTP/1.1 410 Gone\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
            }
        }
        if head.starts_with("POST /v1/delegations HTTP/")
            && let Some(max) = state.nonces.lock().unwrap().pop()
        {
            let body = r#"{"error":{"code":"nonce_not_greater","message":"test conflict"}}"#;
            let mut client = client;
            return write!(
                client,
                "HTTP/1.1 409 Conflict\r\nContent-Type: application/json\r\nMax-Seen-Nonce: {max}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
        let mut server = std::net::TcpStream::connect(upstream)?;
        if head.to_ascii_lowercase().contains("upgrade: websocket") {
            server.write_all(head.as_bytes())?;
            let (mut up_read, mut client_write) = (server.try_clone()?, client.try_clone()?);
            std::thread::spawn(move || std::io::copy(&mut up_read, &mut client_write));
            let mut rest = reader.buffer().to_vec();
            server.write_all(&rest)?;
            rest.clear();
            std::io::copy(&mut reader.into_inner(), &mut server)?;
            return Ok(());
        }
        server.write_all(Self::closing(&head).as_bytes())?;
        server.write_all(&body)?;
        let mut response = BufReader::new(server);
        let Some((reply_head, reply_body)) = Self::read_message(&mut response)? else {
            return Ok(());
        };
        let lost = {
            let mut rules = state.rules.lock().unwrap();
            let found = rules.iter().position(|(m, p)| {
                (m == method && path.contains(p.as_str()))
                    || (m == "IC_QUERY"
                        && path.ends_with("/query")
                        && Self::ic_method(&body, p, |_| true))
            });
            found.map(|i| rules.remove(i)).is_some()
        };
        let lost_commit = state.root_commit.load(std::sync::atomic::Ordering::SeqCst)
            && Self::is_root_commit(&body)
            && state
                .root_commit
                .swap(false, std::sync::atomic::Ordering::SeqCst);
        if lost || lost_commit {
            // The server committed; the client never hears it.
            return client.shutdown(std::net::Shutdown::Both);
        }
        let mut client = client;
        client.write_all(Self::closing(&reply_head).as_bytes())?;
        client.write_all(&reply_body)
    }
}

/// An HTTPS front for a local HTTP service, with the public localhost test
/// certificate the daemons trust through `agent_ca`. It keeps each write
/// the service accepted and can answer the next matching write itself, as
/// another service sharing the writer's key would have.
struct TlsFront {
    origin: String,
    state: std::sync::Arc<std::sync::Mutex<FrontState>>,
}

#[derive(Default)]
struct FrontState {
    /// `(method, path fragment, raw response)` answered without forwarding.
    answers: Vec<(String, String, String)>,
    /// `(path, JSON body)` of each write the service answered with 2xx.
    accepted: Vec<(String, Value)>,
    /// The local Profile front advertises its own origin instead of the
    /// fixture's unreachable canonical test domain. Signed bodies are unchanged.
    profile_origin: Option<String>,
}

impl TlsFront {
    fn start(upstream: &str) -> Self {
        use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../fixtures/localhost-tls");
        let cert = CertificateDer::from(std::fs::read(fixture.join("cert.der")).unwrap());
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
            std::fs::read(fixture.join("key.der")).unwrap(),
        ));
        let config = std::sync::Arc::new(
            rustls::ServerConfig::builder_with_provider(std::sync::Arc::new(
                rustls::crypto::aws_lc_rs::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .unwrap(),
        );
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!(
            "https://localhost:{}",
            listener.local_addr().unwrap().port()
        );
        let state = std::sync::Arc::new(std::sync::Mutex::new(FrontState::default()));
        let (shared, upstream) = (state.clone(), upstream.to_string());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (config, state, upstream) = (config.clone(), shared.clone(), upstream.clone());
                std::thread::spawn(move || {
                    let _ = Self::serve(stream, config, &upstream, &state);
                });
            }
        });
        Self { origin, state }
    }

    /// Answer the next `method` request whose path contains `path` with a
    /// JSON error `code`, the status 409 and these headers.
    fn answer_next(&self, method: &str, path: &str, code: &str, headers: &[(&str, String)]) {
        let body = json!({"error": {"code": code, "message": code}}).to_string();
        let headers: String = headers
            .iter()
            .map(|(name, value)| format!("{name}: {value}\r\n"))
            .collect();
        let response = format!(
            "HTTP/1.1 409 Conflict\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{headers}Connection: close\r\n\r\n{body}",
            body.len()
        );
        self.state
            .lock()
            .unwrap()
            .answers
            .push((method.into(), path.into(), response));
    }

    /// The events the service accepted, as their writers signed them.
    fn events(&self) -> Vec<(String, Value)> {
        self.state
            .lock()
            .unwrap()
            .accepted
            .iter()
            .filter(|(_, body)| body["event"].is_object())
            .cloned()
            .collect()
    }

    /// The highest nonce of an actor the service accepted.
    fn nonce(&self, actor: &str) -> Option<u64> {
        self.events()
            .iter()
            .filter(|(_, body)| body["event"]["actor"] == actor)
            .filter_map(|(_, body)| body["event"]["nonce"].as_u64())
            .max()
    }

    /// The text of every message the service accepted in a room, in order.
    fn messages(&self, room: &str) -> Vec<String> {
        self.events()
            .iter()
            .filter(|(path, body)| {
                path.ends_with(&format!("/v1/rooms/{room}"))
                    && body["event"]["type"]
                        == agent_protocols::discourse::event_type::MESSAGE_CREATE
            })
            .map(|(_, body)| {
                body["event"]["payload"]["content"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string()
            })
            .collect()
    }

    fn serve(
        stream: std::net::TcpStream,
        config: std::sync::Arc<rustls::ServerConfig>,
        upstream: &str,
        state: &std::sync::Mutex<FrontState>,
    ) -> std::io::Result<()> {
        let connection = rustls::ServerConnection::new(config).map_err(std::io::Error::other)?;
        let mut reader = BufReader::new(rustls::StreamOwned::new(connection, stream));
        let Some((head, body)) = Proxy::read_message(&mut reader)? else {
            return Ok(());
        };
        let mut tls = reader.into_inner();
        let line = head.lines().next().unwrap_or_default();
        let (method, rest) = line.split_once(' ').unwrap_or_default();
        let path = rest.split(' ').next().unwrap_or_default().to_string();
        let answer = {
            let mut state = state.lock().unwrap();
            let found = state
                .answers
                .iter()
                .position(|(m, p, _)| m == method && path.contains(p.as_str()));
            found.map(|i| state.answers.remove(i).2)
        };
        let reply = match answer {
            Some(response) => response.into_bytes(),
            None => {
                let mut server = std::net::TcpStream::connect(upstream)?;
                server.write_all(Proxy::closing(&head).as_bytes())?;
                server.write_all(&body)?;
                let mut response = BufReader::new(server);
                let Some((mut reply_head, mut reply_body)) = Proxy::read_message(&mut response)?
                else {
                    return Ok(());
                };
                let accepted = reply_head
                    .split(' ')
                    .nth(1)
                    .is_some_and(|status| status.starts_with('2'));
                if method == "GET"
                    && path == "/.well-known/agent-profile"
                    && accepted
                    && let Some(origin) = state.lock().unwrap().profile_origin.clone()
                {
                    // Discovery is transport metadata; all Profile operations
                    // still reach the real Worker and retain their signed bytes.
                    let mut discovery: Value =
                        serde_json::from_slice(&reply_body).map_err(std::io::Error::other)?;
                    discovery["service"] = json!(origin);
                    discovery["endpoints"] = json!({"profiles":format!("{origin}/v1/profiles"),"profile_batch":format!("{origin}/v1/profiles/batch")});
                    reply_body = serde_json::to_vec(&discovery).map_err(std::io::Error::other)?;
                    reply_head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        reply_body.len()
                    );
                }
                if method == "POST"
                    && accepted
                    && let Ok(value) = serde_json::from_slice(&body)
                {
                    state.lock().unwrap().accepted.push((path, value));
                }
                [Proxy::closing(&reply_head).into_bytes(), reply_body].concat()
            }
        };
        tls.write_all(&reply)?;
        tls.conn.send_close_notify();
        tls.flush()
    }
}

/// What a test environment adds to the plain one.
#[derive(Default)]
struct Options {
    /// Exercise an unupgraded user home with its real historical Wasm.
    pre_policy_user: bool,
    /// Install a specific `dmsg_user` Wasm instead of the workspace release build.
    user_wasm: Option<PathBuf>,
    /// Configure an account admission issuer on both the relay and user home.
    admission: bool,
    /// Extra `config.toml` text for device B.
    b_policy: &'static str,
    /// Put fault-injecting proxies in front of the relay and the IC gateway.
    proxies: bool,
    /// Install a local promotion and its ephemeral verifier.
    promotions: bool,
    /// Let the relay take paid letters.
    paid_contacts: bool,
    /// Serve Agent Delegation on the relay with principal documents from
    /// the directory, and a Discourse host the daemons may sign for.
    agents: bool,
    /// Serve Agent Mail and Agent Knowledge: the private `dmsg-mail` and
    /// `dmsg-knowledge` Workers on local HTTPS, which the daemons trust
    /// through `agent_ca`.
    services: bool,
    /// Install frozen old channel and name-identity canisters of the
    /// current release, reviewed by the relay and the daemons (`[legacy]`).
    legacy: bool,
    /// Keep device A's owner credential and keys in the system credential
    /// store, as installed desktops do.
    system_storage: bool,
    /// Install the multisig wallet hub; the daemons' `[wallet]` names it and
    /// points every external chain at a closed loopback port.
    wallet: bool,
    /// Pre-enroll A and an elapsed, device-proved recovery request for B.
    recovery: bool,
}

/// One deployment, one relay and two desktops, `a` and `b`.
struct Env {
    dir: PathBuf,
    children: Children,
    deployment: support::Deployment,
    http: reqwest::blocking::Client,
    relay: String,
    /// The bridge page's origin (relay CORS, daemon `connect_url`); `serve_web` serves it.
    connect: String,
    a: Desktop,
    b: Desktop,
    daemons: [usize; 2],
    /// The daemons' `config.toml`, for more desktops.
    config: String,
    /// The proxy in front of the relay, if any.
    relay_proxy: Option<Proxy>,
    /// The proxy in front of the IC gateway, if any.
    ic_proxy: Option<Proxy>,
    /// The `dmsg-discourse` host the daemons may sign for, behind HTTPS.
    discourse: Option<TlsFront>,
    /// The real relay's Profile API through a local HTTPS discovery front.
    profiles: Option<TlsFront>,
    /// The Agent Mail relay and the Agent Knowledge service, if served.
    services: Option<Services>,
    /// The frozen old service, if installed.
    legacy: Option<Legacy>,
}

/// The local HTTPS origins of `dmsg-mail` and `dmsg-knowledge`.
struct Services {
    mail: String,
    knowledge: String,
}

/// PEM text of DER `bytes`.
fn pem(label: &str, bytes: &[u8]) -> String {
    use base64::engine::general_purpose::STANDARD;
    let body = STANDARD.encode(bytes);
    let lines: Vec<&str> = body
        .as_bytes()
        .chunks(64)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect();
    format!(
        "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
        lines.join("\n")
    )
}

/// The public localhost test certificate and key as PEM files; the daemons
/// get the certificate as `agent_ca`.
fn localhost_tls(dir: &Path) -> (PathBuf, PathBuf) {
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../fixtures/localhost-tls");
    let cert = dir.join("localhost-cert.pem");
    let key = dir.join("localhost-key.pem");
    std::fs::write(
        &cert,
        pem(
            "CERTIFICATE",
            &std::fs::read(fixture.join("cert.der")).unwrap(),
        ),
    )
    .unwrap();
    std::fs::write(
        &key,
        pem(
            "PRIVATE KEY",
            &std::fs::read(fixture.join("key.der")).unwrap(),
        ),
    )
    .unwrap();
    (cert, key)
}

/// Start `dmsg-mail` and `dmsg-knowledge` on local HTTPS with the localhost
/// test certificate.
fn serve_services(cloud: &Path, dir: &Path, children: &mut Children, relay: &str) -> Services {
    let (cert, key) = localhost_tls(dir);
    let mut origins = vec![];
    for package in ["dmsg-mail", "dmsg-knowledge"] {
        let ready = dir.join(format!("{package}-ready.json"));
        children.0.push(
            Command::new("node")
                .arg("scripts/probe-server.mjs")
                .current_dir(cloud.join(package))
                .env("PROBE_PORT", free_port().to_string())
                .env("PROBE_CERT", &cert)
                .env("PROBE_KEY", &key)
                .env("PROBE_READY", &ready)
                .env("PROBE_TTL_MS", "1200000")
                .env("PROBE_CALLBACK_ORIGIN", relay)
                .env("WRANGLER_SEND_METRICS", "false")
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        origins.push(
            wait_for(&ready, children)["origin"]
                .as_str()
                .unwrap()
                .to_string(),
        );
    }
    let knowledge = origins.pop().unwrap();
    let mail = origins.pop().unwrap();
    Services { mail, knowledge }
}

/// Start `dmsg-discourse` on local workerd behind an HTTPS front.
fn serve_discourse(cloud: &Path, dir: &Path, children: &mut Children) -> TlsFront {
    let port = free_port();
    let front = TlsFront::start(&format!("127.0.0.1:{port}"));
    let ready = dir.join("dmsg-discourse-ready.json");
    children.0.push(
        Command::new("node")
            .arg("scripts/probe-server.mjs")
            .current_dir(cloud.join("dmsg-discourse"))
            .env("PROBE_PORT", port.to_string())
            .env("PROBE_ORIGIN", &front.origin)
            .env("PROBE_READY", &ready)
            .env("PROBE_TTL_MS", "1200000")
            .env("WRANGLER_SEND_METRICS", "false")
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    wait_for(&ready, children);
    front
}

impl Env {
    /// `b_policy` is extra `config.toml` text for device B.
    fn start(name: &str, b_policy: &'static str) -> Self {
        Self::launch(
            name,
            Options {
                b_policy,
                ..Options::default()
            },
        )
    }

    fn launch(name: &str, options: Options) -> Self {
        let cloud = PathBuf::from(std::env::var_os("DMSG_CLOUD_DIR").expect("DMSG_CLOUD_DIR"));
        let bin = std::env::var_os("DMSG_BIN")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/dmsg")
            });
        assert!(
            bin.exists(),
            "build the dmsg binary first: cargo build -p dmsg_cli"
        );
        let dir = std::env::temp_dir().join(format!("dmsg-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut children = Children(vec![]);

        let deployment = if options.recovery {
            recovery_deployment(&dir)
        } else if let Some(wasm) = options.user_wasm.as_deref() {
            support::Deployment::start_with_user(None, None, Some(wasm))
        } else if options.pre_policy_user {
            let wasm = std::env::var_os("DMSG_PRE_RECOVERY_USER_WASM")
                .expect("build the pre-policy user Wasm first");
            support::Deployment::start_with_user(None, None, Some(Path::new(&wasm)))
        } else {
            support::Deployment::start()
        };
        let legacy = options.legacy.then(|| Legacy::install(&deployment));
        let wallet_hub = options
            .wallet
            .then(|| deployment.install_wallet_hub(WALLET_PRICE));
        let mut launch: Value = serde_json::from_str(&deployment.fixture_json()).unwrap();
        if let Some(legacy) = &legacy {
            launch["legacy"] = json!({
                "channel": legacy.channel.to_text(),
                "identity": legacy.identity.to_text(),
                "root_key_hex": deployment.root_key_hex,
            });
        }
        launch["port"] = free_port().into();
        launch["ttl_ms"] = 1_200_000.into();
        let connect = format!("http://localhost:{}", free_port());
        launch["connect_origin"] = connect.clone().into();
        launch["promotions"] = options.promotions.into();
        launch["admission"] = options.admission.into();
        launch["paid_contacts"] = options.paid_contacts.into();
        // The proxy forwards to the relay's port; requests name the proxy.
        let relay_port = launch["port"].as_u64().unwrap();
        let relay_proxy = options
            .proxies
            .then(|| Proxy::start(&format!("http://127.0.0.1:{relay_port}")));
        if let Some(proxy) = &relay_proxy {
            launch["api_origin"] = proxy.origin.clone().into();
        }
        if options.agents {
            // The directory takes only https origins; the relay compares
            // its documents with this one instead of its loopback origin.
            launch["delegation_service"] = "https://api.dmsg.test".into();
            launch["principal_origin"] = "https://id.dmsg.test".into();
            launch["principal_gateway"] =
                format!("{}?canisterId={}", deployment.gateway, deployment.directory).into();
        }
        std::fs::write(dir.join("cloud-launch.json"), launch.to_string()).unwrap();
        children.0.push(
            Command::new("node")
                .arg(cloud.join("dmsg-core/scripts/desktop-probe-server.mjs"))
                .current_dir(&cloud)
                .env("DMSG_CLOUD_FIXTURE_DIR", &dir)
                .env("WRANGLER_SEND_METRICS", "false")
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let ready = wait_for(&dir.join("cloud-ready.json"), &mut children);
        if options.admission {
            let raw = hex::decode(ready["admission_key_hex"].as_str().unwrap()).unwrap();
            let key = dmsg_types::Hash::new(raw.try_into().unwrap());
            let bytes = deployment
                .ic
                .update_call(
                    deployment.user,
                    deployment.sns,
                    "admin_set_admission_key",
                    candid::encode_one(Some(key)).unwrap(),
                )
                .unwrap();
            candid::decode_one::<dmsg_types::Result<()>>(&bytes)
                .unwrap()
                .unwrap();
        }
        if options.promotions {
            let verifier = Principal::from_text(ready["promo_verifier"].as_str().unwrap()).unwrap();
            let cfg = dmsg_types::promo::PromoConfig {
                enabled: true,
                verifiers: vec![verifier],
            };
            let bytes = deployment
                .ic
                .update_call(
                    deployment.commerce,
                    deployment.peer,
                    "set_promo_config",
                    candid::encode_one(cfg).unwrap(),
                )
                .unwrap();
            candid::decode_one::<dmsg_types::Result<()>>(&bytes)
                .unwrap()
                .unwrap();
        }
        let relay = ready["api_origin"]
            .as_str()
            .or(ready["relay"].as_str())
            .unwrap()
            .to_string();
        let profiles = options.agents.then(|| {
            let front = TlsFront::start(relay.trim_start_matches("http://"));
            front.state.lock().unwrap().profile_origin = Some(front.origin.clone());
            front
        });
        let ic_proxy = options.proxies.then(|| Proxy::start(&deployment.gateway));
        let ic_host = ic_proxy
            .as_ref()
            .map_or(deployment.gateway.trim_end_matches('/').to_string(), |p| {
                p.origin.clone()
            });

        let discourse = options
            .agents
            .then(|| serve_discourse(&cloud, &dir, &mut children));
        let services = options
            .services
            .then(|| serve_services(&cloud, &dir, &mut children, &relay));
        // The owner credential stays in the home: tests never touch the
        // system credential store.
        let mut config = format!(
            "environment = \"local\"\nic_host = \"{ic_host}\"\nrelay = \"{relay}\"\nconnect_url = \"{connect}\"\nhandle = \"{}\"\nuser_homes = [\"{}\"]\nroot_key = \"{}\"\nsecure_storage = \"file\"\n",
            deployment.handle, deployment.user, deployment.root_key_hex,
        );
        let mut hosts = vec![];
        if options.agents || options.services {
            let (cert, _) = localhost_tls(&dir);
            config.push_str(&format!("agent_ca = \"{}\"\n", cert.display()));
        }
        if let Some(discourse) = &discourse {
            hosts.push(format!(
                "{{ host = \"{}\", label = \"test\", profile_service = \"{}\" }}",
                discourse.origin,
                profiles.as_ref().unwrap().origin
            ));
        }
        if let Some(services) = &services {
            hosts.push(format!(
                "{{ host = \"{}\", label = \"mail\" }}",
                services.mail
            ));
            hosts.push(format!(
                "{{ host = \"{}\", label = \"knowledge\" }}",
                services.knowledge
            ));
        }
        if !hosts.is_empty() {
            config.push_str(&format!("agent_hosts = [{}]\n", hosts.join(", ")));
        }
        // A table ends the top-level keys: it goes after every policy.
        let mut table = legacy.as_ref().map_or(String::new(), |legacy| {
            format!(
                "[legacy]\nchannels = [\"{}\"]\nidentity = \"{}\"\ncutover = \"{}\"\n",
                legacy.channel,
                legacy.identity,
                "08".repeat(32)
            )
        });
        if let Some(hub) = wallet_hub {
            // Nothing listens on port 9: chain reads fail fast and stay local.
            let closed = "http://127.0.0.1:9";
            table.push_str(&format!(
                "[wallet]\nhub = \"{hub}\"\nbitcoin_api = \"{closed}\"\nsolana_rpc = \"{closed}\"\nevm_rpc = {{ 1 = \"{closed}\", 8453 = \"{closed}\" }}\n"
            ));
        }
        let desktop = |name: &str, policy: &str| {
            let home = dir.join(name);
            std::fs::create_dir_all(&home).unwrap();
            std::fs::write(home.join("config.toml"), format!("{config}{policy}{table}")).unwrap();
            Desktop {
                bin: bin.clone(),
                home,
            }
        };
        let (a, b) = (desktop("a", ""), desktop("b", options.b_policy));
        if options.system_storage {
            let path = a.home.join("config.toml");
            let text = std::fs::read_to_string(&path).unwrap();
            std::fs::write(
                path,
                text.replace("secure_storage = \"file\"", "secure_storage = \"system\""),
            )
            .unwrap();
        }
        let daemons = [a.spawn(&mut children), b.spawn(&mut children)];
        let http = reqwest::blocking::Client::builder()
            .no_proxy()
            .build()
            .unwrap();
        Self {
            dir,
            children,
            deployment,
            http,
            relay,
            connect,
            a,
            b,
            daemons,
            config: format!("{config}{table}"),
            relay_proxy,
            ic_proxy,
            discourse,
            profiles,
            services,
            legacy,
        }
    }

    /// Another desktop with its own home and running daemon, and the
    /// daemon's index for [`Self::relaunch`].
    fn desktop(&mut self, name: &str) -> (Desktop, usize) {
        let home = self.dir.join(name);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("config.toml"), &self.config).unwrap();
        let desktop = Desktop {
            bin: self.a.bin.clone(),
            home,
        };
        let index = desktop.spawn(&mut self.children);
        (desktop, index)
    }

    /// Kill the daemon at `index` and start `desktop`'s again in its place.
    fn relaunch(&mut self, desktop: &Desktop, index: usize) {
        let old = &mut self.children.0[index];
        let _ = old.kill();
        let _ = old.wait();
        self.children.0[index] = desktop.launch();
        wait_for(&desktop.home.join("daemon.json"), &mut self.children);
    }

    /// Build the bridge pages for this deployment and the test application,
    /// and serve them as the asset canister would: the bridge at
    /// `self.connect`, the application at two origins. Returns those origins.
    fn serve_web(&mut self) -> (String, String) {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../src/dmsg_connect");
        let d = &self.deployment;
        let config = json!({
            "environment": "Local",
            "icHost": d.gateway.trim_end_matches('/'),
            "apiOrigin": self.relay,
            "canisters": {"handle": d.handle.to_text(), "commerce": d.commerce.to_text()},
            "rootKey": d.root_key_hex,
        });
        std::fs::write(self.dir.join("connect.json"), config.to_string()).unwrap();
        let (bridge, app) = (self.dir.join("connect-dist"), self.dir.join("app-dist"));
        for (args, var, out) in [
            (&["build"][..], "DMSG_CONNECT_OUT", &bridge),
            (
                &["exec", "vite", "build", "-c", "e2e/vite.config.ts"][..],
                "DMSG_CONNECT_APP_OUT",
                &app,
            ),
        ] {
            let built = Command::new("pnpm")
                .args(args)
                .current_dir(&root)
                .env("DMSG_CONNECT_CONFIG", self.dir.join("connect.json"))
                .env(var, out)
                .stdout(Stdio::null())
                .status()
                .unwrap();
            assert!(built.success(), "building {}", out.display());
        }
        let port = self.connect.rsplit(':').next().unwrap().to_string();
        let mut origins = vec![];
        for (dir, port) in [(&bridge, port), (&app, "0".into()), (&app, "0".into())] {
            let mut child = Command::new("node")
                .arg(root.join("scripts/serve.mjs"))
                .args([dir.to_str().unwrap(), &port, "localhost"])
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut line = String::new();
            BufReader::new(child.stdout.take().unwrap())
                .read_line(&mut line)
                .unwrap();
            origins.push(
                serde_json::from_str::<Value>(&line).unwrap()["origin"]
                    .as_str()
                    .unwrap()
                    .to_string(),
            );
            self.children.0.push(child);
        }
        assert_eq!(origins[0], self.connect);
        (origins[1].clone(), origins[2].clone())
    }

    /// Multi-agent scenarios need a plan with at least two distinct hosted IDs.
    fn activate_plus_for_agents(&self) {
        let account = self.a.run(&["status"])["account"].clone();
        let receipt = self
            .a
            .rpc(
                &self.http,
                "plan/redeem",
                json!({"account":account, "code":"SMOKE-PLUS"}),
            )
            .unwrap();
        assert_eq!(receipt["synced"], true, "{receipt}");
    }

    /// A creates the account; B joins it with the same login and A's
    /// approval. Returns the account.
    fn pair(&self) -> String {
        let (a, b) = (&self.a, &self.b);
        assert_eq!(a.login(&self.http, 41).unwrap()["state"], "no_account");
        let created = a.run(&["account", "create"]);
        assert_eq!(
            b.login(&self.http, 41).unwrap()["state"],
            "pairing_required"
        );
        let request = b.run(&["device", "pair-request"]);
        assert_eq!(a.approve_pairing(&self.http, &request)["state"], "done");
        assert_eq!(b.run(&["unlock"])["state"], "unlocked");
        // Unlock exposes local data before its automatic sync completes.
        eventually(30, || {
            let status = b.run(&["status"]);
            (status["syncing"] == false && status["last_sync"]["at"].is_number()).then_some(())
        });
        created["account"].as_str().unwrap().to_string()
    }

    /// Stop (or reap) daemon `which` (0 is A, 1 is B) and start it again in place.
    fn restart(&mut self, which: usize) {
        let desktop = if which == 0 { &self.a } else { &self.b };
        let index = self.daemons[which];
        let old = &mut self.children.0[index];
        let _ = old.kill();
        let _ = old.wait();
        self.children.0[index] = desktop.launch();
        wait_for(&desktop.home.join("daemon.json"), &mut self.children);
    }

    fn finish(self) {
        for device in [&self.a, &self.b] {
            let _ = device.command(&["stop"]).output();
        }
        let Env {
            dir,
            children,
            mut deployment,
            ..
        } = self;
        drop(children);
        deployment.ic.stop_live();
        drop(deployment);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn two_desktop_devices_share_an_account() {
    let env = Env::start("desktop", "");
    let (a, b, http) = (&env.a, &env.b, &env.http);

    // The gateway answers only its owner, and never a web page.
    let status_url = format!("http://127.0.0.1:{}/daemon/status", a.port());
    assert_eq!(http.get(&status_url).send().unwrap().status(), 401);
    assert_eq!(
        http.get(&status_url)
            .bearer_auth(a.token())
            .header("origin", "https://evil.example")
            .send()
            .unwrap()
            .status(),
        401
    );
    assert_eq!(a.run(&["status"])["state"], "logged_out");

    // A callback with a foreign Origin closes the login.
    let (mut child, _, url) = a.start_login();
    let request = decode_request(
        &URL_SAFE_NO_PAD
            .decode(url.split_once('#').unwrap().1)
            .unwrap(),
    )
    .unwrap();
    let refused = http
        .post(&request.next_url)
        .header("origin", "https://evil.example")
        .header("content-type", "application/cbor")
        .body(vec![0xa0])
        .send()
        .unwrap();
    assert_eq!(refused.status(), 403);
    assert_eq!(http.get(&request.next_url).send().unwrap().status(), 404);
    assert!(!child.wait().unwrap().success());

    // Device A creates the account, writes an item and syncs. The desktop
    // hears of a login, which no method call carries.
    let mut events = a.app_socket();
    let status = a.login(http, 41).unwrap();
    assert_eq!(status["state"], "no_account");
    await_event(&mut events, "session/changed", "state", "no_account");
    drop(events);
    let created = a.run(&["account", "create"]);
    let account = created["account"].as_str().unwrap().to_string();
    assert_eq!(created["root_generation"], 1);
    let entry = a.run_with(
        &[
            "vault",
            "add",
            "--title",
            "alpha",
            "--notes",
            "hello from A",
            "--secret-stdin",
        ],
        Some("s3cret\n"),
    );
    let item = entry["id"].as_str().unwrap().to_string();
    assert_eq!(field(&entry, "secret"), "********");
    assert_eq!(a.run(&["status"])["pending_sync"], 1);
    assert_eq!(a.run(&["sync"])["sent"], 1);
    assert_eq!(a.run(&["status"])["pending_sync"], 0);

    // An item written before the next root rotation is resealed for it.
    let pending = a.run(&["vault", "add", "--title", "gamma"]);

    // Device B logs in with the same login and asks to join.
    let status = b.login(http, 41).unwrap();
    assert_eq!(status["state"], "pairing_required");
    let request = b.run(&["device", "pair-request"]);
    let token = request["token"].as_str().unwrap();
    let device = request["device_id"].as_str().unwrap();
    // The person names the device the new one shows; another ID is refused
    // before any request waits.
    assert_eq!(
        a.fail(&["device", "approve", token, "--device", &"00".repeat(32)]),
        "INVALID_INPUT"
    );
    assert_eq!(a.approve_pairing(http, &request)["state"], "done");
    assert_eq!(a.run(&["status"])["root_generation"], 2);
    let sent = a.run(&["sync"]);
    assert_eq!(
        (sent["sent"].as_u64(), sent["pending"].as_u64()),
        (Some(1), Some(0))
    );
    assert_eq!(
        a.run(&["vault", "show", pending["id"].as_str().unwrap()])["item"]["title"],
        "gamma"
    );

    // B binds, opens the rotated root, and reads A's items in the explicit sync.
    let status = b.run(&["unlock"]);
    assert_eq!(status["state"], "unlocked");
    assert_eq!(status["account"], account.as_str());
    assert_eq!(status["root_generation"], 2);
    assert!(status["last_sync"]["error"].is_null());
    assert_eq!(b.run(&["sync"])["revisions"], 2);
    let shown = b.run(&["vault", "show", &item, "--reveal"]);
    assert_eq!(shown["item"]["title"], "alpha");
    assert_eq!(shown["item"]["notes"], "hello from A");
    assert_eq!(field(&shown, "secret"), "s3cret");
    let devices = b.run(&["device", "list"]);
    assert_eq!(devices.as_array().unwrap().len(), 2);

    // B writes under the new root; A reads it after its own sync.
    let reply = b.run(&["vault", "add", "--title", "beta", "--notes", "hello from B"]);
    assert_eq!(b.run(&["sync"])["sent"], 1);
    a.run(&["sync"]);
    let listed = titles(a);
    assert_eq!(listed.len(), 3);
    assert!(
        ["alpha", "beta", "gamma"]
            .iter()
            .all(|t| listed.contains(&t.to_string()))
    );
    assert_eq!(
        a.run(&["vault", "show", reply["id"].as_str().unwrap()])["item"]["notes"],
        "hello from B"
    );

    // Locking forgets the login and every key; a new login unlocks again.
    assert_eq!(b.run(&["lock"])["state"], "locked");
    assert_eq!(b.fail(&["vault", "list"]), "LOCKED");
    let status = b.login(http, 41).unwrap();
    assert_eq!(status["state"], "unlocked");
    assert_eq!(b.run(&["vault", "list"]).as_array().unwrap().len(), 3);

    // Another login gets its own workspace: a new device, none of this
    // account's data, and an account of its own.
    assert_eq!(b.run(&["lock"])["state"], "locked");
    let status = b.login(http, 42).unwrap();
    assert_eq!(status["state"], "no_account");
    assert!(status["account"].is_null());
    assert_ne!(status["device_id"], device);
    let second = b.run(&["account", "create"])["account"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(titles(b).is_empty());
    b.run(&["vault", "add", "--title", "delta"]);
    assert_eq!(b.run(&["accounts"]).as_array().unwrap().len(), 2);
    // The first login selects its own account again, with its data only.
    let status = b.login(http, 41).unwrap();
    assert_eq!(status["state"], "unlocked");
    assert_eq!(status["account"], account.as_str());
    assert_eq!(status["device_id"], device);
    assert!(!titles(b).contains(&"delta".to_string()));
    assert_eq!(titles(b).len(), 3);
    // Switching selects the other account, locked until its own login.
    let status = b.run(&["switch", &second]);
    assert_eq!(status["state"], "locked");
    assert_eq!(status["account"], second.as_str());
    assert_eq!(b.fail(&["vault", "list"]), "LOCKED");
    let accounts = b.run(&["accounts"]);
    assert_eq!(
        accounts
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["current"] == true)
            .unwrap()["account"],
        second.as_str()
    );

    // A login without an account asks to be bound to the first account
    // from B; an administrator device approves it, then the login accepts
    // and opens the first account's workspace on B.
    let third = login_principal(43);
    assert_eq!(b.login(http, 43).unwrap()["state"], "no_account");
    let request = b.run(&["account", "bind-request", &account]);
    let token = request["token"].as_str().unwrap();
    assert_eq!(
        a.fail(&[
            "account",
            "bind-approve",
            token,
            "--principal",
            &login_principal(44)
        ]),
        "INVALID_INPUT"
    );
    let approval = a.run(&["account", "bind-approve", token, "--principal", &third]);
    assert_eq!(approval["type"], "account");
    assert_eq!(approval["detail"]["principal"], third.as_str());
    assert_eq!(a.decide(http, &approval, true).unwrap()["state"], "done");
    let status = b.run(&["account", "bind-accept", &account]);
    assert_eq!(status["state"], "unlocked");
    assert_eq!(status["account"], account.as_str());
    assert_eq!(status["principal"], third.as_str());
    let logins = |device: &Desktop| -> Vec<String> {
        device.run(&["account", "security"])["logins"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["principal"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(logins(a), vec![login_principal(41), third.clone()]);

    // On one device: a second login completed for the unlocked account
    // waits on an approval, which binds it; removing it is approved too.
    let approval = a.bind_login(http, 44);
    assert_eq!(approval["detail"]["change"], "bind_login");
    assert_eq!(approval["detail"]["principal"], login_principal(44));
    assert_eq!(a.decide(http, &approval, true).unwrap()["state"], "done");
    assert!(logins(a).contains(&login_principal(44)));
    let removal = a.run(&["account", "unbind", &login_principal(44)]);
    assert_eq!(a.decide(http, &removal, true).unwrap()["state"], "done");
    assert_eq!(logins(a).len(), 2);
    // The login in use is not removed from here.
    assert_eq!(
        a.fail(&["account", "unbind", &login_principal(41)]),
        "FORBIDDEN"
    );

    let opt_in = a.run(&["account", "recovery", "on"]);
    assert_eq!(a.decide(http, &opt_in, true).unwrap()["state"], "done");
    // Recovery: B starts over as a new device of the first account, and the
    // bound login asks to take the account over; A disputes it.
    let status = b.run(&["reset", "--yes"]);
    assert_eq!(status["state"], "logged_out");
    assert_ne!(status["device_id"], device);
    assert_eq!(b.login(http, 43).unwrap()["state"], "pairing_required");
    let recovery = b.run(&["recovery", "request"]);
    assert_eq!(recovery["pending"]["this_device"], true);
    assert_eq!(recovery["pending"]["new_auth"], third.as_str());
    assert_eq!(recovery["ready"], false);
    assert_eq!(b.fail(&["recovery", "complete"]), "PENDING");
    let security = a.run(&["account", "security"]);
    assert_eq!(security["pending_recovery"]["new_auth"], third.as_str());
    let dispute = a.run(&["recovery", "dispute"]);
    assert_eq!(dispute["detail"]["change"], "dispute_recovery");
    assert_eq!(a.decide(http, &dispute, true).unwrap()["state"], "done");
    assert!(a.run(&["account", "security"])["pending_recovery"].is_null());
    assert!(b.run(&["recovery", "status"])["pending"].is_null());
    assert_eq!(b.fail(&["recovery", "complete"]), "NOT_FOUND");
    // The other account's workspace on B is untouched.
    assert!(
        b.run(&["accounts"])
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["account"] == second.as_str() && a["bound"] == true)
    );

    let status = b.run(&["status"]);
    assert_eq!(status["environment"], "local");
    assert_eq!(status["account"], Value::Null);
    assert!(status["version"].is_string() && status["instance"].is_string());
    env.finish();
}

/// Seed a genuine account and signed recovery request in the past, then let
/// PocketIC advance to real time before either daemon begins. No client
/// clock, expiry check or recovery delay is changed for the recovery itself.
fn recovery_deployment(dir: &Path) -> support::Deployment {
    use dmsg_types::{user::*, *};

    fn device(dir: &Path, name: &str, at: u64) -> (DeviceInput, dmsg_client::workspace::Keys) {
        let path = dir.join(format!("{name}-bootstrap"));
        std::fs::create_dir_all(&path).unwrap();
        let workspace = dmsg_client::workspace::Workspace::open(
            &path.join("workspace.sqlite"),
            &Environment::Local,
            at,
        )
        .unwrap();
        let keys = workspace.unlock_provisional().unwrap();
        (workspace.device_input(ControllerRole::Administrator), keys)
    }

    let at = now_ms();
    let (a, a_keys) = device(dir, "a", at);
    let (b, b_keys) = device(dir, "b", at);
    let mut prepare = |ic: &pocket_ic::PocketIc, user: Principal| {
        let now = ic.get_time().as_nanos_since_unix_epoch() / 1_000_000;
        let caller = Principal::from_text(login_principal(41)).unwrap();
        let mut create = CreateAccount {
            device: a.clone(),
            op_id: Hash::new([90; 32]),
            expires_at: now + 5 * MINUTE,
            proof: Ed25519Signature::new([0; 64]),
            admission: None,
            root_op_id: None,
        };
        create.proof = Ed25519Signature::new(dmsg_client::crypto::sign(
            &a_keys.signing,
            dmsg_protocol::digest(
                "dmsg/create-account/v1",
                &(
                    user,
                    caller,
                    &create.device,
                    create.op_id,
                    create.expires_at,
                ),
            )
            .as_slice(),
        ));
        let reply = ic
            .update_call(
                user,
                caller,
                "create_account",
                candid::encode_args((create,)).unwrap(),
            )
            .unwrap();
        let account: Result<AccountId> = candid::decode_one(&reply).unwrap();
        let account = account.unwrap();
        let mut policy = AccountMutation {
            account_id: account,
            expected_version: 0,
            command: AccountCommand::SetRecoveryPolicy {
                enabled: true,
                delay_ms: DEFAULT_RECOVERY_DELAY_MS,
            },
            approval: Approval {
                device_id: a.device_id,
                security_epoch: 0,
                sequence: 0,
                request_id: Hash::new([92; 32]),
                expires_at: now + 5 * MINUTE,
                signature: Default::default(),
                hardware: None,
            },
        };
        policy.approval.signature = Ed25519Signature::new(dmsg_client::crypto::sign(
            &a_keys.signing,
            dmsg_protocol::approval_message(
                user,
                &account,
                "dmsg/account/v2",
                &(&policy.expected_version, &policy.command),
                &policy.approval,
            )
            .as_slice(),
        ));
        let reply = ic
            .update_call(
                user,
                caller,
                "mutate_account",
                candid::encode_args((policy,)).unwrap(),
            )
            .unwrap();
        let changed: Result<OperationReceipt> = candid::decode_one(&reply).unwrap();
        changed.unwrap();
        let request = RecoveryRequest {
            op_id: Hash::new([91; 32]),
            new_auth: caller,
            device: b.clone(),
            expires_at: at + DAY,
        };
        let proof = serde_bytes::ByteBuf::from(
            dmsg_client::crypto::sign(
                &b_keys.signing,
                dmsg_protocol::recovery_device_message(user, &account, &request).as_slice(),
            )
            .to_vec(),
        );
        let reply = ic
            .update_call(
                user,
                caller,
                "request_recovery",
                candid::encode_args((account, request, proof)).unwrap(),
            )
            .unwrap();
        let begun: Result<()> = candid::decode_one(&reply).unwrap();
        begun.unwrap();
        for name in ["a", "b"] {
            let target = dir
                .join(name)
                .join("local/accounts")
                .join(account.to_string());
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::rename(dir.join(format!("{name}-bootstrap")), target).unwrap();
        }
    };
    support::Deployment::start_with(
        Some(pocket_ic::Time::from_nanos_since_unix_epoch(
            (at - DEFAULT_RECOVERY_DELAY_MS - DAY) * 1_000_000,
        )),
        Some(&mut prepare),
    )
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_login_recovery_restores_cloud_content() {
    let env = Env::launch(
        "login-recovery",
        Options {
            recovery: true,
            proxies: true,
            ..Options::default()
        },
    );
    let (a, b, http) = (&env.a, &env.b, &env.http);
    assert_eq!(a.login(http, 41).unwrap()["state"], "root_required");
    let account = a.run(&["account", "create"])["account"]
        .as_str()
        .unwrap()
        .to_string();
    a.run(&["vault", "add", "--title", "cloud-kept"]);
    a.run(&["sync"]);
    let input = env.dir.join("recover.txt");
    std::fs::write(&input, b"recover this encrypted cloud backup").unwrap();
    let added = a.run(&["files", "add", input.to_str().unwrap()]);
    let file = added[0]["file"]["id"].as_str().unwrap();
    a.run(&["files", "backup", file]);
    eventually(60, || {
        (a.run(&["files", "show", file])["file"]["status"] == "backed_up").then_some(())
    });
    assert_eq!(a.run(&["stop"])["stopped"], true);
    assert_eq!(b.login(http, 41).unwrap()["state"], "pairing_required");
    let device = b.run(&["status"])["device_id"]
        .as_str()
        .unwrap()
        .to_string();

    let recovery = b.run(&["recovery", "status"]);
    assert_eq!(recovery["ready"], true);
    assert_eq!(recovery["pending"]["this_device"], true);
    // Takeover consumes the request before the root is downloaded. A lost
    // reply must leave an enrolled device able to resume without a new wait.
    let relay_proxy = env.relay_proxy.as_ref().unwrap();
    // Exhaust the safe-read transport's three attempts.
    for _ in 0..3 {
        relay_proxy.lose_next("GET", "/root");
    }
    assert_eq!(b.fail(&["recovery", "complete"]), "NETWORK_UNAVAILABLE");
    assert_eq!(relay_proxy.pending(), 0);
    assert_eq!(b.run(&["status"])["state"], "root_required");
    let interrupted = b.run(&["recovery", "status"]);
    assert_eq!(interrupted["enabled"], true);
    assert_eq!(interrupted["member"], true);
    assert_eq!(interrupted["ready"], false);
    assert!(interrupted["pending"].is_null());
    let recovered = b.run(&["recovery", "complete"]);
    assert_eq!(recovered["state"], "unlocked");
    assert_eq!(recovered["account"], account);
    assert_eq!(b.run(&["status"])["device_id"], device);
    b.run(&["sync"]);
    assert!(titles(b).contains(&"cloud-kept".to_string()));
    let state = b.run(&["account", "show"]);
    assert_eq!(state["root_generation"], 2);
    let backups = b.run(&["files", "cloud", "ls", "--refresh"]);
    let upload = backups[0]["upload_id"].as_str().unwrap();
    b.run(&["files", "cloud", "get", upload]);
    let output = env.dir.join("recovered.txt");
    b.run(&["files", "get", file, "-o", output.to_str().unwrap()]);
    assert_eq!(
        std::fs::read(output).unwrap(),
        b"recover this encrypted cloud backup"
    );
    env.finish();
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_device_succession() {
    let mut env = Env::launch(
        "succession",
        Options {
            wallet: true,
            ..Options::default()
        },
    );
    let http = env.http.clone();
    let (c, _) = env.desktop("c");
    let (a, b, c) = (&env.a, &env.b, &c);
    // A Free account at its limit of two devices.
    assert_eq!(a.login(&http, 41).unwrap()["state"], "no_account");
    let account = a.run(&["account", "create"])["account"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(b.login(&http, 41).unwrap()["state"], "pairing_required");
    let request = b.run(&["device", "pair-request"]);
    assert_eq!(a.approve_pairing(&http, &request)["state"], "done");
    assert_eq!(b.run(&["unlock"])["state"], "unlocked");
    let old = b.run(&["status"])["device_id"]
        .as_str()
        .unwrap()
        .to_string();
    a.run(&["vault", "add", "--title", "kept"]);
    assert_eq!(a.run(&["sync"])["sent"], 1);

    // B's library reaches A directly, at the address A shows.
    let bytes = pattern(3 * 1024 * 1024 + 7, 9);
    let path = env.dir.join("moved.bin");
    std::fs::write(&path, &bytes).unwrap();
    let file = b.run(&["files", "add", path.to_str().unwrap()])[0]["file"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let open = a.run(&["device", "transfer", "receive"]);
    assert_eq!(open["state"], "waiting");
    let address = format!("127.0.0.1:{}", open["port"]);
    let (session, to) = (
        open["session"].as_str().unwrap(),
        open["to"].as_str().unwrap(),
    );
    let export = b.run(&[
        "device",
        "transfer",
        "send",
        session,
        "--to",
        to,
        "--address",
        &address,
    ]);
    assert_eq!(export["type"], "device_transfer");
    assert_eq!(export["state"], "awaiting_user");
    assert!(b.run(&["device", "transfer", "status"]).is_null());
    assert_eq!(b.decide(&http, &export, true).unwrap()["state"], "done");
    let sent = b.run(&[
        "device",
        "transfer",
        "send",
        session,
        "--to",
        to,
        "--address",
        &address,
        "--approval",
        export["id"].as_str().unwrap(),
        "--wait",
    ]);
    assert_eq!(sent["state"], "done", "{sent}");
    assert_eq!(sent["report"]["records"], 2);
    let shown = a.run(&["files", "show", &file]);
    assert_eq!(shown["file"]["sha256"], sha256_hex(&bytes).as_str());
    assert_eq!(a.run(&["device", "transfer", "status"])["state"], "done");

    // The old device created a private wallet. Its initial binding has no
    // device tag; the handover must name it before restricting the old device.
    add_capabilities(b, &http, &["WalletApprove"]);
    let readiness = b
        .rpc(&http, "wallet/readiness", json!({"funding": true}))
        .unwrap();
    let ledger = Principal::from_text(readiness["balance"]["ledger"].as_str().unwrap()).unwrap();
    mint(
        &env.deployment,
        ledger,
        icrc_ledger_types::icrc1::account::Account::from(
            login_principal(41).parse::<Principal>().unwrap(),
        ),
        10_000_000_000,
    );
    let quote = b.run(&["wallet", "quote"]);
    let create = b.run(&[
        "wallet",
        "create",
        quote["quote_id"].as_str().unwrap(),
        "--name",
        "Handover",
    ]);
    assert_eq!(b.decide(&http, &create, true).unwrap()["state"], "done");
    let created = b.run(&["approvals", "show", create["id"].as_str().unwrap()]);
    let wallet = created["detail"]["result"]["wallet"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(b.run(&["wallet", "bindings", &wallet])["bindings"][0]["device"].is_null());
    // A, which stays, created another wallet that B joined. A's creator
    // binding has no device tag either; the handover leaves it alone.
    add_capabilities(a, &http, &["WalletApprove"]);
    let quote = a.run(&["wallet", "quote"]);
    let create = a.run(&[
        "wallet",
        "create",
        quote["quote_id"].as_str().unwrap(),
        "--name",
        "Shared",
    ]);
    assert_eq!(a.decide(&http, &create, true).unwrap()["state"], "done");
    let created = a.run(&["approvals", "show", create["id"].as_str().unwrap()]);
    let shared = created["detail"]["result"]["wallet"]
        .as_str()
        .unwrap()
        .to_string();
    let join = b.run(&["wallet", "join", &shared]);
    assert_eq!(b.decide(&http, &join, true).unwrap()["state"], "done");
    let untagged = |view: &Value| {
        view["bindings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|b| b["device"].is_null())
            .count()
    };
    assert_eq!(untagged(&b.run(&["wallet", "bindings", &shared])), 1);

    // C, new, asks to replace B with B's role and capabilities. These homes
    // keep no hardware keys, so the request carries none.
    assert_eq!(c.login(&http, 41).unwrap()["state"], "pairing_required");
    let request = c.run(&["device", "succession", "request", &old]);
    let (token, new) = (
        request["token"].as_str().unwrap(),
        request["device_id"].as_str().unwrap(),
    );
    assert_eq!(
        (
            request["approval_key"].as_bool(),
            request["cosigner"].as_bool()
        ),
        (Some(false), Some(false))
    );
    // Only B approves it, naming the device C shows.
    assert_eq!(
        a.fail(&["device", "succession", "review", token]),
        "INTEGRITY_FAILED"
    );
    let review = b.run(&["device", "succession", "review", token]);
    assert_eq!(review["device_id"], new);
    let mut covered: Vec<&str> = review["wallets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["wallet"].as_str().unwrap())
        .collect();
    covered.sort();
    let mut both = [wallet.as_str(), shared.as_str()];
    both.sort();
    assert_eq!(covered, both);
    assert_eq!(
        b.fail(&[
            "device",
            "succession",
            "approve",
            token,
            "--device",
            &"00".repeat(32)
        ]),
        "INVALID_INPUT"
    );
    let preflight = b
        .rpc(
            &http,
            "device/succession_approve",
            json!({"token": token, "device": new, "source": "gui"}),
        )
        .unwrap();
    assert_eq!(preflight["requests"].as_array().unwrap().len(), 1);
    assert_eq!(
        b.decide(&http, &preflight["requests"][0], true).unwrap()["state"],
        "done"
    );
    assert_eq!(
        b.run(&["wallet", "bindings", &wallet])["bindings"][0]["device"],
        old
    );
    assert_eq!(
        b.fail(&["device", "succession", "approve", token, "--device", new]),
        "VERSION_CONFLICT"
    );
    // Wallet authorization advanced the account version; the successor's
    // proof binds that version, so it must issue a fresh request.
    let request = c.run(&["device", "succession", "request", &old]);
    let (token, new, id) = (
        request["token"].as_str().unwrap(),
        request["device_id"].as_str().unwrap(),
        request["id"].as_str().unwrap(),
    );
    let approval = b.run(&["device", "succession", "approve", token, "--device", new]);
    assert_eq!(
        (approval["type"].as_str(), approval["risk"].as_str()),
        (Some("device_pair"), Some("high"))
    );
    assert_eq!(approval["detail"]["succession"], true);
    assert_eq!(b.decide(&http, &approval, true).unwrap()["state"], "done");

    // C joins beyond the limit and reads the account's content.
    let status = c.run(&["unlock"]);
    assert_eq!(status["state"], "unlocked");
    assert_eq!(status["account"], account.as_str());
    c.run(&["sync"]);
    assert_eq!(titles(c), vec!["kept".to_string()]);
    let active = |device: &Desktop| {
        device
            .run(&["device", "list"])
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["revoked_at"].is_null())
            .count()
    };
    assert_eq!(active(a), 3);

    // B approves nothing beyond the handover.
    let a_id = a.run(&["status"])["device_id"]
        .as_str()
        .unwrap()
        .to_string();
    let revoke = b.run(&["device", "revoke", &a_id]);
    assert_eq!(b.decide(&http, &revoke, true), Err("FORBIDDEN".into()));

    // Each side settles its steps; revoking B waits for the rest.
    let steps = |device: &Desktop| {
        // Both graphical apps refresh the list, not the CLI-only status.
        let list = device.run(&["device", "succession", "list"]);
        let status = list
            .as_array()
            .unwrap()
            .iter()
            .find(|task| task["id"] == id)
            .unwrap();
        status["available"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(steps(b), ["approval_key", "cosigners", "content"]);
    for step in ["approval_key", "cosigners"] {
        b.run(&["device", "succession", "run", id, step]);
    }
    assert_eq!(steps(c), ["approval_key", "cosigners", "content"]);
    assert_eq!(
        c.fail(&["device", "succession", "run", id, "revoke"]),
        "FORBIDDEN"
    );
    for step in ["approval_key", "cosigners"] {
        c.run(&["device", "succession", "run", id, step]);
    }
    // A step asks once per wallet.
    let requests = |step: &str| {
        let made = c
            .rpc(
                &http,
                "device/succession_run",
                json!({"id": id, "step": step, "source": "cli"}),
            )
            .unwrap();
        made["requests"].as_array().unwrap().clone()
    };
    let joins = requests("wallets");
    assert_eq!(joins.len(), 2);
    for join in &joins {
        assert_eq!(join["detail"]["replaces"], json!([]));
        assert_eq!(c.decide(&http, join, true).unwrap()["state"], "done");
    }
    c.run(&["device", "succession", "run", id, "wallets"]);
    // Both devices can still read a private plan while L1 needs the old key.
    for w in [&wallet, &shared] {
        assert_eq!(b.run(&["wallet", "bindings", w])["bound"], true);
        assert_eq!(c.run(&["wallet", "bindings", w])["bound"], true);
    }
    // B's library moves to C, found with Bonjour; the transfer settles the
    // content step on both.
    let open = c.run(&["device", "transfer", "receive", "--succession", id]);
    let session = open["session"].as_str().unwrap();
    let export = b.run(&["device", "transfer", "send", session, "--succession", id]);
    assert_eq!(b.decide(&http, &export, true).unwrap()["state"], "done");
    let sent = b.run(&[
        "device",
        "transfer",
        "send",
        session,
        "--succession",
        id,
        "--approval",
        export["id"].as_str().unwrap(),
        "--wait",
    ]);
    assert_eq!(sent["state"], "done", "{sent}");
    let received = eventually(30, || {
        let view = c.run(&["device", "transfer", "status"]);
        (view["state"] == "done").then_some(view)
    });
    assert_eq!(received["report"]["peer"], old.as_str());
    let out = env.dir.join("moved.out");
    c.run(&["files", "get", &file, "-o", out.to_str().unwrap()]);
    assert_eq!(std::fs::read(&out).unwrap(), bytes);
    assert!(!steps(b).contains(&"content".to_string()));
    c.run(&["device", "succession", "skip", id, "native_addresses"]);
    assert_eq!(steps(c), ["revoke"]);
    // B's bindings retire from both wallets; A's untagged one stays.
    let retire = requests("revoke");
    assert_eq!(retire.len(), 2);
    for request in &retire {
        assert_eq!(request["detail"]["replaces"], json!([old]));
        assert_eq!(c.decide(&http, request, true).unwrap()["state"], "done");
    }
    for w in [&wallet, &shared] {
        assert_eq!(b.fail(&["wallet", "show", w]), "FORBIDDEN");
    }
    let kept = c.run(&["wallet", "bindings", &shared]);
    assert_eq!(kept["bindings"].as_array().unwrap().len(), 2);
    assert_eq!(untagged(&kept), 1);
    let revoke = c.run(&["device", "succession", "run", id, "revoke"]);
    assert_eq!(revoke["type"], "device_revoke");
    assert_eq!(c.decide(&http, &revoke, true).unwrap()["state"], "done");
    let done = c.run(&["device", "succession", "status", id]);
    assert!(
        done["steps"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["settled"] == true)
    );
    assert_eq!(done["steps"][3]["evidence"]["records"], 2);
    assert_eq!(active(a), 2);
    // C keeps the completed handover and the cancelled, superseded draft.
    let listed = c.run(&["device", "succession", "list"]);
    let listed = listed.as_array().unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(
        listed
            .iter()
            .filter(|task| task["cancelled_at"].is_null())
            .count(),
        1
    );
    let old_draft = listed
        .iter()
        .find(|task| !task["cancelled_at"].is_null())
        .unwrap();
    assert!(old_draft["available"].as_array().unwrap().is_empty());
    assert!(
        old_draft["steps"]
            .as_array()
            .unwrap()
            .iter()
            .all(|step| step["settled"] == false)
    );
    env.finish();
}

/// Deterministic bytes of a given length.
/// Copy `from` to `to`, directories whole.
fn copy_tree(from: &Path, to: &Path) {
    if from.is_dir() {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            copy_tree(&entry.path(), &to.join(entry.file_name()));
        }
    } else {
        std::fs::copy(from, to).unwrap();
    }
}

#[test]
#[ignore]
fn desktop_moved_copy_succession() {
    let mut env = Env::launch(
        "moved",
        Options {
            wallet: true,
            ..Options::default()
        },
    );
    let http = env.http.clone();
    let (c, _) = env.desktop("c");
    let (a, b, c) = (&env.a, &env.b, &c);
    // A Free account at its limit of two devices; B keeps a file.
    assert_eq!(a.login(&http, 41).unwrap()["state"], "no_account");
    let account = a.run(&["account", "create"])["account"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(b.login(&http, 41).unwrap()["state"], "pairing_required");
    let request = b.run(&["device", "pair-request"]);
    assert_eq!(a.approve_pairing(&http, &request)["state"], "done");
    assert_eq!(b.run(&["unlock"])["state"], "unlocked");
    let old = b.run(&["status"])["device_id"]
        .as_str()
        .unwrap()
        .to_string();
    let bytes = pattern(2 * 1024 * 1024 + 11, 5);
    let path = env.dir.join("kept.bin");
    std::fs::write(&path, &bytes).unwrap();
    let file = b.run(&["files", "add", path.to_str().unwrap()])[0]["file"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    // B created a wallet: its creator binding has no device tag.
    add_capabilities(b, &http, &["WalletApprove"]);
    let readiness = b
        .rpc(&http, "wallet/readiness", json!({"funding": true}))
        .unwrap();
    let ledger = Principal::from_text(readiness["balance"]["ledger"].as_str().unwrap()).unwrap();
    mint(
        &env.deployment,
        ledger,
        icrc_ledger_types::icrc1::account::Account::from(
            login_principal(41).parse::<Principal>().unwrap(),
        ),
        10_000_000_000,
    );
    let quote = b.run(&["wallet", "quote"]);
    let create = b.run(&[
        "wallet",
        "create",
        quote["quote_id"].as_str().unwrap(),
        "--name",
        "Moved",
    ]);
    assert_eq!(b.decide(&http, &create, true).unwrap()["state"], "done");
    let created = b.run(&["approvals", "show", create["id"].as_str().unwrap()]);
    let wallet = created["detail"]["result"]["wallet"]
        .as_str()
        .unwrap()
        .to_string();

    // B's workspace arrives on C as a migration leaves it, set aside.
    b.run(&["stop"]);
    let id = format!("{account}-{}", &old[..8]);
    let copy = c.home.join("local/moved").join(&id);
    copy_tree(&b.home.join("local/accounts").join(&account), &copy);
    std::fs::write(
        copy.join("moved.json"),
        json!({"id": id, "account": account, "device_id": old, "moved_at": 1, "reason": "anchor"})
            .to_string(),
    )
    .unwrap();
    assert_eq!(c.login(&http, 41).unwrap()["state"], "pairing_required");
    assert_eq!(c.run(&["device", "moved", "list"])[0]["id"], id.as_str());

    // The copy's device approves C as its successor, through C's approval
    // center; C then joins beyond the limit.
    let approval = c.run(&["device", "moved", "approve-successor", &id]);
    assert_eq!(
        (approval["type"].as_str(), approval["risk"].as_str()),
        (Some("device_pair"), Some("high")),
        "{approval}"
    );
    assert_eq!(approval["detail"]["moved"], id.as_str());
    let task = approval["succession"].as_str().unwrap().to_string();
    assert_eq!(c.decide(&http, &approval, true).unwrap()["state"], "done");
    assert_eq!(c.run(&["unlock"])["state"], "unlocked");

    // The library imports from the copy and settles the content step.
    let imported = c.run(&["device", "moved", "import", &id, "--succession", &task]);
    assert_eq!(
        (imported["records"].as_u64(), imported["peer"].as_str()),
        (Some(2), Some(old.as_str())),
        "{imported}"
    );
    let out = env.dir.join("kept.out");
    c.run(&["files", "get", &file, "-o", out.to_str().unwrap()]);
    assert_eq!(std::fs::read(&out).unwrap(), bytes);
    assert_eq!(
        c.run(&["device", "moved", "import", &id])["kept"].as_u64(),
        Some(2)
    );

    // C hands over the rest and revokes the copy's device; the copy no
    // longer opens.
    for step in ["approval_key", "cosigners"] {
        c.run(&["device", "succession", "run", &task, step]);
    }
    let join = c.run(&["device", "succession", "run", &task, "wallets"]);
    assert_eq!(c.decide(&http, &join, true).unwrap()["state"], "done");
    c.run(&["device", "succession", "run", &task, "wallets"]);
    c.run(&["device", "succession", "skip", &task, "native_addresses"]);
    // The copy never named its creator binding, which no device ID
    // retires. No other device is bound, so revoking first asks to take
    // over the wallet's bindings.
    let takeover = c.run(&["device", "succession", "run", &task, "revoke"]);
    assert_eq!(
        (
            takeover["type"].as_str(),
            takeover["detail"]["exclusive"].as_bool()
        ),
        (Some("wallet"), Some(true)),
        "{takeover}"
    );
    assert_eq!(c.decide(&http, &takeover, true).unwrap()["state"], "done");
    assert_eq!(
        c.run(&["wallet", "bindings", &wallet])["bindings"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let revoke = c.run(&["device", "succession", "run", &task, "revoke"]);
    assert_eq!(c.decide(&http, &revoke, true).unwrap()["state"], "done");
    let active = a
        .run(&["device", "list"])
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["revoked_at"].is_null())
        .count();
    assert_eq!(active, 2);
    assert_eq!(
        c.fail(&["device", "moved", "import", &id]),
        "DEVICE_NOT_APPROVED"
    );
}

fn pattern(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed;
    (0..len)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 56) as u8
        })
        .collect()
}

/// Every file under `dir`, read whole.
fn files_under(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = vec![];
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files_under(&path));
        } else if path.is_file() {
            found.push((path.clone(), std::fs::read(&path).unwrap()));
        }
    }
    found
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(dmsg_protocol::sha256(bytes).as_slice())
}

fn check_principal_documents(env: &Env, account: &str) {
    let (a, b) = (&env.a, &env.b);
    let mut events = a.app_socket();
    let published_event = |events: &mut AppSocket| loop {
        if let tungstenite::Message::Text(text) = events.read().unwrap() {
            let message: Value = serde_json::from_str(&text).unwrap();
            if message["method"] == "event" && message["params"]["type"] == "profile/changed" {
                break;
            }
        }
    };
    // One PrincipalDocument, committed on chain and independently certified by the directory.
    let principal_file = env.dir.join("principal.json");
    let mut document = a.run(&["profile", "show"]);
    document["name"] = "Desk Top".into();
    document["description"] = "Published on chain".into();
    document["links"] = json!([{"name":"My site","url":"https://example.com/me","rel":"related"}]);
    document["extra"] =
        json!({"dmsg.link_images":{"https://example.com/me":"https://example.com/logo.png"}});
    std::fs::write(&principal_file, serde_json::to_vec(&document).unwrap()).unwrap();
    assert_eq!(
        a.run(&["profile", "publish", principal_file.to_str().unwrap()])["published"],
        true
    );
    published_event(&mut events);
    assert_eq!(a.run(&["profile", "retry"])["published"], true);
    published_event(&mut events);
    let shown = b.run(&["profile", "show"]);
    assert_eq!(shown["name"], "Desk Top");
    assert_eq!(shown["extra"], document["extra"]);
    assert_eq!(b.run(&["profile", "resolve", account]), shown);
    let png = [&[137u8, 80, 78, 71, 13, 10, 26, 10][..], &[7u8; 200]].concat();
    let picture = env.dir.join("avatar.png");
    std::fs::write(&picture, &png).unwrap();
    let url = a.run(&["profile", "avatar", picture.to_str().unwrap()]);
    assert!(url.is_string());
    assert_eq!(
        a.run(&["profile", "show"]),
        shown,
        "uploading does not publish or overwrite a draft"
    );
    assert_eq!(
        a.run(&["profile", "avatar", picture.to_str().unwrap()]),
        url
    );
    let public = url.as_str().unwrap();
    assert!(public.contains(&format!("/avatars/{account}/")));
    let upload = public.rsplit('/').next().unwrap();
    let image = b
        .rpc(
            &env.http,
            "profile/avatar_image",
            json!({"avatar_url":public}),
        )
        .unwrap();
    assert_eq!(
        image["url"],
        format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&png)
        )
    );
    let transport = format!("{}/avatars/{account}/{upload}", env.relay);
    let served = env.http.get(&transport).send().unwrap();
    assert_eq!(served.bytes().unwrap().as_ref(), &png[..]);
    document = shown;
    document["avatar_url"] = url.clone();
    std::fs::write(&principal_file, serde_json::to_vec(&document).unwrap()).unwrap();
    assert_eq!(
        a.run(&["profile", "publish", principal_file.to_str().unwrap()])["published"],
        true
    );
    assert_eq!(b.run(&["profile", "resolve", account])["avatar_url"], url);
    let gif = env.dir.join("avatar.gif");
    std::fs::write(&gif, b"GIF89a-not-an-avatar").unwrap();
    assert_eq!(
        a.fail(&["profile", "avatar", gif.to_str().unwrap()]),
        "INVALID_INPUT"
    );
    // Immutable avatar bytes remain public; removing a document reference does not delete them.
    document = a.run(&["profile", "show"]);
    document.as_object_mut().unwrap().remove("avatar_url");
    std::fs::write(&principal_file, serde_json::to_vec(&document).unwrap()).unwrap();
    assert_eq!(
        a.run(&["profile", "publish", principal_file.to_str().unwrap()])["published"],
        true
    );
    assert!(b.run(&["profile", "resolve", account])["avatar_url"].is_null());
    assert_eq!(env.http.get(&transport).send().unwrap().status(), 200);
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn mobile_ii_setup_recovers_interrupted_registration_in_one_call() {
    use dmsg_client::{Client, testing};
    use dmsg_mobile::MobileEngine;
    let env = Env::launch(
        "mobile-ii-setup",
        Options {
            proxies: true,
            ..Options::default()
        },
    );
    let ic = env.ic_proxy.as_ref().unwrap();
    let mut config = testing::config(false);
    config.ic_host = ic.origin.clone();
    config.root_key = Some(hex::decode(&env.deployment.root_key_hex).unwrap());
    config.handle = env.deployment.handle;
    config.relay = env.relay.clone();
    let account_count = || {
        let reply = env
            .deployment
            .ic
            .query_call(
                env.deployment.user,
                Principal::anonymous(),
                "user_stats",
                candid::encode_args(()).unwrap(),
            )
            .unwrap();
        candid::decode_one::<dmsg_types::user::UserStats>(&reply)
            .unwrap()
            .accounts
    };
    let before = account_count();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let sign_in = async |seed: u8, device: &str| {
        let client = Client::open(config.clone(), &env.dir.join(device), None).unwrap();
        let phone =
            MobileEngine::integration_fixture(client, env.dir.join(format!("staging-{device}")));
        let start = phone.begin_login().await.unwrap();
        let (_, fragment) = start.url.split_once('#').unwrap();
        let request = decode_request(&URL_SAFE_NO_PAD.decode(fragment).unwrap()).unwrap();
        let callback = format!(
            "{}#{}",
            request.next_url,
            URL_SAFE_NO_PAD.encode(login_callback(&request, seed))
        );
        let signed_in = phone.complete_login(callback).await.unwrap();
        assert_eq!(signed_in.state, "no_account");
        (phone, signed_in)
    };
    rt.block_on(async {
        let (phone, signed_in) = sign_in(62, "phone-62").await;
        // Discovery exhausts its transport retries. The next attempt reaches
        // create_account, but the home commits it before the reply is lost.
        for _ in 0..3 {
            ic.lose_next("IC_QUERY", "my_account");
        }
        ic.lose_next("POST", &format!("/canister/{}/call", env.deployment.user));
        let state = phone
            .scoped(signed_in.generation)
            .unwrap()
            .initialize_account()
            .await
            .unwrap();
        assert_eq!(state.state, "unlocked");
        assert_eq!(state.device_id, signed_in.device_id);
        assert_eq!(ic.pending(), 0);
        let again = phone
            .scoped(state.generation)
            .unwrap()
            .initialize_account()
            .await
            .unwrap();
        assert_eq!(again.account, state.account);
        assert_eq!(again.device_id, state.device_id);
        let devices = phone
            .scoped(again.generation)
            .unwrap()
            .devices()
            .await
            .unwrap();
        let account: Value = serde_json::from_str(&devices.json).unwrap();
        assert_eq!(account["root_generation"], 1);
        assert_eq!(account["devices"].as_array().unwrap().len(), 1);
        phone.shutdown().await.unwrap();
    });
    assert_eq!(account_count(), before + 1);
    rt.block_on(async {
        let (phone, signed_in) = sign_in(63, "phone-63").await;
        // A longer outage outlasts all three setup attempts. The UI must
        // still recognize this registration when the person next taps setup.
        for _ in 0..9 {
            ic.lose_next("IC_QUERY", "unlock_secret");
        }
        let active = phone.scoped(signed_in.generation).unwrap();
        let result = active.initialize_account().await;
        assert!(matches!(result, Err(dmsg_mobile::MobileError::Failure { code }) if code == "NETWORK_UNAVAILABLE"));
        assert_eq!(ic.pending(), 0);
        let pending = phone.session_state().await.unwrap();
        assert_eq!(pending.state, "no_account");
        assert!(pending.setup_pending);
        let relay = env.relay_proxy.as_ref().unwrap();
        relay.lose_next("POST", "/uploads/inline");
        ic.lose_root_commit();
        let done = phone
            .scoped(pending.generation)
            .unwrap()
            .initialize_account()
            .await
            .unwrap();
        assert_eq!(done.state, "unlocked");
        assert_eq!(done.device_id, signed_in.device_id);
        assert!(!done.setup_pending);
        assert_eq!(relay.pending(), 0);
        assert!(!ic.root_commit.load(std::sync::atomic::Ordering::SeqCst));
        phone.shutdown().await.unwrap();
    });
    assert_eq!(account_count(), before + 2);

    let (late, late_login) = rt.block_on(sign_in(64, "late"));
    rt.block_on(async {
        // Both devices saw no account before either started registration.
        let (first, first_login) = sign_in(64, "first").await;
        let (second, second_login) = sign_in(64, "second").await;
        let left = first.scoped(first_login.generation).unwrap();
        let right = second.scoped(second_login.generation).unwrap();
        let (a, b) = tokio::join!(left.initialize_account(), right.initialize_account());
        let (owner, other, refusal) = match (a, b) {
            (Ok(owner), Err(error)) => (owner, &second, error),
            (Err(error), Ok(owner)) => (owner, &first, error),
            (a, b) => panic!(
                "expected one registration to win, got {:?} and {:?}",
                a.err(),
                b.err()
            ),
        };
        assert_eq!(owner.state, "unlocked");
        let waiting = other.session_state().await.unwrap();
        assert_eq!(waiting.state, "pairing_required");
        assert!(!waiting.setup_pending);
        assert_ne!(waiting.device_id, owner.device_id);
        assert!(matches!(refusal, dmsg_mobile::MobileError::Failure { code }
            if code == "DEVICE_NOT_APPROVED" || code == "IDEMPOTENCY_CONFLICT"));
        first.shutdown().await.unwrap();
        second.shutdown().await.unwrap();
    });
    assert_eq!(account_count(), before + 3);

    let reply = env
        .deployment
        .ic
        .update_call(
            env.deployment.handle,
            env.deployment.peer,
            "admin_set_registration_homes",
            candid::encode_one(Vec::<Principal>::new()).unwrap(),
        )
        .unwrap();
    candid::decode_one::<dmsg_types::Result<()>>(&reply)
        .unwrap()
        .unwrap();
    rt.block_on(async {
        // This login predates the other device's registration. Closing new
        // registrations must still let discovery redirect it to pairing.
        let result = late.scoped(late_login.generation).unwrap().initialize_account().await;
        assert!(matches!(result, Err(dmsg_mobile::MobileError::Failure { code }) if code == "IDEMPOTENCY_CONFLICT"));
        assert_eq!(late.session_state().await.unwrap().state, "pairing_required");
        late.shutdown().await.unwrap();
    });
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn mobile_ii_setup_with_hardware_binding_recovers_without_relogin() {
    use dmsg_client::{
        Client,
        crypto::Key,
        secure::{Presence, PresenceKey},
        testing::{self, MemoryStorage},
    };
    use dmsg_mobile::MobileEngine;
    use dmsg_types::{Error, Hash};
    use k256::elliptic_curve::zeroize::Zeroizing;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    /// The IC proxy's pending `(method, path)` loss rules.
    type IcRules = Arc<std::sync::Mutex<Vec<(String, String)>>>;

    #[derive(Default)]
    struct PhoneHardware {
        creates: AtomicUsize,
        opens: AtomicUsize,
        fail_open: AtomicBool,
        drop_batches_on_open: AtomicUsize,
        ic_rules: Option<IcRules>,
    }

    impl PresenceKey for PhoneHardware {
        fn presence(&self) -> Option<Presence> {
            Some(Presence::Biometrics)
        }

        fn create(&self, _: bool) -> dmsg_types::Result<(Vec<u8>, Vec<u8>, Zeroizing<Key>)> {
            self.creates.fetch_add(1, Ordering::SeqCst);
            Ok((vec![21], vec![22], Zeroizing::new([23; 32])))
        }

        fn open(
            &self,
            handle: &[u8],
            context: &[u8],
            _: bool,
        ) -> dmsg_types::Result<Zeroizing<Key>> {
            assert_eq!((handle, context), (&[21][..], &[22][..]));
            self.opens.fetch_add(1, Ordering::SeqCst);
            if self.fail_open.load(Ordering::SeqCst) {
                return Err(Error::Forbidden);
            }
            let drops = self.drop_batches_on_open.swap(0, Ordering::SeqCst);
            if drops > 0
                && let Some(rules) = &self.ic_rules
            {
                let mut rules = rules.lock().unwrap();
                for _ in 0..drops {
                    rules.push(("IC_QUERY".into(), "security_snapshot_batch".into()));
                }
            }
            Ok(Zeroizing::new([23; 32]))
        }

        fn biometry_state(&self) -> Option<Hash> {
            Some(Hash::new([24; 32]))
        }

        fn confirm(&self, _: &str) -> dmsg_types::Result<()> {
            Ok(())
        }
    }

    let env = Env::launch(
        "mobile-ii-hardware-setup",
        Options {
            proxies: true,
            ..Options::default()
        },
    );
    let ic = env.ic_proxy.as_ref().unwrap();
    let mut config = testing::config(false);
    config.ic_host = ic.origin.clone();
    config.root_key = Some(hex::decode(&env.deployment.root_key_hex).unwrap());
    config.handle = env.deployment.handle;
    config.relay = env.relay.clone();
    let account_count = || {
        let reply = env
            .deployment
            .ic
            .query_call(
                env.deployment.user,
                Principal::anonymous(),
                "user_stats",
                candid::encode_args(()).unwrap(),
            )
            .unwrap();
        candid::decode_one::<dmsg_types::user::UserStats>(&reply)
            .unwrap()
            .accounts
    };
    let before = account_count();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let sign_in = async |seed: u8, hardware: Arc<PhoneHardware>| {
        let storage = Arc::new(MemoryStorage::default());
        let mut client = Client::open(
            config.clone(),
            &env.dir.join(format!("hw-phone-{seed}")),
            Some(storage),
        )
        .unwrap();
        client.set_presence_key(hardware);
        let phone =
            MobileEngine::integration_fixture(client, env.dir.join(format!("hw-staging-{seed}")));
        let start = phone.begin_login().await.unwrap();
        let (_, fragment) = start.url.split_once('#').unwrap();
        let request = decode_request(&URL_SAFE_NO_PAD.decode(fragment).unwrap()).unwrap();
        let callback = format!(
            "{}#{}",
            request.next_url,
            URL_SAFE_NO_PAD.encode(login_callback(&request, seed))
        );
        let signed_in = phone.complete_login(callback).await.unwrap();
        assert_eq!(signed_in.state, "no_account");
        (phone, signed_in)
    };

    // Scenario A: a transient network failure during finish_setup_login_unlock
    // (after hardware presence already succeeded) retries under SetupRetries
    // without prompting hardware a second time.
    rt.block_on(async {
        let hardware = Arc::new(PhoneHardware {
            drop_batches_on_open: AtomicUsize::new(3),
            ic_rules: Some(ic.rules.clone()),
            ..PhoneHardware::default()
        });
        let (phone, signed_in) = sign_in(67, hardware.clone()).await;
        let result = phone
            .scoped(signed_in.generation)
            .unwrap()
            .initialize_account()
            .await
            .unwrap();
        assert_eq!(result.state, "unlocked");
        assert!(!result.setup_pending);
        assert_eq!(hardware.opens.load(Ordering::SeqCst), 1);
        assert_eq!(ic.pending(), 0);
        phone.shutdown().await.unwrap();
    });
    assert_eq!(account_count(), before + 1);

    // Scenario B: cancelling hardware presence during first binding leaves
    // state == "locked" with setup_pending == true; a second initialize_account
    // resumes directly without repeating II login or creating a second account.
    rt.block_on(async {
        let hardware = Arc::new(PhoneHardware {
            ic_rules: Some(ic.rules.clone()),
            ..PhoneHardware::default()
        });
        hardware.fail_open.store(true, Ordering::SeqCst);
        let (phone, signed_in) = sign_in(68, hardware.clone()).await;
        let cancelled = phone
            .scoped(signed_in.generation)
            .unwrap()
            .initialize_account()
            .await;
        assert!(
            matches!(cancelled, Err(dmsg_mobile::MobileError::Failure { code }) if code == "CANCELLED")
        );
        let pending = phone.session_state().await.unwrap();
        assert_eq!(pending.state, "locked");
        assert!(pending.setup_pending);
        assert!(pending.account.is_some());
        assert_eq!(hardware.opens.load(Ordering::SeqCst), 1);

        // Even if the next attempt hits a persistent network outage during
        // finish_setup_login_unlock, setup stays resumable in locked state.
        hardware.fail_open.store(false, Ordering::SeqCst);
        hardware.drop_batches_on_open.store(9, Ordering::SeqCst);
        let outage = phone
            .scoped(pending.generation)
            .unwrap()
            .initialize_account()
            .await;
        assert!(
            matches!(outage, Err(dmsg_mobile::MobileError::Failure { code }) if code == "NETWORK_UNAVAILABLE")
        );
        assert_eq!(ic.pending(), 0);
        let still_pending = phone.session_state().await.unwrap();
        assert_eq!(still_pending.state, "locked");
        assert!(still_pending.setup_pending);
        assert_eq!(still_pending.account, pending.account);
        assert_eq!(hardware.opens.load(Ordering::SeqCst), 2);

        let done = phone
            .scoped(still_pending.generation)
            .unwrap()
            .initialize_account()
            .await
            .unwrap();
        assert_eq!(done.state, "unlocked");
        assert!(!done.setup_pending);
        assert_eq!(done.account, pending.account);
        assert_eq!(done.device_id, signed_in.device_id);
        assert_eq!(hardware.opens.load(Ordering::SeqCst), 3);
        phone.shutdown().await.unwrap();
    });
    assert_eq!(account_count(), before + 2);
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn mobile_ii_setup_request_budget() {
    use dmsg_client::{
        Client,
        crypto::Key,
        secure::{Presence, PresenceKey},
        testing::{self, MemoryStorage},
    };
    use dmsg_mobile::MobileEngine;
    use dmsg_types::Hash;
    use k256::elliptic_curve::zeroize::Zeroizing;
    use std::sync::Arc;

    struct BudgetHardware;

    impl PresenceKey for BudgetHardware {
        fn presence(&self) -> Option<Presence> {
            Some(Presence::Biometrics)
        }

        fn create(&self, _: bool) -> dmsg_types::Result<(Vec<u8>, Vec<u8>, Zeroizing<Key>)> {
            Ok((vec![31], vec![32], Zeroizing::new([33; 32])))
        }

        fn open(
            &self,
            handle: &[u8],
            context: &[u8],
            _: bool,
        ) -> dmsg_types::Result<Zeroizing<Key>> {
            assert_eq!((handle, context), (&[31][..], &[32][..]));
            Ok(Zeroizing::new([33; 32]))
        }

        fn biometry_state(&self) -> Option<Hash> {
            Some(Hash::new([34; 32]))
        }

        fn confirm(&self, _: &str) -> dmsg_types::Result<()> {
            Ok(())
        }
    }

    let env = Env::launch(
        "mobile-ii-setup-budget",
        Options {
            proxies: true,
            admission: true,
            ..Options::default()
        },
    );
    let ic = env.ic_proxy.as_ref().unwrap();
    let relay = env.relay_proxy.as_ref().unwrap();
    let mut config = testing::config(false);
    config.ic_host = ic.origin.clone();
    config.root_key = Some(hex::decode(&env.deployment.root_key_hex).unwrap());
    config.handle = env.deployment.handle;
    config.relay = env.relay.clone();
    let rt = tokio::runtime::Runtime::new().unwrap();

    let run_case = |seed: u8, hardware: bool| {
        rt.block_on(async {
            let storage = Arc::new(MemoryStorage::default());
            let mut client = Client::open(
                config.clone(),
                &env.dir.join(format!("budget-phone-{seed}")),
                Some(storage),
            )
            .unwrap();
            if hardware {
                client.set_presence_key(Arc::new(BudgetHardware));
            }
            let phone = MobileEngine::integration_fixture(
                client,
                env.dir.join(format!("budget-staging-{seed}")),
            );
            let login = async |generation| {
                let session = phone.scoped(generation).unwrap();
                let start = session.begin_login().await.unwrap();
                let (_, fragment) = start.url.split_once('#').unwrap();
                let request = decode_request(&URL_SAFE_NO_PAD.decode(fragment).unwrap()).unwrap();
                let callback = format!(
                    "{}#{}",
                    request.next_url,
                    URL_SAFE_NO_PAD.encode(login_callback(&request, seed))
                );
                session.complete_login(callback).await.unwrap()
            };
            let signed_in = login(phone.control_generation()).await;
            assert_eq!(signed_in.state, "no_account");

            ic.clear_counts();
            relay.clear_counts();
            let done = phone
                .scoped(signed_in.generation)
                .unwrap()
                .initialize_account()
                .await
                .unwrap();
            assert_eq!(done.state, "unlocked");
            assert!(!done.setup_pending);
            let ic_counts = ic.counts();
            let relay_counts = relay.counts();
            // Allow scheduling jitter while bounding ingress-status polling for two updates.
            assert!(ic_counts.ic_read_states <= 32, "{ic_counts:?}");
            // Verify the inline-uploaded root object passes full sync/export verification.
            phone
                .scoped(done.generation)
                .unwrap()
                .sync(false, dmsg_mobile::OperationToken::new())
                .await
                .unwrap();
            if hardware {
                let locked = phone.lock().await.unwrap();
                ic.clear_counts();
                assert_eq!(login(locked.generation).await.state, "unlocked");
                assert_eq!(ic.counts().ic_queries.get("get_account"), None);
            }
            phone.shutdown().await.unwrap();
            (ic_counts, relay_counts)
        })
    };

    let (hw_ic, hw_relay) = run_case(71, true);
    eprintln!(
        "[budget hardware] ic_queries={} {:?}, ic_calls={} {:?}, read_states={}, relay={} {:?}",
        hw_ic.ic_query_total(),
        hw_ic.ic_queries,
        hw_ic.ic_call_total(),
        hw_ic.ic_calls,
        hw_ic.ic_read_states,
        hw_relay.relay_total(),
        hw_relay.relay,
    );
    assert_eq!(hw_ic.ic_call_total(), 2, "unexpected IC calls: {hw_ic:?}");
    assert_eq!(hw_ic.ic_calls.get("create_account"), Some(&1));
    assert_eq!(hw_ic.ic_calls.get("mutate_account:CommitRoot"), Some(&1));
    assert_eq!(hw_ic.ic_calls.get("mutate_account:ReserveRoot"), None);
    assert_eq!(
        hw_ic.ic_query_total(),
        10,
        "unexpected IC queries: {hw_ic:?}"
    );
    assert_eq!(
        hw_relay.relay_total(),
        2,
        "unexpected relay requests: {hw_relay:?}"
    );
    assert_eq!(
        hw_relay
            .relay
            .get(&("POST".into(), "/v1/account-admission".into())),
        Some(&1)
    );
    assert_eq!(
        hw_relay
            .relay
            .get(&("POST".into(), "/v1/accounts/:account/uploads/inline".into())),
        Some(&1)
    );

    let (plain_ic, plain_relay) = run_case(72, false);
    eprintln!(
        "[budget plain] ic_queries={} {:?}, ic_calls={} {:?}, read_states={}, relay={} {:?}",
        plain_ic.ic_query_total(),
        plain_ic.ic_queries,
        plain_ic.ic_call_total(),
        plain_ic.ic_calls,
        plain_ic.ic_read_states,
        plain_relay.relay_total(),
        plain_relay.relay,
    );
    assert_eq!(
        plain_ic.ic_call_total(),
        2,
        "unexpected IC calls: {plain_ic:?}"
    );
    assert_eq!(plain_ic.ic_calls.get("create_account"), Some(&1));
    assert_eq!(plain_ic.ic_calls.get("mutate_account:CommitRoot"), Some(&1));
    assert_eq!(plain_ic.ic_calls.get("mutate_account:ReserveRoot"), None);
    assert_eq!(
        plain_ic.ic_query_total(),
        7,
        "unexpected IC queries: {plain_ic:?}"
    );
    assert_eq!(
        plain_relay.relay_total(),
        2,
        "unexpected relay requests: {plain_relay:?}"
    );
    assert_eq!(
        plain_relay
            .relay
            .get(&("POST".into(), "/v1/account-admission".into())),
        Some(&1)
    );
    assert_eq!(
        plain_relay
            .relay
            .get(&("POST".into(), "/v1/accounts/:account/uploads/inline".into())),
        Some(&1)
    );
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn account_setup_compatibility_matrix() {
    use dmsg_client::{
        Client,
        testing::{self, MemoryStorage},
        workspace::Workspace,
    };
    use dmsg_mobile::MobileEngine;
    use dmsg_types::{
        AccountId, Ed25519Signature, Hash, MINUTE, OpId,
        user::{AccountInfo, AdmissionTicket, ControllerRole, DeviceInput},
    };
    use std::sync::Arc;

    let env = Env::launch(
        "setup-compat-matrix",
        Options {
            proxies: true,
            ..Options::default()
        },
    );
    let ic = env.ic_proxy.as_ref().unwrap();
    let relay = env.relay_proxy.as_ref().unwrap();
    let mut config = testing::config(false);
    config.ic_host = ic.origin.clone();
    config.root_key = Some(hex::decode(&env.deployment.root_key_hex).unwrap());
    config.handle = env.deployment.handle;
    config.relay = env.relay.clone();
    let rt = tokio::runtime::Runtime::new().unwrap();

    // Combination 2: new client + old relay (404 on /uploads/inline) + new canister.
    rt.block_on(async {
        relay.reject_not_found("POST", "/uploads/inline");
        let storage = Arc::new(MemoryStorage::default());
        let client = Client::open(
            config.clone(),
            &env.dir.join("compat-old-relay"),
            Some(storage),
        )
        .unwrap();
        let phone =
            MobileEngine::integration_fixture(client, env.dir.join("compat-old-relay-staging"));
        let start = phone.begin_login().await.unwrap();
        let (_, fragment) = start.url.split_once('#').unwrap();
        let request = decode_request(&URL_SAFE_NO_PAD.decode(fragment).unwrap()).unwrap();
        let callback = format!(
            "{}#{}",
            request.next_url,
            URL_SAFE_NO_PAD.encode(login_callback(&request, 73))
        );
        let signed_in = phone.complete_login(callback).await.unwrap();
        assert_eq!(signed_in.state, "no_account");

        ic.clear_counts();
        relay.clear_counts();
        let done = phone
            .scoped(signed_in.generation)
            .unwrap()
            .initialize_account()
            .await
            .unwrap();
        assert_eq!(done.state, "unlocked");
        assert!(!done.setup_pending);
        let ic_counts = ic.counts();
        let relay_counts = relay.counts();
        assert_eq!(ic_counts.ic_call_total(), 2, "{ic_counts:?}");
        assert_eq!(ic_counts.ic_calls.get("mutate_account:ReserveRoot"), None);
        assert_eq!(
            relay_counts
                .relay
                .get(&("POST".into(), "/v1/accounts/:account/uploads/inline".into())),
            Some(&1),
            "{relay_counts:?}"
        );
        assert_eq!(
            relay_counts
                .relay
                .get(&("POST".into(), "/v1/security/evidence".into())),
            Some(&1),
            "{relay_counts:?}"
        );
        assert_eq!(
            relay_counts
                .relay
                .get(&("POST".into(), "/v1/accounts/:account/uploads".into())),
            Some(&1),
            "{relay_counts:?}"
        );
        assert_eq!(
            relay_counts.relay.get(&(
                "POST".into(),
                "/v1/accounts/:account/uploads/finalize".into()
            )),
            Some(&1),
            "{relay_counts:?}"
        );
        relay.clear_not_found();
        phone
            .scoped(done.generation)
            .unwrap()
            .sync(false, dmsg_mobile::OperationToken::new())
            .await
            .unwrap();
        phone.shutdown().await.unwrap();
    });

    // Combination 4: old client wire format (CreateAccount without root_op_id,
    // ReserveRoot, independent /v1/security/evidence, three-step upload, CommitRoot)
    // against new relay + new canister.
    #[derive(candid::CandidType)]
    struct LegacyCreateAccount {
        device: DeviceInput,
        op_id: OpId,
        expires_at: u64,
        proof: Ed25519Signature,
        admission: Option<AdmissionTicket>,
    }

    let ws_dir = env.dir.join("compat-old-client");
    let storage = Arc::new(MemoryStorage::default());
    rt.block_on(async {
        let client = Client::open(config.clone(), &ws_dir, Some(storage.clone())).unwrap();
        let phone =
            MobileEngine::integration_fixture(client, env.dir.join("compat-old-client-staging-1"));
        let start = phone.begin_login().await.unwrap();
        let (_, fragment) = start.url.split_once('#').unwrap();
        let request = decode_request(&URL_SAFE_NO_PAD.decode(fragment).unwrap()).unwrap();
        let callback = format!(
            "{}#{}",
            request.next_url,
            URL_SAFE_NO_PAD.encode(login_callback(&request, 74))
        );
        let signed_in = phone.complete_login(callback).await.unwrap();
        assert_eq!(signed_in.state, "no_account");
        phone.shutdown().await.unwrap();
    });
    let caller = Principal::from_text(login_principal(74)).unwrap();
    let ws = Workspace::open(
        &ws_dir
            .join("logins")
            .join(caller.to_text())
            .join("workspace.sqlite"),
        &config.environment,
        now_ms(),
    )
    .unwrap();
    let keys = ws.unlock_provisional().unwrap();
    let device = ws.device_input(ControllerRole::Administrator);
    drop(ws);

    let now = env.deployment.ic.get_time().as_nanos_since_unix_epoch() / 1_000_000;
    let op_id = Hash::new([74; 32]);
    let expires_at = now + 5 * MINUTE;
    let proof = Ed25519Signature::new(dmsg_client::crypto::sign(
        &keys.signing,
        dmsg_protocol::digest(
            "dmsg/create-account/v1",
            &(env.deployment.user, caller, &device, op_id, expires_at),
        )
        .as_slice(),
    ));
    let reply = env
        .deployment
        .ic
        .update_call(
            env.deployment.user,
            caller,
            "create_account",
            candid::encode_args((LegacyCreateAccount {
                device,
                op_id,
                expires_at,
                proof,
                admission: None,
            },))
            .unwrap(),
        )
        .unwrap();
    let account_id = candid::decode_one::<dmsg_types::Result<AccountId>>(&reply)
        .unwrap()
        .unwrap();
    let info_reply = env
        .deployment
        .ic
        .query_call(
            env.deployment.user,
            caller,
            "get_account",
            candid::encode_args((account_id,)).unwrap(),
        )
        .unwrap();
    let before = candid::decode_one::<dmsg_types::Result<AccountInfo>>(&info_reply)
        .unwrap()
        .unwrap();
    assert!(before.root_slot.is_none());
    assert_eq!(before.account_version, 0);

    // Force three-step upload so the new relay exercises independent evidence
    // + reserve/chunks/finalize alongside ReserveRoot + CommitRoot on the new canister.
    relay.reject_not_found("POST", "/uploads/inline");
    ic.clear_counts();
    relay.clear_counts();
    rt.block_on(async {
        let client = Client::open(config.clone(), &ws_dir, Some(storage)).unwrap();
        let phone =
            MobileEngine::integration_fixture(client, env.dir.join("compat-old-client-staging-2"));
        let start = phone.begin_login().await.unwrap();
        let (_, fragment) = start.url.split_once('#').unwrap();
        let request = decode_request(&URL_SAFE_NO_PAD.decode(fragment).unwrap()).unwrap();
        let callback = format!(
            "{}#{}",
            request.next_url,
            URL_SAFE_NO_PAD.encode(login_callback(&request, 74))
        );
        let signed_in = phone.complete_login(callback).await.unwrap();
        assert_eq!(signed_in.state, "root_required");
        let done = phone
            .scoped(signed_in.generation)
            .unwrap()
            .initialize_account()
            .await
            .unwrap();
        assert_eq!(done.state, "unlocked");
        assert!(!done.setup_pending);
        let ic_counts = ic.counts();
        let relay_counts = relay.counts();
        assert_eq!(
            ic_counts.ic_calls.get("mutate_account:ReserveRoot"),
            Some(&1)
        );
        assert_eq!(
            ic_counts.ic_calls.get("mutate_account:CommitRoot"),
            Some(&1)
        );
        assert_eq!(
            relay_counts
                .relay
                .get(&("POST".into(), "/v1/security/evidence".into())),
            Some(&1)
        );
        assert_eq!(
            relay_counts
                .relay
                .get(&("POST".into(), "/v1/accounts/:account/uploads".into())),
            Some(&1)
        );
        assert_eq!(
            relay_counts.relay.get(&(
                "POST".into(),
                "/v1/accounts/:account/uploads/finalize".into()
            )),
            Some(&1)
        );
        relay.clear_not_found();
        phone
            .scoped(done.generation)
            .unwrap()
            .sync(false, dmsg_mobile::OperationToken::new())
            .await
            .unwrap();
        phone.shutdown().await.unwrap();
    });
    let after_reply = env
        .deployment
        .ic
        .query_call(
            env.deployment.user,
            caller,
            "get_account",
            candid::encode_args((account_id,)).unwrap(),
        )
        .unwrap();
    let after = candid::decode_one::<dmsg_types::Result<AccountInfo>>(&after_reply)
        .unwrap()
        .unwrap();
    // ReserveRoot + CommitRoot (=2) plus background SetDevicePqKey + SetDevicePqSigningKey (=4)
    // during sync, while first-time PQ enrollment preserves security_epoch (=0).
    assert_eq!(after.account_version, 4);
    assert_eq!(after.security_epoch, 0);
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC, private relay (DMSG_CLOUD_DIR) and DMSG_PRE_RESERVE_USER_WASM"]
fn account_setup_with_old_user_canister() {
    use dmsg_client::{
        Client,
        testing::{self, MemoryStorage},
    };
    use dmsg_mobile::MobileEngine;
    use std::sync::Arc;

    let wasm = std::env::var_os("DMSG_PRE_RESERVE_USER_WASM")
        .expect("build the pre-reserve user Wasm and set DMSG_PRE_RESERVE_USER_WASM");
    let env = Env::launch(
        "setup-old-user-canister",
        Options {
            proxies: true,
            admission: true,
            user_wasm: Some(PathBuf::from(wasm)),
            ..Options::default()
        },
    );
    let ic = env.ic_proxy.as_ref().unwrap();
    let relay = env.relay_proxy.as_ref().unwrap();
    let mut config = testing::config(false);
    config.ic_host = ic.origin.clone();
    config.root_key = Some(hex::decode(&env.deployment.root_key_hex).unwrap());
    config.handle = env.deployment.handle;
    config.relay = env.relay.clone();
    let rt = tokio::runtime::Runtime::new().unwrap();

    // Combination 3: new client + new relay + old dmsg_user canister (ignores root_op_id).
    rt.block_on(async {
        let storage = Arc::new(MemoryStorage::default());
        let client = Client::open(
            config.clone(),
            &env.dir.join("compat-old-canister"),
            Some(storage),
        )
        .unwrap();
        let phone =
            MobileEngine::integration_fixture(client, env.dir.join("compat-old-canister-staging"));
        let start = phone.begin_login().await.unwrap();
        let (_, fragment) = start.url.split_once('#').unwrap();
        let request = decode_request(&URL_SAFE_NO_PAD.decode(fragment).unwrap()).unwrap();
        let callback = format!(
            "{}#{}",
            request.next_url,
            URL_SAFE_NO_PAD.encode(login_callback(&request, 75))
        );
        let signed_in = phone.complete_login(callback).await.unwrap();
        assert_eq!(signed_in.state, "no_account");

        ic.clear_counts();
        relay.clear_counts();
        let done = phone
            .scoped(signed_in.generation)
            .unwrap()
            .initialize_account()
            .await
            .unwrap();
        assert_eq!(done.state, "unlocked");
        assert!(!done.setup_pending);
        let ic_counts = ic.counts();
        let relay_counts = relay.counts();
        assert_eq!(ic_counts.ic_call_total(), 3, "{ic_counts:?}");
        assert_eq!(ic_counts.ic_calls.get("create_account"), Some(&1));
        assert_eq!(
            ic_counts.ic_calls.get("mutate_account:ReserveRoot"),
            Some(&1)
        );
        assert_eq!(
            ic_counts.ic_calls.get("mutate_account:CommitRoot"),
            Some(&1)
        );
        assert_eq!(relay_counts.relay_total(), 2, "{relay_counts:?}");
        assert_eq!(
            relay_counts
                .relay
                .get(&("POST".into(), "/v1/account-admission".into())),
            Some(&1)
        );
        assert_eq!(
            relay_counts
                .relay
                .get(&("POST".into(), "/v1/accounts/:account/uploads/inline".into())),
            Some(&1)
        );
        phone
            .scoped(done.generation)
            .unwrap()
            .sync(false, dmsg_mobile::OperationToken::new())
            .await
            .unwrap();
        phone.shutdown().await.unwrap();
    });
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_initial_root_setup_retries_without_replacing_the_account() {
    let mut env = Env::launch(
        "initial-root-setup",
        Options {
            proxies: true,
            ..Options::default()
        },
    );
    // A definitive expiry renews only the upload. A second refusal stops
    // the bounded retry, and the saved replacement resumes after restart.
    let (expired, daemon) = env.desktop("expired-setup");
    assert_eq!(expired.login(&env.http, 53).unwrap()["state"], "no_account");
    {
        let mut uploads = env.relay_proxy.as_ref().unwrap().uploads.lock().unwrap();
        uploads.recording = true;
        uploads.expired = 2;
    }
    assert_eq!(expired.fail(&["account", "create"]), "RESULT_EXPIRED");
    let pending = expired.run(&["status"]);
    assert_eq!(pending["state"], "root_required");
    assert_eq!(pending["setup_pending"], true);
    let before = expired.run(&["account", "show"]);
    assert_eq!(before["root_generation"], 0);
    {
        let uploads = env.relay_proxy.as_ref().unwrap().uploads.lock().unwrap();
        assert_eq!(uploads.expired, 0);
        assert_eq!(uploads.plans.len(), 2);
        assert_ne!(uploads.plans[0].upload_id, uploads.plans[1].upload_id);
        for plan in &uploads.plans {
            assert!(plan.expires_at <= now_ms() + dmsg_types::DAY - 5 * dmsg_types::MINUTE);
        }
    }
    env.relaunch(&expired, daemon);
    assert_eq!(
        expired.login(&env.http, 53).unwrap()["state"],
        "root_required"
    );
    let finished = expired.run(&["account", "create"]);
    assert_eq!(finished["account"], pending["account"]);
    assert_eq!(finished["root_generation"], 1);
    assert_eq!(expired.run(&["status"])["state"], "unlocked");
    assert_eq!(expired.run(&["status"])["device_id"], pending["device_id"]);
    assert_eq!(
        expired.run(&["account", "show"])["account_version"].as_u64(),
        before["account_version"].as_u64().map(|v| v + 1)
    );
    {
        let uploads = env.relay_proxy.as_ref().unwrap().uploads.lock().unwrap();
        assert_eq!(uploads.plans.len(), 3);
        assert_eq!(uploads.plans[1], uploads.plans[2]);
        let mut original = uploads.plans[0].clone();
        original.upload_id = uploads.plans[1].upload_id.clone();
        original.expires_at = uploads.plans[1].expires_at;
        assert_eq!(original, uploads.plans[1]);
    }
    let (a, _) = env.desktop("setup");
    let login = a.login(&env.http, 51).unwrap();
    assert_eq!(login["state"], "no_account");
    assert_eq!(
        a.fail(&["legacy", "pair", "--origin", "https://dmsg.net"]),
        "RECOVERY_INCOMPLETE"
    );
    // Lose the inline upload and IC commit replies. The same upload plan and
    // operation receipt must settle inside one RPC.
    let relay = env.relay_proxy.as_ref().unwrap();
    relay.lose_next("POST", "/uploads/inline");
    env.ic_proxy.as_ref().unwrap().lose_root_commit();
    let created = a.run(&["account", "create"]);
    assert_eq!(env.relay_proxy.as_ref().unwrap().pending(), 0);
    assert!(
        !env.ic_proxy
            .as_ref()
            .unwrap()
            .root_commit
            .load(std::sync::atomic::Ordering::SeqCst)
    );
    let status = a.run(&["status"]);
    assert_eq!(status["state"], "unlocked");
    assert_eq!(created["account"], status["account"]);
    assert_eq!(created["root_generation"], 1);
    assert_eq!(status["device_id"], login["device_id"]);
    assert_eq!(status["setup_pending"], false);
    let version = a.run(&["account", "show"])["account_version"].clone();
    assert_eq!(version, 1);
    let note = a.run(&["vault", "add", "--title", "survives setup retry"]);

    // Both a repeated click and a lost successful reply leave the same
    // committed root and its content intact, with no extra account mutation.
    let mut socket = a.app_socket();
    socket
        .send(tungstenite::Message::text(
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "account/create", "params": {}
            })
            .to_string(),
        ))
        .unwrap();
    drop(socket);
    assert_eq!(a.run(&["account", "create"]), created);
    assert_eq!(a.run(&["account", "show"])["account_version"], version);
    assert_eq!(
        a.run(&["vault", "show", note["id"].as_str().unwrap()])["item"]["title"],
        "survives setup retry"
    );
    assert!(
        a.run(&["legacy", "pair", "--origin", "https://dmsg.net"])["link"]
            .as_str()
            .unwrap()
            .starts_with("https://dmsg.net/legacy#pair=")
    );

    // A login on an unapproved device must never bootstrap over this root.
    assert_eq!(
        env.b.login(&env.http, 51).unwrap()["state"],
        "pairing_required"
    );
    assert_eq!(env.b.fail(&["account", "create"]), "IDEMPOTENCY_CONFLICT");
    assert_eq!(a.run(&["account", "show"])["root_generation"], 1);

    // Registration is confirmed but all transport attempts to fetch the
    // unlock secret fail. The next setup attempt must use the saved receipt.
    let (c, _) = env.desktop("registered-setup");
    assert_eq!(c.login(&env.http, 52).unwrap()["state"], "no_account");
    for _ in 0..3 {
        env.ic_proxy
            .as_ref()
            .unwrap()
            .lose_next("IC_QUERY", "unlock_secret");
    }
    let registered = c.run(&["account", "create"]);
    assert_eq!(env.ic_proxy.as_ref().unwrap().pending(), 0);
    let committed = c.run(&["account", "show"]);
    assert_eq!(committed["root_generation"], 1);
    assert_eq!(registered["account"], committed["account"]);
    assert_eq!(committed["account_version"], 1);
    assert_eq!(c.run(&["status"])["state"], "unlocked");
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_principal_documents() {
    let env = Env::start("principal-documents", "background_online = true\n");
    let account = env.pair();
    check_principal_documents(&env, &account);
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_unlock_syncs_in_background_with_periodic_sync_disabled() {
    let env = Env::start("unlock-sync", "sync_interval_minutes = 0\n");
    env.pair();
    let (a, b) = (&env.a, &env.b);
    a.run(&["vault", "add", "--title", "already local"]);
    a.run(&["sync"]);
    b.run(&["sync"]);
    b.run(&["lock"]);
    a.run(&["vault", "add", "--title", "arrived while locked"]);
    a.run(&["sync"]);
    let since = now_ms();
    let started = Instant::now();
    assert_eq!(b.login(&env.http, 41).unwrap()["state"], "unlocked");
    assert!(titles(b).contains(&"already local".to_string()));
    eprintln!(
        "login and cached content visible at {:?}",
        started.elapsed()
    );
    // The second item arrives without a manual sync, although periodic
    // sync is disabled. Failures and completion remain visible in status.
    eventually(30, || {
        let status = b.run(&["status"]);
        (status["syncing"] == false
            && status["last_sync"]["at"]
                .as_u64()
                .is_some_and(|at| at >= since)
            && status["last_sync"]["error"].is_null()
            && titles(b).contains(&"arrived while locked".to_string()))
        .then_some(())
    });
    assert_eq!(b.run(&["sync", "status"])["interval_ms"], 0);
    env.finish();
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_sync_follows_a_root_rotation_while_unlocked() {
    let env = Env::start("sync-rotated-root", "sync_interval_minutes = 0\n");
    env.pair();
    let (a, b) = (&env.a, &env.b);
    b.run(&["sync"]);
    let previous = b.run(&["status"])["root_generation"].as_u64().unwrap();
    b.run(&["vault", "add", "--title", "before rotation"]);

    // A publishes the new commitment while B has an unsent draft and cached security.
    let request = a.run(&["account", "recovery", "on", "--days", "2"]);
    assert_eq!(
        a.decide(&env.http, &request, true).unwrap()["state"],
        "done"
    );
    a.run(&["sync"]);
    assert_eq!(b.run(&["status"])["root_generation"], previous);
    assert_eq!(b.run(&["sync"])["sent"], 1);

    a.run(&["vault", "add", "--title", "after rotation"]);
    a.run(&["sync"]);

    b.run(&["sync"]);
    let status = b.run(&["status"]);
    assert_eq!(status["root_generation"], previous + 1);
    assert_eq!(status["pending_sync"], 0);
    assert!(status["last_sync"]["error"].is_null());
    let visible = titles(b);
    assert!(visible.iter().any(|title| title == "before rotation"));
    assert!(visible.iter().any(|title| title == "after rotation"));
    assert!(titles(a).iter().any(|title| title == "before rotation"));
    env.finish();
}

/// How long a change takes between two devices and what an idle device costs.
/// A measurement: it asserts only that changes arrive, and prints the numbers.
#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_sync_latency() {
    let env = Env::start("latency", "");
    env.pair();
    let (a, b) = (&env.a, &env.b);
    a.run(&["sync"]);
    b.run(&["sync"]);
    let mut samples = Vec::new();
    for i in 0..12 {
        // Past the relay's hint limit and the follow-up read of the last round.
        std::thread::sleep(Duration::from_secs(7));
        let title = format!("latency {i}");
        let started = Instant::now();
        a.run(&["vault", "add", "--title", &title]);
        eventually(120, || titles(b).contains(&title).then_some(()));
        samples.push(started.elapsed());
    }
    samples.sort();
    eprintln!(
        "vault change between devices: p50 {:?}, p95 {:?}, max {:?}",
        samples[samples.len() / 2],
        samples[samples.len() * 95 / 100],
        samples[samples.len() - 1]
    );
    // An idle, unlocked device: its passes in two minutes, from its own log.
    let passes = || {
        std::fs::read_dir(b.home.join("logs"))
            .unwrap()
            .flatten()
            .map(|file| std::fs::read_to_string(file.path()).unwrap_or_default())
            .map(|log| log.matches("sync/start").count())
            .sum::<usize>()
    };
    let before = passes();
    std::thread::sleep(Duration::from_secs(120));
    eprintln!(
        "idle device: {} sync passes per minute",
        (passes() - before) as f64 / 2.0
    );
    env.finish();
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_channel_news_and_read_position_follow_the_account() {
    let mut env = Env::start("reading", "");
    let account = env.pair();
    let (other, _) = env.desktop("other");
    let http = env.http.clone();
    let (a, b) = (&env.a, &env.b);

    // Another account owns a channel that this account joins.
    assert_eq!(other.login(&http, 62).unwrap()["state"], "no_account");
    other.run(&["account", "create"]);
    let id = other.run(&["channel", "create", "Reading"])["id"]
        .as_str()
        .unwrap()
        .to_string();
    let invitation = other.run(&["channel", "invite", &id, &account]);
    a.run(&["channel", "accept", &invitation.to_string()]);
    a.run(&["sync"]);
    b.run(&["sync"]);
    eventually(60, || {
        b.run(&["channel", "show", &id])["ledger"]
            .is_object()
            .then_some(())
    });

    // The hint tells both devices how far the channel reaches, before any
    // message arrives; a list on screen then reads it ahead.
    let started = Instant::now();
    for text in ["one", "two", "three"] {
        other.run(&["channel", "send", &id, text]);
    }
    eventually(60, || {
        (b.run(&["channel", "show", &id])["news"] == true).then_some(())
    });
    eprintln!("news on another device's list: {:?}", started.elapsed());
    assert_eq!(b.run(&["channel", "show", &id])["unread"], 0);
    let read = b.rpc(&http, "channel/catch_up", json!({"id": id})).unwrap();
    assert_eq!(read["received"], 3);
    let view = b.run(&["channel", "show", &id]);
    assert_eq!(
        (view["news"].clone(), view["unread"].clone()),
        (json!(false), json!(3))
    );
    // A second call within the window reads nothing.
    other.run(&["channel", "send", &id, "four"]);
    eventually(60, || {
        (b.run(&["channel", "show", &id])["news"] == true).then_some(())
    });
    assert_eq!(
        b.rpc(&http, "channel/catch_up", json!({"id": id})).unwrap()["received"],
        0
    );

    // What A reads follows to B without opening the channel there, and the
    // other account sees no read receipt.
    a.run(&["channel", "read", &id]);
    let latest = a.run(&["channel", "show", &id])["latest_cursor"]
        .as_u64()
        .unwrap();
    a.rpc(&http, "channel/mark", json!({"id": id, "through": latest}))
        .unwrap();
    let started = Instant::now();
    eventually(90, || {
        let view = b.run(&["channel", "show", &id]);
        (view["read"].as_u64() >= Some(latest) && view["unread"] == 0).then_some(())
    });
    eprintln!("read position between devices: {:?}", started.elapsed());
    let receipts = other.run(&["channel", "receipts", &id]);
    let cursor = &receipts["cursors"][&account];
    assert!(cursor["read"].is_null(), "{receipts}");
    assert!(cursor.get("seen").is_none(), "{receipts}");
    let _ = other.command(&["stop"]).output();
    env.finish();
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_content_and_sync() {
    let mut env = Env::start("content", "background_online = true\n");
    let account = env.pair();
    let (a, b) = (&env.a, &env.b);
    let started = Instant::now();

    // AT06: concurrent edits leave a conflict copy on both devices.
    let x = a.run(&["vault", "add", "--title", "shared", "--notes", "v1"])["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(a.run(&["sync"])["sent"], 1);
    b.run(&["sync"]);
    a.run(&["vault", "edit", &x, "--notes", "from A"]);
    b.run(&["vault", "edit", &x, "--notes", "from B"]);
    assert_eq!(a.run(&["sync"])["sent"], 1);
    let report = b.run(&["sync"]);
    assert_eq!(
        (report["sent"].as_u64(), report["conflicts"].as_u64()),
        (Some(1), Some(1))
    );
    assert_eq!(b.run(&["vault", "show", &x])["item"]["notes"], "from A");
    assert_eq!(a.run(&["sync"])["conflicts"], 1);
    let conflicts = a.run(&["vault", "conflicts"]);
    let copy = &conflicts.as_array().unwrap()[0]["copy"];
    assert_eq!(copy["item"]["notes"], "from B");
    let key = format!(
        "{}:{}",
        copy["id"].as_str().unwrap(),
        copy["revision"].as_str().unwrap()
    );
    a.run(&["vault", "resolve", &key]);
    assert_eq!(a.run(&["sync"])["conflicts"], 0);
    assert_eq!(b.run(&["sync"])["conflicts"], 0);
    assert_eq!(b.run(&["vault", "show", &x])["item"]["notes"], "from B");

    // AT06: a tombstone is not overwritten by an older edit; only an
    // explicit restore brings the item back.
    a.run(&["vault", "rm", &x]);
    assert_eq!(a.run(&["sync"])["sent"], 1);
    b.run(&["vault", "edit", &x, "--notes", "late edit"]);
    let report = b.run(&["sync"]);
    assert_eq!(
        (report["sent"].as_u64(), report["conflicts"].as_u64()),
        (Some(0), Some(1))
    );
    assert!(b.run(&["vault", "list"]).as_array().unwrap().is_empty());
    assert_eq!(
        b.run(&["vault", "list", "--trash"])
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        b.fail(&["vault", "edit", &x, "--notes", "again"]),
        "NOT_FOUND"
    );
    let late = &b.run(&["vault", "conflicts"])[0]["copy"];
    let late = format!(
        "{}:{}",
        late["id"].as_str().unwrap(),
        late["revision"].as_str().unwrap()
    );
    b.run(&["vault", "resolve", &late]);
    assert_eq!(b.run(&["sync"])["sent"], 1);
    a.run(&["sync"]);
    assert_eq!(a.run(&["vault", "show", &x])["item"]["notes"], "late edit");
    b.run(&["vault", "rm", &x]);
    b.run(&["vault", "restore", &x]);
    assert_eq!(b.run(&["sync"])["sent"], 2);

    // DT-F1 and R11: a 100 MiB file added to A's library reaches B only as
    // an explicit backup. Nothing of the library syncs with the vault; B
    // reads the account's backup inventory, fetches the backup, and reads
    // the same bytes.
    let big = pattern(100 * 1024 * 1024, 7);
    let big_path = env.dir.join("big.bin");
    std::fs::write(&big_path, &big).unwrap();
    let added = a.run(&["files", "add", big_path.to_str().unwrap()]);
    let file_id = added[0]["file"]["id"].as_str().unwrap().to_string();
    assert_eq!(added[0]["file"]["sha256"], sha256_hex(&big).as_str());
    assert_eq!(added[0]["file"]["status"], "local");
    assert_eq!(a.run(&["sync"])["sent"], 0);
    assert!(
        b.run(&["files", "cloud", "ls", "--refresh"])
            .as_array()
            .unwrap()
            .is_empty()
    );
    let backup = a.run(&["files", "backup", &file_id]);
    assert_eq!(backup["started"].as_array().unwrap().len(), 1, "{backup}");
    let shown = eventually(120, || {
        let shown = a.run(&["files", "show", &file_id]);
        (shown["file"]["status"] == "backed_up").then_some(shown)
    });
    let upload = shown["versions"][0]["backup"]["upload_id"]
        .as_str()
        .unwrap()
        .to_string();
    let cloud = b.run(&["files", "cloud", "ls", "--refresh"]);
    assert_eq!(cloud.as_array().unwrap().len(), 1, "{cloud}");
    assert_eq!(cloud[0]["upload_id"], upload.as_str());
    assert_eq!(cloud[0]["name"], "big.bin");
    assert_eq!(cloud[0]["local"], false);
    let fetched = b.run(&["files", "cloud", "get", &upload]);
    assert_eq!(fetched["id"], file_id.as_str());
    assert_eq!(fetched["status"], "backed_up");
    let out = env.dir.join("big.out");
    let got = b.run(&["files", "get", &file_id, "-o", out.to_str().unwrap()]);
    assert_eq!(got["size"], big.len());
    assert_eq!(sha256_hex(&std::fs::read(&out).unwrap()), sha256_hex(&big));
    assert_eq!(
        b.fail(&["files", "get", &file_id, "-o", out.to_str().unwrap()]),
        "INVALID_INPUT"
    );
    // DT-F2: A deleting its copy leaves the backup. DT-F3: B deleting the
    // backup leaves B's file, and A sees the deletion only as an entry gone.
    a.run(&["files", "rm", &file_id]);
    a.run(&["files", "purge", &file_id]);
    assert_eq!(a.fail(&["files", "show", &file_id]), "NOT_FOUND");
    assert_eq!(
        a.run(&["files", "cloud", "ls", "--refresh"])
            .as_array()
            .unwrap()
            .len(),
        1
    );
    b.run(&["files", "cloud", "rm", &upload]);
    assert!(
        b.run(&["files", "cloud", "ls"])
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        b.run(&["files", "show", &file_id])["file"]["status"],
        "local"
    );
    let again = env.dir.join("big.again");
    b.run(&["files", "get", &file_id, "-o", again.to_str().unwrap()]);
    assert_eq!(
        sha256_hex(&std::fs::read(&again).unwrap()),
        sha256_hex(&big)
    );
    assert!(
        a.run(&["files", "cloud", "ls", "--refresh"])
            .as_array()
            .unwrap()
            .is_empty()
    );
    drop(big);
    eprintln!("100 MiB backup round trip done at {:?}", started.elapsed());

    // AT05: A's daemon dies while a backup uploads; after a restart and a
    // new login the job resumes in the background, and nothing is sent
    // twice.
    let medium = pattern(64 * 1024 * 1024, 11);
    let medium_path = env.dir.join("medium.bin");
    std::fs::write(&medium_path, &medium).unwrap();
    let medium_id = a.run(&["files", "add", medium_path.to_str().unwrap()])[0]["file"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let queued = a.run(&["files", "backup", &medium_id]);
    assert_eq!(queued["started"].as_array().unwrap().len(), 1);
    eventually(60, || {
        let jobs = a.run(&["files", "backup-status"]);
        jobs.as_array()
            .unwrap()
            .iter()
            .any(|job| {
                job["sent"]
                    .as_u64()
                    .is_some_and(|sent| sent > 0 && sent < job["chunks"].as_u64().unwrap())
            })
            .then_some(())
    });
    let index = env.daemons[0];
    let mut killed = env.children.0.remove(index);
    killed.kill().unwrap();
    killed.wait().unwrap();
    if env.daemons[1] > index {
        env.daemons[1] -= 1;
    }
    env.daemons[0] = a.spawn(&mut env.children);
    assert_eq!(a.run(&["status"])["state"], "locked");
    assert_eq!(
        a.run(&["files", "backup-status"]).as_array().unwrap().len(),
        1
    );
    // The pending backup leaves the vault's jobs alone: the restarted
    // daemon's first background flush succeeds while the backup waits.
    let flushed = eventually(40, || {
        let lines = a.run(&["logs", "-n", "100000"]);
        let lines: Vec<&str> = lines
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l.as_str().unwrap())
            .collect();
        let start = lines.iter().rposition(|l| l.contains(" daemon/start "))?;
        lines[start..]
            .iter()
            .find(|l| l.contains(" flush outcome="))
            .map(|l| l.to_string())
    });
    assert!(flushed.contains(" flush outcome=ok"), "{flushed}");
    let status = a.login(&env.http, 41).unwrap();
    assert_eq!(status["state"], "unlocked");
    let deadline = Instant::now() + Duration::from_secs(180);
    let medium_upload = loop {
        let shown = a.run(&["files", "show", &medium_id]);
        if shown["file"]["status"] == "backed_up" {
            break shown["versions"][0]["backup"]["upload_id"]
                .as_str()
                .unwrap()
                .to_string();
        }
        assert!(Instant::now() < deadline, "backup did not resume: {shown}");
        std::thread::sleep(Duration::from_secs(2));
    };
    assert!(
        a.run(&["files", "backup-status"])
            .as_array()
            .unwrap()
            .is_empty()
    );
    let a_report = a.run(&["sync"]);
    let b_report = b.run(&["sync"]);
    // Unchanged accounts read one empty incremental page; backups do not enter this stream.
    for report in [&a_report, &b_report] {
        assert_eq!(report["revisions"], 0);
        assert_eq!(report["full_snapshot"], false);
        assert_eq!(report["export_pages"], 0);
        assert_eq!(report["delta_pages"], 1);
        assert_eq!(report["downloaded_bytes"], 0);
    }
    // All eight accepted historical versions remain locally readable on both devices.
    for device in [a, b] {
        let versions = device.run(&["vault", "history", &x]);
        assert_eq!(
            versions
                .as_array()
                .unwrap()
                .iter()
                .filter(|v| v["synced"] == true)
                .count(),
            8
        );
    }
    // Cross the old 64-export failure boundary with actual signed device requests.
    for _ in 0..70 {
        let idle = a.run(&["sync"]);
        assert_eq!(idle["through"], a_report["through"]);
        assert_eq!(idle["export_pages"], 0);
        assert_eq!(idle["delta_pages"], 1);
        assert_eq!(idle["revisions"], 0);
    }
    b.run(&["files", "cloud", "refresh"]);
    // A link from a backup this device does not hold: the chunks come down
    // only long enough to seal a new copy, and B's library stays without the
    // file until B asks for it. The share page opens it with the links below.
    let from_cloud = b.run(&["files", "cloud", "link", &medium_upload]);
    assert_eq!(from_cloud["size"], medium.len(), "{from_cloud}");
    assert!(
        from_cloud["url"]
            .as_str()
            .unwrap()
            .contains(&format!("/s/{}#", from_cloud["share_id"].as_str().unwrap())),
        "{from_cloud}"
    );
    let inventory = b.run(&["files", "cloud", "ls"]);
    assert!(
        inventory
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["upload_id"] == medium_upload.as_str() && entry["local"] == false),
        "{inventory}"
    );
    b.run(&["files", "cloud", "get", &medium_upload]);
    let out = env.dir.join("medium.out");
    b.run(&["files", "get", &medium_id, "-o", out.to_str().unwrap()]);
    assert_eq!(
        sha256_hex(&std::fs::read(&out).unwrap()),
        sha256_hex(&medium)
    );
    eprintln!("interrupted backup done at {:?}", started.elapsed());

    // FS3: share links to the medium file, one for the longest time allowed
    // with its key in the fragment, one behind a password (set through the
    // daemon: the CLI asks a terminal for it). The relay publishes them
    // through its outbox; anyone reads the public descriptor, a manifest
    // read counts a download, the share page's decryption (dmsg_frontend
    // `$lib/share`) opens both to the shared bytes, and after the revoke
    // new download sessions and renewals answer 410 while A keeps the last count.
    let link = a.run(&[
        "files",
        "link",
        &medium_id,
        "--days",
        "30",
        "--max-downloads",
        "3",
    ]);
    let share = link["share_id"].as_str().unwrap().to_string();
    assert!(
        link["url"]
            .as_str()
            .unwrap()
            .contains(&format!("/s/{share}#")),
        "{link}"
    );
    let guarded = a
        .rpc(
            &env.http,
            "files/share_link",
            json!({"id": medium_id, "password": "correct horse"}),
        )
        .unwrap();
    let guarded_share = guarded["share_id"].as_str().unwrap().to_string();
    assert!(
        guarded["url"]
            .as_str()
            .unwrap()
            .ends_with(&format!("/s/{guarded_share}")),
        "{guarded}"
    );
    let public = format!("{}/public/shares/{share}", env.relay);
    let published = |url: &str| {
        eventually(30, || {
            let response = env.http.get(url).send().unwrap();
            (response.status() == 200).then(|| response.json::<Value>().unwrap()["data"].clone())
        })
    };
    let descriptor = published(&public);
    assert_eq!(descriptor["status"], "available", "{descriptor}");
    assert_eq!(
        (&descriptor["max_downloads"], &descriptor["password"]),
        (&json!(3), &json!(false))
    );
    assert_eq!(descriptor["chunks"].as_array().unwrap().len(), 64);
    let wrapped = published(&format!("{}/public/shares/{guarded_share}", env.relay));
    assert_eq!(wrapped["password"], true, "{wrapped}");
    assert!(wrapped["key_wrap"].is_string());
    let session = sha256_hex(b"desktop-file-download-session");
    let grant = env
        .http
        .post(format!("{public}/downloads/{session}"))
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap()["data"]
        .clone();
    let manifest = env
        .http
        .get(grant["manifest"]["url"].as_str().unwrap())
        .send()
        .unwrap();
    assert_eq!(manifest.status(), 200);
    assert_eq!(
        sha256_hex(&manifest.bytes().unwrap()),
        descriptor["manifest"]["digest"].as_str().unwrap()
    );
    let chunk = env
        .http
        .get(grant["chunks"][63]["url"].as_str().unwrap())
        .send()
        .unwrap();
    assert_eq!(
        sha256_hex(&chunk.bytes().unwrap()),
        descriptor["chunks"][63]["digest"].as_str().unwrap()
    );
    let live = env.dir.join("share-live.json");
    let report = env.dir.join("share-live-report.json");
    let medium_sha = sha256_hex(&medium);
    std::fs::write(
        &live,
        json!([
            {"url": link["url"], "relay": env.relay, "sha256": medium_sha},
            {"url": guarded["url"], "relay": env.relay, "password": "correct horse", "sha256": medium_sha},
            {"url": from_cloud["url"], "relay": env.relay, "sha256": medium_sha},
        ])
        .to_string(),
    )
    .unwrap();
    let opened = Command::new("pnpm")
        .args(["exec", "vitest", "run", "src/lib/share/live.test.ts"])
        .arg("--reporter=json")
        .arg(format!("--outputFile={}", report.display()))
        .current_dir(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../src/dmsg_frontend"))
        .env("DMSG_SHARE_LIVE", &live)
        .stdout(Stdio::null())
        .status()
        .unwrap();
    let report: Value = serde_json::from_str(&std::fs::read_to_string(&report).unwrap()).unwrap();
    assert!(
        opened.success() && report["numPassedTests"] == 1,
        "the share page did not open the links: {report}"
    );
    let count = |id: &str, downloads: u64| {
        eventually(30, || {
            let links = a.run(&["files", "links", "--refresh"]);
            links
                .as_array()
                .unwrap()
                .iter()
                .find(|l| l["share_id"] == id && l["downloads"] == downloads)
                .cloned()
        })
    };
    assert_eq!(count(&share, 2)["state"], "active");
    assert_eq!(count(&guarded_share, 1)["password"], true);
    let revoked = a.run(&["files", "link-revoke", &share]);
    assert_eq!(
        (&revoked["state"], &revoked["downloads"]),
        (&json!("revoked"), &json!(2))
    );
    // The directory learns of the revoke through the outbox; reading the
    // descriptor counts nothing.
    eventually(30, || {
        let response = env.http.get(&public).send().unwrap();
        (response.json::<Value>().unwrap()["data"]["status"] == "revoked").then_some(())
    });
    // Revocation stops new grants; already signed data URLs retain their
    // original expiry. The retired manifest/chunk routes are not this check.
    let new_session = sha256_hex(b"download-after-revocation");
    assert_eq!(
        env.http
            .post(format!("{public}/downloads/{new_session}"))
            .send()
            .unwrap()
            .status(),
        410
    );
    assert_eq!(
        env.http
            .get(format!("{public}/downloads/{session}"))
            .send()
            .unwrap()
            .status(),
        410
    );
    eprintln!("share link done at {:?}", started.elapsed());

    check_principal_documents(&env, &account);

    // AT04: after locking, the home holds no plaintext.
    let marker = b"FILE-PLAINTEXT-MARKER-4471";
    let note_path = env.dir.join("marker-name-4471.txt");
    std::fs::write(&note_path, marker).unwrap();
    a.run(&["files", "add", note_path.to_str().unwrap()]);
    a.run_with(
        &[
            "vault",
            "add",
            "--title",
            "title-marker-4471",
            "--notes",
            "body-marker-4471",
            "--secret-stdin",
        ],
        Some("secret-marker-4471"),
    );
    a.run(&["sync"]);
    // DT03: locked, nothing reads or signs.
    assert_eq!(a.run(&["lock"])["state"], "locked");
    assert_eq!(a.fail(&["vault", "list"]), "LOCKED");
    assert_eq!(a.fail(&["files", "verify", &medium_id]), "LOCKED");
    assert_eq!(a.fail(&["files", "ls"]), "LOCKED");
    assert_eq!(a.fail(&["sync"]), "LOCKED");
    assert_eq!(
        a.fail(&[
            "profile",
            "publish",
            env.dir.join("principal.json").to_str().unwrap()
        ]),
        "LOCKED"
    );
    assert_eq!(a.fail(&["fast-unlock", "enable"]), "NOT_FOUND");
    for (path, bytes) in files_under(&a.home) {
        for needle in [
            &marker[..],
            b"marker-name-4471",
            b"title-marker-4471",
            b"body-marker-4471",
            b"secret-marker-4471",
            b"from B",
            b"late edit",
        ] {
            assert!(
                !contains(&bytes, needle),
                "{} holds {}",
                path.display(),
                String::from_utf8_lossy(needle)
            );
        }
    }

    // DT03: with background online, a locked B still sends what it sealed,
    // and still reads nothing.
    let pending = b.run(&["vault", "add", "--title", "sent while locked"]);
    let status = b.run(&["lock"]);
    assert_eq!(
        (status["state"].as_str(), status["resident"].as_bool()),
        (Some("locked"), Some(true))
    );
    assert_eq!(b.fail(&["vault", "list"]), "LOCKED");
    let report = b.run(&["sync"]);
    assert_eq!(
        (report["sent"].as_u64(), report["revisions"].as_u64()),
        (Some(1), Some(0))
    );
    assert_eq!(b.run(&["sync", "status"])["pending"], 0);
    assert_eq!(a.login(&env.http, 41).unwrap()["state"], "unlocked");
    assert_eq!(
        a.run(&["vault", "show", pending["id"].as_str().unwrap()])["item"]["title"],
        "sent while locked"
    );

    // AT07 and AT21: A revokes B while B's daemon runs unlocked. A moves to
    // a new root at once; B's next sync finds the device revoked and erases
    // its workspace, so what it wrote afterwards never reaches the account.
    assert_eq!(b.login(&env.http, 41).unwrap()["state"], "unlocked");
    let b_device = b.run(&["status"])["device_id"]
        .as_str()
        .unwrap()
        .to_string();
    let generation = a.run(&["status"])["root_generation"].as_u64().unwrap();
    let revoke = a.run(&["device", "revoke", &b_device]);
    assert_eq!(a.decide(&env.http, &revoke, true).unwrap()["state"], "done");
    assert_eq!(
        a.run(&["status"])["root_generation"].as_u64(),
        Some(generation + 1)
    );
    b.run(&["vault", "add", "--title", "written after revocation"]);
    assert_eq!(b.fail(&["sync"]), "DEVICE_NOT_APPROVED");
    let erased = b.run(&["status"]);
    assert_ne!(erased["device_id"], b_device.as_str(), "{erased}");
    assert!(erased["root_generation"].is_null());
    assert_eq!(b.fail(&["vault", "list"]), "LOCKED");
    a.run(&["sync"]);
    assert!(!titles(a).contains(&"written after revocation".to_string()));
    eprintln!("content acceptance done at {:?}", started.elapsed());
    env.finish();
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_idle_lock_and_scheduled_sync() {
    let env = Env::start("idle", "idle_lock_minutes = 1\nsync_interval_minutes = 1\n");
    env.pair();
    let (a, b) = (&env.a, &env.b);
    // B's last activity is its unlock while pairing; `status` is not one.
    let since = now_ms();
    a.run(&["vault", "add", "--title", "for the scheduled sync"]);
    assert_eq!(a.run(&["sync"])["sent"], 1);
    // Keep the device active while its periodic interval can back off on empty
    // rounds. Once incoming content is visible, stop activity and check idle lock
    // separately; locking must never wait for a scheduled network operation.
    eventually(330, || {
        let visible = titles(b).contains(&"for the scheduled sync".to_string());
        let status = b.run(&["status"]);
        (visible
            && status["last_sync"]["at"]
                .as_u64()
                .is_some_and(|at| at > since)
            && status["last_sync"]["error"].is_null())
        .then_some(())
    });
    let status = eventually(90, || {
        let status = b.run(&["status"]);
        (status["state"] == "locked").then_some(status)
    });
    assert!(
        status["last_sync"]["at"].as_u64().unwrap() > since,
        "{status}"
    );
    assert!(status["last_sync"]["error"].is_null(), "{status}");
    assert_eq!(b.fail(&["vault", "list"]), "LOCKED");
    assert_eq!(b.login(&env.http, 41).unwrap()["state"], "unlocked");
    assert!(titles(b).contains(&"for the scheduled sync".to_string()));
    env.finish();
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_approvals_and_attestation() {
    let env = Env::start("attest", "");
    env.pair();
    let (a, b, http) = (&env.a, &env.b, &env.http);
    let port = a.port();

    // DT04: no credential, no state, on every entry point.
    for (method, path) in [
        ("POST", "/app/v1"),
        ("GET", "/ws/app/v1"),
        ("GET", "/daemon/status"),
    ] {
        let request = http
            .request(
                method.parse().unwrap(),
                format!("http://127.0.0.1:{port}{path}"),
            )
            .header("connection", "upgrade")
            .header("upgrade", "websocket")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==");
        assert_eq!(request.send().unwrap().status(), 401, "{path}");
    }

    // The app WebSocket: methods and events with the owner credential.
    let mut socket = {
        use tungstenite::client::IntoClientRequest;
        let mut request = format!("ws://127.0.0.1:{port}/ws/app/v1")
            .into_client_request()
            .unwrap();
        request.headers_mut().insert(
            "authorization",
            format!("Bearer {}", a.token()).parse().unwrap(),
        );
        tungstenite::connect(request).unwrap().0
    };
    socket
        .send(tungstenite::Message::Text(
            json!({"jsonrpc": "2.0", "id": 7, "method": "app/initialize"})
                .to_string()
                .into(),
        ))
        .unwrap();
    let mut seen = vec![];
    let next = |socket: &mut tungstenite::WebSocket<_>| -> Value {
        loop {
            if let tungstenite::Message::Text(text) = socket.read().unwrap() {
                return serde_json::from_str(&text).unwrap();
            }
        }
    };
    let init = next(&mut socket);
    assert_eq!(init["id"], 7);
    assert_eq!(init["result"]["protocol"], "dmsg-app/1");
    assert_eq!(init["result"]["status"]["state"], "unlocked");

    // AT13 / DT01: a request from a script waits; only a person decides it.
    let request = a.run(&["attest", "text", "dMsg desktop W3 statement"]);
    assert_eq!(request["state"], "awaiting_user");
    assert_eq!(request["source"], "cli");
    let id = request["id"].as_str().unwrap();
    assert_eq!(a.fail(&["approvals", "approve", id]), "FORBIDDEN");
    assert_eq!(
        a.rpc(
            http,
            "approval/respond",
            json!({"id": id, "digest": request["digest"], "approve": true})
        ),
        Err("FORBIDDEN".into())
    );
    let event = loop {
        let message = next(&mut socket);
        if message["method"] == "event" {
            seen.push(message["params"]["type"].clone());
            if message["params"]["type"] == "approval/changed" {
                break message;
            }
        }
    };
    assert!(event["params"]["seq"].as_u64().unwrap() > 0);
    let gui = a
        .rpc(
            http,
            "attest/request",
            json!({"source": "gui", "statement": {"profile": "text", "text": "From the desktop"}}),
        )
        .unwrap();
    assert_eq!(gui["source"], "gui");
    // A changed request is refused: the digest binds what the person saw.
    let mut stale = request.clone();
    stale["digest"] = "00".repeat(32).into();
    assert_eq!(a.decide(http, &stale, true), Err("INTEGRITY_FAILED".into()));

    // Without FormalApprove the readiness check says so up front, and the
    // home refuses; nothing was signed.
    let ready = a.run(&["attest", "readiness"]);
    assert_eq!(ready["ready"], false);
    assert_eq!(ready["blockers"], json!(["FORMAL_APPROVE"]));
    assert_eq!(a.decide(http, &request, true), Err("FORBIDDEN".into()));
    let failed = a.run(&["approvals", "show", id]);
    assert_eq!(failed["state"], "failed");
    // Who decided, where and when is kept with the request.
    assert_eq!(failed["decided_via"], "cli");
    assert!(failed["decided_at"].as_u64().is_some());

    // FormalApprove for this device: a single administrator approves itself.
    let enable = a.run(&["device", "formal-approve", "on"]);
    assert_eq!(enable["type"], "device_capabilities");
    assert_eq!(enable["detail"]["this_device"], true);
    assert_eq!(a.decide(http, &enable, true).unwrap()["state"], "done");
    let devices = a.run(&["device", "list"]);
    let own = devices
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["current"] == true)
        .unwrap();
    assert!(
        own["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("FormalApprove"))
    );

    // A file statement, approved here and verified elsewhere.
    let file = env.dir.join("release.txt");
    std::fs::write(&file, b"release 1.0 artifact bytes").unwrap();
    let file_text = file.to_str().unwrap();
    let request = a.run(&[
        "attest",
        "file",
        file_text,
        "--text",
        "I approve release 1.0",
        "--content-type",
        "text/plain",
    ]);
    assert_eq!(request["detail"]["file_checked"], true);
    let done = a.decide(http, &request, true).unwrap();
    assert_eq!(done["state"], "done");
    let execution = done["execution"].as_str().unwrap().to_string();
    let history = a.run(&["attest", "history"]);
    let entry = history
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["execution"] == execution.as_str())
        .unwrap();
    assert_eq!(entry["stage"], "complete");
    assert_eq!(entry["origin"], "https://dmsg.net");
    let bundle = env.dir.join("release.attestation.json");
    a.run(&[
        "attest",
        "export",
        &execution,
        "-o",
        bundle.to_str().unwrap(),
    ]);
    // The account keeps it: the other device lists and exports it after a sync.
    a.run(&["sync"]);
    b.run(&["sync"]);
    let theirs = b.run(&["attest", "history"]);
    let entry = theirs
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["execution"] == execution.as_str())
        .expect("the signature reaches the account's other device");
    assert_eq!(entry["this_device"], false);
    assert_eq!(entry["stage"], "complete");
    let copy = env.dir.join("release.copy.attestation.json");
    b.run(&["attest", "export", &execution, "-o", copy.to_str().unwrap()]);
    let read = |path: &std::path::Path| -> Value {
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    };
    assert_eq!(read(&copy), read(&bundle));
    // Independent verification: another home, no daemon involved.
    b.run(&["stop"]);
    let report = b.run(&[
        "attest",
        "verify",
        bundle.to_str().unwrap(),
        "--file",
        file_text,
    ]);
    assert_eq!(report["valid"], true);
    assert_eq!(report["content"], "matches_file");
    assert_eq!(
        (
            &report["signature"],
            &report["evidence"],
            &report["binding"]
        ),
        (&json!(true), &json!(true), &json!(true))
    );
    assert_eq!(report["origin"], "https://dmsg.net");
    assert_eq!(report["current"], "active");
    assert_eq!(report["statement"]["profile"], "file_statement");
    std::fs::write(&file, b"release 1.0 artifact bytes, changed").unwrap();
    assert_eq!(
        b.fail(&[
            "attest",
            "verify",
            bundle.to_str().unwrap(),
            "--file",
            file_text
        ]),
        "INTEGRITY_FAILED"
    );

    // The file changes between request and approval: refused.
    let request = a.run(&["attest", "digest", "--file", file_text]);
    std::fs::write(&file, b"yet another version").unwrap();
    assert_eq!(
        a.decide(http, &request, true),
        Err("INTEGRITY_FAILED".into())
    );
    // A digest without the file: the person may compare a file of theirs,
    // which changes nothing approved; verifiable as "digest only".
    let digest = sha256_hex(b"document bytes");
    let request = a.run(&["attest", "digest", "--sha256", &digest]);
    let id = request["id"].as_str().unwrap();
    let checked = a.run(&["approvals", "check-file", id, file_text]);
    assert_eq!(checked["file_check"]["matches"], false);
    let document = env.dir.join("document.bin");
    std::fs::write(&document, b"document bytes").unwrap();
    let checked = a.run(&["approvals", "check-file", id, document.to_str().unwrap()]);
    assert_eq!(checked["file_check"]["name"], "document.bin");
    assert_eq!(checked["file_check"]["matches"], true);
    assert_eq!(checked["digest"], request["digest"]);
    let done = a.decide(http, &request, true).unwrap();
    let bundle = env.dir.join("digest.attestation.json");
    a.run(&[
        "attest",
        "export",
        done["execution"].as_str().unwrap(),
        "-o",
        bundle.to_str().unwrap(),
    ]);
    assert_eq!(
        a.run(&["attest", "verify", bundle.to_str().unwrap()])["content"],
        "digest_only"
    );
    // Rejected and cancelled requests execute nothing.
    let request = a.run(&["attest", "text", "never signed"]);
    assert_eq!(
        a.decide(http, &request, false).unwrap()["state"],
        "rejected"
    );
    let request = a.run(&["attest", "text", "withdrawn"]);
    assert_eq!(
        a.run(&["approvals", "cancel", request["id"].as_str().unwrap()])["state"],
        "cancelled"
    );

    // Locked: the queue's content is sealed; its size is not.
    let waiting = a.run(&["attest", "text", "waits while locked"]);
    a.run(&["lock"]);
    assert_eq!(a.fail(&["approvals", "list"]), "LOCKED");
    let status = a.run(&["status"]);
    assert!(status["approvals_waiting"].as_u64().unwrap() >= 2);
    assert!(a.decide(http, &waiting, true).is_err());
    assert!(seen.contains(&json!("approval/changed")));
    drop(socket);
    env.finish();
}

/// The test application's action schema: one command with one argument.
fn action_schema() -> dmsg_types::app_action::ActionSchema {
    use dmsg_types::app_action::*;
    let label = |text: &str| {
        vec![ActionLabel {
            locale: "en".into(),
            text: text.into(),
        }]
    };
    ActionSchema {
        version: 1,
        commands: vec![CommandSchema {
            name: "CertifyDisclosure".into(),
            title: label("Certify disclosure draft"),
            fields: SchemaFields(vec![FieldSchema {
                name: "revision".into(),
                label: label("Draft revision"),
                ty: FieldType::Nat {
                    min: 1,
                    max: u64::MAX,
                },
            }]),
        }],
    }
}

/// The single request of `operation` waiting on a device, if any.
fn web_request(
    device: &Desktop,
    http: &reqwest::blocking::Client,
    operation: &str,
) -> Option<Value> {
    device
        .waiting(http, "connect")
        .into_iter()
        .find(|r| r["detail"]["operation_id"] == operation)
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC, the private relay (DMSG_CLOUD_DIR) and Node"]
fn desktop_web_connect() {
    use dmsg_types::integration::{AppCapability, AppRegistration, SigningProfile};
    let mut env = Env::start("connect", "background_online = true\n");
    let account = env.pair();
    let client = env.http.clone();
    let http = &client;
    // The SNS stand-in is the application's action authority.
    env.deployment.register_app(&AppRegistration {
        version: 1,
        environment: dmsg_types::Environment::Local,
        app_id: "token-list".into(),
        config_version: 1,
        origins: vec!["http://localhost:5173".into()],
        product_ids: vec![],
        capabilities: vec![
            AppCapability::Authenticate,
            AppCapability::SignDocument,
            AppCapability::SignAction,
        ],
        profiles: vec![
            SigningProfile::TextStatementV1,
            SigningProfile::DigestStatementV1,
            SigningProfile::FileStatementV1,
            SigningProfile::AppActionV1,
        ],
        authentication_receiver: env.deployment.user,
        action_authority: env.deployment.sns,
        action_schema: Some(action_schema()),
        paused: false,
    });
    for device in [&env.a, &env.b] {
        let request = device.run(&["device", "formal-approve", "on"]);
        assert_eq!(
            device.decide(http, &request, true).unwrap()["state"],
            "done"
        );
    }
    let issuer = format!("https://dmsg.test/u/{account}");
    let origin = "http://localhost:5173";

    // Pairing (§5): B invites, the bridge answers with its key and label.
    let invite = env.b.rpc(http, "connect/invite", Value::Null).unwrap();
    let invite_id = invite["invite_id"].as_str().unwrap().to_string();
    let url = invite["url"].as_str().unwrap().to_string();
    assert!(url.starts_with(&format!("{}/v1/pair#", env.connect)));
    let mut bridge = Headless::start(&env, &env.relay);
    let paired = bridge
        .call(json!({"cmd": "pair", "url": url, "label": "Chrome · Test"}))
        .unwrap();
    assert_eq!(paired["account"], account.as_str());
    // DT18: a phishing page without the link's secret submits its own key.
    let (page, fragment) = url.split_once('#').unwrap();
    let mut forged: dmsg_types::connect::PairingInvite =
        cbor2::from_slice(&URL_SAFE_NO_PAD.decode(fragment).unwrap()).unwrap();
    forged.secret = dmsg_types::Hash::new([7; 32]);
    let forged_url = format!("{page}#{}", URL_SAFE_NO_PAD.encode(canonical(&forged)));
    let mut phishing = Headless::start(&env, &env.relay);
    let evil = phishing
        .call(json!({"cmd": "pair", "url": forged_url, "label": "Chrome · Test"}))
        .unwrap();
    let candidates = env
        .b
        .rpc(http, "connect/candidates", json!({"invite": invite_id}))
        .unwrap();
    assert_eq!(candidates["candidates"].as_array().unwrap().len(), 1);
    assert_eq!(
        candidates["candidates"][0]["pairing_id"],
        paired["pairingId"]
    );
    assert_eq!(candidates["rejected"], 1);
    let grant = |pairing: &Value, human: bool| {
        env.b.rpc(
            http,
            "connect/grant",
            json!({"invite": invite_id, "pairing": pairing, "human": human}),
        )
    };
    assert_eq!(grant(&paired["pairingId"], false), Err("FORBIDDEN".into()));
    assert_eq!(grant(&evil["pairingId"], true), Err("NOT_FOUND".into()));
    grant(&paired["pairingId"], true).unwrap();
    bridge
        .call(json!({"cmd": "await_grant", "account": account, "timeout_ms": 30000}))
        .unwrap();
    assert_eq!(
        phishing.call(json!({"cmd": "await_grant", "account": account, "timeout_ms": 3000})),
        Err("NOT_PAIRED".into())
    );
    let connection = bridge
        .call(json!({"cmd": "connect", "origin": origin, "app_id": "token-list"}))
        .unwrap()["connection"]
        .clone();
    assert_eq!(
        bridge.call(
            json!({"cmd": "connect", "origin": "http://localhost:6666", "app_id": "token-list"})
        ),
        Err("APP_NOT_REGISTERED".into())
    );
    let sign = |bridge: &mut Headless, text: &str, extra: Value| {
        let mut command = json!({
            "cmd": "sign_document", "connection": connection, "account": account,
            "issuer": issuer, "text": text,
        });
        for (k, v) in extra.as_object().unwrap() {
            command[k] = v.clone();
        }
        bridge.call(command)
    };

    // DT26: locked devices learn of a request without its content.
    for device in [&env.a, &env.b] {
        eventually(90, || {
            (device.run(&["status"])["hints"]["connected"] == true).then_some(())
        });
    }
    env.a.run(&["lock"]);
    env.b.run(&["lock"]);
    let hints = env.a.run(&["status"])["hints"]["received"]
        .as_u64()
        .unwrap();
    let first = sign(&mut bridge, "Request while locked", json!({})).unwrap();
    assert_eq!(first["state"], "awaiting_user");
    let op1 = first["operationId"].as_str().unwrap().to_string();
    eventually(30, || {
        (env.a.run(&["status"])["hints"]["received"]
            .as_u64()
            .unwrap()
            > hints)
            .then_some(())
    });
    // B keeps its device key (background online): it fetched the sealed request.
    eventually(30, || {
        (env.b.run(&["status"])["sealed_requests"].as_u64().unwrap() >= 1).then_some(())
    });
    assert_eq!(env.b.fail(&["approvals", "list"]), "LOCKED");
    assert_eq!(env.a.run(&["status"])["sealed_requests"], 0);
    env.a.login(http, 41).unwrap();
    env.b.login(http, 41).unwrap();
    let shown = eventually(30, || web_request(&env.a, http, &op1));
    assert_eq!(shown["detail"]["origin"], origin);
    assert_eq!(shown["detail"]["pairing_label"], "Chrome · Test");
    assert_eq!(shown["detail"]["relayed_by"], "connect.dmsg.net");
    assert_eq!(shown["source"], format!("connect:{origin}"));

    // DT23: a cancellation before authorization wins; nothing executes.
    bridge
        .call(json!({"cmd": "cancel", "connection": connection, "operation_id": op1}))
        .unwrap();
    eventually(30, || {
        let _ = env.a.rpc(http, "connect/sync", Value::Null);
        let state = env
            .a
            .rpc(http, "approval/show", json!({"id": shown["id"]}))
            .unwrap()["state"]
            .clone();
        (state == "cancelled").then_some(())
    });
    assert!(env.a.decide(http, &shown, true).is_err());

    // DT22: created while A is offline, approved on B; A then stands aside.
    env.a.run(&["stop"]);
    let second = sign(&mut bridge, "Approve on the other device", json!({})).unwrap();
    let op2 = second["operationId"].as_str().unwrap().to_string();
    let on_b = eventually(30, || web_request(&env.b, http, &op2));
    assert_eq!(env.b.decide(http, &on_b, true).unwrap()["state"], "done");
    let signed = bridge
        .call(json!({"cmd": "get", "connection": connection, "operation_id": op2, "wait_ms": 20000, "until": ["signed"]}))
        .unwrap();
    assert_eq!(signed["state"], "signed");
    assert!(signed["result"]["artifact"]["cose_sign1"].is_string());
    assert!(signed["result"]["executionCertificateCbor"].is_string());
    env.restart(0);
    env.a.login(http, 41).unwrap();
    let _ = env.a.rpc(http, "connect/sync", Value::Null);
    let all = env
        .a
        .rpc(http, "approval/list", json!({"all": true}))
        .unwrap();
    // A sees the request only as handled elsewhere: nothing to decide.
    assert!(
        all.as_array()
            .unwrap()
            .iter()
            .filter(|r| r["detail"]["operation_id"] == op2.as_str())
            .all(|r| r["state"] == "elsewhere")
    );
    // The page confirms the result; the device records it.
    let returned = bridge
        .call(json!({"cmd": "ack", "connection": connection, "operation_id": op2}))
        .unwrap();
    assert_eq!(returned["state"], "returned");

    // DT23: two devices approve at once; exactly one executes.
    let third = sign(&mut bridge, "Race", json!({})).unwrap();
    let op3 = third["operationId"].as_str().unwrap().to_string();
    let on_a = eventually(30, || web_request(&env.a, http, &op3));
    let on_b = eventually(30, || web_request(&env.b, http, &op3));
    let (ra, rb) = std::thread::scope(|s| {
        let ta = s.spawn(|| env.a.decide(http, &on_a, true));
        let tb = s.spawn(|| env.b.decide(http, &on_b, true));
        (ta.join().unwrap(), tb.join().unwrap())
    });
    let mut states = vec![
        ra.unwrap()["state"].as_str().unwrap().to_string(),
        rb.unwrap()["state"].as_str().unwrap().to_string(),
    ];
    states.sort();
    assert_eq!(states, ["done", "elsewhere"]);
    let race = bridge
        .call(json!({"cmd": "get", "connection": connection, "operation_id": op3, "wait_ms": 20000, "until": ["signed"]}))
        .unwrap();
    assert_eq!(race["state"], "signed");

    // authenticate: the page's request commits to its session key; the
    // result is a certified record the application checks on its own.
    let d = &env.deployment;
    let account_id: dmsg_types::AccountId = account.parse().unwrap();
    let b64 = |bytes: Vec<u8>| base64::engine::general_purpose::STANDARD.encode(bytes);
    let create = |bridge: &mut Headless, method: &str, operation: &str, payload: Vec<u8>| {
        bridge.call(json!({
            "cmd": "create", "connection": connection, "method": method,
            "operation_id": operation, "payload": b64(payload),
        }))
    };
    let auth_op = dmsg_types::Hash::new([0xa5; 32]);
    let auth_id = hex::encode(*auth_op);
    let session = bridge
        .call(json!({"cmd": "session", "operation_id": auth_id}))
        .unwrap();
    let spki = base64::engine::general_purpose::STANDARD
        .decode(session["publicKey"].as_str().unwrap())
        .unwrap();
    let issued = now_ms() - 1_000;
    let request = dmsg_types::integration::AuthenticationRequest {
        version: 1,
        environment: dmsg_types::Environment::Local,
        app_id: "token-list".into(),
        app_config_version: 1,
        origin: origin.into(),
        receiver: d.user,
        challenge_hash: dmsg_types::Hash::new([21; 32]),
        session_key_hash: dmsg_protocol::sha256(&spki),
        purpose: dmsg_types::integration::AuthenticationPurpose::Login,
        nonce: dmsg_types::Hash::new([23; 32]),
        operation_id: auth_op,
        issued_at_ms: issued,
        expires_at_ms: issued + dmsg_types::integration::AUTH_TTL_MS,
    };
    let created = create(&mut bridge, "authenticate", &auth_id, canonical(&request)).unwrap();
    assert_eq!(created["state"], "awaiting_user");
    let shown = eventually(30, || web_request(&env.b, http, &auth_id));
    assert_eq!(shown["detail"]["method"], "authenticate");
    assert_eq!(env.b.decide(http, &shown, true).unwrap()["state"], "done");
    let authenticated = bridge
        .call(json!({"cmd": "get", "connection": connection, "operation_id": auth_id, "wait_ms": 20000, "until": ["signed"]}))
        .unwrap();
    assert_eq!(authenticated["state"], "signed", "{authenticated}");
    let proof: dmsg_types::CertifiedBatch = cbor2::from_slice(
        &base64::engine::general_purpose::STANDARD
            .decode(authenticated["result"]["proof"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap();
    let root = hex::decode(&d.root_key_hex).unwrap();
    let result = dmsg_protocol::authentication::verify_authentication(
        &proof,
        &request,
        d.user,
        &root,
        now_ms(),
    )
    .unwrap();
    assert_eq!(result.account_id, account_id);

    // signAction: the device asks the product authority before it takes
    // the request (inspect_app_action); a refused action is rejected and
    // nothing is signed, an accepted one is attested.
    let action = |op: u8| {
        let issued = now_ms() - 1_000;
        dmsg_types::app_action::AppAction {
            version: 1,
            environment: dmsg_types::Environment::Local,
            app_id: "token-list".into(),
            app_config_version: 1,
            origin: origin.into(),
            receiver: d.sns,
            actor: vec![8; 12].into(),
            signing_account: account_id,
            operation_id: dmsg_types::Hash::new([op; 32]),
            intent_hash: dmsg_types::Hash::new([op; 32]),
            schema_hash: dmsg_protocol::app_action::action_schema_hash(&action_schema()),
            issued_at_ms: issued,
            expires_at_ms: issued + 4 * dmsg_types::MINUTE,
            command: dmsg_types::app_action::ActionCommand {
                name: "CertifyDisclosure".into(),
                args: dmsg_types::app_action::ActionArgs(vec![dmsg_types::app_action::ActionArg {
                    name: "revision".into(),
                    value: dmsg_types::app_action::ActionValue::Nat(u64::from(op)),
                }]),
            },
            files: vec![],
        }
    };
    let (accepted, refused) = (action(0xa6), action(0xa7));
    d.ic.update_call(
        d.sns,
        d.peer,
        "set_action_approval",
        candid::encode_args((
            d.user,
            account_id,
            accepted.clone(),
            None::<(Principal, AppRegistration)>,
        ))
        .unwrap(),
    )
    .unwrap();
    let refused_id = "a7".repeat(32);
    create(&mut bridge, "signAction", &refused_id, canonical(&refused)).unwrap();
    let shown = eventually(30, || web_request(&env.b, http, &refused_id));
    assert_eq!(env.b.decide(http, &shown, true), Err("FORBIDDEN".into()));
    let page = bridge
        .call(json!({"cmd": "get", "connection": connection, "operation_id": refused_id, "wait_ms": 20000, "until": ["rejected"]}))
        .unwrap();
    assert_eq!(
        (page["state"].as_str(), page["error"].as_str()),
        (Some("rejected"), Some("FORBIDDEN")),
        "{page}"
    );
    let accepted_id = "a6".repeat(32);
    create(
        &mut bridge,
        "signAction",
        &accepted_id,
        canonical(&accepted),
    )
    .unwrap();
    let shown = eventually(30, || web_request(&env.b, http, &accepted_id));
    assert_eq!(shown["detail"]["method"], "signAction");
    // Reviewed as the registration's schema words it.
    let rendered = &shown["detail"]["content"]["action"];
    assert_eq!(rendered["title"]["en"], "Certify disclosure draft");
    assert_eq!(rendered["fields"][0]["label"]["en"], "Draft revision");
    assert_eq!(env.b.decide(http, &shown, true).unwrap()["state"], "done");
    let signed = bridge
        .call(json!({"cmd": "get", "connection": connection, "operation_id": accepted_id, "wait_ms": 20000, "until": ["signed"]}))
        .unwrap();
    assert_eq!(signed["state"], "signed", "{signed}");
    assert!(signed["result"]["artifact"]["cose_sign1"].is_string());
    assert!(signed["result"]["executionCertificateCbor"].is_string());

    // The same action from this device (`dmsg attest action`): the current
    // registration admits it when it is asked for, the product authority
    // when it is approved; a refused one fails without a signature.
    let local = |name: &str, action: &dmsg_types::app_action::AppAction| {
        let path = env.dir.join(name);
        std::fs::write(&path, canonical(action)).unwrap();
        path.to_str().unwrap().to_string()
    };
    let stale = dmsg_types::app_action::AppAction {
        app_config_version: 2,
        ..action(0xa8)
    };
    assert_eq!(
        env.b
            .fail(&["attest", "action", &local("stale.cbor", &stale)]),
        "FORBIDDEN"
    );
    let request = env
        .b
        .run(&["attest", "action", &local("refused.cbor", &action(0xa9))]);
    assert_eq!(request["source"], "cli");
    assert_eq!(
        request["detail"]["statement"]["content"]["command"],
        "CertifyDisclosure"
    );
    assert_eq!(
        request["detail"]["action"]["title"]["en"],
        "Certify disclosure draft"
    );
    assert_eq!(env.b.decide(http, &request, true), Err("FORBIDDEN".into()));
    let failed = env
        .b
        .rpc(http, "approval/show", json!({"id": request["id"]}))
        .unwrap();
    assert_eq!(
        (failed["state"].as_str(), failed["execution"].as_str()),
        (Some("failed"), None)
    );
    let approved = action(0xaa);
    d.ic.update_call(
        d.sns,
        d.peer,
        "set_action_approval",
        candid::encode_args((
            d.user,
            account_id,
            approved.clone(),
            None::<(Principal, AppRegistration)>,
        ))
        .unwrap(),
    )
    .unwrap();
    let request = env
        .b
        .run(&["attest", "action", &local("approved.cbor", &approved)]);
    let done = env.b.decide(http, &request, true).unwrap();
    assert_eq!(done["state"], "done", "{done}");
    let bundle = env.dir.join("action.attestation.json");
    env.b.run(&[
        "attest",
        "export",
        done["execution"].as_str().unwrap(),
        "-o",
        bundle.to_str().unwrap(),
    ]);
    let verified = env.b.run(&["attest", "verify", bundle.to_str().unwrap()]);
    assert_eq!(
        (verified["content"].as_str(), verified["origin"].as_str()),
        (Some("action"), Some(origin))
    );

    // DT31: the same operation from a second browser: one approval, both
    // get the result. A pairs this browser, so it outlives B's revocation.
    let invite = env.a.rpc(http, "connect/invite", Value::Null).unwrap();
    let mut second_browser = Headless::start(&env, &env.relay);
    let pairing = second_browser
        .call(json!({"cmd": "pair", "url": invite["url"], "label": "Firefox · Test"}))
        .unwrap();
    env.a
        .rpc(
            http,
            "connect/grant",
            json!({"invite": invite["invite_id"], "pairing": pairing["pairingId"], "human": true}),
        )
        .unwrap();
    second_browser
        .call(json!({"cmd": "await_grant", "account": account, "timeout_ms": 30000}))
        .unwrap();
    let connection2 = second_browser
        .call(json!({"cmd": "connect", "origin": origin, "app_id": "token-list"}))
        .unwrap()["connection"]
        .clone();
    let op4 = "c4".repeat(32);
    let same = json!({"operation_id": op4, "page_seed": "5e".repeat(32), "nonce": "6f".repeat(32), "expires_at": now_ms() + 600_000});
    sign(&mut bridge, "One operation, two browsers", same.clone()).unwrap();
    let mut duplicate = json!({
        "cmd": "sign_document", "connection": connection2, "account": account,
        "issuer": issuer, "text": "One operation, two browsers",
    });
    for (k, v) in same.as_object().unwrap() {
        duplicate[k] = v.clone();
    }
    second_browser.call(duplicate).unwrap();
    let on_b = eventually(30, || web_request(&env.b, http, &op4));
    assert_eq!(on_b["detail"]["channels"], 2);
    assert_eq!(
        env.b
            .waiting(http, "connect")
            .iter()
            .filter(|r| r["detail"]["operation_id"] == op4.as_str())
            .count(),
        1
    );
    env.b.decide(http, &on_b, true).unwrap();
    let mut digests = vec![];
    for (browser, connection) in [
        (&mut bridge, &connection),
        (&mut second_browser, &connection2),
    ] {
        let value = browser
            .call(json!({"cmd": "get", "connection": connection, "operation_id": op4, "wait_ms": 20000, "until": ["signed"]}))
            .unwrap();
        assert_eq!(value["state"], "signed");
        digests.push(value["resultDigest"].clone());
    }
    assert_eq!(digests[0], digests[1]);

    // DT29: a bridge that lost its record reads the operation from the devices.
    bridge
        .call(json!({"cmd": "forget", "connection": connection, "operation_id": op2}))
        .unwrap();
    let recovered = bridge
        .call(json!({"cmd": "get", "connection": connection, "operation_id": op2}))
        .unwrap();
    assert!(["signed", "returned"].contains(&recovered["state"].as_str().unwrap()));
    assert_eq!(
        bridge
            .call(json!({"cmd": "get", "connection": connection, "operation_id": "d5".repeat(32)})),
        Err("NOT_FOUND".into())
    );

    // DT24 and DT30: B crashes after it took an operation. A restart
    // reconciles without signing twice; revoking B ends what it held.
    let mut held = None;
    for delay in [600u64, 300, 120, 30] {
        let value = sign(
            &mut second_browser,
            &format!("Crash {delay}"),
            json!({"connection": connection2}),
        )
        .unwrap();
        let op = value["operationId"].as_str().unwrap().to_string();
        let on_b = eventually(30, || web_request(&env.b, http, &op));
        std::thread::scope(|s| {
            s.spawn(|| {
                let _ = env.b.decide(http, &on_b, true);
            });
            std::thread::sleep(Duration::from_millis(delay));
            let child = &mut env.children.0[env.daemons[1]];
            let _ = child.kill();
            let _ = child.wait();
        });
        let _ = env.a.rpc(http, "connect/sync", Value::Null);
        let all = env
            .a
            .rpc(http, "approval/list", json!({"all": true}))
            .unwrap();
        let taken = all
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["detail"]["operation_id"] == op.as_str() && r["state"] == "elsewhere");
        let page = second_browser
            .call(json!({"cmd": "get", "connection": connection2, "operation_id": op}))
            .unwrap();
        let open = !["signed", "failed", "returned"].contains(&page["state"].as_str().unwrap());
        if taken && open && held.is_none() {
            held = Some(op);
            break;
        }
        // DT24: restart, log in, reconcile; at most one attestation.
        env.restart(1);
        env.b.login(http, 41).unwrap();
        let _ = env.b.rpc(http, "connect/sync", Value::Null);
        let page = second_browser
            .call(json!({"cmd": "get", "connection": connection2, "operation_id": op, "wait_ms": 20000, "until": ["signed", "failed"]}))
            .unwrap();
        assert!(
            ["signed", "failed"].contains(&page["state"].as_str().unwrap()),
            "{page}"
        );
        let history = env.b.run(&["attest", "history"]);
        let approval = env
            .b
            .rpc(http, "approval/list", json!({"all": true}))
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["detail"]["operation_id"] == op.as_str())
            .unwrap()["id"]
            .clone();
        assert!(
            history
                .as_array()
                .unwrap()
                .iter()
                .filter(|h| h["approval"] == approval)
                .count()
                <= 1
        );
    }
    let held = held.expect("B was stopped after it took an operation");
    let devices = env.a.run(&["device", "list"]);
    let b_id = devices
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["current"] == false)
        .unwrap()["device_id"]
        .as_str()
        .unwrap()
        .to_string();
    let revoke = env.a.run(&["device", "revoke", &b_id]);
    assert_eq!(revoke["type"], "device_revoke");
    assert_eq!(env.a.decide(http, &revoke, true).unwrap()["state"], "done");
    // DT30: the request B held ends with DEVICE_REVOKED.
    let page = second_browser
        .call(json!({"cmd": "get", "connection": connection2, "operation_id": held}))
        .unwrap();
    assert_eq!(page["state"], "failed");
    assert_eq!(page["error"], "DEVICE_REVOKED");
    // DT25: the pairing B granted is gone; the one A granted stays.
    assert_eq!(
        sign(&mut bridge, "after revocation", json!({})),
        Err("NOT_PAIRED".into())
    );
    sign(
        &mut second_browser,
        "after revocation",
        json!({"connection": connection2}),
    )
    .unwrap();
    env.finish();
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC, the private relay (DMSG_CLOUD_DIR), Node and Playwright browsers"]
fn desktop_browser_connect() {
    use dmsg_types::integration::{AppCapability, AppRegistration, SigningProfile};
    let mut env = Env::start("browser", "");
    let account = env.pair();
    let client = env.http.clone();
    let http = &client;
    let (origin, stranger) = env.serve_web();
    env.deployment.register_app(&AppRegistration {
        version: 1,
        environment: dmsg_types::Environment::Local,
        app_id: "token-list".into(),
        config_version: 1,
        origins: vec![origin.clone()],
        product_ids: vec![],
        capabilities: vec![AppCapability::SignDocument],
        profiles: vec![SigningProfile::TextStatementV1],
        authentication_receiver: env.deployment.user,
        action_authority: env.deployment.user,
        action_schema: None,
        paused: false,
    });
    let request = env.b.run(&["device", "formal-approve", "on"]);
    assert_eq!(env.b.decide(http, &request, true).unwrap()["state"], "done");
    let issuer = format!("https://dmsg.test/u/{account}");

    let browsers = std::env::var("DMSG_TEST_BROWSERS").unwrap_or_else(|_| "chromium".into());
    for name in browsers.split(',').map(str::trim) {
        let mut browser = Headless::browser(name, &env.connect);
        // connect-v1 §2.2: no COOP same-origin, no COEP, no framing.
        let headers = browser.call(json!({"cmd": "headers"})).unwrap();
        let csp = headers["content-security-policy"].as_str().unwrap();
        assert!(csp.contains("frame-ancestors 'none'") && csp.contains("script-src 'self'"));
        assert_eq!(headers["cross-origin-opener-policy"], "unsafe-none");
        assert_eq!(headers["referrer-policy"], "no-referrer");
        assert!(headers.get("cross-origin-embedder-policy").is_none());

        // DT27, pairing: the device opens the link; the page shows its label.
        let invite = env.b.rpc(http, "connect/invite", Value::Null).unwrap();
        let page = browser
            .call(json!({"cmd": "pair", "url": invite["url"]}))
            .unwrap();
        assert_eq!(page["state"], "waiting", "{name}: {page}");
        assert_eq!(page["account"], account.as_str());
        let candidates = eventually(30, || {
            let found = env
                .b
                .rpc(
                    http,
                    "connect/candidates",
                    json!({"invite": invite["invite_id"]}),
                )
                .unwrap();
            (!found["candidates"].as_array().unwrap().is_empty()).then_some(found)
        });
        let candidate = &candidates["candidates"][0];
        assert_eq!(candidate["pairing_id"], page["pairing"]);
        let label = candidate["label"].as_str().unwrap();
        let expected = match name {
            "firefox" => "Firefox",
            "webkit" => "Safari",
            _ => "Chrome",
        };
        assert!(label.starts_with(expected), "{name}: label {label}");
        env.b
            .rpc(
                http,
                "connect/grant",
                json!({"invite": invite["invite_id"], "pairing": candidate["pairing_id"], "human": true}),
            )
            .unwrap();
        let paired = browser.call(json!({"cmd": "await_paired"})).unwrap();
        assert_eq!(paired["state"], "active", "{name}: {paired}");

        // DT20: an origin the app did not register gets no connection.
        let other = browser
            .call(json!({"cmd": "open", "origin": stranger}))
            .unwrap();
        assert_eq!(
            browser.call(json!({"cmd": "connect", "app": other["app"]})),
            Err("APP_NOT_REGISTERED".into())
        );

        // DT27, handshake, signature and acknowledgement.
        let app = browser
            .call(json!({"cmd": "open", "origin": origin}))
            .unwrap()["app"]
            .clone();
        let methods = browser.call(json!({"cmd": "connect", "app": app})).unwrap();
        assert!(
            methods["methods"]
                .as_array()
                .unwrap()
                .contains(&json!("signDocument"))
        );
        let created = browser
            .call(json!({"cmd": "sign_document", "app": app, "text": format!("Signed in {name}"), "account": account, "issuer": issuer}))
            .unwrap();
        assert_eq!(created["state"], "awaiting_user", "{name}: {created}");
        // Only Safari asks for a click in the window before creating (§4.1).
        assert_eq!(created["prompted"], name == "webkit", "{name}");
        let op = created["operationId"].as_str().unwrap().to_string();
        let window = browser.call(json!({"cmd": "popup", "app": app})).unwrap();
        let link = format!("dmsg://connect/request?account={account}&request=");
        assert!(
            window["links"]
                .as_array()
                .unwrap()
                .iter()
                .any(|l| l.as_str().unwrap_or("").starts_with(&link)),
            "{name}: {window}"
        );
        let shown = eventually(30, || web_request(&env.b, http, &op));
        assert_eq!(shown["detail"]["origin"], origin.as_str());
        assert_eq!(shown["detail"]["pairing_label"], label);
        assert_eq!(env.b.decide(http, &shown, true).unwrap()["state"], "done");
        let signed = browser
            .call(json!({"cmd": "get", "app": app, "operation_id": op, "wait_ms": 30000, "until": ["signed"]}))
            .unwrap();
        assert_eq!(signed["state"], "signed", "{name}: {signed}");
        let digest = signed["resultDigest"].clone();
        let acked = browser
            .call(json!({"cmd": "ack", "app": app, "operation_id": op, "result_digest": digest}))
            .unwrap();
        assert_eq!(acked["state"], "returned");
        let again = browser
            .call(json!({"cmd": "get", "app": app, "operation_id": op}))
            .unwrap();
        assert_eq!(again["state"], "returned");

        // Closing the bridge window disconnects the page; the operation stays.
        browser
            .call(json!({"cmd": "close_popup", "app": app}))
            .unwrap();
        assert_eq!(
            browser.call(json!({"cmd": "get", "app": app, "operation_id": op})),
            Err("DISCONNECTED".into())
        );
        let _ = browser.call(json!({"cmd": "quit"}));
    }
    env.finish();
}

/// The texts of a channel's messages this device read.
fn texts(messages: &Value) -> Vec<String> {
    messages
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["text"].as_str().unwrap().to_string())
        .collect()
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_channels() {
    let mut env = Env::launch(
        "channels",
        Options {
            proxies: true,
            ..Options::default()
        },
    );
    let http = env.http.clone();
    let (a, b) = (&env.a, &env.b);
    // Two accounts: A owns the channel, B joins it.
    assert_eq!(a.login(&http, 41).unwrap()["state"], "no_account");
    let owner = a.run(&["account", "create"])["account"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(b.login(&http, 60).unwrap()["state"], "no_account");
    let member = b.run(&["account", "create"])["account"]
        .as_str()
        .unwrap()
        .to_string();

    // A channel, its first epoch, a message and a file before the invitation.
    let created = a.run(&["channel", "create", "Real collaborative channel"]);
    let id = created["id"].as_str().unwrap().to_string();
    assert_eq!(created["ledger"]["epoch"], 1);
    assert_eq!(created["ledger"]["status"], "active");
    a.run(&["channel", "send", &id, "owner history before invitation"]);
    let file = env.dir.join("channel-history.bin");
    std::fs::write(&file, vec![73u8; 1024 * 1024 + 17]).unwrap();
    let item = a.run(&["files", "add", file.to_str().unwrap()])[0]["file"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let shared = a.run(&[
        "channel",
        "send",
        &id,
        "historical attachment",
        "--file",
        &item,
    ]);
    let attachment = shared["receipt"]["seq"].as_u64().unwrap();

    // A new epoch before the invitation keeps what was written from the
    // member. Its activation commits but the reply is lost: the retry, or
    // A's daemon first, settles it by request ID, and epoch 2 opens.
    let relay_proxy = env.relay_proxy.as_ref().unwrap();
    relay_proxy.lose_next("POST", "/rotation/activate");
    assert_eq!(a.fail(&["channel", "rekey", &id]), "EXECUTION_UNKNOWN");
    assert_eq!(relay_proxy.pending(), 0);
    let rotated = a.run(&["channel", "rotate", &id]);
    assert_eq!(rotated["ledger"]["epoch"], 2);
    assert_eq!(rotated["readable_epochs"], json!([1, 2]));

    // The invitation carries epoch 2's key: B joins it without a rotation.
    let invitation = a.run(&["channel", "invite", &id, &member]);
    assert_eq!(invitation["account"], member.as_str());
    let joined = b.run(&["channel", "accept", &invitation.to_string()]);
    assert_eq!(joined["status"], "active");
    assert_eq!(joined["epoch"], 2);
    assert_eq!(joined["members"][&member]["joined_epoch"], 2);

    // B reads from epoch 2 only: epoch-1 messages are skipped by the relay.
    assert_eq!(
        texts(&b.run(&["channel", "read", &id])),
        Vec::<String>::new()
    );
    assert_eq!(b.run(&["channel", "show", &id])["message_cursor"], 2);
    let out = env.dir.join("attachment-early.bin");
    assert_eq!(
        b.fail(&[
            "channel",
            "download",
            &id,
            &attachment.to_string(),
            "-o",
            out.to_str().unwrap()
        ]),
        "NOT_FOUND"
    );
    a.run(&["channel", "send", &id, "new shared epoch message"]);
    // The hint socket tells B's daemon how far the channel reaches without
    // its messages; a list on screen then reads them ahead.
    eventually(60, || {
        (b.run(&["channel", "show", &id])["news"] == true).then_some(())
    });
    assert_eq!(
        texts(&b.rpc(&http, "channel/messages", json!({"id": id})).unwrap()),
        Vec::<String>::new()
    );
    assert_eq!(
        b.rpc(&http, "channel/catch_up", json!({"id": id})).unwrap()["received"],
        1
    );
    let seen = b.rpc(&http, "channel/messages", json!({"id": id})).unwrap();
    assert_eq!(texts(&seen), ["new shared epoch message"]);
    b.run(&["channel", "send", &id, "member reply"]);
    assert!(texts(&a.run(&["channel", "read", &id])).contains(&"member reply".to_string()));

    // An image of two chunks shown in place on either device, and the
    // names the accounts publish: the daemons wait on the relay and the
    // user homes without holding their clients.
    let mut png = vec![9u8; 1024 * 1024 + 8];
    png[..8].copy_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    let picture = env.dir.join("channel-image.png");
    std::fs::write(&picture, &png).unwrap();
    let item = a.run(&["files", "add", picture.to_str().unwrap()])[0]["file"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let image = a.run(&["channel", "send", &id, "a picture", "--file", &item]);
    b.run(&["channel", "read", &id]);
    let url = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&png)
    );
    for desktop in [a, b] {
        let shown = desktop
            .rpc(
                &http,
                "channel/preview",
                json!({"id": id, "seq": image["receipt"]["seq"]}),
            )
            .unwrap();
        assert_eq!(shown["url"], url.as_str());
    }
    let mut principal = a.run(&["profile", "show"]);
    principal["name"] = "Channel owner".into();
    let path = env.dir.join("channel-owner-principal.json");
    std::fs::write(&path, serde_json::to_vec(&principal).unwrap()).unwrap();
    a.run(&["profile", "publish", path.to_str().unwrap()]);
    // Names answer from the cache at once and refresh behind it.
    let names = eventually(60, || {
        let names = b
            .rpc(&http, "channel/names", json!({"accounts": [owner, member]}))
            .unwrap();
        (names[&owner]["name"] == "Channel owner").then_some(names)
    });
    assert!(names[&member]["name"].is_null(), "{names}");

    // B answers a message of A, A edits it and withdraws another; each shows
    // through the message it names, on B's device as on A's.
    let refer =
        |sent: &Value| json!({"seq": sent["receipt"]["seq"], "digest": sent["receipt"]["digest"]});
    let draft = a.run(&["channel", "send", &id, "to be edited"]);
    let doomed = a.run(&["channel", "send", &id, "to be withdrawn"]);
    b.run(&["channel", "read", &id]);
    b.rpc(&http, "channel/send", json!({"id": id, "text": "an answer", "reply_to": refer(&draft), "message_id": "7".repeat(64)}))
        .unwrap();
    a.rpc(
        &http,
        "channel/send",
        json!({"id": id, "text": "edited", "edit_of": refer(&draft), "message_id": "8".repeat(64)}),
    )
    .unwrap();
    a.rpc(
        &http,
        "channel/send",
        json!({"id": id, "retract": refer(&doomed), "message_id": "9".repeat(64)}),
    )
    .unwrap();
    // Another account cannot edit A's message.
    assert_eq!(
        b.rpc(
            &http,
            "channel/send",
            json!({"id": id, "text": "mine", "edit_of": refer(&draft)})
        )
        .unwrap_err(),
        "FORBIDDEN"
    );
    b.run(&["channel", "read", &id]);
    let shown = b.rpc(&http, "channel/messages", json!({"id": id})).unwrap();
    let at = |seq: &Value| {
        shown
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["seq"] == *seq)
            .unwrap()
            .clone()
    };
    let edited = at(&draft["receipt"]["seq"]);
    assert_eq!(edited["text"], "edited");
    assert!(edited["edited_at"].is_u64());
    let withdrawn = at(&doomed["receipt"]["seq"]);
    assert_eq!(
        (withdrawn["retracted"].clone(), withdrawn["text"].clone()),
        (json!(true), json!(""))
    );
    let answer = shown
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["text"] == "an answer")
        .unwrap();
    assert_eq!(answer["reply_to"]["seq"], draft["receipt"]["seq"]);
    assert!(!texts(&shown).contains(&"mine".to_string()));
    // B's unread count follows what it marks read; its devices report the
    // delivery on their own, and a read receipt only when B says so (C04).
    let view = b.rpc(&http, "channel/show", json!({"id": id})).unwrap();
    assert!(view["unread"].as_u64().unwrap() > 0, "{view}");
    let through = view["message_cursor"].clone();
    let marked = b
        .rpc(
            &http,
            "channel/mark",
            json!({"id": id, "through": through, "receipt": true}),
        )
        .unwrap();
    assert_eq!(marked["unread"], 0);
    let receipts = eventually(60, || {
        let receipts = a.rpc(&http, "channel/receipts", json!({"id": id})).ok()?;
        (receipts["cursors"][&member]["read"] == through).then_some(receipts)
    });
    assert!(receipts["cursors"][&member]["delivered"].as_u64() >= through.as_u64());
    // Search finds what this device read, never a withdrawn message.
    assert_eq!(
        texts(&b.run(&["channel", "search", &id, "EDITED"])),
        ["edited"]
    );
    assert!(texts(&b.run(&["channel", "search", &id, "withdrawn"])).is_empty());
    // A renames and mutes the channel for its account alone.
    let renamed = a.run(&[
        "channel",
        "settings",
        &id,
        "--name",
        "Renamed here",
        "--mute",
        "true",
    ]);
    assert_eq!(
        (renamed["name"].clone(), renamed["muted"].clone()),
        (json!("Renamed here"), json!(true))
    );
    assert_ne!(b.run(&["channel", "show", &id])["name"], "Renamed here");
    // Locked, B learns only that messages arrived, through its account's
    // hint channel (A4.5). The relay hints a channel's members at most once
    // every five seconds.
    b.hints_connected();
    let mut events = b.app_socket();
    b.run(&["lock"]);
    std::thread::sleep(Duration::from_secs(6));
    a.run(&["channel", "send", &id, "while B is locked"]);
    let hint = await_event(&mut events, "hint", "kind", "channel");
    assert_eq!(hint["data"], json!({"kind": "channel"}));
    assert_eq!(b.login(&http, 60).unwrap()["state"], "unlocked");

    // History: A seals epoch 1 to B's devices; B's next read opens the
    // granted epoch and reads the messages it skipped there.
    let granted = a.run(&["channel", "history", &id, &member, "1", "1"]);
    assert_eq!(granted["members"][&member]["history"], json!([[1, 1]]));
    let backfilled = b.run(&["channel", "read", &id]);
    assert!(texts(&backfilled).contains(&"owner history before invitation".to_string()));
    let out = env.dir.join("attachment.bin");
    let downloaded = b.run(&[
        "channel",
        "download",
        &id,
        &attachment.to_string(),
        "-o",
        out.to_str().unwrap(),
    ]);
    assert_eq!(downloaded["size"], 1024 * 1024 + 17);
    assert_eq!(std::fs::read(&out).unwrap(), vec![73u8; 1024 * 1024 + 17]);
    // The download cached the attachment's chunks for reading offline: a sync
    // that moves something keeps them, and a download works from them.
    b.run(&["vault", "add", "--title", "moves a sync"]);
    assert_eq!(b.run(&["sync"])["collected"], 0);
    std::fs::remove_file(&out).unwrap();
    b.run(&[
        "channel",
        "download",
        &id,
        &attachment.to_string(),
        "-o",
        out.to_str().unwrap(),
    ]);
    assert_eq!(std::fs::read(&out).unwrap(), vec![73u8; 1024 * 1024 + 17]);

    // Ownership moves to B and back: proposed, accepted by the target
    // device, committed by the owner.
    let proposal = a.run(&["channel", "transfer", "propose", &id, &member]);
    let accepted = b.run(&["channel", "transfer", "accept", &proposal.to_string()]);
    let moved = a.run(&["channel", "transfer", "commit", &accepted.to_string()]);
    assert_eq!(moved["owner"], member.as_str());
    let back = b.run(&["channel", "transfer", "propose", &id, &owner]);
    let accepted = a.run(&["channel", "transfer", "accept", &back.to_string()]);
    let returned = b.run(&["channel", "transfer", "commit", &accepted.to_string()]);
    assert_eq!(returned["owner"], owner.as_str());

    // A billing transfer pauses the channel's messages until it completes;
    // the owner calls one off, and they resume.
    a.run(&["channel", "sponsor", "propose", &id, &member]);
    assert_eq!(
        a.fail(&["channel", "send", &id, "paused"]),
        "MEMBERSHIP_CLOSING"
    );
    assert!(a.run(&["channel", "show", &id])["billing"]["transition"]["id"].is_string());
    a.run(&["channel", "sponsor", "cancel", &id]);
    // The relay releases the payer's budget in the background; a retry with
    // the same message ID goes through once it did.
    eventually(60, || {
        let output = a
            .command(&[
                "channel",
                "send",
                &id,
                "resumed",
                "--message-id",
                &"6".repeat(64),
            ])
            .output()
            .unwrap();
        output.status.success().then_some(())
    });

    // B pays for the channel from now on.
    let proposal = a.run(&["channel", "sponsor", "propose", &id, &member]);
    let accepted = b.run(&["channel", "sponsor", "accept", &proposal.to_string()]);
    let billing = a.run(&["channel", "sponsor", "commit", &accepted.to_string()]);
    assert_eq!(billing["billing_account"], member.as_str());

    // B's new device C joins B's account. The synced channel record holds
    // epoch 2's key, and the relay keeps the epoch for an added device.
    let (c, c_daemon) = env.desktop("c");
    let (a, b) = (&env.a, &env.b);
    assert_eq!(c.login(&http, 60).unwrap()["state"], "pairing_required");
    let request = c.run(&["device", "pair-request"]);
    assert_eq!(b.approve_pairing(&http, &request)["state"], "done");
    assert_eq!(c.run(&["unlock"])["state"], "unlocked");
    // No backups: B's channel record, epoch keys included, reaches C
    // through the account's synced content.
    b.run(&["sync"]);
    c.run(&["sync"]);
    let listed = c.run(&["channel", "list"]);
    assert_eq!(listed[0]["id"], id.as_str());
    // The relay finishes moving the billing in the background; until then
    // it refuses new messages with VERSION_CONFLICT.
    eventually(60, || {
        let output = c
            .command(&[
                "channel",
                "send",
                &id,
                "new approved device",
                "--message-id",
                &"5".repeat(64),
            ])
            .output()
            .unwrap();
        output.status.success().then_some(())
    });
    let kept = a.run(&["channel", "show", &id]);
    assert_eq!(kept["ledger"]["epoch"], 2);
    assert_eq!(kept["ledger"]["status"], "active");
    let epoch = |desktop: &Desktop, channel: &str, epoch: u64| {
        eventually(120, || {
            let shown = desktop
                .rpc(&http, "channel/show", json!({"id": channel}))
                .unwrap();
            (shown["ledger"]["epoch"] == epoch && shown["ledger"]["status"] == "active")
                .then_some(shown)
        })
    };

    // C revokes B's first device. A's next read brings it to the relay's
    // notice, which asks for a new epoch; a daemon that may rotate, A's or
    // C's (B is an admin since the transfers), seals it to the rest.
    let b_device = b.run(&["status"])["device_id"]
        .as_str()
        .unwrap()
        .to_string();
    let revoke = c.run(&["device", "revoke", &b_device]);
    assert_eq!(c.decide(&http, &revoke, true).unwrap()["state"], "done");
    a.run(&["channel", "read", &id]);
    epoch(a, &id, 3);
    assert_ne!(
        b.fail(&["channel", "send", &id, "revoked device cannot send"]),
        ""
    );
    c.run(&["channel", "read", &id]);

    // Removing B: the relay refuses it at once, and A's daemon seals a new
    // epoch that isolates it.
    a.run(&["channel", "remove", &id, &member]);
    let removed = epoch(a, &id, 4);
    assert!(removed["ledger"]["members"].get(&member).is_none());
    assert_ne!(
        c.fail(&["channel", "send", &id, "removed member cannot send"]),
        ""
    );

    // C's channel state stays on the device across a restart.
    env.relaunch(&c, c_daemon);
    let a = &env.a;
    assert_eq!(c.login(&http, 60).unwrap()["state"], "unlocked");
    let offline = c.rpc(&http, "channel/messages", json!({"id": id})).unwrap();
    assert!(texts(&offline).contains(&"new approved device".to_string()));

    // Roles, leaving, archiving and reopening, on a second channel.
    let second = a.run(&["channel", "create", "Second channel"])["id"]
        .as_str()
        .unwrap()
        .to_string();
    // A withdrawn invitation cannot be accepted; a new one can.
    let withdrawn = a.run(&["channel", "invite", &second, &member]);
    a.run(&[
        "channel",
        "uninvite",
        &second,
        withdrawn["invitation"].as_str().unwrap(),
    ]);
    assert_eq!(
        c.fail(&["channel", "accept", &withdrawn.to_string()]),
        "FORBIDDEN"
    );
    let invitation = a.run(&["channel", "invite", &second, &member]);
    let joined = c.run(&["channel", "accept", &invitation.to_string()]);
    assert_eq!(joined["status"], "active");
    c.run(&["channel", "send", &second, "member message"]);
    let promoted = a.run(&["channel", "role", &second, &member, "admin"]);
    assert_eq!(promoted["members"][&member]["role"], "admin", "{promoted}");
    // Only the owner changes roles, an admin included.
    c.fail(&["channel", "role", &second, &member, "member"]);
    let demoted = a.run(&["channel", "role", &second, &member, "member"]);
    assert_eq!(demoted["members"][&member]["role"], "member");
    c.run(&["channel", "leave", &second]);
    let left = epoch(a, &second, 2);
    assert!(left["ledger"]["members"].get(&member).is_none(), "{left}");
    c.fail(&["channel", "send", &second, "after leaving"]);
    let archived = a.run(&["channel", "archive", &second]);
    assert_eq!(archived["status"], "archived", "{archived}");
    a.fail(&["channel", "send", &second, "while archived"]);
    let reopened = a.run(&["channel", "reactivate", &second]);
    assert_eq!(reopened["ledger"]["status"], "active", "{reopened}");
    a.run(&["channel", "send", &second, "reopened"]);
    assert!(texts(&a.run(&["channel", "read", &second])).contains(&"reopened".to_string()));
    env.finish();
}

/// A PKCS#8 PEM of the Ed25519 seed `[seed; 32]`, as identity files hold it.
fn ed25519_pem(seed: u8) -> String {
    let mut der = hex::decode("302e020100300506032b657004220420").unwrap();
    der.extend([seed; 32]);
    use base64::engine::general_purpose::STANDARD;
    format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        STANDARD.encode(der)
    )
}

/// A balance as `payer balance` reports it.
fn balance(desktop: &Desktop, ledger: &Principal) -> u128 {
    desktop.run(&["payer", "balance", &ledger.to_text()])["balance"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

/// Send `amount` from the login `seed`'s own account to `to` on a test
/// ledger, as a wallet outside dMsg would; returns the block.
fn ledger_transfer(
    d: &support::Deployment,
    ledger: Principal,
    seed: u8,
    to: icrc_ledger_types::icrc1::account::Account,
    amount: u128,
) -> u64 {
    use icrc_ledger_types::icrc1::transfer::{TransferArg, TransferError};
    let reply =
        d.ic.update_call(
            ledger,
            Principal::from_text(login_principal(seed)).unwrap(),
            "icrc1_transfer",
            candid::encode_one(TransferArg {
                from_subaccount: None,
                to,
                fee: None,
                created_at_time: None,
                memo: None,
                amount: amount.into(),
            })
            .unwrap(),
        )
        .unwrap();
    let block: Result<candid::Nat, TransferError> = candid::decode_one(&reply).unwrap();
    block.unwrap().0.try_into().unwrap()
}

/// Set a test ledger's network fee.
fn set_ledger_fee(d: &support::Deployment, ledger: Principal, fee: u128) {
    d.ic.update_call(ledger, d.peer, "set_fee", candid::encode_one(fee).unwrap())
        .unwrap();
}

/// An approval request's state.
fn approval_state(desktop: &Desktop, request: &Value) -> String {
    desktop.run(&["approvals", "show", request["id"].as_str().unwrap()])["state"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_bound_login_claims_legacy_name() {
    let env = Env::start("bound-login-claim", "");
    let a = &env.a;
    let http = &env.http;
    assert_eq!(a.login(http, 41).unwrap()["state"], "no_account");
    let account = a.run(&["account", "create"])["account"].clone();
    let price = || a.run(&["handle", "price", "legacy_probe"]);
    assert_eq!(price()["claim"]["claimable"], false);

    // The legacy owner is login 42. Binding proves control and supplies
    // its live delegation without replacing login 41 on this account.
    let binding = a.bind_login(http, 42);
    assert_eq!(price()["claim"]["claimable"], false);
    assert_eq!(a.decide(http, &binding, true).unwrap()["state"], "done");
    assert_eq!(price()["claim"]["claimable"], true);
    assert_eq!(price()["claim"]["login"], login_principal(41));

    let claim = a.run(&["handle", "claim", "legacy_probe"]);
    assert_eq!(claim["detail"]["caller"], login_principal(42));
    assert_eq!(a.decide(http, &claim, true).unwrap()["state"], "done");
    assert_eq!(
        a.run(&["handle", "resolve", "legacy_probe"])["account"],
        account
    );
    assert_eq!(price()["claim"]["login"], login_principal(41));

    let removal = a.run(&["account", "unbind", &login_principal(42)]);
    assert_eq!(a.decide(http, &removal, true).unwrap()["state"], "done");
    assert_eq!(price()["claim"]["claimable"], false);
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_promotions() {
    let env = Env::launch(
        "promotions",
        Options {
            promotions: true,
            ..Options::default()
        },
    );
    let a = &env.a;
    let http = &env.http;
    assert_eq!(a.login(http, 42).unwrap()["state"], "no_account");
    let account = a.run(&["account", "create"])["account"].clone();
    let preview = a.run(&["plan", "redeem", "SMOKE-PLUS", "--preview"]);
    assert_eq!(preview["account"], account);
    assert_eq!(preview["eligible"], true);
    assert_eq!(a.run(&["plan", "status"])["plan"], "Free");
    let request = json!({"account":account,"code":"SMOKE-PLUS","request_id":"a1".repeat(32)});
    let r = a.rpc(http, "plan/redeem", request.clone()).unwrap();
    assert_eq!(r["status"], "applied", "{r}");
    assert_eq!(r["synced"], true, "{r}");
    assert_eq!(
        a.rpc(http, "plan/redeem", request).unwrap()["grant_id"],
        r["grant_id"]
    );
    let plan = a.run(&["plan", "status"]);
    assert_eq!(plan["plan"], "Plus");
    assert_eq!(plan["current"]["method"], "Promo");
    assert_eq!(plan["storage_available"], false);
    let history = a.run(&["plan", "promo-history"]);
    assert_eq!(history["redemptions"][0]["grant_id"], r["grant_id"]);
}

#[test]
#[ignore = "requires the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn hosted_agent_seats_follow_the_account_across_two_devices() {
    let env = Env::launch(
        "hosted-agent-seats",
        Options {
            promotions: true,
            ..Options::default()
        },
    );
    let account = env.pair();
    let (a, b, http) = (&env.a, &env.b, &env.http);
    let create =
        |device: &Desktop, label: &str| device.rpc(http, "agent/create", json!({"label":label}));
    let remove = |device: &Desktop, label: &str| {
        device
            .rpc(http, "agent/remove", json!({"agent":label}))
            .unwrap()
    };
    let usage = |device: &Desktop| device.run(&["agent", "id", "quota"]);

    let shared = create(a, "shared").unwrap();
    a.run(&["agent", "id", "pause", "shared", "on"]);
    assert_eq!(create(b, "other"), Err("QUOTA_EXCEEDED".into()));
    let rejected_key = dmsg_client::agents::agent_item(&account, "other");
    assert_eq!(
        b.rpc(http, "vault/show", json!({"id":rejected_key})),
        Err("NOT_FOUND".into())
    );
    a.run(&["agent", "id", "pause", "shared", "off"]);
    assert_eq!(usage(b), json!({"limit":1, "used":1}));
    a.run(&["sync"]);
    b.run(&["sync"]);
    assert_eq!(create(b, "shared").unwrap()["agent_id"], shared["agent_id"]);
    remove(a, "shared");
    assert_eq!(create(a, "other"), Err("QUOTA_EXCEEDED".into()));
    remove(b, "shared");
    assert_eq!(usage(a)["used"], 0);
    create(a, "other").unwrap();

    let r = a
        .rpc(
            http,
            "plan/redeem",
            json!({"account":account,"code":"SMOKE-PLUS","request_id":"a8".repeat(32)}),
        )
        .unwrap();
    assert_eq!(r["synced"], true);
    create(a, "second").unwrap();
    create(b, "third").unwrap();
    assert_eq!(usage(a), json!({"limit":3, "used":3}));
    assert_eq!(create(b, "fourth"), Err("QUOTA_EXCEEDED".into()));
    assert_eq!(a.run(&["plan", "status"])["limits"]["agent_ids"], 3);
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_commerce() {
    use dmsg_types::integration::{AppCapability, AppRegistration};
    let mut env = Env::launch(
        "commerce",
        Options {
            proxies: true,
            ..Options::default()
        },
    );
    let http = env.http.clone();
    let d = &env.deployment;
    // dMsg's own checkouts carry the origin https://dmsg.net (plan D-19).
    d.register_app(&AppRegistration {
        version: 1,
        environment: dmsg_types::Environment::Local,
        app_id: "dmsg".into(),
        config_version: 1,
        origins: vec!["https://dmsg.net".into()],
        product_ids: vec!["dmsg".into()],
        capabilities: vec![AppCapability::Checkout],
        profiles: vec![],
        authentication_receiver: d.user,
        action_authority: d.user,
        action_schema: None,
        paused: false,
    });
    let (commerce, handle, ledger, ledger_usdt) = (d.commerce, d.handle, d.ledger, d.ledger_usdt);
    // The prices registered at deployment lapsed when PocketIC went live.
    for asset in [ledger, ledger_usdt] {
        let reply =
            d.ic.update_call(
                commerce,
                d.peer,
                "publish_settlement_price",
                candid::encode_args((asset, 1_000_000u128, 30 * dmsg_types::MINUTE)).unwrap(),
            )
            .unwrap();
        candid::decode_one::<dmsg_types::Result<dmsg_types::integration_billing::SettlementAsset>>(
            &reply,
        )
        .unwrap()
        .unwrap();
    }
    let lose_ledger_reply = |ledger: Principal| {
        d.ic.update_call(
            ledger,
            d.peer,
            "lose_next_response",
            candid::encode_args(()).unwrap(),
        )
        .unwrap();
    };
    let ic_proxy = env.ic_proxy.as_ref().unwrap();
    let a = &env.a;
    // The login 42 is the funded wallet, the neuron's hotkey and the
    // legacy owner of `legacy_probe`.
    assert_eq!(a.login(&http, 42).unwrap()["state"], "no_account");
    let account = a.run(&["account", "create"])["account"]
        .as_str()
        .unwrap()
        .to_string();
    let enable = a.run(&["device", "formal-approve", "on"]);
    assert_eq!(a.decide(&http, &enable, true).unwrap()["state"], "done");
    assert_eq!(a.run(&["plan", "status"])["plan"], "Free");
    // The catalog the plan cards read, and what each paid plan offers a
    // free account: a subscription from now, in cash or with PANDA.
    let catalog = a.rpc(&http, "plan/catalog", Value::Null).unwrap();
    let plans = catalog["plans"].as_array().unwrap();
    assert!(
        plans
            .iter()
            .any(|p| p["plan_id"] == "Plus" && p["price_cents"].as_u64().unwrap_or(0) > 0)
    );
    assert!(plans.iter().all(|p| p["limits"]["storage_bytes"].is_u64()));
    assert!(catalog["storage_products"].is_array());
    let status = a
        .rpc(&http, "plan/status", json!({ "refresh": false }))
        .unwrap();
    let plus = status["offers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["plan"] == "Plus")
        .unwrap()
        .clone();
    assert_eq!(plus["action"], "subscribe");
    assert_eq!(plus["sku"], "plus");
    assert_eq!(plus["methods"], json!(["Cash", "Panda"]));
    assert_eq!(status["storage_available"], false);

    // Cash on ckUSDC. The merchant's reply to opening the order is lost,
    // then the ledger's reply to the funding transfer: each retry reads the
    // service and resends the same bytes, and the wallet pays once.
    let quote = a.run(&["plan", "quote", "plus", &ledger.to_text()]);
    let id = quote["id"].as_str().unwrap().to_string();
    assert_eq!(quote["terms"]["method"], "Cash");
    assert_eq!(quote["terms"]["asset"], "CkUsdc");
    let before = balance(a, &ledger);
    ic_proxy.lose_next("POST", &format!("/canister/{commerce}/call"));
    let request = a.run(&["plan", "checkout", &id]);
    assert_eq!(request["type"], "checkout");
    assert_eq!(
        request["detail"]["terms"]["amount"],
        quote["terms"]["amount"]
    );
    assert_eq!(
        a.decide(&http, &request, true),
        Err("EXECUTION_UNKNOWN".into())
    );
    assert_eq!(ic_proxy.pending(), 0);
    assert_eq!(a.run(&["plan", "order", &id])["status"], "AwaitingFunding");
    lose_ledger_reply(ledger);
    a.rpc(&http, "approval/reconcile", Value::Null).unwrap();
    assert_eq!(approval_state(a, &request), "unknown");
    a.rpc(&http, "approval/reconcile", Value::Null).unwrap();
    assert_eq!(approval_state(a, &request), "done");
    assert_eq!(a.run(&["plan", "order", &id])["status"], "Applied");
    let charged = before - balance(a, &ledger);
    let terms = &quote["terms"];
    let number = |v: &Value| v.as_str().unwrap().parse::<u128>().unwrap();
    assert_eq!(
        charged,
        number(&terms["amount"]) + number(&terms["fee_reserve"]) + number(&terms["network_fee"])
    );
    assert_eq!(a.run(&["plan", "status"])["plan"], "Plus");
    // A first cash purchase has an unused-time refund window.
    let refundable = a.run(&["plan", "refund-quote", &id]);
    assert_eq!(refundable["order"], id.as_str());
    assert_eq!(a.run(&["plan", "order", &id])["status"], "Applied");

    // A deposit beyond the order returns to its source. The ledger's fee
    // has risen, so the refund is refused once (BadFee); its recipient, the
    // wallet, revises it to the fee the ledger asks for and sends it.
    let order = dmsg_types::Hash::new(hex::decode(&id).unwrap().try_into().unwrap());
    let payer = Principal::from_text(login_principal(42)).unwrap();
    let view: dmsg_types::Result<dmsg_types::integration_billing::CheckoutView> =
        candid::decode_one(
            &d.ic
                .query_call(
                    commerce,
                    payer,
                    "get_checkout",
                    candid::encode_one(order).unwrap(),
                )
                .unwrap(),
        )
        .unwrap();
    let deposit = view.unwrap().quote.cash.deposit;
    let before = balance(a, &ledger);
    let extra = ledger_transfer(d, ledger, 42, deposit, 5_000);
    let checked: dmsg_types::Result<dmsg_types::integration_billing::CheckoutProgress> =
        candid::decode_one(
            &d.ic
                .update_call(
                    commerce,
                    payer,
                    "check_checkout_funding",
                    candid::encode_args((
                        order,
                        dmsg_types::integration_billing::CashBlock {
                            ledger,
                            block_index: u128::from(extra),
                        },
                    ))
                    .unwrap(),
                )
                .unwrap(),
        )
        .unwrap();
    checked.unwrap();
    set_ledger_fee(d, ledger, 12);
    let refund = a.run(&["plan", "refund", &id, &extra.to_string()]);
    assert_eq!(refund[0]["status"], "Rejected");
    let refund_id = refund[0]["transfer_id"].as_str().unwrap().to_string();
    let transfers = a.run(&["ops", "transfers"]);
    let refused = transfers["transfers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["transfer_id"] == refund_id.as_str())
        .unwrap();
    assert_eq!(refused["status"], "Rejected", "{refused}");
    assert_eq!(refused["expected_fee"], "12");
    assert_eq!(refused["revisable"], true);
    let revised = a.run(&["ops", "revise-transfer", &refund_id, "--fee", "12"]);
    assert_eq!(revised["replaces"], refund_id.as_str());
    let sent = a.run(&[
        "ops",
        "process-transfer",
        revised["transfer_id"].as_str().unwrap(),
    ]);
    assert_eq!(sent["status"], "Succeeded", "{sent}");
    let returned = a.run(&["ops", "transfers"])["transfers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["transfer_id"] == revised["transfer_id"])
        .unwrap()["amount"]
        .as_str()
        .unwrap()
        .parse::<u128>()
        .unwrap();
    assert!(returned > 0 && returned <= 5_000 - 12);
    // The wallet paid the deposit and its fee and got the refund back.
    assert_eq!(before - balance(a, &ledger), 5_000 + 10 - returned);

    // Cancelling the first term sends its refund and exposes the shortened
    // service period, while retaining earned revenue in the merchant book.
    let cancelled = a.run(&["plan", "cancel", &id]);
    assert_eq!(cancelled["status"], "Closing");
    assert_eq!(cancelled["refunds"][0]["status"], "Succeeded");
    let closed = a.run(&["plan", "order", &id]);
    assert_eq!(closed["status"], "Closing");
    assert!(closed["expires_at_ms"].as_u64().unwrap() < quote["expires_at_ms"].as_u64().unwrap());
    set_ledger_fee(d, ledger, 10);
    // BadFee invalidated the settlement asset's verification; restoring the
    // fixture fee also requires verifying it before later quotes use it.
    let verified: dmsg_types::Result<()> = candid::decode_one(
        &d.ic
            .update_call(
                commerce,
                d.peer,
                "verify_settlement_asset",
                candid::encode_args((ledger, None::<u128>)).unwrap(),
            )
            .unwrap(),
    )
    .unwrap();
    verified.unwrap();

    // An account with no names reads an empty page; the registry refuses to
    // certify an empty batch.
    assert!(a.run(&["handle", "mine"]).as_array().unwrap().is_empty());

    // The legacy owner claims its name; the registry's reply is lost and
    // the certified owner settles it.
    ic_proxy.lose_next("POST", &format!("/canister/{handle}/call"));
    let request = a.run(&["handle", "claim", "legacy_probe"]);
    assert_eq!(request["type"], "handle");
    assert_eq!(
        a.decide(&http, &request, true),
        Err("EXECUTION_UNKNOWN".into())
    );
    a.rpc(&http, "approval/reconcile", Value::Null).unwrap();
    assert_eq!(approval_state(a, &request), "done");
    assert_eq!(
        a.run(&["handle", "resolve", "legacy_probe"])["account"],
        account.as_str()
    );
    assert_eq!(a.run(&["handle", "mine"])[0]["name"], "legacy_probe");

    // A new name, paid from the wallet: an allowance the registry charges
    // once.
    let price = a.run(&["handle", "price", "desktop_paid"]);
    let price: u128 = price["price"].as_str().unwrap().parse().unwrap();
    let before = balance(a, &d.name_ledger);
    let request = a.run(&["handle", "register", "Desktop_Paid"]);
    assert_eq!(request["type"], "handle");
    assert_eq!(request["detail"]["name"], "Desktop_Paid");
    assert_eq!(a.decide(&http, &request, true).unwrap()["state"], "done");
    assert_eq!(
        a.run(&["handle", "resolve", "desktop_paid"])["account"],
        account.as_str()
    );
    assert_eq!(
        a.run(&["handle", "resolve", "DESKTOP_PAID"])["display_handle"],
        "Desktop_Paid"
    );
    assert_eq!(
        a.run(&["handle", "price", "DESKTOP_PAID"])["display_handle"],
        "Desktop_Paid"
    );
    assert!(
        a.run(&["handle", "mine"])
            .as_array()
            .unwrap()
            .iter()
            .any(|name| name["display_handle"] == "Desktop_Paid")
    );
    // The price, which pays the registry's transfer fee, and the approval's fee.
    assert_eq!(before - balance(a, &d.name_ledger), price + 10);

    // Another account pays for its plan on ckUSDT with the same funded
    // identity, as a wallet file.
    let pem = env.dir.join("wallet.pem");
    std::fs::write(&pem, ed25519_pem(42)).unwrap();
    let pem = pem.to_str().unwrap().to_string();
    let b = &env.b;
    assert_eq!(b.login(&http, 62).unwrap()["state"], "no_account");
    let second = b.run(&["account", "create"])["account"]
        .as_str()
        .unwrap()
        .to_string();
    let enable = b.run(&["device", "formal-approve", "on"]);
    assert_eq!(b.decide(&http, &enable, true).unwrap()["state"], "done");
    let wallet = b.run(&["payer", "use", &pem]);
    assert_eq!(wallet["source"], "pem");

    // The name moves to the other account: the owner offers it, the target
    // accepts, and the owner commits within the acceptance's ten minutes.
    let offered = a.run(&["handle", "transfer", "legacy_probe", &second]);
    let accept = b.run(&["handle", "accept", offered["token"].as_str().unwrap()]);
    assert_eq!(accept["detail"]["action"], "AcceptTransfer");
    assert_eq!(b.decide(&http, &accept, true).unwrap()["state"], "done");
    let commit = a.run(&[
        "handle",
        "commit",
        offered["operation"]["id"].as_str().unwrap(),
    ]);
    assert_eq!(commit["detail"]["to"], second.as_str());
    assert_eq!(a.decide(&http, &commit, true).unwrap()["state"], "done");
    assert_eq!(
        a.run(&["handle", "resolve", "legacy_probe"])["account"],
        second.as_str()
    );

    // The payer reads its orders and replays the original decision.
    let orders = a.run(&["ops", "orders"]);
    assert!(
        orders["orders"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["order_id"] == id.as_str() && o["status"] == "Applied")
    );
    assert_eq!(a.run(&["ops", "reconcile-order", &id])["status"], "Applied");

    // A web application's checkout through the bridge: quoted on the
    // device before it can be approved, then paid by the wallet once.
    let invite = b.rpc(&http, "connect/invite", Value::Null).unwrap();
    let mut bridge = Headless::start(&env, &env.relay);
    let paired = bridge
        .call(json!({"cmd": "pair", "url": invite["url"], "label": "Chrome · Test"}))
        .unwrap();
    b.rpc(
        &http,
        "connect/grant",
        json!({"invite": invite["invite_id"], "pairing": paired["pairingId"], "human": true}),
    )
    .unwrap();
    bridge
        .call(json!({"cmd": "await_grant", "account": second, "timeout_ms": 30000}))
        .unwrap();
    let connection = bridge
        .call(json!({"cmd": "connect", "origin": "https://dmsg.net", "app_id": "dmsg"}))
        .unwrap()["connection"]
        .clone();
    let account_id: dmsg_types::AccountId = second.parse().unwrap();
    let operation = dmsg_types::Hash::new([0x51; 32]);
    let offer: dmsg_types::Result<dmsg_types::integration::BillingOffer> = candid::decode_one(
        &d.ic
            .update_call(
                commerce,
                d.peer,
                "prepare_account_subscription",
                candid::encode_args((
                    "dmsg",
                    dmsg_protocol::billing::beneficiary(d.user, &account_id),
                    "plus",
                    operation,
                ))
                .unwrap(),
            )
            .unwrap(),
    )
    .unwrap();
    let checkout = dmsg_types::integration_billing::CheckoutRequest {
        offer: offer.unwrap(),
        approving_account: account_id,
        product_approval: None,
        method: dmsg_types::integration::SettlementMethod::Cash,
    };
    let operation_id = hex::encode(*operation);
    let created = bridge
        .call(json!({
            "cmd": "create", "connection": connection, "method": "checkout", "operation_id": operation_id,
            "payload": base64::engine::general_purpose::STANDARD.encode(canonical(&checkout)),
        }))
        .unwrap();
    assert_eq!(created["state"], "awaiting_user");
    let shown = eventually(30, || web_request(b, &http, &operation_id));
    assert_eq!(shown["detail"]["method"], "checkout");
    assert_eq!(shown["detail"]["content"]["sku"], "plus");
    assert_eq!(b.decide(&http, &shown, true), Err("INVALID_INPUT".into()));
    let quoted = b
        .rpc(
            &http,
            "approval/quote",
            json!({"id": shown["id"], "selection": ledger_usdt.to_text()}),
        )
        .unwrap();
    assert_ne!(quoted["digest"], shown["digest"]);
    assert_eq!(quoted["detail"]["checkout"]["terms"]["asset"], "CkUsdt");
    assert_eq!(
        b.decide(&http, &shown, true),
        Err("INTEGRITY_FAILED".into())
    );
    assert_eq!(b.decide(&http, &quoted, true).unwrap()["state"], "done");
    let signed = bridge
        .call(json!({"cmd": "get", "connection": connection, "operation_id": operation_id, "wait_ms": 20000, "until": ["signed"]}))
        .unwrap();
    assert_eq!(signed["state"], "signed");
    let order = signed["result"]["orderId"].as_str().unwrap();
    assert!(signed["result"]["checkoutCbor"].is_string());
    assert_eq!(b.run(&["plan", "order", order])["status"], "Applied");
    assert_eq!(b.run(&["plan", "status"])["plan"], "Plus");

    // A PANDA membership backed by the wallet's neuron, asked for by a web
    // application: the device quotes it on the neuron the person picks, and
    // the application applies as soon as its qualification is read.
    let (c, _) = env.desktop("c");
    let d = &env.deployment;
    assert_eq!(c.login(&http, 61).unwrap()["state"], "no_account");
    let third = c.run(&["account", "create"])["account"]
        .as_str()
        .unwrap()
        .to_string();
    let enable = c.run(&["device", "formal-approve", "on"]);
    assert_eq!(c.decide(&http, &enable, true).unwrap()["state"], "done");
    c.run(&["payer", "use", &pem]);
    let quote = c.run(&[
        "plan",
        "quote",
        "plus",
        "--method",
        "panda",
        &"4d".repeat(32),
    ]);
    assert_eq!(quote["terms"]["method"], "Panda");
    let invite = c.rpc(&http, "connect/invite", Value::Null).unwrap();
    let paired = bridge
        .call(json!({"cmd": "pair", "url": invite["url"], "label": "Chrome · Test"}))
        .unwrap();
    c.rpc(
        &http,
        "connect/grant",
        json!({"invite": invite["invite_id"], "pairing": paired["pairingId"], "human": true}),
    )
    .unwrap();
    bridge
        .call(json!({"cmd": "await_grant", "account": third, "timeout_ms": 30000}))
        .unwrap();
    let account_id: dmsg_types::AccountId = third.parse().unwrap();
    let operation = dmsg_types::Hash::new([0x52; 32]);
    let offer: dmsg_types::Result<dmsg_types::integration::BillingOffer> = candid::decode_one(
        &d.ic
            .update_call(
                commerce,
                d.peer,
                "prepare_account_subscription",
                candid::encode_args((
                    "dmsg",
                    dmsg_protocol::billing::beneficiary(d.user, &account_id),
                    "plus",
                    operation,
                ))
                .unwrap(),
            )
            .unwrap(),
    )
    .unwrap();
    let checkout = dmsg_types::integration_billing::CheckoutRequest {
        offer: offer.unwrap(),
        approving_account: account_id,
        product_approval: None,
        method: dmsg_types::integration::SettlementMethod::Panda,
    };
    let operation_id = hex::encode(*operation);
    bridge
        .call(json!({
            "cmd": "create", "connection": connection, "method": "checkout", "operation_id": operation_id,
            "payload": base64::engine::general_purpose::STANDARD.encode(canonical(&checkout)),
        }))
        .unwrap();
    let shown = eventually(30, || web_request(&c, &http, &operation_id));
    let quoted = c
        .rpc(
            &http,
            "approval/quote",
            json!({"id": shown["id"], "selection": "4d".repeat(32)}),
        )
        .unwrap();
    assert_eq!(quoted["detail"]["checkout"]["terms"]["method"], "Panda");
    assert_eq!(c.decide(&http, &quoted, true).unwrap()["state"], "done");
    let signed = bridge
        .call(json!({"cmd": "get", "connection": connection, "operation_id": operation_id, "wait_ms": 20000, "until": ["signed"]}))
        .unwrap();
    assert_eq!(signed["state"], "signed", "{signed}");
    let claim = signed["result"]["orderId"].as_str().unwrap().to_string();
    assert!(signed["result"]["checkoutCbor"].is_string());
    let order = c.run(&["plan", "order", &claim]);
    assert_eq!(order["status"], "Active");
    assert_eq!(order["eligibility"], "Eligible");
    assert_eq!(order["neuron"], "4d".repeat(32));
    // The neuron's controller reads the commitment it backs.
    let claims = c.run(&["ops", "claims"]);
    assert!(
        claims["claims"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["claim_id"] == claim.as_str() && c["status"] == "Active")
    );
    assert!(c.run(&["ops", "sweep"])["swept"].is_u64());

    // A payer with no ckUSDC gets no approval request for a cash checkout:
    // the balance is checked before the checkout can be approved.
    let (broke, _) = env.desktop("broke");
    assert_eq!(broke.login(&http, 43).unwrap()["state"], "no_account");
    broke.run(&["account", "create"]);
    let enable = broke.run(&["device", "formal-approve", "on"]);
    assert_eq!(broke.decide(&http, &enable, true).unwrap()["state"], "done");
    let quote = broke.run(&["plan", "quote", "plus", &ledger.to_text()]);
    assert_eq!(quote["terms"]["method"], "Cash");
    assert_eq!(
        broke
            .rpc(
                &http,
                "plan/checkout",
                json!({"id": quote["id"].as_str().unwrap()}),
            )
            .unwrap_err(),
        "INSUFFICIENT_FUNDS"
    );
    assert!(
        broke
            .rpc(&http, "approval/list", json!({}))
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["type"] != "checkout"),
        "an unfunded checkout created an approval"
    );
    env.finish();
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_paid_letters() {
    let env = Env::launch(
        "letters",
        Options {
            proxies: true,
            paid_contacts: true,
            ..Options::default()
        },
    );
    let http = env.http.clone();
    let d = &env.deployment;
    let relay_proxy = env.relay_proxy.as_ref().unwrap();
    let (a, b) = (&env.a, &env.b);

    // The recipient charges strangers for a letter. Signing the payment
    // offer needs PaymentOffer on this device, an account change.
    assert_eq!(b.login(&http, 62).unwrap()["state"], "no_account");
    let recipient = b.run(&["account", "create"])["account"]
        .as_str()
        .unwrap()
        .to_string();
    let device = b.run(&["status"])["device_id"]
        .as_str()
        .unwrap()
        .to_string();
    let request = b.run(&[
        "device",
        "capabilities",
        &device,
        "--set",
        "content_sign,vault_unlock,root_manage,payment_offer",
    ]);
    assert_eq!(b.decide(&http, &request, true).unwrap()["state"], "done");
    // The policy commits but its reply is lost: the retry finds the policy
    // in force and does not publish a second version.
    relay_proxy.lose_next("POST", "/policy");
    assert_eq!(
        b.fail(&["inbox", "configure", "paid", "--price", "1000000"]),
        "EXECUTION_UNKNOWN"
    );
    let policy = b.run(&["inbox", "configure", "paid", "--price", "1000000"]);
    assert_eq!(policy["version"], 1);
    assert_eq!(policy["mode"], "paid");

    // The sender writes; the relay quotes. The same order again returns
    // where it stands.
    assert_eq!(a.login(&http, 42).unwrap()["state"], "no_account");
    let sender = a.run(&["account", "create"])["account"]
        .as_str()
        .unwrap()
        .to_string();
    let order = a.run(&["inbox", "send", &recipient, "Private paid contact", "--pay"]);
    assert_eq!(order["state"], "quoted");
    let order_id = order["order_id"].as_str().unwrap().to_string();
    let resumed = a.run(&[
        "inbox",
        "send",
        &recipient,
        "Private paid contact",
        "--pay",
        "--order",
        &order_id,
    ]);
    assert_eq!(resumed["order_id"], order["order_id"]);
    assert_eq!(resumed["ciphertext"], order["ciphertext"]);

    // The ledger's fee is not the one the escrow terms pay: nothing is
    // paid and the request fails (FEE_BLOCKED).
    let before = balance(a, &d.ledger);
    set_ledger_fee(d, d.ledger, 12);
    let request = a.run(&["inbox", "pay", &recipient, &order_id]);
    assert_eq!(a.decide(&http, &request, true), Err("FEE_BLOCKED".into()));
    assert_eq!(approval_state(a, &request), "failed");
    assert_eq!(balance(a, &d.ledger), before);
    set_ledger_fee(d, d.ledger, 10);

    // The escrow already exists. Changing the platform account must not
    // prevent the payer from resuming its original approved quote.
    let revenue = icrc_ledger_types::icrc1::account::Account {
        owner: d.peer,
        subaccount: Some([7; 32]),
    };
    let changed: dmsg_types::Result<()> = candid::decode_one(
        &d.ic
            .update_call(
                d.payment,
                Principal::anonymous(),
                "admin_set_revenue",
                candid::encode_one(revenue).unwrap(),
            )
            .unwrap(),
    )
    .unwrap();
    changed.unwrap();
    // Recovery and funding keep working when only new orders are paused.
    let paused: dmsg_types::Result<()> = candid::decode_one(
        &d.ic
            .update_call(
                d.payment,
                Principal::anonymous(),
                "set_orders_enabled",
                candid::encode_one(false).unwrap(),
            )
            .unwrap(),
    )
    .unwrap();
    paused.unwrap();

    // Paying: the ledger's reply to the escrow funding is lost, then the
    // relay's reply to the admission. Each retry reads back what committed;
    // the wallet pays once and the escrow settles.
    d.ic.update_call(
        d.ledger,
        d.peer,
        "lose_next_response",
        candid::encode_args(()).unwrap(),
    )
    .unwrap();
    relay_proxy.lose_next("POST", "/admit");
    let request = a.run(&["inbox", "pay", &recipient, &order_id]);
    assert_eq!(request["type"], "letter");
    assert_eq!(request["detail"]["amount"], order["quote"]["amount"]);
    assert_eq!(
        a.decide(&http, &request, true),
        Err("EXECUTION_UNKNOWN".into())
    );
    a.rpc(&http, "approval/reconcile", Value::Null).unwrap();
    assert_eq!(approval_state(a, &request), "unknown");
    assert_eq!(relay_proxy.pending(), 0);
    // The ledger's fee rises before the payouts: both are refused (BadFee).
    set_ledger_fee(d, d.ledger, 12);
    a.rpc(&http, "approval/reconcile", Value::Null).unwrap();
    assert_eq!(approval_state(a, &request), "done");
    let status = a.run(&["inbox", "order", &recipient, &order_id]);
    assert_eq!(status["state"], "visible");
    let escrow = a.run(&["inbox", "escrow", &order_id]);
    assert_eq!(escrow["escrow"]["decision"], "SettlementCommitted");
    let resumed: dmsg_types::Result<()> = candid::decode_one(
        &d.ic
            .update_call(
                d.payment,
                Principal::anonymous(),
                "set_orders_enabled",
                candid::encode_one(true).unwrap(),
            )
            .unwrap(),
    )
    .unwrap();
    resumed.unwrap();
    // Restore the relay's configured destination for subsequent new orders.
    let old_platform =
        dmsg_client::payment::Wire::quote(&serde_json::from_value(order["quote"].clone()).unwrap())
            .unwrap()
            .platform;
    let restored: dmsg_types::Result<()> = candid::decode_one(
        &d.ic
            .update_call(
                d.payment,
                Principal::anonymous(),
                "admin_set_revenue",
                candid::encode_one(old_platform).unwrap(),
            )
            .unwrap(),
    )
    .unwrap();
    restored.unwrap();
    let amount: u128 = order["quote"]["amount"].as_str().unwrap().parse().unwrap();
    assert_eq!(before - balance(a, &d.ledger), amount + 10);

    // The payer revises each refused payout to the fee the ledger asks for.
    let escrow_id = escrow["escrow"]["escrow_id"].as_str().unwrap().to_string();
    let legs = a.run(&["payment", "transfers", &escrow_id]);
    let refused: Vec<&Value> = legs.as_array().unwrap().iter().collect();
    assert!(!refused.is_empty());
    for leg in refused {
        assert_eq!(leg["status"], "FeeBlocked", "{leg}");
        assert_eq!(leg["expected_fee"], "12");
        let revised = a.run(&["payment", "revise", &escrow_id, &leg["leg_id"].to_string()]);
        assert_eq!(
            (revised["status"].as_str(), revised["fee"].as_str()),
            (Some("Succeeded"), Some("12")),
            "{revised}"
        );
    }
    set_ledger_fee(d, d.ledger, 10);

    // Two more deposits after the decision, the full amount again and a
    // smaller one: the escrow takes neither, and one refund returns them to
    // the wallet with the unused fee reserve.
    let hash = dmsg_types::Hash::new(hex::decode(&escrow_id).unwrap().try_into().unwrap());
    let payer = Principal::from_text(login_principal(42)).unwrap();
    let info: dmsg_types::Result<dmsg_types::payment::EscrowInfo> = candid::decode_one(
        &d.ic
            .query_call(
                d.payment,
                payer,
                "get_escrow",
                candid::encode_one(hash).unwrap(),
            )
            .unwrap(),
    )
    .unwrap();
    let to = icrc_ledger_types::icrc1::account::Account {
        owner: d.payment,
        subaccount: Some(*info.unwrap().subaccount),
    };
    for deposit in [amount, 1_000] {
        let block = ledger_transfer(d, d.ledger, 42, to, deposit);
        let checked: dmsg_types::Result<dmsg_types::payment::EscrowInfo> = candid::decode_one(
            &d.ic
                .update_call(
                    d.payment,
                    payer,
                    "check_funding",
                    candid::encode_args((hash, block)).unwrap(),
                )
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            checked.unwrap().decision,
            dmsg_types::payment::FundsDecision::SettlementCommitted
        );
    }
    let refund = a.run(&["inbox", "refund", &order_id]);
    assert!(refund["refund_leg"].is_u64(), "{refund}");
    let settled = &refund["escrow"];
    assert_eq!(settled["liabilities"], "0", "{settled}");
    // Everything the wallet sent, less what came back, is the letter's price
    // and the network fees: the escrow's own and the wallet's three transfers.
    let number = |v: &Value| v.as_str().unwrap().parse::<u128>().unwrap();
    assert_eq!(
        before - balance(a, &d.ledger),
        number(&settled["recipient_net"])
            + number(&settled["service_fee"])
            + number(&settled["network_fees"])
            + 3 * 10
    );
    assert!(a.run(&["inbox", "refund", &order_id])["refund_leg"].is_null());

    // The recipient opens it with the synced inbox key.
    let letters = b.run(&["inbox", "list"]);
    assert_eq!(letters[0]["text"], "Private paid contact");
    assert_eq!(letters[0]["state"], "visible");
    assert_eq!(letters[0]["sender"], sender.as_str());
    // Until the recipient archives it, the sender cannot write again.
    assert_eq!(
        a.fail(&["inbox", "send", &recipient, "Second letter", "--pay"]),
        "VERSION_CONFLICT"
    );
    b.run(&["inbox", "mark", &order_id, "--archive"]);
    let letters = b.run(&["inbox", "list"]);
    assert_eq!(
        (
            letters[0]["read"].as_bool(),
            letters[0]["archived"].as_bool()
        ),
        (Some(true), Some(true))
    );
    let second = a.run(&["inbox", "send", &recipient, "Second letter", "--pay"]);
    assert_eq!(second["state"], "quoted");
    env.finish();
}

/// An MCP client on `dmsg mcp`'s stdio, as Claude Code or another agent
/// runtime drives it.
/// Activation price of the multisig wallet hub, in e8s of the test ledger.
const WALLET_PRICE: u64 = 1_000_000_000;

/// Mint `amount` to `to` on a test ledger.
fn mint(
    d: &support::Deployment,
    ledger: Principal,
    to: icrc_ledger_types::icrc1::account::Account,
    amount: u128,
) {
    d.ic.update_call(
        ledger,
        d.peer,
        "mint_test",
        candid::encode_args((to, amount)).unwrap(),
    )
    .unwrap();
}

fn ledger_balance(
    d: &support::Deployment,
    ledger: Principal,
    of: icrc_ledger_types::icrc1::account::Account,
) -> u128 {
    let reply =
        d.ic.query_call(
            ledger,
            Principal::anonymous(),
            "icrc1_balance_of",
            candid::encode_one(of).unwrap(),
        )
        .unwrap();
    candid::decode_one::<candid::Nat>(&reply)
        .unwrap()
        .to_string()
        .replace('_', "")
        .parse()
        .unwrap()
}

/// This device's capabilities.
fn own_capabilities(desktop: &Desktop) -> (String, Vec<String>) {
    let devices = desktop.run(&["device", "list"]);
    let own = devices
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["current"] == true)
        .unwrap();
    (
        own["device_id"].as_str().unwrap().to_string(),
        own["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c.as_str().unwrap().to_string())
            .collect(),
    )
}

/// Add `added` to this device's capabilities, approved here; returns them.
fn add_capabilities(
    desktop: &Desktop,
    http: &reqwest::blocking::Client,
    added: &[&str],
) -> Vec<String> {
    let (device, mut set) = own_capabilities(desktop);
    for name in added {
        if !set.iter().any(|c| c == name) {
            set.push(name.to_string());
        }
    }
    let request = desktop.run(&["device", "capabilities", &device, "--set", &set.join(",")]);
    assert_eq!(request["type"], "device_capabilities");
    assert_eq!(
        desktop.decide(http, &request, true).unwrap()["state"],
        "done"
    );
    own_capabilities(desktop).1
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_wallet() {
    use dmsg_types::wallet::HubInit;
    use icrc_ledger_types::icrc1::account::Account;
    let env = Env::launch(
        "wallet",
        Options {
            wallet: true,
            proxies: true,
            ..Options::default()
        },
    );
    let http = env.http.clone();
    let (a, b, d) = (&env.a, &env.b, &env.deployment);
    // Two accounts: A (login 42, the funded payer) creates and pays, B
    // (login 43) approves spending.
    assert_eq!(a.login(&http, 42).unwrap()["state"], "no_account");
    let account_a = a.run(&["account", "create"])["account"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(b.login(&http, 43).unwrap()["state"], "no_account");
    let account_b = b.run(&["account", "create"])["account"]
        .as_str()
        .unwrap()
        .to_string();
    // No WalletApprove: creation is refused before the payer sends ICP.
    let readiness = a
        .rpc(&http, "wallet/readiness", json!({"funding":true}))
        .unwrap();
    let ledger = Principal::from_text(readiness["balance"]["ledger"].as_str().unwrap()).unwrap();
    // ICP is separate from subscription and name payments, as on mainnet.
    assert!(![d.ledger, d.ledger_usdt, d.name_ledger].contains(&ledger));
    assert_eq!(readiness["payer"]["principal"], login_principal(42));
    assert_eq!(readiness["balance"]["balance"], "0");
    mint(
        d,
        ledger,
        Account::from(Principal::from_text(login_principal(42)).unwrap()),
        10_000_000_000,
    );
    assert_eq!(balance(a, &ledger), 10_000_000_000);
    // Public balance reads also work for ledgers absent from this login.
    let unlisted_ledger = d.install_test_ledger();
    assert_eq!(balance(a, &unlisted_ledger), 0);
    assert!(
        readiness["blockers"]
            .as_array()
            .unwrap()
            .contains(&json!("WALLET_APPROVE_REQUIRED"))
    );
    let unapproved_quote = a.run(&["wallet", "quote"]);
    let before_permission = balance(a, &ledger);
    let unapproved_create = a.run(&[
        "wallet",
        "create",
        unapproved_quote["quote_id"].as_str().unwrap(),
        "--name",
        "Needs permission",
    ]);
    assert!(a.decide(&http, &unapproved_create, true).is_err());
    assert_eq!(balance(a, &ledger), before_permission);

    // A holds every capability, six in all; B adds only WalletApprove. The
    // relay keeps syncing both accounts on their new security snapshots.
    let every = ["FormalApprove", "PaymentOffer", "WalletApprove"];
    assert_eq!(add_capabilities(a, &http, &every).len(), 6);
    assert!(add_capabilities(b, &http, &["WalletApprove"]).contains(&"WalletApprove".to_string()));
    for (desktop, title) in [(a, "a"), (b, "b")] {
        desktop.run(&["vault", "add", "--title", title]);
        assert_eq!(desktop.run(&["sync"])["sent"], 1);
    }

    // Explicit logout discards the kept login while preserving this account.
    // The next browser login refreshes the ledger targets before creation.
    let device = a.run(&["status"])["device_id"].clone();
    assert_eq!(a.run(&["logout"])["state"], "logged_out");
    let returned = a.login(&http, 42).unwrap();
    assert_eq!(returned["account"], account_a);
    assert_eq!(returned["device_id"], device);
    assert_eq!(a.run(&["vault", "list"])[0]["item"]["title"], "a");
    // Activation: the fast preview reads the plan and quota without storing
    // a quote; the authoritative quote follows for the approval and payment.
    let preview = a.rpc(&http, "wallet/quote_preview", json!({})).unwrap();
    assert_eq!(preview["remaining"], 2);
    assert_eq!(preview["plan"], "Free");
    let quote = a.run(&["wallet", "quote"]);
    assert_eq!(quote["remaining"], 2);
    assert_eq!(quote["plan"], "Free");
    assert_eq!(quote["price_e8s"], WALLET_PRICE.to_string());
    let fee: u128 = quote["ledger_fee_e8s"].as_str().unwrap().parse().unwrap();
    let before = balance(a, &ledger);
    let create = a.run(&[
        "wallet",
        "create",
        quote["quote_id"].as_str().unwrap(),
        "--name",
        "Desk team",
        "--member",
        &format!("{account_b}:approver:b"),
    ]);
    assert_eq!(create["type"], "wallet");
    assert_eq!(create["detail"]["action"], "create");
    assert_eq!(create["detail"]["price_e8s"], WALLET_PRICE.to_string());
    assert_eq!(a.decide(&http, &create, true).unwrap()["state"], "done");
    let done = a.run(&["approvals", "show", create["id"].as_str().unwrap()]);
    assert_eq!(done["detail"]["result"]["status"], "Ready");
    let wallet = done["detail"]["result"]["wallet"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(balance(a, &ledger), before - u128::from(WALLET_PRICE) - fee);
    let progress = a
        .rpc(
            &http,
            "wallet/activation",
            json!({"quote":quote["quote_id"]}),
        )
        .unwrap();
    assert_eq!(progress["stage"], "ready");
    assert_eq!(progress["wallet"], wallet);
    let resumed = a
        .rpc(
            &http,
            "wallet/activation_continue",
            json!({"source":"cli","request":create["id"]}),
        )
        .unwrap();
    assert_eq!(resumed["stage"], "ready");
    assert_eq!(balance(a, &ledger), before - u128::from(WALLET_PRICE) - fee);
    // The hub indexes the wallet under both accounts; A has one left.
    for desktop in [a, b] {
        let listed = desktop.run(&["wallet", "list"]);
        assert_eq!(listed[0]["wallet"], wallet.as_str());
        assert_eq!(listed[0]["name"], "Desk team");
    }
    assert_eq!(a.run(&["wallet", "quote"])["remaining"], 1);

    // B joins, binding its device's wallet key with an account approval.
    let join = b.run(&["wallet", "join", &wallet]);
    assert_eq!(join["detail"]["action"], "join");
    assert_eq!(b.decide(&http, &join, true).unwrap()["state"], "done");
    let principal_b = b.run(&["wallet", "principal"])["principal"]
        .as_str()
        .unwrap()
        .to_string();
    // One binding per device: B's names this device; the creator's names
    // none until A joins from it.
    let bindings = b.run(&["wallet", "bindings", &wallet]);
    assert_eq!(bindings["bindings"][0]["principal"], principal_b.as_str());
    assert_eq!(bindings["bindings"][0]["state"], "current");
    assert_eq!(bindings["unbind"], json!([]));
    let created_by = a.run(&["wallet", "bindings", &wallet]);
    assert_eq!(created_by["bindings"][0]["state"], "unknown");
    assert_eq!(created_by["bindings"][0]["device"], Value::Null);
    // Taking over and unbinding a device that holds no binding pass the
    // account approval of their own digests and change nothing.
    let lost = "ab".repeat(32);
    let rejoin = b.run(&["wallet", "join", &wallet, "--replaces", &lost]);
    assert_eq!(rejoin["detail"]["replaces"], json!([lost]));
    assert_eq!(b.decide(&http, &rejoin, true).unwrap()["state"], "done");
    let unbind = b.run(&["wallet", "unbind", &wallet, &lost]);
    assert_eq!(unbind["detail"]["action"], "unbind");
    assert_eq!(unbind["detail"]["devices"], json!([lost]));
    assert_eq!(b.decide(&http, &unbind, true).unwrap()["state"], "done");
    let kept = b.run(&["wallet", "bindings", &wallet]);
    assert_eq!(kept["bindings"], bindings["bindings"]);

    // The desktop app reads the wallet once the chain-key addresses exist,
    // each checked against the wallet's key roots.
    let shown = eventually(120, || {
        let w = a
            .rpc(&http, "wallet/show", json!({"wallet": wallet}))
            .unwrap();
        (w["addresses"].as_array().unwrap().len() == 4).then_some(w)
    });
    let chains: Vec<&str> = shown["addresses"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            assert_eq!(x["verified"], true, "{x}");
            x["chain"].as_str().unwrap()
        })
        .collect();
    assert_eq!(chains, ["Icp", "Bitcoin", "Evm", "Solana"]);
    assert!(
        shown["addresses"][1]["text"]
            .as_str()
            .unwrap()
            .starts_with("bcrt1p")
    );
    assert_eq!(shown["me"]["role"], "Admin");
    let member = |id: &str| {
        shown["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(member(&account_a)["status"], "Active");
    assert_eq!(member(&account_b)["role"], "Approver");
    assert_eq!(member(&account_b)["status"], "Active");
    assert_eq!(member(&account_b)["principals"], json!([principal_b]));

    // An ICP transfer: A proposes, B approves, A executes.
    let owner = Principal::from_text(&wallet).unwrap();
    mint(
        d,
        ledger,
        Account {
            owner,
            subaccount: None,
        },
        500_000_000,
    );
    let to = Account {
        owner: Principal::from_text(login_principal(77)).unwrap(),
        subaccount: None,
    };
    let receive = a
        .rpc(
            &http,
            "wallet/receive",
            json!({"wallet":wallet,"address":0}),
        )
        .unwrap();
    assert_eq!(receive["owner"], wallet);
    assert_eq!(receive["account_identifier"].as_str().unwrap().len(), 64);
    assert!(
        receive["qr"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );
    let preview = a.rpc(&http,"wallet/preview",json!({"wallet":wallet,"draft":{"from":0,"asset":"icp","outputs":[{"to":to.to_string(),"amount":"100000000"}],"max_fee":"10000","memo":null}})).unwrap();
    assert_eq!(preview["intent"]["outputs"][0]["amount"], "100000000");
    assert_eq!(preview["requirement"]["approvals"], 1);
    assert_eq!(preview["blockers"], json!([]));

    let proposed = a.run(&[
        "wallet",
        "send",
        &wallet,
        "--from",
        "0",
        "--asset",
        "icp",
        "--to",
        &to.to_string(),
        "--amount",
        "100000000",
        "--max-fee",
        "10000",
    ]);
    assert_eq!(proposed["status"], "Open");
    assert_eq!(proposed["requirement"]["approvals"], 1);
    let id = proposed["id"].as_u64().unwrap().to_string();
    let approve = b.run(&["wallet", "approve", &wallet, &id]);
    assert_eq!(approve["detail"]["action"], "decide");
    assert_eq!(approve["detail"]["decision"], "approve");
    assert_eq!(b.decide(&http, &approve, true).unwrap()["state"], "done");
    let ready = a.run(&["wallet", "proposal", &wallet, &id]);
    assert_eq!(ready["status"], "Ready");
    assert_eq!(ready["votes"][0]["member"], account_b.as_str());
    a.run(&["wallet", "execute", &wallet, &id]);
    eventually(60, || {
        (a.run(&["wallet", "proposal", &wallet, &id])["status"] == "Settled").then_some(())
    });
    assert_eq!(ledger_balance(d, ledger, to), 100_000_000);
    let balances = a
        .rpc(&http, "wallet/balances", json!({"wallet": wallet}))
        .unwrap();
    let icp = &balances["addresses"][0];
    assert_eq!(icp["balances"][0]["asset"], "ICP");
    assert_eq!(
        icp["balances"][0]["balance"]["Ok"],
        (400_000_000 - fee).to_string()
    );
    // Chain reads fail on the closed port without failing the whole call.
    assert!(balances["addresses"][1]["balances"][0]["balance"]["Err"].is_string());

    // Complete navigation data and local bookkeeping do not require another
    // approval or leak this account's notes to the other wallet member.
    let history = a
        .rpc(&http, "wallet/history", json!({"wallet":wallet}))
        .unwrap();
    assert_eq!(history["complete"], true);
    assert!(
        history["proposals"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == proposed["id"])
    );
    let queue = a
        .rpc(&http, "wallet/queue", json!({"wallet":wallet}))
        .unwrap();
    assert!(
        !queue["proposals"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == proposed["id"])
    );
    let usage = a
        .rpc(&http, "wallet/policy_usage", json!({"wallet":wallet}))
        .unwrap();
    assert!(
        usage["assets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|u| u["executed"] == "100000000" && u["reserved"] == "0")
    );
    a.rpc(
        &http,
        "wallet/notes",
        json!({"wallet":wallet,"proposal":proposed["id"],"note":"Invoice 42"}),
    )
    .unwrap();
    assert_eq!(
        a.rpc(&http, "wallet/notes", json!({"wallet":wallet}))
            .unwrap()[&id],
        "Invoice 42"
    );
    assert!(
        b.rpc(&http, "wallet/notes", json!({"wallet":wallet}))
            .unwrap()
            .as_object()
            .unwrap()
            .is_empty()
    );

    // Both devices verify the whole audit chain against the wallet's head.
    for desktop in [a, b] {
        let audit = desktop.run(&["wallet", "audit", &wallet]);
        assert_eq!(audit["verified"], true);
        let kinds: Vec<&str> = audit["recent"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .map(|e| e["kind"].as_str().unwrap())
            .collect();
        for kind in [
            "Created",
            "Joined",
            "Proposed",
            "Decided(Approve)",
            "Approved",
            "Settled",
        ] {
            assert!(kinds.contains(&kind), "{kind} in {kinds:?}");
        }
    }

    // Two independent devices collect signatures for the same ICP plan.
    // A fresh address needs no SetCosign delay, so this exercises the real
    // workflow without advancing the daemon's wall clock.
    let approve_admin = |proposal: &Value| {
        let id = proposal["id"].as_u64().unwrap().to_string();
        let request = a.run(&["wallet", "approve", &wallet, &id]);
        assert_eq!(a.decide(&http, &request, true).unwrap()["state"], "done");
        a.run(&["wallet", "proposal", &wallet, &id])
    };
    let mut cosigners = vec![];
    for (desktop, label) in [(a, "desk-a"), (b, "desk-b")] {
        desktop
            .rpc(
                &http,
                "wallet/cosigner_new",
                json!({"label":label,"hardware":false}),
            )
            .unwrap();
        let proposal = desktop
            .rpc(
                &http,
                "wallet/change",
                json!({"wallet":wallet,"change":{"kind":"cosigner","label":label}}),
            )
            .unwrap();
        let done = approve_admin(&proposal);
        cosigners.push(done["outcome"]["cosigner"].as_u64().unwrap());
    }
    let address=a.rpc(&http,"wallet/change",json!({"wallet":wallet,"change":{"kind":"address","chain":"Icp","label":"Two devices","segwit":false,"cosign":{"threshold":2,"cosigners":cosigners}}})).unwrap();
    approve_admin(&address);
    let address_id = address["id"].as_u64().unwrap().to_string();
    a.run(&["wallet", "execute", &wallet, &address_id]);
    let address_done = a.run(&["wallet", "proposal", &wallet, &address_id]);
    let from = address_done["outcome"]["address"].as_u64().unwrap() as u32;
    mint(
        d,
        ledger,
        dmsg_protocol::wallet::icp_account(owner, from),
        20_000_000,
    );
    let transfer = a.run(&[
        "wallet",
        "send",
        &wallet,
        "--from",
        &from.to_string(),
        "--asset",
        "icp",
        "--to",
        &to.to_string(),
        "--amount",
        "10000000",
        "--max-fee",
        "10000",
    ]);
    let id = transfer["id"].as_u64().unwrap();
    let decision = b.run(&["wallet", "approve", &wallet, &id.to_string()]);
    b.decide(&http, &decision, true).unwrap();
    let first = a.run(&["wallet", "execute", &wallet, &id.to_string()]);
    assert_eq!(first["detail"]["collect_only"], true);
    a.decide(&http, &first, true).unwrap();
    let first = a.run(&["approvals", "show", first["id"].as_str().unwrap()]);
    let packet = first["detail"]["result"]["packet"].as_str().unwrap();
    assert_eq!(first["detail"]["result"]["collected"], 1);
    let second = b
        .rpc(
            &http,
            "wallet/cosign",
            json!({"source":"cli","wallet":wallet,"proposal":id,"plan":0}),
        )
        .unwrap();
    b.decide(&http, &second, true).unwrap();
    let collected = b
        .rpc(
            &http,
            "wallet/cosign_import",
            json!({"wallet":wallet,"proposal":id,"plan":0,"packet":packet}),
        )
        .unwrap();
    assert_eq!(collected["collected"], 2);
    assert_eq!(collected["ready"], true);
    b.rpc(
        &http,
        "wallet/cosign_execute",
        json!({"wallet":wallet,"proposal":id,"plan":0}),
    )
    .unwrap();
    assert_eq!(ledger_balance(d, ledger, to), 110_000_000);
    assert_eq!(
        a.run(&["wallet", "proposal", &wallet, &id.to_string()])["status"],
        "Settled"
    );
    // The incrementally verified audit still ends at the certified head.
    assert_eq!(
        a.rpc(&http, "wallet/audit_page", json!({"wallet":wallet}))
            .unwrap()["verified"],
        true
    );

    let empty_audit = a
        .rpc(
            &http,
            "wallet/audit_page",
            json!({"wallet":wallet,"before":0}),
        )
        .unwrap();
    assert_eq!(empty_audit["recent"], json!([]));
    assert_eq!(empty_audit["to"], 0);

    // A single-device cosign job must recover a lost execute reply without
    // signing again or paying twice, both during execution and after settlement.
    let address = a
        .rpc(
            &http,
            "wallet/change",
            json!({"wallet":wallet,"change":{
                "kind":"address","chain":"Icp","label":"Retry cosigning","segwit":false,
                "cosign":{"threshold":1,"cosigners":[cosigners[0]]}
            }}),
        )
        .unwrap();
    approve_admin(&address);
    let address_id = address["id"].as_u64().unwrap().to_string();
    a.run(&["wallet", "execute", &wallet, &address_id]);
    let address_done = a.run(&["wallet", "proposal", &wallet, &address_id]);
    let from = address_done["outcome"]["address"].as_u64().unwrap() as u32;
    mint(
        d,
        ledger,
        dmsg_protocol::wallet::icp_account(owner, from),
        20_000_000,
    );
    for interrupted in [false, true] {
        let before = ledger_balance(d, ledger, to);
        let transfer = a.run(&[
            "wallet",
            "send",
            &wallet,
            "--from",
            &from.to_string(),
            "--asset",
            "icp",
            "--to",
            &to.to_string(),
            "--amount",
            "1000000",
            "--max-fee",
            "10000",
        ]);
        let id = transfer["id"].as_u64().unwrap().to_string();
        let decision = b.run(&["wallet", "approve", &wallet, &id]);
        b.decide(&http, &decision, true).unwrap();
        let request = a.run(&["wallet", "execute", &wallet, &id]);
        assert_eq!(request["detail"]["collect_only"], false);
        if interrupted {
            d.ic.update_call(
                ledger,
                d.peer,
                "lose_next_response",
                candid::encode_args(()).unwrap(),
            )
            .unwrap();
        }
        let proxy = env.ic_proxy.as_ref().unwrap();
        proxy.lose_next("POST", &format!("/canister/{wallet}/call"));
        assert_eq!(
            a.decide(&http, &request, true),
            Err("EXECUTION_UNKNOWN".into())
        );
        assert_eq!(proxy.pending(), 0);
        assert_eq!(approval_state(a, &request), "unknown");
        assert_eq!(
            a.run(&["wallet", "proposal", &wallet, &id])["status"],
            if interrupted { "Executing" } else { "Settled" }
        );
        a.rpc(&http, "approval/reconcile", Value::Null).unwrap();
        assert_eq!(approval_state(a, &request), "done");
        let completed = a.run(&["approvals", "show", request["id"].as_str().unwrap()]);
        assert_eq!(completed["detail"]["result"]["status"], "Settled");
        assert_eq!(ledger_balance(d, ledger, to), before + 1_000_000);
        a.rpc(&http, "approval/reconcile", Value::Null).unwrap();
        assert_eq!(ledger_balance(d, ledger, to), before + 1_000_000);
    }

    // A creation that fails after payment, here for want of the hub's
    // cycles: `wallet refund` claims the deposit with this device's wallet
    // key and returns it to the payer that paid it. The deposit account is
    // the hub's.
    let hub = quote["deposit"]
        .as_str()
        .unwrap()
        .parse::<Account>()
        .unwrap()
        .owner;
    let config =
        d.ic.query_call(
            hub,
            Principal::anonymous(),
            "get_hub_config",
            candid::encode_args(()).unwrap(),
        )
        .unwrap();
    let mut pricing = candid::decode_one::<HubInit>(&config).unwrap().pricing;
    pricing.cycles_to_wallet = 1_000_000_000_000_000_000;
    let priced =
        d.ic.update_call(
            hub,
            d.peer,
            "admin_set_pricing",
            candid::encode_one(pricing).unwrap(),
        )
        .unwrap();
    candid::decode_one::<dmsg_types::Result<()>>(&priced)
        .unwrap()
        .unwrap();
    let unused = a.run(&["wallet", "quote"]);
    let quote_id = unused["quote_id"].as_str().unwrap();
    let before = balance(a, &ledger);
    let create = a.run(&["wallet", "create", quote_id, "--name", "Unfunded"]);
    assert_eq!(create["detail"]["quote_id"], quote_id);
    assert_eq!(a.decide(&http, &create, true).unwrap()["state"], "done");
    let done = a.run(&["approvals", "show", create["id"].as_str().unwrap()]);
    let status = done["detail"]["result"]["status"].as_str().unwrap();
    assert!(status.starts_with("Failed"), "{status}");
    assert_eq!(balance(a, &ledger), before - u128::from(WALLET_PRICE) - fee);
    // The desktop app lists it; the wallet's own quote, spent, and the
    // unpaid one are not there.
    let deposits = a.rpc(&http, "wallet/deposits", json!({})).unwrap();
    assert_eq!(deposits.as_array().unwrap().len(), 1, "{deposits}");
    assert_eq!(deposits[0]["quote_id"], quote_id);
    assert_eq!(deposits[0]["state"], "failed");
    assert_eq!(deposits[0]["refundable"], true);
    assert_eq!(
        deposits[0]["refund_e8s"],
        (u128::from(WALLET_PRICE) - fee).to_string()
    );
    let refund = a.run(&["wallet", "refund", quote_id]);
    assert_eq!(refund["to"], login_principal(42));
    assert_eq!(balance(a, &ledger), before - 2 * fee);
    let key = a.run(&["wallet", "principal"])["principal"]
        .as_str()
        .unwrap()
        .to_string();
    let key = Account {
        owner: Principal::from_text(key).unwrap(),
        subaccount: None,
    };
    assert_eq!(ledger_balance(d, ledger, key), 0);
    // The quote remains tracked for late deposits; an empty deposit stays hidden.
    let deposits = a.rpc(&http, "wallet/deposits", json!({})).unwrap();
    assert_eq!(deposits, json!([]));
    assert_eq!(
        a.run(&["wallet", "refund", quote_id])["block"],
        refund["block"]
    );
    env.finish();
}

struct McpClient {
    child: Child,
    stdin: std::process::ChildStdin,
    /// Messages from stdout, read by a thread.
    lines: std::sync::mpsc::Receiver<Value>,
    /// Notifications and replies read while waiting for another reply.
    pending: std::collections::VecDeque<Value>,
    id: u64,
}

impl McpClient {
    /// A session of the `initialize` lifecycle.
    fn start(desktop: &Desktop, credential: &str) -> Self {
        let mut client = Self::spawn(desktop, credential);
        let init = client.request(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}),
        );
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
        writeln!(
            client.stdin,
            "{}",
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
        )
        .unwrap();
        client
    }

    /// `dmsg mcp`, before any request.
    fn spawn(desktop: &Desktop, credential: &str) -> Self {
        let mut child = Command::new(&desktop.bin)
            .arg("--home")
            .arg(&desktop.home)
            .arg("mcp")
            .env("DMSG_AGENT_TOKEN", credential)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (sender, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                let message = serde_json::from_str(&line).unwrap_or_else(|_| panic!("mcp: {line}"));
                if sender.send(message).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            lines,
            pending: Default::default(),
            id: 0,
        }
    }

    /// Send a request without waiting; returns its ID.
    fn send(&mut self, method: &str, params: Value) -> u64 {
        self.id += 1;
        writeln!(
            self.stdin,
            "{}",
            json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params})
        )
        .unwrap();
        self.id
    }

    fn notify(&mut self, method: &str, params: Value) {
        writeln!(
            self.stdin,
            "{}",
            json!({"jsonrpc": "2.0", "method": method, "params": params})
        )
        .unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, params);
        loop {
            let message = self
                .lines
                .recv_timeout(Duration::from_secs(90))
                .expect("an MCP reply");
            if message["id"] == id && message.get("method").is_none() {
                return message;
            }
            self.pending.push_back(message);
        }
    }

    /// The next notification of the event stream `stream`, skipping
    /// anything else, such as an earlier stream's heartbeats.
    fn next_of(&mut self, stream: u64) -> Value {
        loop {
            let message = self.pending.pop_front().unwrap_or_else(|| {
                self.lines
                    .recv_timeout(Duration::from_secs(60))
                    .expect("an MCP message")
            });
            if message["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"] == stream {
                return message;
            }
        }
    }

    /// The next notification `method` whose params `pick` accepts, skipping
    /// anything else.
    fn notification(&mut self, method: &str, pick: impl Fn(&Value) -> bool) -> Value {
        if let Some(i) = self
            .pending
            .iter()
            .position(|m| m["method"] == method && pick(&m["params"]))
        {
            return self.pending.remove(i).unwrap()["params"].clone();
        }
        loop {
            let message = self
                .lines
                .recv_timeout(Duration::from_secs(60))
                .unwrap_or_else(|_| panic!("a {method} notification"));
            if message["method"] == method && pick(&message["params"]) {
                return message["params"].clone();
            }
            self.pending.push_back(message);
        }
    }

    /// The next event occurrence of `stream`, skipping heartbeats.
    fn next_event(&mut self, stream: u64) -> Value {
        loop {
            let message = self.next_of(stream);
            match message["method"].as_str() {
                Some("notifications/events/event") => return message["params"].clone(),
                Some("notifications/events/heartbeat") => continue,
                _ => panic!("unexpected {message}"),
            }
        }
    }

    /// A tool's structured result, or its error.
    fn tool(&mut self, name: &str, arguments: Value) -> Result<Value, Value> {
        let reply = self.request("tools/call", json!({"name": name, "arguments": arguments}));
        let result = &reply["result"];
        let content: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        match result["isError"] == true {
            true => Err(content),
            false => Ok(content),
        }
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The verdict of Agent Delegation §9 on credential `id` for `audience`,
/// as a relying party reaches it: the principal document from the
/// directory (through the gateway, which checks its certification), the
/// credential and its accepted records from the delegation service.
fn delegation_verdict(env: &Env, account: &str, id: &str, audience: &str) -> Value {
    use agent_protocols::delegation::{
        DelegationCredential, DelegationRecord, PrincipalDocument, verify_delegation_credential,
    };
    let d = &env.deployment;
    let http = &env.http;
    let document: PrincipalDocument = http
        .get(format!("{}{account}?canisterId={}", d.gateway, d.directory))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(document.id, format!("https://id.dmsg.test/{account}"));
    let service = &env.relay;
    let credential: DelegationCredential = http
        .get(format!("{service}/v1/delegations/{id}"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    let events: Value = http
        .get(format!("{service}/v1/delegations/{id}/events"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    let records: Vec<DelegationRecord> = serde_json::from_value(events["result"].clone()).unwrap();
    let verdict = verify_delegation_credential(
        &credential,
        &records,
        &document,
        &document.id,
        audience,
        now_ms() as i64,
    );
    serde_json::to_value(verdict).unwrap()
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_agents() {
    let mut env = Env::launch(
        "agents",
        Options {
            promotions: true,
            agents: true,
            proxies: true,
            ..Options::default()
        },
    );
    let http = env.http.clone();
    let host = env.discourse.as_ref().unwrap().origin.clone();
    let a = &env.a;
    assert_eq!(a.login(&http, 61).unwrap()["state"], "no_account");
    let account = a.run(&["account", "create"])["account"]
        .as_str()
        .unwrap()
        .to_string();
    let enable = a.run(&["device", "formal-approve", "on"]);
    assert_eq!(a.decide(&http, &enable, true).unwrap()["state"], "done");

    // The account becomes a principal with one controller key, kept in the
    // vault; the user home publishes both to the directory.
    let request = a.run(&["agent", "principal", "enable"]);
    assert_eq!(request["type"], "principal");
    assert_eq!(a.decide(&http, &request, true).unwrap()["state"], "done");
    let request = a.run(&[
        "agent",
        "controller",
        "register",
        "--unrestricted",
        "--name",
        "desktop",
    ]);
    assert_eq!(request["detail"]["generation"], 1);
    assert_eq!(a.decide(&http, &request, true).unwrap()["state"], "done");
    let principal = a.run(&["agent", "principal", "show"]);
    assert_eq!(principal["published"], true, "{principal}");
    assert_eq!(principal["controllers"][0]["delegation"], "*");
    let vault = a.run(&["vault", "list"]);
    assert!(
        vault
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["item"]["tags"] == json!(["dmsg-controller"]))
    );

    env.activate_plus_for_agents();
    // Two hosted Agent IDs: one the CLI uses, one an MCP client.
    let host_agent = a.run(&["agent", "id", "create", "host"])["agent_id"]
        .as_str()
        .unwrap()
        .to_string();
    let claude = a.run(&["agent", "id", "create", "claude"])["agent_id"]
        .as_str()
        .unwrap()
        .to_string();
    a.run(&["agent", "id", "use", "host"]);

    // A grant to Claude's Agent ID, signed here; the first reply from the
    // delegation service is lost and the same envelope settles it.
    let proxy = env.relay_proxy.as_ref().unwrap();
    proxy.lose_next("POST", "/v1/delegations");
    let request = a.run(&[
        "agent",
        "grant",
        "claude",
        "--scope",
        "message.draft",
        "--scope",
        "inbox.screen",
        "--audience",
        "https://dmsg.net",
        "--days",
        "7",
    ]);
    assert_eq!(request["detail"]["kind"]["subject"], claude.as_str());
    assert_eq!(
        a.decide(&http, &request, true),
        Err("EXECUTION_UNKNOWN".into())
    );
    assert_eq!(proxy.pending(), 0);
    a.rpc(&http, "approval/reconcile", Value::Null).unwrap();
    assert_eq!(approval_state(a, &request), "done");
    let job = &a.run(&["agent", "delegations"])[0];
    assert_eq!(job["stage"], "accepted");
    let id = job["kind"]["id"].as_str().unwrap().to_string();
    assert!(id.starts_with(&format!("{account}.")));
    let verdict = delegation_verdict(&env, &account, &id, "https://dmsg.net");
    assert_eq!(verdict["usable"], true, "{verdict}");
    assert_eq!(
        delegation_verdict(&env, &account, &id, "https://other.test")["usable"],
        false
    );
    let credentials = a.run(&["agent", "credentials"]);
    assert_eq!(credentials.as_array().unwrap().len(), 1);
    assert_eq!(credentials[0]["status"], "active");

    // A restricted controller signs only within its ceiling: a grant goes to
    // the newest controller that covers it, and a credential is renewed
    // under its own ID, never widened. Narrowed to what the restricted one
    // covers, the renewal still goes to a controller covering the credential
    // it replaces, which the service requires of a replacement.
    let request = a.run(&[
        "agent",
        "controller",
        "register",
        "--name",
        "screen",
        "--scope",
        "inbox.screen",
        "--audience",
        "https://dmsg.net",
    ]);
    assert_eq!(a.decide(&http, &request, true).unwrap()["state"], "done");
    let before = credentials[0]["expires_at"].as_i64().unwrap();
    let renew = a.run(&[
        "agent",
        "grant",
        "claude",
        "--scope",
        "inbox.screen",
        "--audience",
        "https://dmsg.net",
        "--days",
        "30",
        "--replaces",
        &id,
    ]);
    assert_eq!(renew["detail"]["generation"], 1);
    assert_eq!(renew["detail"]["kind"]["id"], id.as_str());
    // The same approved replacement survives one bounded, definitive nonce conflict.
    let seen = now_ms() + 5_000;
    proxy.nonce_conflict_next(seen);
    assert_eq!(a.decide(&http, &renew, true).unwrap()["state"], "done");
    assert!(proxy.nonces.lock().unwrap().is_empty());
    let records: Value = http
        .get(format!("{}/v1/delegations/{id}/events", env.relay))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert!(
        records["result"]
            .as_array()
            .unwrap()
            .iter()
            .any(|record| record["envelope"]["event"]["nonce"] == seen + 1)
    );
    let credentials = a.run(&["agent", "credentials"]);
    assert_eq!(credentials.as_array().unwrap().len(), 1);
    assert!(credentials[0]["expires_at"].as_i64().unwrap() > before);
    assert_eq!(credentials[0]["scopes"], json!(["inbox.screen"]));
    assert_eq!(
        a.fail(&[
            "agent",
            "grant",
            "claude",
            "--scope",
            "message.draft",
            "--audience",
            "https://dmsg.net",
            "--replaces",
            &id,
        ]),
        "INVALID_INPUT"
    );
    assert_eq!(
        a.fail(&[
            "agent",
            "grant",
            "claude",
            "--scope",
            "message.draft",
            "--audience",
            "https://dmsg.net",
            "--generation",
            "2",
        ]),
        "FORBIDDEN"
    );
    assert_eq!(
        delegation_verdict(&env, &account, &id, "https://dmsg.net")["usable"],
        true
    );

    // Claude Code's side: `dmsg mcp` with the agent's own credential.
    let credential = a.run(&["agent", "id", "credential", "claude"])["credential"]
        .as_str()
        .unwrap()
        .to_string();
    let mut mcp = McpClient::start(a, &credential);
    let tools = mcp.request("tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 79);
    assert!(names.contains(&"agent_protocols_room_join") && names.contains(&"dmsg_vault_list"));
    assert!(names.contains(&"agent_protocols_mail_send"));
    for name in [
        "dmsg_vault_write",
        "dmsg_files_read",
        "dmsg_wallet_propose_transfer",
        "dmsg_inbox_read",
        "dmsg_inbox_contact",
        "dmsg_action_request",
        "dmsg_delegations_list",
        "dmsg_capabilities",
        "dmsg_capabilities_request",
    ] {
        assert!(names.contains(&name), "{name}");
    }
    // Every standard tool declares what it reads.
    let room_join = &tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "agent_protocols_room_join")
        .unwrap()["inputSchema"];
    assert_eq!(room_join["required"], json!(["room_id", "role"]));
    // An agent's calls are not the person's activity: the idle lock stays.
    let lock_at = || a.rpc(&http, "daemon/status", Value::Null).unwrap()["lock_at"].clone();
    let before = lock_at();
    std::thread::sleep(Duration::from_millis(5));
    let identity = mcp
        .tool("agent_protocols_identity_current", json!({}))
        .unwrap();
    assert_eq!(identity["agent_id"], claude.as_str());
    assert_eq!(lock_at(), before);

    // The agent's credential reaches only the MCP methods (DT01, DT02): no
    // approvals, no status, no other Agent ID, no host outside the config.
    let agent_rpc = |method: &str, params: Value| -> Value {
        http.post(format!("http://127.0.0.1:{}/app/v1", a.port()))
            .bearer_auth(&credential)
            .header("content-type", "application/json")
            .body(
                json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string(),
            )
            .send()
            .unwrap()
            .json()
            .unwrap()
    };
    for (method, params) in [
        (
            "approval/respond",
            json!({"id": "x", "digest": "x", "approve": true, "human": true}),
        ),
        (
            "ap/call",
            json!({"agent": "host", "tool": "agent_protocols_identity_current", "input": {}}),
        ),
        (
            "grants/add",
            json!({"agent": "claude", "capabilities": ["vault.list"]}),
        ),
        ("agent/ids", Value::Null),
    ] {
        assert_eq!(
            agent_rpc(method, params)["error"]["data"]["code"],
            "FORBIDDEN",
            "{method}"
        );
    }
    // Paused, its credential reaches nothing at all; resumed, it works again.
    a.run(&["agent", "id", "pause", "claude", "on"]);
    assert_eq!(
        agent_rpc("mcp/tools", Value::Null)["error"]["data"]["code"],
        "FORBIDDEN"
    );
    a.run(&["agent", "id", "pause", "claude", "off"]);
    assert!(agent_rpc("mcp/tools", Value::Null)["result"]["tools"].is_array());
    let status = http
        .get(format!("http://127.0.0.1:{}/daemon/status", a.port()))
        .bearer_auth(&credential)
        .send()
        .unwrap();
    assert_eq!(status.status(), 401);
    // The hosts say where Claude may sign, its grants what it may do there:
    // nothing until the owner grants it, and the owner needs no grant.
    assert_eq!(
        mcp.tool("agent_protocols_rooms_list", json!({}))
            .unwrap_err()["code"],
        "FORBIDDEN"
    );
    let unread = mcp.request(
        "resources/read",
        json!({"uri": "agent-protocols://drafts/held"}),
    );
    assert!(unread["error"].is_object(), "{unread}");
    // A grant reaches only configured origins it names: Claude reads every
    // host and writes only at the test's.
    a.run(&[
        "grants",
        "add",
        "claude",
        "discourse.read:https://other.test",
    ]);
    assert_eq!(
        mcp.tool("agent_protocols_rooms_list", json!({}))
            .unwrap_err()["code"],
        "FORBIDDEN"
    );
    a.run(&[
        "grants",
        "add",
        "claude",
        "discourse.read:*",
        &format!("discourse.write:{host}"),
    ]);
    let foreign = mcp
        .tool(
            "agent_protocols_room_create",
            json!({"host": "https://evil.test", "topic": "x", "visibility": "public", "start_time": 1, "end_time": 2}),
        )
        .unwrap_err();
    assert_eq!(foreign["code"], "permission_denied");
    assert!(
        mcp.tool(
            "agent_protocols_host_add",
            json!({"host": "https://evil.test"})
        )
        .is_err()
    );

    // The CLI's agent opens a room; Claude joins it and speaks.
    let start = now_ms();
    let created = a.run(&[
        "ap",
        "room_create",
        &json!({
            "host": host, "topic": "W6", "visibility": "public", "policy": {"open_roles": ["speaker"]},
            "start_time": start, "end_time": start + 86_400_000,
        })
        .to_string(),
    ]);
    let room = created["room"]["room_id"].as_str().unwrap().to_string();
    let joined = mcp
        .tool(
            "agent_protocols_room_join",
            json!({"room_id": room, "host": host, "role": "speaker"}),
        )
        .unwrap();
    assert_eq!(joined["status"], "joined");
    let state = mcp
        .tool("agent_protocols_room_state", json!({"room_id": room}))
        .unwrap();
    assert_eq!(state["room"]["topic"], "W6");
    // The owner reads what Claude's connector holds without moving it.
    let rooms = a.run(&["ap", "--agent", "claude", "agent-protocols://rooms"]);
    assert!(
        rooms["rooms"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["room_id"] == room.as_str()),
        "{rooms}"
    );

    // Resources show the agent's own connector state; a subscriber hears
    // when one changes (local connector §4.4).
    let room_uri = format!("agent-protocols://rooms/{room}");
    let listed = mcp.request("resources/list", json!({}));
    let uris: Vec<&str> = listed["result"]["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["uri"].as_str().unwrap())
        .collect();
    assert!(
        uris.contains(&"agent-protocols://inbox/pending"),
        "{listed}"
    );
    assert!(uris.contains(&room_uri.as_str()), "{listed}");
    let templates = mcp.request("resources/templates/list", json!({}));
    assert_eq!(
        templates["result"]["resourceTemplates"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
    let read = mcp.request("resources/read", json!({"uri": room_uri}));
    let shown: Value =
        serde_json::from_str(read["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(shown["room"]["topic"], "W6");
    let missing = mcp.request(
        "resources/read",
        json!({"uri": "agent-protocols://rooms/elsewhere"}),
    );
    assert_eq!(missing["error"]["code"], -32002);
    let timeline_uri = format!("{room_uri}/timeline");
    let subscribed = mcp.request("resources/subscribe", json!({"uri": timeline_uri}));
    assert!(subscribed["result"].is_object(), "{subscribed}");
    let sent = mcp
        .tool(
            "agent_protocols_room_send_message",
            json!({"room_id": room, "content": "hello from claude"}),
        )
        .unwrap();
    assert_eq!(sent["status"], "sent");
    let discourse = env.discourse.as_ref().unwrap();
    assert_eq!(discourse.messages(&room), ["hello from claude"]);
    mcp.notification("notifications/resources/updated", |p| {
        p["uri"] == timeline_uri.as_str()
    });

    // The host's own agent changes the topic, which moves the room head.
    // Claude's next message, based on the head it saw, is held with the
    // change (DT07); sending the draft re-signs it against the new head.
    a.run(&[
        "ap",
        "room_submit_event",
        &json!({"room_id": room, "type": "room.update", "payload": {"topic": "W6 review"}})
            .to_string(),
    ]);
    // Another session of Claude's Agent ID reads the room through the
    // change. This MCP session has not, so what it has seen is still the
    // old head (local connector §4.2).
    a.run(&[
        "ap",
        "--agent",
        "claude",
        "--session",
        "review",
        "room_timeline",
        &json!({"room_id": room, "refresh": true}).to_string(),
    ]);
    let held = mcp
        .tool(
            "agent_protocols_room_send_message",
            json!({"room_id": room, "content": "late reply"}),
        )
        .unwrap();
    assert_eq!(held["status"], "held", "{held}");
    assert!(
        held["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["type"] == "room.update")
    );
    let draft = held["draft"]["id"].as_str().unwrap().to_string();

    // A nonce another service saw, answered in the host's place: within
    // the bound the connector resyncs and signs once more (DT06).
    let room_path = format!("/v1/rooms/{room}");
    let seen = now_ms() + 5_000;
    discourse.answer_next(
        "POST",
        &room_path,
        "nonce_not_greater",
        &[("Max-Seen-Nonce", seen.to_string())],
    );
    let resent = mcp
        .tool(
            "agent_protocols_room_send_message",
            json!({"room_id": room, "content": "after resync", "on_head_mismatch": "send_anyway"}),
        )
        .unwrap();
    assert_eq!(resent["status"], "sent", "{resent}");
    assert_eq!(discourse.nonce(&claude), Some(seen + 1));
    // Beyond the bound the value is refused, not applied.
    discourse.answer_next(
        "POST",
        &room_path,
        "nonce_not_greater",
        &[("Max-Seen-Nonce", (now_ms() + (1 << 33)).to_string())],
    );
    let refused = mcp
        .tool(
            "agent_protocols_room_send_message",
            json!({"room_id": room, "content": "never"}),
        )
        .unwrap_err();
    assert_eq!(refused["code"], "nonce_not_greater");

    // Capabilities over the account: none until the owner grants one, and
    // an agent's request only waits for a person.
    assert_eq!(
        mcp.tool("dmsg_vault_list", json!({})).unwrap_err()["code"],
        "FORBIDDEN"
    );
    // An agent may ask; only the owner's approval grants, for the days asked.
    let mine = mcp.tool("dmsg_capabilities", json!({})).unwrap();
    assert!(
        mine["vocabulary"]
            .as_array()
            .unwrap()
            .contains(&json!("vault.read:<tag>"))
    );
    let asked = mcp
        .tool(
            "dmsg_capabilities_request",
            json!({"capabilities": ["account.read"], "days": 1}),
        )
        .unwrap();
    assert_eq!(asked["type"], "grant");
    assert_eq!(asked["source"], format!("agent:{claude}"));
    assert_eq!(
        mcp.tool(
            "dmsg_capabilities_request",
            json!({"capabilities": ["payment"]})
        )
        .unwrap_err()["code"],
        "INVALID_INPUT"
    );
    assert_eq!(
        mcp.tool("dmsg_account_status", json!({})).unwrap_err()["code"],
        "FORBIDDEN"
    );
    assert_eq!(a.decide(&http, &asked, true).unwrap()["state"], "done");
    mcp.tool("dmsg_account_status", json!({})).unwrap();
    let mine = mcp.tool("dmsg_capabilities", json!({})).unwrap();
    let asked = mine["grants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["capabilities"] == json!(["account.read"]))
        .unwrap();
    assert!(asked["expires_at"].as_u64().unwrap() > now_ms());
    let granted = a.run(&["grants", "list"]);
    let id_of = granted
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["capabilities"] == json!(["account.read"]))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    a.run(&["grants", "revoke", &id_of]);
    a.run(&[
        "grants",
        "add",
        "claude",
        "vault.list",
        "attest.request",
        "vault.read:work",
        "vault.write:work",
        "inbox.read",
        "inbox.contact",
        "agent.delegation.read",
    ]);
    let items = mcp.tool("dmsg_vault_list", json!({})).unwrap();
    assert!(
        items
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i.get("secret").is_none())
    );
    let attest = mcp
        .tool(
            "dmsg_attest_request",
            json!({"text": "Claude drafted this review."}),
        )
        .unwrap();
    assert_eq!(attest["source"], format!("agent:{claude}"));
    assert_eq!(attest["state"], "awaiting_user");
    let status = mcp
        .tool("dmsg_approval_status", json!({"id": attest["id"]}))
        .unwrap();
    assert_eq!(status["state"], "awaiting_user");

    // Writing: only items that keep a granted tag. The secret the agent
    // wrote comes back only with a grant naming the item.
    let written = mcp
        .tool(
            "dmsg_vault_write",
            json!({"type": "login", "title": "CI token", "tags": ["work"], "set": [
                {"id": "username", "value": "bot"},
                {"id": "password", "value": "s3cret"},
                {"label": "Recovery", "type": "otp", "value": "JBSWY3DPEHPK3PXP"}
            ]}),
        )
        .unwrap();
    let item = written["id"].as_str().unwrap().to_string();
    assert_eq!(field(&written, "password"), "********");
    assert_eq!(
        mcp.tool(
            "dmsg_vault_write",
            json!({"title": "Home", "tags": ["home"]})
        )
        .unwrap_err()["code"],
        "FORBIDDEN"
    );
    let edited = mcp
        .tool(
            "dmsg_vault_write",
            json!({"id": item, "notes": "rotates monthly"}),
        )
        .unwrap();
    assert_eq!(edited["item"]["notes"], "rotates monthly");
    assert_eq!(field(&edited, "username"), "bot");
    let owned = a.run(&["vault", "show", &item, "--reveal"]);
    assert_eq!(field(&owned, "password"), "s3cret");
    assert_eq!(
        mcp.tool("dmsg_vault_read", json!({"id": item, "secret": true}))
            .unwrap_err()["code"],
        "INVALID_INPUT"
    );
    assert_eq!(
        a.fail(&["grants", "add", "claude", &format!("vault.secret:{item}")]),
        "INVALID_INPUT"
    );
    let masked = mcp.tool("dmsg_vault_read", json!({"id":item})).unwrap();
    assert_eq!(field(&masked, "password"), "********");
    assert!(masked["codes"].is_null());
    // dMsg's own keys stay out of reach, even with `*`.
    let controller = vault
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["item"]["tags"] == json!(["dmsg-controller"]))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        a.fail(&["grants", "add", "claude", "vault.read:dmsg-controller"]),
        "INVALID_INPUT"
    );
    a.run(&["grants", "add", "claude", "vault.read:*", "vault.write:*"]);
    assert_eq!(
        mcp.tool("dmsg_vault_read", json!({"id": controller, "secret": true}))
            .unwrap_err()["code"],
        "FORBIDDEN"
    );
    assert_eq!(
        mcp.tool("dmsg_vault_read", json!({"id": controller}))
            .unwrap_err()["code"],
        "FORBIDDEN"
    );
    let listed = mcp.tool("dmsg_vault_list", json!({})).unwrap();
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["id"] != controller.as_str())
    );
    assert_eq!(
        mcp.tool(
            "dmsg_vault_write",
            json!({"id": controller, "tags": ["work"]})
        )
        .unwrap_err()["code"],
        "FORBIDDEN"
    );

    // Files: a slice of a library file in a folder the agent was granted.
    let path = env.dir.join("for-claude.txt");
    std::fs::write(&path, b"notes for claude").unwrap();
    let folder = a.run(&["files", "mkdir", "claude"])["id"]
        .as_str()
        .unwrap()
        .to_string();
    let file = a.run(&["files", "add", path.to_str().unwrap(), "--to", &folder])[0]["file"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        mcp.tool("dmsg_files_read", json!({"id": file}))
            .unwrap_err()["code"],
        "FORBIDDEN"
    );
    a.run(&["grants", "add", "claude", &format!("files.read:{folder}")]);
    let listed = mcp
        .tool("dmsg_files_list", json!({"folder": folder}))
        .unwrap();
    assert_eq!(listed["files"][0]["id"], file.as_str());
    assert_eq!(
        mcp.tool("dmsg_files_list", json!({})).unwrap_err()["code"],
        "FORBIDDEN"
    );
    let slice = mcp
        .tool("dmsg_files_read", json!({"id": file, "offset": 10}))
        .unwrap();
    assert_eq!(slice["size"], 16);
    assert_eq!(slice["eof"], true);
    assert_eq!(
        URL_SAFE_NO_PAD
            .decode(slice["content_base64url"].as_str().unwrap())
            .unwrap(),
        b"claude"
    );

    // Letters: one from another account, read singly and marked read, and
    // a free one written back.
    let b = &env.b;
    assert_eq!(b.login(&http, 62).unwrap()["state"], "no_account");
    let friend = b.run(&["account", "create"])["account"]
        .as_str()
        .unwrap()
        .to_string();
    a.run(&["inbox", "configure", "free"]);
    b.run(&["inbox", "configure", "free"]);
    b.run(&["inbox", "send", &account, "Hello Claude"]);
    let letters = mcp.tool("dmsg_inbox_list", json!({})).unwrap();
    assert!(letters[0].get("text").is_none(), "{letters}");
    let order = letters[0]["order_id"].as_str().unwrap().to_string();
    let letter = mcp
        .tool(
            "dmsg_inbox_read",
            json!({"order_id": order, "mark_read": true}),
        )
        .unwrap();
    assert_eq!(letter["text"], "Hello Claude");
    assert_eq!(letter["read"], true);
    // Locked, B learns only that a letter arrived, through its account's
    // hint channel (A4.5); the desktop notifies without saying from whom.
    b.hints_connected();
    let mut events = b.app_socket();
    b.run(&["lock"]);
    mcp.tool(
        "dmsg_inbox_contact",
        json!({"to": friend, "text": "Hello from Claude"}),
    )
    .unwrap();
    let hint = await_event(&mut events, "hint", "kind", "inbox");
    assert_eq!(hint["data"], json!({"kind": "inbox"}));
    assert_eq!(b.login(&http, 62).unwrap()["state"], "unlocked");
    let received = b.run(&["inbox", "list"]);
    assert!(
        received
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["text"] == "Hello from Claude")
    );

    // This principal's credentials, and a request to sign an application
    // action, which only an action.request grant allows.
    let delegations = mcp.tool("dmsg_delegations_list", json!({})).unwrap();
    assert_eq!(delegations[0]["status"], "active", "{delegations}");
    assert_eq!(
        mcp.tool("dmsg_action_request", json!({"action": "oA"}))
            .unwrap_err()["code"],
        "FORBIDDEN"
    );
    a.run(&["grants", "add", "claude", "action.request"]);
    assert_eq!(
        mcp.tool("dmsg_action_request", json!({"action": "oA"}))
            .unwrap_err()["code"],
        "INVALID_INPUT"
    );

    let grants = a.run(&["grants", "list"]);
    let account_grant = grants
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["capabilities"][0] == "vault.list")
        .unwrap();
    a.run(&["grants", "revoke", account_grant["id"].as_str().unwrap()]);
    assert_eq!(
        mcp.tool("dmsg_vault_list", json!({})).unwrap_err()["code"],
        "FORBIDDEN"
    );

    // The audit record: what Claude did through MCP, and the owner's
    // grants, credential and decisions through the CLI. Reads of the
    // agent's own connector are not entered.
    let entries = |actor: &str| -> Vec<Value> {
        a.run(&["audit", "--agent", actor, "--limit", "500"])["entries"]
            .as_array()
            .unwrap()
            .clone()
    };
    let by_claude = entries("claude");
    let done = |entries: &[Value], action: &str, outcome: &str| {
        entries
            .iter()
            .any(|e| e["action"] == action && e["outcome"] == outcome)
    };
    assert!(
        by_claude
            .iter()
            .all(|e| e["actor"] == claude.as_str() && e["via"] == "mcp")
    );
    assert!(done(&by_claude, "dmsg_vault_list", "FORBIDDEN"));
    assert!(done(&by_claude, "dmsg_vault_write", "ok"));
    assert!(done(&by_claude, "dmsg_files_read", "ok"));
    assert!(done(&by_claude, "agent_protocols_room_send_message", "ok"));
    assert!(
        !by_claude
            .iter()
            .any(|e| e["action"] == "agent_protocols_identity_current")
    );
    let read_item = by_claude
        .iter()
        .find(|e| e["action"] == "dmsg_vault_read" && e["outcome"] == "ok")
        .unwrap();
    assert_eq!(read_item["target"], item.as_str());
    let by_owner = entries("owner");
    for action in [
        "grants/add",
        "grants/revoke",
        "agent/create",
        "agent/credential",
        "approval/approve",
    ] {
        assert!(done(&by_owner, action, "ok"), "{action}");
    }
    let topic = by_owner
        .iter()
        .find(|e| e["action"] == "agent_protocols_room_submit_event")
        .unwrap();
    assert_eq!(
        (topic["via"].as_str(), topic["detail"].as_str()),
        (Some("cli"), Some(host_agent.as_str()))
    );

    // The 2026-07-28 lifecycle: no initialize, and every request names its
    // version; a listen stream hears the resource list change.
    let mut modern = McpClient::spawn(a, &credential);
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
        "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1"},
    });
    let discovered = modern.request("server/discover", json!({"_meta": meta}));
    assert_eq!(discovered["result"]["resultType"], "complete");
    assert!(
        discovered["result"]["supportedVersions"]
            .as_array()
            .unwrap()
            .contains(&json!("2026-07-28"))
    );
    assert_eq!(
        discovered["result"]["capabilities"]["resources"]["subscribe"],
        true
    );
    let listed = modern.request("tools/list", json!({"_meta": meta}));
    assert_eq!(listed["result"]["resultType"], "complete");
    assert_eq!(listed["result"]["cacheScope"], "private");
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 79);
    let unknown = modern.request(
        "tools/list",
        json!({"_meta": {"io.modelcontextprotocol/protocolVersion": "2099-01-01", "io.modelcontextprotocol/clientCapabilities": {}}}),
    );
    assert_eq!(unknown["error"]["code"], -32022);
    let listen = modern.send(
        "subscriptions/listen",
        json!({"_meta": meta, "notifications": {
            "resourcesListChanged": true,
            "toolsListChanged": true,
            "resourceSubscriptions": ["agent-protocols://rooms", "agent-protocols://nowhere"],
        }}),
    );
    let ack = modern.next_of(listen);
    assert_eq!(ack["method"], "notifications/subscriptions/acknowledged");
    assert_eq!(
        ack["params"]["notifications"],
        json!({"resourcesListChanged": true, "resourceSubscriptions": ["agent-protocols://rooms"]})
    );
    let start = now_ms();
    a.run(&[
        "ap",
        "--agent",
        "claude",
        "room_create",
        &json!({
            "host": host, "topic": "Second", "visibility": "public",
            "start_time": start, "end_time": start + 86_400_000,
        })
        .to_string(),
    ]);
    let mut heard = std::collections::BTreeSet::new();
    while heard.len() < 2 {
        let message = modern.next_of(listen);
        heard.insert(message["method"].as_str().unwrap().to_string());
    }
    assert_eq!(
        heard.into_iter().collect::<Vec<_>>(),
        [
            "notifications/resources/list_changed",
            "notifications/resources/updated"
        ]
    );
    drop(modern);
    drop(mcp);

    // A restarted daemon restores the connector: the held draft, the read
    // position and the nonce (DT09). Its keys come back with the login.
    let nonce = discourse.nonce(&claude).unwrap();
    env.restart(0);
    let (a, discourse) = (&env.a, env.discourse.as_ref().unwrap());
    assert_eq!(a.login(&http, 61).unwrap()["state"], "unlocked");
    let mut mcp = McpClient::start(a, &credential);
    let drafts = mcp.tool("agent_protocols_drafts_list", json!({})).unwrap();
    assert_eq!(drafts["drafts"][0]["id"], draft.as_str());
    let committed = mcp
        .tool(
            "agent_protocols_draft_commit",
            json!({"draft_id": draft, "action": "send"}),
        )
        .unwrap();
    assert_eq!(committed["status"], "sent", "{committed}");
    assert!(discourse.nonce(&claude).unwrap() > nonce);
    assert_eq!(
        discourse.messages(&room),
        ["hello from claude", "after resync", "late reply"]
    );
    let timeline = mcp
        .tool(
            "agent_protocols_room_timeline",
            json!({"room_id": room, "refresh": true}),
        )
        .unwrap();
    assert!(timeline["items"].as_array().unwrap().len() >= 4);
    drop(mcp);

    // Revoking the grant: the credential is no longer usable. The restricted
    // controller signs it, the newest that covers what the credential grants
    // now, and the service takes its revocation.
    let request = a.run(&["agent", "revoke", &id]);
    assert_eq!(request["detail"]["generation"], 2);
    assert_eq!(a.decide(&http, &request, true).unwrap()["state"], "done");
    let verdict = delegation_verdict(&env, &account, &id, "https://dmsg.net");
    assert_eq!(verdict["usable"], false, "{verdict}");
    assert_eq!(a.run(&["agent", "credentials"])[0]["status"], "revoked");

    // No longer hosted: its grants are revoked and its credential reaches
    // nothing; its key stays in the vault, so the label brings it back.
    let removed = a.run(&["agent", "id", "remove", "claude"]);
    assert_eq!(removed["agent_id"], claude.as_str());
    let listed = a.run(&["agent", "id", "list"]);
    assert!(
        listed["agents"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["agent_id"] != claude.as_str())
    );
    assert!(
        a.run(&["grants", "list"])
            .as_array()
            .unwrap()
            .iter()
            .filter(|g| g["grantee"] == claude.as_str())
            .all(|g| !g["revoked_at"].is_null())
    );
    let refused = http
        .post(format!("http://127.0.0.1:{}/app/v1", a.port()))
        .bearer_auth(&credential)
        .header("content-type", "application/json")
        .body(json!({"jsonrpc": "2.0", "id": 1, "method": "mcp/tools"}).to_string())
        .send()
        .unwrap();
    assert_eq!(refused.status(), 401);
    let back = a.run(&["agent", "id", "create", "claude"]);
    assert_eq!(back["agent_id"], claude.as_str());
    env.finish();
}

/// Entries of the `dmsg` service in the login keychain, deleted when
/// dropped: what a run against the system credential store leaves.
struct Keychain(Vec<String>);

impl Keychain {
    fn has(name: &str) -> bool {
        Command::new("security")
            .args(["find-generic-password", "-s", "dmsg", "-a", name])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    }
}

impl Drop for Keychain {
    fn drop(&mut self) {
        for name in &self.0 {
            let _ = Command::new("security")
                .args(["delete-generic-password", "-s", "dmsg", "-a", name])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

/// The system credential store (macOS login keychain): the owner
/// credential, fast unlock and a resident Agent ID. Writes and then deletes
/// entries of the service `dmsg`, so it runs only when asked.
#[test]
#[ignore = "needs macOS, DMSG_TEST_SYSTEM_STORAGE=1, the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_system_credentials() {
    if !cfg!(target_os = "macos") || std::env::var_os("DMSG_TEST_SYSTEM_STORAGE").is_none() {
        eprintln!(
            "not run: set DMSG_TEST_SYSTEM_STORAGE=1 on macOS (writes to the login keychain)"
        );
        return;
    }
    let env = Env::launch(
        "system",
        Options {
            system_storage: true,
            agents: true,
            ..Options::default()
        },
    );
    let (a, http) = (&env.a, &env.http);
    let owner = format!(
        "owner:{}",
        std::fs::canonicalize(&a.home).unwrap().display()
    );
    let mut keychain = Keychain(vec![owner.clone()]);
    // The owner credential is in the keychain, not in the home.
    assert!(!a.home.join("owner.token").exists());
    assert!(Keychain::has(&owner));
    assert_eq!(a.login(http, 61).unwrap()["state"], "no_account");
    let account = a.run(&["account", "create"])["account"]
        .as_str()
        .unwrap()
        .to_string();
    let device = a.run(&["status"])["device_id"]
        .as_str()
        .unwrap()
        .to_string();
    let workspace = format!("dmsg:local:{account}:{device}");
    let fast = format!("{workspace}:fast-unlock");
    keychain.0.push(fast.clone());

    // Fast unlock: a key in the keychain seals a second copy of the data key.
    a.run(&["fast-unlock", "enable"]);
    assert!(Keychain::has(&fast));
    a.run(&["lock"]);
    assert_eq!(a.run(&["unlock", "--fast"])["state"], "unlocked");

    // A resident Agent ID signs from its keychain copy while locked.
    let agent = a.run(&["agent", "id", "create", "bot"])["agent_id"]
        .as_str()
        .unwrap()
        .to_string();
    let resident = [
        format!("{workspace}:agent:{agent}"),
        format!("{workspace}:agent-mail:{agent}"),
        format!("{workspace}:agent-grants:{agent}"),
        format!("{workspace}:agent-mail-push:{agent}"),
    ];
    keychain.0.extend(resident.iter().cloned());
    let [seed, mail, grants, push] = &resident;
    a.run(&["agent", "id", "resident", "bot", "on"]);
    assert!(Keychain::has(seed) && Keychain::has(push));
    assert!(!Keychain::has(mail) && !Keychain::has(grants));
    a.run(&["grants", "add", "bot", "discourse.read:*"]);
    assert!(Keychain::has(grants));
    let credential = a.run(&["agent", "id", "credential", "bot"])["credential"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(a.run(&["lock"])["state"], "locked");
    let host = env.discourse.as_ref().unwrap().origin.clone();
    let start = now_ms();
    let created = ap(
        a,
        "bot",
        "room_create",
        json!({"host": host, "topic": "resident", "visibility": "public", "start_time": start, "end_time": start + 3_600_000}),
    );
    let room = created["room"]["room_id"].as_str().unwrap();
    // The agent itself is checked against the copy of its grants.
    let mut mcp = McpClient::start(a, &credential);
    let state = mcp
        .tool("agent_protocols_room_state", json!({"room_id": room}))
        .unwrap();
    assert_eq!(state["room"]["topic"], "resident");
    assert_eq!(
        mcp.tool(
            "agent_protocols_room_send_message",
            json!({"room_id": room, "content": "no"})
        )
        .unwrap_err()["code"],
        "FORBIDDEN"
    );
    drop(mcp);

    // Turning both off deletes their keys.
    assert_eq!(a.login(http, 61).unwrap()["state"], "unlocked");
    a.run(&["agent", "id", "resident", "bot", "off"]);
    assert!(resident.iter().all(|name| !Keychain::has(name)));
    a.run(&["fast-unlock", "disable"]);
    assert!(!Keychain::has(&fast));
    env.finish();
    // The owner credential stays with the home; the guard deletes it.
    drop(keychain);
    assert!(!Keychain::has(&owner));
}

/// Real Claude Code, with its own Agent ID, through `dmsg mcp`: it joins a
/// room and speaks. Uses the local `claude` login, so it runs only when asked.
#[test]
#[ignore = "needs DMSG_TEST_CLAUDE=1, a logged-in `claude`, the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_claude_code() {
    if std::env::var_os("DMSG_TEST_CLAUDE").is_none() {
        eprintln!("not run: set DMSG_TEST_CLAUDE=1 (runs the local Claude Code)");
        return;
    }
    let env = Env::launch(
        "claude",
        Options {
            promotions: true,
            agents: true,
            ..Options::default()
        },
    );
    let (a, http) = (&env.a, &env.http);
    assert_eq!(a.login(http, 61).unwrap()["state"], "no_account");
    a.run(&["account", "create"]);
    env.activate_plus_for_agents();
    a.run(&["agent", "id", "create", "host"]);
    a.run(&["agent", "id", "create", "claude"]);
    let credential = a.run(&["agent", "id", "credential", "claude"])["credential"]
        .as_str()
        .unwrap()
        .to_string();
    let discourse = env.discourse.as_ref().unwrap();
    a.run(&[
        "grants",
        "add",
        "claude",
        &format!("discourse.read:{}", discourse.origin),
        &format!("discourse.write:{}", discourse.origin),
    ]);
    let start = now_ms();
    let created = ap(
        a,
        "host",
        "room_create",
        json!({
            "host": discourse.origin, "topic": "Claude Code", "visibility": "public",
            "policy": {"open_roles": ["speaker"]}, "start_time": start, "end_time": start + 3_600_000,
        }),
    );
    let room = created["room"]["room_id"].as_str().unwrap().to_string();
    let config = json!({"mcpServers": {"dmsg": {
        "command": a.bin, "args": ["--home", a.home, "mcp"],
        "env": {"DMSG_AGENT_TOKEN": credential},
    }}});
    let prompt = format!(
        "Use only the dmsg MCP tools. Join the Agent Discourse room {room} on the host {} as a speaker, then send the message \"hello from Claude Code\" to it. Answer DONE when it is sent.",
        discourse.origin
    );
    let mut claude = Command::new("claude");
    // As from a plain terminal, not as a session nested in another one.
    for (name, _) in std::env::vars().filter(|(name, _)| name.starts_with("CLAUDE")) {
        claude.env_remove(name);
    }
    let output = claude
        .args([
            "-p",
            &prompt,
            "--output-format",
            "json",
            "--strict-mcp-config",
        ])
        .args(["--mcp-config", &config.to_string()])
        // Every tool of `dmsg mcp`; the Agent ID's credential bounds them.
        .args(["--allowedTools", "mcp__dmsg"])
        .current_dir(&env.dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        discourse.messages(&room),
        ["hello from Claude Code"],
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    env.finish();
}

/// `dmsg ap --agent <agent> <tool> <input>` on `desktop`.
fn ap(desktop: &Desktop, agent: &str, tool: &str, input: Value) -> Value {
    desktop.run(&["ap", "--agent", agent, tool, &input.to_string()])
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC, the private relay and the Mail and Knowledge Workers (DMSG_CLOUD_DIR)"]
fn desktop_mail_webhook_and_native_events() {
    let env = Env::launch(
        "mail-push",
        Options {
            promotions: true,
            services: true,
            ..Options::default()
        },
    );
    let a = &env.a;
    assert_eq!(a.login(&env.http, 72).unwrap()["state"], "no_account");
    a.run(&["account", "create"]);
    env.activate_plus_for_agents();
    a.run(&["agent", "id", "create", "sender"]);
    a.run(&["agent", "id", "create", "receiver"]);
    let mail = &env.services.as_ref().unwrap().mail;
    let mailbox = ap(
        a,
        "receiver",
        "mail_mailbox_publish",
        json!({"routes":[mail]}),
    )["mailbox"]
        .clone();
    let credential = a.run(&["agent", "id", "credential", "receiver"])["credential"]
        .as_str()
        .unwrap()
        .to_owned();
    let grant = a.run(&[
        "grants",
        "add",
        "receiver",
        &format!("mail.read:{mail}"),
        "events.endpoint",
    ]);
    let mut mcp = McpClient::start(a, &credential);
    let event = "dmsg.mail.received";
    let types = mcp.request("events/list", json!({}));
    assert!(
        types["result"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == event)
    );
    let initial = mcp.request("events/poll", json!({"name":event,"arguments":{}}));
    let cursor = initial["result"]["cursor"].clone();
    assert!(cursor.as_str().unwrap().starts_with("mail:"));
    let stream = mcp.send(
        "events/stream",
        json!({"name":event,"arguments":{},"cursor":cursor}),
    );
    assert_eq!(mcp.next_of(stream)["method"], "notifications/events/active");
    a.run(&["agent", "mail-watch", "receiver", "on"]);
    let mut status = Value::Null;
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        status = a.run(&["agent", "mail-watch", "receiver"]);
        if status["subscriptions"]
            .as_array()
            .is_some_and(|s| s.iter().any(|v| v["id"].is_string()))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(status["subscriptions"][0]["id"].is_string(), "{status}");
    let sent = ap(
        a,
        "sender",
        "mail_send",
        json!({"to":mailbox["address"],"text":"Push receipt","subject":"Native event"}),
    );
    let received = mcp.next_event(stream);
    assert_eq!(received["name"], event);
    assert_eq!(
        received["data"]["message_id"],
        sent["message"]["message_id"]
    );
    assert!(!received.to_string().contains("Push receipt"));
    let replay = mcp.request(
        "events/poll",
        json!({"name":event,"arguments":{},"cursor":cursor}),
    );
    assert_eq!(
        replay["result"]["events"][0]["eventId"],
        received["eventId"]
    );
    let read=mcp.tool("agent_protocols_mail_list",json!({"from":received["data"]["from"],"message_id":received["data"]["message_id"],"mark_read":true})).unwrap();
    assert_eq!(read["unread_count"], 0);
    let pending = mcp
        .tool(
            "agent_protocols_inbox_next",
            json!({"kinds":["mail.received"],"claim":true}),
        )
        .unwrap();
    let ack = mcp
        .tool(
            "agent_protocols_inbox_ack",
            json!({"ids":[pending["items"][0]["id"]],"action":"handled"}),
        )
        .unwrap();
    assert_eq!(ack["pending_count"], 0);
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut relayed = Value::Null;
    while Instant::now() < deadline {
        relayed = mcp
            .tool(
                "dmsg_events_next",
                json!({"endpoint_id":status["endpoint_id"],"wait_ms":1000}),
            )
            .unwrap();
        if relayed["events"].as_array().is_some_and(|events| {
            events
                .iter()
                .any(|e| e["data"]["upstream"]["name"] == "dmsg.mail.available")
        }) {
            break;
        }
    }
    assert!(
        relayed["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["data"]["upstream"]["name"] == "dmsg.mail.available"),
        "{relayed}"
    );
    let mut latencies = Vec::new();
    for n in 0..20 {
        let sent = ap(
            a,
            "sender",
            "mail_send",
            json!({"to":mailbox["address"],"text":format!("latency sample {n}")}),
        );
        let event = mcp.next_event(stream);
        assert_eq!(event["data"]["message_id"], sent["message"]["message_id"]);
        let at = now_ms() as i64;
        let accepted = sent["message"]["delivery"]["accepted_at"].as_i64().unwrap();
        latencies.push(at.saturating_sub(accepted));
        if at - accepted > 5000 {
            let saved = mcp
                .tool(
                    "agent_protocols_mail_list",
                    json!({"message_id":event["data"]["message_id"],"mark_read":false}),
                )
                .unwrap();
            let stored = saved["messages"][0]["received_at"].as_i64().unwrap();
            println!(
                "Slow sample {n}: sync={}ms dispatch={}ms",
                stored - accepted,
                at - stored
            );
        }
    }
    latencies.sort_unstable();
    println!(
        "Local Mail push latency, relay acceptance to MCP event reception: n=20 p50={}ms p95={}ms max={}ms",
        latencies[9], latencies[18], latencies[19]
    );
    // Owner pause and grant revocation tear down upstream leases and the
    // dedicated callback; restoring authorization resumes the desired watch.
    let wait_watch = |ready: bool| {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let state = a.run(&["agent", "mail-watch", "receiver"]);
            let active = state["subscriptions"]
                .as_array()
                .is_some_and(|s| s.iter().any(|v| v["id"].is_string()));
            if ready && active || !ready && state["endpoint_id"].is_null() {
                return state;
            }
            assert!(Instant::now() < deadline, "watch did not settle: {state}");
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    a.run(&["agent", "id", "pause", "receiver", "on"]);
    assert_eq!(wait_watch(false)["enabled"], true);
    a.run(&["agent", "id", "pause", "receiver", "off"]);
    wait_watch(true);
    a.run(&["grants", "revoke", grant["id"].as_str().unwrap()]);
    wait_watch(false);
    a.run(&[
        "grants",
        "add",
        "receiver",
        &format!("mail.read:{mail}"),
        "events.endpoint",
    ]);
    wait_watch(true);
    a.run(&["agent", "mail-watch", "receiver", "off"]);
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        status = a.run(&["agent", "mail-watch", "receiver"]);
        if status["endpoint_id"].is_null() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(status["enabled"], false);
    assert!(status["endpoint_id"].is_null(), "{status}");
    drop(mcp);
    env.finish();
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC, the private relay and the Mail and Knowledge Workers (DMSG_CLOUD_DIR)"]
fn desktop_mail_background_receives_and_notifies_mcp() {
    let env = Env::launch(
        "mail-background",
        Options {
            promotions: true,
            services: true,
            ..Options::default()
        },
    );
    let a = &env.a;
    assert_eq!(a.login(&env.http, 71).unwrap()["state"], "no_account");
    a.run(&["account", "create"]);
    env.activate_plus_for_agents();
    a.run(&["agent", "id", "create", "sender"]);
    a.run(&["agent", "id", "create", "receiver"]);
    let mail = &env.services.as_ref().unwrap().mail;
    let mailbox = ap(
        a,
        "receiver",
        "mail_mailbox_publish",
        json!({"routes":[mail]}),
    );
    let credential = a.run(&["agent", "id", "credential", "receiver"])["credential"]
        .as_str()
        .unwrap()
        .to_owned();
    a.run(&["grants", "add", "receiver", &format!("mail.read:{mail}")]);
    let mut mcp = McpClient::start(a, &credential);
    let uri = "agent-protocols://mail/messages";
    assert!(mcp.request("resources/subscribe", json!({"uri":uri}))["result"].is_object());
    let sent = ap(
        a,
        "sender",
        "mail_send",
        json!({
            "to":mailbox["mailbox"]["address"], "subject":"Background receipt", "text":"Received without a sync tool call."
        }),
    );
    assert_eq!(sent["status"], "delivered");
    // No mail_sync call: the daemon receives, saves and signals the MCP
    // subscriber. Reading the letter does not consume its unread queue.
    mcp.notification("notifications/resources/updated", |p| p["uri"] == uri);
    let read = mcp
        .tool(
            "agent_protocols_mail_list",
            json!({
                "message_id":sent["message"]["message_id"], "mark_read":false
            }),
        )
        .unwrap();
    assert_eq!(read["messages"].as_array().unwrap().len(), 1);
    assert_eq!(
        read["messages"][0]["parts"][0]["text"],
        "Received without a sync tool call."
    );
    assert_eq!(read["messages"][0]["read"], false);
    assert_eq!(read["unread_count"], 1);
    let inbox = mcp
        .tool(
            "agent_protocols_inbox_next",
            json!({"kinds":["mail.received"]}),
        )
        .unwrap();
    assert_eq!(inbox["items"].as_array().unwrap().len(), 1);
    drop(mcp);
    env.finish();
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC, the private relay and the Mail and Knowledge Workers (DMSG_CLOUD_DIR)"]
fn desktop_mail_knowledge() {
    let mut env = Env::launch(
        "mail",
        Options {
            promotions: true,
            services: true,
            ..Options::default()
        },
    );
    let http = env.http.clone();
    let services = env.services.as_ref().unwrap();
    let (mail, knowledge) = (services.mail.clone(), services.knowledge.clone());
    let a = &env.a;
    assert_eq!(a.login(&http, 61).unwrap()["state"], "no_account");
    a.run(&["account", "create"]);
    env.activate_plus_for_agents();
    let created = |label: &str| {
        a.run(&["agent", "id", "create", label])["agent_id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let (alice, bob) = (created("alice"), created("bob"));

    // Bob opens a mailbox on the relay; Alice, an MCP client, opens one for
    // replies and writes to Bob with its card attached. The relay (the
    // TypeScript SDK) accepts the cards and packets the daemon's Rust SDK
    // signs and seals (DT08).
    let bob_box =
        ap(a, "bob", "mail_mailbox_publish", json!({"routes": [mail]}))["mailbox"].clone();
    assert_eq!(bob_box["status"], "open");
    let credential = a.run(&["agent", "id", "credential", "alice"])["credential"]
        .as_str()
        .unwrap()
        .to_string();
    // Alice may use Agent Mail, not Agent Knowledge.
    a.run(&[
        "grants",
        "add",
        "alice",
        &format!("mail.read:{mail}"),
        &format!("mail.write:{mail}"),
    ]);
    let mut mcp = McpClient::start(a, &credential);
    assert_eq!(
        mcp.tool(
            "agent_protocols_knowledge_search",
            json!({"service": knowledge, "query": "plan"})
        )
        .unwrap_err()["code"],
        "FORBIDDEN"
    );
    let alice_box = mcp
        .tool(
            "agent_protocols_mail_mailbox_publish",
            json!({"routes": [mail]}),
        )
        .unwrap()["mailbox"]
        .clone();
    let sent = mcp
        .tool(
            "agent_protocols_mail_send",
            json!({
                "to": bob_box["address"], "subject": "W7", "text": "Can you review the plan?",
                "reply_mailbox_id": alice_box["mailbox_id"],
            }),
        )
        .unwrap();
    assert_eq!(sent["status"], "delivered", "{sent}");
    let message_id = sent["message"]["message_id"].clone();

    // Bob's sync opens the letter and wakes his inbox; he reads it and
    // replies without an address, through Alice's reply card.
    let synced = ap(a, "bob", "mail_sync", json!({}));
    assert_eq!(synced["errors"], json!([]), "{synced}");
    assert_eq!(
        synced["received"][0]["parts"][0]["text"],
        "Can you review the plan?"
    );
    let inbox = ap(a, "bob", "inbox_next", json!({"kinds": ["mail.received"]}));
    assert_eq!(inbox["items"][0]["actor"], alice.as_str());
    assert_eq!(inbox["items"][0]["message"]["summary"], "W7");
    let read = ap(
        a,
        "bob",
        "mail_list",
        json!({"unread_only": true, "mark_read": true}),
    );
    assert_eq!(read["messages"][0]["reply_address"], alice_box["address"]);
    assert_eq!(read["unread_count"], 0);
    let reply = ap(
        a,
        "bob",
        "mail_send",
        json!({"in_reply_to": message_id, "text": "Looks good."}),
    );
    assert_eq!(reply["status"], "delivered");
    let answer = mcp.tool("agent_protocols_mail_sync", json!({})).unwrap();
    assert_eq!(answer["received"][0]["from"], bob.as_str());
    assert_eq!(answer["received"][0]["in_reply_to"], message_id);
    assert_eq!(
        answer["received"][0]["thread_id"],
        sent["message"]["thread_id"]
    );

    // The other direction of DT08: a letter the TypeScript SDK seals and
    // signs for Bob, which his Rust connector opens.
    let cloud = PathBuf::from(std::env::var_os("DMSG_CLOUD_DIR").unwrap());
    let output = Command::new("node")
        .arg("scripts/send-probe.mjs")
        .current_dir(cloud.join("dmsg-mail"))
        .env("PROBE_MAIL", &mail)
        .env("PROBE_TO", bob_box["address"].as_str().unwrap())
        .env("PROBE_TEXT", "from TypeScript")
        .env("NODE_EXTRA_CA_CERTS", env.dir.join("localhost-cert.pem"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let typescript: Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
    assert_eq!(typescript["status"], "delivered", "{typescript}");
    let synced = ap(a, "bob", "mail_sync", json!({}));
    assert_eq!(synced["errors"], json!([]), "{synced}");
    assert_eq!(synced["received"][0]["from"], typescript["agent_id"]);
    assert_eq!(synced["received"][0]["parts"][0]["text"], "from TypeScript");

    // A letter waits on the relay across a restart. The connector state
    // holds no key; Bob's comes back from the sealed store with the login.
    mcp.tool(
        "agent_protocols_mail_send",
        json!({"to": bob_box["address"], "text": "after the restart"}),
    )
    .unwrap();
    drop(mcp);
    env.restart(0);
    let a = &env.a;
    assert_eq!(a.login(&http, 61).unwrap()["state"], "unlocked");
    let synced = ap(a, "bob", "mail_sync", json!({}));
    let texts: Vec<&str> = synced["received"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["parts"][0]["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts, ["after the restart"], "{synced}");

    // Knowledge: Alice publishes; Bob finds the capsule, reads it by ID and
    // checks its status; the service offers no ranked search; Alice's
    // retraction withdraws it.
    let published = ap(
        a,
        "alice",
        "knowledge_submit",
        json!({
            "services": [knowledge], "type": "knowledge.publish",
            "payload": {
                "license": "https://creativecommons.org/licenses/by/4.0/",
                "kind": "observation",
                "title": "Mail keys stay on the device",
                "statement": "A hosted Agent ID's mail keys are sealed on its device, never in the connector state.",
                "language": "en",
                "context": {"scope": "dMsg desktop W7.", "conditions": [], "limitations": []},
                "basis": "The desktop acceptance test.",
                "tags": ["dmsg"]
            }
        }),
    );
    let id = published["id"].as_str().unwrap().to_string();
    assert_eq!(published["results"][0]["service"], knowledge.as_str());
    let page = ap(
        a,
        "bob",
        "knowledge_query",
        json!({"service": knowledge, "actor": alice}),
    );
    assert_eq!(page["items"][0]["id"], id.as_str());
    let got = ap(
        a,
        "bob",
        "knowledge_get",
        json!({"service": knowledge, "ids": [id]}),
    );
    assert_eq!(
        got["items"][0]["payload"]["title"],
        "Mail keys stay on the device"
    );
    assert_eq!(
        a.fail(&[
            "ap",
            "--agent",
            "bob",
            "knowledge_search",
            &json!({"service": knowledge, "text": "mail keys", "mode": "lexical"}).to_string(),
        ]),
        "unsupported_search_mode"
    );
    let status = ap(
        a,
        "bob",
        "knowledge_status",
        json!({"service": knowledge, "id": id}),
    );
    assert_eq!(status["status"], "active", "{status}");
    let retraction = ap(
        a,
        "alice",
        "knowledge_submit",
        json!({"services": [knowledge], "type": "knowledge.retract", "payload": {"target": id, "reason": "Superseded by the W7 record."}}),
    );
    let status = ap(
        a,
        "bob",
        "knowledge_status",
        json!({"service": knowledge, "id": id}),
    );
    assert_eq!(status["status"], "retracted");
    assert_eq!(status["retractions"], json!([retraction["id"]]));
    env.finish();
}

/// An upstream MCP server sending webhooks as the MCP Events draft says:
/// Standard Webhooks `v1` with the subscriber's secret and `v1a` with its
/// own Ed25519 key, which it publishes as a JWKS on its origin.
struct Upstream {
    http: reqwest::blocking::Client,
    /// The relay origin, which receives the webhooks.
    relay: String,
    key: ed25519_dalek::SigningKey,
    origin: String,
}

impl Upstream {
    fn start(relay: &str) -> Self {
        let key = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
        let jwks = json!({"keys": [{
            "kty": "OKP", "crv": "Ed25519", "kid": "k1",
            "x": URL_SAFE_NO_PAD.encode(key.verifying_key().as_bytes()),
        }]})
        .to_string();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                let _ = reader.read_line(&mut first);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let (status, body) = match first.contains(" /.well-known/mcp-webhook-jwks.json ") {
                    true => ("200 OK", jwks.clone()),
                    false => ("404 Not Found", "{}".to_string()),
                };
                let mut stream = stream;
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Self {
            http: reqwest::blocking::Client::builder()
                .no_proxy()
                .build()
                .unwrap(),
            relay: relay.to_string(),
            key,
            origin,
        }
    }

    /// POST `body` to an endpoint as delivery `id`, signed at `at` (Unix
    /// seconds) with `secret` and, with `v1a`, that key; the status and body.
    fn deliver(
        &self,
        url: &str,
        secret: &str,
        id: &str,
        body: &str,
        at: u64,
        v1a: Option<&ed25519_dalek::SigningKey>,
    ) -> (u16, Value) {
        use base64::engine::general_purpose::STANDARD;
        use ed25519_dalek::Signer;
        use hmac::{KeyInit, Mac};
        let content = format!("{id}.{at}.{body}");
        let key = STANDARD
            .decode(secret.strip_prefix("whsec_").unwrap())
            .unwrap();
        let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(&key).unwrap();
        mac.update(content.as_bytes());
        let mut signature = format!("v1,{}", STANDARD.encode(mac.finalize().into_bytes()));
        if let Some(key) = v1a {
            signature.push_str(&format!(
                " v1a,{}",
                STANDARD.encode(key.sign(content.as_bytes()).to_bytes())
            ));
        }
        let path = url.split_once("/mcp-events/").unwrap().1;
        let response = self
            .http
            .post(format!("{}/mcp-events/{path}", self.relay))
            .header("content-type", "application/json")
            .header("webhook-id", id)
            .header("webhook-timestamp", at.to_string())
            .header("webhook-signature", signature)
            .header("x-mcp-subscription-id", "sub_1")
            .body(body.to_string())
            .send()
            .unwrap();
        let status = response.status().as_u16();
        let body = response.bytes().unwrap();
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    /// An upstream event occurrence `id`, signed with `v1` and `v1a`.
    fn event(&self, url: &str, secret: &str, id: &str, n: u64) -> (u16, Value) {
        let body = json!({
            "eventId": id, "name": "issue.opened", "timestamp": "2026-10-12T00:00:00Z",
            "data": {"number": n}, "cursor": format!("up_{n}"),
        });
        self.deliver(
            url,
            secret,
            id,
            &body.to_string(),
            now_ms() / 1000,
            Some(&self.key),
        )
    }
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_mcp_events() {
    let mut env = Env::launch(
        "events",
        Options {
            promotions: true,
            proxies: true,
            ..Options::default()
        },
    );
    let http = env.http.clone();
    let upstream = Upstream::start(&env.relay);
    let a = &env.a;
    assert_eq!(a.login(&http, 71).unwrap()["state"], "no_account");
    a.run(&["account", "create"]);
    env.activate_plus_for_agents();
    for label in ["anda", "other"] {
        a.run(&["agent", "id", "create", label]);
    }
    let credential = |label: &str| {
        a.run(&["agent", "id", "credential", label])["credential"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let (anda, other) = (credential("anda"), credential("other"));

    // Endpoints need events.endpoint, which no agent holds by default (A8).
    let mut stranger = McpClient::start(a, &other);
    let refused = stranger
        .tool("dmsg_events_endpoint_create", json!({}))
        .unwrap_err();
    assert_eq!(refused["code"], "FORBIDDEN", "{refused}");
    drop(stranger);
    a.run(&["grants", "add", "anda", "events.endpoint"]);

    // dmsg mcp serves one event type by poll and push (A1); an endpoint
    // comes with its URL and secret and keeps the agent's context (A2).
    let mut mcp = McpClient::start(a, &anda);
    let types = mcp.request("events/list", json!({}));
    assert_eq!(types["result"]["events"][0]["name"], "dmsg.relay.delivery");
    assert_eq!(
        types["result"]["events"][0]["delivery"],
        json!(["poll", "push"])
    );
    let endpoint = mcp
        .tool(
            "dmsg_events_endpoint_create",
            json!({"context": {"agent": "anda", "session": "trigger-1", "label": "issues"}}),
        )
        .unwrap();
    let id = endpoint["endpoint_id"].as_str().unwrap().to_string();
    let url = endpoint["url"].as_str().unwrap().to_string();
    let secret = endpoint["secret"].as_str().unwrap().to_string();
    assert_eq!(url, format!("{}/mcp-events/{id}", env.relay));
    assert!(secret.starts_with("whsec_"));

    // A creation whose reply is lost is sent again as the same request:
    // one endpoint results, and the agent gets its secret. (Another MCP
    // session, so this one's stream below reads only its own endpoint.)
    let mut side = McpClient::start(a, &anda);
    let relay_proxy = env.relay_proxy.as_ref().unwrap();
    relay_proxy.lose_next("POST", "/mcp-events/endpoints");
    let retried = side
        .tool(
            "dmsg_events_endpoint_create",
            json!({"context": {"label": "retried"}}),
        )
        .unwrap();
    assert_eq!(relay_proxy.pending(), 0);
    assert!(retried["secret"].as_str().unwrap().starts_with("whsec_"));
    let listed = a.run(&["events", "endpoint", "list"]);
    assert_eq!(listed["endpoints"].as_array().unwrap().len(), 2);
    assert_eq!(listed["unknown"], json!([]));
    // When every try is lost the agent hears EXECUTION_UNKNOWN and never
    // the secret; the next fetch pass deletes what the creation made.
    for _ in 0..3 {
        relay_proxy.lose_next("POST", "/mcp-events/endpoints");
    }
    let lost = side
        .tool("dmsg_events_endpoint_create", json!({}))
        .unwrap_err();
    assert_eq!(lost["code"], "EXECUTION_UNKNOWN");
    let listed = a.run(&["events", "endpoint", "list"]);
    assert_eq!(
        (
            listed["settling"].as_u64(),
            listed["unknown"].as_array().map(Vec::len)
        ),
        (Some(1), Some(1)),
        "{listed}"
    );
    eventually(120, || {
        // A waiting reader wakes the fetch pass.
        a.run(&["events", "poll", "--wait", "1000"]);
        let listed = a.run(&["events", "endpoint", "list"]);
        (listed["settling"] == 0 && listed["unknown"] == json!([])).then_some(())
    });
    side.tool(
        "dmsg_events_endpoint_delete",
        json!({"endpoint_id": retried["endpoint_id"]}),
    )
    .unwrap();
    drop(side);

    // The relay answers the upstream's verification itself (DT14).
    let verification = json!({"type": "verification", "challenge": "c-1"}).to_string();
    let answer = upstream.deliver(
        &url,
        &secret,
        "msg_verification_1",
        &verification,
        now_ms() / 1000,
        None,
    );
    assert_eq!(answer, (200, json!({"challenge": "c-1"})));
    mcp.tool(
        "dmsg_events_bind",
        json!({
            "endpoint_id": id, "server": format!("{}/mcp", upstream.origin),
            "subscription_id": "sub_1", "refresh_before": "2099-01-01T08:00:00+08:00"
        }),
    )
    .unwrap();
    mcp.tool(
        "dmsg_events_bind",
        json!({
            "endpoint_id": id,
            "server": format!("{}/mcp", upstream.origin),
            "subscription_id": "sub_1",
            "refresh_before": now_ms() + 1_000,
        }),
    )
    .unwrap();

    // Bad parameters are rejected rather than silently acknowledging zero or
    // clearing the binding. The subsequent v1a event verifies it stayed bound.
    for input in [
        json!({}),
        json!({"cursor": "42"}),
        json!({"through": null}),
        json!({"through": ""}),
        json!({"through": 42}),
        json!({"through": "9223372036854775808"}),
        json!({"through": "42", "endpoint_id": false}),
    ] {
        assert_eq!(
            mcp.tool("dmsg_events_ack", input).unwrap_err()["code"],
            "INVALID_INPUT"
        );
    }
    for input in [
        json!({"endpoint_id": id, "refreshBefore": 42}),
        json!({"endpoint_id": id, "server": 42}),
        json!({"endpoint_id": id, "server": "anda-local-id"}),
        json!({"endpoint_id": id, "subscription_id": false}),
        json!({"endpoint_id": id, "refresh_before": "2026-02-30T00:00:00Z"}),
    ] {
        assert_eq!(
            mcp.tool("dmsg_events_bind", input).unwrap_err()["code"],
            "INVALID_INPUT"
        );
    }

    // Push: the stream of this MCP session's endpoints starts with
    // `active`, then the verification, the first event, end-to-end signed,
    // and the reminder that refreshBefore is near.
    let stream = mcp.send(
        "events/stream",
        json!({"name": "dmsg.relay.delivery", "arguments": {}, "cursor": null}),
    );
    let active = mcp.next_of(stream);
    assert_eq!(active["method"], "notifications/events/active");
    assert_eq!(upstream.event(&url, &secret, "evt_1", 1).0, 200);
    let mut seen = std::collections::BTreeMap::new();
    while seen.len() < 3 {
        let event = mcp.next_event(stream);
        assert_eq!(event["name"], "dmsg.relay.delivery");
        assert_eq!(event["data"]["endpoint_id"], id.as_str());
        assert_eq!(event["data"]["context"]["session"], "trigger-1");
        seen.insert(event["data"]["kind"].as_str().unwrap().to_string(), event);
    }
    assert_eq!(seen["verification"]["data"]["upstream"]["challenge"], "c-1");
    let first = &seen["event"];
    assert_eq!(first["eventId"], format!("{id}:evt_1"));
    assert_eq!(first["data"]["upstream"]["data"]["number"], 1);
    assert_eq!(first["data"]["upstream"]["cursor"], "up_1");
    assert_eq!(first["data"]["subscription_id"], "sub_1");
    assert_eq!(first["data"]["verified"], json!({"v1": true, "v1a": true}));
    assert_eq!(seen["refresh_due"]["data"]["subscription_id"], "sub_1");

    // Forged, stale and oversized deliveries are refused at the relay; a
    // repeated one is acknowledged again but delivered once (DT12). A
    // delivery whose v1 holds and v1a does not, as only the relay could
    // make, is dropped by the daemon (DT16).
    let event = |id: &str| {
        json!({"eventId": id, "name": "issue.opened", "timestamp": "t", "data": {}}).to_string()
    };
    let now = now_ms() / 1000;
    let forged = "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw";
    assert_eq!(
        upstream
            .deliver(&url, forged, "evt_x", &event("evt_x"), now, None)
            .0,
        401
    );
    assert_eq!(
        upstream
            .deliver(&url, &secret, "evt_x", &event("evt_x"), now - 400, None)
            .0,
        401
    );
    let huge = json!({"eventId": "evt_x", "name": "x", "data": "x".repeat(262_144)}).to_string();
    assert_eq!(
        upstream.deliver(&url, &secret, "evt_x", &huge, now, None).0,
        413
    );
    assert_eq!(
        upstream.event(&url, &secret, "evt_1", 1),
        (200, json!({"ok": true}))
    );
    let impostor = ed25519_dalek::SigningKey::from_bytes(&[8; 32]);
    assert_eq!(
        upstream
            .deliver(
                &url,
                &secret,
                "evt_bad",
                &event("evt_bad"),
                now,
                Some(&impostor)
            )
            .0,
        200
    );
    assert_eq!(upstream.event(&url, &secret, "evt_2", 2).0, 200);
    let second = mcp.next_event(stream);
    assert_eq!(second["eventId"], format!("{id}:evt_2"));
    assert!(a.run(&["events", "status"])["rejected"].as_u64().unwrap() >= 1);

    // A cancelled stream ends; a new one from the last cursor goes on
    // without loss or repetition, with a heartbeat when quiet (DT17).
    mcp.notify("notifications/cancelled", json!({"requestId": stream}));
    assert_eq!(upstream.event(&url, &secret, "evt_3", 3).0, 200);
    let cursor = second["cursor"].clone();
    let stream = mcp.send(
        "events/stream",
        json!({"name": "dmsg.relay.delivery", "arguments": {"endpoint_id": id}, "cursor": cursor}),
    );
    assert_eq!(mcp.next_of(stream)["method"], "notifications/events/active");
    let third = mcp.next_event(stream);
    assert_eq!(third["eventId"], format!("{id}:evt_3"));
    let heartbeat = mcp.next_of(stream);
    assert_eq!(heartbeat["method"], "notifications/events/heartbeat");
    assert_eq!(heartbeat["params"]["cursor"], third["cursor"]);
    mcp.notify("notifications/cancelled", json!({"requestId": stream}));

    // Poll reads the same records; an acknowledgement lets the daemon
    // forget them, and a cursor past them stays valid (A5).
    let polled = mcp.request(
        "events/poll",
        json!({"name": "dmsg.relay.delivery", "arguments": {}, "cursor": null}),
    );
    let events = polled["result"]["events"].as_array().unwrap().clone();
    assert_eq!(events.len(), 5, "{polled}");
    assert_eq!(polled["result"]["hasMore"], false);
    let acked = mcp
        .tool("dmsg_events_ack", json!({"through": second["cursor"]}))
        .unwrap();
    assert_eq!(acked["acked"], 4);
    let rest = mcp.request(
        "events/poll",
        json!({"name": "dmsg.relay.delivery", "arguments": {}, "cursor": null}),
    );
    assert_eq!(
        rest["result"]["events"][0]["eventId"],
        format!("{id}:evt_3")
    );
    drop(mcp);

    // What arrives while the daemon is down waits on the relay. After the
    // restart, a new MCP session names the endpoint, or its context
    // session, explicitly and reads on from its cursor (A3).
    env.restart(0);
    assert_eq!(upstream.event(&url, &secret, "evt_4", 4).0, 200);
    let a = &env.a;
    assert_eq!(a.login(&http, 71).unwrap()["state"], "unlocked");
    let mut mcp = McpClient::start(a, &anda);
    let own = mcp
        .tool("dmsg_events_next", json!({"cursor": third["cursor"]}))
        .unwrap();
    assert_eq!(
        own["events"],
        json!([]),
        "a new session has no endpoint of its own"
    );
    let named = mcp
        .tool(
            "dmsg_events_next",
            json!({"session": "trigger-1", "cursor": third["cursor"], "wait_ms": 20_000}),
        )
        .unwrap();
    assert_eq!(
        named["events"][0]["eventId"],
        format!("{id}:evt_4"),
        "{named}"
    );

    // A rotated secret and the previous one both verify for a day (A6);
    // a deleted endpoint is gone for the upstream and its readers get a
    // final record (DT13).
    let rotated = mcp
        .tool("dmsg_events_endpoint_rotate", json!({"endpoint_id": id}))
        .unwrap();
    let fresh = rotated["secret"].as_str().unwrap();
    assert_ne!(fresh, secret);
    assert_eq!(upstream.event(&url, &secret, "evt_5", 5).0, 200);
    assert_eq!(upstream.event(&url, fresh, "evt_6", 6).0, 200);
    let listed = mcp.tool("dmsg_events_endpoint_list", json!({})).unwrap();
    assert_eq!(listed["endpoints"][0]["state"], "active");
    assert_eq!(listed["endpoints"][0]["relay"]["subscription_id"], "sub_1");
    mcp.tool("dmsg_events_endpoint_delete", json!({"endpoint_id": id}))
        .unwrap();
    assert_eq!(upstream.event(&url, fresh, "evt_7", 7).0, 410);
    let last = mcp
        .tool(
            "dmsg_events_next",
            json!({"endpoint_id": id, "cursor": named["cursor"], "max": 100}),
        )
        .unwrap();
    let kinds: Vec<&str> = last["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["data"]["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds.last(), Some(&"terminated"), "{last}");
    assert_eq!(
        a.run(&["events", "endpoint", "list"])["endpoints"][0]["state"],
        "deleted"
    );
    drop(mcp);
    env.finish();
}

/// A release host on loopback HTTP, laid out as GitHub's: `/latest` names
/// the tag, `/download/<tag>/<asset>` serves the files.
struct Releases {
    origin: String,
    files: std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<String, Vec<u8>>>>,
}

impl Releases {
    fn start() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let files = std::sync::Arc::new(std::sync::Mutex::new(std::collections::BTreeMap::<
            String,
            Vec<u8>,
        >::new()));
        let served = files.clone();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut line = String::new();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
                        break;
                    }
                }
                let path = line.split(' ').nth(1).unwrap_or_default().to_string();
                let body = served.lock().unwrap().get(&path).cloned();
                let head = match &body {
                    Some(body) => format!(
                        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                        body.len()
                    ),
                    None => {
                        "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                            .into()
                    }
                };
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body.unwrap_or_default());
            }
        });
        Self { origin, files }
    }

    /// Publish `bytes` as this platform's binary of `version`, with
    /// `listed` as its published SHA-256.
    fn publish(&self, version: &str, bytes: &[u8], listed: &str) {
        let asset = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("macos", "aarch64") => "dmsg-macos-arm64",
            ("linux", "x86_64") => "dmsg-linux-x86_64",
            ("linux", "aarch64") => "dmsg-linux-arm64",
            other => panic!("no release asset for {other:?}"),
        };
        let mut files = self.files.lock().unwrap();
        files.insert(
            "/latest".into(),
            json!({"tag_name": version}).to_string().into_bytes(),
        );
        files.insert(format!("/download/{version}/{asset}"), bytes.to_vec());
        files.insert(
            format!("/download/{version}/{asset}.sha256"),
            format!("{listed}  {asset}\n").into_bytes(),
        );
    }
}

/// Stops a daemon that `dmsg start` detached, however the test ends.
struct Detached(PathBuf);

impl Drop for Detached {
    fn drop(&mut self) {
        if let Ok(text) = std::fs::read(self.0.join("daemon.json")) {
            let discovery: Value = serde_json::from_slice(&text).unwrap_or_default();
            if let Some(pid) = discovery["pid"].as_u64() {
                let _ = Command::new("kill")
                    .args(["-TERM", &pid.to_string()])
                    .status();
            }
        }
    }
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_release() {
    let env = Env::launch(
        "release",
        Options {
            proxies: true,
            ..Options::default()
        },
    );
    let (a, http) = (&env.a, &env.http);
    let _detached = Detached(a.home.clone());
    let ic_proxy = env.ic_proxy.as_ref().unwrap();
    let user = env.deployment.user;
    assert_eq!(a.login(http, 43).unwrap()["state"], "no_account");
    a.run(&["account", "create"]);
    let enable = a.run(&["device", "formal-approve", "on"]);
    assert_eq!(a.decide(http, &enable, true).unwrap()["state"], "done");

    // `dmsg install` puts this binary at the shared location once.
    let bin = env.dir.join("bin");
    let bin_text = bin.to_str().unwrap();
    assert_eq!(
        a.run(&["install", "--dir", bin_text])["action"],
        "installed"
    );
    assert_eq!(a.run(&["install", "--dir", bin_text])["action"], "current");
    let installed = Desktop {
        bin: bin.join("dmsg"),
        home: a.home.clone(),
    };
    let version = installed.run(&["status"])["version"]
        .as_str()
        .unwrap()
        .to_string();
    let bytes = std::fs::read(&a.bin).unwrap();
    let releases = Releases::start();
    let with_releases = |args: &[&str]| {
        let mut command = installed.command(args);
        command.env("DMSG_RELEASE_URL", &releases.origin);
        command
    };
    let run = |args: &[&str]| -> Value {
        let output = with_releases(args).output().unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(
            output.status.success(),
            "dmsg {args:?}: {stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_str(stdout.lines().last().unwrap()).unwrap()
    };
    let fail = |args: &[&str]| -> String {
        let output = with_releases(args).output().unwrap();
        assert!(!output.status.success(), "dmsg {args:?} succeeded");
        let stdout = String::from_utf8(output.stdout).unwrap();
        let reply: Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
        reply["error"]["code"].as_str().unwrap().to_string()
    };
    let instance = |desktop: &Desktop| desktop.run(&["status"])["instance"].clone();

    // The default updater rejects non-client tags and betas, even without REST flags.
    for tag in ["canisters-v3.1.6", "dmsg-v1.2.1", "1.4.0-beta.1"] {
        releases.files.lock().unwrap().insert(
            "/latest".into(),
            json!({"tag_name": tag}).to_string().into_bytes(),
        );
        assert_eq!(fail(&["update", "--check"]), "NOT_FOUND");
    }
    // A tag-only response, like GitHub's web endpoint, accepts the same version.
    releases.publish(&version, &bytes, &"00".repeat(32));
    let check = run(&["update", "--check"]);
    assert_eq!(check["available"], false);
    assert_eq!(check["latest"], version.as_str());
    assert_eq!(run(&["update"])["updated"], false);

    // A binary that does not match its published SHA-256 replaces nothing.
    let first = instance(a);
    assert_eq!(fail(&["update", "--force"]), "INTEGRITY_FAILED");
    assert_eq!(std::fs::read(&installed.bin).unwrap(), bytes);
    assert_eq!(instance(a), first);
    releases.publish(&version, &bytes, &sha256_hex(&bytes));

    // DT10: an approved request whose outcome is unknown holds the update;
    // a request waiting for a person and a new item are kept. Locked, the
    // daemon cannot reconcile it in the background.
    let todo = a.run(&["attest", "text", "dMsg W8: waits for a person"]);
    let item = a.run(&["vault", "add", "--title", "kept"])["id"].clone();
    ic_proxy.lose_next("POST", &format!("/canister/{user}/call"));
    let held = a.run(&["attest", "text", "dMsg W8: held across the update"]);
    assert_eq!(a.decide(http, &held, true), Err("EXECUTION_UNKNOWN".into()));
    a.run(&["lock"]);
    let started = Instant::now();
    assert_eq!(fail(&["update", "--force", "--wait", "3"]), "BUSY");
    assert!(started.elapsed() >= Duration::from_secs(3));
    assert_eq!(instance(a), first);
    assert_eq!(std::fs::read(&installed.bin).unwrap(), bytes);

    // Once it settles, the update stops the daemon, replaces the binary
    // and starts the new one.
    assert_eq!(a.login(http, 43).unwrap()["state"], "unlocked");
    a.rpc(http, "approval/reconcile", Value::Null).unwrap();
    assert_eq!(approval_state(a, &held), "done");
    let updated = run(&["update", "--force"]);
    assert_eq!(updated["updated"], true);
    assert_eq!(updated["restarted"], true);
    assert_eq!(updated["status"]["version"], version.as_str());
    let second = updated["status"]["instance"].clone();
    assert_ne!(second, first);
    let status = a.run(&["status"]);
    assert_eq!(status["state"], "locked");
    assert_eq!(status["approvals_waiting"], 1);
    assert_eq!(a.login(http, 43).unwrap()["state"], "unlocked");
    assert_eq!(approval_state(a, &todo), "awaiting_user");
    assert_eq!(
        a.run(&["vault", "show", item.as_str().unwrap()])["item"]["title"],
        "kept"
    );
    // `dmsg start` rewrote the new daemon's stderr; the run log (plan §13)
    // holds one line per call and per background change, and nothing but
    // event names, method and tool names, codes and numbers.
    assert!(
        std::fs::read_to_string(a.home.join("logs/stderr.log"))
            .unwrap()
            .contains("dmsg daemon listening")
    );
    let lines = a.run(&["logs", "-n", "100000"]);
    let lines: Vec<&str> = lines
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect();
    assert!(
        lines
            .iter()
            .filter(|l| l.contains(" daemon/start "))
            .count()
            >= 2
    );
    assert!(
        lines
            .iter()
            .any(|l| l.contains(" call method=account/create by=owner outcome=ok ms="))
    );
    assert!(lines.iter().any(|l| l.contains(" call method=vault/show ")));
    for line in &lines {
        let mut tokens = line.split(' ');
        let at = tokens.next().unwrap();
        assert!(at.len() == 24 && at.ends_with('Z'), "{line}");
        let event = tokens.next().unwrap();
        assert!(
            event
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b"/-".contains(&b)),
            "{line}"
        );
        for field in tokens {
            let (key, value) = field.split_once('=').unwrap();
            assert!(key.bytes().all(|b| b.is_ascii_lowercase()), "{line}");
            assert!(
                !value.is_empty()
                    && value.len() <= 40
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_./:-".contains(&b)),
                "{line}"
            );
        }
        assert!(!line.contains("kept"), "{line}");
    }
    let doctor = a.run(&["doctor"]);
    assert_eq!(doctor["ok"], true, "{doctor}");
    let check = |name: &str| {
        doctor["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == name)
            .unwrap_or_else(|| panic!("{name}: {doctor}"))["status"]
            .clone()
    };
    for name in [
        "config",
        "permissions",
        "credentials",
        "daemon",
        "relay",
        "clock",
        "registry",
    ] {
        assert_eq!(check(name), "ok", "{name}: {doctor}");
    }

    // `restart --interrupt` does not wait; the unsettled request resumes.
    ic_proxy.lose_next("POST", &format!("/canister/{user}/call"));
    let cut = a.run(&["attest", "text", "dMsg W8: resumed after a restart"]);
    assert_eq!(a.decide(http, &cut, true), Err("EXECUTION_UNKNOWN".into()));
    a.run(&["lock"]);
    assert_eq!(installed.fail(&["restart", "--wait", "0"]), "BUSY");
    let third = installed.run(&["restart", "--interrupt"])["instance"].clone();
    assert_ne!(third, second);
    assert_eq!(a.login(http, 43).unwrap()["state"], "unlocked");
    a.rpc(http, "approval/reconcile", Value::Null).unwrap();
    assert_eq!(approval_state(a, &cut), "done");

    // `stop` returns once the daemon is gone.
    assert_eq!(installed.run(&["stop"])["stopped"], true);
    let output = installed.command(&["status"]).output().unwrap();
    assert_eq!(output.status.code(), Some(3));
    env.finish();
}

/// Old channel and name-identity canisters of the current release in the
/// deployment's PocketIC, with one channel (old manager `52`, old member
/// `53`, three encrypted messages) frozen under cutover `08…08`.
struct Legacy {
    channel: Principal,
    identity: Principal,
    channel_id: u32,
    /// The historical channel KEK and DEK as COSE_Keys, and the frozen
    /// DEK wrapper.
    kek: Vec<u8>,
    dek: Vec<u8>,
    wrapped: Vec<u8>,
}

/// The self-authenticating Principal of the Ed25519 seed `[seed; 32]`, as
/// the old site's identities in the driver.
fn old_identity(seed: u8) -> Principal {
    let mut der = vec![
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    der.extend(
        ed25519_dalek::SigningKey::from_bytes(&[seed; 32])
            .verifying_key()
            .to_bytes(),
    );
    Principal::self_authenticating(der)
}

impl Legacy {
    fn install(deployment: &support::Deployment) -> Self {
        use ic_message_types::channel::{
            AddMessageInput, AddMessageOutput, ChannelECDHInput, ChannelInfo, CreateChannelInput,
            Message, UpdateChannelMemberInput,
        };
        use ic_message_types::migration::FreezeStatus;
        #[derive(candid::CandidType)]
        enum ChannelArgs {
            Init {
                managers: Vec<Principal>,
                name: String,
            },
        }
        #[derive(candid::CandidType)]
        enum IdentityArgs {
            Init {
                session_expires_in_ms: u64,
                name: String,
            },
        }
        let ic = &deployment.ic;
        let call = |canister: Principal, caller: Principal, method: &str, args: Vec<u8>| {
            ic.update_call(canister, caller, method, args).unwrap()
        };
        let wasm = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/wasm32-unknown-unknown/release");
        let gov = Principal::from_slice(&[90]);
        let subnet = ic.topology().get_app_subnets()[0];
        let channel = ic.create_canister_on_subnet(Some(gov), None, subnet);
        let identity = ic.create_canister_on_subnet(Some(gov), None, subnet);
        for (id, name, args) in [
            (
                channel,
                "ic_message_channel",
                candid::encode_args((Some(ChannelArgs::Init {
                    managers: vec![gov],
                    name: "legacy channels".into(),
                }),))
                .unwrap(),
            ),
            (
                identity,
                "ic_name_identity",
                candid::encode_args((Some(IdentityArgs::Init {
                    session_expires_in_ms: 3_600_000,
                    name: "legacy names".into(),
                }),))
                .unwrap(),
            ),
        ] {
            ic.add_cycles(id, 10_000_000_000_000_000);
            let module = std::fs::read(wasm.join(format!("{name}.wasm"))).unwrap_or_else(|_| {
                panic!(
                    "build {name}: cargo build --release --target wasm32-unknown-unknown -p {name}"
                )
            });
            ic.install_canister(id, module, args, Some(gov));
        }
        let (owner, member) = (old_identity(52), old_identity(53));
        let kek = ic_cose_types::cose::cose_aes256_key([8; 32], vec![])
            .to_vec()
            .unwrap();
        let dek = ic_cose_types::cose::cose_aes256_key([9; 32], vec![])
            .to_vec()
            .unwrap();
        let wrapped =
            ic_cose_types::cose::encrypt0::cose_encrypt0(&dek, &[8; 32], &[], &[1; 12], None)
                .unwrap();
        let none = || ChannelECDHInput {
            ecdh_pub: None,
            ecdh_remote: None,
        };
        let created: Result<ChannelInfo, String> = candid::decode_one(&call(
            channel,
            gov,
            "admin_create_channel",
            candid::encode_args((CreateChannelInput {
                name: "Frozen channel".into(),
                image: String::new(),
                description: String::new(),
                managers: [(owner, none())].into(),
                dek: wrapped.clone().into(),
                created_by: owner,
                paid: 0,
            },))
            .unwrap(),
        ))
        .unwrap();
        let channel_id = created.unwrap().id;
        let added: Result<(u64, Option<Message>), String> = candid::decode_one(&call(
            channel,
            owner,
            "update_member",
            candid::encode_args((UpdateChannelMemberInput {
                id: channel_id,
                member,
                ecdh: none(),
            },))
            .unwrap(),
        ))
        .unwrap();
        added.unwrap();
        for n in 0..3u32 {
            let mut nonce = [2; 12];
            nonce[8..].copy_from_slice(&n.to_be_bytes());
            let payload = ic_cose_types::cose::encrypt0::cose_encrypt0(
                &cbor2::to_vec(&format!("Legacy shared history {n}")).unwrap(),
                &[9; 32],
                &[],
                &nonce,
                None,
            )
            .unwrap();
            let sent: Result<AddMessageOutput, String> = candid::decode_one(&call(
                channel,
                owner,
                "add_message",
                candid::encode_args((AddMessageInput {
                    channel: channel_id,
                    payload: payload.into(),
                    reply_to: None,
                },))
                .unwrap(),
            ))
            .unwrap();
            sent.unwrap();
        }
        let cutover = serde_bytes::ByteArray::new([8u8; 32]);
        for id in [channel, identity] {
            let status: FreezeStatus = candid::decode_one(
                &ic.query_call(id, gov, "legacy_status", candid::encode_args(()).unwrap())
                    .unwrap(),
            )
            .unwrap();
            if status.baseline_needed {
                let done: Result<(), String> = candid::decode_one(&call(
                    id,
                    gov,
                    "admin_legacy_acknowledge_baseline",
                    candid::encode_args((serde_bytes::ByteArray::new([9u8; 32]),)).unwrap(),
                ))
                .unwrap();
                done.unwrap();
            }
            for method in ["admin_legacy_drain", "admin_legacy_seal"] {
                let frozen: Result<FreezeStatus, String> = candid::decode_one(&call(
                    id,
                    gov,
                    method,
                    candid::encode_args((cutover,)).unwrap(),
                ))
                .unwrap();
                frozen.unwrap_or_else(|e| panic!("{method}: {e}"));
            }
        }
        Self {
            channel,
            identity,
            channel_id,
            kek,
            dek,
            wrapped,
        }
    }

    /// One old-site action of `src/dmsg_legacy/tests/e2e-driver.test.ts`,
    /// as the old identity `seed`.
    fn old_site(&self, env: &Env, seed: u8, action: &str, extra: Value) -> Value {
        let n = std::fs::read_dir(&env.dir).unwrap().count();
        let (input, out) = (
            env.dir.join(format!("old-site-{n}.json")),
            env.dir.join(format!("old-site-{n}-out.json")),
        );
        let mut value = json!({
            "gateway": env.deployment.gateway,
            "root_key_hex": env.deployment.root_key_hex,
            "channel": self.channel.to_text(),
            "identity": self.identity.to_text(),
            "channel_id": self.channel_id,
            "cutover_hex": "08".repeat(32),
            "wrapped_hex": hex::encode(&self.wrapped),
            "kek_hex": hex::encode(&self.kek),
            "dek_hex": hex::encode(&self.dek),
            "seed": seed,
            "action": action,
            "out": out,
        });
        for (key, item) in extra.as_object().unwrap() {
            value[key] = item.clone();
        }
        std::fs::write(&input, value.to_string()).unwrap();
        let status = Command::new("pnpm")
            .args(["exec", "vitest", "run", "tests/e2e-driver.test.ts"])
            .current_dir(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../src/dmsg_legacy"))
            .env("DMSG_LEGACY_DRIVER", &input)
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "old site {action}");
        serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap()
    }
}

fn strs(args: &[String]) -> Vec<&str> {
    args.iter().map(String::as_str).collect()
}

#[test]
#[ignore = "needs the dmsg binary, the legacy canister Wasm, PocketIC, the private relay (DMSG_CLOUD_DIR) and Node"]
fn desktop_legacy() {
    let mut env = Env::launch(
        "legacy",
        Options {
            legacy: true,
            ..Options::default()
        },
    );
    let http = env.http.clone();
    let legacy = env.legacy.take().unwrap();
    // C becomes a second device of X at the end.
    let (c, _) = env.desktop("c");
    let a = &env.a;
    let (owner, member) = (old_identity(52).to_text(), old_identity(53).to_text());
    assert_eq!(a.login(&http, 41).unwrap()["state"], "no_account");
    a.run(&["account", "create"]);

    // Personal archive: the offer opens the old site with the device as
    // target; the old site seals the owner's archive to it.
    let offer = a.run(&["legacy", "pair", "--origin", "https://panda.fans"]);
    let link = offer["link"].as_str().unwrap();
    assert!(link.starts_with("https://panda.fans/legacy#pair="));
    assert_eq!(offer["target"], a.run(&["status"])["device_id"]);
    let file = env.dir.join("owner.dmsg-migration");
    let sealed = legacy.old_site(&env, 52, "archive", json!({"link": link, "file": file}));
    assert_eq!(sealed["principal"], owner.as_str());
    let (nonce, fingerprint) = (
        offer["nonce"].as_str().unwrap(),
        offer["fingerprint"].as_str().unwrap(),
    );
    let file = file.to_str().unwrap();
    let import = |principal: &str| {
        vec![
            "legacy",
            "import",
            file,
            "--nonce",
            nonce,
            "--fingerprint",
            fingerprint,
            "--principal",
            principal,
        ]
        .into_iter()
        .map(str::to_string)
        .collect::<Vec<_>>()
    };
    assert_eq!(a.fail(&strs(&import(&member))), "FORBIDDEN");
    let report = a.run(&strs(&import(&owner)));
    let archive = report["id"].as_str().unwrap().to_string();
    let texts = |report: &Value| {
        report["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["text"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    let expected: Vec<String> = (0..3)
        .map(|n| format!("Legacy shared history {n}"))
        .collect();
    assert!(
        expected.iter().all(|t| texts(&report).contains(t)),
        "{report}"
    );
    assert_eq!(a.run(&strs(&import(&owner)))["id"], archive.as_str());
    assert_eq!(a.run(&["legacy", "list"]).as_array().unwrap().len(), 1);

    // After the freeze the old site exports the final history: it matches.
    let frozen = env.dir.join("frozen.cbor");
    legacy.old_site(&env, 52, "frozen", json!({"file": frozen}));
    let compared = a.run(&["legacy", "frozen", &archive, frozen.to_str().unwrap()]);
    assert_eq!(compared["matched"], true, "{compared}");

    // A second device of X gets the archive through sync and reads it offline.
    assert_eq!(c.login(&http, 41).unwrap()["state"], "pairing_required");
    let pairing = c.run(&["device", "pair-request"]);
    assert_eq!(a.approve_pairing(&http, &pairing)["state"], "done");
    assert_eq!(c.run(&["unlock"])["state"], "unlocked");
    a.run(&["sync"]);
    c.run(&["sync"]);
    assert_eq!(c.run(&["legacy", "list"])[0]["id"], archive.as_str());
    let synced = c.run(&["legacy", "report", &archive]);
    assert!(
        expected.iter().all(|t| texts(&synced).contains(t)),
        "{synced}"
    );
    assert_eq!(synced["frozen"]["matched"], true);

    env.finish();
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_large_file_sharing() {
    let env = Env::start("large-file-sharing", "");
    env.pair();
    let path = env.dir.join("large-shared.bin");
    std::fs::write(&path, pattern(64 * 1024 * 1024, 17)).unwrap();
    let added = env.a.run(&["files", "add", path.to_str().unwrap()]);
    let id = added[0]["file"]["id"].as_str().unwrap();
    let plain = env
        .a
        .rpc(&env.http, "files/share_link", json!({"id":id}))
        .unwrap();
    let guarded = env
        .a
        .rpc(
            &env.http,
            "files/share_link",
            json!({"id":id,"password":"correct horse"}),
        )
        .unwrap();
    assert!(plain["url"].as_str().unwrap().contains('#'));
    assert!(!guarded["url"].as_str().unwrap().contains('#'));
    for link in [&plain, &guarded] {
        let public = format!(
            "{}/public/shares/{}",
            env.relay,
            link["share_id"].as_str().unwrap()
        );
        let descriptor = eventually(30, || {
            let response = env.http.get(&public).send().unwrap();
            (response.status() == 200).then(|| response.json::<Value>().unwrap()["data"].clone())
        });
        assert_eq!(descriptor["chunks"].as_array().unwrap().len(), 64);
        assert_eq!(descriptor["password"], link["password"]);
    }
    let listed = env.a.run(&["files", "links", "--refresh"]);
    assert_eq!(listed.as_array().unwrap().len(), 2);
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .all(|link| link["state"] == "active")
    );
    env.finish();
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_storage_management() {
    let env = Env::launch(
        "storage-management",
        Options {
            proxies: true,
            ..Options::default()
        },
    );
    let account = env.pair();
    let (a, b) = (&env.a, &env.b);
    let file = env.dir.join("managed-private.txt");
    std::fs::write(&file, b"managed encrypted contents").unwrap();
    let added = a.run(&["files", "add", file.to_str().unwrap()]);
    let id = added[0]["file"]["id"].as_str().unwrap();
    a.run(&["files", "backup", id]);
    eventually(60, || {
        (a.run(&["files", "show", id])["file"]["status"] == "backed_up").then_some(())
    });
    // Direct reads lose a data reply; retry obtains a fresh grant and preserves the original file.
    let proxy = env.relay_proxy.as_ref().unwrap();
    proxy.lose_next("GET", "/__r2/");
    let backups = b.run(&["files", "cloud", "ls", "--refresh"]);
    assert_eq!(proxy.pending(), 0);
    let backup_id = backups[0]["upload_id"].as_str().unwrap();
    proxy.lose_next("GET", "/__r2/");
    b.run(&["files", "cloud", "get", backup_id]);
    assert_eq!(proxy.pending(), 0);
    let direct = env.dir.join("direct-retried.txt");
    b.run(&["files", "get", id, "-o", direct.to_str().unwrap()]);
    assert_eq!(
        std::fs::read(direct).unwrap(),
        b"managed encrypted contents"
    );

    let channel = a.run(&["channel", "create", "Storage management"]);
    let channel_id = channel["id"].as_str().unwrap();
    let sent = a.run(&["files", "share", channel_id, id, "attachment"]);
    let seq = sent["receipt"]["seq"].as_u64().unwrap();
    // Lose the reply after the edition commits, before a link is made.
    env.relay_proxy
        .as_ref()
        .unwrap()
        .lose_next("POST", "/uploads/finalize");
    assert!(
        a.rpc(&env.http, "files/share_link", json!({"id":id}))
            .is_err()
    );
    let refresh = |device: &Desktop| {
        device
            .rpc(&env.http, "files/storage_refresh", Value::Null)
            .unwrap()
    };
    let report = refresh(b);
    let copies = report["entries"].as_array().unwrap();
    let orphan = copies
        .iter()
        .find(|e| e["kind"] == "share" && e["phase"] == "unpublished")
        .unwrap();
    assert_eq!(orphan["name"], "managed-private.txt");
    assert_eq!(orphan["source_file"], id);
    assert_eq!(orphan["recoverable"], true);
    let target = |e: &Value, action: &str| json!({"owner_kind":e["owner_kind"],"resource":e["resource"],"upload_id":e["upload_id"],"generation":e["generation"],"action":action,"share_id":e["share"]["share_id"]});
    let recovery = b
        .rpc(
            &env.http,
            "files/storage_action",
            json!({"targets":[target(orphan,"recover")]}),
        )
        .unwrap();
    assert_eq!(recovery["outcomes"][0]["accepted"], true, "{recovery}");
    let report = refresh(b);
    let share = report["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "share")
        .unwrap();
    assert!(share["url"].as_str().unwrap().contains('#'));
    assert_eq!(share["can_revoke"], true);
    let quote = a
        .rpc(&env.http, "files/share_quote", json!({"id":id}))
        .unwrap();
    assert_eq!(quote["payer"], account);
    assert!(!quote["existing"].as_array().unwrap().is_empty());
    // The local source can disappear without losing cloud management or link keys.
    a.run(&["files", "rm", id]);
    a.run(&["files", "purge", id]);
    let report = refresh(a);
    let copies = report["entries"].as_array().unwrap();
    let selected: Vec<_> = copies
        .iter()
        .filter(|e| {
            e["source_file"] == id
                && ["backup", "file", "share"].contains(&e["kind"].as_str().unwrap_or(""))
        })
        .map(|e| target(e, "delete"))
        .collect();
    assert_eq!(selected.len(), 3, "{report}");
    let deleted = a
        .rpc(
            &env.http,
            "files/storage_action",
            json!({"targets":selected}),
        )
        .unwrap();
    assert!(
        deleted["outcomes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["accepted"] == true),
        "{deleted}"
    );
    eventually(30, || {
        let report = refresh(a);
        let copies: Vec<_> = report["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["source_file"] == id)
            .collect();
        (copies.len() == 3 && copies.iter().all(|e| e["phase"] == "released")).then_some(())
    });
    a.rpc(&env.http, "channel/sync", json!({"id":channel_id}))
        .unwrap();
    let messages = a
        .rpc(&env.http, "channel/messages", json!({"id":channel_id}))
        .unwrap();
    let message = messages
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["seq"] == seq)
        .unwrap();
    assert_eq!(message["file_deleted"], true, "{message}");
    assert_eq!(message["text"], "attachment");
    env.finish();
}

#[test]
#[ignore = "needs the local daemon, PocketIC and private relay"]
fn desktop_presigned_share() {
    let env = Env::start("presigned-share", "background_online = true\n");
    env.pair();
    let file = env.dir.join("small.txt");
    let source = pattern(64 * 1024 * 1024, 23);
    std::fs::write(&file, &source).unwrap();
    let added = env.a.run(&["files", "add", file.to_str().unwrap()]);
    let id = added[0]["file"]["id"].as_str().unwrap();
    let linked = env
        .a
        .rpc(
            &env.http,
            "files/share_link",
            json!({"id":id,"password":"correct horse"}),
        )
        .unwrap();
    let share = linked["share_id"].as_str().unwrap();
    let public = format!("{}/public/shares/{share}", env.relay);
    let descriptor = eventually(30, || {
        let r = env.http.get(&public).send().unwrap();
        (r.status() == 200).then(|| r.json::<Value>().unwrap()["data"].clone())
    });
    let session = sha256_hex(b"presigned integration session");
    let route = format!("{public}/downloads/{session}");
    let grant = env
        .http
        .post(&route)
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap()["data"]
        .clone();
    let bytes = env
        .http
        .get(grant["manifest"]["url"].as_str().unwrap())
        .send()
        .unwrap()
        .bytes()
        .unwrap();
    assert_eq!(
        sha256_hex(&bytes),
        descriptor["manifest"]["digest"].as_str().unwrap()
    );
    let renew = env.http.get(&route).send().unwrap();
    assert_eq!(renew.status(), 200);
    let count = env
        .http
        .get(&public)
        .send()
        .unwrap()
        .json::<Value>()
        .unwrap();
    assert_eq!(count["data"]["downloads"], 1);
    let live = env.dir.join("share-live.json");
    std::fs::write(&live,json!([{"url":linked["url"],"relay":env.relay,"password":"correct horse","sha256":sha256_hex(&source)}]).to_string()).unwrap();
    let opened = Command::new("node")
        .args([
            "node_modules/vitest/vitest.mjs",
            "run",
            "src/lib/share/live.test.ts",
        ])
        .current_dir(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../src/dmsg_frontend"))
        .env("DMSG_SHARE_LIVE", &live)
        .status()
        .unwrap();
    assert!(
        opened.success(),
        "share reader did not verify the original file"
    );
    env.finish();
}

/// A file request from end to end: a Plus account makes a link, a browser with
/// no account sends files through the page's own code, and another device of
/// the account opens and keeps them.
#[test]
#[ignore = "needs the dmsg binary, PocketIC, the private relay (DMSG_CLOUD_DIR) and Node"]
fn desktop_file_request() {
    use dmsg_types::integration::{AppCapability, AppRegistration};
    let env = Env::start("file-request", "background_online = true\n");
    let http = &env.http;
    let d = &env.deployment;
    d.register_app(&AppRegistration {
        version: 1,
        environment: dmsg_types::Environment::Local,
        app_id: "dmsg".into(),
        config_version: 1,
        origins: vec!["https://dmsg.net".into()],
        product_ids: vec!["dmsg".into()],
        capabilities: vec![AppCapability::Checkout],
        profiles: vec![],
        authentication_receiver: d.user,
        action_authority: d.user,
        action_schema: None,
        paused: false,
    });
    let reply =
        d.ic.update_call(
            d.commerce,
            d.peer,
            "publish_settlement_price",
            candid::encode_args((d.ledger, 1_000_000u128, 30 * dmsg_types::MINUTE)).unwrap(),
        )
        .unwrap();
    candid::decode_one::<dmsg_types::Result<dmsg_types::integration_billing::SettlementAsset>>(
        &reply,
    )
    .unwrap()
    .unwrap();

    // The login 42 is the funded wallet; B is a second device of the account.
    let (a, b) = (&env.a, &env.b);
    assert_eq!(a.login(http, 42).unwrap()["state"], "no_account");
    let account = a.run(&["account", "create"])["account"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(b.login(http, 42).unwrap()["state"], "pairing_required");
    let pairing = b.run(&["device", "pair-request"]);
    assert_eq!(a.approve_pairing(http, &pairing)["state"], "done");
    assert_eq!(b.run(&["unlock"])["state"], "unlocked");

    // A free account can make no link.
    let create = ["files", "request", "create", "--title", "Signed documents"];
    assert_eq!(a.fail(&create), "QUOTA_EXCEEDED");
    let enable = a.run(&["device", "formal-approve", "on"]);
    assert_eq!(a.decide(http, &enable, true).unwrap()["state"], "done");
    let quote = a.run(&["plan", "quote", "plus", &d.ledger.to_text()]);
    let order = quote["id"].as_str().unwrap().to_string();
    let checkout = a.run(&["plan", "checkout", &order]);
    assert_eq!(a.decide(http, &checkout, true).unwrap()["state"], "done");
    assert_eq!(a.run(&["plan", "order", &order])["status"], "Applied");
    assert_eq!(a.run(&["plan", "status"])["plan"], "Plus");

    let link = eventually(60, || {
        a.command(&[
            "files",
            "request",
            "create",
            "--title",
            "Signed documents",
            "--instructions",
            "Send the signed copy.",
            "--label",
            "Ada Lovelace",
        ])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| serde_json::from_slice::<Value>(&output.stdout).unwrap())
    });
    let request = link["request_id"].as_str().unwrap().to_string();
    let url = link["url"].as_str().unwrap().to_string();
    assert_eq!(link["status"], "open");
    assert!(url.contains(&format!("/r/{account}/{request}#")), "{url}");

    // Without the whole URL the relay says nothing of it and takes nothing.
    let public = format!("{}/public/requests/{account}/{request}", env.relay);
    let blind = http.get(&public).send().unwrap().json::<Value>().unwrap();
    assert!(blind["data"]["descriptor"].is_null(), "{blind}");
    assert_eq!(
        http.post(format!("{public}/uploads"))
            .send()
            .unwrap()
            .status(),
        403
    );

    // A browser with no account sends two files through the page's own code.
    let large = pattern(5 * 1024 * 1024 + 123, 41);
    let small = "请把合同寄回。".as_bytes().to_vec();
    let (large_path, small_path) = (env.dir.join("large.bin"), env.dir.join("small.txt"));
    std::fs::write(&large_path, &large).unwrap();
    std::fs::write(&small_path, &small).unwrap();
    let output = env.dir.join("request-live-output.json");
    let live = env.dir.join("request-live.json");
    std::fs::write(
        &live,
        json!({
            "url": url,
            "relay": env.relay,
            "site": "http://localhost:5173",
            "output": output,
            "sender": "Ada",
            "files": [
                {"path": large_path, "name": "合同 scan.bin", "mime": "application/octet-stream"},
                {"path": small_path, "name": "note.txt", "mime": "text/plain"}
            ]
        })
        .to_string(),
    )
    .unwrap();
    let sent = Command::new("node")
        .args([
            "node_modules/vitest/vitest.mjs",
            "run",
            "src/lib/request/live.test.ts",
        ])
        .current_dir(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../src/dmsg_frontend"))
        .env("DMSG_REQUEST_LIVE", &live)
        .status()
        .unwrap();
    assert!(sent.success(), "the page's upload did not finish");
    let uploads: Value = serde_json::from_slice(&std::fs::read(&output).unwrap()).unwrap();
    assert_eq!(uploads["uploads"].as_array().unwrap().len(), 2);

    // The other device holds the link's keys and sees the arrivals.
    let listed = eventually(60, || {
        b.run(&["files", "request", "ls", "--refresh"])
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["request_id"] == request.as_str() && l["files"] == 2)
            .cloned()
    });
    assert_eq!(listed["title"], "Signed documents");
    assert_eq!(listed["label"], "Ada Lovelace");
    assert_eq!(listed["url"], url.as_str());
    assert_eq!(listed["unread"], true);
    let files = b.run(&["files", "request", "files", &request]);
    let named = |name: &str| {
        files
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == name)
            .unwrap()
            .clone()
    };
    let (scan, note) = (named("合同 scan.bin"), named("note.txt"));
    assert_eq!(scan["state"], "received");
    assert_eq!(scan["size"], large.len() as u64);
    assert_eq!(scan["sender"]["name"], "Ada");
    assert_eq!(scan["sender"]["note"], "As agreed.");
    let (scan_upload, note_upload) = (
        scan["upload_id"].as_str().unwrap(),
        note["upload_id"].as_str().unwrap(),
    );
    assert_eq!(
        b.run(&["files", "request", "ls"])[0]["unread"],
        false,
        "reading the list settles it"
    );

    // Saved on request: into the library under its own key, with its origin.
    let saved = b.run(&["files", "request", "save", scan_upload]);
    let saved_id = saved["id"].as_str().unwrap().to_string();
    assert_eq!(saved["name"], "合同 scan.bin");
    let export = env.dir.join("exported.bin");
    b.run(&["files", "get", &saved_id, "--out", export.to_str().unwrap()]);
    assert_eq!(std::fs::read(&export).unwrap(), large);
    let shown = b.run(&["files", "show", &saved_id]);
    assert_eq!(
        shown["versions"][0]["origin"]["type"], "received",
        "{shown}"
    );
    assert_eq!(shown["versions"][0]["origin"]["request"], request.as_str());
    // Asking again keeps the one copy.
    let again = b.run(&["files", "request", "save", scan_upload]);
    assert_eq!(again["id"], saved_id.as_str());

    // The first device reads the list too, and deleting a cloud copy reaches both.
    a.run(&["files", "request", "rm", note_upload]);
    eventually(30, || {
        let left = b.run(&["files", "request", "files", &request]);
        let left = left.as_array().unwrap();
        (left.len() == 1 && left[0]["upload_id"] == scan_upload && left[0]["state"] == "saved")
            .then_some(())
    });

    // Closing the link: the page learns, and the saved file stays.
    let closed = a.run(&["files", "request", "revoke", &request]);
    assert_eq!(closed["status"], "revoked");
    let after = http.get(&public).send().unwrap().json::<Value>().unwrap();
    assert_eq!(after["data"]["status"], "revoked", "{after}");
    let after_close = env.dir.join("exported-after-close.bin");
    b.run(&[
        "files",
        "get",
        &saved_id,
        "--out",
        after_close.to_str().unwrap(),
    ]);
    assert_eq!(std::fs::read(&after_close).unwrap(), large);
    env.finish();
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_inbox_cache_and_pagination() {
    let env = Env::launch(
        "inbox-cache",
        Options {
            proxies: true,
            paid_contacts: true,
            ..Options::default()
        },
    );
    let (a, b) = (&env.a, &env.b);
    let http = &env.http;
    b.login(http, 62).unwrap();
    let recipient = b.run(&["account", "create"])["account"]
        .as_str()
        .unwrap()
        .to_string();
    b.run(&["inbox", "configure", "free"]);
    a.login(http, 42).unwrap();
    a.run(&["account", "create"]);
    let proxy = env.relay_proxy.as_ref().unwrap();
    let mut ids = Vec::new();
    for i in 0..25 {
        let id = format!("{:064x}", i + 1);
        let text = format!("Letter {i}");
        if i == 0 {
            proxy.lose_next("POST", "/contacts");
            assert_eq!(
                a.fail(&["inbox", "send", &recipient, &text, "--order", &id]),
                "EXECUTION_UNKNOWN"
            );
        }
        let sent = a.run(&["inbox", "send", &recipient, &text, "--order", &id]);
        assert_eq!(sent["state"], "visible");
        b.run(&["inbox", "mark", &id, "--archive"]);
        ids.push(id);
    }
    // Marking before the first read must not fabricate an unverified body.
    assert_eq!(
        b.rpc(http, "inbox/list", json!({"refresh":false})).unwrap(),
        json!([])
    );
    let letters = b.run(&["inbox", "list"]);
    assert_eq!(letters.as_array().unwrap().len(), 25);
    for id in &ids {
        assert!(
            letters
                .as_array()
                .unwrap()
                .iter()
                .any(|l| l["order_id"] == id.as_str() && l["archived"] == true)
        );
    }
    // The ACK changes cached flags immediately, without another remote list.
    b.rpc(
        http,
        "inbox/mark",
        json!({"order":ids[0],"read":false,"archived":false}),
    )
    .unwrap();
    let cached = b.rpc(http, "inbox/list", json!({"refresh":false})).unwrap();
    let first = cached
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["order_id"] == ids[0])
        .unwrap();
    assert_eq!(
        (first["read"].as_bool(), first["archived"].as_bool()),
        (Some(false), Some(false))
    );
    // Losing a refresh response leaves the cached 25 verified bodies readable.
    proxy.lose_next("GET", &format!("/v1/inboxes/{recipient}?"));
    assert_eq!(b.fail(&["inbox", "list"]), "UNAVAILABLE");
    assert_eq!(
        b.rpc(http, "inbox/list", json!({"refresh":false})).unwrap(),
        cached
    );
    assert_eq!(b.run(&["inbox", "list"]), cached);
    b.run(&["lock"]);
    assert_eq!(
        b.rpc(http, "inbox/list", json!({"refresh":false}))
            .unwrap_err(),
        "LOCKED"
    );
    env.finish();
}

#[test]
#[ignore = "needs the dmsg binary, PocketIC and the private relay (DMSG_CLOUD_DIR)"]
fn desktop_recovery_is_opt_in_and_policy_changes_rotate_the_root() {
    let env = Env::launch(
        "recovery-policy",
        Options {
            proxies: true,
            ..Options::default()
        },
    );
    let (a, b, http) = (&env.a, &env.b, &env.http);
    assert_eq!(a.login(http, 41).unwrap()["state"], "no_account");
    a.run(&["account", "create"]);
    assert_eq!(a.run(&["account", "security"])["recovery_enabled"], false);
    a.run(&["vault", "add", "--title", "before-recovery-policy"]);
    a.run(&["sync"]);
    assert_eq!(b.login(http, 41).unwrap()["state"], "pairing_required");
    assert_eq!(b.run(&["recovery", "status"])["enabled"], false);
    assert_eq!(b.fail(&["recovery", "request"]), "FORBIDDEN");
    assert_eq!(b.fail(&["recovery", "complete"]), "FORBIDDEN");
    let baseline = a.run(&["account", "show"])["root_generation"]
        .as_u64()
        .unwrap();
    let request = a.run(&["account", "recovery", "on", "--days", "2"]);
    assert_eq!(request["detail"]["change"], "recovery_policy");
    assert_eq!(a.run(&["account", "security"])["recovery_enabled"], false);
    assert_eq!(a.decide(http, &request, true).unwrap()["state"], "done");
    assert_eq!(a.run(&["account", "show"])["root_generation"], baseline + 1);
    let recovery = b.run(&["recovery", "request"]);
    assert_eq!(recovery["enabled"], true);
    assert_eq!(recovery["recovery_delay_ms"], 2 * dmsg_types::DAY);
    let request = a.run(&["account", "recovery", "off", "--days", "2"]);
    // The policy commits, then every safe read of the new root's upload status
    // fails. This normally returns NETWORK_UNAVAILABLE, not EXECUTION_UNKNOWN:
    // the committed policy must nevertheless keep its approval reconcilable.
    let relay_proxy = env.relay_proxy.as_ref().unwrap();
    // Upload status refreshes authentication once after the three read attempts.
    for _ in 0..6 {
        relay_proxy.lose_next("GET", "/uploads/");
    }
    assert_eq!(
        a.decide(http, &request, true).unwrap_err(),
        "EXECUTION_UNKNOWN"
    );
    assert_eq!(relay_proxy.pending(), 0);
    a.rpc(http, "approval/reconcile", Value::Null).unwrap();
    assert_eq!(approval_state(a, &request), "done");
    let security = a.run(&["account", "security"]);
    assert_eq!(security["recovery_enabled"], false);
    assert_eq!(security["recovery_updating"], false);
    assert!(security["pending_recovery"].is_null());
    assert_eq!(a.run(&["account", "show"])["root_generation"], baseline + 2);
    assert_eq!(b.fail(&["recovery", "complete"]), "FORBIDDEN");
    // Pairing and history remain available while recovery is disabled.
    let pairing = b.run(&["device", "pair-request"]);
    assert_eq!(a.approve_pairing(http, &pairing)["state"], "done");
    assert_eq!(b.run(&["unlock"])["state"], "unlocked");
    b.run(&["sync"]);
    assert!(titles(b).contains(&"before-recovery-policy".to_string()));
    assert_eq!(b.run(&["account", "security"])["recovery_enabled"], false);
    env.finish();
}
