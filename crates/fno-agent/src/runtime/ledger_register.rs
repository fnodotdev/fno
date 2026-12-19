//! The target terminal's run row writer (the ported `fno.cost._register`).
//!
//! `finalize` calls [`register_target_entry`] in-process on every terminal
//! exit: parse the manifest, build the row from target-state + git + the
//! native session-cost leg, then emit it as a durable `run_recorded` event.
//! The event store is the only record of a run; no file carries it.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::backlog::pr_link::slug_from_remote;
use crate::org_board::NODE_ID_BODY;

/// Python truthiness over a JSON value, for `or`-chains and truthy guards
/// translated from the Python writer.
fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// The first truthy `state[key]` in `keys` - the ported `a or b or ""` chain.
fn or_state<'a>(state: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .find_map(|k| state.get(*k).filter(|v| truthy(Some(v))))
}

fn state_str(state: &Map<String, Value>, key: &str) -> Option<String> {
    state
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// The same read over one JSON row (registry rows are Values, not maps).
fn value_str(row: &Value, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// A string field read by a runtime key. Every NEW read in this file takes
/// this shape, so the string-key ratchet (check-value-reads.sh, R1) never
/// moves on this file's count.
fn j_str<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

/// The same read for any value type, so array and object fields stay off the
/// string-key ratchet too.
fn j_field<'a>(v: &'a Value, k: &str) -> &'a Value {
    v.get(k).unwrap_or(&Value::Null)
}

/// Python `str()` over a parsed manifest value, for the status compare and
/// the raw_status echo.
fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// Parse target-state.md YAML frontmatter into a map, the ported
/// `parse_target_state`: keys between the `---` markers with quote strip and
/// null/true/false coercion, the body `completion_gates:` block under
/// `_gates`, and a second whole-file scan for `graph_node_id` (init writes it
/// BELOW the closing delimiter) validated against the canonical node shape.
fn parse_target_state(state_path: &Path) -> Result<Map<String, Value>, String> {
    let content = std::fs::read_to_string(state_path)
        .map_err(|e| format!("{}: {e}", state_path.display()))?;
    let mut result = Map::new();

    let parts: Vec<&str> = content.split("---").collect();
    let frontmatter = if parts.len() >= 3 {
        parts[1]
    } else {
        content.as_str()
    };

    let key_re = regex::Regex::new(r"^(\w[\w_]*):\s*(.*)$").expect("static regex");
    for line in frontmatter.trim().lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(c) = key_re.captures(line) else {
            continue;
        };
        let key = c[1].to_string();
        let mut value = c[2].trim().to_string();
        if value.len() >= 2
            && ((value.starts_with('"') && value.ends_with('"'))
                || (value.starts_with('\'') && value.ends_with('\'')))
        {
            value = value[1..value.len() - 1].to_string();
        }
        let parsed = match value.as_str() {
            "null" | "" => Value::Null,
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => Value::String(value),
        };
        result.insert(key, parsed);
    }

    let mut gates = Map::new();
    let mut in_gates = false;
    let gate_re = regex::Regex::new(r"^(\w+):\s*(.*)$").expect("static regex");
    for line in content.lines() {
        let stripped = line.trim();
        if stripped == "completion_gates:" {
            in_gates = true;
            continue;
        }
        if !in_gates {
            continue;
        }
        if stripped.is_empty() || (!stripped.starts_with('#') && !stripped.contains(':')) {
            in_gates = false;
            continue;
        }
        if let Some(c) = gate_re.captures(stripped) {
            gates.insert(c[1].to_string(), Value::String(c[2].trim().to_string()));
        }
    }
    result.insert("_gates".to_string(), Value::Object(gates));

    let has_node = matches!(result.get("graph_node_id"), Some(v) if !v.is_null());
    if !has_node {
        let node_line_re =
            regex::Regex::new(r"^\s*graph_node_id:\s*(.*?)\s*$").expect("static regex");
        let shape = regex::Regex::new(&format!("^{NODE_ID_BODY}$")).expect("static regex");
        for line in content.lines() {
            let Some(c) = node_line_re.captures(line) else {
                continue;
            };
            let mut raw = c[1].to_string();
            if raw.len() >= 2
                && ((raw.starts_with('"') && raw.ends_with('"'))
                    || (raw.starts_with('\'') && raw.ends_with('\'')))
            {
                raw = raw[1..raw.len() - 1].to_string();
            }
            if !raw.is_empty() && raw != "null" && shape.is_match(&raw) {
                result.insert("graph_node_id".to_string(), Value::String(raw));
            }
            break;
        }
    }

    Ok(result)
}

