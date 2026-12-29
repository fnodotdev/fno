//! The doctor collectors: one machine read per advisory section, ported
//! from the deleted `cli/src/fno/doctor.py` at the field-order the frozen
//! goldens pin. Every collector degrades to a named-unknown shape.

#[allow(unused_imports)]
use crate::process_admission::{OutputBounded, LOCAL_SECS};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Value};

use super::super::bounded_command;
use super::{command_call, home_dir, resolve_binary, s, which, Probes};
use crate::process_admission::output_bounded as bounded_output;
// The sibling collectors: report re-exports every submodule, so one glob
// covers verdict (report's own) and the surface/dead-letter/advisory fns.
use super::*;

// ---------------------------------------------------------------------------
// The assembled report
// ---------------------------------------------------------------------------

pub(crate) struct Report {
    pub(crate) value: Value,
}

impl Report {
    /// `build_report` (doctor.py:4234): assemble the verdict plus every
    /// advisory section, in the frozen field order.
    pub(crate) fn build(source: Option<&str>) -> Report {
        let probes = Probes::compute(source);
        let src = probes.str_field("source").map(PathBuf::from);
        let source_resolved = src.is_some();
        let source_rev = source_resolved
            .then(|| probes.str_field("source_rev"))
            .flatten();
        let marker = probes.str_field("installed_rev");
        let rust = rust_report();
        let rust_src_rev = source_resolved
            .then(|| probes.str_field("rust_subtree_rev"))
            .flatten();
        let cargo_bin = cargo_bin_present_flag(&probes);

        let deployed_config_keys = deployed_config_keys();
        let source_config_keys = source_config_keys(src.as_deref());
        let components = component_convergence(src.as_deref(), &rust, &probes);
        let component_statuses = component_statuses(&components);

        let mut head = verdict(
            source_resolved,
            source_rev.as_deref(),
            marker.as_deref(),
            rust.get("binary")
                .and_then(Value::as_str)
                .map(str::to_string),
            rust.get("revision")
                .and_then(Value::as_str)
                .map(str::to_string),
            rust_src_rev.clone(),
            cargo_bin,
            deployed_config_keys,
            source_config_keys,
            &component_statuses,
        );
        if let Value::Object(map) = &mut head {
            map.insert("components".into(), Value::Array(components));
            for (k, v) in mux_front_door_report(&probes) {
                map.insert(k, v);
            }
            for (k, v) in gh_proxy_report() {
                map.insert(k, v);
            }
            map.insert("daemon_drift".into(), daemon_drift_warning());
            map.insert("index_lock".into(), index_lock_warning());
            map.insert(
                "unfinished_restart".into(),
                json!(fno_agent::paths::AgentsHome::from_env_opt()
                    .and_then(|home| fno_agent::restart_run::unfinished_restart(&home))),
            );
            map.insert(
                "mux_server_stale".into(),
                Value::Array(probes.or_empty_vec("mux_server_stale")),
            );
            map.insert(
                "running_components".into(),
                Value::Array(probes.or_empty_vec("running_components")),
            );
            map.insert("orphan_files".into(), Value::Array(orphan_report()));
            map.insert("pr_watch".into(), pr_watch_liveness());
            let status = agent_status();
            map.insert(
                "control_plane_arms".into(),
                control_plane_arms_report(&status),
            );
            map.insert("background_band".into(), background_band_report(&status));
            map.insert("web_bridge".into(), web_bridge_report());
            map.insert("fd_limit".into(), fd_limit_report());
            map.insert("dead_letter".into(), dead_letter_report());
            map.insert("codex_app_server".into(), super::codex_app_server_report());
            map.insert("managed_block".into(), managed_block_report());
            map.insert("harness_surface".into(), harness_surface_report());
            map.insert("plugin_hooks".into(), plugin_hooks_launch_report());
            map.insert("pre_push_hook".into(), pre_push_hook_report());
            map.insert("groom".into(), groom_health());
            map.insert("archive_id_collisions".into(), archive_id_collisions());
            map.insert("post_merge_sync".into(), post_merge_sync_health());
            map.insert("evals".into(), evals_summary());
            map.insert(
                "source_checkout_sync".into(),
                source_checkout_sync(src.as_deref()),
            );
            map.insert("launch_agents".into(), launch_agent_report());
            map.insert("disk_free".into(), disk_free_report());
            map.insert(
                "build_cap".into(),
                json!(fno_agent::cargo_build_owners::cap_warning()),
            );
            map.insert("git_version".into(), git_version_report());
            let plugin_cache = plugin_cache_report(&probes);
            let armed_manifests = auto_merge_armed_manifests();
            map.insert(
                "silent_switches".into(),
                silent_switch_report(&plugin_cache, &armed_manifests),
            );
            map.insert(
                "auto_merge_review_gap".into(),
                auto_merge_review_gap(&armed_manifests),
            );
            map.insert("merge_gating_optouts".into(), merge_gating_optout_report());
            map.insert("plugin_cache".into(), plugin_cache);
        }
        Report { value: head }
    }
}

// ---------------------------------------------------------------------------
// Verdict-input probes
// ---------------------------------------------------------------------------

/// The `_rust_report` shape: which binary `auto` resolves, plus the cargo
/// binary's crates/ rev (the verdict-driving one).
fn rust_report() -> Value {
    let binary = resolve_installed_binary();
    let binary_str = binary.clone();
    let cargo_str = Probes::compute(None).str_field("cargo_bin_path");
    let mut versions: HashMap<String, Value> = HashMap::new();
    let mut version_json = |path: &Option<String>| -> Value {
        match path {
            Some(p) => versions
                .entry(p.clone())
                .or_insert_with(|| binary_version_json(p))
                .clone(),
            None => Value::Null,
        }
    };
    let resolved_ver = version_json(&binary_str);
    let cargo_ver = if cargo_str == binary_str {
        resolved_ver.clone()
    } else {
        version_json(&cargo_str)
    };
    json!({
        "binary": binary_str,
        "revision": clean_rev(cargo_ver.get("crates_rev")),
        "binary_rev": clean_rev(resolved_ver.get("git_rev")),
    })
}

