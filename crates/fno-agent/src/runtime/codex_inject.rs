//! `mail-inject --harness codex`: LIVE delivery into a running codex session
//! over the codex app-server daemon socket (US8, node). The codex sibling
//! of [`crate::mail_inject`]'s claude `control.sock` path. Python's send path
//! (`_mail_inject_codex`) runs this as a subprocess and falls back to the durable
//! bus ONLY when it reports not-delivered (live-inject-first).
//!
//! Transport = JSON-RPC text frames over a WebSocket over a Unix socket (mirrors
//! [`crate::logs_client`]). Unlike the claude path, the `turn/start` RPC RESPONSE
//! is itself the delivery confirmation (the daemon accepts and queues the turn
//! synchronously), so there is no transcript growth-poll.
//!
//! # The daemon prerequisite (why this can be a no-op)
//!
//! A default `codex` TUI runs its app-server IN-PROCESS with no socket on disk.
//! The socket appears when a codex app-server daemon is running
//! (`codex app-server daemon start`, standalone install + ChatGPT login); TUIs
//! launched afterward auto-attach to it. The socket FILE also outlives its
//! daemon, so liveness is the connect attempt itself: a refusal (or a missing
//! file) makes `deliver_via_codex_daemon` return `"no-daemon"` and the caller
//! writes the durable floor. e2e verification
//! needs the user's daemon; the pure builders + `classify_turn_start_response`
//! below are the correct-by-construction unit-tested core.
//!
//! Protocol map verified against `~/code/tools/codex/codex-rs/` (app-server-protocol
//! rpc.rs / v2/turn.rs, app-server-client remote.rs initialize handshake).

use crate::codex_sockets::Kept;
use crate::harness::Harness;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::protocol::{Request, ResponsePayload};
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio::net::UnixStream;
use tokio_tungstenite::tungstenite::Message;

/// Overall budget for connect + handshake + turn/start round-trip. The daemon
/// responds promptly; this only bounds a wedged socket so the command cannot hang.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Frame-skip ceiling per read: notifications and unrelated ids are skipped, but
/// a chatty (or silent) socket must not loop forever before the timeout fires.
const MAX_FRAMES: usize = 64;

const LOADED_PAGE_SIZE: u32 = 100;
pub(crate) const MAX_LOADED_PAGES: usize = 64;

#[derive(Debug, serde::Serialize, PartialEq, Eq)]
pub struct LoadedThread {
    pub session_id: String,
    pub cwd: String,
}

/// The shared codex app-server control socket: `$CODEX_HOME/app-server-control/
/// app-server-control.sock` (CODEX_HOME defaults to `~/.codex`). Absent unless a
/// codex app-server daemon is running.
pub fn codex_app_server_socket_path() -> PathBuf {
    let home = std::env::var("CODEX_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{}/.codex", std::env::var("HOME").unwrap_or_default()));
    PathBuf::from(home)
        .join("app-server-control")
        .join("app-server-control.sock")
}

/// The Codex daemon's recorded process identity. The state file is provider
/// owned, so a pid without `processStartTime` is unreadable rather than a
/// positive liveness signal.
pub struct CodexDaemonAdapter {
    provider_state_path: PathBuf,
    provider_state_fallback_path: Option<PathBuf>,
    state_path: PathBuf,
    lock_path: PathBuf,
    socket_path: PathBuf,
}

impl CodexDaemonAdapter {
    pub fn new(provider_state_path: PathBuf, lock_path: PathBuf, socket_path: PathBuf) -> Self {
        let state_path = provider_state_path
            .parent()
            .map(|parent| parent.join("fno-harness-daemon.json"))
            .unwrap_or_else(|| PathBuf::from("fno-harness-daemon.json"));
        Self {
            provider_state_path,
            provider_state_fallback_path: None,
            state_path,
            lock_path,
            socket_path,
        }
    }

    fn with_provider_state_fallback(
        provider_state_path: PathBuf,
        fallback_path: PathBuf,
        lock_path: PathBuf,
        socket_path: PathBuf,
    ) -> Self {
        let mut adapter = Self::new(provider_state_path, lock_path, socket_path);
        adapter.provider_state_fallback_path = Some(fallback_path);
        adapter
    }

    pub fn from_environment() -> Self {
        let home = std::env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".codex")))
            .unwrap_or_else(|| PathBuf::from(".codex"));
        let daemon_dir = home.join("app-server-daemon");
        Self::with_provider_state_fallback(
            daemon_dir.join("daemon.pid"),
            daemon_dir.join("app-server.pid"),
            home.join("app-server-daemon")
                .join("fno-harness-daemon.lock"),
            home.join("app-server-control")
                .join("app-server-control.sock"),
        )
    }

    /// The managed daemon's (pid, start token) from the provider-owned
    /// state file. `None` = the state is absent or unreadable: readiness
    /// degrades to unknown, never to a guessed pid.
    pub fn provider_pid_start(&self) -> Option<(u32, u64)> {
        let state = self.provider_state().ok()?;
        Some((state.pid?, state.process_start_time?))
    }

    /// The control socket path this adapter resolves.
    pub fn control_socket(&self) -> PathBuf {
        self.socket_path.clone()
    }

    /// Socket-level reachability plus the initialize handshake: the
    /// process/socket/initialize predicate, without the state wrapper.
    pub fn socket_up(&self) -> bool {
        self.socket_path.exists() && probe_codex_app_server(&self.socket_path)
    }

    fn provider_state(&self) -> Result<crate::harness_daemon::DaemonState, String> {
        let raw = match std::fs::read_to_string(&self.provider_state_path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let Some(fallback) = &self.provider_state_fallback_path else {
                    return Err(format!("read Codex daemon state: {error}"));
                };
                std::fs::read_to_string(fallback).map_err(|fallback_error| {
                    format!("read Codex daemon state: {fallback_error}")
                })?
            }
            Err(error) => return Err(format!("read Codex daemon state: {error}")),
        };
        <Self as crate::harness_daemon::HarnessDaemonAdapter>::parse_state(self, &raw)
    }
}

impl crate::harness_daemon::HarnessDaemonAdapter for CodexDaemonAdapter {
    fn harness(&self) -> &str {
        "codex"
    }

    fn state_path(&self) -> &Path {
        &self.state_path
    }

    fn lock_path(&self) -> &Path {
        &self.lock_path
    }

    fn parse_state(&self, raw: &str) -> Result<crate::harness_daemon::DaemonState, String> {
        let mut value: serde_json::Value =
            serde_json::from_str(raw).map_err(|error| error.to_string())?;
        let pid = value
            .get("pid")
            .and_then(serde_json::Value::as_u64)
            .filter(|pid| *pid > 0)
            .ok_or_else(|| "missing pid".to_string())? as u32;
        let process_start_time = ["processStartToken", "process_start_time", "startTime"]
            .into_iter()
            .find_map(|key| value.get(key).and_then(json_u64))
            .or_else(|| {
                value
                    .get("processStartTime")
                    .and_then(serde_json::Value::as_u64)
            })
            .or_else(|| {
                value
                    .get("processStartTime")
                    .and_then(serde_json::Value::as_str)
                    .filter(|start| !start.is_empty())
                    .and_then(|_| crate::daemon::process_start_time(pid))
            })
            .filter(|start| *start > 0)
            .ok_or_else(|| "missing process start time".to_string())?;
        if let Some(object) = value.as_object_mut() {
            object.insert(
                "processStartToken".to_string(),
                serde_json::Value::from(process_start_time),
            );
        }
        crate::harness_daemon::DaemonState::new(
            value,
            pid,
            process_start_time,
            self.socket_path.to_string_lossy(),
            format!("{pid}:{process_start_time}"),
        )
    }

    fn is_healthy(&self, state: &crate::harness_daemon::DaemonState) -> bool {
        let process_is_current = state
            .pid
            .is_some_and(|pid| crate::daemon::pid_is_ours(pid, state.process_start_time));
        process_is_current && self.socket_path.exists() && probe_codex_app_server(&self.socket_path)
    }

    fn may_replace(&self) -> bool {
        false
    }

    fn may_refresh_unhealthy(&self) -> bool {
        true
    }

    fn unreadable_state_may_boot(&self) -> bool {
        true
    }

    fn boot(&self) -> Result<crate::harness_daemon::DaemonState, String> {
        if let Ok(state) = self.provider_state() {
            if self.is_healthy(&state) {
                return Ok(state);
            }
        }
        let credential_env = github_credential_env_for_boot();
        if credential_env.is_empty() {
            if let Some(reason) = crate::codex_daemon_login::birth_refusal() {
                return Err(reason);
            }
        }
        // The daemon is a detached service: its startup output must never
        // land on the spawning client's stdout, whose bytes are the reply
        // stream by contract (`.status()` inherits, and an inherited child
        // printed its banner straight into a one-shot spawn's reply). Stderr
        // rides a temp file, not a pipe: a pipe would park the read when the
        // detached daemon inherits the write end, while the file gives the
        // child an independent handle this process only reads after
        // `.status()` returns (the fno daemon boot's stderr log, same shape).
        let boot_stderr = tempfile::NamedTempFile::new()
            .map_err(|error| format!("codex app-server daemon start: {error}"))?;
        let boot_stderr_child = boot_stderr
            .reopen()
            .map_err(|error| format!("codex app-server daemon start: {error}"))?;
        let mut cmd = std::process::Command::new("codex");
        cmd.args(["app-server", "daemon", "start"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::from(boot_stderr_child));
        // The daemon hosts every codex thread, so the launching terminal's
        // Rex markers must not fossil into it (same rule as the supervisor
        // birth, which carries them out through the identity scrub).
        crate::claims::scrub_terminal_host_env(&mut cmd);
        for (key, value) in credential_env {
            cmd.env(key, value);
        }
        let status = cmd
            .status()
            .map_err(|error| format!("codex app-server daemon start: {error}"))?;
        if !status.success() {
            let code = status.code().unwrap_or(1);
            let reason = std::fs::read_to_string(boot_stderr.path())
                .map(|raw| boot_stderr_line(&raw))
                .unwrap_or_default();
            return Err(if reason.is_empty() {
                format!("codex app-server daemon start exited {code}")
            } else {
                format!("codex app-server daemon start exited {code}: {reason}")
            });
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            if let Ok(state) = self.provider_state() {
                if self.is_healthy(&state) {
                    return Ok(state);
                }
            }
            if std::time::Instant::now() >= deadline {
                return Err(format!(
                    "Codex daemon did not pass initialize handshake within 15s ({})",
                    self.socket_path.display()
                ));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// The cap on the stderr line a failed daemon start appends to its error.
const BOOT_STDERR_LINE_CAP: usize = 240;

/// The last non-empty stderr line a failed daemon start wrote, capped: the
/// reason codex printed, without the rest of its log.
fn boot_stderr_line(raw: &str) -> String {
    crate::attention_arm::last_line(raw)
        .chars()
        .take(BOOT_STDERR_LINE_CAP)
        .collect()
}

fn json_u64(value: &serde_json::Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|value| value.parse().ok()))
}

/// Gathers the GitHub credential env a daemon boot carries: this process's
/// env first, then the installed gh's own token under a 5s bound (a wedged
/// gh must not hold the boot).
fn github_credential_env_for_boot() -> Vec<(&'static str, String)> {
    let env_of = |key: &str| std::env::var(key).ok();
    github_credential_env_from(env_of("GH_TOKEN"), env_of("GITHUB_TOKEN"), probe_gh_token)
}

/// One bounded `gh auth token` read. Only called when neither token env var
/// carries a value, so a boot that already has a credential never pays this
/// spawn (and its gh_budget admission).
fn probe_gh_token() -> Option<String> {
    let mut cmd = std::process::Command::new("gh");
    cmd.args(["auth", "token"])
        .stdin(std::process::Stdio::null());
    crate::bounded_cmd::output_with_timeout(cmd, 5)
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).to_string())
}

/// The precedence core, pure so a test can pin it without spawning. The
/// daemon hosts every codex thread and thread env IS daemon env, so the
/// token must ride the boot: a daemon that survived a login loss cannot read
/// the macOS keychain, and every thread it hosts then fails gh and git
/// credentials at once (x509 OSStatus -26276; gh auth token "invalid").
/// An env token passes through under its own name (gh reads GH_TOKEN before
/// GITHUB_TOKEN); the gh CLI's token becomes GH_TOKEN. Visible to same-user
/// processes only, the keychain's own boundary.
fn github_credential_env_from(
    gh_env: Option<String>,
    github_env: Option<String>,
    gh_cli_token: impl FnOnce() -> Option<String>,
) -> Vec<(&'static str, String)> {
    let blank =
        |value: &Option<String>| value.as_deref().is_none_or(|token| token.trim().is_empty());
    if !blank(&gh_env) {
        return vec![("GH_TOKEN", gh_env.expect("non-blank above"))];
    }
    if !blank(&github_env) {
        return vec![("GITHUB_TOKEN", github_env.expect("non-blank above"))];
    }
    match gh_cli_token()
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
    {
        Some(token) => vec![("GH_TOKEN", token)],
        None => Vec::new(),
    }
}

/// Ensure the Codex app-server daemon before a client-side spawn or attach.
///
/// Returns the whole [`crate::harness_daemon::EnsureResult`] rather than the
/// receipt alone because the daemon's PID anchors the thread lane: a codex
/// thread worker's app-server IS this process. The registry row records
/// `pid: None` for a thread worker (one always-alive shared pid on every row
/// broke liveness); ownership is provable from the control socket and
/// `thread/loaded/list`.
pub fn ensure_codex_daemon() -> Result<crate::harness_daemon::EnsureResult, String> {
    crate::harness_daemon::ensure_harness_daemon(&CodexDaemonAdapter::from_environment())
        .map_err(|error| error.to_string())
}

/// Positive Codex app-server health: the control socket must complete the
/// initialize handshake. Socket existence alone is deliberately insufficient.
pub fn probe_codex_app_server(socket_path: &Path) -> bool {
    let socket_path = socket_path.to_path_buf();
    crate::runtime::sync_future::run(async move {
        codex_initialize_handshake_with_timeout(&socket_path, HANDSHAKE_TIMEOUT)
            .await
            .is_ok()
    })
    .unwrap_or(false)
}

async fn codex_initialize_handshake_with_timeout(
    socket_path: &Path,
    timeout: Duration,
) -> Result<(), &'static str> {
    match tokio::time::timeout(timeout, codex_initialize_handshake(socket_path)).await {
        Ok(result) => result,
        Err(_) => Err("timeout"),
    }
}

/// The write half of a connected app-server session.
pub type AppServerSink =
    futures_util::stream::SplitSink<tokio_tungstenite::WebSocketStream<UnixStream>, Message>;
