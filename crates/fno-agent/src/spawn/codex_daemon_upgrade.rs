//! The session-preserving Codex daemon upgrade transaction.
//!
//! A stale daemon (live version older than the installed CLI) upgrades ONLY
//! here, and so does one that was born outside the desktop login and lost the
//! GitHub login with it ([`crate::codex_daemon_login`]): under the
//! provider-daemon lock, after every loaded thread proves readable and safe,
//! through the vendor swap command, with the old incarnation's end, the new version, the initialize handshake, the config
//! bytes, and every snapshot id verified after. On any post-restart failure
//! the receipt reads `failed` with the ids it cannot read back. Never a
//! success-shaped line. Never a blind retry. This module is the ONLY caller
//! of the vendor restart (exactly one writer).

use crate::bounded_cmd::OutputBounded;
use crate::codex_daemon_login::{read_login, report, DaemonLogin};
use crate::codex_daemon_readiness::{codex_daemon_readiness, CodexDaemonReadiness, VersionVerdict};
use crate::codex_inject::{
    connect_app_server, loaded_list_request_json, parse_loaded_list_response,
    parse_thread_read_cwd, parse_thread_read_status, read_until_id, thread_read_request_json,
    CodexDaemonAdapter,
};
use crate::harness_daemon::HarnessDaemonAdapter;
use futures_util::SinkExt;
use serde::Serialize;
use std::path::{Path, PathBuf};
use tokio_tungstenite::tungstenite::Message;

/// One snapshot thread: the facts the transaction preserves and re-reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SnapshotThread {
    pub id: String,
    pub cwd: String,
    /// The runtime `status.type`, read at snapshot time.
    pub status: Option<String>,
    /// The fno registry row this thread rolls up under, when one exists.
    pub fno_row: Option<String>,
}

/// Why the transaction held without mutating anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HoldKind {
    /// The daemon is not stale, so there is nothing to upgrade.
    NotStale,
    /// The provider-daemon lock is held elsewhere.
    LockBusy,
    /// This process runs outside the desktop login, and the new server would
    /// inherit that session for life.
    OutsideDesktop,
}

/// Which vendor command swaps the server. A plain restart keeps the updater,
/// whose next update starts a server in the updater's own session, so a lost
/// login needs the command that replaces both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Swap {
    Upgrade,
    Rebirth,
}

/// The transaction's outcome. `upgraded` requires EVERY verification to
/// pass; anything less is `failed` with the missing facts named.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum UpgradeOutcome {
    /// Not stale: the running daemon IS the installed version.
    ReusedCurrent {
        installed: Option<String>,
        live: Option<String>,
    },
    /// Stale-but-not-upgradable or lock busy: reported and held, nothing
    /// mutated.
    Held {
        kind: HoldKind,
        reason: String,
        installed: Option<String>,
        live: Option<String>,
        pid: Option<u32>,
    },
    /// Refused before mutation because the snapshot is not provably safe.
    Refused {
        reason: String,
        threads: Vec<SnapshotThread>,
    },
    /// The vendor restart ran but a post-restart verification failed.
    Failed {
        reason: String,
        threads: Vec<SnapshotThread>,
        missing_ids: Vec<String>,
    },
    /// Everything verified.
    Upgraded {
        before: serde_json::Value,
        after: serde_json::Value,
        threads: Vec<SnapshotThread>,
        config_unchanged: bool,
        /// The top-level `model_context_window` before and after, `None`
        /// when the config declares none. A key present before and absent
        /// after never reaches this arm: it is a failed transaction.
        model_context_window_before: Option<String>,
        model_context_window_after: Option<String>,
    },
    /// No codex CLI on the machine: nothing to own, nothing to upgrade.
    Absent,
}