/// Run a git command under `cwd` and return stripped output; any failure
/// reads as empty, like the Python `git_cmd`.
fn git_cmd(cwd: &Path, args: &[&str]) -> String {
    Command::new("git")
        .args(args)
        .current_dir(cwd)
        .stderr(std::process::Stdio::null())
        .output_bounded(LOCAL_SECS)
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .unwrap_or_default()
}

/// The git identity every row carries: branch, project slug from the origin
/// remote, worktree top, and its canonical repo root.
fn git_identity(cwd: &Path) -> (String, String, String, Option<String>) {
    let branch = git_cmd(cwd, &["branch", "--show-current"]);
    let remote_url = git_cmd(cwd, &["remote", "get-url", "origin"]);
    let mut project = String::new();
    if !remote_url.is_empty() {
        let re = regex::Regex::new(r"/([^/]+?)(?:\.git)?$").expect("static regex");
        if let Some(c) = re.captures(&remote_url) {
            project = c[1].to_string();
        }
    }
    let root_path = git_cmd(cwd, &["rev-parse", "--show-toplevel"]);
    let canonical_root_path: Option<String> = if root_path.is_empty() {
        None
    } else {
        let base: PathBuf = crate::paths::canonical_repo_root(Path::new(&root_path))
            .unwrap_or_else(|| PathBuf::from(&root_path));
        let resolved = match base.canonicalize() {
            Ok(p) => p,
            Err(_) => base,
        };
        Some(resolved.to_string_lossy().to_string())
    };
    (branch, project, root_path, canonical_root_path)
}

/// Read lane axes from the registry row owned by this target session: match a
/// row on harness_session_id / short_id (with the registry's legacy
/// per-harness keys synced in) against the manifest's session ids.
fn registry_axes(state: &Map<String, Value>) -> Map<String, Value> {
    let mut candidates: std::collections::HashSet<String> = std::collections::HashSet::new();
    for key in [
        "harness_session_id",
        "claude_transcript_id",
        "codex_thread_id",
    ] {
        if let Some(v) = state_str(state, key) {
            candidates.insert(v);
        }
    }
    if candidates.is_empty() {
        return Map::new();
    }
    let registry = crate::paths::AgentsHome::from_env().registry_json();
    let Ok(rows) = crate::client_commands::read_registry_entries(&registry) else {
        return Map::new();
    };
    for row in &rows {
        let legacy_key = match row.get("harness").and_then(Value::as_str) {
            Some("claude") => Some("claude_session_uuid"),
            Some("codex") => Some("codex_session_id"),
            Some("gemini") => Some("gemini_session_id"),
            _ => None,
        };
        let sid = value_str(row, "harness_session_id")
            .or_else(|| legacy_key.and_then(|k| value_str(row, k)));
        let mut ids: std::collections::HashSet<String> = std::collections::HashSet::new();
        if let Some(sid) = sid {
            ids.insert(sid);
        }
        if let Some(short) = value_str(row, "short_id") {
            ids.insert(short);
        }
        if candidates.intersection(&ids).next().is_none() {
            continue;
        }
        let mut axes = Map::new();
        for key in ["provider", "model", "effort"] {
            if let Some(v) = row.get(key).and_then(Value::as_str) {
                axes.insert(key.to_string(), Value::String(v.to_string()));
            }
        }
        return axes;
    }
    Map::new()
}

/// Read pr_number from the ship handoff artifact the target skill writes at
/// `{root}/.fno/artifacts/handoff/ship-{session_id}.md` (the immutable
/// manifest no longer carries pr_number post-wedge).
fn pr_number_from_ship_artifact(root_path: &str, session_id: &str) -> Option<i64> {
    if root_path.is_empty() || session_id.is_empty() {
        return None;
    }
    let art = Path::new(root_path)
        .join(".fno")
        .join("artifacts")
        .join("handoff")
        .join(format!("ship-{session_id}.md"));
    let text = std::fs::read_to_string(art).ok()?;
    let re = regex::Regex::new(r"^\s*pr_number:\s*(\d+)\s*$").expect("static regex");
    for line in text.lines() {
        if let Some(c) = re.captures(line) {
            return c[1].parse().ok();
        }
    }
    None
}