/// The read half of a connected app-server session.
pub type AppServerStream =
    futures_util::stream::SplitStream<tokio_tungstenite::WebSocketStream<UnixStream>>;

/// Connect to the shared app-server control socket and complete the
/// `initialize` / `initialized` handshake, returning the two halves ready for
/// protocol traffic.
///
/// The ONE client for this socket. Both the health probe
/// ([`probe_codex_app_server`]) and the persistent thread driver
/// ([`crate::codex_thread::CodexThread`]) call it, so there is a single place
/// where the transport is decided. That transport is WebSocket, not
/// newline-delimited JSON: a bare NDJSON write to the same socket closes the
/// connection, which is the entire difference between speaking to the shared
/// daemon and speaking to a privately forked child.
///
/// The returned stream is positioned AFTER the initialize response, so the
/// caller's first read is its own first frame.
pub async fn connect_app_server(
    socket_path: &Path,
) -> Result<(AppServerSink, AppServerStream), &'static str> {
    // Bounded HERE, not at each call site. `read_until_id` caps FRAMES, never
    // wall clock, so a daemon that accepts the connection and completes the
    // upgrade but never answers `initialize` parks the caller forever. That
    // is a reachable state: `ensure_codex_daemon`'s probe is a separate,
    // earlier connection, and the daemon can wedge between the two.
    tokio::time::timeout(HANDSHAKE_TIMEOUT, connect_app_server_unbounded(socket_path))
        .await
        .unwrap_or(Err("timeout"))
}

async fn connect_app_server_unbounded(
    socket_path: &Path,
) -> Result<(AppServerSink, AppServerStream), &'static str> {
    let conn = UnixStream::connect(socket_path)
        .await
        .map_err(|error| connect_refused_reason(&error))?;
    let ws = tokio_tungstenite::client_async("ws://localhost/rpc", conn)
        .await
        .map_err(|_| "handshake-failed")?;
    let (mut sink, mut stream) = ws.0.split();
    sink.send(Message::Text(initialize_request_json().into()))
        .await
        .map_err(|_| "io-error")?;
    // The id-matched frame is not automatically a successful handshake. A
    // daemon that refuses `initialize` (protocol or version skew) answers with
    // an `error` on the same id, and treating the id match as success is worse
    // than a bad message: `probe_codex_app_server` runs this same helper, so
    // the refusing daemon would report healthy, never be rebooted, and every
    // later call would fail naming something else.
    let response = read_until_id(&mut stream, &serde_json::json!("init")).await?;
    if serde_json::from_str::<serde_json::Value>(&response)
        .ok()
        .and_then(|frame| frame.get("error").cloned())
        .is_some_and(|error| !error.is_null())
    {
        return Err("initialize-refused");
    }
    sink.send(Message::Text(initialized_notification_json().into()))
        .await
        .map_err(|_| "io-error")?;
    Ok((sink, stream))
}

async fn codex_initialize_handshake(socket_path: &Path) -> Result<(), &'static str> {
    connect_app_server(socket_path).await.map(|_| ())
}

/// Read the initialize response's serverInfo (the server's own name +
/// version user-agent) WITHOUT retaining the connection: a second
/// initialize on the same connection is a protocol error, so this helper
/// owns its whole lifecycle. `None` = the daemon never answered. This is
/// the live-version reader the readiness verdict needs - the handshake
/// used to discard exactly this response.
pub fn initialize_server_info() -> Option<serde_json::Value> {
    initialize_reply()?.pointer("/serverInfo").cloned()
}

/// The version of the shared server, from the user agent in its initialize
/// reply: `<client>/<version> (<system>)`. `None` when no server answers.
pub(crate) fn server_version() -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Server {
        #[serde(rename = "userAgent")]
        agent: String,
    }
    let server: Server = serde_json::from_value(initialize_reply()?).ok()?;
    let (_, version) = server.agent.split_once('/')?;
    version.split_whitespace().next().map(String::from)
}

/// The `result` of one initialize handshake.
fn initialize_reply() -> Option<serde_json::Value> {
    let socket_path = CodexDaemonAdapter::from_environment().control_socket();
    // Same guard as `probe_codex_app_server`: block_on from inside a running
    // runtime panics, and the census reads this from the async daemon loop.
    if tokio::runtime::Handle::try_current().is_ok() {
        return std::thread::spawn(move || {
            initialize_server_info_inner(&socket_path, HANDSHAKE_TIMEOUT)
        })
        .join()
        .ok()
        .flatten();
    }
    initialize_server_info_inner(&socket_path, HANDSHAKE_TIMEOUT)
}

/// The whole handshake under a wall-clock bound: a connect that lands on a
/// listening-but-stalled server parks `read_until_id` forever otherwise, and
/// this reader runs on the readiness path the provider lock protects.
fn initialize_server_info_inner(
    socket_path: &Path,
    timeout: std::time::Duration,
) -> Option<serde_json::Value> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    runtime.block_on(async {
        tokio::time::timeout(timeout, async {
            let conn = UnixStream::connect(&socket_path).await.ok()?;
            let ws = tokio_tungstenite::client_async("ws://localhost/rpc", conn)
                .await
                .ok()?
                .0;
            let (mut sink, mut stream) = ws.split();
            use futures_util::SinkExt;
            sink.send(Message::Text(initialize_request_json().into()))
                .await
                .ok()?;
            let response = read_until_id(&mut stream, &serde_json::json!("init"))
                .await
                .ok()?;
            drop(sink);
            drop(stream);
            let frame: serde_json::Value = serde_json::from_str(&response).ok()?;
            frame.pointer("/result").cloned()
        })
        .await
        .ok()
        .flatten()
    })
}

/// The `initialize` request frame. Local socket needs no auth/pairing — just the
/// handshake. `id` is the string `"init"` (matched on the response). Note the
/// absence of a `"jsonrpc":"2.0"` field: the codex app-server carries bare
/// JSON-RPC text frames.
pub fn initialize_request_json() -> String {
    serde_json::json!({
        "id": "init",
        "method": "initialize",
        "params": {
            "clientInfo": {"name": "fno-mail-inject", "version": "0.1.0"},
            "capabilities": {"experimentalApi": true}
        }
    })
    .to_string()
}

/// The `initialized` notification (no `id`) sent after the initialize response.
pub fn initialized_notification_json() -> String {
    serde_json::json!({"method": "initialized"}).to_string()
}

/// The `turn/start` request injecting `text` into `thread_id` as a text input
/// item, carrying an optional per-turn `sandboxPolicy`. `None` builds the bare
/// frame. `text` is injected verbatim — the `<fno_mail>` envelope is rendered
/// caller-side (Python), so this is a dumb transport, mirroring
/// [`crate::mail_inject`]. The policy, when present, is always the thread's own
/// resolved posture with only the roots widened - never a hand-built object,
/// which would replace every sibling field with the server's defaults.
pub fn turn_start_request_json_with_policy(
    id: u64,
    thread_id: &str,
    text: &str,
    sandbox_policy: Option<&serde_json::Value>,
) -> String {
    let mut params = serde_json::json!({
        "threadId": thread_id,
        "input": [{"type": "text", "text": text}],
    });
    if let Some(policy) = sandbox_policy {
        params["sandboxPolicy"] = policy.clone();
    }
    serde_json::json!({"id": id, "method": "turn/start", "params": params}).to_string()
}

/// The minimal `thread/resume` probe: reads the posture the server resolved
/// for a LOADED thread (`result.sandbox`) without spawning anything. Measured
/// 2026-09-14 on codex 0.154.0: the reply carries `sandbox` and the thread's
/// rollout does not grow.
///
/// `config` is the load's own config: a worker thread's worker config, or the
/// saved profile a fenced thread loads under. `None` keeps the frame without
/// a `config` key, as today for the user's own thread.
pub fn thread_resume_probe_json(
    id: u64,
    thread_id: &str,
    config: Option<&serde_json::Map<String, serde_json::Value>>,
) -> String {
    let params = match config {
        Some(config) => json!({"threadId": thread_id, "excludeTurns": true, "config": config}),
        None => json!({"threadId": thread_id, "excludeTurns": true}),
    };
    json!({"id": id, "method": "thread/resume", "params": params}).to_string()
}

/// `review/start` target: what the codex reviewer diffs against. Mirrors the
/// app-server protocol's `ReviewTarget` enum (verified live against the daemon,
/// node): a structured target beats a typed `/review <prose>`, which only
/// yields `{type:custom, instructions}` with no computed merge base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewTarget {
    UncommittedChanges,
    BaseBranch { branch: String },
    Commit { sha: String, title: Option<String> },
    Custom { instructions: String },
}

impl ReviewTarget {
    fn to_json(&self) -> serde_json::Value {
        match self {
            ReviewTarget::UncommittedChanges => json!({"type": "uncommittedChanges"}),
            ReviewTarget::BaseBranch { branch } => json!({"type": "baseBranch", "branch": branch}),
            ReviewTarget::Commit { sha, title } => {
                let mut o = json!({"type": "commit", "sha": sha});
                if let Some(t) = title {
                    o["title"] = json!(t);
                }
                o
            }
            ReviewTarget::Custom { instructions } => {
                json!({"type": "custom", "instructions": instructions})
            }
        }
    }
}

/// `review/start` delivery: `inline` runs the review on the worker's own thread
/// (its current cwd), `detached` forks a new thread that inherits the session's
/// ORIGINAL cwd - the cwd trap (node). Default inline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewDelivery {
    Inline,
    Detached,
}

impl ReviewDelivery {
    fn to_json(self) -> &'static str {
        match self {
            ReviewDelivery::Inline => "inline",
            ReviewDelivery::Detached => "detached",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewStartError {
    Reason(&'static str),
    Server(String),
}

impl std::fmt::Display for ReviewStartError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Reason(reason) => formatter.write_str(reason),
            Self::Server(message) => write!(formatter, "server-error: {message}"),
        }
    }
}

impl std::error::Error for ReviewStartError {}

impl From<&'static str> for ReviewStartError {
    fn from(reason: &'static str) -> Self {
        Self::Reason(reason)
    }
}

/// The `review/start` request. `id` is `1` (matched on the response). The
/// response is an OUTCOME receipt (a `Turn` with a status plus a
/// `reviewThreadId` to read findings from), strictly better than the inject
/// path's transport boolean.
pub fn review_start_request_json(
    thread_id: &str,
    target: &ReviewTarget,
    delivery: ReviewDelivery,
) -> String {
    review_start_request_json_with_id(1, thread_id, target, delivery)
}

/// Same request with a caller-chosen id: the thread actor matches responses
/// per request id and must not collide with the id-1 handshake exchanges.
pub fn review_start_request_json_with_id(
    id: u64,
    thread_id: &str,
    target: &ReviewTarget,
    delivery: ReviewDelivery,
) -> String {
    json!({
        "id": id,
        "method": "review/start",
        "params": {
            "threadId": thread_id,
            "target": target.to_json(),
            "delivery": delivery.to_json()
        }
    })
    .to_string()
}

/// Parse a `review/start` response into the outcome receipt.
/// `.result.turn.id` + `.result.reviewThreadId` is accepted. Protocol reason
/// tokens and server-provided messages remain separate error variants.
pub fn parse_review_start_response(raw: &str) -> Result<(String, String), ReviewStartError> {
    let v: serde_json::Value =
        serde_json::from_str(raw).map_err(|_| ReviewStartError::Reason("invalid-response"))?;
    if let Some(result) = v.get("result") {
        let turn_id = result
            .get("turn")
            .and_then(|t| t.get("id"))
            .and_then(|id| id.as_str())
            .unwrap_or("");
        let review_thread = result
            .get("reviewThreadId")
            .and_then(|id| id.as_str())
            .unwrap_or("");
        if !turn_id.is_empty() && !review_thread.is_empty() {
            return Ok((turn_id.to_string(), review_thread.to_string()));
        }
        if !turn_id.is_empty() || !review_thread.is_empty() {
            return Err(ReviewStartError::Reason("not-confirmed"));
        }
    }
    if let Some(error) = v.get("error") {
        let message = error
            .get("message")
            .and_then(|message| message.as_str())
            .filter(|message| !message.is_empty())
            .map(str::to_string)
            .ok_or(ReviewStartError::Reason("unexpected-response"))?;
        return Err(ReviewStartError::Server(message));
    }
    Err(ReviewStartError::Reason("unexpected-response"))
}

/// A unix connect refusal is the dead-daemon marker: the socket file survives
/// the process that created it, so a missing file and a refused connect both
/// mean no daemon is listening. Permission denial is distinct; other failures stay
/// an `io-error`.
fn connect_refused_reason(error: &std::io::Error) -> &'static str {
    match error.kind() {
        std::io::ErrorKind::PermissionDenied => "permission-denied",
        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => "no-daemon",
        _ => "io-error",
    }
}

/// Drive a `review/start` over the app-server daemon socket. `Ok((turn_id,
/// review_thread_id))` on accept; every `Err(reason)` is a clean not-delivered
/// signal. No daemon listening on the socket (the connect refuses or the file
/// is gone) -> `"no-daemon"`; a pre-send wedge -> `"io-error"`; a lost response
/// after the request was sent -> `"not-confirmed"`.
pub async fn deliver_via_codex_review_start(
    thread_id: &str,
    target: &ReviewTarget,
    delivery: ReviewDelivery,
) -> Result<(String, String), ReviewStartError> {
    let sock = codex_app_server_socket_path();
    let mut request_in_flight = false;
    match tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        review_start_round_trip(&sock, thread_id, target, delivery, &mut request_in_flight),
    )
    .await
    {
        Ok(r) => r,
        Err(_) if request_in_flight => Err(ReviewStartError::Reason("not-confirmed")),
        Err(_) => Err(ReviewStartError::Reason("io-error")),
    }
}

/// Connect + initialize handshake + `review/start` round-trip. Split out so the
/// timeout wrapper in [`deliver_via_codex_review_start`] bounds a wedged socket.
async fn review_start_round_trip(
    sock: &Path,
    thread_id: &str,
    target: &ReviewTarget,
    delivery: ReviewDelivery,
    request_in_flight: &mut bool,
) -> Result<(String, String), ReviewStartError> {
    let (mut sink, mut stream) = connect_app_server(sock)
        .await
        .map_err(ReviewStartError::Reason)?;
    *request_in_flight = true;
    sink.send(Message::Text(
        review_start_request_json(thread_id, target, delivery).into(),
    ))
    .await
    // A failed SEND is a pre-send wedge (nothing delivered), not a lost
    // response; only the timeout layer's request_in_flight remap and the read
    // below may claim "not-confirmed".
    .map_err(|_| ReviewStartError::Reason("io-error"))?;
    let resp = read_until_id(&mut stream, &serde_json::json!(1))
        .await
        .map_err(|_| ReviewStartError::Reason("not-confirmed"))?;
    parse_review_start_response(&resp)
}