/// The snapshot refusal: `Some(reason)` when ANY thread blocks mutation.
/// An active turn, a systemError thread, or an unreadable status each hold
/// the upgrade BEFORE the vendor restart runs. Pure and unit-tested.
pub fn snapshot_refusal(threads: &[SnapshotThread]) -> Option<String> {
    for thread in threads {
        match thread.status.as_deref() {
            Some("active") => {
                return Some(format!(
                    "thread {} has an active turn; refusing before mutation",
                    thread.id
                ))
            }
            Some("systemError") => {
                return Some(format!(
                    "thread {} reads systemError; refusing before mutation",
                    thread.id
                ))
            }
            None => {
                return Some(format!(
                    "thread {} reads no readable status; refusing before mutation",
                    thread.id
                ))
            }
            _ => {}
        }
    }
    None
}

/// The post-restart id fold: which snapshot ids are NOT readable afterward
/// with the same id and cwd. Pure and unit-tested.
pub fn missing_ids(snapshot: &[SnapshotThread], post: &[SnapshotThread]) -> Vec<String> {
    snapshot
        .iter()
        .filter(|before| {
            !post
                .iter()
                .any(|candidate| candidate.id == before.id && candidate.cwd == before.cwd)
        })
        .map(|before| before.id.clone())
        .collect()
}

/// The readiness snapshot as a JSON value for the receipt.
fn readiness_json(r: &crate::codex_daemon_readiness::CodexDaemonReadiness) -> serde_json::Value {
    serde_json::json!({
        "pid": r.pid,
        "start_token": r.start_token,
        "installed": r.installed_version,
        "live": r.live_version,
        "verdict": r.verdict,
    })
}

/// How long the server gets for one answer. The restart holds its lock across
/// these reads, so a server that never answers must not hold it for good.
const ANSWER_LIMIT: std::time::Duration = std::time::Duration::from_secs(60);

/// Walk `thread/loaded/list` page by page, then `thread/read` each id.
/// A thread that answers with an unreadable cwd or status reads `None`s -
/// the refusal classifier decides. Bounded paging, same cap as the loaded
/// roster's own walker.
pub(crate) async fn snapshot_threads(socket: &Path) -> Result<Vec<SnapshotThread>, String> {
    let (mut sink, mut stream) = connect_app_server(socket)
        .await
        .map_err(|e| format!("connect: {e}"))?;
    let mut ids = Vec::new();
    let mut cursor: Option<String> = None;
    let mut request_id = 2_u64;
    for _ in 0..64 {
        sink.send(Message::Text(
            loaded_list_request_json(request_id, cursor.as_deref()).into(),
        ))
        .await
        .map_err(|e| format!("send: {e}"))?;
        let id_sent = serde_json::json!(request_id);
        let raw = tokio::time::timeout(ANSWER_LIMIT, read_until_id(&mut stream, &id_sent))
            .await
            .unwrap_or(Err("no answer in time"))
            .map_err(|e| format!("read: {e}"))?;
        let (page, next_cursor) =
            parse_loaded_list_response(&raw).map_err(|e| format!("loaded list: {e:?}"))?;
        ids.extend(page);
        request_id += 1;
        match next_cursor {
            None => break,
            Some(next) => cursor = Some(next),
        }
    }
    let mut threads = Vec::new();
    for id in ids {
        sink.send(Message::Text(
            thread_read_request_json(request_id, &id).into(),
        ))
        .await
        .map_err(|e| format!("send: {e}"))?;
        let id_sent = serde_json::json!(request_id);
        let raw = tokio::time::timeout(ANSWER_LIMIT, read_until_id(&mut stream, &id_sent))
            .await
            .unwrap_or(Err("no answer in time"))
            .map_err(|e| format!("read: {e}"))?;
        threads.push(SnapshotThread {
            id,
            cwd: parse_thread_read_cwd(&raw).unwrap_or_default(),
            status: parse_thread_read_status(&raw),
            fno_row: None,
        });
        request_id += 1;
    }
    Ok(threads)
}

/// Locate the codex CLI through the shared resolver. `Err` = absent.
fn codex_bin() -> Result<PathBuf, String> {
    crate::codex_daemon_readiness::codex_cli_path()
        .ok_or_else(|| "codex CLI not found on PATH (set FNO_CODEX_BIN to override)".to_string())
}

