//! The serve-HTTP opencode worker lane : `spawn --harness opencode
//! --substrate bg` as a real, unattended, persistent provider.
//!
//! opencode hosts two unattended shapes before this module: the headless
//! one-shot (`opencode_ask::dispatch_opencode_once`, stateless, 600s cap) and
//! the PTY pane (attended; every pane capability bit is false, so autonomous
//! dispatch refuses). A worker needs a third shape: a session that outlives the
//! spawn call, runs long turns without an operator, and captures structured
//! output. `opencode serve` is that shape - the node's reframe from PTY pane to
//! HTTP API, verified against opencode v1.14.50 (live probes 2026-08-23):
//!
//! - `opencode serve --port 0 --print-logs` prints `listening on
//!   http://127.0.0.1:<port>`. fno writes no permission config into it on
//!   any contract: the serve reads the user's own opencode config, so the
//!   user's grants bind (an `OPENCODE_CONFIG` allow-all landed last in the
//!   merged map and beat the user's denies; measured 2026-11-11).
//! - `POST /session?directory=<abs>` mints a session bound to that directory,
//!   so ONE shared serve hosts workers across worktrees (a payload `directory`
//!   field is ignored - only the query param binds; probed both ways). The
//!   1.x create body carries the session rules: `question`, `plan_enter` and
//!   `plan_exit` deny (no person answers them), and `external_directory`
//!   allow for the worktree and every `FNO_WORKER_ADD_DIRS` root (the
//!   state-root grant: opencode has no additive dir flag, `--dir` SETS cwd).
//! - Each 1.x turn runs under the worker lane (`fno agent internal runtime
//!   worker --opencode-turn`)
//!   (`opencode_turn.rs`): it sends the turn over HTTP and answers each
//!   permission ask through the fnod ladder (`thread_permission.rs`) until
//!   the session goes idle. Structured capture is the serve's own message
//!   readback (`GET /session/:id/message`), never scraped from a pane or pipe.
//!
//! Serve sessions land in the same global store as every other opencode
//! session, so the existing reachability probe (`opencode_reachable_with`)
//! covers serve rows unchanged.
//!
//! opencode 2.x replaced every route above with an `/api/*` set and dropped
//! `run --attach` and `run --command`. The boot records the contract it
//! classified, and `opencode_serve_api.rs` holds the per-contract routes and
//! envelopes. On 2.x the launch and every steer go over HTTP: `POST
//! /api/session` mints the session with the same worker rules in the 2.x
//! `permissions` shape, and `POST /prompt` or `/command` starts each turn.
//! The turn driver then runs answer-only: it reads asks from `GET
//! /api/session/:id/permission`, replies through `/reply`, and reads idle
//! from the session's `time.busy` / `time.idle` stamps (measured on 2.2.2).

use crate::harness::Harness;
use crate::pid::Pid;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[path = "opencode_serve_api.rs"]
mod api;
pub use api::{ServeError, ServeMessage};

use crate::claude_ask::{emit_event, validate_spawn_inputs};
use crate::opencode_ask::{
    apply_opencode_variant, require_qualified_model, AskOutcome, OPENCODE_DEFAULT_MODEL,
};
use crate::opencode_install::OpencodeContract;
use crate::opencode_permission::LaneError;
use crate::paths::AgentsHome;
use crate::spawn::name_collision::{self as spawn_collision, Resolution};
use crate::state::load_registry;

/// Everything the spawn needs from a live serve: the loopback base URL, the
/// auth token the serve was booted with, and the pid (with its start time, so
/// a displaced-serve reap can never SIGTERM a recycled pid).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServeHandle {
    pub base_url: String,
    pub token: String,
    pub pid: u32,
    pub pid_start: Option<u64>,
    /// The HTTP contract the serve speaks, recorded at boot. A state file
    /// written before the field existed came from a 1.x boot: no 2.x serve
    /// ever passed the 1.x health gate.
    pub contract: OpencodeContract,
}

/// The state-file spelling of a contract.
fn contract_from_record(record: &serde_json::Value) -> OpencodeContract {
    match record.get("api").and_then(|value| value.as_str()) {
        Some("2.x") => OpencodeContract::V2,
        _ => OpencodeContract::V1,
    }
}

/// The recorded serve as a handle, without probing it. `Err` names what the
/// state file lacks.
fn recorded_serve(home: &AgentsHome) -> Result<ServeHandle, ServeError> {
    let raw = std::fs::read_to_string(serve_state_path(home))
        .map_err(|e| ServeError::State(format!("serve state unreadable: {e}")))?;
    let state: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|e| ServeError::State(format!("serve state parse: {e}")))?;
    let field = |key: &str| {
        state
            .get(key)
            .and_then(|value| value.as_str())
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .ok_or_else(|| ServeError::State(format!("serve state has no {key}")))
    };
    Ok(ServeHandle {
        base_url: field("base_url")?,
        token: field("token")?,
        pid: state.get("pid").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
        pid_start: state
            .get("pid_start")
            .and_then(|v| v.as_u64())
            .filter(|start| *start > 0),
        contract: contract_from_record(&state),
    })
}

/// Budgets: how long to wait for a fresh serve to print its port, and the
/// per-call HTTP timeouts. A serve boot is a node CLI start (~1-2s idle) that
/// reached a healthy port at ~40s wall on a machine pinned at 98.9% CPU, so
/// 60s absorbs a loaded host while a wedged binary still fails fast enough.
const SERVE_BOOT_BUDGET: Duration = Duration::from_secs(60);
const HTTP_CALL_TIMEOUT: Duration = Duration::from_secs(10);
const HEALTH_TIMEOUT: Duration = Duration::from_secs(3);
const STEER_POLL_INTERVAL: Duration = Duration::from_millis(250);

// ===========================================================================
// Minimal HTTP/1.1 client (loopback, `Connection: close`)
// ===========================================================================

/// One request/response exchange against the serve. Blocking, std-only: the
/// serve is always 127.0.0.1, every call here is short (create / merge /
/// health), and the fno-agent spawn path is synchronous - a full HTTP stack
/// would be a dependency bought for nothing. `auth_token` rides every request
/// as Basic auth: the serve is booted with `OPENCODE_SERVER_PASSWORD`, so a
/// loopback listener that answers permission replies is not reachable by
/// arbitrary local processes.
pub(crate) fn http_json(
    base_url: &str,
    method: &str,
    path_and_query: &str,
    body: Option<&serde_json::Value>,
    auth_token: Option<&str>,
    timeout: Duration,
) -> Result<(u16, String), String> {
    let after_scheme = base_url
        .strip_prefix("http://")
        .ok_or_else(|| format!("serve base url {base_url:?} is not http:// loopback"))?;
    let authority = after_scheme.trim_end_matches('/');
    // Every resolved address, as TcpStream::connect tries them: `localhost`
    // can resolve ::1 first while the server binds 127.0.0.1.
    let mut last = format!("resolve {authority}: no address");
    let mut stream = None;
    for addr in std::net::ToSocketAddrs::to_socket_addrs(authority)
        .map_err(|e| format!("resolve {authority}: {e}"))?
    {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(e) => last = format!("connect {authority}: {e}"),
        }
    }
    let mut stream = stream.ok_or(last)?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|e| format!("read timeout: {e}"))?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|e| format!("write timeout: {e}"))?;
    let body_bytes = body.map(|v| v.to_string()).unwrap_or_default();
    let auth_header = auth_token
        .map(|t| {
            use base64::Engine as _;
            let encoded = base64::engine::general_purpose::STANDARD.encode(format!("opencode:{t}"));
            format!("Authorization: Basic {encoded}\r\n")
        })
        .unwrap_or_default();
    let request = format!(
        "{method} {path_and_query} HTTP/1.1\r\nHost: {authority}\r\nAccept: application/json\r\nContent-Type: application/json\r\n{auth_header}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body_bytes.len(),
    );
    stream
        .write_all(request.as_bytes())
        .and_then(|_| stream.write_all(body_bytes.as_bytes()))
        .map_err(|e| format!("write to {authority}: {e}"))?;
    let mut raw = Vec::new();
    // Connection: close means EOF terminates the body; read_to_end is the
    // whole story for every response shape this server produces.
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("read from {authority}: {e}"))?;
    let text = String::from_utf8_lossy(&raw);
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| format!("malformed status line from {authority}"))?;
    let body_out = text
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .unwrap_or_default();
    Ok((status, body_out))
}