fn resolve_installed_binary() -> Option<String> {
    // The installed set only: sibling of this binary, then PATH. The cargo
    // dev target and $FNO_AGENT_BIN are deliberately absent, matching the
    // Python resolver's narrower installed-first contract.
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("fno-agent");
            if sibling.is_file() {
                return Some(sibling.to_string_lossy().into_owned());
            }
        }
    }
    which("fno-agent")
}

fn binary_version_json(binary: &str) -> Value {
    match bounded_output(Command::new(binary).args(["version", "--json"]), 10) {
        Ok(out) if out.status.code() == Some(0) => {
            serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap_or(Value::Null)
        }
        _ => Value::Null,
    }
}

fn clean_rev(rev: Option<&Value>) -> Value {
    match rev {
        Some(Value::String(s)) if !s.is_empty() && s != "unknown" => Value::String(s.clone()),
        _ => Value::Null,
    }
}

fn cargo_bin_present_flag(probes: &Probes) -> bool {
    matches!(probes.get("cargo_bin"), Value::Bool(true))
}

/// One `component-verdict` probe against the resolved binary; None when it
/// cannot answer (the caller renders the named gap, never fresh).
fn component_convergence(src: Option<&Path>, rust: &Value, probes: &Probes) -> Vec<Value> {
    let Some(src) = src else { return Vec::new() };
    let subtree = probes.str_field("rust_subtree_rev");
    let verdict_bin = rust
        .get("binary")
        .and_then(Value::as_str)
        .map(str::to_string);
    let (Some(subtree), Some(verdict_bin)) = (subtree, verdict_bin) else {
        return unknown_components();
    };
    if !Path::new(&verdict_bin).is_file() {
        return unknown_components();
    }
    let cargo_bin = probes.str_field("cargo_bin_path");
    let bindir = match &cargo_bin {
        Some(p) => PathBuf::from(p)
            .parent()
            .map(|d| d.to_path_buf())
            .unwrap_or_else(|| PathBuf::from(&verdict_bin)),
        None => PathBuf::from(&verdict_bin)
            .parent()
            .map(|d| d.to_path_buf())
            .unwrap_or_default(),
    };
    let agents_dir = src
        .parent()
        .unwrap_or(Path::new("/"))
        .join("crates/fno-agent");
    let mut argv: Vec<String> = vec![
        "component-verdict".into(),
        "--bindir".into(),
        bindir.to_string_lossy().into_owned(),
        "--expected".into(),
        subtree,
        "--agents-dir".into(),
        agents_dir.to_string_lossy().into_owned(),
        "--include-mux".into(),
        "--include-app".into(),
    ];
    let run = |argv: &[String]| bounded_output(Command::new(&verdict_bin).args(argv), 30).ok();
    let mut output = run(&argv);
    // A deployed fno-agent older than the fno-app row refuses
    // `--include-app` with exit 2. Its other rows still answer without it.
    if output.as_ref().is_some_and(|o| o.status.code() == Some(2)) {
        argv.pop();
        output = run(&argv);
    }
    let output = match output {
        Some(o) if o.status.code() == Some(0) => o,
        _ => return unknown_components(),
    };
    let parsed: Value = match serde_json::from_str(&String::from_utf8_lossy(&output.stdout)) {
        Ok(v) => v,
        Err(_) => return unknown_components(),
    };
    match parsed.get("components").and_then(Value::as_array) {
        Some(rows) if !rows.is_empty() || parsed.get("components").is_some() => rows.clone(),
        _ => unknown_components(),
    }
}

fn unknown_components() -> Vec<Value> {
    ["fno", "fno-agent"]
        .iter()
        .map(|c| {
            json!({
                "component": c,
                "status": "unknown",
                "line": format!("component {c}: unknown (the deployed fno-agent could not answer the convergence verdict)"),
            })
        })
        .collect()
}

/// The deployed CLI's schema-key table: the running binary's embedded
/// fields.json `field_meta` keys (no Python exec; the crossing this was is
/// retired with the config family).
fn deployed_config_keys() -> Option<Vec<String>> {
    Some(crate::config_cli::model::field_meta_keys())
}

/// The source checkout's schema-key table: the committed fields.json in the
/// checkout's crates tree (`git show`), skipped when there is no checkout
/// (the old registry.py heuristic skipped the same way).
fn source_config_keys(source: Option<&Path>) -> Option<Vec<String>> {
    let source = source?;
    let output = bounded_output(
        fno_proto::git::git_at(source).args([
            "show",
            "HEAD:./crates/fno/src/config/config_cli/model/fields.json",
        ]),
        10,
    )
    .ok()?;
    if output.status.code() != Some(0) || output.stdout.is_empty() {
        return None;
    }
    let parsed: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim()).ok()?;
    let mut keys: Vec<String> = parsed["field_meta"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    keys.sort();
    Some(keys)
}

// ---------------------------------------------------------------------------
// Advisory collectors
// ---------------------------------------------------------------------------

fn component_statuses(components: &[Value]) -> Vec<(String, String)> {
    components
        .iter()
        .filter_map(|c| {
            Some((
                c.get("component")?.as_str()?.to_string(),
                c.get("status")?.as_str()?.to_string(),
            ))
        })
        .collect()
}

fn index_lock_warning() -> Value {
    fno_agent::runtime::index_lock::lock_path(&canonical_repo_root())
        .filter(|p| p.symlink_metadata().is_ok())
        .map(|p| json!(p))
        .unwrap_or(Value::Null)
}

fn daemon_drift_warning() -> Value {
    let Some(binary) = resolve_installed_binary() else {
        return Value::Null;
    };
    let Ok(out) = bounded_output(Command::new(&binary).args(["status", "--json"]), 15) else {
        return Value::Null;
    };
    if out.status.code() != Some(0) {
        return Value::Null;
    }
    let payload: Value = match serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim()) {
        Ok(v) => v,
        Err(_) => return Value::Null,
    };
    if payload.get("drift").and_then(Value::as_str) != Some("drifted") {
        return Value::Null;
    }
    let stderr_text = String::from_utf8_lossy(&out.stderr);
    let warning = stderr_text.lines().map(str::trim).find(|line| {
        line.starts_with("fno agent: ")
            && line.contains(" is an older build than the installed binary; ")
            && line.split("; ").count() == 2
    });
    let Some(warning) = warning else {
        return Value::Null;
    };
    let uptime = payload
        .get("daemon")
        .and_then(|d| d.get("uptime_secs"))
        .and_then(Value::as_i64);
    match uptime {
        Some(secs) if (0..(10 * 365 * 24 * 3600)).contains(&secs) => Value::String(format!(
            "{warning} (daemon up {}; running its startup build, not this one)",
            fmt_age(secs)
        )),
        _ => Value::String(warning.to_string()),
    }
}