/// The transaction entry. Probe unlocked, then lock only for mutation:
/// readiness reads never mutate, and a slow or wedged probe must not hold
/// the provider lock every spawn queues on.
pub async fn codex_daemon_upgrade_transaction() -> UpgradeOutcome {
    // No codex CLI on this machine: there is no shared daemon it could
    // own, and a held line for a daemon that cannot exist is noise. Skipped,
    // said once, plainly.
    if crate::codex_daemon_readiness::codex_cli_path().is_none() {
        return UpgradeOutcome::Absent;
    }
    let before = codex_daemon_readiness();
    let adapter = CodexDaemonAdapter::from_environment();
    let login = read_login(&adapter.control_socket()).await;
    report(&login);
    let swap = if matches!(login, DaemonLogin::Lost { .. }) {
        Swap::Rebirth
    } else {
        Swap::Upgrade
    };
    if swap == Swap::Upgrade && matches!(before.verdict, VersionVerdict::Current) {
        return UpgradeOutcome::ReusedCurrent {
            installed: before.installed_version.clone(),
            live: before.live_version.clone(),
        };
    }
    if swap == Swap::Upgrade && !matches!(before.verdict, VersionVerdict::Stale) {
        return UpgradeOutcome::Held {
            kind: HoldKind::NotStale,
            reason: "readiness is not readable enough to upgrade on".to_string(),
            installed: before.installed_version.clone(),
            live: before.live_version.clone(),
            pid: before.pid,
        };
    }
    if let Some(manager) = crate::launchd_labels::outside_desktop_session() {
        return UpgradeOutcome::Held {
            kind: HoldKind::OutsideDesktop,
            reason: format!(
                "this shell runs in the launchd {manager} session, and a server started here has no GitHub login; run `fno restart` in a terminal on this Mac's desktop"
            ),
            installed: before.installed_version.clone(),
            live: before.live_version.clone(),
            pid: before.pid,
        };
    }
    let _lock = match crate::harness_daemon::try_acquire_lock(&adapter.lock_path()) {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            return UpgradeOutcome::Held {
                kind: HoldKind::LockBusy,
                reason: "provider-daemon lock busy; another caller is mid-transaction".to_string(),
                installed: None,
                live: None,
                pid: None,
            }
        }
        Err(error) => {
            return UpgradeOutcome::Held {
                kind: HoldKind::LockBusy,
                reason: format!("provider-daemon lock file unreadable: {error}"),
                installed: None,
                live: None,
                pid: None,
            }
        }
    };
    snapshot_and_swap(&adapter, before, swap).await
}

/// Snapshot, classify, restart through the vendor command, verify.
async fn snapshot_and_swap(
    adapter: &CodexDaemonAdapter,
    before: CodexDaemonReadiness,
    swap: Swap,
) -> UpgradeOutcome {
    let mut snapshot = match snapshot_threads(&adapter.control_socket()).await {
        Ok(threads) => threads,
        Err(reason) => {
            return UpgradeOutcome::Refused {
                reason,
                threads: Vec::new(),
            }
        }
    };
    // Join each thread id with its fno registry row (team/row association)
    // before anything mutates, so the receipt carries the association.
    let registry_rows = crate::restart_run::read_thread_rows(&crate::paths::AgentsHome::from_env());
    for thread in &mut snapshot {
        thread.fno_row = registry_rows
            .iter()
            .find(|row| row.session_id.as_deref() == Some(thread.id.as_str()))
            .map(|row| row.name.clone());
    }
    if let Some(reason) = snapshot_refusal(&snapshot) {
        return UpgradeOutcome::Refused {
            reason,
            threads: snapshot,
        };
    }
    let config_before = read_config_bytes();
    let window_before = match config_before.as_deref().map(read_context_window) {
        None => None,
        Some(Err(error)) => {
            return UpgradeOutcome::Refused {
                reason: format!("config.toml does not parse before the restart: {error}"),
                threads: snapshot,
            }
        }
        Some(Ok(window)) => window,
    };
    if let Err(reason) = codex_bin().and_then(|bin| vendor_restart(&bin, swap)) {
        return UpgradeOutcome::Failed {
            reason,
            threads: snapshot,
            missing_ids: Vec::new(),
        };
    }
    verify_after_restart(
        adapter,
        before,
        snapshot,
        config_before,
        window_before,
        swap,
    )
    .await
}