/// One health read on the contract's own route: the reported version when
/// healthy (1.x `GET /global/health` `{healthy:true}`, 2.x `GET /api/info`
/// answering 200), else `None`.
fn probe_health(
    base_url: &str,
    token: &str,
    contract: OpencodeContract,
    timeout: Duration,
) -> Option<String> {
    let (status, body) = http_json(
        base_url,
        "GET",
        api::health_path(contract),
        None,
        Some(token),
        timeout,
    )
    .ok()?;
    api::healthy_version(contract, status, &body)
}

/// The contract's health read, held to a live serve. Reused as the gate for a
/// recorded serve, so a single answer never decides a live serve is dead: a
/// busy node event loop can miss one 3s probe while workers run turns, and
/// the unhealthy branch SIGTERMs the serve (killing every worker session on
/// it). Three attempts, 1s apart - slow answers survive, dead ones do not.
/// The route set a freshly booted serve answers, or `None` while it answers
/// neither. A 2.x binary gets the 2.x routes. Early 2.x serves still answered
/// the 1.x set (a recorded run on 2.0.19 and 2.2.2 worked over it), so a 2.x
/// binary that answers only `/global/health` keeps the 1.x path it ran on.
fn boot_routes(
    base_url: &str,
    token: &str,
    contract: OpencodeContract,
) -> Option<OpencodeContract> {
    if serve_healthy(base_url, token, contract) {
        return Some(contract);
    }
    (contract == OpencodeContract::V2
        && probe_health(base_url, token, OpencodeContract::V1, HEALTH_TIMEOUT).is_some())
    .then_some(OpencodeContract::V1)
}

fn serve_healthy(base_url: &str, token: &str, contract: OpencodeContract) -> bool {
    for attempt in 0..3 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_secs(1));
        }
        if probe_health(base_url, token, contract, HEALTH_TIMEOUT).is_some() {
            return true;
        }
    }
    false
}

// ===========================================================================
// Serve lifecycle
// ===========================================================================

fn serve_state_path(home: &AgentsHome) -> std::path::PathBuf {
    home.root().join("opencode-serve.json")
}

fn serve_log_path(home: &AgentsHome) -> std::path::PathBuf {
    home.root()
        .join("agents")
        .join("logs")
        .join("opencode-serve.log")
}