fn emit_review_invocation_fields(
    emitter: &crate::events::EventEmitter,
    fields: serde_json::Map<String, serde_json::Value>,
) {
    let _ = emitter.emit_fields("review_invocation", fields);
}

fn review_start_audit_fields_with_origin_and_self(
    thread_id: &str,
    target_raw: &str,
    delivery: ReviewDelivery,
    audit_payload: Option<&str>,
    audit_sender: Option<&str>,
    audit_target_cwd: Option<&str>,
    failure_reason: Option<&str>,
    audit_origin: Option<&str>,
    self_send: bool,
) -> serde_json::Map<String, serde_json::Value> {
    let mut fields = serde_json::Map::new();
    fields.insert("target_session".into(), thread_id.into());
    fields.insert(
        "payload".into(),
        audit_payload
            .map(str::to_string)
            .unwrap_or_else(|| {
                format!(
                    "review/start {} delivery={}",
                    target_raw,
                    delivery.to_json()
                )
            })
            .into(),
    );
    fields.insert("harness".into(), "codex".into());
    fields.insert("lane".into(), "codex-review-start".into());
    fields.insert("confirmed".into(), failure_reason.is_none().into());
    let payload = fields
        .get("payload")
        .and_then(|value| value.as_str())
        .unwrap_or_default();
    let command = crate::mail_inject::raw_inject_command(payload);
    fields.insert("verb".into(), command.map(str::to_string).into());
    fields.insert("self_send".into(), self_send.into());
    if let Some(sender) = audit_sender {
        fields.insert("sender".into(), sender.into());
    }
    if let Some(cwd) = audit_target_cwd {
        fields.insert("target_cwd".into(), cwd.into());
    }
    if let Some(origin) = audit_origin {
        fields.insert("origin".into(), origin.into());
    }
    if let Some(reason) = failure_reason {
        fields.insert("reason".into(), reason.into());
    }
    fit_review_start_audit_fields(&mut fields);
    fields
}

fn fit_review_start_audit_fields(fields: &mut serde_json::Map<String, serde_json::Value>) {
    if review_start_audit_payload_len(fields) <= crate::events_limits::max_data_bytes() {
        return;
    }
    for key in [
        "reason",
        "target_cwd",
        "sender",
        "origin",
        "payload",
        "target_session",
    ] {
        shrink_review_start_audit_field(fields, key);
        if review_start_audit_payload_len(fields) <= crate::events_limits::max_data_bytes() {
            return;
        }
    }
}

fn shrink_review_start_audit_field(
    fields: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
) {
    let Some(value) = fields
        .get(key)
        .and_then(|value| value.as_str())
        .map(str::to_string)
    else {
        return;
    };
    fields.insert(format!("{key}_truncated"), true.into());
    let boundaries: Vec<usize> = value
        .char_indices()
        .map(|(index, _)| index)
        .chain(std::iter::once(value.len()))
        .collect();
    let mut low = 0;
    let mut high = boundaries.len() - 1;
    while low < high {
        let middle = (low + high + 1) / 2;
        fields.insert(key.to_string(), value[..boundaries[middle]].into());
        if review_start_audit_payload_len(fields) <= crate::events_limits::max_data_bytes() {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    fields.insert(key.to_string(), value[..boundaries[low]].into());
}

fn review_start_audit_payload_len(fields: &serde_json::Map<String, serde_json::Value>) -> usize {
    serde_json::to_string(fields)
        .map(|payload| payload.len())
        .unwrap_or(usize::MAX)
}

fn review_invocation_event_fields(
    invocation_id: &str,
    thread_id: &str,
    audit_payload: Option<&str>,
    audit_sender: Option<&str>,
    audit_origin: Option<&str>,
    confirmed: bool,
    receipt: &str,
) -> serde_json::Map<String, serde_json::Value> {
    // The one parser answers here too: level, flags and args_raw come from
    // crate::review_invocation::owner::parse_review_invocation, so the codex leg
    // records the same table as the mail and hook legs. Recorded behavior
    // change: a bare `fix` (or `fix` led by one U+2014 character) now reads
    // as --fix on codex, and an unknown -- token is recorded verbatim
    // instead of matched loosely.
    let command = audit_payload.unwrap_or("/review");
    let parsed = crate::review_invocation::owner::parse_review_invocation(command);
    let command_name = parsed
        .as_ref()
        .map(|p| p.command.clone())
        .unwrap_or_else(|| "/review".to_string());
    let args_raw = parsed
        .as_ref()
        .map(|p| p.args_raw.clone())
        .unwrap_or_else(|| command.trim().to_string());
    let level = parsed
        .as_ref()
        .map(|p| p.level.clone())
        .unwrap_or_else(|| "unset".to_string());
    let level_source = parsed
        .as_ref()
        .map(|p| p.level_source.clone())
        .unwrap_or_else(|| "fallback".to_string());
    let flags = parsed.map(|p| p.flags).unwrap_or_default();
    let initiator = match audit_origin {
        Some("operator") => "operator",
        Some("peer") => "lead",
        Some("scheduler" | "recovery") => "daemon",
        _ => "unknown",
    };
    let mut fields = serde_json::Map::new();
    fields.insert("invocation_id".into(), invocation_id.into());
    fields.insert("stage".into(), "sent".into());
    fields.insert("verb".into(), command_name.into());
    fields.insert("args_raw".into(), args_raw.into());
    fields.insert("level".into(), level.into());
    fields.insert("level_source".into(), level_source.into());
    fields.insert("flags".into(), json!(flags));
    fields.insert("transport".into(), "codex_rpc".into());
    fields.insert("initiator".into(), initiator.into());
    fields.insert("target_session_id".into(), thread_id.into());
    fields.insert("submit_required".into(), false.into());
    fields.insert("submit_key".into(), "none".into());
    fields.insert("submit_confirmed".into(), confirmed.into());
    fields.insert(
        "receipt".into(),
        receipt.chars().take(240).collect::<String>().into(),
    );
    if let Some(sender) = audit_sender.filter(|sender| !sender.is_empty()) {
        fields.insert("initiator_session_id".into(), sender.into());
    }
    fields
}

fn emit_review_invocation_event(
    thread_id: &str,
    audit_payload: Option<&str>,
    audit_sender: Option<&str>,
    audit_target_cwd: Option<&str>,
    audit_origin: Option<&str>,
    invocation_id: &str,
    confirmed: bool,
    receipt: &str,
) {
    let cwd = audit_target_cwd
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| ".".into()));
    let events_path = std::env::var("FNO_EVENTS_PATH")
        .ok()
        .filter(|path| !path.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| crate::paths::events_path(&cwd));
    let fields = review_invocation_event_fields(
        invocation_id,
        thread_id,
        audit_payload,
        audit_sender,
        audit_origin,
        confirmed,
        receipt,
    );
    emit_review_invocation_fields(
        &crate::events::EventEmitter::new(events_path, "daemon"),
        fields,
    );
}

/// The `fno-agent review-start` command entry: parse CLI, drive the round-trip,
/// print the outcome receipt (or a clean not-delivered reason). The socket
/// round-trip needs the user's daemon and stays a manual verification, as
/// `turn/start` already documents for its own path; the pure builders above are
/// the correct-by-construction unit-tested core.
async fn deliver_via_hosted_codex_thread(
    thread_id: &str,
    target_raw: &str,
    delivery: ReviewDelivery,
) -> Option<Result<(String, String), ReviewStartError>> {
    let home = crate::paths::AgentsHome::from_env();
    let daemon_lane = match crate::client::daemon_lane() {
        Some(lane) => lane,
        None => return None,
    };
    let registry = match crate::state::load_registry(&home.registry_json()) {
        Ok(registry) => registry,
        Err(_) => return None,
    };
    let row = registry.find_name_or_full_session_id(thread_id)?;
    if row.harness_kind() != Harness::Codex
        || row.host_mode_or_default() != crate::state::HOST_MODE_INTERACTIVE
    {
        return None;
    }
    let request = Request::new(
        1,
        "agent.review-start",
        json!({
            "thread_id": thread_id,
            "target": target_raw,
            "delivery": match delivery {
                ReviewDelivery::Inline => "inline",
                ReviewDelivery::Detached => "detached",
            },
        }),
    );
    let response = crate::client::call(&home, &daemon_lane, &request).await;
    Some(match response {
        Ok(response) => match response.payload {
            ResponsePayload::Ok(result) => {
                let turn_id = result
                    .get("turn_id")
                    .and_then(|value| value.as_str())
                    .filter(|value| !value.is_empty());
                let review_thread_id = result
                    .get("review_thread_id")
                    .and_then(|value| value.as_str())
                    .filter(|value| !value.is_empty());
                match (turn_id, review_thread_id) {
                    (Some(turn_id), Some(review_thread_id)) => {
                        Ok((turn_id.to_string(), review_thread_id.to_string()))
                    }
                    _ => Err(ReviewStartError::Reason("not-confirmed")),
                }
            }
            ResponsePayload::Err(error) => Err(ReviewStartError::Server(error.message)),
        },
        Err(error) => Err(ReviewStartError::Server(error.to_string())),
    })
}

pub async fn run_review_start(rest: &[String]) -> i32 {
    let mut thread_id: Option<String> = None;
    let mut target_raw: Option<String> = None;
    let mut delivery = ReviewDelivery::Inline;
    let mut audit_payload: Option<String> = None;
    let mut audit_sender: Option<String> = None;
    let mut audit_target_cwd: Option<String> = None;
    let mut audit_origin: Option<String> = None;
    let mut audit_self_send = false;
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--session" => {
                thread_id = it.next().map(String::clone).or_else(|| {
                    eprintln!("review-start: --session needs a value");
                    None
                });
            }
            "--target" => {
                target_raw = it.next().cloned();
            }
            "--delivery" => {
                delivery = match it.next().map(String::as_str) {
                    Some("inline") => ReviewDelivery::Inline,
                    Some("detached") => ReviewDelivery::Detached,
                    _ => {
                        eprintln!("review-start: --delivery must be inline or detached (detached forks a thread that inherits the session's ORIGINAL cwd, not the current one - verify the review thread's cwd before trusting its findings)");
                        return 2;
                    }
                };
            }
            // These values enrich the append-only event after delivery. They
            // are never parsed as a ReviewTarget; the routing door stays
            // limited to the structured --target grammar.
            "--audit-payload" => {
                audit_payload = it.next().cloned();
            }
            "--audit-sender" => {
                audit_sender = it.next().cloned();
            }
            "--audit-target-cwd" => {
                audit_target_cwd = it.next().cloned();
            }
            "--audit-origin" => {
                audit_origin = it.next().cloned();
            }
            "--audit-self-send" => audit_self_send = true,
            // stdout is only the delivery JSON; the flag is accepted for parity.
            "--json" | "-J" => {}
            other => {
                eprintln!("review-start: unknown flag: {other}");
                return 2;
            }
        }
    }
    let thread_id = match thread_id {
        Some(t) => t,
        None => {
            eprintln!("review-start: --session is required (the codex threadId)");
            return 2;
        }
    };
    let target_raw = match target_raw {
        Some(t) => t,
        None => {
            eprintln!(
                "review-start: --target is required, one of: \
                 uncommittedChanges | baseBranch:<branch> | commit:<sha> | custom:<instructions>"
            );
            return 2;
        }
    };
    let target = match parse_review_target(&target_raw) {
        Some(t) => t,
        None => {
            eprintln!(
                "review-start: could not parse --target {target_raw:?} \
                 (expected uncommittedChanges | baseBranch:<branch> | commit:<sha> | custom:<text>)"
            );
            return 2;
        }
    };
    let invocation_id = crate::review_invocation::owner::adopt_pending_invocation(&thread_id, None)
        .unwrap_or_else(crate::review_invocation::owner::mint_invocation_id);
    crate::review_invocation::owner::write_pending_invocation(&thread_id, &invocation_id, None);
    let outcome = match deliver_via_hosted_codex_thread(&thread_id, &target_raw, delivery).await {
        Some(outcome) => outcome,
        None => deliver_via_codex_review_start(&thread_id, &target, delivery).await,
    };
    let failure_reason = outcome.as_ref().err().map(ToString::to_string);
    let receipt = match failure_reason.as_deref() {
        Some(reason) => format!("codex review/start failed: {reason}"),
        None => "review/start delivered".to_string(),
    };
    emit_review_invocation_event(
        &thread_id,
        audit_payload.as_deref(),
        audit_sender.as_deref(),
        audit_target_cwd.as_deref(),
        audit_origin.as_deref(),
        &invocation_id,
        outcome.is_ok(),
        &receipt,
    );

    // Audit floor: `review/start` is the second unwrapped-fire path this crate
    // ships. It carries no `<fno_mail>` envelope and leaves no agent-authored
    // marker in the recipient thread, so it needs the same ledger record the
    // mail-inject lane writes -- a guard on one of two reachable paths is
    // decorative. Best-effort; a write failure never changes the exit code.
    let fields = review_start_audit_fields_with_origin_and_self(
        &thread_id,
        &target_raw,
        delivery,
        audit_payload.as_deref(),
        audit_sender.as_deref(),
        audit_target_cwd.as_deref(),
        failure_reason.as_deref(),
        audit_origin.as_deref(),
        audit_self_send,
    );
    let _ = crate::events::EventEmitter::new(
        crate::paths::AgentsHome::from_env().events_jsonl(),
        "daemon",
    )
    .emit_fields("agent_raw_inject", fields);

    match outcome {
        Ok((turn_id, review_thread)) => {
            println!(
                "{}",
                json!({"delivered": true, "turn_id": turn_id, "review_thread_id": review_thread})
            );
            0
        }
        Err(reason) => {
            println!(
                "{}",
                json!({"delivered": false, "reason": reason.to_string()})
            );
            1
        }
    }
}

/// Parse a `--target` shorthand into a [`ReviewTarget`]. `baseBranch:main`,
/// `commit:abc123`, `custom:focus on concurrency`, or the bare
/// `uncommittedChanges`.
pub fn parse_review_target(raw: &str) -> Option<ReviewTarget> {
    if raw == "uncommittedChanges" {
        return Some(ReviewTarget::UncommittedChanges);
    }
    if let Some(rest) = raw.strip_prefix("baseBranch:") {
        return Some(ReviewTarget::BaseBranch {
            branch: rest.to_string(),
        });
    }
    if let Some(rest) = raw.strip_prefix("commit:") {
        let (sha, title) = match rest.split_once('|') {
            Some((sha, title)) => (sha.to_string(), Some(title.to_string())),
            None => (rest.to_string(), None),
        };
        return Some(ReviewTarget::Commit { sha, title });
    }
    if let Some(rest) = raw.strip_prefix("custom:") {
        return Some(ReviewTarget::Custom {
            instructions: rest.to_string(),
        });
    }
    None
}