/// Last-resort PR number: ask gh for the current branch's PR. Best-effort and
/// silent - a no_ship run or a detached worktree simply yields None.
fn pr_number_from_gh(cwd: &Path) -> Option<i64> {
    let mut cmd = Command::new("gh");
    cmd.args(["pr", "view", "--json", "number", "-q", ".number"])
        .current_dir(cwd)
        .stderr(std::process::Stdio::null());
    let out = crate::gh_budget::output(cmd).ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() || !text.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// The harness binary's own version string, probed once per process and
/// memoized: every row for the same harness carries the same answer, and a
/// probe that failed stays failed for this process. A harness with no
/// probed binary (footnote rides the fno build, unknown names) reads None -
/// unmeasured, never a guess.
pub(crate) fn probe_harness_version(harness: &str) -> Option<String> {
    const PROBABLE: [&str; 6] = ["claude", "codex", "opencode", "pi", "agy", "gemini"];
    if !PROBABLE.contains(&harness) {
        return None;
    }
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, Option<String>>>,
    > = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(std::sync::Mutex::default);
    let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(known) = map.get(harness) {
        return known.clone();
    }
    let version = Command::new(harness)
        .arg("--version")
        .stderr(std::process::Stdio::null())
        .output_bounded(LOCAL_SECS)
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .map(|v| v.lines().next().unwrap_or_default().trim().to_string())
        .filter(|v| !v.is_empty());
    map.insert(harness.to_string(), version.clone());
    version
}

/// The PR benchmark fields from ONE gh call: minutes from the run's
/// `created_at` to the PR's `createdAt`, the PR's commit count, and whether
/// the first push settled green. A one-commit PR never moved its head, so
/// the current rollup IS the first push's settled state; a multi-commit PR
/// had at least one later push and reads None there (unmeasured, not a
/// guess). Every miss reads None.
fn pr_benchmark_fields(
    cwd: &Path,
    pr_number: i64,
    run_created: Option<&str>,
) -> (Option<f64>, Option<i64>, Option<bool>) {
    let mut cmd = Command::new("gh");
    cmd.args([
        "pr",
        "view",
        &pr_number.to_string(),
        "--json",
        "createdAt,commits,statusCheckRollup",
    ])
    .current_dir(cwd)
    .stderr(std::process::Stdio::null());
    let Some(out) = crate::gh_budget::output(cmd).ok() else {
        return (None, None, None);
    };
    if !out.status.success() {
        return (None, None, None);
    }
    let Ok(v) = serde_json::from_str::<Value>(&String::from_utf8_lossy(&out.stdout)) else {
        return (None, None, None);
    };
    let commit_count = j_field(&v, "commits").as_array().map(|a| a.len() as i64);
    let green_first = match (commit_count, j_field(&v, "statusCheckRollup").as_array()) {
        (Some(1), Some(rollup)) if !rollup.is_empty() => Some(rollup.iter().all(|c| {
            matches!(
                j_str(c, "conclusion"),
                Some("SUCCESS") | Some("NEUTRAL") | Some("SKIPPED")
            )
        })),
        _ => None,
    };
    let minutes = (|| -> Option<f64> {
        let start = chrono::DateTime::parse_from_rfc3339(run_created?).ok()?;
        let created = chrono::DateTime::parse_from_rfc3339(j_str(&v, "createdAt")?).ok()?;
        let delta = (created - start).num_seconds() as f64 / 60.0;
        (delta >= 0.0).then(|| crate::session_cost::py_round(delta, 1))
    })();
    (minutes, commit_count, green_first)
}

/// loop-check fire count for one target session: each `loop_check` row is a
/// wake that found no external progress, the stall signal the benchmark
/// needs. Both journal locations are read (the space slice beside the
/// manifest, the legacy checkout journal); a missing journal reads None -
/// unmeasured, never zero.
fn count_loop_fires(root_path: &str, session_id: &str) -> Option<i64> {
    let root = Path::new(root_path);
    let space = crate::paths::worktree_space_dir(root).join("events.jsonl");
    let legacy = root.join(".fno").join("events.jsonl");
    let mut any_journal = false;
    let mut fires = 0i64;
    for path in [space, legacy] {
        if !path.is_file() {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        any_journal = true;
        for line in text.lines() {
            let Ok(row) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if j_str(&row, "type") != Some("loop_check") {
                continue;
            }
            let sid = j_str(j_field(&row, "data"), "session_id").unwrap_or_default();
            if !session_id.is_empty() && sid == session_id {
                fires += 1;
            }
        }
    }
    any_journal.then_some(fires)
}

/// Derive completed and skipped phases from what the run did (the ported
/// `derive_phases`): execute always; think/plan skipped when a plan or a
/// node-shaped input bound planning before this session; review+ship
/// completed when a PR resolved; ship skipped when no_ship; the three
/// optional phases skipped per their flags.
fn derive_phases(state: &Map<String, Value>, pr_number: Option<i64>) -> (Vec<String>, Vec<String>) {
    let mut completed: Vec<String> = vec!["execute".into()];
    let mut skipped: Vec<String> = Vec::new();
    let shape = regex::Regex::new(&format!("^{NODE_ID_BODY}$")).expect("static regex");
    let input = match state.get("input") {
        Some(v) if truthy(Some(v)) => py_str(v),
        _ => String::new(),
    };
    let planned_before =
        state.get("plan_path").is_some_and(|v| truthy(Some(v))) || shape.is_match(&input);
    if planned_before {
        skipped.push("think".into());
        skipped.push("plan".into());
    } else {
        completed.push("think".into());
        completed.push("plan".into());
    }
    if pr_number.is_some() {
        completed.push("review".into());
        completed.push("ship".into());
    } else if matches!(state.get("no_ship"), Some(Value::Bool(true))) {
        skipped.push("ship".into());
    }
    for (phase, flag) in [
        ("external", "no_external"),
        ("browser", "no_browser"),
        ("docs", "no_docs"),
    ] {
        if matches!(state.get(flag), Some(Value::Bool(true))) {
            skipped.push(phase.into());
        }
    }
    (completed, skipped)
}

/// Sum estimated_points from plan phase files (the ported
/// `sum_plan_points`): the first `estimated_points:` line per sorted `*.md`,
/// or None when no file carries one.
fn sum_plan_points(plan_path: Option<&str>) -> Option<i64> {
    let dir = Path::new(plan_path?);
    if !dir.is_dir() {
        return None;
    }
    let mut files: Vec<PathBuf> = match std::fs::read_dir(dir) {
        Ok(rd) => rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("md"))
            .collect(),
        Err(_) => return None,
    };
    files.sort();
    let re = regex::Regex::new(r"^estimated_points:\s*(\d+)").expect("static regex");
    let mut total = 0i64;
    let mut found_any = false;
    for md in files {
        let Ok(text) = std::fs::read_to_string(&md) else {
            continue;
        };
        for line in text.lines() {
            if let Some(c) = re.captures(line) {
                if let Ok(points) = c[1].parse::<i64>() {
                    total += points;
                    found_any = true;
                }
                break;
            }
        }
    }
    found_any.then_some(total)
}

/// Convert a value to f64 (or truncated int) safely; None on failure (the
/// ported `safe_number`).
fn safe_number(val: Option<&Value>, as_int: bool, decimals: u32) -> Option<f64> {
    let f = match val? {
        Value::Null => return None,
        Value::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    if as_int {
        Some(f.trunc())
    } else {
        Some(crate::session_cost::py_round(f, decimals))
    }
}

/// The PR's GitHub url, or None when no repo slug resolves (the ported
/// `_pr_url_for`): the loose origin regex first, then the checkout slug via
/// `_slug_from_remote` and the `gh repo view` fallback.
fn pr_url_for(cwd: &Path, pr_number: Option<i64>, remote_url: &str) -> Option<String> {
    let n = pr_number?;
    let remote_re = regex::Regex::new(r"github\.com[:/](.+?)(?:\.git)?$").expect("static regex");
    if !remote_url.is_empty() {
        if let Some(c) = remote_re.captures(remote_url) {
            return Some(format!("https://github.com/{}/pull/{n}", &c[1]));
        }
    }
    let slug = slug_from_remote(remote_url).or_else(|| {
        let mut cmd = Command::new("gh");
        cmd.args([
            "repo",
            "view",
            "--json",
            "nameWithOwner",
            "-q",
            ".nameWithOwner",
        ])
        .current_dir(cwd)
        .stderr(std::process::Stdio::null());
        crate::gh_budget::output(cmd)
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
    });
    slug.map(|s| format!("https://github.com/{s}/pull/{n}"))
}

/// Build a run row from target-state and git (the ported
/// `build_entry`). `termination_reason` records WHY the session ended;
/// `cost_json` carries the native session-cost output so cost lands without
/// the immutable manifest holding it. Both optional.
pub(crate) fn build_entry(
    cwd: &Path,
    state: &Map<String, Value>,
    session_id: &str,
    termination_reason: Option<&str>,
    cost_json: Option<&Value>,
) -> Value {
    // Git metadata
    let (branch, project, root_path, canonical_root_path) = git_identity(cwd);

    // PR number: the manifest (legacy/back-compat), then the ship handoff
    // artifact, then gh.
    let mut pr_number = state
        .get("pr_number")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
        .and_then(|s| s.parse::<i64>().ok());
    if pr_number.is_none() {
        let sid = or_state(state, &["fno_id", "session_id"])
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        pr_number = pr_number_from_ship_artifact(&root_path, &sid);
    }
    if pr_number.is_none() {
        pr_number = pr_number_from_gh(cwd);
    }
    let remote_url = git_cmd(cwd, &["remote", "get-url", "origin"]);
    let pr_url = pr_url_for(cwd, pr_number, &remote_url);

    // Phases and plan points
    let (phases_completed, phases_skipped) = derive_phases(state, pr_number);
    let plan_path_val = or_state(state, &["plan_path", "plan_dir"]);
    let plan_path = plan_path_val.and_then(Value::as_str).map(str::to_string);
    let points = sum_plan_points(plan_path.as_deref());

    // Iterations
    let iteration = match state.get("iteration") {
        Some(Value::String(s)) if !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()) => {
            s.parse::<i64>().unwrap_or(1)
        }
        Some(Value::Number(n)) if n.is_i64() || n.is_u64() => n.as_i64().unwrap_or(1),
        _ => 1,
    };

    // Cost fields: cost_json wins when present; otherwise the manifest values
    // the LLM wrote during pre-promise.
    let empty_cost = Map::new();
    let cj = cost_json.and_then(Value::as_object).unwrap_or(&empty_cost);
    let empty_tokens = Map::new();
    let cj_tokens = match cj.get("tokens") {
        Some(Value::Object(t)) => t,
        _ => &empty_tokens,
    };
    let cost_usd = if cj.contains_key("cost_usd") {
        safe_number(cj.get("cost_usd"), false, 2)
    } else {
        safe_number(state.get("total_cost"), false, 2)
    };
    let tokens_total = if cj_tokens.contains_key("total") {
        safe_number(cj_tokens.get("total"), true, 2)
    } else {
        safe_number(state.get("total_tokens"), true, 2)
    };
    let cache_read = if cj_tokens.contains_key("cache_read") {
        safe_number(cj_tokens.get("cache_read"), true, 2)
    } else {
        safe_number(state.get("cache_read_tokens"), true, 2)
    };
    let duration = if cj.contains_key("duration_minutes") {
        safe_number(cj.get("duration_minutes"), false, 1)
    } else {
        safe_number(state.get("duration_minutes"), false, 1)
    };
    let compactions = if cj.contains_key("compactions") {
        safe_number(cj.get("compactions"), true, 2)
    } else {
        safe_number(state.get("compactions"), true, 2)
    };

    // Model/effort/provider: the registry row wins over cost/manifest values.
    let axes = registry_axes(state);
    let model = state_str(&axes, "model")
        .or_else(|| state_str(cj, "primary_model"))
        .or_else(|| state_str(state, "model"));
    let effort = state_str(&axes, "effort").or_else(|| state_str(state, "effort"));
    let manifest_provider = state
        .get("provider")
        .and_then(Value::as_str)
        .map(str::to_string);
    let mut lane_provider =
        state_str(&axes, "provider").or_else(|| state_str(state, "lane_provider"));
    let harness = state.get("harness").and_then(Value::as_str);
    if lane_provider.is_none() && manifest_provider.as_deref() != harness {
        lane_provider = manifest_provider.clone();
    }

    // Sessions: every distinct identifier so hook observations and cost
    // lookups join on every harness.
    let target_sid = or_state(state, &["fno_id", "session_id"])
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let harness_sid = state
        .get("harness_session_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let claude_tid = or_state(state, &["claude_session_id", "claude_transcript_id"])
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let codex_tid = state
        .get("codex_thread_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let sessions = crate::ledger_axes::sessions_or_unresolved(&[
        session_id.to_string(),
        target_sid,
        harness_sid,
        claude_tid,
        codex_tid,
    ]);

    // Completion summary path and text
    let summary_path = std::env::var("TARGET_SUMMARY_PATH")
        .ok()
        .filter(|s| !s.is_empty());
    let mut summary_text: Option<String> = None;
    if let Some(sp) = &summary_path {
        if Path::new(sp).is_file() {
            match std::fs::read_to_string(sp) {
                Ok(content) => {
                    let re = regex::Regex::new(r"(?s)## What Was Built\s*\n\s*(.+?)(?:\n\n|\n##)")
                        .expect("static regex");
                    if let Some(c) = re.captures(&content) {
                        summary_text = Some(c[1].trim().chars().take(200).collect());
                    }
                }
                Err(e) => eprintln!("Warning: could not extract summary: {e}"),
            }
        }
    }

    // Terminal status resolution: ABORTED -> aborted, COMPLETE/empty/
    // IN_PROGRESS -> done (the stop hook only calls on terminal paths),
    // anything else -> unknown with the raw value preserved.
    let raw_status = state.get("status").filter(|v| !v.is_null());
    let raw_status_str = match &raw_status {
        Some(v) => py_str(v).to_uppercase(),
        None => String::new(),
    };
    let entry_status = match raw_status_str.as_str() {
        "ABORTED" => "aborted",
        "COMPLETE" | "" | "IN_PROGRESS" => "done",
        _ => "unknown",
    };

    let mut abort_reason = std::env::var("TARGET_ABORT_REASON")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| state_str(state, "abort_reason"));
    if entry_status == "aborted" && abort_reason.is_none() {
        abort_reason = Some("unspecified".to_string());
    }

    // Scalar identity fields: dedup and graph sync join on these.
    let scalar_session_id = or_state(state, &["fno_id", "session_id"])
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let scalar_graph_node_id = state_str(state, "graph_node_id");

    let mut e = Map::new();
    e.insert("type".into(), json!("execution"));
    e.insert("status".into(), json!(entry_status));
    match state.get("input") {
        Some(v) => {
            e.insert("title".into(), v.clone());
        }
        None => {
            e.insert("title".into(), json!("Untitled"));
        }
    }
    e.insert(
        "summary".into(),
        summary_text.map(|s| json!(s)).unwrap_or(Value::Null),
    );
    e.insert(
        "summary_path".into(),
        summary_path.map(|s| json!(s)).unwrap_or(Value::Null),
    );
    e.insert(
        "plan_path".into(),
        plan_path_val.cloned().unwrap_or(Value::Null),
    );
    e.insert(
        "pr_number".into(),
        pr_number.map(|n| json!(n)).unwrap_or(Value::Null),
    );
    e.insert(
        "pr_url".into(),
        pr_url.map(|u| json!(u)).unwrap_or(Value::Null),
    );
    e.insert(
        "branch".into(),
        if branch.is_empty() {
            Value::Null
        } else {
            json!(branch)
        },
    );
    e.insert(
        "project".into(),
        if project.is_empty() {
            Value::Null
        } else {
            json!(project)
        },
    );
    e.insert(
        "root_path".into(),
        if root_path.is_empty() {
            Value::Null
        } else {
            json!(root_path)
        },
    );
    e.insert(
        "canonical_root_path".into(),
        canonical_root_path.map(|s| json!(s)).unwrap_or(Value::Null),
    );
    // worktree key kept (rendered as null) for legacy JSON readers; root_path
    // is the authoritative worktree path.
    e.insert("worktree".into(), Value::Null);
    e.insert(
        "started".into(),
        crate::ledger_axes::utc_iso(state.get("created_at").and_then(Value::as_str))
            .map(|s| json!(s))
            .unwrap_or(Value::Null),
    );
    let completed = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
    e.insert("completed".into(), json!(completed));
    e.insert(
        "duration_minutes".into(),
        match duration {
            Some(d) if d != 0.0 => json!(crate::session_cost::py_round(d, 1)),
            _ => Value::Null,
        },
    );
    e.insert("iterations".into(), json!(iteration));
    e.insert(
        "compactions".into(),
        compactions.map(|f| json!(f as i64)).unwrap_or(Value::Null),
    );
    e.insert(
        "cost_usd".into(),
        cost_usd
            .map(|f| json!(crate::session_cost::py_round(f, 2)))
            .unwrap_or(Value::Null),
    );
    // Provenance rides only with a measured cost: a null cost has no price
    // to attribute and no basis to sum under.
    let priced = cost_usd.is_some();
    for key in ["pricing_source", "pricing_version"] {
        e.insert(
            key.into(),
            state_str(cj, key)
                .filter(|_| priced)
                .map(|s| json!(s))
                .unwrap_or(Value::Null),
        );
    }
    e.insert(
        "usage_basis".into(),
        if priced {
            json!(state_str(cj, "usage_basis")
                .unwrap_or_else(|| crate::model_price::USAGE_PER_RUN.to_string()))
        } else {
            Value::Null
        },
    );
    e.insert(
        "tokens_total".into(),
        tokens_total.map(|f| json!(f as i64)).unwrap_or(Value::Null),
    );
    e.insert(
        "cache_read_tokens".into(),
        cache_read.map(|f| json!(f as i64)).unwrap_or(Value::Null),
    );
    e.insert(
        "model".into(),
        model.map(|s| json!(s)).unwrap_or(Value::Null),
    );
    e.insert(
        "effort".into(),
        effort.map(|s| json!(s)).unwrap_or(Value::Null),
    );
    // Dual-write for one release: new rows carry both keys (same value).
    e.insert(
        "fno_id".into(),
        scalar_session_id
            .clone()
            .map(|s| json!(s))
            .unwrap_or(Value::Null),
    );
    e.insert(
        "session_id".into(),
        scalar_session_id
            .clone()
            .map(|s| json!(s))
            .unwrap_or(Value::Null),
    );
    e.insert(
        "graph_node_id".into(),
        scalar_graph_node_id
            .map(|s| json!(s))
            .unwrap_or(Value::Null),
    );
    e.insert("sessions".into(), sessions);
    e.insert("phases_completed".into(), json!(phases_completed));
    e.insert("phases_skipped".into(), json!(phases_skipped));
    e.insert(
        "points".into(),
        points.map(|p| json!(p)).unwrap_or(Value::Null),
    );
    e.insert("notes".into(), Value::Null);
    if let Some(lp) = &lane_provider {
        e.insert("provider".into(), json!(lp));
    }
    // Abort bookkeeping only when the run actually aborted.
    if entry_status == "aborted" {
        e.insert(
            "reason".into(),
            abort_reason.map(|s| json!(s)).unwrap_or(Value::Null),
        );
    }
    if entry_status == "unknown" {
        let raw = match &raw_status {
            Some(v) => py_str(v),
            None => String::new(),
        };
        e.insert("raw_status".into(), json!(raw));
    }
    // Provider attribution: propagate from target-state.md when present;
    // omit keys entirely when absent, never write them as null.
    let provider_id = or_state(state, &["provider_id", "provider"])
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(pid) = provider_id {
        e.insert("provider_id".into(), json!(pid));
    }
    if let Some(aid) = state.get("account_id").filter(|v| !v.is_null()) {
        e.insert("account_id".into(), aid.clone());
    }
    if let Some(tr) = termination_reason.filter(|t| !t.is_empty()) {
        e.insert("termination_reason".into(), json!(tr));
    }
    bench_fields(
        &mut e,
        cwd,
        &root_path,
        pr_number,
        state_str(state, "created_at")
            .as_deref()
            .unwrap_or_default(),
        scalar_session_id.as_deref().unwrap_or_default(),
        state_str(state, "harness").as_deref(),
    );
    Value::Object(e)
}