/// 32 hex chars from /dev/urandom - the per-serve Basic-auth password. No
/// rand crate; the OS CSPRNG is one read_exact away and the token never needs
/// reproduction.
fn new_serve_token() -> Result<String, String> {
    use std::io::Read;
    let mut f = std::fs::File::open("/dev/urandom").map_err(|e| format!("open urandom: {e}"))?;
    let mut buf = [0u8; 16];
    f.read_exact(&mut buf)
        .map_err(|e| format!("read urandom: {e}"))?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// Extract the port from a serve log line (`opencode server listening on
/// http://127.0.0.1:59971`, measured shape). Free function so tests feed
/// canned logs; manual scan because the one pattern does not buy a regex
/// dependency this module otherwise avoids.
/// 2.x prints `server listening on <url>` with the url from the runtime's own
/// address formatter, so the host is read past, not pinned.
fn serve_port_from_log(text: &str) -> Option<u16> {
    let marker = "listening on http://";
    let idx = text.rfind(marker)?;
    let authority = text[idx + marker.len()..]
        .split(|c: char| c.is_whitespace() || c == '/')
        .next()?;
    let (_, port) = authority.rsplit_once(':')?;
    port.parse().ok()
}

/// Ensure a shared serve is up and return its handle. Reuses the recorded
/// instance when it answers `/global/health`; otherwise writes the generated
/// config, boots a NEW serve detached (its own session via setsid, so it
/// outlives this client process - the worker turns continue on it after the
/// spawn returns), tails the boot log for the port, and records the state
/// file. One serve per agents-home, shared across every opencode worker on
/// the machine; it is idle-cheap between turns.
///
/// The whole check-or-boot runs under an flock on a sidecar lock file, so two
/// concurrent spawns can never both boot a replacement and leave the loser's
/// serve running orphaned; a displaced unhealthy serve (recorded pid that no
/// longer answers health) is SIGTERMed before the replacement boots.
pub fn ensure_serve(home: &AgentsHome) -> Result<ServeHandle, String> {
    ensure_serve_in(home, None).map_err(String::from)
}

/// [`ensure_serve`] for a dispatch that knows its project: a fresh boot
/// carries every server declared for `cwd` as a provider.
pub fn ensure_serve_for(home: &AgentsHome, cwd: &Path) -> Result<ServeHandle, ServeError> {
    ensure_serve_in(home, Some(cwd))
}

fn ensure_serve_in(home: &AgentsHome, cwd: Option<&Path>) -> Result<ServeHandle, ServeError> {
    let mut adapter = OpenCodeDaemonAdapter::new(home);
    adapter.cwd = cwd.map(Path::to_path_buf);
    let result = crate::harness_daemon::ensure_harness_daemon(&adapter)
        .map_err(|error| error.to_string())?;
    let record = &result.state.raw;
    Ok(ServeHandle {
        base_url: record
            .get("base_url")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string(),
        token: record
            .get("token")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string(),
        pid: result.state.pid.unwrap_or_default(),
        pid_start: result.state.process_start_time,
        contract: contract_from_record(record),
    })
}

/// The declared-server names the recorded serve was booted with.
fn recorded_providers(home: &AgentsHome) -> Vec<String> {
    #[derive(serde::Deserialize)]
    struct Recorded {
        #[serde(default)]
        providers: Vec<String>,
    }
    std::fs::read_to_string(serve_state_path(home))
        .ok()
        .and_then(|raw| serde_json::from_str::<Recorded>(&raw).ok())
        .map(|recorded| recorded.providers)
        .unwrap_or_default()
}

/// How many directories hold a session the serve reports busy, or that the
/// serve could not answer for. opencode keeps status per directory, so the
/// read asks once per directory fno has an opencode worker in, plus `cwd`.
/// An unanswered read counts as live: a restart must never guess.
fn live_session_dirs(serve: &ServeHandle, registry: &crate::state::Registry, cwd: &Path) -> usize {
    let mut dirs: std::collections::BTreeSet<String> = registry
        .entries
        .iter()
        .filter(|entry| entry.harness.as_deref() == Some("opencode"))
        .map(|entry| entry.cwd.clone())
        .filter(|dir| !dir.is_empty())
        .collect();
    dirs.insert(cwd.to_string_lossy().into_owned());
    dirs.iter()
        .filter(|dir| {
            let path = format!(
                "/session/status?directory={}",
                crate::opencode_permission::encode_query_path(dir)
            );
            match http_json(
                &serve.base_url,
                "GET",
                &path,
                None,
                Some(&serve.token),
                HEALTH_TIMEOUT,
            ) {
                Ok((200, body)) => status_body_is_live(&body),
                _ => true,
            }
        })
        .count()
}

/// The status body lists a session only while it works (`busy`, `retry`).
/// A type this code does not know, and a body it cannot read, count as live.
fn status_body_is_live(body: &str) -> bool {
    #[derive(serde::Deserialize)]
    struct SessionStatus {
        #[serde(rename = "type", default)]
        kind: Option<String>,
    }
    serde_json::from_str::<std::collections::HashMap<String, SessionStatus>>(body)
        .map(|sessions| sessions.values().any(|s| s.kind.as_deref() != Some("idle")))
        .unwrap_or(true)
}

/// The shared serve for a dispatch whose model may sit on a declared local
/// server. The serve's provider config is fixed when it boots, so a server
/// declared after that needs a restart. A restart ends every session on the
/// serve, so it happens only when none is live; otherwise the spawn refuses
/// and names the way out. A provider the serve already carries never
/// restarts it, whatever else changed.
fn ensure_serve_with_provider(
    home: &AgentsHome,
    cwd: &Path,
    model: Option<&str>,
    registry: &crate::state::Registry,
) -> Result<ServeHandle, ServeError> {
    let serve = ensure_serve_for(home, cwd)?;
    let Some(model) = model.filter(|m| !m.is_empty()) else {
        return Ok(serve);
    };
    let local = crate::opencode_local::resolve(
        cwd,
        model,
        crate::opencode_local::native_provider_ids().as_ref(),
        &|k| std::env::var(k).ok(),
    )
    .map_err(|e| e.to_string())?;
    let Some(local) = local else {
        return Ok(serve);
    };
    if recorded_providers(home).contains(&local.provider) {
        return Ok(serve);
    }
    let live = live_session_dirs(&serve, registry, cwd);
    if live > 0 {
        return Err(ServeError::Transport(format!(
            "the shared opencode serve was booted without the declared server {:?}, and \
             {live} director{} still hold live sessions on it; a restart would end them. \
             Wait for those workers to finish, then spawn again (the serve restarts when it \
             is idle), or run `fno restart`",
            local.provider,
            if live == 1 { "y" } else { "ies" },
        )));
    }
    stop_recorded_serve(home, &serve)?;
    let fresh = ensure_serve_for(home, cwd)?;
    if recorded_providers(home).contains(&local.provider) {
        Ok(fresh)
    } else {
        Err(ServeError::Transport(format!(
            "the opencode serve restarted but carries no provider {:?}; declare it with an \
             openai endpoint and at least one model under model_routing.providers",
            local.provider
        )))
    }
}

/// Stop the recorded serve (only when its pid and start time still match)
/// and clear its state so the next ensure boots a fresh one.
fn stop_recorded_serve(home: &AgentsHome, serve: &ServeHandle) -> Result<(), ServeError> {
    if serve.pid > 0 && crate::daemon::pid_is_ours(serve.pid, serve.pid_start) {
        if let Some(pid) = Pid::new(serve.pid) {
            pid.signal_group(libc::SIGTERM);
        }
        for _ in 0..40 {
            if !crate::daemon::pid_is_ours(serve.pid, serve.pid_start) {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        if crate::daemon::pid_is_ours(serve.pid, serve.pid_start) {
            return Err(ServeError::Transport(format!(
                "the opencode serve (pid {}) did not stop within 10s; run `fno restart`",
                serve.pid
            )));
        }
    }
    match std::fs::remove_file(serve_state_path(home)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(ServeError::State(format!("clear serve state: {e}"))),
    }
}

struct OpenCodeDaemonAdapter<'a> {
    home: &'a AgentsHome,
    state_path: PathBuf,
    lock_path: PathBuf,
    /// The project whose declared servers a fresh boot carries. `None` reads
    /// the process cwd.
    cwd: Option<PathBuf>,
}

impl<'a> OpenCodeDaemonAdapter<'a> {
    fn new(home: &'a AgentsHome) -> Self {
        Self {
            home,
            state_path: serve_state_path(home),
            lock_path: home.root().join("opencode-serve.lock"),
            cwd: None,
        }
    }
}

impl crate::harness_daemon::HarnessDaemonAdapter for OpenCodeDaemonAdapter<'_> {
    fn harness(&self) -> &str {
        "opencode"
    }

    fn state_path(&self) -> &Path {
        &self.state_path
    }

    fn lock_path(&self) -> &Path {
        &self.lock_path
    }

    fn parse_state(&self, raw: &str) -> Result<crate::harness_daemon::DaemonState, String> {
        let value: serde_json::Value =
            serde_json::from_str(raw).map_err(|error| error.to_string())?;
        let token = value
            .get("token")
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        let base_url = value
            .get("base_url")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string();
        let pid = value
            .get("pid")
            .and_then(|value| value.as_u64())
            .filter(|pid| *pid > 0)
            .map(|pid| pid as u32);
        let pid_start = value
            .get("pid_start")
            .and_then(|value| value.as_u64())
            .filter(|start| *start > 0);
        let endpoint = if base_url.is_empty() {
            "unresolved://opencode".to_string()
        } else {
            base_url
        };
        let incarnation = match (pid, pid_start) {
            (Some(pid), Some(start)) => format!("{pid}:{start}"),
            _ if !token.is_empty() && endpoint != "unresolved://opencode" => endpoint.clone(),
            _ => "opencode-unresolved".to_string(),
        };
        crate::harness_daemon::DaemonState::with_optional_process_identity(
            value,
            pid,
            pid_start,
            endpoint,
            incarnation,
        )
    }

    fn is_healthy(&self, state: &crate::harness_daemon::DaemonState) -> bool {
        let token = state
            .raw
            .get("token")
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        !token.is_empty()
            && state.endpoint != "unresolved://opencode"
            && serve_healthy(&state.endpoint, token, contract_from_record(&state.raw))
    }

    fn boot(&self) -> Result<crate::harness_daemon::DaemonState, String> {
        let (contract, _) = crate::opencode_install::classify_contract("opencode");
        // Fresh token per serve: Basic-auth material for every request (the serve
        // is booted with OPENCODE_SERVER_PASSWORD), generated from /dev/urandom.
        let token = new_serve_token()?;
        let log_path = serve_log_path(self.home);
        if let Some(parent) = log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // TRUNCATE, not append: the boot loop below scans this file for the
        // serving port, and a previous boot's `listening on` line would win
        // rfind while the new serve is still starting - recording the OLD url
        // with the NEW pid. Truncating also bounds the file per boot.
        let log = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&log_path)
            .map_err(|e| format!("open serve log {:?}: {e}", log_path))?;
        let log_err = log
            .try_clone()
            .map_err(|e| format!("clone serve log handle: {e}"))?;
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};
        let mut cmd = Command::new("opencode");
        // 2.x made `--print-logs` a root flag, and its listen line goes to
        // stdout without it, so the 2.x boot carries the serve flags only.
        match contract {
            OpencodeContract::V1 => cmd.args(["serve", "--port", "0", "--print-logs"]),
            OpencodeContract::V2 => cmd.args(["serve", "--port", "0"]),
        };
        // 2.x reads OPENCODE_PASSWORD first and falls back to the 1.x name,
        // so an inherited OPENCODE_PASSWORD would beat the token: set both.
        // An inherited OPENCODE_CONFIG would put a foreign rule set over the
        // user's own, so the serve boots without one.
        // The declared local servers ride the boot env: the serve's provider
        // config is fixed when it starts. Each key rides its own env name and
        // the document holds only `{env:NAME}`. An inherited document is
        // dropped for the same reason `OPENCODE_CONFIG` is.
        let boot_cwd = self
            .cwd
            .clone()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();
        let providers =
            crate::opencode_local::boot_providers(&boot_cwd, &|k| std::env::var(k).ok());
        cmd.env_remove("OPENCODE_CONFIG_CONTENT");
        if let Some(boot) = &providers {
            cmd.env("OPENCODE_CONFIG_CONTENT", &boot.document);
            for (key_env, key) in &boot.keys {
                cmd.env(key_env, key);
            }
        }
        cmd.env_remove("OPENCODE_CONFIG")
            .env("OPENCODE_SERVER_PASSWORD", &token)
            .env("OPENCODE_PASSWORD", &token)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(log_err));
        // The serve is shared and long-lived: its plugin reports every later
        // session, so the booting session's identity must not ride into it.
        // With none, the plugin claims by session title.
        crate::claims::scrub_identity_env(&mut cmd);
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        let child = cmd
            .spawn()
            .map_err(|e| format!("spawn opencode serve: {e}"))?;
        let pid = child.id();
        // Leak the handle on purpose: the serve must outlive this process. The
        // detach is real (setsid + no wait); dropping the Rust handle only stops
        // reaping, which is the point.
        std::mem::forget(child);
        crate::orphan_reap::release_child(pid);
        let pid_start = crate::daemon::process_start_time(pid);

        let deadline = std::time::Instant::now() + SERVE_BOOT_BUDGET;
        loop {
            std::thread::sleep(Duration::from_millis(250));
            if let Ok(log_text) = std::fs::read_to_string(&log_path) {
                if let Some(port) = serve_port_from_log(&log_text) {
                    let base_url = format!("http://127.0.0.1:{port}");
                    if let Some(api) = boot_routes(&base_url, &token, contract) {
                        let record = serde_json::json!({
                            "base_url": base_url,
                            "port": port,
                            "pid": pid,
                            "pid_start": pid_start,
                            "token": token,
                            "api": api.label(),
                            "providers": providers.as_ref().map(|p| p.providers.clone()).unwrap_or_default(),
                        });
                        let incarnation = pid_start
                            .map(|start| format!("{pid}:{start}"))
                            .unwrap_or_else(|| base_url.clone());
                        return crate::harness_daemon::DaemonState::with_optional_process_identity(
                            record,
                            Some(pid),
                            pid_start,
                            base_url,
                            incarnation,
                        );
                    }
                }
            }
            if std::time::Instant::now() >= deadline {
                // The serve was setsid'd into its own group: without this kill
                // every boot timeout leaks one serve, and the next spawn boots
                // another beside it (measured: two orphans after two refusals).
                if let Some(pid) = Pid::new(pid) {
                    let _ = pid.signal_group(libc::SIGKILL);
                }
                return Err(format!(
                "opencode serve did not report a healthy port within {}s (log: {:?}, pid {pid})",
                SERVE_BOOT_BUDGET.as_secs(),
                log_path
            ));
            }
        }
    }
}

// ===========================================================================
// Spawn dispatch
// ===========================================================================