/// Post-restart verification. Every check reads live state; nothing is
/// assumed. Any failure reads `failed` with what is missing named.
async fn verify_after_restart(
    adapter: &CodexDaemonAdapter,
    before: CodexDaemonReadiness,
    snapshot: Vec<SnapshotThread>,
    config_before: Option<Vec<u8>>,
    window_before: Option<String>,
    swap: Swap,
) -> UpgradeOutcome {
    let after = codex_daemon_readiness();
    let config_after = read_config_bytes();
    let config_unchanged = config_before == config_after;
    let window_after = match config_after.as_deref().map(read_context_window) {
        None => None,
        Some(Err(error)) => {
            return UpgradeOutcome::Failed {
                reason: format!("config.toml does not parse after the restart: {error}"),
                threads: snapshot,
                missing_ids: Vec::new(),
            }
        }
        Some(Ok(window)) => window,
    };
    if window_before != window_after {
        return UpgradeOutcome::Failed {
            reason: format!(
                "model_context_window changed across the transaction (writer=unknown, before {:?}, after {:?})",
                window_before, window_after
            ),
            threads: snapshot,
            missing_ids: Vec::new(),
        };
    }
    let same_incarnation = after.pid == before.pid && after.start_token == before.start_token;
    if !after.healthy || same_incarnation {
        return UpgradeOutcome::Failed {
            reason: if same_incarnation {
                "the daemon state still names the pre-restart incarnation".to_string()
            } else {
                "the daemon does not answer initialize after the restart".to_string()
            },
            threads: snapshot,
            missing_ids: Vec::new(),
        };
    }
    let deadline = std::time::Instant::now() + THREAD_RECOVERY;
    let missing = loop {
        let post = match snapshot_threads(&adapter.control_socket()).await {
            Ok(post) => post,
            Err(reason) => {
                return UpgradeOutcome::Failed {
                    reason,
                    threads: snapshot,
                    missing_ids: Vec::new(),
                }
            }
        };
        let missing = missing_ids(&snapshot, &post);
        if missing.is_empty() || std::time::Instant::now() >= deadline {
            break missing;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    };
    if swap == Swap::Rebirth {
        let login = read_login(&adapter.control_socket()).await;
        report(&login);
        if login != DaemonLogin::Reaches {
            return UpgradeOutcome::Failed {
                reason: format!(
                    "the restarted daemon does not prove a GitHub login (read {login:?})"
                ),
                threads: snapshot,
                missing_ids: missing,
            };
        }
    } else if !matches!(after.verdict, VersionVerdict::Current) {
        return UpgradeOutcome::Failed {
            reason: "the restarted daemon does not read as the installed version".to_string(),
            threads: snapshot,
            missing_ids: missing,
        };
    }
    if !missing.is_empty() {
        return UpgradeOutcome::Failed {
            reason: "threads missing after the restart".to_string(),
            threads: snapshot,
            missing_ids: missing,
        };
    }
    UpgradeOutcome::Upgraded {
        before: readiness_json(&before),
        after: readiness_json(&after),
        threads: snapshot,
        config_unchanged,
        model_context_window_before: window_before,
        model_context_window_after: window_after,
    }
}

#[cfg(test)]
#[path = "codex_daemon_upgrade_tests.rs"]
mod tests;

/// The vendor drains the old server for as long as its settings allow, 300 s
/// at most, then starts the next. A kill in between leaves no server at all.
const VENDOR_SWAP_SECS: u64 = 420;

/// The new server answers `initialize` before it has loaded its saved threads
/// back. Measured on codex 0.180.0: none listed at once, all within 9 s.
const THREAD_RECOVERY: std::time::Duration = std::time::Duration::from_secs(30);

/// The longest one swap takes, from the vendor command to the last thread.
pub(crate) const SWAP_LIMIT_SECS: u64 = VENDOR_SWAP_SECS + THREAD_RECOVERY.as_secs();

/// The one provider setting `bootstrap` overwrites instead of keeping.
#[derive(Default, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct DaemonSettings {
    remote_control_enabled: bool,
}