pub fn loaded_list_request_json(id: u64, cursor: Option<&str>) -> String {
    serde_json::json!({
        "id": id,
        "method": "thread/loaded/list",
        "params": {
            "cursor": cursor,
            "limit": LOADED_PAGE_SIZE,
        }
    })
    .to_string()
}

pub fn thread_read_request_json(id: u64, thread_id: &str) -> String {
    serde_json::json!({
        "id": id,
        "method": "thread/read",
        "params": {
            "threadId": thread_id,
            "includeTurns": false,
        }
    })
    .to_string()
}

pub fn parse_loaded_list_response(
    raw: &str,
) -> Result<(Vec<String>, Option<String>), &'static str> {
    let v: serde_json::Value = serde_json::from_str(raw).map_err(|_| "rpc-error")?;
    if v.get("error").is_some() {
        return Err("rpc-error");
    }
    let result = v
        .get("result")
        .and_then(|r| r.as_object())
        .ok_or("rpc-error")?;
    let data = result
        .get("data")
        .and_then(|d| d.as_array())
        .ok_or("rpc-error")?;
    let mut ids = Vec::with_capacity(data.len());
    for item in data {
        let id = item.as_str().filter(|s| !s.is_empty()).ok_or("rpc-error")?;
        ids.push(id.to_string());
    }
    let next_cursor = match result.get("nextCursor") {
        None | Some(serde_json::Value::Null) => None,
        Some(value) => Some(value.as_str().ok_or("rpc-error")?.to_string()),
    };
    let next_cursor = next_cursor.filter(|cursor| !cursor.is_empty());
    Ok((ids, next_cursor))
}

/// The runtime `status.type` a `thread/read` answer carries: `notLoaded`,
/// `idle`, `systemError`, or `active`. `None` = the answer named no status,
/// which the upgrade transaction treats as unreadable.
pub fn parse_thread_read_status(raw: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()?
        .pointer("/result/thread/status/type")
        .and_then(|status| status.as_str())
        .map(str::to_string)
}

pub fn parse_thread_read_cwd(raw: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(raw).ok()?;
    v.pointer("/result/thread/cwd")
        .and_then(|cwd| cwd.as_str())
        .map(str::to_string)
}

/// Whether a `thread/read` answer says that the server holds the thread.
/// `None` when the answer does not say it.
fn thread_status_held(raw: &str) -> Option<bool> {
    let read: serde_json::Value = serde_json::from_str(raw).ok()?;
    let status = read.pointer("/result/thread/status/type")?;
    Some(status != "notLoaded")
}

/// Classify a `turn/start` response frame into delivered / not-delivered.
///
/// - `.result.turn.id` is a string -> `Ok(())` (turn accepted; DELIVERED).
/// - `.error` whose message says "not found" -> `Reason("thread-not-loaded")`
///   (the session is embedded / not attached to the daemon -> durable fallback).
/// - any other `.error` -> `Server(message)`: the daemon said WHY, and the
///   reason must survive to the receipt. A bare "thread" substring is NOT the
///   not-loaded marker: an unrelated error mentioning threads takes this path.
/// - an error object with no message, or a result frame with no turn id ->
///   `Reason("unexpected-response")`; unparseable frames -> `Reason("invalid-response")`.
///
/// The `Reason` value IS the `mail-inject` JSON `reason` token.
pub fn classify_turn_start_response(raw: &str) -> Result<(), ReviewStartError> {
    let v: serde_json::Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(_) => return Err(ReviewStartError::Reason("invalid-response")),
    };
    if v.get("result")
        .and_then(|r| r.get("turn"))
        .and_then(|t| t.get("id"))
        .and_then(|id| id.as_str())
        .is_some()
    {
        return Ok(());
    }
    if let Some(err) = v.get("error") {
        let msg = err
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("")
            .to_lowercase();
        if msg.contains("not found") {
            return Err(ReviewStartError::Reason("thread-not-loaded"));
        }
        return match err
            .get("message")
            .and_then(|m| m.as_str())
            .filter(|m| !m.is_empty())
        {
            Some(m) => Err(ReviewStartError::Server(m.to_string())),
            None => Err(ReviewStartError::Reason("unexpected-response")),
        };
    }
    Err(ReviewStartError::Reason("unexpected-response"))
}

/// Deliver `text` into codex `thread_id` over the app-server daemon socket.
/// `Ok(())` == turn accepted (delivered); every `Err` is a clean not-delivered
/// signal whose `Reason` value is the `mail-inject` JSON `reason` token. No
/// daemon listening -> `Err("no-daemon")`; a wedged socket -> `Err("io-error")`
/// after [`HANDSHAKE_TIMEOUT`].
const CODEX_NATIVE_COMMAND_REFUSAL: &str =
    "native-command: use fno mux command <selector> --text <command> --proof <compact|goal-active|screen>";

fn codex_native_command_refusal(text: &str) -> Result<Option<&'static str>, String> {
    let Some(command) = text.trim().split_whitespace().next() else {
        return Ok(None);
    };
    if !command.starts_with('/') && !command.starts_with('$') {
        return Ok(None);
    }
    let contract = crate::harness_capabilities::HarnessContract::packaged()
        .map_err(|error| format!("capability contract unreadable: {error}"))?;
    let capabilities = contract
        .capabilities("codex")
        .map_err(|error| format!("Codex capability row unreadable: {error}"))?;
    let native = capabilities
        .native_verbs
        .iter()
        .any(|candidate| candidate == command);
    let review = capabilities
        .review_verbs
        .iter()
        .any(|candidate| candidate == command);
    Ok((native && !review).then_some(CODEX_NATIVE_COMMAND_REFUSAL))
}

pub async fn deliver_via_codex_daemon(thread_id: &str, text: &str) -> Result<(), ReviewStartError> {
    deliver(thread_id, text, None).await
}

/// How long the mail lane reads the rollout for the envelope after
/// `turn/start` answers. Measured on codex 0.164.0: the user message lands
/// in the rollout within a second, busy or idle.
const ROLLOUT_CONFIRM_BUDGET: Duration = Duration::from_secs(10);

/// The mail lane: `turn/start`, then the rollout read that turns the turn
/// id into a state. A turn id alone is `parked` (the harness may hold it
/// behind the running turn); the rollout's user message carrying the
/// envelope is the acceptance. On a busy thread `turn/start` folds the
/// message into the running turn, so the item's turn id equal to the turn
/// running at inject reads `accepted-steer`.
pub async fn deliver_state_via_codex_daemon(
    thread_id: &str,
    text: &str,
) -> fno_mail::state::DeliveryState {
    use fno_mail::state::{DeliveryState, Parked};
    if let Ok(Some(ThreadRecord { stopped: true, .. })) = recorded_thread(thread_id).await {
        return DeliveryState::failed(STOPPED);
    }
    let rollout = crate::codex_store::codex_rollout_path(None, thread_id);
    let baseline = rollout
        .as_ref()
        .and_then(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .unwrap_or(0);
    let running = rollout
        .as_deref()
        .and_then(crate::mail_inject::codex_running_turn);
    if let Err(e) = deliver(thread_id, text, None).await {
        return DeliveryState::failed(e.to_string());
    }
    let marker = crate::mail_inject::typed_marker(text);
    let deadline = tokio::time::Instant::now() + ROLLOUT_CONFIRM_BUDGET;
    loop {
        // A thread with no rollout at inject writes its first one now.
        let (path, since) = match &rollout {
            Some(p) => (Some(p.clone()), baseline),
            None => (crate::codex_store::codex_rollout_path(None, thread_id), 0),
        };
        if let Some(path) = path {
            if let Ok(Some(state)) =
                crate::mail_inject::landing_after(&path, &marker, since, running.as_deref())
            {
                if state.is_accepted() {
                    return state;
                }
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return DeliveryState::Parked {
                where_: Parked::HarnessQueue,
            };
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Sync form of [`deliver_via_codex_daemon`] for the daemon's blocking arms
/// (the codex-watch waker). The text lands under `sender`'s mail header; only
/// a raw command goes bare. All of its callers are automatic, so nothing goes to
/// a worker that someone stopped or that a loops pause holds.
pub fn deliver_via_codex_daemon_sync(
    thread_id: &str,
    sender: &str,
    text: &str,
) -> Result<(), ReviewStartError> {
    if let Some(home) = crate::paths::AgentsHome::from_env_opt() {
        let registry = crate::state::load_registry(&home.registry_json()).ok();
        let row = registry
            .as_ref()
            .and_then(|registry| registry.find_name_or_full_session_id(thread_id));
        if row.is_some_and(|row| row.is_stopped_on_purpose()) {
            return Err(ReviewStartError::Reason(STOPPED));
        }
        if crate::resume_gate::pause_holds_thread(&home, thread_id, row) {
            return Err(ReviewStartError::Reason(crate::mail_receipt::LOOPS_PAUSED));
        }
    }
    if fno_mail::turn::RawCommand::parse(text).is_ok() {
        return deliver_text_sync(thread_id, text);
    }
    let headed = crate::burn_watch::HeadedTurn::new(thread_id, sender, text)
        .map_err(|why| ReviewStartError::Server(why.to_string()))?;
    let sent = deliver_text_sync(thread_id, headed.text());
    if matches!(
        sent,
        Ok(()) | Err(ReviewStartError::Reason("turn-start-unacked"))
    ) {
        headed.landed();
    }
    sent
}

/// Same try-current guard as [`thread_loaded`].
fn deliver_text_sync(thread_id: &str, text: &str) -> Result<(), ReviewStartError> {
    if tokio::runtime::Handle::try_current().is_ok() {
        let (id, body) = (thread_id.to_string(), text.to_string());
        return std::thread::spawn(move || deliver_sync_inner(&id, &body))
            .join()
            .unwrap_or_else(|_| Err(ReviewStartError::Reason("io-error")));
    }
    deliver_sync_inner(thread_id, text)
}

fn deliver_sync_inner(thread_id: &str, text: &str) -> Result<(), ReviewStartError> {
    match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime.block_on(deliver_via_codex_daemon(thread_id, text)),
        Err(_) => Err(ReviewStartError::Reason("io-error")),
    }
}

/// A bounded pane's seed turn: the spawner holds the cwd the TUI launched
/// with, so the widening runs without a `thread/read` round trip and lands on
/// the TUI's first turn, which no fno turn/start would otherwise reach.
pub async fn deliver_seed_via_codex_daemon(
    thread_id: &str,
    text: &str,
    cwd: &Path,
) -> Result<(), ReviewStartError> {
    deliver(thread_id, text, Some(cwd)).await
}

async fn deliver(
    thread_id: &str,
    text: &str,
    cwd_hint: Option<&Path>,
) -> Result<(), ReviewStartError> {
    // The question to codex for an unloaded thread must not use up the time of
    // the turn that follows it.
    let limit = HANDSHAKE_TIMEOUT + 2 * crate::codex_profile::ASK_LIMIT;
    deliver_within(limit, thread_id, text, cwd_hint).await
}

async fn deliver_within(
    limit: Duration,
    thread_id: &str,
    text: &str,
    cwd_hint: Option<&Path>,
) -> Result<(), ReviewStartError> {
    match codex_native_command_refusal(text).map_err(|error| {
        ReviewStartError::Server(format!("native-command policy unreadable: {error}"))
    })? {
        Some(reason) => return Err(ReviewStartError::Reason(reason)),
        None => {}
    }
    let sock = codex_app_server_socket_path();
    let unanswered = AtomicBool::new(false);
    let sent = inject(&sock, thread_id, text, cwd_hint, &unanswered);
    match tokio::time::timeout(limit, sent).await {
        Ok(r) => r,
        // codex can answer a turn late, so that turn is possibly running.
        Err(_) if unanswered.load(Ordering::Relaxed) => Err(ReviewStartError::Reason(TURN_UNACKED)),
        Err(_) => Err(ReviewStartError::Reason("io-error")),
    }
}

pub async fn discover_loaded_threads() -> Result<Vec<LoadedThread>, &'static str> {
    let sock = codex_app_server_socket_path();
    match tokio::time::timeout(HANDSHAKE_TIMEOUT, discover(&sock)).await {
        Ok(result) => result,
        Err(_) => Err("io-error"),
    }
}

/// The inject-routability predicate (the mail live-inject adoption check):
/// `thread_id` loads on the app-server this environment names. `Ok(false)` is
/// a DEFINITIVE answer from an up daemon (unload the watch); every `Err` is
/// "the daemon could not answer", never a verdict. Sync wrapper so the
/// loop-check stop path and the daemon's blocking arms can call it; a caller
/// already inside a tokio runtime gets a helper thread, mirroring
/// [`initialize_server_info`]'s block_on guard.
pub fn thread_loaded(thread_id: &str) -> Result<bool, &'static str> {
    if tokio::runtime::Handle::try_current().is_ok() {
        let id = thread_id.to_string();
        return std::thread::spawn(move || thread_loaded_inner(&id))
            .join()
            .map_err(|_| "io-error")?;
    }
    thread_loaded_inner(thread_id)
}

fn thread_loaded_inner(thread_id: &str) -> Result<bool, &'static str> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "io-error")?;
    runtime.block_on(async {
        discover_loaded_threads()
            .await
            .map(|threads| threads.iter().any(|t| t.session_id == thread_id))
    })
}

/// The time all the reads of one stop share.
pub const THREAD_READ_LIMIT: Duration = HANDSHAKE_TIMEOUT;

/// What the server says about the turn of one thread.
#[derive(Debug, PartialEq, Eq)]
pub enum ThreadTurn {
    /// No turn runs.
    Quiet,
    /// A turn runs. `None`: the server names no turn in progress.
    Running(Option<String>),
}

#[derive(serde::Deserialize)]
struct TurnsPage {
    result: TurnsData,
}

#[derive(serde::Deserialize)]
struct TurnsData {
    data: Vec<ListedTurn>,
}

#[derive(serde::Deserialize)]
struct ListedTurn {
    id: String,
    status: String,
}

/// Read the thread's status and, when a turn can run, the id of that turn.
/// The read takes its time out of `budget`. `Err("no-daemon")` is a missing or
/// refused socket. Every other `Err` is a server that did not answer in time,
/// or a status word this build does not know.
pub async fn thread_turn(
    thread_id: &str,
    budget: &mut Duration,
) -> Result<ThreadTurn, &'static str> {
    let asked = std::time::Instant::now();
    let read = tokio::time::timeout(*budget, read_thread_turn(thread_id))
        .await
        .unwrap_or(Err("io-error"));
    *budget = budget.saturating_sub(asked.elapsed());
    read
}