/// The session rules a worker session is created with. `question`,
/// `plan_enter` and `plan_exit` deny: no person answers them on a thread.
/// `external_directory` allows the worktree and each granted root, the
/// state-root grant both lanes owe (the user's own rules decide every
/// other call). 1.x spells a rule `{permission, pattern, action}`, 2.x
/// `{action, resource, effect}`.
fn session_rules(
    contract: OpencodeContract,
    cwd: &Path,
    state_dirs: &[String],
) -> serde_json::Value {
    let rule = |name: &str, pattern: &str, verdict: &str| match contract {
        OpencodeContract::V1 => {
            serde_json::json!({"permission": name, "pattern": pattern, "action": verdict})
        }
        OpencodeContract::V2 => {
            serde_json::json!({"action": name, "resource": pattern, "effect": verdict})
        }
    };
    let mut rules: Vec<serde_json::Value> = ["question", "plan_enter", "plan_exit"]
        .iter()
        .map(|name| rule(name, "*", "deny"))
        .collect();
    for pattern in external_directory_patterns(cwd, state_dirs) {
        rules.push(rule("external_directory", &pattern, "allow"));
    }
    serde_json::Value::Array(rules)
}

/// The external-directory pattern pair one grant expands to (`<dir>` then
/// `<dir>/*`), trailing slash trimmed. The serve lane spends these as
/// session rules and the pane arm as config rules, from one expansion, so
/// the two lanes cannot drift.
pub(crate) fn external_directory_patterns(cwd: &Path, state_dirs: &[String]) -> Vec<String> {
    let cwd = cwd.to_string_lossy().into_owned();
    std::iter::once(cwd)
        .chain(state_dirs.iter().cloned())
        .flat_map(|dir| {
            let dir = dir.trim_end_matches('/');
            [dir.to_string(), format!("{dir}/*")]
        })
        .collect()
}

/// `POST /session?directory=<cwd>` titled `name` with the worker rules;
/// returns the minted `ses_` id.
fn create_session(
    serve: &ServeHandle,
    cwd: &Path,
    name: &str,
    state_dirs: &[String],
) -> Result<String, ServeError> {
    let path = format!(
        "/session?directory={}",
        crate::opencode_permission::encode_query_path(&cwd.to_string_lossy())
    );
    let body = serde_json::json!({
        "title": name,
        "permission": session_rules(OpencodeContract::V1, cwd, state_dirs),
    });
    let (status, text) = http_json(
        &serve.base_url,
        "POST",
        &path,
        Some(&body),
        Some(&serve.token),
        HTTP_CALL_TIMEOUT,
    )?;
    if status != 200 {
        return Err(http_refusal("POST /session", status, &text));
    }
    #[derive(serde::Deserialize)]
    struct Created {
        id: String,
    }
    serde_json::from_str::<Created>(&text)
        .ok()
        .map(|c| c.id)
        .filter(|id| crate::provider::is_opencode_session_id(id))
        .ok_or(ServeError::Shape("POST /session minted no ses_ id"))
}

/// The turn driver image: the fno image, resolved the way the MCP
/// lazy-start resolves it.
fn driver_binary() -> Result<String, LaneError> {
    crate::mcp::client::worker_executable()
        .map(|p| p.to_string_lossy().into_owned())
        .ok_or(LaneError::NoDriver)
}

/// Start one detached turn driver (the worker lane: the fno image at the
/// nested `agent internal runtime worker --opencode-turn <spec>` argv)
/// for an existing serve session. Launch and steering both use this path, so
/// turn sending, ask answering and logging cannot drift between the two.
#[allow(clippy::too_many_arguments)]
fn spawn_turn_driver(
    home: &AgentsHome,
    serve: &ServeHandle,
    session_id: &str,
    message: &str,
    model: Option<&str>,
    cwd: &Path,
    log_path: &Path,
    driver_bin: &str,
    name: Option<&str>,
) -> Result<u32, String> {
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let spec = crate::opencode_turn::TurnSpec {
        base_url: serve.base_url.clone(),
        token: serve.token.clone(),
        session_id: session_id.to_string(),
        cwd: cwd.to_path_buf(),
        worker: name.map(str::to_string),
        message: message.to_string(),
        model: model.filter(|m| !m.is_empty()).map(str::to_string),
        events: home.events_jsonl(),
        v2: serve.contract == OpencodeContract::V2,
    };
    let dir = home.root().join("agents").join("turns");
    std::fs::create_dir_all(&dir).map_err(|e| format!("turn spec dir: {e}"))?;
    let spec_path = dir.join(format!("{session_id}-{}.json", crate::claims::now_ms()));
    // The spec carries the serve token: owner-only.
    std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(&spec_path)
        .and_then(|mut f| f.write_all(serde_json::to_string(&spec).unwrap_or_default().as_bytes()))
        .map_err(|e| format!("turn spec {}: {e}", spec_path.display()))?;
    let launch = crate::lane::LaneLaunch::for_image(
        std::path::PathBuf::from(driver_bin),
        crate::lane::Lane::Worker,
    );
    let mut turn_argv = vec![launch.image.to_string_lossy().into_owned()];
    turn_argv.extend(launch.lane_argv.iter().map(|s| s.to_string()));
    turn_argv.push("--opencode-turn".to_string());
    turn_argv.push(spec_path.to_string_lossy().into_owned());
    let argv = crate::spawn_gate::qos_wrap(cwd, turn_argv);
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    cmd.stdin(Stdio::null());
    let open_log = || {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_path)
    };
    if let (Ok(out), Ok(err)) = (open_log(), open_log()) {
        cmd.stdout(Stdio::from(out));
        cmd.stderr(Stdio::from(err));
    }
    cmd.current_dir(cwd);
    cmd.env("PWD", cwd);
    crate::claims::stamp_command_env(&mut cmd, name, "opencode", Some(session_id));
    crate::spawn::git_identity::stamp(&mut cmd);
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    cmd.spawn()
        .map(|child| {
            let pid = child.id();
            std::mem::forget(child);
            crate::orphan_reap::release_child(pid);
            pid
        })
        .map_err(|e| e.to_string())
}

/// The first passthrough token the serve lane cannot carry, else None. It
/// carries `--model M`, `--model=M` and `-m M`, nothing else.
pub fn uncarried_flag(tokens: &[String]) -> Option<&str> {
    let mut it = tokens.iter();
    while let Some(tok) = it.next() {
        if tok == "--model" || tok == "-m" {
            it.next();
        } else if !tok.starts_with("--model=") {
            return Some(tok);
        }
    }
    None
}

/// Orchestrate one `spawn --harness opencode --substrate bg`: validate,
/// fail-closed registry + collision check, ensure the shared serve, mint the
/// session with the worker rules, then launch the turn driver. The launch
/// record goes first and the row binds at the worker's session report.
/// Fire-and-forget by design: the turn runs on the serve; the driver only
/// sends it and answers its asks.
pub fn dispatch_opencode_serve(
    home: &AgentsHome,
    name: &str,
    message: &str,
    from_name: &str,
    cwd: &Path,
    model: Option<&str>,
    effort: Option<&str>,
    node: Option<&str>,
) -> AskOutcome {
    let driver = match driver_binary() {
        Ok(path) => path,
        Err(error) => return AskOutcome::err(error.to_string(), 13),
    };
    dispatch_opencode_serve_inner(
        home,
        name,
        message,
        from_name,
        cwd,
        model,
        effort,
        node,
        &crate::claude_ask::state_dirs_from_env(),
        &driver,
    )
}

