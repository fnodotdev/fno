//! The doctor report: `build_report` and its collectors, the verdict, and
//! the blockers, ported from the deleted `cli/src/fno/doctor.py`. Field
//! order in the JSON follows the Python dict's insertion order (the frozen
//! goldens pin it); every collector degrades to a named-unknown shape, never
//! to a green.

mod advisors;
mod codex;
mod collectors;
mod dl_bus;
mod dl_hooks;
mod dl_report;
mod hooks_probe;
mod ops;
mod surface;

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Map, Value};

use super::{bounded_command, echo_stderr};

pub(crate) use advisors::*;
pub(crate) use codex::*;
pub(crate) use collectors::*;
pub(crate) use dl_bus::*;
pub(crate) use dl_report::*;
pub(crate) use hooks_probe::*;
pub(crate) use ops::*;
pub(crate) use surface::*;

// ---------------------------------------------------------------------------
// Transports
// ---------------------------------------------------------------------------

pub(crate) fn which(program: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(program);
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

pub(crate) fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

pub(crate) fn auto_mode_rules(settings: &Path) -> Value {
    let settings_path = settings.display().to_string();
    match crate::cli_hooks::claude_auto_mode_allow_status(settings) {
        Ok(true) => json!({"status": "present", "settings_path": settings_path}),
        Ok(false) => json!({
            "status": "missing",
            "settings_path": settings_path,
            "next_action": "fno doctor --fix",
        }),
        Err(detail) => {
            json!({"status": "unknown", "settings_path": settings_path, "detail": detail})
        }
    }
}

pub(crate) fn repair_auto_mode_rules(
    settings: &Path,
    status: &str,
    fix: bool,
    json: bool,
) -> Option<crate::cli_hooks::InstallResult> {
    if !fix || json || status != "missing" {
        return None;
    }
    Some(crate::cli_hooks::install_claude_auto_mode_allow(settings))
}

pub(crate) fn claude_otel_env(settings: &Path) -> (&'static str, Value) {
    let settings_path = settings.display().to_string();
    if !crate::cli_hooks::telemetry_claude_otel_enabled() {
        return (
            "disabled",
            json!({"status": "disabled", "settings_path": settings_path}),
        );
    }
    match crate::cli_hooks::claude_otel_env_status(settings, &crate::cli_hooks::otel_port_file()) {
        Ok(true) => (
            "present",
            json!({"status": "present", "settings_path": settings_path}),
        ),
        Ok(false) => (
            "missing",
            json!({
                "status": "missing",
                "settings_path": settings_path,
                "next_action": "fno doctor --fix",
            }),
        ),
        Err(detail) => (
            "unknown",
            json!({"status": "unknown", "settings_path": settings_path, "detail": detail.0}),
        ),
    }
}

/// The Claude settings' WorktreeRemove hook against the installed plugin's
/// own copy of the script. Read-only: nothing here writes settings, and the
/// key stays out of Blockers, so every non-stale reading stays silent (the
/// human arm prints only `stale_copy`). On stale_copy the row carries the
/// wired script's own path beside the settings and installed paths.
pub(crate) fn wired_worktree_remove(settings: &Path, installed: &Path) -> Value {
    let (status, wired_script) = wired_worktree_remove_at(settings, installed);
    json!({
        "status": status,
        "wired_script": wired_script.unwrap_or_default(),
        "settings_path": settings.display().to_string(),
        "installed_script": installed.display().to_string(),
    })
}

/// The classification with the installed path injected, so tests stage
/// tempdirs instead of reading the machine's plugin install. The wired
/// script's path rides with the status: the classifier learns it mid-walk,
/// and only `stale_copy` prints a row, so only it carries a path.
pub(crate) fn wired_worktree_remove_at(
    settings: &Path,
    installed: &Path,
) -> (&'static str, Option<String>) {
    let bytes = match std::fs::read(settings) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return ("absent", None),
        Err(_) => return ("unreadable", None),
    };
    let view: ClaudeSettingsView = match serde_json::from_slice(&bytes) {
        Ok(view) => view,
        Err(_) => return ("unreadable", None),
    };
    let Some(wired) = wired_from_view(&view) else {
        return ("absent", None);
    };
    let wired_path = Path::new(&wired);
    if !wired_path.is_file() {
        return ("gone", None);
    }
    if !wired_in_fno_tree(wired_path) {
        return ("foreign", None);
    }
    let wired_bytes = match std::fs::read(wired_path) {
        Ok(bytes) => bytes,
        Err(_) => return ("unreadable", None),
    };
    let installed_bytes = match std::fs::read(installed) {
        Ok(bytes) => bytes,
        Err(_) => return ("installed_missing", None),
    };
    if wired_bytes == installed_bytes {
        ("healthy", None)
    } else {
        ("stale_copy", Some(wired))
    }
}