async fn read_thread_turn(thread_id: &str) -> Result<ThreadTurn, &'static str> {
    let sock = codex_app_server_socket_path();
    let (mut sink, mut stream) = connect_app_server(&sock).await?;
    let frame = thread_read_request_json(THREAD_READ_ID, thread_id);
    let raw = round_trip(&mut sink, &mut stream, THREAD_READ_ID, frame).await?;
    let active = match parse_thread_read_status(&raw).as_deref() {
        Some("idle" | "notLoaded") => return Ok(ThreadTurn::Quiet),
        Some("active") => true,
        Some("systemError") => false,
        Some(_) => return Err("unknown-status"),
        None => return Err("rpc-error"),
    };
    let frame = serde_json::json!({
        "id": TURNS_LIST_ID,
        "method": "thread/turns/list",
        "params": {
            "threadId": thread_id,
            "limit": 1,
            "sortDirection": "desc",
            "itemsView": "notLoaded",
        }
    })
    .to_string();
    let raw = round_trip(&mut sink, &mut stream, TURNS_LIST_ID, frame).await?;
    let page: TurnsPage = serde_json::from_str(&raw).map_err(|_| "rpc-error")?;
    let newest = page.result.data.into_iter().next();
    match newest.filter(|turn| turn.status == "inProgress") {
        Some(turn) => Ok(ThreadTurn::Running(Some(turn.id))),
        None if active => Ok(ThreadTurn::Running(None)),
        None => Ok(ThreadTurn::Quiet),
    }
}

/// Sync form of [`discover_loaded_threads`] for the daemon's blocking arms:
/// the full loaded-roster set in one socket read. Same try-current guard as
/// [`thread_loaded`].
pub fn loaded_thread_ids() -> Result<std::collections::HashSet<String>, &'static str> {
    if tokio::runtime::Handle::try_current().is_ok() {
        return std::thread::spawn(loaded_thread_ids_inner)
            .join()
            .map_err(|_| "io-error")?;
    }
    loaded_thread_ids_inner()
}

fn loaded_thread_ids_inner() -> Result<std::collections::HashSet<String>, &'static str> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "io-error")?;
    runtime.block_on(async {
        discover_loaded_threads()
            .await
            .map(|threads| threads.into_iter().map(|t| t.session_id).collect())
    })
}

/// The `codex_loaded` payload block: what the retired hidden
/// `codex-loaded-threads` command printed, as a value. `Ok` -> `{"available":
/// true, "threads": [...]}`; every `Err` -> `{"available": false, "reason":
/// <reason>}`, so "the daemon could not answer" stays distinct from "zero
/// threads". Rides `list --json --harness codex` instead of a command root.
pub fn loaded_threads_block(result: Result<Vec<LoadedThread>, &'static str>) -> serde_json::Value {
    match result {
        Ok(threads) => serde_json::json!({ "available": true, "threads": threads }),
        Err(reason) => serde_json::json!({ "available": false, "reason": reason }),
    }
}

// ---------------------------------------------------------------------------
// Project assignment. Codex never derives a thread's project from its
// cwd: a thread carries an explicit projectId and a project carries an ARRAY
// of root paths, and Desktop writes the assignment only for worktrees it
// created itself under CODEX_HOME/worktrees. Every other spawn falls back to
// a cwd-keyed bucket the UI labels with the folder basename - which for fno
// worktrees is the node id (measured 2026-09-01: 3054 threads, 0 assigned).
// Two lanes assign. The interactive thread lane puts projectId straight on
// `thread/start`; the headless lane has no argv flag and calls
// `thread/metadata/update` after its rollout binds, through the hidden
// `codex-assign-project` command below.
// ---------------------------------------------------------------------------

const PROJECT_PAGE_SIZE: u32 = 100;
const MAX_PROJECT_PAGES: usize = 64;

/// The inline pre-spawn resolve must cost less than a spawn is worth: the
/// standalone `codex-assign-project` command may take the full
/// [`HANDSHAKE_TIMEOUT`], but `ensure_project_for_cwd` runs BEFORE thread/start
/// on every interactive spawn, so a wedged app-server costs a spawn this much,
/// not ten seconds. One list round-trip on a unix socket is milliseconds; this
/// bound exists for the pathological case.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(3);

/// `project/list` page request. Response shape (app-server-protocol
/// `ProjectListResponse`): `{data: [Project], nextCursor}`.
pub fn project_list_request_json(id: u64, limit: u32, cursor: Option<&str>) -> String {
    serde_json::json!({
        "id": id,
        "method": "project/list",
        "params": {"limit": limit, "cursor": cursor}
    })
    .to_string()
}

/// `project/create`. The idempotency key is REQUIRED (`ProjectCreateParams`)
/// and codex persists it, so one repo must always send one key: a repeated
/// create answers with the first project instead of a twin.
pub fn project_create_request_json(
    id: u64,
    name: &str,
    root: &Path,
    idempotency_key: &str,
) -> String {
    serde_json::json!({
        "id": id,
        "method": "project/create",
        "params": {
            "name": name,
            "roots": [{"path": root}],
            "idempotencyKey": idempotency_key,
        }
    })
    .to_string()
}

/// `project/update` carrying a whole replacement roots array (the protocol has
/// no append command, so the caller extends the list it listed).
/// `project/update` carrying a whole replacement roots array (the protocol has
/// no append command, so the caller extends the list it listed).
pub fn project_update_roots_request_json(id: u64, project_id: &str, roots: &[PathBuf]) -> String {
    serde_json::json!({
        "id": id,
        "method": "project/update",
        "params": {
            "projectId": project_id,
            "roots": roots.iter().map(|root| json!({"path": root})).collect::<Vec<_>>(),
        }
    })
    .to_string()
}

/// `project/read`, the fresh-roots read that must precede a roots update:
/// `project/update` replaces the array rather than appending, so extending
/// from a page the list returned moments ago would drop anything written
/// between that page and the update.
pub fn project_read_request_json(id: u64, project_id: &str) -> String {
    serde_json::json!({
        "id": id,
        "method": "project/read",
        "params": {"projectId": project_id}
    })
    .to_string()
}

/// `thread/metadata/update`: the headless lane's assignment carrier. An empty
/// projectId is the protocol's explicit CLEAR; this builder always assigns.
pub fn thread_metadata_update_request_json(id: u64, thread_id: &str, project_id: &str) -> String {
    serde_json::json!({
        "id": id,
        "method": "thread/metadata/update",
        "params": {"threadId": thread_id, "projectId": project_id}
    })
    .to_string()
}

/// One `project/list` row, narrowed to what the resolver matches on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSummary {
    pub id: String,
    pub name: String,
    pub roots: Vec<PathBuf>,
}

/// Parse one `project/list` page into `(rows, next_cursor)`.
pub fn parse_project_page(
    raw: &str,
) -> Result<(Vec<ProjectSummary>, Option<String>), &'static str> {
    let v: serde_json::Value = serde_json::from_str(raw).map_err(|_| "rpc-error")?;
    if v.get("error").is_some() {
        return Err("rpc-error");
    }
    let data = v
        .pointer("/result/data")
        .and_then(|d| d.as_array())
        .ok_or("rpc-error")?;
    let mut projects = Vec::with_capacity(data.len());
    for item in data {
        let id = item
            .get("id")
            .and_then(|id| id.as_str())
            .filter(|id| !id.is_empty())
            .ok_or("rpc-error")?;
        let name = item.get("name").and_then(|n| n.as_str()).unwrap_or("");
        let roots = item
            .get("roots")
            .and_then(|roots| roots.as_array())
            .map(|roots| {
                roots
                    .iter()
                    .filter_map(|root| root.get("path").and_then(|p| p.as_str()))
                    .map(PathBuf::from)
                    .collect()
            })
            .unwrap_or_default();
        projects.push(ProjectSummary {
            id: id.to_string(),
            name: name.to_string(),
            roots,
        });
    }
    let next_cursor = match v.pointer("/result/nextCursor") {
        None | Some(serde_json::Value::Null) => None,
        Some(value) => Some(value.as_str().ok_or("rpc-error")?.to_string()),
    };
    let next_cursor = next_cursor.filter(|cursor| !cursor.is_empty());
    Ok((projects, next_cursor))
}

/// The `project.id` from a `project/create` or `project/update` response.
pub fn parse_created_project_id(raw: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()?
        .pointer("/result/project/id")
        .and_then(|id| id.as_str())
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

/// The roots array from a `project/read` response.
pub fn parse_project_roots(raw: &str) -> Option<Vec<PathBuf>> {
    let v = serde_json::from_str::<serde_json::Value>(raw).ok()?;
    Some(
        v.pointer("/result/project/roots")?
            .as_array()?
            .iter()
            .filter_map(|root| root.get("path").and_then(|p| p.as_str()))
            .map(PathBuf::from)
            .collect(),
    )
}

/// One repo, one key, forever: the key derives from the canonical root, so
/// every spawn for a repo sends the same create and codex answers with the
/// first project every time.
fn project_idempotency_key(repo_root: &Path) -> String {
    format!("fno:{}", repo_root.display())
}

/// Resolve (or create) the codex project whose roots contain `repo_root`.
/// Three steps, first hit wins: a root match returns as-is; a project already
/// named after the repo directory gains the root; otherwise one is created.
///
/// Fail open at every step - an absent socket, a refused handshake, a rejected
/// write all return None and the caller spawns unchanged, the rule
/// `codex_git_writable_args` states. Even though this lane now WRITES, a
/// project we cannot resolve must never break a spawn.
pub async fn ensure_project_for_root(repo_root: &Path) -> Option<String> {
    let repo_root = std::fs::canonicalize(repo_root).ok()?;
    let (mut sink, mut stream) = connect_app_server(&codex_app_server_socket_path())
        .await
        .ok()?;

    let mut projects: Vec<ProjectSummary> = Vec::new();
    let mut seen_cursors = HashSet::new();
    let mut cursor: Option<String> = None;
    let mut request_id = 2_u64;
    let mut complete = false;
    for _ in 0..MAX_PROJECT_PAGES {
        sink.send(Message::Text(
            project_list_request_json(request_id, PROJECT_PAGE_SIZE, cursor.as_deref()).into(),
        ))
        .await
        .ok()?;
        let raw = read_until_id(&mut stream, &serde_json::json!(request_id))
            .await
            .ok()?;
        let (page, next_cursor) = parse_project_page(&raw).ok()?;
        projects.extend(page);
        request_id += 1;
        match next_cursor {
            None => {
                complete = true;
                break;
            }
            Some(next) if seen_cursors.insert(next.clone()) => cursor = Some(next),
            Some(_) => return None,
        }
    }
    if !complete {
        // The listing never finished: creating now could mint a twin of a
        // project a later page would have matched. Fail open instead.
        return None;
    }

    if let Some(existing) = projects.iter().find(|project| {
        project
            .roots
            .iter()
            .any(|root| std::fs::canonicalize(root).is_ok_and(|resolved| resolved == repo_root))
    }) {
        return Some(existing.id.clone());
    }
    let dir_name = repo_root.file_name()?.to_string_lossy().into_owned();
    if let Some(named) = projects.iter().find(|project| project.name == dir_name) {
        // Re-read the roots fresh: the list can be pages old, and the update
        // below REPLACES the array - extending from a stale read would drop a
        // root written since. A failed re-read falls back to the listed roots.
        let mut roots = {
            sink.send(Message::Text(
                project_read_request_json(request_id, &named.id).into(),
            ))
            .await
            .ok()?;
            let raw = read_until_id(&mut stream, &serde_json::json!(request_id))
                .await
                .ok()?;
            request_id += 1;
            parse_project_roots(&raw).unwrap_or_else(|| named.roots.clone())
        };
        if roots
            .iter()
            .any(|root| std::fs::canonicalize(root).is_ok_and(|resolved| resolved == repo_root))
        {
            // A concurrent writer already attached this repo: done, no write.
            return Some(named.id.clone());
        }
        roots.push(repo_root.clone());
        sink.send(Message::Text(
            project_update_roots_request_json(request_id, &named.id, &roots).into(),
        ))
        .await
        .ok()?;
        let raw = read_until_id(&mut stream, &serde_json::json!(request_id))
            .await
            .ok()?;
        return parse_created_project_id(&raw);
    }
    sink.send(Message::Text(
        project_create_request_json(
            request_id,
            &dir_name,
            &repo_root,
            &project_idempotency_key(&repo_root),
        )
        .into(),
    ))
    .await
    .ok()?;
    let raw = read_until_id(&mut stream, &serde_json::json!(request_id))
        .await
        .ok()?;
    parse_created_project_id(&raw)
}

/// [`ensure_project_for_root`] for a worker cwd: a linked worktree resolves to
/// its repo through the git COMMON dir, whose parent is the canonical root.
/// None outside a repo. Bounded by [`RESOLVE_TIMEOUT`] as a whole, because this
/// sits inline before thread/start on every interactive spawn.
pub async fn ensure_project_for_cwd(cwd: &Path) -> Option<String> {
    let common = crate::provider::git_common_dir(cwd)?;
    let repo_root = Path::new(&common).parent()?;
    tokio::time::timeout(RESOLVE_TIMEOUT, ensure_project_for_root(repo_root))
        .await
        .ok()?
}

/// Assign a bound thread to `project_id` over `thread/metadata/update`. The
/// headless lane calls this AFTER its session binds - a thread with no rollout
/// yet answers "no rollout found", which is why the call cannot precede the
/// bind. An unknown project and every transport failure fold into None; the
/// spawn is already complete and nothing upstream reacts to this.
pub async fn assign_thread_to_project(thread_id: &str, project_id: &str) -> Option<()> {
    let (mut sink, mut stream) = connect_app_server(&codex_app_server_socket_path())
        .await
        .ok()?;
    sink.send(Message::Text(
        thread_metadata_update_request_json(2, thread_id, project_id).into(),
    ))
    .await
    .ok()?;
    let raw = read_until_id(&mut stream, &serde_json::json!(2))
        .await
        .ok()?;
    let accepted = serde_json::from_str::<serde_json::Value>(&raw)
        .ok()?
        .get("error")
        .is_none();
    accepted.then_some(())
}

/// The hidden `fno-agent codex-assign-project` command: resolve or
/// create the repo's project for `--cwd`, and when `--thread-id` is given,
/// assign that bound thread to it. This is how the HEADLESS lane reaches the
/// resolver - the Python codex create path captures the thread id from
/// `thread.started` and shells this binary fire-and-forget. Same `matches!`
/// treatment as `review-start` so it stays out of CLIENT_COMMAND_USAGE /
/// RUST_CLIENT_COMMANDS and the routable-command parity guard. Prints one JSON line;
/// exits 0 on a resolved project, 1 when resolution failed.
pub async fn run_codex_assign_project(rest: &[String]) -> i32 {
    let mut cwd: Option<PathBuf> = None;
    let mut thread_id: Option<String> = None;
    let mut it = rest.iter();
    while let Some(flag) = it.next() {
        match flag.as_str() {
            "--cwd" => cwd = it.next().map(PathBuf::from),
            "--thread-id" => thread_id = it.next().cloned(),
            other => {
                eprintln!("codex-assign-project: unknown flag: {other}");
                return 2;
            }
        }
    }
    let Some(cwd) = cwd else {
        eprintln!("codex-assign-project: --cwd is required");
        return 2;
    };
    let outcome = async {
        let project_id = ensure_project_for_cwd(&cwd).await?;
        let assigned = match thread_id.as_deref() {
            Some(thread_id) => assign_thread_to_project(thread_id, &project_id)
                .await
                .is_some(),
            None => false,
        };
        Some((project_id, assigned))
    };
    match outcome.await {
        Some((project_id, assigned)) => {
            println!(
                "{}",
                json!({"available": true, "projectId": project_id, "assigned": assigned})
            );
            0
        }
        None => {
            println!(
                "{}",
                json!({"available": false, "reason": "project-unresolved"})
            );
            1
        }
    }
}

/// Wire ids for the three request frames, in send order. `read_until_id`
/// matches ids, so each read waits for its own frame; a skipped stage leaves a
/// gap, which bare JSON-RPC allows.
const THREAD_READ_ID: u64 = 1;
const THREAD_RESUME_ID: u64 = 2;
const TURN_START_ID: u64 = 3;
const THREAD_NAME_ID: u64 = 4;
const TURNS_LIST_ID: u64 = 5;

/// One send + wait-for-its-own-id round-trip.
async fn round_trip(
    sink: &mut AppServerSink,
    stream: &mut AppServerStream,
    id: u64,
    frame: String,
) -> Result<String, &'static str> {
    sink.send(Message::Text(frame.into()))
        .await
        .map_err(|_| "io-error")?;
    read_until_id(stream, &serde_json::json!(id)).await
}