pub(crate) fn fmt_age(seconds: i64) -> String {
    if seconds < 60 {
        return format!("{seconds}s");
    }
    if seconds < 3600 {
        return format!("{}m", seconds / 60);
    }
    format!("{}h", seconds / 3600)
}

/// The gh shim report. fno never replaces gh (D3925), so any fno shim left
/// on this process's PATH or in the state root by an older install is
/// named for removal; `clear` means plain gh is the real GitHub CLI.
fn gh_proxy_report() -> Vec<(String, Value)> {
    let path = std::env::var("PATH").unwrap_or_default();
    let shims = crate::gh_proxy::shims_in(&path, crate::gh_proxy::proxy_dir().as_deref());
    let state = if shims.is_empty() {
        "clear"
    } else {
        "shim-present"
    };
    vec![
        (
            "gh_proxy_shim".into(),
            s(shims
                .first()
                .map(|p| Value::from(p.to_string_lossy().into_owned()))
                .as_ref()),
        ),
        (
            "path_gh".into(),
            s(which("gh").as_deref().map(Value::from).as_ref()),
        ),
        ("gh_proxy".into(), Value::String(state.into())),
    ]
}

fn mux_front_door_report(probes: &Probes) -> Vec<(String, Value)> {
    let mux = probes.str_field("cargo_mux_path");
    let path_fno = which("fno");
    let path_is_mux = path_fno.as_ref().is_some_and(|p| match (&mux, p) {
        (Some(m), _) => same_file(Path::new(p), Path::new(m)),
        (None, _) => probe_is_mux(p),
    });
    let state = if path_is_mux {
        "active"
    } else if mux.is_some() {
        "shadowed"
    } else {
        "not-installed"
    };
    vec![
        (
            "mux_binary".into(),
            s(mux.as_deref().map(Value::from).as_ref()),
        ),
        (
            "path_fno".into(),
            s(path_fno.as_deref().map(Value::from).as_ref()),
        ),
        ("mux_front_door".into(), Value::String(state.into())),
    ]
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

fn probe_is_mux(fno_path: &str) -> bool {
    bounded_output(Command::new(fno_path).args(["mux", "ls", "--json"]), 10)
        .map(|o| o.status.code() == Some(0))
        .unwrap_or(false)
}

const ORPHAN_BASENAMES: &[&str] = &[
    "convo-signals.jsonl",
    "tasks.json",
    "tasks.md",
    "metrics.jsonl",
];

fn orphan_report() -> Vec<Value> {
    let mut found = BTreeSet::new();
    for base in [
        home_dir(),
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    ] {
        for name in ORPHAN_BASENAMES {
            let p = base.join(".fno").join(name);
            if p.exists() {
                found.insert(p.to_string_lossy().into_owned());
            }
        }
    }
    found.into_iter().map(Value::String).collect()
}

fn pr_watch_liveness() -> Value {
    if let Some(binary) = resolve_binary() {
        if let Ok(out) = bounded_output(
            Command::new(&binary).args(["pr-watch", "status", "--json"]),
            15,
        ) {
            if let Ok(report) =
                serde_json::from_str::<Value>(String::from_utf8_lossy(&out.stdout).trim())
            {
                if report.get("verdict").is_some() {
                    return report;
                }
            }
        }
    }
    json!({
        "enabled": false,
        "verdict": "unknown",
        "detail": "",
        "fix": null,
        "loaded": false,
        "last_tick": null,
    })
}

/// The one `status --json` read that the arms and the band sections share, or
/// the reason it has no answer.
enum AgentStatus {
    Read(Value),
    Unknown(String),
}

fn agent_status() -> AgentStatus {
    let Some(binary) = resolve_binary() else {
        return AgentStatus::Unknown("fno-agent binary not found".into());
    };
    let out = match bounded_output(Command::new(&binary).args(["status", "--json"]), 15) {
        Ok(o) => o,
        Err(e) => return AgentStatus::Unknown(format!("read failed: {e}")),
    };
    if out.stdout.is_empty() {
        return AgentStatus::Read(Value::Null);
    }
    match serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim()) {
        Ok(v) => AgentStatus::Read(v),
        Err(e) => AgentStatus::Unknown(format!("read failed: {e}")),
    }
}

/// The fleet processes in the macOS background band, as fno-agent names them.
/// An older fno-agent carries no such field.
fn background_band_report(status: &AgentStatus) -> Value {
    let reason: &str = match status {
        AgentStatus::Read(payload) => match payload.pointer("/background_band") {
            Some(band) if band.is_object() => return band.clone(),
            _ => "status payload carries no background_band",
        },
        AgentStatus::Unknown(reason) => reason,
    };
    json!({"rows": [], "unreadable": 0, "unknown_reason": reason})
}

