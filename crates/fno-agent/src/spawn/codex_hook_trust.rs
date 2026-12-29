//! Codex plugin-hook trust: read the truth from codex, write it back through codex.
//!
//! codex trusts each plugin hook by a declaration hash plus a bundle
//! fingerprint (`trusted_hash` + `trusted_content_hash` in
//! `config.toml [hooks.state]`). A plugin update invalidates both, and codex
//! then refuses every fno hook ("plugin contents changed; hook approval
//! required") until the rows are refreshed. A worker started then runs with no
//! fno hooks: no guards, no stop hook, no state. So every spawn asks first.
//!
//! The fix never derives a hash itself. `hooks/list` returns each hook's
//! `current_hash` ("<declaration>/<content>", split server-side on write),
//! and `config/batchWrite` - the same RPC the codex TUI uses to trust a
//! hook - persists it with `reload_user_config: true`, so the daemon stays
//! the one writer of its own config. Only `fno@fno` rows are written, and only
//! while the bundle they load from still hashes to the bytes the last converge
//! staged. A user who disabled a fno hook keeps it disabled.
//!
//! codex fingerprints the whole bundle directory at every hook run, so any
//! write into it after the refresh revokes the trust again.

use crate::codex_converge::PLUGIN_ID;
use crate::spawn::codex_folder_trust::Checked;
use futures_util::SinkExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use tokio_tungstenite::tungstenite::Message;

/// How long a spawn waits for the answer. A listing takes 2.3-2.6s.
const SPAWN_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// Plugin rows this module reports on.
pub const FNO_PLUGIN_PREFIX: &str = "fno@";

/// Per-round-trip wall clock bound. The listing walk fingerprints the whole
/// plugin bundle (measured 2.3-2.6s warm per root), so this is generous on
/// purpose; a wedged daemon still cannot park the caller forever.
const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// One trust verdict batch over every fno plugin hook codex can see.
#[derive(Debug, Clone, Serialize)]
pub struct HookTrustReport {
    /// `ok` (every enabled fno hook trusted), `untrusted` (some are not),
    /// `unsupported` (codex answered but has no hooks/list), `unreachable`
    /// (no daemon), `error` (protocol or write failure).
    pub status: &'static str,
    /// Enabled fno hooks codex reported.
    pub checked: usize,
    pub trusted: usize,
    /// Enabled fno hooks codex would refuse (untrusted or modified).
    pub not_trusted: usize,
    pub modified: usize,
    pub untrusted: usize,
    /// fno rows the user disabled; never written.
    pub disabled: usize,
    /// Why the batch did not run, when it did not.
    pub reason: Option<String>,
}

impl HookTrustReport {
    /// A batch that never ran: the daemon was absent, refused the method,
    /// or the protocol failed. Counts stay zero; the reason names it.
    fn skipped(status: &'static str, reason: String) -> Self {
        Self {
            status,
            checked: 0,
            trusted: 0,
            not_trusted: 0,
            modified: 0,
            untrusted: 0,
            disabled: 0,
            reason: Some(reason),
        }
    }

    /// The batch started but the protocol failed: `error`, reason named.
    fn skipped_error(reason: String) -> Self {
        Self::skipped("error", reason)
    }
}

impl HookTrustReport {
    /// The line a refresh prints when Codex will still refuse fno's hooks, or
    /// None when every one is trusted. A listing with no fno hook at all is a
    /// failure: the plugin was just installed, so Codex is not reading it.
    pub fn failure(&self) -> Option<String> {
        let seen = self.checked + self.disabled;
        let cause = match (self.status, seen) {
            ("ok", 1..) => return None,
            ("ok", _) => "Codex lists no fno hooks".to_string(),
            ("untrusted", _) => format!(
                "Codex refuses {} of {} fno hooks",
                self.not_trusted, self.checked
            ),
            (status, _) => format!("the trust refresh did not run ({status})"),
        };
        let reason = self
            .reason
            .as_deref()
            .map(|r| format!(": {r}"))
            .unwrap_or_default();
        Some(format!(
            "codex hook trust FAILED: {cause}{reason}; until it passes Codex runs no fno guard or stop hook. Retry with `fno doctor --codex-hooks --fix`"
        ))
    }