/// The test seam: the writable-dir set and the writer binary are injected so
/// unit tests never mutate process-global env (the suite runs parallel in one
/// process; a set_var here races every other env-reading test).
#[allow(clippy::too_many_arguments)]
fn dispatch_opencode_serve_inner(
    home: &AgentsHome,
    name: &str,
    message: &str,
    from_name: &str,
    cwd: &Path,
    model: Option<&str>,
    effort: Option<&str>,
    node: Option<&str>,
    state_dirs: &[String],
    driver_bin: &str,
) -> AskOutcome {
    if let Err(msg) = validate_spawn_inputs(name, from_name) {
        return AskOutcome::err(msg, 2);
    }
    if let Err(msg) = require_qualified_model(model) {
        return AskOutcome::err(msg, 2);
    }
    let events = home.events_jsonl();

    let registry = match load_registry(&home.registry_json()) {
        Ok(r) => r,
        Err(e) => {
            emit_event(
                &events,
                "agent_ask_failed",
                &[
                    ("stage", "registry-read".into()),
                    ("name", name.into()),
                    ("provider", "opencode".into()),
                    ("error", e.to_string().into()),
                ],
            );
            return AskOutcome::err(format!("registry read failed: {e}"), 12);
        }
    };
    // The shared spare verdict: a name held only by an idle spare is
    // reclaimed (this lane's row binds at the worker's session report, so
    // nothing re-checks the name at a later write); every other holder
    // refuses with the shared line (holder pid + way out). The pidless
    // text is the shared line's form, whose quoting differs from this
    // gate's old Debug-format name; consumers match the "already exists"
    // substring, which both forms keep.
    match spawn_collision::resolve(home, &registry, name) {
        Resolution::Refuse(line) => return AskOutcome::err(line, 2),
        Resolution::Registry(line) => return AskOutcome::err(line, 12),
        _ => {}
    }

    if effort.is_some_and(str::is_empty) {
        return AskOutcome::err("--effort must be non-empty", 2);
    }

    // A provider that is neither declared nor opencode's own is a usage
    // error, refused before any serve boots, as the pane and one-shot do.
    if let Some(model) = model.filter(|m| !m.is_empty()) {
        if let Err(error) = crate::opencode_local::resolve(
            cwd,
            model,
            crate::opencode_local::native_provider_ids().as_ref(),
            &|k| std::env::var(k).ok(),
        ) {
            return AskOutcome::err(error.to_string(), 2);
        }
    }
    let serve = match ensure_serve_with_provider(home, cwd, model, &registry) {
        Ok(s) => s,
        Err(error) => {
            let msg = error.to_string();
            emit_event(
                &events,
                "agent_ask_failed",
                &[
                    ("stage", "opencode-serve".into()),
                    ("name", name.into()),
                    ("provider", "opencode".into()),
                    ("error", msg.clone().into()),
                ],
            );
            return AskOutcome::err(msg, 13);
        }
    };

    // fno mints the session (the title names it) and the turn runs on the
    // serve. The row binds at the worker's session report, the same posture
    // the claude native lane holds, so the launch record goes first and the
    // spawn-side registry write and birth emit stay gone.
    let effective_message = crate::provider::render_command_seed(
        if message.is_empty() { "hello" } else { message },
        "opencode",
    );
    let full_prompt = crate::opencode_ask::opencode_envelope(&effective_message, from_name);
    // The template's {model} hole is required, and the spawn door no longer
    // carries --model, so an unnamed model takes the lane default.
    let model_value = model
        .filter(|m| !m.is_empty())
        .unwrap_or(OPENCODE_DEFAULT_MODEL);
    // 1.x reads effort from its persisted model state; 2.x reads it only
    // from the session's model ref, which the HTTP launch carries.
    if let (OpencodeContract::V1, Some(effort)) = (serve.contract, effort) {
        if let Err(error) = apply_opencode_variant(model_value, effort) {
            return AskOutcome::err(error, 2);
        }
    }

    // The record first: the launch reservation and the parent edge the adopt
    // names the worker from, so a session that never reports still holds the
    // lane until its window lapses.
    let lineage = crate::spawn_lineage::ambient_lineage();
    if let Err(error) = crate::launch_record::write_record(
        home.root(),
        crate::launch_record::Launch {
            harness: "opencode".to_string(),
            resume: None,
            name: Some(name.to_string()),
            node: node.filter(|v| !v.is_empty()).map(str::to_string),
            slot: None,
            // The lane the cap counts: the model's vendor (zai-coding-plan/x
            // is zai), so provider_limits holds for opencode like any harness.
            provider: Some(
                crate::claude_adopt::opencode_model_vendor(model_value)
                    .unwrap_or_else(|| "opencode".to_string()),
            ),
            model: None,
            cwd: cwd.to_string_lossy().into_owned(),
        },
        lineage.session.as_deref().unwrap_or(""),
        lineage.harness.as_deref(),
        lineage.cwd.as_deref().unwrap_or(""),
        crate::claims::now_ms(),
    ) {
        return AskOutcome::err(format!("launch record: {error}"), 12);
    }

    let log_path = home
        .root()
        .join("agents")
        .join("logs")
        .join(format!("{name}.jsonl"));
    let session_id = match serve.contract {
        OpencodeContract::V1 => {
            let session_id = match create_session(&serve, cwd, name, state_dirs) {
                Ok(id) => id,
                Err(error) => {
                    emit_event(
                        &events,
                        "agent_ask_failed",
                        &[
                            ("stage", "opencode-session-create".into()),
                            ("name", name.into()),
                            ("provider", "opencode".into()),
                            ("error", error.to_string().into()),
                        ],
                    );
                    return AskOutcome::err(format!("opencode launch: {error}"), 13);
                }
            };
            session_id
        }
        OpencodeContract::V2 => {
            match launch_over_http(
                &serve,
                name,
                cwd,
                model_value,
                effort,
                &full_prompt,
                state_dirs,
            ) {
                Ok(session_id) => session_id,
                Err(error) => return AskOutcome::err(format!("opencode launch: {error}"), 2),
            }
        }
    };
    // The launcher reports the session itself: it holds the id and the
    // launch name right here. The plugin's own report (footnote.js) carries
    // no identifying field on 2.x, so it binds nothing on its own. A failed
    // report never fails the launch; the receipt names it instead.
    let session_report = report_launch_session(home, &session_id, name, cwd);
    // 1.x: the driver sends the turn. 2.x: the launch sent it, and the
    // driver answers its asks until the session goes idle.
    if let Err(error) = spawn_turn_driver(
        home,
        &serve,
        &session_id,
        &full_prompt,
        Some(model_value),
        cwd,
        &log_path,
        driver_bin,
        Some(name),
    ) {
        return AskOutcome::err(format!("opencode turn driver: {error}"), 2);
    }

    AskOutcome::ok_reply(
        serde_json::json!({
            "ok": true,
            "name": name,
            "serve_url": serve.base_url,
            "session_id": session_id,
            "short_id": "",
            // The receipt NAMES the posture instead of leaving it unnamed.
            "permission_posture": "user grants; fno answers asks (thread_permission)",
            "contract": serve.contract.label(),
            "durability": "daemon-owned",
            "incarnation": format!("{}:{}", serve.pid, serve.pid_start.unwrap_or_default()),
            "endpoint": serve.base_url,
            "log_path": log_path.to_string_lossy(),
            // The model the launch carries, and where it came from: a model
            // the caller typed, or the lane's own default.
            "model": model_value,
            "model_basis": if model.is_some_and(|m| !m.is_empty()) {
                "requested"
            } else {
                "lane-default"
            },
            "effort": effort,
            // The launcher's own report, never the plugin's: a failed
            // report never fails this launch, so the outcome rides here
            // instead of an error code.
            "binding": "session-report",
            "session_report": session_report,
        })
        .to_string(),
    )
}