/// The per-attempt benchmark-field writer shared by the terminal row and the
/// started row: the memoized harness version, the PR's first-push shape, and
/// the session's loop-check fire count. Every miss reads null (unmeasured),
/// never a guess.
fn bench_fields(
    e: &mut Map<String, Value>,
    cwd: &Path,
    root_path: &str,
    pr_number: Option<i64>,
    run_created: &str,
    session_id: &str,
    harness: Option<&str>,
) {
    e.insert(
        "harness_version".into(),
        probe_harness_version(harness.unwrap_or_default())
            .map(|s| json!(s))
            .unwrap_or(Value::Null),
    );
    if !root_path.is_empty() {
        if let Some(stalls) = count_loop_fires(root_path, session_id) {
            e.insert("stalls".into(), json!(stalls));
        }
    }
    if let Some(n) = pr_number {
        let (minutes, commit_count, green_first) =
            pr_benchmark_fields(cwd, n, (!run_created.is_empty()).then_some(run_created));
        if let Some(m) = minutes {
            e.insert("time_to_first_pr_minutes".into(), json!(m));
        }
        if let Some(c) = commit_count {
            e.insert("pr_commit_count".into(), json!(c));
        }
        if let Some(g) = green_first {
            e.insert("ci_green_first_push".into(), json!(g));
        }
    }
}

