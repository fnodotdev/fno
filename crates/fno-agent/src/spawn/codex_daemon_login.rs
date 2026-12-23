//! Whether the shared Codex server can reach this machine's GitHub login.
//!
//! macOS opens the login keychain only to processes of the desktop login
//! session. A Codex server first started over ssh lives in launchd's
//! `Background` session, and so does every thread it hosts: `gh` and
//! `git push` find no login there while a desktop shell passes. The server's
//! updater starts the next server itself, so the state outlives a plain
//! restart. The one repair replaces both from the desktop.
//!
//! The server answers for itself through `command/exec`. No token is read:
//! `gh auth status` runs with its output discarded, for its exit code only.

use crate::codex_inject::{connect_app_server, read_until_id, AppServerSink, AppServerStream};
use futures_util::SinkExt;
use std::path::Path;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

const LANE: &str = "fno/codex-login";
const KEY: &str = "codex server outside the desktop login";
/// The command that repairs it, from a terminal on the desktop.
const REPAIR: &str = "fno agent restart";

const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const GH_TIMEOUT_MS: u64 = 10_000;
/// `gh auth status` exits 1 for "no working login". Every other nonzero exit
/// (124 a timeout, 127 no gh) proves nothing about the login.
const GH_NOT_LOGGED_IN: i64 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonLogin {
    /// The server runs in the desktop session, or `gh` passes where it runs.
    Reaches,
    /// The server runs outside the desktop session and `gh` has no login there.
    Lost { manager: String },
    /// No server, or no readable answer. Never grounds for a refusal.
    Unknown,
}

#[derive(serde::Deserialize)]
struct ExecFrame {
    result: Option<ExecResult>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExecResult {
    exit_code: i64,
    stdout: String,
}

/// One buffered command in the server's own session. The sandbox is off
/// because the session is under test, not the sandbox.
async fn exec(
    sink: &mut AppServerSink,
    stream: &mut AppServerStream,
    id: u64,
    command: &[&str],
) -> Option<ExecResult> {
    let request = serde_json::json!({
        "id": id,
        "method": "command/exec",
        "params": {
            "command": command,
            "timeoutMs": GH_TIMEOUT_MS,
            "sandboxPolicy": {"type": "dangerFullAccess"},
        }
    });
    sink.send(Message::Text(request.to_string().into()))
        .await
        .ok()?;
    let raw = read_until_id(stream, &serde_json::json!(id)).await.ok()?;
    serde_json::from_str::<ExecFrame>(&raw).ok()?.result
}

/// Ask the server behind `socket` where it runs, and whether that costs it
/// the GitHub login.
pub async fn read_login(socket: &Path) -> DaemonLogin {
    tokio::time::timeout(PROBE_TIMEOUT, read_login_unbounded(socket))
        .await
        .ok()
        .flatten()
        .unwrap_or(DaemonLogin::Unknown)
}

async fn read_login_unbounded(socket: &Path) -> Option<DaemonLogin> {
    let (mut sink, mut stream) = connect_app_server(socket).await.ok()?;
    let named = exec(&mut sink, &mut stream, 2, &["launchctl", "managername"]).await?;
    let manager = named.stdout.trim().to_string();
    if named.exit_code != 0 || manager.is_empty() {
        return None;
    }
    if !crate::launchd_labels::is_non_aqua_manager(&manager) {
        return Some(DaemonLogin::Reaches);
    }
    let gh = ["/bin/sh", "-c", "gh auth status --active >/dev/null 2>&1"];
    match exec(&mut sink, &mut stream, 3, &gh).await?.exit_code {
        0 => Some(DaemonLogin::Reaches),
        GH_NOT_LOGGED_IN => Some(DaemonLogin::Lost { manager }),
        _ => None,
    }
}

/// [`read_login`] of this machine's server, for a synchronous caller.
pub fn login() -> DaemonLogin {
    let socket = crate::codex_inject::codex_app_server_socket_path();
    crate::runtime::sync_future::run(async move { read_login(&socket).await })
        .unwrap_or(DaemonLogin::Unknown)
}

fn lost_line(manager: &str) -> String {
    format!(
        "Codex workers on this Mac have no GitHub login. The shared Codex server was started \
         outside the desktop login (launchd session {manager}), so it cannot read the keychain. \
         The login itself is fine. One step repairs every worker: when no Codex turn is running, \
         run `{REPAIR}` in a terminal on this Mac's desktop, not over ssh."
    )
}

/// The line that names a lost login, or `None`. Keeps the one board alert in
/// step: filed once while the login is lost, closed by the next good read.
pub fn report(login: &DaemonLogin) -> Option<String> {
    let store = crate::paths::AgentsHome::from_env_opt()
        .map(|home| crate::provider_cap::questions_path(&home));
    match login {
        DaemonLogin::Lost { manager } => {
            let line = lost_line(manager);
            if let Some(store) = store {
                let filed =
                    crate::fleet_task::file_once(&store, LANE, KEY, "", &line, Some(REPAIR), None);
                if let Err(error) = filed {
                    eprintln!("codex-login: the board alert was not filed: {error}");
                }
            }
            Some(line)
        }
        DaemonLogin::Reaches => {
            if let Some(store) = store {
                let reason = "the server reaches the GitHub login";
                crate::fleet_task::close(&store, LANE, KEY, "", reason, "fno-agent").ok();
            }
            None
        }
        DaemonLogin::Unknown => None,
    }
}

/// Why a Codex worker that needs GitHub must not start now, or `None`.
pub fn code_spawn_refusal() -> Option<String> {
    report(&login())
}

/// The line for a Codex worker whose own GitHub call found no login, or
/// `None` for any other process. A sibling hits the same cause, so the line
/// ends the matter there instead of drawing one question per worker.
pub fn worker_note() -> Option<String> {
    if cfg!(test) {
        return None;
    }
    std::env::var_os("CODEX_THREAD_ID")?;
    let manager = crate::launchd_labels::outside_desktop_session()?;
    let line = report(&DaemonLogin::Lost { manager })?;
    Some(format!(
        "{line} Every Codex worker shares this cause: do not file a question about it. Commit \
         your work, name this repair in your report and stop."
    ))
}

/// Why this process must not start the shared server, or `None`. The server
/// keeps its starter's session for life. A caller that already carries a
/// GitHub token variable does not depend on the keychain.
pub fn birth_refusal() -> Option<String> {
    let carries_token = ["GH_TOKEN", "GITHUB_TOKEN"]
        .iter()
        .any(|key| std::env::var(key).is_ok_and(|value| !value.trim().is_empty()));
    if carries_token {
        return None;
    }
    let manager = crate::launchd_labels::outside_desktop_session()?;
    Some(format!(
        "this process runs in the launchd {manager} session, and a Codex server started here \
         never reads the keychain, so its workers have no GitHub login. Run `codex app-server \
         daemon start` in a terminal on this Mac's desktop, then retry"
    ))
}