/// What a registered thread was started with, from [`crate::launch_access`]. An
/// empty grant is the sealed record (`spawn_seam::export_worker_dirs` publishes
/// nothing under `FNO_EVALS_SEALED=1`), so it, not the sender's env, decides
/// `sealed`.
#[derive(Clone)]
struct ThreadRecord {
    settled: crate::launch_access::Settled,
    name: String,
    /// Without a record and a turn this is only what the row says, and the
    /// server must say it too, see [`confirm_full_access`].
    full_access: bool,
    granted_roots: Vec<String>,
    /// The folders a person added to the spawn.
    typed_roots: Vec<String>,
    /// The row's own `-c bypass_hook_trust=...` choice, split out so a load
    /// can honor it without carrying every config key.
    bypass_hook_trust: Option<serde_json::Value>,
    /// The thread ran under the bounded profile, now or earlier.
    had_profile: bool,
    /// Someone stopped the worker, and nothing opened it since.
    stopped: bool,
}

impl ThreadRecord {
    /// What each mail turn of a thread with a bounded record carries, unless the
    /// profile rules. The server is not asked, so no answer can widen it. `now`
    /// is the policy of the last turn.
    fn own_policy(&self, now: Option<&serde_json::Value>) -> Option<serde_json::Value> {
        let row = &self.settled.row;
        if self.full_access || self.settled.basis != crate::launch_access::Basis::Record {
            return None;
        }
        let posture = crate::codex_posture::CodexPosture::from_record(
            row.requested_permission_mode.as_deref(),
            row.sandbox_posture.as_deref(),
        );
        let roots = delivery_roots(Some(self), Path::new(&row.cwd));
        Some(crate::codex_thread::requested_policy(
            posture.sandbox,
            now,
            &roots,
        ))
    }
}

/// The row for `thread_id`. A `None` home (tests, stray callers) and a row miss
/// read `None`, so every miss keeps today's probe frame. The read is offloaded:
/// `load_registry` takes the registry flock, and a blocking wait does not
/// belong on the async delivery path.
async fn recorded_thread(thread_id: &str) -> Result<Option<ThreadRecord>, &'static str> {
    let thread_id = thread_id.to_string();
    tokio::task::spawn_blocking(move || {
        let Some(home) = crate::paths::AgentsHome::from_env_opt() else {
            return Ok(None);
        };
        let registry =
            crate::state::load_registry(&home.registry_json()).map_err(|_| ROW_UNREAD)?;
        let Some(entry) = registry.find_name_or_full_session_id(&thread_id) else {
            return Ok(None);
        };
        let settled = crate::launch_access::settle(entry, &thread_id)?;
        let row = &settled.row;
        let is_full = crate::codex_posture::entry_posture_is_full_access;
        let no_turn_yet = settled.basis == crate::launch_access::Basis::NoTurnYet;
        let carry = crate::codex_thread::parse_harness_args(&row.harness_args);
        Ok(Some(ThreadRecord {
            name: row.name.clone(),
            full_access: is_full(row) || (no_turn_yet && is_full(entry)),
            granted_roots: row.granted_writable_roots.clone(),
            typed_roots: carry
                .as_ref()
                .map(|carry| carry.add_dirs.clone())
                .unwrap_or_default(),
            bypass_hook_trust: carry.ok().and_then(|carry| carry.bypass_hook_trust),
            had_profile: row.turn_policy_source.as_deref() == Some(crate::codex_profile::IN_ROW),
            stopped: row.is_stopped_on_purpose(),
            settled,
        }))
    })
    .await
    .unwrap_or(Err(ROW_UNREAD))
}

/// A rollout `turn_context.sandbox_policy` (kebab tags, snake keys) in the v2
/// wire shape `turn/start` takes (camel tags, camel keys). The rename is
/// one-to-one; an unrecognized tag reads `None`, never a guessed posture.
fn rollout_policy_to_wire(policy: &serde_json::Value) -> Option<serde_json::Value> {
    let flag = |key: &str| policy.get(key).cloned().unwrap_or(json!(false));
    match policy.get("type")?.as_str()? {
        "danger-full-access" => Some(json!({"type": "dangerFullAccess"})),
        "read-only" => Some(json!({"type": "readOnly", "networkAccess": flag("network_access")})),
        "external-sandbox" => Some(json!({
            "type": "externalSandbox",
            "networkAccess": policy.get("network_access").cloned().unwrap_or(json!("restricted")),
        })),
        "workspace-write" => Some(json!({
            "type": "workspaceWrite",
            "writableRoots": policy.get("writable_roots").cloned().unwrap_or(json!([])),
            "networkAccess": flag("network_access"),
            "excludeTmpdirEnvVar": flag("exclude_tmpdir_env_var"),
            "excludeSlashTmp": flag("exclude_slash_tmp"),
        })),
        _ => None,
    }
}

/// The folder a registered thread was started in, else `asked`.
pub(crate) async fn settled_cwd(thread_id: &str, asked: PathBuf) -> Result<PathBuf, &'static str> {
    let record = recorded_thread(thread_id).await?;
    Ok(record.map_or(asked, |record| PathBuf::from(record.settled.row.cwd)))
}

/// What the newest turn in a rollout ran under, and what codex saved since.
#[derive(Default)]
pub(crate) struct LastTurn {
    /// The rollout showed a turn. A new thread has none yet.
    pub(crate) found: bool,
    /// There is no rollout, or it was read to its first line without a turn. A
    /// store or rollout that cannot be read sets neither this nor `found`.
    pub(crate) none_yet: bool,
    policy: Option<serde_json::Value>,
    /// The bounded profile was active in that turn, or codex saved it for the
    /// next one, as after a revival. A load then needs its definition, and the
    /// next turn carries no policy.
    pub(crate) fenced: bool,
    /// codex saved another setting after the profile.
    dropped: bool,
    /// The folder of the turn, or of the thread's start before the first one.
    pub(crate) cwd: Option<PathBuf>,
}

impl LastTurn {
    fn open(&self) -> crate::codex_profile::Open {
        crate::codex_profile::Open::recorded(self.policy.as_ref())
    }

    /// The sandbox of that turn, as a start names it. `None` when the rollout
    /// does not say it.
    pub(crate) fn sandbox(&self) -> Option<&'static str> {
        match policy_type(self.policy.as_ref()?)? {
            "dangerFullAccess" => Some("danger-full-access"),
            "readOnly" => Some("read-only"),
            _ => Some("workspace-write"),
        }
    }

    /// Whether the next turn may go out, and with full access when the record
    /// says so. Without a record this turn stands.
    fn settle(&mut self, record: Option<&ThreadRecord>) -> Result<(), &'static str> {
        if self.lost_profile(record) {
            return Err(NO_PROFILE);
        }
        let Some(record) = record else {
            return Ok(());
        };
        let is_recorded = record.settled.basis == crate::launch_access::Basis::Record;
        if is_recorded && record.full_access {
            self.policy = Some(json!({"type": "dangerFullAccess"}));
        } else if is_recorded && self.sandbox() == Some("danger-full-access") {
            self.policy = None;
        } else if record.full_access && self.policy.is_none() && !self.none_yet {
            return Err(ACCESS_UNREAD);
        }
        Ok(())
    }

    /// The thread had the profile and has it no longer. The older policy is
    /// weaker, and a person can have chosen the setting, so fno sends no turn.
    fn lost_profile(&self, record: Option<&ThreadRecord>) -> bool {
        let had = record.is_some_and(|record| record.had_profile);
        self.dropped || (self.found && !self.fenced && had)
    }

    /// The worker's name when its row has the profile and the rollout shows no
    /// turn. Only the server knows then what holds, see [`ask_profile`].
    fn unknown<'a>(&self, record: Option<&'a ThreadRecord>) -> Option<&'a str> {
        let record = record.filter(|record| !self.found && record.had_profile)?;
        Some(&record.name)
    }
}

/// The permission profile that one rollout line names.
#[derive(serde::Deserialize)]
struct ProfileLine {
    r#type: String,
    payload: ProfilePayload,
}

#[derive(serde::Deserialize)]
struct ProfilePayload {
    r#type: Option<String>,
    active_permission_profile: Option<crate::codex_profile::Named>,
    #[serde(default)]
    thread_settings: SavedSettings,
}

#[derive(Default, serde::Deserialize)]
struct SavedSettings {
    active_permission_profile: Option<crate::codex_profile::Named>,
}

impl ProfileLine {
    /// Whether the settings that codex saved here have the bounded profile.
    /// `None` for any other line.
    fn saved_ours(&self) -> Option<bool> {
        let saved = self.r#type == "event_msg"
            && self.payload.r#type.as_deref() == Some("thread_settings_applied");
        let named = &self.payload.thread_settings.active_permission_profile;
        saved.then(|| named.as_ref().is_some_and(|named| named.is_ours()))
    }

    fn turn_ours(&self) -> bool {
        let named = &self.payload.active_permission_profile;
        named.as_ref().is_some_and(|named| named.is_ours())
    }
}

/// How long a pane start waits for its thread to load.
const LOAD_THREAD_BOUND: std::time::Duration = std::time::Duration::from_secs(10);

/// How long the loader stays connected, so that codex can start and attach.
/// When a client resumes a thread that no other client watches, the server
/// loads it again from that client's settings. A pane sends no definition, so
/// that load fails.
const ATTACH_HOLD: std::time::Duration = std::time::Duration::from_secs(60);

/// Why a fenced thread stays unloaded: codex or git did not say what its
/// sandbox allows. A message for it is queued, and the next try asks again.
const NO_SANDBOX_ANSWER: &str = "codex-gave-no-sandbox-answer";

/// Why a fenced thread stays unloaded when codex would leave local sockets open
/// to it. `fno doctor` says what to do.
const OPEN_SOCKETS: &str = "codex-leaves-sockets-open";

/// Why a fenced thread stays unloaded when its folder is gone, as after a
/// prune: there is nothing to build its profile from.
const NO_FOLDER: &str = "thread-folder-missing";

/// The thread had the bounded profile, and another client gave it another
/// setting. fno sends no turn there: a person answers in the pane.
pub(crate) const NO_PROFILE: &str = "thread-has-no-current-profile";

/// codex does not confirm the access of a full-access thread, so its mail waits.
pub(crate) const ACCESS_UNREAD: &str = "codex-file-names-no-access";

/// The registry did not say whether the thread had the profile.
const ROW_UNREAD: &str = "registry-unread";

/// The turn went out and no answer came back, so it may be running.
pub(crate) const TURN_UNACKED: &str = "turn-start-unacked";

/// Someone stopped the worker, so mail starts no turn there.
pub(crate) const STOPPED: &str = "worker-stopped";

/// The thread lost the profile, and fno could not open it again with it.
pub(crate) const NOT_REOPENED: &str = "thread-not-reopened";

/// Whether a delivery failed on a thread that codex has. Its mail waits. It is
/// not an unknown session.
pub(crate) fn thread_waits(reason: &str) -> bool {
    let known = [
        NO_SANDBOX_ANSWER,
        OPEN_SOCKETS,
        NO_FOLDER,
        NO_PROFILE,
        STOPPED,
        NOT_REOPENED,
        ROW_UNREAD,
        ACCESS_UNREAD,
        crate::launch_access::RECORD_UNREAD,
        TURN_UNACKED,
    ];
    reason.split(';').any(|token| known.contains(&token))
}

/// What a codex pane does with text that is typed into it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaneClient {
    Takes,
    /// The server holds the thread, and the pane's client can be older than the
    /// server. The thread takes the message, and a live pane shows it.
    Unsure,
    /// The server restarted. A client cannot load a bounded thread again, so
    /// its pane takes no more input.
    Stopped,
    /// The thread has the bounded profile no longer. Nothing is typed there.
    NoProfile,
    /// The server did not say.
    Silent,
}

/// A pane's shell can start the server itself, so a client that is older by
/// less than this proves nothing. In the unit of [`crate::pid::Pid::start_time`]
/// on macOS, the only system with the profile.
const SERVER_BOOT: u64 = 60_000_000;

/// Asked before a message is typed into the pane of `thread_id`. `started` is
/// the start time of the pane's process. After a restart fno loads the thread
/// again, but the older client stays stopped.
pub(crate) fn pane_client(thread_id: &str, started: Option<u64>) -> PaneClient {
    let id = thread_id.to_string();
    let ask = move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_or(PaneClient::Silent, |rt| {
                rt.block_on(ask_pane_client(&id, started))
            })
    };
    std::thread::spawn(ask).join().unwrap_or(PaneClient::Silent)
}