/// Report the launch to the daemon from the launcher itself, by id and
/// launch name, on both contracts. opencode's own plugin also reports
/// `session.created`, but on 2.x it has no `sessionInfo` seam (footnote.js
/// `makeV2Io`), so its report carries neither `--agent-self` nor
/// `--launch-name` and binds no row.
///
/// This builds and sends the report directly, rather than through
/// `fno-agent report --kind session` (`run_session_report`): that transport
/// is written for the CHILD's own SessionStart hook, so inside it reads the
/// hook's OWN ambient facts - `CLAUDE_JOB_DIR`/`FNO_AGENT_SELF` name the
/// caller, not the opencode child; `pane_claim::ambient()` reads the
/// caller's own pane; stdin is read to its end. Called in-process from the
/// launcher, every one of those describes the wrong session. This call
/// carries only the launcher's own facts about the child: harness, session
/// id, name and cwd. No stdin, no environment, no pane.
///
/// Fire-and-forget: a failed report never fails a launch that already
/// started a real turn. The outcome is the actual delivery, not a blanket
/// "ok": `stored` (the daemon wrote or already held the row), `spooled` (no
/// daemon answered; the same capped spool the hook uses keeps the frame),
/// or `refused: <reason>` (the daemon answered but declined to store).
fn report_launch_session(home: &AgentsHome, session_id: &str, name: &str, cwd: &Path) -> String {
    let child = crate::launch_record::Child {
        harness: "opencode".to_string(),
        session_id: session_id.to_string(),
        cwd: cwd.to_string_lossy().into_owned(),
        name: Some(name.to_string()),
        started_at_ms: crate::claims::now_ms(),
        // The CHILD's own claude-bg job head - an opencode worker never has
        // one, and the launcher's (if any) is not this child's identity.
        job_short: None,
    };
    let record = crate::launch_record::claim_and_stamp(
        home.root(),
        &crate::backlog::settings::graph_path(),
        &child,
    );
    // The thread lane's own session: HTTP against a shared `opencode serve`,
    // never a pane. `native_substrate_word` cannot tell this from a
    // pane-hosted opencode TUI by harness name alone, so the launcher must
    // say so explicitly. `prepare_mint` honors this word only together with
    // the claimed record below, so a record-less report cannot claim it.
    let mut params = serde_json::json!({
        "harness": "opencode",
        "session_id": session_id,
        "agent_substrate": "thread",
    });
    if let (Some(record), Some(obj)) = (&record, params.as_object_mut()) {
        obj.insert(
            "launch_record".to_string(),
            serde_json::to_value(record).unwrap_or(serde_json::Value::Null),
        );
        obj.insert(
            "launch_child_name".to_string(),
            serde_json::Value::String(name.to_string()),
        );
    }
    let req = crate::protocol::Request::new(
        1,
        format!(
            "agent.{}",
            crate::eval::session_report::SESSION_REPORT_COMMAND
        ),
        params,
    );
    let home_owned = home.clone();
    let req_owned = req.clone();
    // Bounded the same way the hook's own report is: a daemon that is UP but
    // wedged or saturated answers `call_if_running` only after its own
    // 120s response deadline. A fire-and-forget launch report must not turn
    // that into a two-minute stall on every spawn; past `SEND_TIMEOUT` it
    // degrades to a spool, same as a daemon that never answered at all.
    let sent = crate::runtime::sync_future::run(async move {
        tokio::time::timeout(
            crate::eval::session_report::SEND_TIMEOUT,
            crate::client::call_if_running(&home_owned, &req_owned),
        )
        .await
    });
    // The daemon's own result shape: `stored` true, or `dropped` naming the
    // refusal reason. A typed read once, rather than probing loose fields.
    #[derive(serde::Deserialize)]
    struct ReportOutcome {
        stored: bool,
        #[serde(default)]
        dropped: Option<String>,
    }
    match sent {
        Some(Ok(Ok(resp))) => match resp.payload {
            crate::protocol::ResponsePayload::Ok(result) => {
                match serde_json::from_value::<ReportOutcome>(result) {
                    Ok(outcome) if outcome.stored => "stored".to_string(),
                    Ok(outcome) => {
                        format!(
                            "refused: {}",
                            outcome.dropped.as_deref().unwrap_or("unknown")
                        )
                    }
                    Err(_) => "refused: unreadable result".to_string(),
                }
            }
            crate::protocol::ResponsePayload::Err(e) => format!("refused: {}", e.message),
        },
        Some(Ok(Err(
            crate::client::ClientError::DaemonNotRunning
            | crate::client::ClientError::DaemonUnresponsive { .. },
        )))
        | Some(Err(_)) => {
            crate::eval::session_report::spool_request(home, &req);
            "spooled".to_string()
        }
        Some(Ok(Err(e))) => format!("refused: {e}"),
        None => "refused: runtime unavailable".to_string(),
    }
}

/// The 2.x launch: mint the session over HTTP (title = worker name, bound to
/// `cwd`, model ref carrying the effort as its variant), then start its first
/// turn. 2.x `run` lost `--attach` and `--command`, so no writer process can
/// carry a slash seed; the serve's own routes can. Returns the minted id.
fn launch_over_http(
    serve: &ServeHandle,
    name: &str,
    cwd: &Path,
    model: &str,
    effort: Option<&str>,
    prompt: &str,
    state_dirs: &[String],
) -> Result<String, ServeError> {
    let model_ref = api::model_ref(model, effort)?;
    let body = api::create_body(
        name,
        &cwd.to_string_lossy(),
        &model_ref,
        session_rules(OpencodeContract::V2, cwd, state_dirs),
    );
    let (status, text) = http_json(
        &serve.base_url,
        "POST",
        "/api/session",
        Some(&body),
        Some(&serve.token),
        HTTP_CALL_TIMEOUT,
    )?;
    if status != 200 {
        return Err(http_refusal("POST /api/session", status, &text));
    }
    let session = api::session_from_body(OpencodeContract::V2, &text)?;
    let session_id = api::session_id(&session)
        .filter(|id| crate::provider::is_opencode_session_id(id))
        .ok_or(ServeError::Shape("POST /api/session minted no ses_ id"))?;
    send_turn_v2(serve, &session_id, prompt)?;
    Ok(session_id)
}

/// Start one 2.x turn on an existing session. The answer is acceptance only;
/// delivery proof stays the readback's new message id.
fn send_turn_v2(serve: &ServeHandle, session_id: &str, message: &str) -> Result<(), ServeError> {
    let (path, body) = api::turn_request(session_id, message);
    let (status, text) = http_json(
        &serve.base_url,
        "POST",
        &path,
        Some(&body),
        Some(&serve.token),
        HTTP_CALL_TIMEOUT,
    )?;
    if status == 200 || status == 204 {
        Ok(())
    } else {
        Err(http_refusal(format!("POST {path}"), status, &text))
    }
}

/// A non-2xx answer as a typed refusal naming the route.
fn http_refusal(route: impl Into<String>, status: u16, body: &str) -> ServeError {
    ServeError::Http {
        route: route.into(),
        status,
        reason: tail_reason(body, status),
    }
}

/// Short failure reason for a non-2xx merge answer (HTTP codes carry no text
/// of their own here; the body's first line does).
fn tail_reason(body: &str, code: u16) -> String {
    let first = body.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let trimmed = first.trim().chars().take(120).collect::<String>();
    if trimmed.is_empty() {
        format!("HTTP {code}")
    } else {
        format!("HTTP {code}: {trimmed}")
    }
}

// ===========================================================================
// Read/teardown surface (the journey test's eyes and broom)
// ===========================================================================

/// The session object as parsed JSON, unwrapped from the contract's envelope.
/// A 1.x session carries its merged `permission` rules; a 2.x session carries
/// `permissions`, `location.directory` and `title`.
pub fn fetch_session(
    serve: &ServeHandle,
    session_id: &str,
) -> Result<serde_json::Value, ServeError> {
    let (status, body) = http_json(
        &serve.base_url,
        "GET",
        &api::session_path(serve.contract, session_id),
        None,
        Some(&serve.token),
        HTTP_CALL_TIMEOUT,
    )?;
    if status != 200 {
        return Err(http_refusal("GET session", status, &body));
    }
    api::session_from_body(serve.contract, &body)
}

/// Read liveness for a serve row from the serve's session endpoint. A 404 is
/// a definitive absent session; an unreadable state file, unreachable server,
/// or malformed response is UNKNOWN and must not be converted to dead.
pub fn serve_session_reachable(session_id: &str, timeout: Duration) -> Result<bool, String> {
    serve_session_reachable_in(&AgentsHome::from_env(), session_id, timeout)
}

fn serve_session_reachable_in(
    home: &AgentsHome,
    session_id: &str,
    timeout: Duration,
) -> Result<bool, String> {
    if !crate::provider::is_opencode_session_id(session_id) {
        return Err(format!("malformed opencode session id {session_id:?}"));
    }
    let serve = recorded_serve(home)?;
    let (status, body) = http_json(
        &serve.base_url,
        "GET",
        &api::session_path(serve.contract, session_id),
        None,
        Some(&serve.token),
        timeout,
    )?;
    if status == 404 {
        return Ok(false);
    }
    if status != 200 {
        return Err(format!(
            "GET session answered {status}: {}",
            tail_reason(&body, status)
        ));
    }
    let session = api::session_from_body(serve.contract, &body)?;
    if api::session_id(&session).as_deref() == Some(session_id) {
        Ok(true)
    } else {
        Err(format!("session readback id does not match {session_id}"))
    }
}

/// The session's stored messages, oldest first (structured capture readback).
/// 2.x reads its newest page, which is all a high-water diff needs.
pub fn fetch_messages(
    serve: &ServeHandle,
    session_id: &str,
) -> Result<Vec<ServeMessage>, ServeError> {
    let (status, body) = http_json(
        &serve.base_url,
        "GET",
        &api::messages_path(serve.contract, session_id),
        None,
        Some(&serve.token),
        HTTP_CALL_TIMEOUT,
    )?;
    if status != 200 {
        return Err(http_refusal("GET messages", status, &body));
    }
    api::messages_from_body(serve.contract, &body)
}