/// The first hook command across the WorktreeRemove groups that runs an fno
/// worktree-remove script, by token. Per group the walk runs `find_map`
/// over `hooks[].command` and skips every non-matching command, mirroring
/// the installer's own walk in `install_claude_worktree_remove`: a person's
/// own hook ahead of fno's does not hide the entry, and a group-level
/// `command` (which the installer never reads and its re-point never
/// replaces) never counts.
fn wired_from_view(view: &ClaudeSettingsView) -> Option<String> {
    view.hooks
        .as_ref()
        .and_then(|h| h.worktree_remove.as_ref())?
        .iter()
        .find_map(|entry| {
            entry.hooks.as_ref()?.iter().find_map(|spec| {
                crate::cli_hooks::worktree_script(spec.command.as_deref().unwrap_or(""))
            })
        })
}

/// An fno tree by manifest: the wired script's hooks dir parent carries a
/// plugin manifest whose `name` is fno. Folder names lie; the manifest does
/// not.
fn wired_in_fno_tree(wired: &Path) -> bool {
    let Some(root) = wired.parent().and_then(Path::parent) else {
        return false;
    };
    let manifest = root.join(".claude-plugin").join("plugin.json");
    let Ok(bytes) = std::fs::read(&manifest) else {
        return false;
    };
    let view: PluginManifestName = serde_json::from_slice(&bytes).unwrap_or_default();
    view.name.as_deref() == Some("fno")
}

/// The one slice of Claude settings this check reads, leniently: a missing
/// or mistyped field reads None, never a failed parse (docs/rust-style.md
/// R1). The full settings shape stays unmodeled on purpose.
#[derive(serde::Deserialize, Default)]
struct ClaudeSettingsView {
    #[serde(default, deserialize_with = "crate::lenient_de::opt_struct")]
    hooks: Option<ClaudeHooksView>,
}

#[derive(serde::Deserialize, Default)]
struct ClaudeHooksView {
    #[serde(
        default,
        rename = "WorktreeRemove",
        deserialize_with = "crate::lenient_de::opt_vec_lenient"
    )]
    worktree_remove: Option<Vec<WorktreeHookEntry>>,
}

#[derive(serde::Deserialize, Default)]
struct WorktreeHookEntry {
    #[serde(default, deserialize_with = "crate::lenient_de::opt_vec_lenient")]
    hooks: Option<Vec<WorktreeHookSpec>>,
}

#[derive(serde::Deserialize, Default)]
struct WorktreeHookSpec {
    #[serde(default, deserialize_with = "crate::lenient_de::opt_string")]
    command: Option<String>,
}

/// The plugin manifest that marks a directory an fno tree.
#[derive(serde::Deserialize, Default)]
struct PluginManifestName {
    #[serde(default, deserialize_with = "crate::lenient_de::opt_string")]
    name: Option<String>,
}

/// The telemetry keys a `ps eww` env dump lacks. One key alone is not proof:
/// a daemon born with a partial env still reports nothing usable.
pub(crate) fn missing_otel_keys(env: &str) -> Vec<&'static str> {
    // An endpoint that is not fno's loopback receiver is the operator's own
    // collector: the settings writer leaves it alone, so the probe only asks
    // that telemetry is on.
    let operator_owned = env
        .split_whitespace()
        .find_map(|token| {
            token
                .strip_prefix(crate::claude_otel_env::LOGS_ENDPOINT)
                .and_then(|rest| rest.strip_prefix('='))
        })
        .is_some_and(|url| !url.starts_with("http://127.0.0.1:"));
    let required = if operator_owned {
        &crate::claude_otel_env::KEYS[..1]
    } else {
        &crate::claude_otel_env::KEYS[..]
    };
    required
        .iter()
        .copied()
        .filter(|key| {
            !env.split_whitespace().any(|token| {
                token
                    .strip_prefix(key)
                    .is_some_and(|rest| rest.starts_with('='))
            })
        })
        .collect()
}