async fn ask_pane_client(thread_id: &str, started: Option<u64>) -> PaneClient {
    let last = last_rollout_turn(thread_id).await;
    let record = match recorded_thread(thread_id).await {
        Err(_) if !last.fenced => return PaneClient::Silent,
        record => record.unwrap_or(None),
    };
    if last.lost_profile(record.as_ref()) {
        return PaneClient::NoProfile;
    }
    let unknown = last.unknown(record.as_ref());
    if !last.fenced && unknown.is_none() {
        return PaneClient::Takes;
    }
    let socket = codex_app_server_socket_path();
    let read = async {
        let (mut sink, mut stream) = connect_app_server(&socket).await?;
        let frame = thread_read_request_json(THREAD_READ_ID, thread_id);
        let raw = round_trip(&mut sink, &mut stream, THREAD_READ_ID, frame).await?;
        let held = thread_status_held(&raw);
        if held == Some(true) && unknown.is_some() {
            ask_profile(&mut sink, &mut stream, thread_id, unknown).await?;
        }
        Ok::<_, &'static str>(held)
    };
    match tokio::time::timeout(HANDSHAKE_TIMEOUT, read).await {
        Ok(Ok(Some(true))) => {}
        Ok(Ok(Some(false))) => return PaneClient::Stopped,
        Ok(Err(NO_PROFILE)) => return PaneClient::NoProfile,
        _ => return PaneClient::Silent,
    }
    let server = CodexDaemonAdapter::from_environment().provider_pid_start();
    match started.zip(server) {
        Some((client, (_, server))) if client >= server => PaneClient::Takes,
        Some((client, (_, server))) if server - client > SERVER_BOOT => PaneClient::Stopped,
        _ => PaneClient::Unsure,
    }
}

/// What the server says about a held thread. codex saves a thread at its first
/// turn and answers no resume before that. A name saves it too, so a thread
/// with no turn gets the name of its worker first.
async fn ask_held(
    sink: &mut AppServerSink,
    stream: &mut AppServerStream,
    thread_id: &str,
    no_turn: Option<&str>,
) -> Result<String, &'static str> {
    use crate::codex_thread::{parse_thread_start_response, ThreadStartError};
    let probe = || thread_resume_probe_json(THREAD_RESUME_ID, thread_id, None);
    let mut raw = round_trip(sink, stream, THREAD_RESUME_ID, probe())
        .await
        .map_err(|_| NO_SANDBOX_ANSWER)?;
    let unsaved = matches!(parse_thread_start_response(&raw),
        Err(ThreadStartError::Server(why)) if why.contains("no rollout found"));
    if let Some(name) = no_turn.filter(|_| unsaved) {
        let params = json!({"threadId": thread_id, "name": name});
        let frame = json!({"id": THREAD_NAME_ID, "method": "thread/name/set", "params": params});
        round_trip(sink, stream, THREAD_NAME_ID, frame.to_string())
            .await
            .map_err(|_| NO_SANDBOX_ANSWER)?;
        raw = round_trip(sink, stream, THREAD_RESUME_ID, probe())
            .await
            .map_err(|_| NO_SANDBOX_ANSWER)?;
    }
    Ok(raw)
}

/// Whether a held thread has the bounded profile, as the server says.
async fn ask_profile(
    sink: &mut AppServerSink,
    stream: &mut AppServerStream,
    thread_id: &str,
    unknown: Option<&str>,
) -> Result<(), &'static str> {
    let raw = ask_held(sink, stream, thread_id, unknown).await?;
    if crate::codex_profile::reply_is_fenced(&raw) {
        if let Some(dir) = crate::codex_profile::temp_of_reply(&raw) {
            crate::codex_profile::renew(&dir).ok();
        }
        return Ok(());
    }
    let answered = crate::codex_thread::parse_thread_start_response(&raw).is_ok();
    Err(if answered {
        NO_PROFILE
    } else {
        NO_SANDBOX_ANSWER
    })
}

/// Whether the rollout shows that the thread had the bounded profile.
pub(crate) async fn had_profile(thread_id: &str) -> bool {
    let last = last_rollout_turn(thread_id).await;
    last.fenced || last.dropped
}

/// The next send reads the setting of a resume from the rollout, and codex
/// writes it there after its answer. Waits for that line, two seconds at most.
pub(crate) async fn wait_for_saved_profile(thread_id: &str) {
    for _ in 0..20 {
        let last = last_rollout_turn(thread_id).await;
        // `fenced` alone also holds for a thread that dropped the profile.
        if !last.found || (last.fenced && !last.dropped) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The config that lets the server load `thread_id` when it holds it no
/// longer: the bounded profile's definition, with the roots its row records.
/// `None` for a thread without the profile, which would load under the profile
/// when its resume carries one. The record rides along, so a caller that loads
/// with a worker config needs no second registry read.
async fn saved_thread_config_and_record(
    thread_id: &str,
    cwd: &Path,
) -> Result<
    (
        Option<serde_json::Map<String, serde_json::Value>>,
        Option<ThreadRecord>,
    ),
    &'static str,
> {
    let last = last_rollout_turn(thread_id).await;
    if !last.fenced {
        return Ok((None, None));
    }
    let record = recorded_thread(thread_id).await?;
    let saved = profile_config(record.clone(), cwd.to_path_buf(), last.open())
        .await
        .map(Some)?;
    Ok((saved, record))
}

/// What a load for a provider action carries: the profile's definition and the
/// worker's typed hook choice, which the server forgets with the thread.
pub(crate) async fn saved_thread_config(
    thread_id: &str,
    cwd: &Path,
) -> Result<Option<serde_json::Map<String, serde_json::Value>>, &'static str> {
    let (saved, record) = saved_thread_config_and_record(thread_id, cwd).await?;
    let record = match record {
        Some(record) => Some(record),
        None => recorded_thread(thread_id).await?,
    };
    Ok(with_typed_hook_choice(record.as_ref(), saved))
}

/// `config` with the `bypass_hook_trust` that someone typed at the start of a
/// spawned worker. Codex reviews the hooks of any other thread.
fn with_typed_hook_choice(
    record: Option<&ThreadRecord>,
    config: Option<serde_json::Map<String, serde_json::Value>>,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    let typed = record
        .filter(|record| record.settled.row.origin.as_deref() == Some("spawn"))
        .and_then(|record| record.bypass_hook_trust.clone());
    let Some(typed) = typed else {
        return config;
    };
    let mut config = config.unwrap_or_default();
    config.insert("bypass_hook_trust".to_string(), typed);
    Some(config)
}

/// The config a mail or wake load carries. A spawn row's load is the row's
/// bypass choice over the saved profile, under
/// [`crate::codex_thread::worker_config`], so the loaded thread runs the
/// hooks like one the driver started. A row alone is not a worker: a session
/// a person joined by hand (origin operator) or one the healer adopted keeps
/// today's frame, the saved profile and no more. A thread with neither a
/// saved profile nor a spawn row is the user's own, and keeps today's frame
/// without a `config` key.
async fn worker_load_config(
    record: Option<&ThreadRecord>,
    saved: Option<&serde_json::Map<String, serde_json::Value>>,
    cwd: &Path,
) -> Result<Option<serde_json::Map<String, serde_json::Value>>, &'static str> {
    let is_spawn =
        record.is_some_and(|record| record.settled.row.origin.as_deref() == Some("spawn"));
    if saved.is_none() && !is_spawn {
        return Ok(None);
    }
    match record {
        Some(record) if is_spawn => {
            let base = with_typed_hook_choice(Some(record), saved.cloned()).unwrap_or_default();
            let cwd = cwd.to_path_buf();
            tokio::task::spawn_blocking(move || {
                Ok::<_, &'static str>(crate::codex_thread::worker_config(Some(&base), &cwd))
            })
            .await
            .unwrap_or(Err("io-error"))
        }
        _ => Ok(saved.cloned()),
    }
}

/// The profile a saved thread in `cwd` is loaded with, read off the async
/// loop: the grants come from git and the config. `had` is what its last turn
/// had, which a pane's or an exec worker's row does not record.
async fn profile_config(
    record: Option<ThreadRecord>,
    cwd: PathBuf,
    had: crate::codex_profile::Open,
) -> Result<serde_json::Map<String, serde_json::Value>, &'static str> {
    tokio::task::spawn_blocking(move || {
        if !cwd.is_dir() {
            return Err(NO_FOLDER);
        }
        let roots = profile_roots(record.as_ref(), &cwd);
        let profile = crate::codex_profile::Open::saved(&cwd, had)
            .and_then(|open| crate::codex_profile::definition(&cwd, &roots, open))
            .ok_or(NO_SANDBOX_ANSWER)?;
        match profile.check(&Default::default(), &cwd) {
            Kept::Yes => Ok(crate::codex_profile::resume_config(&profile)),
            Kept::Unknown => Err(NO_SANDBOX_ANSWER),
            Kept::No(_) => Err(OPEN_SOCKETS),
        }
    })
    .await
    .unwrap_or(Err(NO_SANDBOX_ANSWER))
}

/// Load `thread_id` on the shared server when its last turn ran under the
/// bounded profile, call `loaded`, and watch the thread for [`ATTACH_HOLD`].
/// The load carries the thread's worker config, so its fno hooks are trusted
/// whichever fno client loads it. Any other thread needs nothing and is left
/// alone.
pub(crate) async fn load_saved_thread(
    thread_id: String,
    loaded: impl FnOnce(),
) -> Result<(), &'static str> {
    let Some(cwd) = last_rollout_turn(&thread_id).await.cwd else {
        return Ok(());
    };
    let (Some(saved), record) = saved_thread_config_and_record(&thread_id, &cwd).await? else {
        return Ok(());
    };
    let config = worker_load_config(record.as_ref(), Some(&saved), &cwd).await?;
    let socket = codex_app_server_socket_path();
    let load = async {
        let (mut sink, mut stream) = connect_app_server(&socket).await?;
        let frame = thread_resume_probe_json(THREAD_RESUME_ID, &thread_id, config.as_ref());
        let raw = round_trip(&mut sink, &mut stream, THREAD_RESUME_ID, frame).await?;
        if crate::codex_profile::reply_is_fenced(&raw) {
            Ok((sink, stream))
        } else {
            Err("thread-not-loaded")
        }
    };
    let (_sink, mut stream) = tokio::time::timeout(LOAD_THREAD_BOUND, load)
        .await
        .unwrap_or(Err("timeout"))?;
    loaded();
    let watch = async { while let Some(Ok(_)) = stream.next().await {} };
    tokio::time::timeout(ATTACH_HOLD, watch).await.ok();
    Ok(())
}

/// The row's recorded roots plus the roots the thread's own folder resolves,
/// never the sender's `FNO_WORKER_ADD_DIRS`.
fn delivery_roots(record: Option<&ThreadRecord>, cwd: &Path) -> Vec<String> {
    let sealed = match record {
        Some(r) => r.granted_roots.is_empty(),
        None => std::env::var_os(crate::spawn_seam::EVALS_SEALED_ENV).is_some_and(|v| v == "1"),
    };
    let mut roots = record.map(|r| r.granted_roots.clone()).unwrap_or_default();
    for root in crate::provider::codex_writable_roots_for(cwd, sealed) {
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    roots
}

/// The roots a saved thread's profile gets. A thread with no row gets what its
/// folder is granted today.
fn profile_roots(record: Option<&ThreadRecord>, cwd: &Path) -> Vec<String> {
    match record {
        Some(r) => crate::codex_profile::saved_roots(cwd, &r.granted_roots, &r.typed_roots),
        None => delivery_roots(None, cwd),
    }
}

/// The policy the thread's newest turn ran under, read from its rollout. A
/// codex turn/start policy is per-turn on the deployed server, so a turn that
/// carries none runs under the thread-START posture; echoing the last policy
/// is what keeps a steered thread where it was. `None` when no rollout
/// resolves, it has no `turn_context`, or the newest one's policy is
/// unreadable: an unreadable newest record stops the scan and the caller
/// falls back to the probe, never echoes an older turn's policy. The scan has
/// no bound: one turn can write any amount.
async fn last_rollout_turn(thread_id: &str) -> LastTurn {
    let thread_id = thread_id.to_string();
    tokio::task::spawn_blocking(move || read_last_turn(&thread_id))
        .await
        .unwrap_or_default()
}

/// [`last_rollout_turn`] for a caller that may block.
pub(crate) fn read_last_turn(thread_id: &str) -> LastTurn {
    let read = || {
        let Some(path) = crate::codex_store::find_codex_rollout(None, thread_id).ok()? else {
            return Some(LastTurn {
                none_yet: true,
                ..Default::default()
            });
        };
        let len = std::fs::metadata(&path).ok()?.len();
        // The settings that codex saved after that turn, newest first.
        let saved = std::cell::RefCell::new(Vec::new());
        let start = std::cell::RefCell::new(None);
        let turn = crate::session_truth::cursor::scan_back_for(
            &path,
            len,
            "turn_context|thread_settings_applied|session_meta",
            len,
            &|line| {
                let named = serde_json::from_str::<ProfileLine>(line).ok();
                if let Some(ours) = named.as_ref().and_then(ProfileLine::saved_ours) {
                    saved.borrow_mut().push(ours);
                    return None;
                }
                let rec: serde_json::Value = serde_json::from_str(line).ok()?;
                let kind = rec.get("type")?.as_str()?;
                let cwd = rec
                    .pointer("/payload/cwd")
                    .and_then(serde_json::Value::as_str)
                    .map(PathBuf::from);
                if kind == "session_meta" {
                    *start.borrow_mut() = Some(LastTurn {
                        none_yet: true,
                        cwd,
                        ..Default::default()
                    });
                    return None;
                }
                if kind != "turn_context" {
                    return None;
                }
                let saved = saved.borrow();
                let had = named.is_some_and(|named| named.turn_ours()) || saved.contains(&true);
                // The newest turn_context stops the scan whatever its policy
                // reads: a missing or unrecognized policy is Some(None), and
                // an older turn's policy never echoes through it.
                Some(LastTurn {
                    found: true,
                    none_yet: false,
                    policy: rec
                        .pointer("/payload/sandbox_policy")
                        .and_then(rollout_policy_to_wire),
                    fenced: had,
                    dropped: had && saved.first() == Some(&false),
                    cwd,
                })
            },
        );
        turn.or_else(|| start.into_inner())
    };
    read().unwrap_or_default()
}

/// A row says full access and no turn is on file, so only the server knows. A
/// thread that it dropped has no answer, because a load would give it one.
async fn confirm_full_access(
    sink: &mut AppServerSink,
    stream: &mut AppServerStream,
    thread_id: &str,
    name: &str,
    cwd_hint: Option<&Path>,
) -> Result<(), &'static str> {
    let (_, is_held) = cwd_and_held(sink, stream, thread_id, cwd_hint).await;
    if !is_held {
        return Err(ACCESS_UNREAD);
    }
    let raw = ask_held(sink, stream, thread_id, Some(name)).await?;
    let sandbox = crate::codex_thread::parse_resolved_sandbox(&raw);
    match sandbox.as_ref().and_then(policy_type) {
        Some("dangerFullAccess") => Ok(()),
        _ => Err(ACCESS_UNREAD),
    }
}