fn control_plane_arms_report(status: &AgentStatus) -> Value {
    let payload = match status {
        AgentStatus::Read(payload) => payload,
        AgentStatus::Unknown(reason) => return json!({"red": [], "unknown_reason": reason}),
    };
    let dead_sinks: Vec<Value> = payload
        .get("stuck_work")
        .and_then(|s| s.get("dead_sinks"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let attention = payload
        .get("arms_attention")
        .and_then(Value::as_array)
        .cloned();
    let Some(attention) = attention else {
        return json!({"red": [], "unknown_reason": "status payload carries no arms_attention", "dead_sinks": dead_sinks});
    };
    let red: Vec<Value> = attention.into_iter().filter(|a| a.is_object()).collect();
    json!({"red": red, "unknown_reason": null, "dead_sinks": dead_sinks})
}

/// Whether the open-file limit is a real blocker. `healthy` (`RLIM_INFINITY`)
/// never counts as low. On macOS, a low soft limit alone is enough - fno
/// gives no self-raise there, and `launchd_soft` (when readable) is a second
/// way the same ceiling shows up. Off macOS, each of fno's two process entry
/// points raises the soft limit toward the hard limit once, for its whole
/// process (`fno-agent::spawn::subprocess_ask::raise_nofile_cap_for_children`,
/// called once each from `fno-agent`'s own `main` and from `fno`'s `main`,
/// where the real daemon runs), so a low soft limit blocks nothing as long
/// as the hard limit allows the raise; only a hard limit at or under the
/// floor is unraisable and a real blocker.
fn fd_low_verdict(
    soft: u64,
    hard: u64,
    launchd_soft: Option<u64>,
    floor: u64,
    macos: bool,
) -> bool {
    const RLIM_INFINITY: u64 = u64::MAX;
    let healthy = RLIM_INFINITY;
    if macos {
        (soft != healthy && soft <= floor)
            || launchd_soft.is_some_and(|l| l != healthy && l <= floor)
    } else {
        soft != healthy && soft <= floor && hard != healthy && hard <= floor
    }
}

fn fd_limit_report() -> Value {
    #[repr(C)]
    struct RLimit {
        soft: u64,
        hard: u64,
    }
    extern "C" {
        fn getrlimit(resource: i32, rlim: *mut RLimit) -> i32;
    }
    // RLIMIT_NOFILE is resource 8 on macOS and 7 on Linux.
    #[cfg(target_os = "macos")]
    const RLIMIT_NOFILE: i32 = 8;
    #[cfg(not(target_os = "macos"))]
    const RLIMIT_NOFILE: i32 = 7;
    const RLIM_INFINITY: u64 = u64::MAX;
    let mut limit = RLimit { soft: 0, hard: 0 };
    // SAFETY: getrlimit on RLIMIT_NOFILE only writes the caller's struct.
    let rc = unsafe { getrlimit(RLIMIT_NOFILE, &mut limit) };
    let soft: u64 = if rc == 0 { limit.soft } else { 0 };
    let hard: u64 = limit.hard;
    let floor: u64 = 1024;
    let mut launchd_soft: Value = Value::Null;
    let mut kern_maxfiles: Value = Value::Null;
    if cfg!(target_os = "macos") {
        if let Some((code, out, _)) =
            bounded_command(&["launchctl".into(), "limit".into(), "maxfiles".into()])
        {
            if code == 0 {
                launchd_soft = parse_launchctl_maxfiles(&out);
            }
        }
        if let Some((code, out, _)) =
            bounded_command(&["sysctl".into(), "-n".into(), "kern.maxfiles".into()])
        {
            if code == 0 {
                if let Ok(n) = out.trim().parse::<u64>() {
                    kern_maxfiles = Value::from(n);
                }
            }
        }
    }
    let low = fd_low_verdict(
        soft,
        hard,
        launchd_soft.as_u64(),
        floor,
        cfg!(target_os = "macos"),
    );
    json!({
        "soft": soft,
        "hard": if hard == RLIM_INFINITY { Value::String("unlimited".into()) } else { Value::from(hard) },
        "threshold": floor,
        "launchd_soft": launchd_soft,
        "kern_maxfiles": kern_maxfiles,
        "verdict": if low { "low" } else { "ok" },
    })
}

fn parse_launchctl_maxfiles(stdout: &str) -> Value {
    for line in stdout.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() >= 2 && fields[0] == "maxfiles" {
            return fields[1]
                .parse::<u64>()
                .map(Value::from)
                .unwrap_or(Value::Null);
        }
    }
    Value::Null
}

fn groom_command(flag: &str) -> Result<(i32, Value), String> {
    let Some(binary) = resolve_binary() else {
        return Err("fno-agent binary not found".into());
    };
    let output = bounded_output(Command::new(&binary).args(["backlog", "groom", flag]), 60)
        .map_err(|e| e.to_string())?;
    let parsed: Value = serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim())
        .map_err(|e| e.to_string())?;
    Ok((output.status.code().unwrap_or(-1), parsed))
}

fn groom_health() -> Value {
    match groom_command("--check") {
        Ok((code, probe)) => {
            let plist = home_dir()
                .join("Library")
                .join("LaunchAgents")
                .join("sh.fno.groom.plist");
            json!({
                "state": probe.get("state").cloned().unwrap_or(Value::Null),
                "hours": probe.get("hours").cloned().unwrap_or(Value::Null),
                "stale": code == 0,
                "agent_installed": plist.exists(),
            })
        }
        Err(_) => {
            json!({"state": "unknown", "hours": null, "stale": false, "agent_installed": false})
        }
    }
}

pub(crate) fn groom_install_agent() -> Value {
    match groom_command("--install-agent") {
        Ok((_, receipt)) => receipt,
        Err(e) => json!({"status": "failed", "detail": e.chars().take(200).collect::<String>()}),
    }
}

/// Working-graph ids straight from the store's nodes table (the same db the
/// backlog reads; a torn store reads as empty, never a false alarm).
fn working_graph_ids() -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    let path = super::graph_store_path();
    if !path.exists() {
        return ids;
    }
    if let Ok(conn) =
        rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
    {
        if let Ok(mut stmt) = conn.prepare("SELECT id FROM nodes") {
            if let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0)) {
                for row in rows.flatten() {
                    ids.insert(row);
                }
            }
        }
    }
    ids
}

pub(crate) fn state_dir() -> PathBuf {
    if let Some(carrier) = std::env::var_os("FNO_STATE_DIR") {
        let path = PathBuf::from(carrier);
        return expand_tilde(&path);
    }
    // The config's state_dir key, else ~/.fno (the default the Python
    // loader resolves; the pinned runs have no config keys set).
    expand_tilde(&PathBuf::from("~/.fno"))
}

/// `fno.paths.project_events_json()`, minus the one-shot checkout migration:
/// the FNO_EVENTS_PATH pin, then the repo space's journal. Every worktree of
/// a repo shares the space, so the canonical root decides the slug.
pub(crate) fn project_events_path() -> PathBuf {
    if let Some(pin) = std::env::var_os("FNO_EVENTS_PATH") {
        return PathBuf::from(pin);
    }
    space_dir().join("events.jsonl")
}