/// The running claude daemon's own env: a daemon keeps the env it was born
/// with, so a settings fix does not reach it until it restarts.
/// The pid is `Some` only when a running daemon lacks the keys.
pub(crate) fn claude_daemon_otel() -> (Option<String>, Value) {
    use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
    use std::process::{Command, Stdio};
    let run = |program: &str, args: &[&str]| {
        Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output_bounded(LOCAL_SECS)
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let pid = run("claude", &["daemon", "status"]).and_then(|text| {
        text.lines()
            .find_map(|line| line.strip_prefix("pid:"))
            .map(|pid| pid.trim().to_string())
    });
    let Some(pid) = pid.filter(|pid| pid.parse::<u32>().is_ok()) else {
        return (None, json!({"status": "none"}));
    };
    match run("ps", &["eww", "-o", "command=", "-p", &pid]) {
        Some(env) if env.contains("HOME=") => {
            let absent = missing_otel_keys(&env);
            if absent.is_empty() {
                (None, json!({"status": "present", "pid": pid}))
            } else {
                let finding = json!({"status": "missing", "pid": pid, "missing_keys": absent});
                (Some(pid), finding)
            }
        }
        _ => (None, json!({"status": "unknown", "pid": pid})),
    }
}

pub(crate) fn repair_claude_otel_env(
    settings: &Path,
    status: &str,
    fix: bool,
    json: bool,
) -> Option<crate::cli_hooks::InstallResult> {
    if !fix || json || status != "missing" {
        return None;
    }
    Some(crate::cli_hooks::install_claude_otel_env(
        settings,
        &crate::cli_hooks::otel_port_file(),
    ))
}

/// The store the backlog reads: the db twin of the graph.json anchor, on
/// `fno.paths.place_anchor`'s ladder (a root mid-migration answers the store
/// it actually holds).
pub(crate) fn graph_store_path() -> PathBuf {
    let root = collectors::state_dir();
    if root.join("db").join("graph.db").exists() {
        return root.join("db").join("graph.db");
    }
    if root.join("graph.db").exists() {
        return root.join("graph.db");
    }
    root.join("db").join("graph.db")
}

/// One line when the primary of the shared backlog is busy for an hour: the
/// changes of this machine wait, and no command of the writer fails for it.
/// The send step in `backlog_share.rs` keeps the mark while the answer is busy.
pub(crate) fn busy_primary_line(store: &Path) -> Option<String> {
    const HOUR_MS: u128 = 60 * 60 * 1000;
    let since: String = crate::store_conn::open_read(store)
        .ok()?
        .query_row(
            "SELECT value FROM graph_meta WHERE key = 'backlog_share_busy_since'",
            [],
            |row| row.get(0),
        )
        .ok()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis();
    let waited = now.checked_sub(since.parse().ok()?)?;
    (waited >= HOUR_MS).then(|| {
        format!(
            "fno doctor: the shared backlog's primary answers busy for {} h, so this machine's \
             changes wait. Check it: `fno agent claim backlog probe`.",
            waited / HOUR_MS
        )
    })
}

pub(crate) fn codex_home() -> PathBuf {
    match std::env::var_os("CODEX_HOME") {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => home_dir().join(".codex"),
    }
}

/// The native front door: PATH first, then the cargo install.
pub(crate) fn front_door() -> Option<String> {
    if let Some(found) = which("fno") {
        return Some(found);
    }
    let cargo_home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".cargo"));
    let candidate = cargo_home.join("bin").join("fno");
    candidate
        .is_file()
        .then(|| candidate.to_string_lossy().into_owned())
}

/// Resolve `fno-agent` in the `resolve_binary` order (env, sibling of this
/// binary, PATH, FRONT env, cargo-dev target; the bundled-wheel leg has no
/// native analog). Newest runnable candidate wins inside a finder group.
pub(crate) fn resolve_binary() -> Option<String> {
    fn runnable(path: &Path) -> bool {
        path.is_file()
            && std::fs::metadata(path)
                .map(|m| {
                    use std::os::unix::fs::PermissionsExt;
                    m.permissions().mode() & 0o111 != 0
                })
                .unwrap_or(false)
    }
    // env override (FNO_AGENT_BIN), empty or non-executable falls through.
    if let Some(raw) = std::env::var_os("FNO_AGENT_BIN") {
        let raw = raw.to_string_lossy().into_owned();
        if !raw.trim().is_empty() {
            let candidate = shellexpand_home(&raw);
            if runnable(&candidate) {
                return Some(candidate.to_string_lossy().into_owned());
            }
        }
    }
    // sibling of the running binary (the co-installed cargo pair).
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("fno-agent");
            if runnable(&sibling) {
                return Some(sibling.to_string_lossy().into_owned());
            }
        }
    }
    if let Some(found) = which("fno-agent") {
        return Some(found);
    }
    // FNO_AGENT_FRONT (the smoke lanes' export), behind PATH.
    if let Some(raw) = std::env::var_os("FNO_AGENT_FRONT") {
        let raw = raw.to_string_lossy().into_owned();
        if !raw.trim().is_empty() {
            let candidate = shellexpand_home(&raw);
            if runnable(&candidate) {
                return Some(candidate.to_string_lossy().into_owned());
            }
        }
    }
    // cargo dev target under the nearest repo ancestor (newest wins).
    let cwd = std::env::current_dir().ok()?;
    let mut root = cwd.as_path();
    loop {
        let marker = root.join("Cargo.toml");
        let crates = root.join("crates");
        if marker.is_file() || (crates.is_dir() && root.join("crates/fno-agent").is_dir()) {
            let candidates = [
                root.join("crates/fno-agent/target/release/fno-agent"),
                root.join("target/release/fno-agent"),
                root.join("crates/fno-agent/target/debug/fno-agent"),
                root.join("target/debug/fno-agent"),
            ];
            let best = candidates.iter().filter(|c| runnable(c)).max_by_key(|c| {
                std::fs::metadata(c)
                    .and_then(|m| m.modified())
                    .map(|t| {
                        t.duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_millis())
                            .unwrap_or(0)
                    })
                    .unwrap_or(0)
            });
            if let Some(found) = best {
                return Some(found.to_string_lossy().into_owned());
            }
        }
        root = root.parent()?;
    }
}

fn shellexpand_home(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        return home_dir().join(rest);
    }
    PathBuf::from(raw)
}