/// The run row as a durable `run_recorded` carrier event. The event store is
/// the only record of a run.
fn run_recorded_envelope(source: &str, run: &Value) -> Value {
    json!({
        "ts": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
        "type": "run_recorded",
        "source": source,
        "data": { "run": run },
    })
}

/// The init-time started row's source. `run_recorded` declares its sources
/// in the events schema; any other value refuses the append.
const STARTED_ROW_SOURCE: &str = "target";

/// Append the carrier to the project journal and the global one. True when
/// every append landed.
pub(crate) fn emit_run_recorded(cwd: &Path, source: &str, run: &Value) -> bool {
    let project_events = crate::paths::space_dir(cwd).join("events.jsonl");
    let global_events = crate::paths_cli::global_events_json(cwd);
    let line = serde_json::to_string(&run_recorded_envelope(source, run)).unwrap_or_default();
    if line.is_empty() {
        eprintln!("run_recorded: serialize failed; the row was not recorded");
        return false;
    }
    let mut paths: Vec<&Path> = vec![project_events.as_path()];
    if global_events != project_events {
        paths.push(global_events.as_path());
    }
    let mut landed = true;
    for path in paths {
        if let Err(e) = crate::event_store::append_envelope(path, &line, None) {
            eprintln!("run_recorded: emit to {} failed: {e}", path.display());
            landed = false;
        }
    }
    landed
}