/// Send one turn to an already-minted serve session and confirm it by a new
/// message id in the serve readback. Neither the 1.x writer's exit nor the
/// 2.x route's acceptance is delivery proof.
pub fn steer_existing_session(
    home: &AgentsHome,
    session_id: &str,
    message: &str,
    cwd: &Path,
    model: Option<&str>,
    timeout: Duration,
) -> Result<String, String> {
    require_qualified_model(model)?;
    let driver = driver_binary().map_err(|e| e.to_string())?;
    steer_existing_session_with_binary(home, session_id, message, cwd, model, timeout, &driver)
}

fn steer_existing_session_with_binary(
    home: &AgentsHome,
    session_id: &str,
    message: &str,
    cwd: &Path,
    model: Option<&str>,
    timeout: Duration,
    driver_bin: &str,
) -> Result<String, String> {
    if !crate::provider::is_opencode_session_id(session_id) {
        return Err(format!(
            "opencode serve steering refused session {session_id:?}: expected a full ses_<alnum> id"
        ));
    }
    let serve = ensure_serve(home)?;
    let before = fetch_messages(&serve, session_id)?;
    if serve.contract == OpencodeContract::V2 {
        if let Some(model) = model.filter(|m| !m.is_empty()) {
            switch_model_v2(&serve, session_id, model)?;
        }
        send_turn_v2(&serve, session_id, message).map_err(|error| {
            format!("opencode serve steering refused for session {session_id}: {error}")
        })?;
    }
    let log_path = home
        .root()
        .join("agents")
        .join("logs")
        .join(format!("steer-{session_id}.jsonl"));
    if let Some(parent) = log_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("steering log directory: {e}"))?;
    }
    spawn_turn_driver(
        home, &serve, session_id, message, model, cwd, &log_path, driver_bin, None,
    )
    .map_err(|error| {
        format!("opencode serve steering driver launch failed for session {session_id}: {error}")
    })?;

    let deadline = std::time::Instant::now() + timeout;
    let mut last_seen = latest_message_id(&before);
    while std::time::Instant::now() < deadline {
        if let Ok(messages) = fetch_messages(&serve, session_id) {
            if let Some(id) = new_message_id_after(&messages, &before) {
                return Ok(id);
            }
            last_seen = latest_message_id(&messages);
        }
        std::thread::sleep(STEER_POLL_INTERVAL);
    }
    Err(format!(
        "opencode serve steering UNKNOWN for session {session_id}: no new message within {}s; last message id {}",
        timeout.as_secs(),
        last_seen.as_deref().unwrap_or("<none>")
    ))
}

/// Move a 2.x session onto `model` before a steer, keeping its variant. The
/// 2.x prompt carries no model field, so a steer that names a model the
/// session does not run would otherwise drop it.
fn switch_model_v2(serve: &ServeHandle, session_id: &str, model: &str) -> Result<(), ServeError> {
    let session = fetch_session(serve, session_id)?;
    let Some(body) = api::model_switch(&session, model)? else {
        return Ok(());
    };
    let path = format!("/api/session/{session_id}/model");
    let (status, text) = http_json(
        &serve.base_url,
        "POST",
        &path,
        Some(&body),
        Some(&serve.token),
        HTTP_CALL_TIMEOUT,
    )?;
    if status == 200 || status == 204 {
        Ok(())
    } else {
        Err(http_refusal(format!("POST {path}"), status, &text))
    }
}

/// Resolve a full opencode serve row and steer it. This is the shared mail
/// entry point; callers cannot supply a URL or cwd that disagrees with the row.
pub fn steer_registered_session(
    session_id: &str,
    message: &str,
    timeout: Duration,
) -> Result<String, String> {
    let home = AgentsHome::from_env();
    let registry =
        load_registry(&home.registry_json()).map_err(|e| format!("registry read failed: {e}"))?;
    let entry = registry
        .entries
        .iter()
        .find(|entry| {
            entry.harness_kind() == Harness::Opencode
                && (entry.harness_session_id.as_deref() == Some(session_id)
                    || entry.session_id.as_deref() == Some(session_id))
        })
        .ok_or_else(|| {
            format!("opencode serve steering refused: no row for session {session_id}")
        })?;
    if entry.substrate.as_deref() != Some("thread") {
        return Err(format!(
            "opencode serve steering refused session {session_id}: row is not a serve thread"
        ));
    }
    let cwd = Path::new(&entry.cwd);
    if !cwd.is_dir() {
        return Err(format!(
            "opencode serve steering refused session {session_id}: cwd {} is not a directory",
            cwd.display()
        ));
    }
    steer_existing_session(
        &home,
        session_id,
        message,
        cwd,
        entry.model.as_deref(),
        timeout,
    )
}

/// `fno mail ask <name> --answer allow_once|deny --approval <token>` on a
/// serve row: reply to the permission ask the token names. Exit 2 when that
/// ask is not pending, so the user learns nothing was sent.
pub fn answer_registered_session(
    home: &AgentsHome,
    name: &str,
    choice: &str,
    approval: Option<&str>,
) -> AskOutcome {
    let caller = crate::spawn_gate_admission::AnswerCaller::from_env();
    answer_registered_session_with_caller(home, name, choice, approval, &caller)
}

/// The crate-private injection seam: tests build the caller directly.
pub(crate) fn answer_registered_session_with_caller(
    home: &AgentsHome,
    name: &str,
    choice: &str,
    approval: Option<&str>,
    caller: &crate::spawn_gate_admission::AnswerCaller,
) -> AskOutcome {
    // The same gate the claude door carries: an agent session never presses
    // an allow answer on another session's prompt.
    if let Some(refusal) = caller.allow_refusal(choice) {
        return AskOutcome::err(refusal, 2);
    }
    let registry = match load_registry(&home.registry_json()) {
        Ok(registry) => registry,
        Err(error) => return AskOutcome::err(format!("registry read failed: {error}"), 12),
    };
    let Some(entry) = registry.find_name_or_full_session_id(name) else {
        return AskOutcome::err(format!("agent {name:?} has no registry row"), 13);
    };
    let Some(session_id) = entry
        .harness_session_id
        .as_deref()
        .or(entry.session_id.as_deref())
    else {
        return AskOutcome::err(format!("agent {name:?} has no full session id"), 2);
    };
    let serve = match ensure_serve(home) {
        Ok(serve) => serve,
        Err(error) => return AskOutcome::err(error, 13),
    };
    match crate::opencode_turn::answer_for_user(
        &serve.base_url,
        &serve.token,
        Path::new(&entry.cwd),
        session_id,
        &crate::opencode_turn::UserAnswer {
            choice,
            approval,
            caller: &caller.stamp(),
        },
        &crate::opencode_turn::held_ids(&home.root().join("agents").join("turns"), session_id),
        match serve.contract {
            OpencodeContract::V1 => crate::opencode_permission::Contract::V1,
            OpencodeContract::V2 => crate::opencode_permission::Contract::V2,
        },
    ) {
        Ok(answered) => {
            emit_event(
                &home.events_jsonl(),
                "agent_prompt_answered",
                &[
                    ("name", name.into()),
                    ("answer", choice.into()),
                    ("approval", answered.request_id.clone().into()),
                    ("short_id", entry.short_id.clone().into()),
                    ("caller", caller.stamp().into()),
                ],
            );
            AskOutcome::ok_reply(
                serde_json::json!({
                    "ok": true,
                    "answered": answered.request_id,
                    "answer": choice,
                    "scope": answered.scope(),
                })
                .to_string(),
            )
        }
        Err(error) => AskOutcome::err(format!("fno-agent: {name}: {error}"), 2),
    }
}