    /// Count the verdict over codex's rows. `checked` covers enabled hooks
    /// only; a user-disabled fno hook is counted in `disabled` and written
    /// never.
    fn counts(hooks: &[FnoHook]) -> Self {
        let mut report = Self {
            status: "ok",
            checked: 0,
            trusted: 0,
            not_trusted: 0,
            modified: 0,
            untrusted: 0,
            disabled: 0,
            reason: None,
        };
        for hook in hooks {
            match (hook.enabled, hook.trust_status.as_str()) {
                (false, _) => report.disabled += 1,
                (true, "trusted") => report.trusted += 1,
                (true, "modified") => {
                    report.modified += 1;
                    report.not_trusted += 1;
                }
                (true, _) => {
                    report.untrusted += 1;
                    report.not_trusted += 1;
                }
            }
        }
        report.checked = report.trusted + report.not_trusted;
        if report.not_trusted > 0 {
            report.status = "untrusted";
        }
        report
    }
}

/// The row fno needs from codex's `hooks/list`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FnoHook {
    plugin_id: String,
    key: String,
    current_hash: String,
    #[serde(default = "unknown_status")]
    trust_status: String,
    #[serde(default = "enabled_by_default")]
    enabled: bool,
    /// `<bundle>/hooks/codex-hooks.json`.
    #[serde(default)]
    source_path: PathBuf,
}

fn unknown_status() -> String {
    "unknown".to_string()
}

fn enabled_by_default() -> bool {
    true
}

impl FnoHook {
    fn refused(&self) -> bool {
        self.enabled && self.trust_status != "trusted"
    }
}

/// Ask codex which fno plugin hooks it refuses. Read-only, and it never starts
/// Codex: with no app-server up it answers `error`. A start makes Codex sync
/// its git marketplaces, so a status read such as `fno doctor` must not do it.
pub(crate) fn check_running(home: &Path) -> HookTrustReport {
    ask(home, /*write*/ false)
}

/// The refusal for a Codex spawn on any lane while the installed fno plugin has
/// hooks Codex would refuse, naming the fix. Only that positive answer refuses.
/// With no answer the spawn goes on, and a printed line says so.
pub fn spawn_refusal(harness_args: &[String]) -> Option<String> {
    if hooks_unreviewed_by_operator(harness_args) {
        return None;
    }
    check_before_launch().refusal()
}

/// What Codex says about the fno hooks now. Clear with no fno plugin installed.
pub(crate) fn check_before_launch() -> Checked {
    let home = crate::codex_converge::codex_home();
    if !crate::codex_converge::fno_cache_present(&home) {
        return Checked::Clear;
    }
    // A hung daemon must not hold the launch.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // The receiver is gone once the wait ran out, so the send may fail.
        drop(tx.send(run(&home, /*write*/ false)));
    });
    checked(rx.recv_timeout(SPAWN_WAIT).ok().as_ref())
}

/// Whether the operator typed that this worker's hooks run without review. fno
/// never sets it; the last word typed counts.
pub(crate) fn hooks_unreviewed_by_operator(harness_args: &[String]) -> bool {
    harness_args
        .iter()
        .rev()
        .find_map(|arg| {
            let arg = arg.replace(' ', "");
            match arg.split_once("bypass_hook_trust=") {
                Some((_, value)) => Some(value == "true"),
                None => (arg == "--dangerously-bypass-hook-trust").then_some(true),
            }
        })
        .unwrap_or(false)
}

fn checked(report: Option<&HookTrustReport>) -> Checked {
    match report {
        Some(report) if report.status == "ok" => Checked::Clear,
        Some(report) if report.status == "untrusted" => Checked::Refused(format!(
            "Codex refuses {} of {} fno hooks in the installed plugin copy, so the worker would run with no fno guard or stop hook. The approval is yours to give: run `fno doctor --codex-hooks --fix`. If it still refuses, `fno config plugin install codex --release` restores the pinned copy and approves it. Then start it again.",
            report.not_trusted, report.checked
        )),
        _ => Checked::Unanswered(
            "Codex gave no answer about the fno hooks, so they were not checked".to_string(),
        ),
    }
}