fn policy_type(policy: &serde_json::Value) -> Option<&str> {
    policy.get("type").and_then(serde_json::Value::as_str)
}

/// The connect + initialize handshake + the posture read + `turn/start`.
/// Split out so [`deliver_via_codex_daemon`] can wrap it in a total timeout.
///
/// The writable-roots grant rides the TURN, never a client `-c` flag:
/// `thread/read` names the thread's cwd, `thread/resume` reads the posture the
/// server resolved, and only a `workspaceWrite` posture widens the roots -
/// this lane never narrows a thread. A failed read is NOT a delivery failure:
/// the turn still goes out, policy-less. Measured 2026-09-14 on codex 0.154.0:
/// resume on a loaded thread answers Ok carrying `sandbox`, and the rollout
/// does not grow. A rollout whose last turn ran full access re-asserts it
/// instead: the turn carries `{"type":"dangerFullAccess"}` and the probe is
/// skipped. The record of the thread's start decides before the rollout and the
/// server do: a bounded one gives its own policy, see [`ThreadRecord::own_policy`].
/// Without a record and a turn the server must say it, and the turn goes out
/// policy-less. The grant is the recorded roots plus the roots resolved from the
/// thread's cwd, never the sender's `FNO_WORKER_ADD_DIRS`.
#[allow(clippy::too_many_lines)]
async fn inject(
    sock: &Path,
    thread_id: &str,
    text: &str,
    cwd_hint: Option<&Path>,
    unanswered: &AtomicBool,
) -> Result<(), ReviewStartError> {
    let record = recorded_thread(thread_id)
        .await
        .map_err(ReviewStartError::Reason)?;
    if let Some((record, home)) = record
        .as_ref()
        .zip(crate::paths::AgentsHome::from_env_opt())
    {
        record.settled.report(&home);
    }
    let mut turn = last_rollout_turn(thread_id).await;
    turn.settle(record.as_ref())
        .map_err(ReviewStartError::Reason)?;
    let unconfirmed = record
        .as_ref()
        .filter(|r| r.full_access && turn.policy.is_none());
    let unknown = turn.unknown(record.as_ref());
    let mut fenced = turn.fenced || unknown.is_some();
    let own = record
        .as_ref()
        .filter(|_| !fenced)
        .and_then(|record| record.own_policy(turn.policy.as_ref()));
    let last = turn.policy;
    // The turn request below shadows `turn`, so the rollout's folder is
    // captured here for the load a dropped thread needs.
    let rollout_cwd = turn.cwd.clone();
    let (mut sink, mut stream) = connect_app_server(sock)
        .await
        .map_err(ReviewStartError::Reason)?;

    let mut policy = None;
    // What a fenced thread needs when the server holds it no longer.
    let mut unloaded = None;
    if let Some(row) = unconfirmed {
        confirm_full_access(&mut sink, &mut stream, thread_id, &row.name, cwd_hint)
            .await
            .map_err(ReviewStartError::Reason)?;
    } else if own.is_some() {
        policy = own;
    } else if last.as_ref().and_then(policy_type) == Some("dangerFullAccess") {
        policy = Some(json!({"type": "dangerFullAccess"}));
    } else if let Some(echo) = last
        .as_ref()
        .filter(|p| policy_type(p) != Some("workspaceWrite"))
    {
        policy = Some(echo.clone());
    } else {
        let (cwd, is_held) = cwd_and_held(&mut sink, &mut stream, thread_id, cwd_hint).await;
        // The server knows best whether the thread still has the profile. A
        // bare resume would load a thread the server dropped, so only a held
        // one is asked.
        if fenced && is_held {
            ask_profile(&mut sink, &mut stream, thread_id, unknown)
                .await
                .map_err(ReviewStartError::Reason)?;
        }
        if !cwd.is_empty() {
            let roots = if fenced {
                let had = crate::codex_profile::Open::recorded(last.as_ref());
                unloaded = Some((PathBuf::from(&cwd), had));
                Vec::new()
            } else {
                delivery_roots(record.as_ref(), Path::new(&cwd))
            };
            if !roots.is_empty() {
                // The rollout answers the posture; the probe is the fallback
                // when no rollout resolves. It reports the thread-START
                // posture, never the last turn's.
                let sandbox = match last {
                    Some(sandbox) => Some(sandbox),
                    None => {
                        // The probe can load a dropped thread, so an unheld
                        // one carries the worker config under the same rule
                        // the load does. A held thread is loaded already, and
                        // keeps the frame it was loaded with.
                        let probe_config = if is_held {
                            None
                        } else {
                            worker_load_config(record.as_ref(), None, Path::new(&cwd))
                                .await
                                .map_err(ReviewStartError::Reason)?
                        };
                        round_trip(
                            &mut sink,
                            &mut stream,
                            THREAD_RESUME_ID,
                            thread_resume_probe_json(
                                THREAD_RESUME_ID,
                                thread_id,
                                probe_config.as_ref(),
                            ),
                        )
                        .await
                        .ok()
                        .and_then(|raw| {
                            fenced = is_held && crate::codex_profile::reply_is_fenced(&raw);
                            crate::codex_thread::parse_resolved_sandbox(&raw)
                        })
                    }
                };
                // This lane never narrows: only a workspaceWrite posture is
                // widened. A dangerFullAccess or readOnly probe answer goes
                // policy-less, which leaves the thread on whatever the server
                // already had.
                if let Some(sandbox) =
                    sandbox.filter(|s| !fenced && policy_type(s) == Some("workspaceWrite"))
                {
                    policy = Some(crate::codex_thread::sandbox_policy_with_roots(
                        &sandbox, &roots,
                    ));
                }
            }
        }
    }

    let turn = turn_start_request_json_with_policy(TURN_START_ID, thread_id, text, policy.as_ref());
    match start_turn(&mut sink, &mut stream, &turn, unanswered).await {
        Err(ReviewStartError::Reason("thread-not-loaded")) => {
            // Only an explicit rejection permits replay; an unacked turn may
            // already be running.
            // The folder comes off `unloaded` before the match moves it.
            let unloaded_folder = unloaded.as_ref().map(|(cwd, _)| cwd.clone());
            let saved = match unloaded {
                Some((cwd, had)) => Some(
                    profile_config(record.clone(), cwd, had)
                        .await
                        .map_err(ReviewStartError::Reason)?,
                ),
                None => None,
            };
            // The load builds its config against the row's folder, else the
            // rollout's, else the turn's.
            let cwd = record
                .as_ref()
                .map(|record| PathBuf::from(record.settled.row.cwd.as_str()))
                .filter(|cwd| !cwd.as_os_str().is_empty())
                .or(unloaded_folder)
                .or_else(|| rollout_cwd.clone().map(PathBuf::from))
                .unwrap_or_default();
            let config = worker_load_config(record.as_ref(), saved.as_ref(), &cwd)
                .await
                .map_err(ReviewStartError::Reason)?;
            load_dropped_thread(
                &mut sink,
                &mut stream,
                thread_id,
                config.as_ref(),
                saved.is_some(),
            )
            .await?;
            start_turn(&mut sink, &mut stream, &turn, unanswered).await
        }
        result => result,
    }
}

/// The thread's folder, and whether the server holds it. A seed turn brings the
/// spawner's own cwd: a fresh no-turn thread is where thread/read is least
/// certain, and the spawner knows the cwd it launched the TUI with.
async fn cwd_and_held(
    sink: &mut AppServerSink,
    stream: &mut AppServerStream,
    thread_id: &str,
    cwd_hint: Option<&Path>,
) -> (String, bool) {
    if let Some(hint) = cwd_hint {
        return (hint.to_string_lossy().into_owned(), true);
    }
    let frame = thread_read_request_json(THREAD_READ_ID, thread_id);
    match round_trip(sink, stream, THREAD_READ_ID, frame).await {
        Ok(raw) => (
            parse_thread_read_cwd(&raw).unwrap_or_default(),
            thread_status_held(&raw).unwrap_or(false),
        ),
        Err(_) => (String::new(), false),
    }
}

/// Have the server load a thread it dropped. `config` is the load's own
/// config: a worker thread's worker config, or the saved profile a fenced
/// thread loads under. `expects_profile` holds for a thread loaded under the
/// bounded profile, whose reply must come back fenced. Resume metadata avoids
/// the history frame cap.
async fn load_dropped_thread(
    sink: &mut AppServerSink,
    stream: &mut AppServerStream,
    thread_id: &str,
    config: Option<&serde_json::Map<String, serde_json::Value>>,
    expects_profile: bool,
) -> Result<(), ReviewStartError> {
    let frame = thread_resume_probe_json(THREAD_RESUME_ID, thread_id, config);
    let raw = round_trip(sink, stream, THREAD_RESUME_ID, frame)
        .await
        .map_err(ReviewStartError::Reason)?;
    let (confirmed, _) =
        crate::codex_thread::parse_thread_start_response(&raw).map_err(|error| match error {
            crate::codex_thread::ThreadStartError::Server(message) => {
                ReviewStartError::Server(message)
            }
            _ => ReviewStartError::Reason("unexpected-response"),
        })?;
    if confirmed != thread_id {
        return Err(ReviewStartError::Reason("thread-resume-mismatch"));
    }
    if expects_profile && !crate::codex_profile::reply_is_fenced(&raw) {
        return Err(ReviewStartError::Reason(NO_PROFILE));
    }
    Ok(())
}

/// `unanswered` holds from the send to the answer, for a caller whose time runs
/// out in between.
async fn start_turn(
    sink: &mut AppServerSink,
    stream: &mut AppServerStream,
    turn: &str,
    unanswered: &AtomicBool,
) -> Result<(), ReviewStartError> {
    unanswered.store(true, Ordering::Relaxed);
    sink.send(Message::Text(turn.to_string().into()))
        .await
        .map_err(|_| ReviewStartError::Reason("io-error"))?;
    // Once sent, a missing acknowledgment never authorizes another turn.
    let raw = read_until_id(stream, &json!(TURN_START_ID))
        .await
        .map_err(|_| ReviewStartError::Reason(TURN_UNACKED))?;
    unanswered.store(false, Ordering::Relaxed);
    classify_turn_start_response(&raw)
}

/// Every thread the managed app-server has loaded, for a synchronous caller.
/// A server that does not answer in time, or a list cut short, is an `Err`.
/// Runs on its own thread so a caller inside a runtime can ask too.
pub(crate) fn loaded_thread_ids_blocking() -> Result<Vec<String>, &'static str> {
    let sock = CodexDaemonAdapter::from_environment().control_socket();
    let ask = move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| "io-error")?;
        runtime.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(3), discover(&sock))
                .await
                .map_err(|_| "no-answer")?
        })
    };
    std::thread::spawn(ask)
        .join()
        .map_err(|_| "io-error")?
        .map(|threads| threads.into_iter().map(|t| t.session_id).collect())
}

async fn discover(sock: &Path) -> Result<Vec<LoadedThread>, &'static str> {
    let (mut sink, mut stream) = connect_app_server(sock).await?;

    let mut ids = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut seen_cursors = HashSet::new();
    let mut cursor: Option<String> = None;
    let mut request_id = 2_u64;
    let mut complete = false;
    for _ in 0..MAX_LOADED_PAGES {
        sink.send(Message::Text(
            loaded_list_request_json(request_id, cursor.as_deref()).into(),
        ))
        .await
        .map_err(|_| "io-error")?;
        let raw = read_until_id(&mut stream, &serde_json::json!(request_id)).await?;
        let (page, next_cursor) = parse_loaded_list_response(&raw)?;
        for id in page {
            if seen_ids.insert(id.clone()) {
                ids.push(id);
            }
        }
        request_id += 1;
        match next_cursor {
            None => {
                complete = true;
                break;
            }
            Some(next) if seen_cursors.insert(next.clone()) => cursor = Some(next),
            Some(_) => return Err("rpc-error"),
        }
    }
    if !complete {
        return Err("rpc-error");
    }

    let mut threads = Vec::with_capacity(ids.len());
    for session_id in ids {
        sink.send(Message::Text(
            thread_read_request_json(request_id, &session_id).into(),
        ))
        .await
        .map_err(|_| "io-error")?;
        let cwd = match read_until_id(&mut stream, &serde_json::json!(request_id)).await {
            Ok(raw) => parse_thread_read_cwd(&raw).unwrap_or_default(),
            Err(_) => String::new(),
        };
        request_id += 1;
        threads.push(LoadedThread { session_id, cwd });
    }
    Ok(threads)
}

/// A frame the server started: a notification, or a request that awaits OUR
/// response. Server request ids are small integers of the server's own, so an
/// `id` alone never says whose request a frame belongs to.
pub(crate) fn is_server_message(frame: &serde_json::Value) -> bool {
    frame.pointer("/method").is_some()
}

/// The response to fno's own request `id`.
pub(crate) fn is_response_to(frame: &serde_json::Value, id: &serde_json::Value) -> bool {
    !is_server_message(frame) && frame.pointer("/id") == Some(id)
}

/// Read Text frames until the response whose `id` equals `want`, returning its raw text.
/// Skips server messages and frames for other ids; ignores non-Text
/// frames. Bounded by [`MAX_FRAMES`]; a read error / closed stream is `"io-error"`.
pub(crate) async fn read_until_id<S>(
    stream: &mut S,
    want: &serde_json::Value,
) -> Result<String, &'static str>
where
    S: StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    for _ in 0..MAX_FRAMES {
        match stream.next().await {
            Some(Ok(Message::Text(t))) => {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&t) {
                    if is_response_to(&v, want) {
                        return Ok(t.to_string());
                    }
                }
            }
            Some(Ok(_)) => {} // non-Text frame (ping/binary/close-less); skip
            Some(Err(tokio_tungstenite::tungstenite::Error::Capacity(_))) => {
                return Err("app-server-response-over-cap");
            }
            Some(Err(_)) | None => return Err("io-error"),
        }
    }
    Err("io-error")
}

#[cfg(test)]
#[path = "codex_inject_tests.rs"]
mod tests;