/// One `fno-agent <command>` round-trip: JSON payload in, parsed JSON out
/// (the `command_call` shape). The caller resolves the binary (pass
/// `resolve_binary()`); the argument keeps tests off process-env mutation,
/// which would race every other test in the threaded suite.
pub(crate) fn command_call(
    command: &[&str],
    payload: Value,
    timeout_secs: u64,
    binary: Option<&str>,
) -> Result<Value, String> {
    let Some(binary) = binary else {
        return Err("the fno-agent binary was not found; reinstall fno, run `fno update --rust`, or set FNO_AGENT_BIN".to_string());
    };
    let mut argv: Vec<&str> = vec![binary];
    argv.extend(command.iter().map(|s| *s));
    let input = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into());
    let mut child = match Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => return Err(format!("fno-agent {} failed: {e}", argv[1..].join(" "))),
    };
    use std::io::Write as _;
    // take() drops the write end after the write: fno-agent doors read
    // stdin to EOF (sync-canonical's read_to_string), so a held write end
    // deadlocks the pair and every round-trip burns its full deadline
    // (the fresh-install doctor stall).
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input.as_bytes());
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if std::time::Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(format!(
                    "fno-agent {} failed: timed out after {timeout_secs}s",
                    argv[1..].join(" ")
                ));
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(20)),
            Err(e) => break Err(format!("fno-agent {} failed: {e}", argv[1..].join(" "))),
        }
    };
    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(mut out) = child.stdout.take() {
        use std::io::Read;
        let _ = out.read_to_string(&mut stdout);
    }
    if let Some(mut err) = child.stderr.take() {
        use std::io::Read;
        let _ = err.read_to_string(&mut stderr);
    }
    let status = status?;
    if !status.success() {
        let detail = stderr.trim().chars().take(200).collect::<String>();
        return Err(format!(
            "fno-agent {} exited {}: {detail}",
            argv[1..].join(" "),
            status.code().unwrap_or(-1)
        ));
    }
    serde_json::from_str(&stdout)
        .map_err(|e| format!("fno-agent {} bad output: {e}", argv[1..].join(" ")))
}

/// One `fno-agent <command> <args...>` exec capturing stdout, with the
/// exit code returned beside it (`call_binary_json`'s shape for transports
/// that answer non-JSON or nonzero).
pub(crate) fn call_binary_json(
    command: &str,
    args: &[&str],
    timeout_secs: u64,
) -> (Option<String>, Value) {
    let Some(binary) = resolve_binary() else {
        return (
            Some("the fno-agent binary was not found".to_string()),
            Value::Null,
        );
    };
    let mut argv: Vec<String> = vec![binary, command.to_string()];
    argv.extend(args.iter().map(|s| s.to_string()));
    let mut child = match Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => return (Some(format!("{command} failed: {e}")), Value::Null),
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if std::time::Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return (Some(format!("{command} timed out")), Value::Null);
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(20)),
            Err(_) => return (Some(format!("{command} failed to run")), Value::Null),
        }
    };
    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(mut out) = child.stdout.take() {
        use std::io::Read;
        let _ = out.read_to_string(&mut stdout);
    }
    if let Some(mut err) = child.stderr.take() {
        use std::io::Read;
        let _ = err.read_to_string(&mut stderr);
    }
    if !status.success() {
        return (
            Some(format!(
                "{command} exited {}: {}",
                status.code().unwrap_or(-1),
                stderr.trim()
            )),
            Value::Null,
        );
    }
    match serde_json::from_str(&stdout) {
        Ok(v) => (None, v),
        Err(_) => (
            Some(format!("{command} emitted unparseable output")),
            Value::Null,
        ),
    }
}