/// Handle `fno mail ask` for a serve row. Steering confirms the new stored
/// message, then this wrapper waits for a new assistant message and returns its
/// text so ask callers receive the reply rather than the writer receipt.
pub fn ask_registered_session(
    home: &AgentsHome,
    name: &str,
    message: &str,
    from_name: &str,
    model: Option<&str>,
    timeout: Duration,
) -> AskOutcome {
    let registry = match load_registry(&home.registry_json()) {
        Ok(registry) => registry,
        Err(error) => return AskOutcome::err(format!("registry read failed: {error}"), 12),
    };
    let Some(entry) = registry.find_name_or_full_session_id(name) else {
        return AskOutcome::err(format!("agent {name:?} has no registry row"), 13);
    };
    if entry.harness_kind() != Harness::Opencode || entry.substrate.as_deref() != Some("thread") {
        return AskOutcome::err(format!("agent {name:?} is not an opencode serve thread"), 2);
    }
    let Some(session_id) = entry
        .harness_session_id
        .as_deref()
        .or(entry.session_id.as_deref())
    else {
        return AskOutcome::err(
            format!("agent {name:?} is an opencode serve row with no full session id"),
            2,
        );
    };
    let cwd = Path::new(&entry.cwd);
    if !cwd.is_dir() {
        return AskOutcome::err(
            format!(
                "agent {name:?} recorded cwd {} is not a directory",
                cwd.display()
            ),
            13,
        );
    }
    let rendered = crate::provider::render_command_seed(message, "opencode");
    let full_prompt = crate::opencode_ask::opencode_envelope(&rendered, from_name);
    let serve = match ensure_serve(home) {
        Ok(serve) => serve,
        Err(error) => return AskOutcome::err(error, 13),
    };
    let before = match fetch_messages(&serve, session_id) {
        Ok(messages) => messages,
        Err(error) => return AskOutcome::err(error, 12),
    };
    if let Err(error) = steer_existing_session(
        home,
        session_id,
        &full_prompt,
        cwd,
        model.or(entry.model.as_deref()),
        timeout,
    ) {
        return AskOutcome::err(error, 12);
    }
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if let Ok(messages) = fetch_messages(&serve, session_id) {
            if let Some(reply) = new_assistant_text_after(&messages, &before) {
                return AskOutcome::ok_reply(reply);
            }
        }
        std::thread::sleep(STEER_POLL_INTERVAL);
    }
    AskOutcome::err(
        format!(
            "opencode serve ask UNKNOWN for session {session_id}: no new assistant reply within {}s",
            timeout.as_secs()
        ),
        12,
    )
}

fn latest_message_id(messages: &[ServeMessage]) -> Option<String> {
    messages.last().map(|message| message.id.clone())
}

fn prior_ids(high_water: &[ServeMessage]) -> std::collections::HashSet<&str> {
    high_water
        .iter()
        .map(|message| message.id.as_str())
        .collect()
}

/// The first finished assistant reply the high-water mark did not hold. A
/// 2.x reply still streaming is not an answer yet.
fn new_assistant_text_after(
    messages: &[ServeMessage],
    high_water: &[ServeMessage],
) -> Option<String> {
    let prior = prior_ids(high_water);
    messages
        .iter()
        .filter(|message| message.role == "assistant" && message.complete)
        .filter(|message| !prior.contains(message.id.as_str()))
        .find_map(|message| message.text.clone())
}

/// Return the first message id that was not present at the caller's
/// high-water mark. A non-empty response is not delivery evidence: the id is
/// the serve's positive marker for a newly stored message.
fn new_message_id_after(messages: &[ServeMessage], high_water: &[ServeMessage]) -> Option<String> {
    let prior = prior_ids(high_water);
    messages
        .iter()
        .find(|message| !prior.contains(message.id.as_str()))
        .map(|message| message.id.clone())
}

/// Delete one session - best-effort teardown; an error is returned, not
/// panicked on, so a caller can still finish its other cleanup.
pub fn delete_session(serve: &ServeHandle, session_id: &str) -> Result<(), String> {
    let (status, body) = http_json(
        &serve.base_url,
        "DELETE",
        &api::session_path(serve.contract, session_id),
        None,
        Some(&serve.token),
        HTTP_CALL_TIMEOUT,
    )?;
    if status == 200 || status == 204 {
        Ok(())
    } else {
        Err(format!(
            "DELETE session answered {status}: {}",
            tail_reason(&body, status)
        ))
    }
}

// ===========================================================================
// The archive op: a history-preserving active-surface removal
// ===========================================================================

/// The opencode version the 1.x archive op was measured against (v1.14.50,
/// 2026-09-08). `PATCH /session/{id}` with `{"time":{"archived":<epoch_ms>}}`
/// answers 200, a separate GET still returns the session with the field set
/// and its messages intact, and `session.list` drops it from the active
/// listing. Below this version the field is UNVERIFIED, not known-absent, so a
/// caller skips instead of guessing: an older serve that ignored the field
/// would turn a retirement that works today into one that holds its row
/// forever. A 2.x serve takes its own route (`PATCH /api/session/:id
/// {archived:true}`), and the readback still judges every write.
pub const ARCHIVE_MIN_VERSION: (u32, u32, u32) = (1, 14, 50);

/// First opencode 2.x release: the `/api/*` HTTP contract.
pub const OPENCODE_V2_FLOOR: (u32, u32, u32) = (2, 0, 0);

/// What one archive attempt measured. `Survived` is an outcome, not an error:
/// the write was accepted and the stored record still carries no
/// `time.archived`, which is a positive finding about the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiveOutcome {
    Archived,
    AlreadyArchived,
    Gone,
    Survived,
}

/// Compare the leading three dotted integers of `reported` against `min`.
/// Anything before the first digit is skipped (`opencode v2.0.19`, bare
/// `1.18.33`); an unparseable version answers false: a version nobody can
/// read is not evidence of a supported one.
pub(crate) fn version_at_least(reported: &str, min: (u32, u32, u32)) -> bool {
    let trimmed = reported.trim();
    let from_digit = match trimmed.find(|c: char| c.is_ascii_digit()) {
        Some(i) => &trimmed[i..],
        None => "",
    };
    let nums: Vec<u32> = from_digit
        .split('.')
        .take(3)
        .map(|part| {
            part.chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
        })
        .filter_map(|digits| digits.parse::<u32>().ok())
        .collect();
    nums.len() == 3 && (nums[0], nums[1], nums[2]) >= min
}

/// The recorded serve, when it answers health AND speaks a contract carrying
/// the archive op: 1.x from [`ARCHIVE_MIN_VERSION`], or any 2.x. Returns
/// `None` for every other case, including a missing state file and an
/// unreadable one.
///
/// It never boots a serve: a GC sweep must not start a server as a side
/// effect. One health read answers both questions, because the health body
/// carries the version, and one read is the right budget here - a false
/// "unhealthy" only skips the archive, which is what the caller did before
/// this op existed. The three-attempt [`serve_healthy`] belongs to the spawn
/// path, where the unhealthy branch SIGTERMs the serve.
pub fn archive_capable_serve(home: &AgentsHome) -> Option<ServeHandle> {
    let serve = recorded_serve(home).ok()?;
    let version = probe_health(
        &serve.base_url,
        &serve.token,
        serve.contract,
        HEALTH_TIMEOUT,
    )?;
    match serve.contract {
        OpencodeContract::V1 => {
            if !version_at_least(&version, ARCHIVE_MIN_VERSION) {
                return None;
            }
            if version_at_least(&version, OPENCODE_V2_FLOOR) {
                eprintln!(
                    "opencode serve recorded as 1.x reports {version}; the 1.x archive route does not fit it, so it is skipped"
                );
                return None;
            }
        }
        OpencodeContract::V2 => {}
    }
    Some(serve)
}

/// Archive one session: stamp it archived and read the STORED record back.
///
/// The PATCH response body is the server's own projection of a write it has
/// not necessarily persisted (2.x answers 204 with none), so the second GET is
/// the positive marker. An `Err` here means the attempt could not be judged; a
/// write that was accepted and left the session unarchived answers
/// [`ArchiveOutcome::Survived`].
pub fn archive_session(serve: &ServeHandle, session_id: &str) -> Result<ArchiveOutcome, String> {
    let path = api::session_path(serve.contract, session_id);
    let read = || -> Result<Option<serde_json::Value>, ServeError> {
        let (status, body) = http_json(
            &serve.base_url,
            "GET",
            &path,
            None,
            Some(&serve.token),
            HTTP_CALL_TIMEOUT,
        )?;
        match status {
            404 => Ok(None),
            200 => api::session_from_body(serve.contract, &body).map(Some),
            _ => Err(http_refusal("GET session", status, &body)),
        }
    };
    let Some(session) = read()? else {
        return Ok(ArchiveOutcome::Gone);
    };
    if api::is_archived(&session) {
        return Ok(ArchiveOutcome::AlreadyArchived);
    }
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .map_err(|e| format!("clock before the epoch: {e}"))?;
    let (status, body) = http_json(
        &serve.base_url,
        "PATCH",
        &path,
        Some(&api::archive_body(serve.contract, now_ms)),
        Some(&serve.token),
        HTTP_CALL_TIMEOUT,
    )?;
    if status != 200 && status != 204 {
        return Err(format!(
            "PATCH archive answered {status}: {}",
            tail_reason(&body, status)
        ));
    }
    match read() {
        Ok(Some(session)) if api::is_archived(&session) => Ok(ArchiveOutcome::Archived),
        Ok(Some(_)) => Ok(ArchiveOutcome::Survived),
        Ok(None) => Err("archive readback answered 404".to_string()),
        Err(error) => Err(format!("archive readback: {error}")),
    }
}

#[cfg(test)]
#[path = "opencode_serve_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "opencode_archive_tests.rs"]
mod opencode_archive_tests;