/// The agents home's journal: the daemon's rows and the mail receipts.
pub(crate) fn agents_events_path() -> PathBuf {
    crate::agents_view::runtime_home().join("events.jsonl")
}

/// `fno.paths.global_events_json()`: the retired root journal family's
/// anchor and stray-hunt root, a read-only resident the writers abandoned
/// for the routed store. It resolves without the root fence the same way
/// Python's accessor does: the fence refuses new writers, and this retired
/// name is not one.
pub(crate) fn global_events_path() -> PathBuf {
    state_dir().join("events.jsonl")
}

fn space_dir() -> PathBuf {
    spaces_root().join(space_slug(&canonical_repo_root()))
}

fn spaces_root() -> PathBuf {
    if let Some(pin) = std::env::var_os("FNO_SPACES_DIR") {
        return expand_tilde(&PathBuf::from(pin));
    }
    state_dir().join("spaces")
}

fn space_slug(root: &Path) -> String {
    root.to_string_lossy().replace('/', "-")
}

/// FNO_REPO_ROOT, else the main worktree (git-common-dir's parent), else the
/// checkout root: `fno.paths.resolve_canonical_repo_root`'s order.
fn canonical_repo_root() -> PathBuf {
    if let Some(pin) = std::env::var_os("FNO_REPO_ROOT") {
        let pin = PathBuf::from(pin);
        return std::fs::canonicalize(&pin).unwrap_or(pin);
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if let Some(root) = fno_agent::runtime::index_lock::canonical_root(&cwd) {
        return root;
    }
    cwd
}

fn expand_tilde(path: &Path) -> PathBuf {
    if let Ok(rest) = path.strip_prefix("~") {
        return home_dir().join(rest);
    }
    path.to_path_buf()
}

fn archive_id_collisions() -> Value {
    // The canonical resolver reads db/graph-archive.json (graph_json's
    // parent), the layout table's row, never the bare root spelling.
    let state = state_dir();
    let graph = graph_store_path();
    let archive_dir = graph.parent().unwrap_or(state.as_path());
    let archive_path = archive_dir.join("graph-archive.json");
    if !archive_path.exists() {
        return json!({"count": 0, "ids": []});
    }
    let working_ids = working_graph_ids();
    let document: Value = match std::fs::read_to_string(&archive_path)
        .map_err(|_| ())
        .and_then(|t| serde_json::from_str(&t).map_err(|_| ()))
    {
        Ok(v) => v,
        Err(_) => return json!({"count": 0, "ids": [], "unreadable": true}),
    };
    if !document.is_object() {
        return json!({"count": 0, "ids": [], "unreadable": true});
    }
    let archive_ids: BTreeSet<String> = document
        .get("entries")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|e| e.get("id").and_then(Value::as_str).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let collisions: Vec<String> = working_ids.intersection(&archive_ids).cloned().collect();
    json!({"count": collisions.len(), "ids": collisions})
}

fn post_merge_sync_health() -> Value {
    match command_call(
        &["sync-canonical"],
        json!({"action": "staleness", "cwd": std::env::current_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(), "fetch": true}),
        120,
        resolve_binary().as_deref(),
    ) {
        Ok(st) => json!({
            "state": st.get("state").cloned().unwrap_or(Value::Null),
            "stale": st.get("state").and_then(Value::as_str) == Some("stale"),
            "behind": st.get("behind").cloned().unwrap_or(Value::Null),
            "detail": st.get("detail").cloned().unwrap_or(Value::Null),
        }),
        Err(_) => json!({"state": "unknown", "stale": false, "behind": null, "detail": ""}),
    }
}

fn source_checkout_sync(source: Option<&Path>) -> Value {
    let mut report = json!({
        "status": "unknown",
        "behind": null,
        "source_head": null,
        "remote_head": null,
        "detail": "",
    });
    let Some(source) = source else {
        if let Value::Object(map) = &mut report {
            map.insert(
                "detail".into(),
                Value::String("source checkout not resolved".into()),
            );
        }
        return report;
    };
    let Some(binary) = resolve_binary() else {
        if let Value::Object(map) = &mut report {
            map.insert(
                "detail".into(),
                Value::String(
                    "source-pin helper unavailable (missing or pre-source-pin fno-agent)".into(),
                ),
            );
        }
        return report;
    };
    let out = bounded_output(
        Command::new(&binary).args(["source-pin", "sync", "--source", &source.to_string_lossy()]),
        120,
    );
    let parsed: Value = match out {
        Ok(o) if o.status.code() == Some(0) => {
            serde_json::from_str(String::from_utf8_lossy(&o.stdout).trim()).unwrap_or(Value::Null)
        }
        _ => Value::Null,
    };
    if parsed.is_null() {
        if let Value::Object(map) = &mut report {
            map.insert(
                "detail".into(),
                Value::String(
                    "source-pin helper unavailable (missing or pre-source-pin fno-agent)".into(),
                ),
            );
        }
        return report;
    }
    if let Value::Object(map) = &mut report {
        for key in ["status", "behind", "source_head", "remote_head"] {
            map.insert(key.into(), parsed.get(key).cloned().unwrap_or(Value::Null));
        }
        map.insert(
            "detail".into(),
            parsed
                .get("detail")
                .cloned()
                .unwrap_or(Value::String(String::new())),
        );
    }
    report
}

/// The web-bridge section's typed shape: what `web_bridge_report` writes
/// and the renderer reads back. Deserializing once at each boundary keeps
/// the crate's string-keyed-read ratchet flat (R1). Every key is always
/// present: the empty-machine doctor output is golden-frozen, so the
/// section must read identically where nothing is installed.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct WebBridgeReport {
    pub label: String,
    pub plist: bool,
    pub loaded: bool,
    pub bridge_running: bool,
    pub bridge_detail: BridgeDetail,
    pub answer_urls: Vec<AnswerUrl>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct BridgeDetail {
    pub state: String,
    pub detail: String,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct AnswerUrl {
    pub url: String,
    pub status: String,
    pub verdict: String,
}

/// One configured sink row's only field the doctor reads.
#[derive(Debug, serde::Deserialize)]
struct SinkAnswerBase {
    #[serde(default)]
    answer_base_url: Option<String>,
}

/// The web bridge's boot-persistence health: the agent's plist and loaded
/// state, the bridge marker liveness, and every configured
/// `[[attention.sinks]]` row's `answer_base_url` probed with one bounded
/// GET (the answer buttons are the thing a dead bridge takes down). Sink
/// rows come from the trusted file (`setup_messaging::sink_rows`), where
/// setup writes them.
fn web_bridge_report() -> Value {
    let label = crate::setup_services::web_bridge_label();
    let plist_path = home_dir()
        .join("Library")
        .join("LaunchAgents")
        .join(crate::setup_services::WEB_BRIDGE_PLIST_FILENAME);
    let plist = plist_path.exists();
    let loaded = launchctl_labels()
        .map(|labels| labels.iter().any(|l| l == &label))
        .unwrap_or(false);
    let (bridge_running, bridge_detail) = bridge_marker_report();
    let answer_urls: Vec<AnswerUrl> = answer_base_urls()
        .into_iter()
        .take(8)
        .map(|url| probe_answer_base(&url))
        .collect();
    let report = WebBridgeReport {
        label,
        plist,
        loaded,
        bridge_running,
        bridge_detail,
        answer_urls,
    };
    serde_json::to_value(&report).unwrap_or(Value::Null)
}

/// The `launchctl list` labels, one bounded call; `None` when the read
/// fails (the caller reports not-loaded rather than guessing).
fn launchctl_labels() -> Option<Vec<String>> {
    let (_, out, _) = bounded_command(&["launchctl".to_string(), "list".to_string()])?;
    Some(
        out.lines()
            .filter_map(|l| l.split_whitespace().last().map(String::from))
            .collect(),
    )
}

/// The default session's bridge marker, read the way `mux web reap` reads
/// it: a marker whose recorded pid is gone, or whose port refuses, is a
/// corpse. No marker reads as not-running with the install hint.
fn bridge_marker_report() -> (bool, BridgeDetail) {
    let path = crate::proto::mux_dir().join(format!("web-{}.json", crate::proto::DEFAULT_SESSION));
    let Some(raw) = std::fs::read_to_string(&path).ok() else {
        return (
            false,
            BridgeDetail {
                state: "absent".to_string(),
                detail: "no bridge marker; start one with `fno mux serve --web --attention-api` or install the agent".to_string(),
            },
        );
    };
    let Ok(state) = serde_json::from_str::<Value>(&raw) else {
        return (
            false,
            BridgeDetail {
                state: "unreadable".to_string(),
                detail: format!("{} is not valid JSON", path.display()),
            },
        );
    };
    let Ok(marker) = serde_json::from_value::<crate::web_core::BridgeMarker>(state.clone()) else {
        return (
            false,
            BridgeDetail {
                state: "unreadable".to_string(),
                detail: format!("{} carries no usable bind/port", path.display()),
            },
        );
    };
    if !crate::web_core::recorded_pid_is_live(&state) {
        return (
            false,
            BridgeDetail {
                state: "dead_pid".to_string(),
                detail: format!(
                    "marker pid is gone ({} names pid {})",
                    path.display(),
                    marker
                        .pid
                        .map(|p| p.to_string())
                        .unwrap_or_else(|| "?".into())
                ),
            },
        );
    }
    if !crate::mux_cli::web_ctl::bridge_alive(&marker.bind, marker.port) {
        return (
            false,
            BridgeDetail {
                state: "port_refuses".to_string(),
                detail: format!("nothing answers on {}:{}", marker.bind, marker.port),
            },
        );
    }
    (
        true,
        BridgeDetail {
            state: "running".to_string(),
            detail: format!("{}:{}", marker.bind, marker.port),
        },
    )
}

/// Every non-empty `answer_base_url` across the configured sinks, deduped,
/// in config order.
fn answer_base_urls() -> Vec<String> {
    let Ok(rows) = crate::setup_messaging::sink_rows() else {
        return Vec::new();
    };
    let mut urls: Vec<String> = Vec::new();
    for row in rows {
        let Ok(row) = serde_json::from_value::<SinkAnswerBase>(row) else {
            continue;
        };
        if let Some(url) = row.answer_base_url.filter(|u| !u.is_empty()) {
            if !urls.iter().any(|u| u == &url) {
                urls.push(url);
            }
        }
    }
    urls
}

/// One bounded GET. `status` is the curl-written HTTP code ("000" when the
/// connection itself failed); `verdict` folds it: 2xx green, everything
/// else red with the code named - a 502 on the answer base is exactly the
/// outage shape the node filed.
fn probe_answer_base(url: &str) -> AnswerUrl {
    let Some((code, out, _)) = bounded_command(&[
        "curl".to_string(),
        "-s".to_string(),
        "-o".to_string(),
        "/dev/null".to_string(),
        "-w".to_string(),
        "%{http_code}".to_string(),
        "-m".to_string(),
        "5".to_string(),
        url.to_string(),
    ]) else {
        return AnswerUrl {
            url: url.to_string(),
            status: "000".to_string(),
            verdict: "unreachable".to_string(),
        };
    };
    let status = out.trim().to_string();
    let ok = code == 0 && matches!(status.parse::<u16>(), Ok(p) if (200..300).contains(&p));
    AnswerUrl {
        url: url.to_string(),
        status: if status.is_empty() {
            "000".to_string()
        } else {
            status
        },
        verdict: if ok { "green" } else { "unreachable" }.to_string(),
    }
}

fn launch_agent_report() -> Value {
    let mut agents = launch_agent_failures();
    let old = old_launch_agents(&crate::uninstall::launch_agents());
    if let (false, Some(section)) = (old.is_empty(), agents.as_object_mut()) {
        section.insert("old".into(), json!(old));
    }
    agents
}

/// The installed launch agents that call an old spelling. launchd starts them,
/// so the front door refuses their call as a typed one.
fn old_launch_agents(installed: &[(String, PathBuf)]) -> Vec<Value> {
    installed
        .iter()
        .filter_map(|(label, path)| {
            let moved = plist_move(&std::fs::read_to_string(path).ok()?)?;
            Some(json!({"label": label, "old": moved.old, "new": moved.new}))
        })
        .collect()
}

/// The move the command of one plist owes.
fn plist_move(plist: &str) -> Option<fno_agent::old_spelling::Moved> {
    let (_, rest) = plist.split_once("<key>ProgramArguments</key>")?;
    let (array, _) = rest.split_once("</array>")?;
    let mut words = array
        .split("<string>")
        .skip(1)
        .filter_map(|word| word.split_once("</string>"))
        .map(|(word, _)| word.to_string());
    let program = words.next()?;
    let words: Vec<String> = words.collect();
    match Path::new(&program).file_name()?.to_str()? {
        "fno-agent" => fno_agent::old_spelling::direct(&words),
        "fno" => crate::agents_menu::route(&mut words.into_iter().map(Into::into).collect()),
        _ => None,
    }
}

fn launch_agent_failures() -> Value {
    let Some(binary) = resolve_binary() else {
        return json!({"applicable": false, "dead": []});
    };
    let out = match bounded_output(Command::new(&binary).args(["loops", "table", "--json"]), 15) {
        Ok(o) => o,
        Err(_) => return json!({"applicable": false, "dead": []}),
    };
    if !matches!(out.status.code(), Some(0) | Some(1)) {
        return json!({"applicable": false, "dead": []});
    }
    let payload: Value = match serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim()) {
        Ok(v) => v,
        Err(_) => return json!({"applicable": false, "dead": []}),
    };
    let Some(section) = payload.get("launchd").cloned() else {
        return json!({"applicable": false, "dead": []});
    };
    if !section.is_object() {
        return json!({"applicable": false, "dead": []});
    }
    let dead = section
        .get("dead")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    json!({
        "applicable": section.get("applicable").and_then(Value::as_bool).unwrap_or(false),
        "dead": dead,
    })
}

fn disk_free_report() -> Value {
    let target = home_dir().join(".fno");
    #[repr(C)]
    struct StatVfs {
        f_bsize: u64,
        f_frsize: u64,
        f_blocks: u64,
        f_bfree: u64,
        f_bavail: u64,
        f_files: u64,
        f_ffree: u64,
        f_favail: u64,
        f_fsid: u64,
        f_flag: u64,
        f_namemax: u64,
        __pad: [u32; 6],
    }
    extern "C" {
        fn statvfs(path: *const u8, buf: *mut StatVfs) -> i32;
    }
    let mut buf = StatVfs {
        f_bsize: 0,
        f_frsize: 0,
        f_blocks: 0,
        f_bfree: 0,
        f_bavail: 0,
        f_files: 0,
        f_ffree: 0,
        f_favail: 0,
        f_fsid: 0,
        f_flag: 0,
        f_namemax: 0,
        __pad: [0; 6],
    };
    let mut cpath = target.to_string_lossy().into_owned().into_bytes();
    cpath.push(0);
    let free_gb: Option<f64> = unsafe {
        // macOS's statvfs differs in layout; both platforms ship the same
        // symbol and the fields this reads (f_frsize, f_bavail) are stable.
        if statvfs(cpath.as_ptr(), &mut buf) == 0 && buf.f_frsize > 0 {
            Some(buf.f_bavail as f64 * buf.f_frsize as f64 / 1e9)
        } else {
            None
        }
    };
    let Some(free_gb) = free_gb else {
        return json!({"verdict": "unreadable"});
    };
    let rounded = (free_gb * 10.0).round() / 10.0;
    json!({
        "free_gb": rounded,
        "floor_gb": 20,
        "verdict": if rounded < 20.0 { "low" } else { "ok" },
    })
}

fn git_version_report() -> Value {
    let Some((code, out, _)) = bounded_command(&["git".into(), "--version".into()]) else {
        return json!({"verdict": "unreadable"});
    };
    if code != 0 {
        return json!({"verdict": "unreadable"});
    }
    let found = out
        .split_whitespace()
        .skip_while(|w| *w != "version")
        .nth(1)
        .and_then(|v| v.split_once('.'))
        .and_then(|(maj, rest)| {
            let minor: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            maj.parse::<i64>()
                .ok()
                .map(|m| (m, minor.parse::<i64>().unwrap_or(0)))
        });
    let Some((major, minor)) = found else {
        return json!({"verdict": "unreadable"});
    };
    json!({
        "version": format!("{major}.{minor}"),
        "verdict": if (major, minor) < (2, 31) { "old" } else { "ok" },
    })
}

pub(crate) fn preamble_budget_line(source: Option<&str>) -> Option<String> {
    let source_root = source.map(PathBuf::from).or_else(|| None)?;
    let cwd = std::env::current_dir().ok()?;
    let source_id = git_checkout_identity(&source_root)?;
    let current = git_checkout_identity(&cwd)?;
    if source_id.1 != current.1 {
        return None;
    }
    let gate = current.0.join("scripts/ci/check-preamble-budget.sh");
    if !gate.is_file() {
        return None;
    }
    let result = bounded_command(&[
        "bash".into(),
        gate.to_string_lossy().into_owned(),
        "--quiet".into(),
        current.0.to_string_lossy().into_owned(),
    ])?;
    match result {
        (code, out, _) if code == 0 || out.lines().any(|l| l.starts_with("preamble:")) => out
            .lines()
            .find(|l| l.starts_with("preamble:"))
            .map(str::to_string)
            .or_else(|| Some("preamble: unavailable (check emitted no report)".into())),
        (code, _, err) => {
            let detail = err
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("");
            if !detail.is_empty() {
                Some(format!(
                    "preamble: unavailable ({})",
                    &detail.chars().take(160).collect::<String>()
                ))
            } else {
                Some(format!("preamble: unavailable (check exited {code})"))
            }
        }
    }
}

fn git_checkout_identity(path: &Path) -> Option<(PathBuf, PathBuf)> {
    let result = bounded_command(&[
        "git".into(),
        "-C".into(),
        path.to_string_lossy().into_owned(),
        "rev-parse".into(),
        "--show-toplevel".into(),
    ])?;
    if result.0 != 0 {
        return None;
    }
    let lines: Vec<&str> = result.1.lines().collect();
    if lines.len() != 1 {
        return None;
    }
    let common = git_common_dir(path)?;
    Some((
        PathBuf::from(lines[0]).canonicalize().ok()?,
        PathBuf::from(common).canonicalize().ok()?,
    ))
}

fn git_common_dir(path: &Path) -> Option<String> {
    let out = bounded_output(
        fno_proto::git::git_at(path).args(["rev-parse", "--git-common-dir"]),
        10,
    )
    .ok()?;
    if out.status.code() != Some(0) {
        return None;
    }
    let dir = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if dir.is_empty() {
        return None;
    }
    let dir_path = PathBuf::from(&dir);
    if dir_path.is_absolute() {
        Some(dir)
    } else {
        Some(path.join(dir_path).to_string_lossy().into_owned())
    }
}

pub(crate) fn session_start_bytes_line(preamble_line: &str) -> Option<String> {
    let re = regex::Regex::new(r"preamble:\s*(\d+)\s*/").ok()?;
    let captures = re.captures(preamble_line)?;
    let gate_bytes = captures.get(1)?.as_str().to_string();
    let binary = resolve_binary()?;
    let out = bounded_output(
        Command::new(&binary).args(["session-start-bytes", "--gate-bytes", &gate_bytes]),
        15,
    )
    .ok()?;
    let line = String::from_utf8_lossy(&out.stdout).trim().to_string();
    line.starts_with("preamble:").then_some(line)
}

#[cfg(test)]
mod tests {
    use super::canonical_repo_root;
    use super::fd_low_verdict;
    use super::git_checkout_identity;
    use crate::process_admission::{OutputBounded, LOCAL_SECS};
    use std::path::PathBuf;

    const RLIM_INFINITY: u64 = u64::MAX;

    #[test]
    fn a_launch_agent_that_calls_an_old_spelling_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let installed: Vec<(String, PathBuf)> = [
            ("sh.fno.law-upkeep", "/x/fno inbox law upkeep run --apply"),
            ("sh.fno.old-reap", "/x/fno-agent reap"),
            ("sh.fno.pr-watcher", "/x/fno do pr watch tick"),
            ("sh.fno.other", "/bin/sh /x/fno reap"),
        ]
        .map(|(label, command)| {
            let words: String = command
                .split(' ')
                .map(|word| format!("<string>{word}</string>\n"))
                .collect();
            let path = dir.path().join(format!("{label}.plist"));
            let plist = format!(
                "<key>ProgramArguments</key>\n<array>\n{words}</array>\n<string>tail</string>"
            );
            std::fs::write(&path, plist).unwrap();
            (label.to_string(), path)
        })
        .into();
        assert_eq!(
            super::old_launch_agents(&installed),
            [
                serde_json::json!({"label": "sh.fno.law-upkeep", "old": "fno inbox law", "new": "fno inbox decisions"}),
                serde_json::json!({"label": "sh.fno.old-reap", "old": "fno-agent reap", "new": "fno agent registry reap"}),
            ]
        );
    }

    #[test]
    fn linux_low_soft_with_raisable_hard_is_not_a_blocker() {
        // fno raises the soft limit toward the hard limit for the workers it
        // starts, so a raisable hard limit means the low soft limit here
        // blocks nothing.
        assert!(!fd_low_verdict(1024, 65536, None, 1024, false));
    }

    #[test]
    fn linux_low_soft_with_low_hard_is_a_blocker() {
        assert!(fd_low_verdict(1024, 1024, None, 1024, false));
    }

    #[test]
    fn linux_healthy_hard_is_never_a_blocker_even_at_the_floor() {
        assert!(!fd_low_verdict(1024, RLIM_INFINITY, None, 1024, false));
    }

    #[test]
    fn macos_low_soft_is_a_blocker_regardless_of_hard() {
        assert!(fd_low_verdict(1024, 65536, None, 1024, true));
    }

    #[test]
    fn macos_low_launchd_soft_is_a_blocker_even_with_a_healthy_process_soft() {
        assert!(fd_low_verdict(RLIM_INFINITY, 65536, Some(1024), 1024, true));
    }

    #[test]
    fn healthy_soft_above_the_floor_is_never_a_blocker_on_either_os() {
        assert!(!fd_low_verdict(65536, 65536, None, 1024, false));
        assert!(!fd_low_verdict(65536, 65536, None, 1024, true));
    }

    /// The preamble collector's foreign-checkout refusal builds on one
    /// mechanism (the deleted test_doctor_does_not_execute_a_foreign_
    /// checkout_gate's premise): another repo carries a different identity,
    /// so its gate is never reached.
    #[test]
    fn foreign_checkout_identity_differs_from_this_repo() {
        let tmp = tempfile::TempDir::new().expect("tmp dir");
        let foreign = tmp.path().join("foreign");
        std::fs::create_dir_all(&foreign).expect("foreign dir");
        let init = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&foreign)
            .output_bounded(LOCAL_SECS)
            .expect("git init runs");
        assert!(init.status.success());
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let here = git_checkout_identity(&repo.canonicalize().expect("repo exists"));
        let foreign_id = git_checkout_identity(&foreign);
        assert!(here.is_some());
        assert_ne!(here.map(|i| i.1), foreign_id.map(|i| i.1));
    }

    /// The FNO_REPO_ROOT pin resolves like Python `Path(pin).resolve()`,
    /// so the report names the space the writers use when the pin rides a
    /// /var symlink; an unresolvable pin degrades to the raw value, no panic.
    #[test]
    fn repo_root_pin_resolves_symlink_and_degrades_raw() {
        let _g = crate::model_catalog::state_env_lock();
        let tmp = tempfile::TempDir::new().expect("tmp dir");
        let real = tmp.path().join("real");
        std::fs::create_dir_all(&real).expect("real dir");
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        let missing = tmp.path().join("missing");

        let prior = std::env::var_os("FNO_REPO_ROOT");
        std::env::set_var("FNO_REPO_ROOT", &link);
        assert_eq!(
            canonical_repo_root(),
            std::fs::canonicalize(&real).expect("real resolves"),
            "a symlinked pin must name the canonical root"
        );
        std::env::set_var("FNO_REPO_ROOT", &missing);
        assert_eq!(
            canonical_repo_root(),
            missing,
            "an unresolvable pin degrades to the raw pin"
        );
        match prior {
            Some(v) => std::env::set_var("FNO_REPO_ROOT", v),
            None => std::env::remove_var("FNO_REPO_ROOT"),
        }
    }
}