/// The vendor swap command: `codex app-server daemon restart`, or `bootstrap`
/// for [`Swap::Rebirth`], under the resolved CODEX_HOME, holding the launching
/// terminal's Rex markers out. The restarted app-server hosts every codex thread, so a swap born in a
/// Rex pane must not fossil REX_* into it. Split from `vendor_restart` so
/// the env contract is unit-testable.
fn vendor_restart_command(codex: &Path, swap: Swap) -> std::process::Command {
    let mut cmd = std::process::Command::new(codex);
    cmd.args(["app-server", "daemon"]);
    match swap {
        Swap::Upgrade => {
            cmd.arg("restart");
        }
        Swap::Rebirth => {
            cmd.arg("bootstrap");
            let settings = codex_home().join("app-server-daemon/settings.json");
            let settings: DaemonSettings = std::fs::read(settings)
                .ok()
                .and_then(|raw| serde_json::from_slice(&raw).ok())
                .unwrap_or_default();
            if settings.remote_control_enabled {
                cmd.arg("--remote-control");
            }
        }
    }
    cmd.env("CODEX_HOME", codex_home());
    crate::claims::scrub_terminal_host_env(&mut cmd);
    cmd
}

/// Run the vendor restart command with the resolved CODEX_HOME. NEVER a hand
/// signal to the pid: the vendor's own swap is the only mutation this
/// transaction performs. Blocking call.
fn vendor_restart(codex: &Path, swap: Swap) -> Result<(), String> {
    // The vendor command is a blocking subprocess and the transaction holds the
    // provider flock across it inside the async runtime, so the wait runs on
    // its own thread: a slow restart parks that thread, never a runtime
    // worker.
    let codex = codex.to_path_buf();
    let waited = std::thread::spawn(move || {
        // The restarted daemon may keep the pipes: they get one second after
        // the exit, and the exit status still decides.
        let mut cmd = vendor_restart_command(&codex, swap);
        fno_proto::capture::settled(
            cmd.output_bounded_after(VENDOR_SWAP_SECS, std::time::Duration::from_secs(1)),
        )
        .map_err(|e| format!("run codex: {e}"))
    });
    let output = waited
        .join()
        .map_err(|_| "vendor restart thread panicked".to_string())??;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "codex app-server daemon {} failed (rc={})",
            match swap {
                Swap::Upgrade => "restart",
                Swap::Rebirth => "bootstrap",
            },
            output.status.code().unwrap_or(-1)
        ))
    }
}

/// The resolved CODEX_HOME (the adapter's lock path sits two levels under
/// it: <home>/app-server-daemon/fno-harness-daemon.lock).
fn codex_home() -> PathBuf {
    CodexDaemonAdapter::from_environment()
        .lock_path()
        .parent()
        .and_then(|parent| parent.parent())
        .map(Path::to_path_buf)
        .unwrap_or_default()
}

/// The CODEX_HOME config.toml bytes, so the receipt can prove the config
/// survived the restart byte-identically. `None` = no config file.
fn read_config_bytes() -> Option<Vec<u8>> {
    std::fs::read(codex_home().join("config.toml")).ok()
}

/// The top-level `model_context_window` value from config bytes, rendered
/// as a string. `Ok(None)` = the key is absent (never invented). `Err` =
/// the config does not parse as TOML.
fn read_context_window(config: &[u8]) -> Result<Option<String>, String> {
    let text = std::str::from_utf8(config).map_err(|e| e.to_string())?;
    let value: toml::Value = toml::from_str(text).map_err(|e| e.to_string())?;
    Ok(value
        .get("model_context_window")
        .map(|window| match window {
            toml::Value::Integer(n) => n.to_string(),
            other => other.to_string(),
        }))
}