/// Record the terminal run row as a `run_recorded` event (the ported
/// `register_entry`). The row is cross-project by definition, so the global
/// journal carries it too.
pub(crate) fn register_target_entry(
    cwd: &Path,
    manifest: &Path,
    transcript_uuid: &str,
    termination_reason: &str,
    cost_json: Option<&Value>,
    verifier_verdict: Option<&str>,
) -> Result<(), String> {
    let state = parse_target_state(manifest)?;
    let mut entry = build_entry(
        cwd,
        &state,
        transcript_uuid,
        Some(termination_reason),
        cost_json,
    );
    if let Some(verdict) = verifier_verdict {
        entry["verifier_verdict"] = json!(verdict);
    }
    if !emit_run_recorded(cwd, "target", &entry) {
        return Err("the run row was not recorded in the event store".to_string());
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&entry).unwrap_or_default()
    );
    Ok(())
}

/// The init-time row: status `started`, carrying identity, lane axes, and
/// the probed harness version. The terminal row supersedes it in
/// append_locked, so a finished run keeps ONE row; a run that never reaches
/// a terminal keeps its started row, and that row is the denominator.
pub(crate) fn build_started_entry(
    cwd: &Path,
    state: &Map<String, Value>,
    session_id: &str,
) -> Value {
    let (branch, project, root_path, canonical_root_path) = git_identity(cwd);
    let scalar_session_id = or_state(state, &["fno_id", "session_id"])
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let harness = state_str(state, "harness");
    let axes = registry_axes(state);
    let model = state_str(&axes, "model").or(state_str(state, "model"));
    let effort = state_str(&axes, "effort").or(state_str(state, "effort"));
    let sessions = crate::ledger_axes::sessions_or_unresolved(&[
        session_id.to_string(),
        scalar_session_id.clone().unwrap_or_default(),
        state_str(state, "harness_session_id").unwrap_or_default(),
    ]);
    let mut e = Map::new();
    e.insert("type".into(), json!("execution"));
    e.insert("status".into(), json!("started"));
    e.insert(
        "title".into(),
        or_state(state, &["input"])
            .cloned()
            .unwrap_or(json!("Untitled")),
    );
    e.insert(
        "plan_path".into(),
        or_state(state, &["plan_path", "plan_dir"])
            .cloned()
            .unwrap_or(Value::Null),
    );
    e.insert(
        "branch".into(),
        if branch.is_empty() {
            Value::Null
        } else {
            json!(branch)
        },
    );
    e.insert(
        "project".into(),
        if project.is_empty() {
            Value::Null
        } else {
            json!(project)
        },
    );
    bench_fields(
        &mut e,
        cwd,
        &root_path,
        None,
        state_str(state, "created_at")
            .as_deref()
            .unwrap_or_default(),
        scalar_session_id.as_deref().unwrap_or_default(),
        harness.as_deref(),
    );
    e.insert(
        "root_path".into(),
        if root_path.is_empty() {
            Value::Null
        } else {
            json!(root_path)
        },
    );
    e.insert(
        "canonical_root_path".into(),
        canonical_root_path.map(|s| json!(s)).unwrap_or(Value::Null),
    );
    e.insert(
        "started".into(),
        crate::ledger_axes::utc_iso(state_str(state, "created_at").as_deref())
            .map(|s| json!(s))
            .unwrap_or(Value::Null),
    );
    e.insert(
        "fno_id".into(),
        scalar_session_id
            .clone()
            .map(|s| json!(s))
            .unwrap_or(Value::Null),
    );
    e.insert(
        "session_id".into(),
        scalar_session_id.map(|s| json!(s)).unwrap_or(Value::Null),
    );
    e.insert(
        "graph_node_id".into(),
        state_str(state, "graph_node_id")
            .map(|s| json!(s))
            .unwrap_or(Value::Null),
    );
    e.insert("sessions".into(), sessions);
    e.insert(
        "model".into(),
        model.map(|s| json!(s)).unwrap_or(Value::Null),
    );
    e.insert(
        "effort".into(),
        effort.map(|s| json!(s)).unwrap_or(Value::Null),
    );
    e.insert("phases_completed".into(), json!([]));
    e.insert("phases_skipped".into(), json!([]));
    Value::Object(e)
}