/// Refresh every untrusted enabled hook of the bundle fno staged, then re-read
/// the verdict.
pub fn trust(home: &Path) -> HookTrustReport {
    run(home, /*write*/ true)
}

fn run(home: &Path, write: bool) -> HookTrustReport {
    if let Err(error) = crate::codex_inject::ensure_codex_daemon() {
        return HookTrustReport::skipped("unreachable", error);
    }
    ask(home, write)
}

fn ask(home: &Path, write: bool) -> HookTrustReport {
    let socket = crate::codex_inject::codex_app_server_socket_path();
    let home = home.to_path_buf();
    let outcome = std::thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => return Err(format!("trust runtime: {error}")),
        };
        runtime.block_on(trust_flow(&socket, &home, write))
    })
    .join()
    .unwrap_or_else(|_| Err("trust thread panicked".to_string()));
    outcome.unwrap_or_else(HookTrustReport::skipped_error)
}

async fn trust_flow(socket: &Path, home: &Path, write: bool) -> Result<HookTrustReport, String> {
    let (mut sink, mut stream) = crate::codex_inject::connect_app_server(socket)
        .await
        .map_err(|e| format!("daemon connect: {e}"))?;
    let hooks = request_hooks_list(&mut sink, &mut stream, home).await?;
    let fno = fno_rows(&hooks);
    let mut report = HookTrustReport::counts(&fno);
    if !write || report.not_trusted == 0 {
        return Ok(report);
    }
    // After the listing, never before it: codex hashed the bundle while it
    // answered, so bytes that move later miss the hash written here.
    if let Some(reason) = unstaged(home, &fno) {
        report.reason = Some(reason);
        return Ok(report);
    }
    write_hook_trust(&mut sink, &mut stream, &fno).await?;
    let hooks = request_hooks_list(&mut sink, &mut stream, home).await?;
    let fno = fno_rows(&hooks);
    let mut report = HookTrustReport::counts(&fno);
    if report.not_trusted > 0 {
        let plugins: BTreeSet<&str> = fno
            .iter()
            .filter(|hook| hook.refused())
            .map(|hook| hook.plugin_id.as_str())
            .collect();
        report.reason = Some(format!(
            "still refused after the write: {}",
            plugins.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(report)
}

/// Why a refused `fno@fno` hook may not be trusted, or None when every one
/// loads from the bundle fno staged.
fn unstaged(home: &Path, fno: &[FnoHook]) -> Option<String> {
    let roots: BTreeSet<&Path> = fno
        .iter()
        .filter(|hook| hook.refused() && hook.plugin_id == PLUGIN_ID)
        .map(|hook| {
            hook.source_path
                .parent()
                .and_then(Path::parent)
                .unwrap_or(Path::new(""))
        })
        .collect();
    roots
        .into_iter()
        .find_map(|root| crate::codex_converge::unstaged_reason(home, root))
}

/// One `hooks/list` round trip. Failures name the failure, never the guess.
async fn request_hooks_list(
    sink: &mut crate::codex_inject::AppServerSink,
    stream: &mut crate::codex_inject::AppServerStream,
    home: &Path,
) -> Result<Vec<Value>, String> {
    sink.send(Message::Text(
        json!({
            "id": "fno-hook-trust-list",
            "method": "hooks/list",
            "params": {"cwds": [home]}
        })
        .to_string()
        .into(),
    ))
    .await
    .map_err(|error| format!("hooks/list send: {error}"))?;
    let raw = tokio::time::timeout(
        REQUEST_TIMEOUT,
        crate::codex_inject::read_until_id(stream, &json!("fno-hook-trust-list")),
    )
    .await
    .map_err(|_| "hooks/list timed out".to_string())?
    .map_err(str::to_string)?;
    let frame: Value = serde_json::from_str(&raw).map_err(|e| format!("hooks/list frame: {e}"))?;
    if let Some(error) = frame.get("error") {
        return Err(format!("hooks/list refused: {error}"));
    }
    let data = frame
        .pointer("/result/data")
        .and_then(Value::as_array)
        .ok_or_else(|| "hooks/list answered without data".to_string())?;
    let hooks: Vec<Value> = data
        .iter()
        .flat_map(|entry| {
            entry
                .get("hooks")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        })
        .collect();
    Ok(hooks)
}

/// The rows whose plugin owns them: `fno@`-prefixed plugin ids only.
fn fno_rows(hooks: &[Value]) -> Vec<FnoHook> {
    hooks
        .iter()
        .filter_map(|hook| FnoHook::deserialize(hook).ok())
        .filter(|hook| hook.plugin_id.starts_with(FNO_PLUGIN_PREFIX))
        .collect()
}

/// The TUI-shaped trust write: one `config/batchWrite` upsert of
/// `hooks.state.{key}.trusted_hash = current_hash`, with
/// `reload_user_config: true` so the daemon re-reads its own config. codex
/// splits the combined "<declaration>/<content>" server-side.
async fn write_hook_trust(
    sink: &mut crate::codex_inject::AppServerSink,
    stream: &mut crate::codex_inject::AppServerStream,
    fno: &[FnoHook],
) -> Result<(), String> {
    let mut state: serde_json::Map<String, Value> = serde_json::Map::new();
    for hook in fno
        .iter()
        .filter(|h| h.refused() && h.plugin_id == PLUGIN_ID)
    {
        state.insert(hook.key.clone(), json!({"trusted_hash": hook.current_hash}));
    }
    if state.is_empty() {
        return Ok(());
    }
    sink.send(Message::Text(
        json!({
            "id": "fno-hook-trust-write",
            "method": "config/batchWrite",
            "params": {
                "edits": [{
                    "keyPath": "hooks.state",
                    "value": Value::Object(state),
                    "mergeStrategy": "upsert",
                }],
                "filePath": null,
                "expectedVersion": null,
                "reloadUserConfig": true,
            }
        })
        .to_string()
        .into(),
    ))
    .await
    .map_err(|error| format!("config/batchWrite send: {error}"))?;
    let raw = tokio::time::timeout(
        REQUEST_TIMEOUT,
        crate::codex_inject::read_until_id(stream, &json!("fno-hook-trust-write")),
    )
    .await
    .map_err(|_| "config/batchWrite timed out".to_string())?
    .map_err(str::to_string)?;
    let frame: Value = serde_json::from_str(&raw).map_err(|e| format!("batchWrite frame: {e}"))?;
    if let Some(error) = frame.get("error") {
        return Err(format!("config/batchWrite refused: {error}"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

/// `fno-agent plugin-install codex --trust-hooks [--check] [--json]`.
/// `--check` exits 0 and the status string carries the verdict. A refresh that
/// leaves a hook refused exits 1.
pub fn run_cli(check_only: bool, json_out: bool) -> i32 {
    let home = crate::codex_converge::codex_home();
    let report = if check_only {
        check_running(&home)
    } else {
        trust(&home)
    };
    let failure = report.failure().filter(|_| !check_only);
    if json_out {
        println!("{}", serde_json::to_string(&report).unwrap_or_default());
    } else if failure.is_none() {
        print_human(&report);
    }
    if let Some(line) = failure {
        eprintln!("{line}");
        return 1;
    }
    0
}

fn print_human(report: &HookTrustReport) {
    match report.status {
        "ok" => println!(
            "codex hook trust: ok ({} fno hooks trusted)",
            report.trusted
        ),
        "untrusted" => println!(
            "codex hook trust: {} of {} fno hooks untrusted; run `fno doctor --codex-hooks --fix`",
            report.not_trusted, report.checked
        ),
        "unsupported" => println!(
            "codex hook trust: skipped ({}); run `fno doctor --codex-hooks --fix`",
            report
                .reason
                .as_deref()
                .unwrap_or("codex has no hooks/list")
        ),
        status => println!(
            "codex hook trust: skipped ({}); run `fno doctor --codex-hooks --fix`",
            report.reason.as_deref().unwrap_or(status)
        ),
    }
}

#[cfg(test)]
#[path = "codex_hook_trust_tests.rs"]
mod tests;