/// Read a JSON file as an object.
pub(crate) fn read_json_object(path: &Path) -> Option<Map<String, Value>> {
    let text = std::fs::read_to_string(path).ok()?;
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// The probes feed (`fno update --check` payload, read in process)
// ---------------------------------------------------------------------------

/// The memoized readiness payload the collectors read (the PR 2943 shape).
pub(crate) struct Probes(Value);

impl Probes {
    /// One readiness read per source argument per process: each read spawns
    /// source-pin, census, mux ls and version probes, and a report asks
    /// for it from a dozen collectors.
    pub(crate) fn compute(source: Option<&str>) -> Probes {
        use std::collections::HashMap;
        use std::sync::{Mutex, OnceLock};
        static CACHE: OnceLock<Mutex<HashMap<Option<String>, Value>>> = OnceLock::new();
        let cache = CACHE.get_or_init(Default::default);
        let key = source.map(str::to_string);
        if let Some(hit) = cache.lock().ok().and_then(|c| c.get(&key).cloned()) {
            return Probes(hit);
        }
        let path = source.map(PathBuf::from);
        let value = crate::doctor_update::update_readiness(path.as_deref());
        if let Ok(mut c) = cache.lock() {
            c.insert(key, value.clone());
        }
        Probes(value)
    }
    pub(crate) fn get(&self, key: &str) -> Value {
        self.0
            .get("probes")
            .and_then(|p| p.get(key))
            .cloned()
            .unwrap_or(Value::Null)
    }
    fn or_empty(&self, key: &str) -> Vec<Value> {
        match self.get(key) {
            Value::Array(items) => items,
            _ => Vec::new(),
        }
    }
    pub(crate) fn or_empty_vec(&self, key: &str) -> Vec<Value> {
        self.or_empty(key)
    }
    pub(crate) fn str_field(&self, key: &str) -> Option<String> {
        match self.get(key) {
            Value::String(s) if !s.is_empty() => Some(s),
            _ => None,
        }
    }
    fn bool_field(&self, key: &str) -> bool {
        matches!(self.get(key), Value::Bool(true))
    }
}

// ---------------------------------------------------------------------------
// plugin-file
// ---------------------------------------------------------------------------

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn plugin_file_report(active_raw: &str) -> Value {
    let active_path = PathBuf::from(active_raw);
    let active_path = match active_path.expand_home().canonicalize() {
        Ok(p) => p,
        // A nonexistent path stays literal (Python resolve() never raises).
        Err(_) => active_path.expand_home(),
    };
    let parts: Vec<String> = active_path
        .iter()
        .map(|c| c.to_string_lossy().into_owned())
        .collect();
    let relative_path: Option<String> = if parts.len() >= 3
        && parts[parts.len() - 3] == "skills"
        && !parts[parts.len() - 2].is_empty()
        && parts[parts.len() - 1] == "SKILL.md"
    {
        Some(
            parts[parts.len() - 3..]
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join("/"),
        )
    } else {
        None
    };
    let unknown = |detail: &str| -> Value {
        json!({
            "record": "PLUGIN_FILE_UNKNOWN",
            "status": "unknown",
            "active_path": active_path.to_string_lossy(),
            "relative_path": relative_path.clone(),
            "detail": detail,
        })
    };
    let Some(relative) = relative_path.clone() else {
        return unknown("active path must end in skills/<name>/SKILL.md");
    };
    let Some(source) = resolve_source(None) else {
        return unknown("source checkout could not be resolved");
    };
    let source_path = source
        .join(&relative)
        .is_file()
        .then(|| source.join(&relative))
        .unwrap_or_else(|| source.parent().unwrap_or(&source).join(&relative));
    let (active_bytes, source_bytes) =
        match (std::fs::read(&active_path), std::fs::read(&source_path)) {
            (Ok(a), Ok(s)) => (a, s),
            (Err(e), _) | (_, Err(e)) => {
                let mut rep = unknown(&format!("could not read active/source bytes: {e}"));
                if let Value::Object(map) = &mut rep {
                    map.insert(
                        "source_path".into(),
                        Value::String(source_path.to_string_lossy().into_owned()),
                    );
                    // keep the field order: source_path after relative_path, detail last
                    if let Some(detail) = map.remove("detail") {
                        map.insert("detail".into(), detail);
                    }
                }
                return rep;
            }
        };
    let active_digest = sha256_hex(&active_bytes);
    let source_digest = sha256_hex(&source_bytes);
    let stale = active_digest != source_digest;
    let mut rep = json!({
        "record": if stale { "PLUGIN_FILE_STALE" } else { "PLUGIN_FILE_FRESH" },
        "status": if stale { "stale" } else { "fresh" },
        "active_path": active_path.to_string_lossy(),
        "relative_path": relative_path,
        "source_path": source_path.to_string_lossy(),
        "active_digest": active_digest,
        "source_digest": source_digest,
    });
    if stale && is_claude_plugin_cache(&active_path) {
        // A cache under the pre-rename "footnote" marketplace updates by its old id.
        let posix = active_path.to_string_lossy();
        let plugin_id = if posix.contains("/.claude/plugins/cache/footnote/") {
            "fno@footnote"
        } else if posix.contains("/.claude/plugins/cache/fno-dev/") {
            "fno@fno-dev"
        } else {
            "fno@fno"
        };
        if let Value::Object(map) = &mut rep {
            map.insert(
                "detail".into(),
                Value::String(format!(
                    "active Claude plugin bytes are stale; review can continue; run `claude plugin update {plugin_id}`, then restart the session; `fno update` does NOT refresh this artifact"
                )),
            );
        }
    }
    rep
}

fn is_claude_plugin_cache(path: &Path) -> bool {
    let parts: Vec<String> = path
        .iter()
        .map(|c| c.to_string_lossy().into_owned())
        .collect();
    if parts.len() < 3 {
        return false;
    }
    (0..=parts.len() - 3).any(|i| parts[i..i + 3] == [".claude", "plugins", "cache"])
}

pub(crate) fn plugin_file_text(rep: &Value) -> String {
    let record = rep.get("record").and_then(Value::as_str).unwrap_or("");
    let relative = rep
        .get("relative_path")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let mut fields = vec![record.to_string(), format!("path={relative}")];
    if let (Some(a), Some(s)) = (
        rep.get("active_digest").and_then(Value::as_str),
        rep.get("source_digest").and_then(Value::as_str),
    ) {
        fields.push(format!("active_sha256={a}"));
        fields.push(format!("source_sha256={s}"));
    }
    if let Some(detail) = rep.get("detail").and_then(Value::as_str) {
        fields.push(detail.to_string());
    }
    fields.join(" ")
}

// ---------------------------------------------------------------------------
// Source resolution + the verdict
// ---------------------------------------------------------------------------

pub(crate) fn resolve_source(source: Option<&str>) -> Option<PathBuf> {
    let explicit = source.map(PathBuf::from);
    let probes = Probes::compute(source);
    let probe = probes.str_field("source");
    match (explicit, probe) {
        (_, Some(p)) => Some(PathBuf::from(p)),
        (Some(e), None) => Some(e),
        (None, None) => None,
    }
}

pub(crate) fn cargo_bin_present() -> bool {
    Probes::compute(None).bool_field("cargo_bin")
}

/// The `_verdict` decision matrix (doctor.py:1921-2041), pure over its
/// inputs. Returns the insertion-ordered head of the report dict.
#[allow(clippy::too_many_arguments)]
pub(crate) fn verdict(
    source_resolved: bool,
    source_rev: Option<&str>,
    marker: Option<&str>,
    rust_binary: Option<String>,
    rust_installed_rev: Option<String>,
    rust_source_rev: Option<String>,
    cargo_bin_present: bool,
    deployed_config_keys: Option<Vec<String>>,
    source_config_keys: Option<Vec<String>>,
    component_statuses: &[(String, String)],
) -> Value {
    // `marker_stale`: the installed-rev marker the source update writes is
    // behind the source checkout, or the deployed config schema lacks keys.
    let mut marker_stale = false;
    let mut status = "unknown".to_string();

    if source_resolved && source_rev.is_some() && marker.is_some() {
        if marker == source_rev {
            status = "fresh".to_string();
        } else {
            marker_stale = true;
            status = "stale".to_string();
        }
    }

    let mut missing_config_keys: Vec<String> = Vec::new();
    if let (Some(deployed), Some(source_keys)) = (&deployed_config_keys, &source_config_keys) {
        missing_config_keys = source_keys
            .iter()
            .filter(|k| !deployed.contains(*k))
            .cloned()
            .collect();
        missing_config_keys.sort();
    }
    if !missing_config_keys.is_empty() {
        marker_stale = true;
        status = "stale".to_string();
    }

    let rust_stale = (cargo_bin_present
        && rust_installed_rev.is_some()
        && rust_source_rev.is_some()
        && rust_installed_rev != rust_source_rev)
        || component_statuses.iter().any(|(name, word)| {
            name.starts_with("fno-agent") && matches!(word.as_str(), "stale" | "missing" | "failed")
        });
    if rust_stale && status != "stale" {
        status = "stale".to_string();
    }

    let opt_str = |v: &Option<String>| match v {
        Some(s) => Value::String(s.clone()),
        None => Value::Null,
    };
    json!({
        "status": status,
        "marker_stale": marker_stale,
        "rust_stale": rust_stale,
        "missing_config_keys": missing_config_keys,
        "source_rev": opt_str(&source_rev.map(str::to_string)),
        "installed_rev": opt_str(&marker.map(str::to_string)),
        "rust_binary": opt_str(&rust_binary),
        "rust_installed_rev": opt_str(&rust_installed_rev),
        "rust_source_rev": opt_str(&rust_source_rev),
        "component_statuses": component_statuses.iter().map(|(name, word)| json!({
            "component": name,
            "status": word,
        })).collect::<Vec<_>>(),
    })
}

/// `s(v)`: null-safe string field for a collector Value.
pub(crate) fn s(v: Option<&Value>) -> Value {
    match v {
        Some(Value::String(s)) if !s.is_empty() => Value::String(s.clone()),
        _ => Value::Null,
    }
}

// ---------------------------------------------------------------------------
// The blockers
// ---------------------------------------------------------------------------

pub(crate) struct Blockers(pub Vec<String>);

impl Blockers {
    pub(crate) fn of(rep: &Value) -> Blockers {
        let mut blockers: Vec<String> = Vec::new();
        if rep.get("status").and_then(Value::as_str) == Some("stale") {
            blockers.push(
                "installed fno is behind source; hooks run pre-HEAD bytes. Fix: fno doctor --fix"
                    .to_string(),
            );
        }
        let sync = rep
            .get("source_checkout_sync")
            .cloned()
            .unwrap_or(Value::Null);
        if sync.get("status").and_then(Value::as_str) == Some("behind") {
            let behind = sync.get("behind").and_then(Value::as_i64).unwrap_or(0);
            let unit = if behind == 1 { "commit" } else { "commits" };
            blockers.push(format!(
                "resolved source checkout is {behind} {unit} behind origin/main; freshness is relative to stale local source. Sync the checkout before trusting verification."
            ));
        }
        for agent in rep
            .get("launch_agents")
            .and_then(|a| a.get("dead"))
            .and_then(Value::as_array)
            .map(|a| a.clone())
            .unwrap_or_default()
        {
            let exit_code = agent.get("exit");
            let exit_word = match exit_code {
                Some(Value::Number(n)) => n.to_string(),
                _ => "exit unknown".to_string(),
            };
            blockers.push(format!(
                "LaunchAgent {} last exited {}.",
                agent.get("label").and_then(Value::as_str).unwrap_or(""),
                exit_word
            ));
        }
        let fd = rep.get("fd_limit").cloned().unwrap_or(Value::Null);
        if fd.get("verdict").and_then(Value::as_str) == Some("low") {
            if cfg!(target_os = "macos") {
                blockers.push(format!(
                    "open-file limit is low (launchd soft {}); reaches spawned workers only, not this shell.",
                    fd.get("launchd_soft").map(|v| v.to_string()).unwrap_or_else(|| "null".into())
                ));
            } else {
                #[derive(serde::Deserialize, Default)]
                struct FdHardFloor {
                    hard: Option<Value>,
                    threshold: Option<Value>,
                }
                let fdb: FdHardFloor = serde_json::from_value(fd.clone()).unwrap_or_default();
                blockers.push(format!(
                    "open-file hard limit is {}, at or under the {} floor; fno cannot raise the workers it starts past it.",
                    fdb.hard.map(|v| v.to_string()).unwrap_or_else(|| "null".into()),
                    fdb.threshold.map(|v| v.to_string()).unwrap_or_else(|| "1024".into()),
                ));
            }
        }
        let disk = rep.get("disk_free").cloned().unwrap_or(Value::Null);
        if disk.get("verdict").and_then(Value::as_str) == Some("low") {
            blockers.push(format!(
                "free disk is {} GB, under the {} GB floor; builds, stores and downloads fail near zero. Fix: fno doctor reclaim --apply",
                disk.get("free_gb").map(|v| v.to_string()).unwrap_or_default(),
                disk.get("floor_gb").map(|v| v.to_string()).unwrap_or_default(),
            ));
        }
        if let Some(late) = rep.pointer("/build_cap").and_then(Value::as_str) {
            blockers.push(format!("{late}."));
        }
        let git = rep.get("git_version").cloned().unwrap_or(Value::Null);
        if git.get("verdict").and_then(Value::as_str) == Some("old") {
            blockers.push(format!(
                "git {} is under 2.31: internal readers still take its echoed --path-format flag as a repo root. Fix: upgrade git.",
                git.get("version").and_then(Value::as_str).unwrap_or("?")
            ));
        }
        let ph = rep.get("plugin_hooks").cloned().unwrap_or(Value::Null);
        if ph.get("failed").and_then(Value::as_i64).unwrap_or(0) > 0 {
            blockers.push(format!(
                "{} plugin hook(s) cannot launch.",
                ph.get("failed").and_then(Value::as_i64).unwrap_or(0)
            ));
        }
        for root in rep
            .get("plugin_cache")
            .and_then(|pc| pc.get("roots"))
            .and_then(Value::as_array)
            .map(|a| a.clone())
            .unwrap_or_default()
        {
            if let Some(blocker) = root.get("blocker").and_then(Value::as_str) {
                blockers.push(blocker.to_string());
            }
        }
        Blockers(blockers)
    }
}

pub(crate) fn emit_blockers(blockers: &[String], err: bool) {
    let mut lines = vec![format!(
        "fno doctor: {} BLOCKER(S) - these will make the fleet misbehave:",
        blockers.len()
    )];
    for (i, line) in blockers.iter().enumerate() {
        lines.push(format!("  {}. {line}", i + 1));
    }
    for line in &lines {
        if err {
            echo_stderr(line);
        } else {
            println!("{line}");
        }
    }
}

/// `Path::expanduser` for the collectors that take a user path.
pub(crate) trait ExpandHome {
    fn expand_home(&self) -> PathBuf;
}

impl ExpandHome for Path {
    fn expand_home(&self) -> PathBuf {
        if let Ok(rest) = self.strip_prefix("~") {
            return home_dir().join(rest);
        }
        self.to_path_buf()
    }
}

impl ExpandHome for PathBuf {
    fn expand_home(&self) -> PathBuf {
        self.as_path().expand_home()
    }
}

#[cfg(test)]
mod tests {
    use super::Blockers;
    use serde_json::json;
    use std::path::{Path, PathBuf};

    #[test]
    #[cfg(not(target_os = "macos"))]
    fn off_macos_low_fd_limit_names_no_launchd_word() {
        let rep = json!({"fd_limit": {"verdict": "low", "hard": 1024, "threshold": 1024}});
        let blockers = Blockers::of(&rep).0;
        assert!(blockers.iter().any(|b| b.contains("open-file hard limit")));
        assert!(blockers.iter().all(|b| {
            !b.contains("launchctl") && !b.contains("launchd") && !b.contains("LaunchDaemon")
        }));
    }

    /// The case matrix over tempdirs: only `stale_copy` carries a row, and
    /// every arm leaves the settings bytes alone. No real settings file is
    /// read or written.
    #[test]
    fn worktree_remove_hook_matrix() {
        use std::fs;
        let root = std::env::temp_dir().join(format!(
            "fno-doctor-wtr-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let installed = write_wtr_tree(&root, "installed", Some(b"installed bytes"));
        let stale = write_wtr_tree(&root, "stale", Some(b"wired bytes"));
        let healthy = write_wtr_tree(&root, "healthy", Some(b"installed bytes"));
        let foreign = write_wtr_tree(&root, "foreign", Some(b"x"));
        fs::write(
            foreign.join(".claude-plugin/plugin.json"),
            br#"{"name": "other"}"#,
        )
        .unwrap();
        let installed_script = installed.join("hooks/worktree-remove.sh");
        let mut written: Vec<(PathBuf, String)> = Vec::new();
        let script_in =
            |tree: &PathBuf| tree.join("hooks/worktree-remove.sh").display().to_string();
        let stale_settings =
            write_wtr_settings(&root, &mut written, "stale.json", Some(&stale), true);
        let healthy_settings =
            write_wtr_settings(&root, &mut written, "healthy.json", Some(&healthy), false);
        let foreign_settings =
            write_wtr_settings(&root, &mut written, "foreign.json", Some(&foreign), false);
        let gone_tree = root.join("missing-tree");
        let gone_settings =
            write_wtr_settings(&root, &mut written, "gone.json", Some(&gone_tree), false);
        let empty_settings = write_wtr_settings(&root, &mut written, "empty.json", None, false);
        let garbage_settings = root.join("garbage.json");
        fs::write(&garbage_settings, "not json").unwrap();
        written.push((garbage_settings.clone(), "not json".into()));
        let unwritten_settings = root.join("unwritten.json");
        let missing_installed = root.join("missing-install/hooks/worktree-remove.sh");
        let line_of = |settings: &PathBuf, inst: &PathBuf| {
            super::super::human::worktree_remove_hook_line(&json!({
                "worktree_remove_hook": super::wired_worktree_remove(settings, inst),
            }))
        };
        let finding = super::wired_worktree_remove(&stale_settings, &installed_script);
        assert_eq!(
            finding,
            json!({
                "status": "stale_copy",
                "wired_script": script_in(&stale),
                "settings_path": stale_settings.display().to_string(),
                "installed_script": installed_script.display().to_string(),
            })
        );
        let line = line_of(&stale_settings, &installed_script).unwrap();
        assert!(line.contains(stale_settings.to_str().unwrap()), "{line}");
        assert!(line.contains(&script_in(&stale)), "{line}");
        assert!(
            line.contains(&installed_script.display().to_string()),
            "{line}"
        );
        assert!(
            line.contains(
                "fno config setup cli-hooks --claude --no-codex --no-gemini --no-cursor --no-grok"
            ),
            "{line}"
        );
        for (settings, inst, expect) in [
            (&healthy_settings, &installed_script, "healthy"),
            (&unwritten_settings, &installed_script, "absent"),
            (&empty_settings, &installed_script, "absent"),
            (&garbage_settings, &installed_script, "unreadable"),
            (&gone_settings, &installed_script, "gone"),
            (&foreign_settings, &installed_script, "foreign"),
            (&stale_settings, &missing_installed, "installed_missing"),
        ] {
            let (status, wired) = super::wired_worktree_remove_at(settings, inst);
            assert_eq!(status, expect);
            assert!(wired.is_none(), "{expect} must not carry a path");
            assert_eq!(line_of(settings, inst), None, "{expect} must print no row");
        }
        for (path, body) in &written {
            assert_eq!(
                fs::read(path).unwrap(),
                body.as_bytes(),
                "{} must stay byte-identical",
                path.display()
            );
        }
        let _ = fs::remove_dir_all(&root);
    }

    /// One fno tree under the tempdir root: hooks dir, manifest named fno,
    /// and optionally the worktree-remove script with the given bytes.
    fn write_wtr_tree(root: &Path, name: &str, content: Option<&[u8]>) -> PathBuf {
        let tree = root.join(name);
        std::fs::create_dir_all(tree.join("hooks")).unwrap();
        std::fs::create_dir_all(tree.join(".claude-plugin")).unwrap();
        std::fs::write(
            tree.join(".claude-plugin/plugin.json"),
            br#"{"name": "fno"}"#,
        )
        .unwrap();
        if let Some(content) = content {
            std::fs::write(tree.join("hooks/worktree-remove.sh"), content).unwrap();
        }
        tree
    }

    /// One settings file under the tempdir root whose WorktreeRemove command
    /// names `tree`'s worktree-remove script; recorded for the byte-identity
    /// check that proves the run wrote nothing. `foreign_first` puts a
    /// person's own hook ahead of fno's inside the same group, the shape the
    /// installer's walk must see past.
    fn write_wtr_settings(
        root: &Path,
        written: &mut Vec<(PathBuf, String)>,
        name: &str,
        tree: Option<&PathBuf>,
        foreign_first: bool,
    ) -> PathBuf {
        let path = root.join(name);
        let command = |tree: &PathBuf| {
            format!(
                r#"{{"type": "command", "command": "bash {}"}}"#,
                tree.join("hooks/worktree-remove.sh").display()
            )
        };
        let body = match tree {
            Some(tree) if foreign_first => format!(
                r#"{{"hooks": {{"WorktreeRemove": [{{"hooks": [{}, {}]}}]}}}}"#,
                r#"{"type": "command", "command": "bash /x/own.sh"}"#,
                command(tree)
            ),
            Some(tree) => format!(
                r#"{{"hooks": {{"WorktreeRemove": [{{"hooks": [{}]}}]}}}}"#,
                command(tree)
            ),
            None => "{}".into(),
        };
        std::fs::write(&path, &body).unwrap();
        written.push((path.clone(), body));
        path
    }
}