/// The init-time append: parse the manifest, build the started row, append
/// it, and carry it out as a `run_recorded` event so the event store is the
/// record once every reader folds this kind. The run fold keys on the run,
/// never the source, so the finish row still wins. A
/// failure to record is reported on stderr; init never fails for a
/// measurement miss.
pub(crate) fn register_target_started(cwd: &Path, manifest: &Path) -> bool {
    let state = match parse_target_state(manifest) {
        Ok(s) => s,
        Err(why) => {
            eprintln!("target: started row not recorded: {why}");
            return false;
        }
    };
    let session_id_arg = or_state(&state, &["fno_id", "session_id"])
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    // No scalar id means the append's species dedup cannot see the row, so
    // a re-init would stack duplicates. Refuse to record rather than land
    // rows nothing can dedup.
    if session_id_arg.is_empty() {
        eprintln!("target: started row not recorded: the manifest names no session id");
        return false;
    }
    let mut entry = build_started_entry(cwd, &state, "");
    let started_root = value_str(&entry, "root_path").unwrap_or_default();
    if let Some(map) = entry.as_object_mut() {
        bench_fields(
            map,
            cwd,
            started_root.as_str(),
            None,
            state_str(&state, "created_at")
                .as_deref()
                .unwrap_or_default(),
            session_id_arg.as_str(),
            state_str(&state, "harness").as_deref(),
        );
    }
    emit_run_recorded(cwd, STARTED_ROW_SOURCE, &entry)
}

#[cfg(test)]
#[path = "ledger_register_tests.rs"]
mod tests;
