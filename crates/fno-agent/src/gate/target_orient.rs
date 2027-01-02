//! The orientation report, ported from `fno/target/orient.py` (the subset
//! `fno do target init`'s post-step prints). Read-only, never raises: each
//! line resolves independently and degrades to `unknown` plus its resolving
//! command, never a stack trace. The parity contract is the frozen init
//! goldens, which carry this report byte for byte on the states a fresh init
//! lands in.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use crate::gate::loopcheck::self_review_floor::EMIT_SHAPE;
use crate::harness::{AsHarness, Harness};
use crate::pid::Pid;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;

// ── the manifest read ─────────────────────────────────────────────────────────

/// The manifest's bound `plan_path`, or `None` when no manifest exists or
/// the field is empty.
pub(crate) fn manifest_plan_path(project_root: &Path) -> Option<String> {
    read_manifest(project_root)?
        .remove("plan_path")
        .filter(|p| !p.is_empty())
}

/// The merged session manifest: the YAML frontmatter keys (between the `---`
/// fence lines) plus exactly the three body keys the helper appends below
/// them -- the shared reader's contract. Body-key ORDER is not assumed (the
/// helper writes `graph_node_id` after the claim keys), and any other line
/// below the fence is prose about the manifest, not a field.
pub fn read_manifest(project_root: &Path) -> Option<BTreeMap<String, String>> {
    const BODY_KEYS: [&str; 3] = ["graph_node_id", "target_claim_key", "target_claim_holder"];
    let path = manifest_path(project_root)?;
    let text = std::fs::read_to_string(path).ok()?;
    let mut raw = BTreeMap::new();
    let mut fence = 0usize; // 0 before the frontmatter, 1 inside, 2 in the body
    for line in text.lines() {
        let line = line.trim();
        if line == "---" {
            fence += 1;
            continue;
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        // A prose sentence with a colon is not a manifest key: keys are
        // snake_case identifiers.
        let key = key.trim();
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        if fence < 2 || BODY_KEYS.contains(&key) {
            let value = value.trim();
            let value = value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
                .unwrap_or(value);
            raw.insert(key.to_string(), value.to_string());
        }
    }
    if raw.is_empty() {
        None
    } else {
        Some(raw)
    }
}

/// One manifest field, read by key.
pub fn manifest_get<'a>(manifest: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    manifest.get(key).map(String::as_str)
}

/// The session manifest path: the worktree slice of the space when that
/// exists, else the pre-space checkout manifest (the Python read's exact
/// order: space first when present, legacy fallback when not).
pub(crate) fn manifest_path(project_root: &Path) -> Option<PathBuf> {
    let space = crate::paths::worktree_space_dir(project_root).join("target-state.md");
    if space.is_file() {
        return Some(space);
    }
    let legacy = project_root.join(".fno").join("target-state.md");
    legacy.is_file().then_some(legacy)
}

fn manifest_str(raw: &Option<BTreeMap<String, String>>, key: &str) -> String {
    raw.as_ref()
        .and_then(|m| m.get(key))
        .map(|v| v.trim().to_string())
        .unwrap_or_default()
}

// ── liveness ─────────────────────────────────────────────────────────────────

/// Best-effort: is `pid` a running process on THIS host? Biased toward LIVE
/// on any uncertainty: a false-live costs one autonomous /think, a false-dead
/// would archive a still-running session's manifest.
fn pid_alive(pid_val: &str) -> bool {
    let Ok(pid) = pid_val.trim().parse::<i64>() else {
        return false;
    };
    // EPERM reads biased live: exists-but-not-ours.
    Pid::try_from(pid).is_ok_and(|p| p.exists())
}

/// The claim lockfile state for `claim_key` (free|live|suspect|stale|
/// corrupted), or None when the read degrades -- the caller must NOT treat
/// that as confirmed-dead.
fn claim_state(claim_key: &str) -> Option<&'static str> {
    let (state, _record) = crate::claims::status(claim_key, None);
    Some(state.as_str())
}

/// `(state, reason)` where state is live | dead | none. The node claim is the
/// ONLY durable liveness signal (session-pid anchored + TTL-protected);
/// `owner_pid` is the transient init wrapper pid that dies seconds after
/// init, so it can only ever PROVE life. DEAD is asserted solely from a claim
/// confirmed absent/expired; every other shape biases live.
fn manifest_liveness(raw: &Option<BTreeMap<String, String>>) -> (String, String) {
    let Some(_) = raw else {
        return ("none".into(), "no manifest".into());
    };
    let claim_key = manifest_str(raw, "target_claim_key");
    if !claim_key.is_empty() {
        let state = claim_state(&claim_key);
        if matches!(state, Some("live") | Some("suspect")) {
            return (
                "live".into(),
                format!("claim {claim_key} {}", state.unwrap()),
            );
        }
        if matches!(state, Some("free") | Some("stale")) {
            return (
                "dead".into(),
                format!("claim {claim_key} {}", state.unwrap()),
            );
        }
        // corrupted / unreadable -> claim signal unavailable, cannot confirm
        return (
            "live".into(),
            format!("claim {claim_key} unreadable (biased live)"),
        );
    }
    if pid_alive(&manifest_str(raw, "owner_pid")) {
        return ("live".into(), "owner_pid alive".into());
    }
    (
        "live".into(),
        "no claim key; owner_pid transient (biased live)".into(),
    )
}

/// Authority fails CLOSED: a stamped grant anchored by a LIVE claim, nothing
/// else. Liveness's bias toward live is right for `attended` and wrong here,
/// where a stale grant silently un-prompts every session that reads it -- so
/// no claim, no authority, which is also why a free-text run cannot hold one.
pub fn authority_granted(raw: &Option<BTreeMap<String, String>>) -> bool {
    let Some(map) = raw else {
        return false;
    };
    if map
        .get("authority")
        .map(|v| v.trim().to_ascii_lowercase())
        .as_deref()
        != Some("full")
    {
        return false;
    }
    let claim_key = manifest_str(raw, "target_claim_key");
    !claim_key.is_empty() && matches!(claim_state(&claim_key), Some("live") | Some("suspect"))
}

// ── git helpers (self-contained so orient never imports target_init) ─────────

fn git_out(cwd: &Path, args: &[&str]) -> Option<String> {
    let out = fno_proto::git::git_at(cwd)
        .args(args)
        .output_bounded(LOCAL_SECS)
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn is_linked_worktree(cwd: &Path) -> bool {
    let (Some(gdir), Some(common)) = (
        git_out(cwd, &["rev-parse", "--git-dir"]),
        git_out(cwd, &["rev-parse", "--git-common-dir"]),
    ) else {
        return false;
    };
    let abs = |p: &str| -> PathBuf {
        let path = Path::new(p);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            cwd.join(path)
        }
    };
    abs(&gdir) != abs(&common)
}

/// The graph-rows read for the report: the ONE loader in `target_init`, with
/// the error surfaced so a caller can degrade distinctly (not-in-graph vs
/// unreadable).
fn graph_rows() -> Result<Vec<serde_json::Value>, String> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    crate::target_init::graph_rows(&cwd).ok_or_else(|| "graph unreadable".to_string())
}

/// The fields of a graph row that the receipt reads.
#[derive(Debug, Default, serde::Deserialize)]
struct NodeRow {
    status: Option<String>,
    pr_number: Option<i64>,
    merge_status: Option<String>,
    plan_path: Option<String>,
    size: Option<String>,
    difficulty: Option<String>,
    done_means: Option<String>,
    details: Option<String>,
}

impl NodeRow {
    fn status(&self) -> &str {
        self.status.as_deref().unwrap_or_default().trim()
    }

    /// A pr_number of 0 reads like absence.
    fn pr(&self) -> Option<i64> {
        self.pr_number.filter(|p| *p != 0)
    }
}

/// Why the graph or the row could not be read.
#[derive(Debug, Clone)]
struct Unread(String);

/// The graph row, or none when the graph does not hold the node.
type RowRead = Result<Option<NodeRow>, Unread>;

fn graph_entry(node_id: &str) -> RowRead {
    let low = node_id.to_ascii_lowercase();
    let row = graph_rows().map_err(Unread)?.into_iter().find(|e| {
        e.get("id")
            .and_then(|v| v.as_str())
            .map(|id| id.to_ascii_lowercase() == low)
            .unwrap_or(false)
    });
    row.map(serde_json::from_value)
        .transpose()
        .map_err(|e| Unread(format!("row unreadable: {e}")))
}

fn graph_find(graph: &[serde_json::Value], token: &str) -> Option<serde_json::Value> {
    let low = token.to_ascii_lowercase();
    graph
        .iter()
        .find(|e| {
            ["id", "slug"].iter().any(|k| {
                e.get(k)
                    .and_then(|v| v.as_str())
                    .map(|v| v.to_ascii_lowercase() == low)
                    .unwrap_or(false)
            })
        })
        .cloned()
}

// ── the report lines ──────────────────────────────────────────────────────────

fn node_line(
    node_id: Option<&str>,
    row: &RowRead,
    manifest_raw: &Option<BTreeMap<String, String>>,
) -> String {
    let Some(node_id) = node_id else {
        return "fresh (no node bound)".to_string();
    };
    let resolve = format!("resolve: fno backlog get {node_id}");
    let entry = match row {
        Ok(Some(entry)) => entry,
        Ok(None) => return format!("unknown (not in graph) | {resolve}"),
        Err(Unread(why)) => return format!("unknown (graph unreadable: {why}) | {resolve}"),
    };
    let status = entry.status();
    let pr = entry.pr();
    // `done` is terminal FIRST: an advisory / no-ship node is `done` without
    // a PR and must not fall through to claim/fresh.
    if status == "done" {
        let Some(pr) = pr else {
            return "done (no PR)".to_string();
        };
        if entry.merge_status.as_deref() == Some("merged") {
            return format!("shipped (PR #{pr} merged)");
        }
        return format!("shipped (PR #{pr}, awaiting merge)");
    }
    if let Some(pr) = pr {
        return format!("half-done (PR #{pr})");
    }
    // In-progress: the current manifest itself holds this node's claim.
    if manifest_str(manifest_raw, "target_claim_key") == format!("node:{node_id}") {
        let holder = {
            let holder = manifest_str(manifest_raw, "target_claim_holder");
            if holder.is_empty() {
                "this session".to_string()
            } else {
                holder
            }
        };
        return format!("in-progress (claim: {holder})");
    }
    if status == "blocked" {
        return "blocked (open dependency)".to_string();
    }
    format!(
        "fresh ({})",
        if status.is_empty() { "ready" } else { status }
    )
}

fn attended_line(manifest_raw: &Option<BTreeMap<String, String>>) -> String {
    let (state, reason) = manifest_liveness(manifest_raw);
    // A DEAD manifest means the owning session is gone: resolve to ATTENDED
    // regardless of the stale stamped value, and NAME it.
    if state == "dead" {
        return format!("true (dead manifest: {reason}; attended)");
    }
    if let Some(map) = manifest_raw {
        if let Some(attended) = map.get("attended") {
            let val = attended.trim().to_ascii_lowercase();
            let mut line = format!("{val} (manifest, live: {reason})");
            if authority_granted(manifest_raw) {
                line.push_str("; authority: full (beastmode)");
            }
            return line;
        }
    }
    // No manifest yet: resolve from the substrate -- FNO_AGENT_SELF (stamped
    // into every spawned worker) is the reliable not-an-operator signal.
    let truthy = |key: &str| {
        std::env::var(key)
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false)
    };
    if truthy("FNO_AGENT_SELF")
        || truthy("FNO_BG")
        || std::env::var("TARGET_UNATTENDED").as_deref() == Ok("1")
    {
        return "false (substrate: spawned/bg worker)".to_string();
    }
    "true (substrate: operator session)".to_string()
}

fn manifest_live_line(manifest_raw: &Option<BTreeMap<String, String>>) -> String {
    let (state, reason) = manifest_liveness(manifest_raw);
    if state == "dead" {
        return format!(
            "dead ({reason}) | archive: \
             fno do state archive --path .fno/target-state.md --type target"
        );
    }
    if state == "none" {
        return "none (no manifest)".to_string();
    }
    format!("live ({reason})")
}

fn worktree_line(project_root: &Path, node_id: Option<&str>) -> String {
    if is_linked_worktree(project_root) {
        return project_root.to_string_lossy().to_string();
    }
    let hint = node_id.unwrap_or("<node>");
    // A checkout that is not a linked worktree is canonical whether or not
    // it sits on main; name the branch it is actually on so the line never
    // says main when the branch is not.
    let branch = git_out(project_root, &["rev-parse", "--abbrev-ref", "HEAD"])
        .unwrap_or_else(|| "HEAD".to_string());
    if branch == "main" {
        format!("on canonical main -- create with: fno do target start {hint}")
    } else if branch == "HEAD" {
        // --abbrev-ref answers HEAD on a detached checkout; git_out's None
        // (git absent or not a repo) lands here too. "unknown branch" stays
        // honest about both, and the line names the command that resolves it,
        // the way the python twin's error path did.
        format!(
            "on canonical (unknown branch; resolve: git rev-parse --abbrev-ref HEAD) -- create with: fno do target start {hint}"
        )
    } else {
        format!("on canonical {branch} -- create with: fno do target start {hint}")
    }
}

/// Whether an agent's local cargo is refused in this repo: its cargo config
/// routes rustc through the fno wrapper, or the config freezes agent builds.
fn cargo_runs_in_ci(project_root: &Path) -> bool {
    std::fs::read_to_string(project_root.join(".cargo/config.toml"))
        .is_ok_and(|text| text.contains("cargo-rustc-wrapper.sh"))
        || crate::test_run::agent_freeze_set(project_root)
}

pub(crate) fn tests_line(project_root: &Path) -> String {
    let mut cmds: Vec<&str> = Vec::new();
    if project_root.join("pyproject.toml").is_file()
        || project_root.join("cli/pyproject.toml").is_file()
    {
        cmds.push("pytest");
    }
    if project_root.join("Cargo.toml").is_file() || project_root.join("crates").is_dir() {
        cmds.push(if cargo_runs_in_ci(project_root) {
            "cargo test in CI only: compile nothing here, push with `fno do pr push`"
        } else {
            "cargo test"
        });
    }
    if project_root.join("package.json").is_file() {
        cmds.push("npm test");
    }
    if cmds.is_empty() {
        return "unknown | resolve: set your repo's test command".to_string();
    }
    cmds.join(" | ")
}

// ── the plan line: reconcile_plan's summary ──────────────────────────────────

/// Backticked token that looks like a repo path: a slash and a dotted
/// extension, no whitespace. The slash requirement excludes dotted config
/// keys and bare commands, the common prose false positives.
fn path_token_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"`([^`\s]+/[^`\s]+\.[A-Za-z0-9_]+)`").unwrap())
}

/// The bound plan as this run read it, so every line answers off one read.
enum PlanRead {
    Absent,
    Unreadable(String),
    Bound {
        path: String,
        text: String,
        /// The one classifier's answer, never a second read of the frontmatter.
        rung: &'static str,
    },
}

fn read_plan(bound: Result<Option<String>, Unread>) -> PlanRead {
    let path = match bound {
        Ok(path) => path.filter(|p| !p.trim().is_empty()),
        Err(_) => return PlanRead::Unreadable("graph unreadable".into()),
    };
    let Some(path) = path else {
        return PlanRead::Absent;
    };
    let file_part = path.split('#').next().unwrap_or(&path);
    match std::fs::read_to_string(file_part) {
        Ok(text) => PlanRead::Bound {
            rung: crate::backlog_ready::plan_rung(
                &serde_json::json!({ "plan_path": path, "cwd": "." }),
            ),
            path,
            text,
        },
        Err(exc) => PlanRead::Unreadable(exc.to_string()),
    }
}

fn plan_line(plan: &PlanRead, project_root: &Path) -> String {
    let (path, text, rung) = match plan {
        PlanRead::Absent => return "none (no plan bound)".to_string(),
        PlanRead::Unreadable(why) => return format!("unknown (plan unreadable: {why})"),
        PlanRead::Bound { path, text, rung } => (path, text, rung),
    };
    let head = format!("{path} (status: {rung})");
    let mut seen: Vec<String> = Vec::new();
    for cap in path_token_re().captures_iter(text) {
        let token = cap[1].to_string();
        if !seen.contains(&token) {
            seen.push(token);
        }
    }
    let mut present = 0usize;
    let mut stale = 0usize;
    for token in &seen {
        if project_root.join(token.trim_start_matches('/')).exists() {
            present += 1;
        } else {
            stale += 1;
        }
    }
    let total = present + stale;
    if total == 0 {
        return format!("{head}; it names no file paths");
    }
    let mut parts = vec![format!("{present} present")];
    if stale > 0 {
        parts.push(format!("{stale} stale-reference"));
    }
    format!("{head}; {total} paths: {}", parts.join(", "))
}

/// The plan the node is actually bound to. An empty manifest field is a
/// CARRIER miss, not an unbound node: when a node is bound, its graph entry's
/// plan_path is the truth. A graph read error propagates.
fn bound_plan_path(plan_path: Option<String>, row: &RowRead) -> Result<Option<String>, Unread> {
    if plan_path.as_deref().is_some_and(|p| !p.trim().is_empty()) {
        return Ok(plan_path);
    }
    let row = row.as_ref().map_err(Clone::clone)?;
    Ok(row
        .as_ref()
        .and_then(|r| r.plan_path.as_deref())
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty()))
}

// ── boundary-reconcile (the port of fno/plan/boundary.py) ────────────────────

struct BlockerVerdict {
    blocker_id: String,
    verdict: String,
    pr_number: Option<i64>,
    completed_at: Option<String>,
    reason: Option<String>,
}

/// The plan frontmatter's `reconcile_against:` list (additive escape hatch
/// for deps not modeled as blockers). Empty on any parse failure.
fn reconcile_against(text: &str) -> Vec<String> {
    let mut in_fm = false;
    let mut value: Option<String> = None;
    for line in text.lines() {
        let line = line.trim_end();
        if line.trim() == "---" {
            if in_fm {
                break;
            }
            in_fm = true;
            continue;
        }
        if in_fm {
            if let Some(rest) = line.trim().strip_prefix("reconcile_against:") {
                value = Some(rest.trim().to_string());
            }
        }
    }
    let Some(raw) = value else {
        return Vec::new();
    };
    let raw = raw.trim();
    if raw.is_empty() {
        return Vec::new();
    }
    let inner = raw
        .strip_prefix('[')
        .and_then(|r| r.strip_suffix(']'))
        .unwrap_or(raw);
    inner
        .split(',')
        .map(|t| t.trim().trim_matches(['"', '\'']).to_string())
        .filter(|t| !t.is_empty())
        .collect()
}

fn is_marker_heading(s: &str) -> bool {
    s.starts_with('#') && s.to_lowercase().contains("landed")
}

/// True if the doc carries ANY landed-marker heading -- Step 0 has run at
/// least once, so the file mtime is a poisoned freshness proxy.
fn has_any_marker(text: &str) -> bool {
    text.lines().any(|l| is_marker_heading(l.trim()))
}

/// True if a landed-marker heading naming the blocker (id OR PR number) is
/// already in the doc. Both keys match on a TOKEN boundary.
///
/// The Rust regex crate has no look-around, so the boundaries are spelled as
/// explicit alternations. The `pr` pattern used to build `#{pr}(?!\d)` and
/// `unwrap()` it, which PANICKED init on any node whose landed-marker check
/// named a merged PR (a look-around is a compile error, and unwrap turned it
/// into a crash mid-`fno do target start`).
fn marker_present(text: &str, blocker_id: &str, pr_number: Option<i64>) -> bool {
    let id_re = Regex::new(&format!(
        r"(?i)(?:^|[^0-9A-Za-z_-]){}(?:[^0-9A-Za-z_-]|$)",
        regex::escape(blocker_id)
    ))
    .ok();
    let pr_re = pr_number
        .map(|pr| Regex::new(&format!(r"#{pr}(?:[^\d]|$)")).ok())
        .flatten();
    for line in text.lines() {
        let s = line.trim();
        if !is_marker_heading(s) {
            continue;
        }
        if id_re.as_ref().map(|re| re.is_match(s)) == Some(true) {
            return true;
        }
        if let Some(re) = &pr_re {
            if re.is_match(s) {
                return true;
            }
        }
    }
    false
}

/// True when the file was edited AFTER the blocker merged. None on an
/// unparseable timestamp (the caller renders unknown).
fn fresh_after(completed_at: &str, mtime: std::time::SystemTime) -> Option<bool> {
    use chrono::TimeZone;
    let text = completed_at.trim().replace('Z', "+00:00");
    let dt = chrono::DateTime::parse_from_rfc3339(&text)
        .or_else(|_| {
            chrono::NaiveDateTime::parse_from_str(&text, "%Y-%m-%dT%H:%M:%S").map(|n| {
                chrono::FixedOffset::east_opt(0)
                    .unwrap()
                    .from_utc_datetime(&n)
            })
        })
        .or_else(|_| {
            chrono::NaiveDate::parse_from_str(&text, "%Y-%m-%d").map(|d| {
                chrono::FixedOffset::east_opt(0)
                    .unwrap()
                    .from_utc_datetime(&d.and_hms_opt(0, 0, 0).unwrap())
            })
        })
        .ok()?;
    let mtime_secs = mtime
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    Some(mtime_secs > dt.timestamp())
}

/// The file whose mtime/marker we check: the plan (`#anchor` stripped) when it
/// exists, else the node's brief when `has_brief`, else None.
fn resolve_target(node: &serde_json::Value, plan_or_brief_path: Option<&str>) -> Option<PathBuf> {
    if let Some(plan) = plan_or_brief_path.filter(|p| !p.trim().is_empty()) {
        let p = PathBuf::from(plan.split('#').next().unwrap_or(plan));
        if p.exists() {
            return Some(p);
        }
    }
    let nid = node.get("id").and_then(|v| v.as_str())?;
    let has_brief = node
        .get("has_brief")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if has_brief {
        if let Some(bp) = crate::backlog::autobrief::briefs_dir() {
            let bp = bp.join(format!("{nid}.md"));
            if bp.exists() {
                return Some(bp);
            }
        }
    }
    None
}

fn evaluate_blocker(
    entry: Option<&serde_json::Value>,
    explicit: bool,
    token: &str,
    text: &str,
    mtime: std::time::SystemTime,
    doc_markered: bool,
) -> Option<BlockerVerdict> {
    let Some(entry) = entry else {
        // An explicit `reconcile_against:` entry surfaces as unknown so a
        // mis-listed id is visible; a graph blocker not in the graph skips.
        return explicit.then(|| BlockerVerdict {
            blocker_id: token.to_string(),
            verdict: "unknown".into(),
            pr_number: None,
            completed_at: None,
            reason: Some("not in graph".into()),
        });
    };
    let bid = entry
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("(unknown)")
        .to_string();
    let status = entry
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if status != "done" {
        return explicit.then(|| BlockerVerdict {
            blocker_id: bid,
            verdict: "unknown".into(),
            pr_number: None,
            completed_at: None,
            reason: Some(format!("not done ({status})")),
        });
    }
    let pr = entry.get("pr_number").and_then(|v| v.as_i64());
    let completed = entry
        .get("completed_at")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let Some(pr) = pr else {
        // Done doc / DoneAdvisory node: no diff to read.
        return explicit.then(|| BlockerVerdict {
            blocker_id: bid,
            verdict: "unknown".into(),
            pr_number: None,
            completed_at: completed,
            reason: Some("done blocker without PR".into()),
        });
    };
    if marker_present(text, &bid, Some(pr)) {
        return Some(BlockerVerdict {
            blocker_id: bid,
            verdict: "reconciled".into(),
            pr_number: Some(pr),
            completed_at: completed,
            reason: None,
        });
    }
    let Some(completed_at) = completed.clone() else {
        return Some(BlockerVerdict {
            blocker_id: bid,
            verdict: "unknown".into(),
            pr_number: Some(pr),
            completed_at: None,
            reason: Some("no completed_at".into()),
        });
    };
    let Some(fresh) = fresh_after(&completed_at, mtime) else {
        return Some(BlockerVerdict {
            blocker_id: bid,
            verdict: "unknown".into(),
            pr_number: Some(pr),
            completed_at: completed,
            reason: Some("bad completed_at".into()),
        });
    };
    // mtime-fresh is trustworthy ONLY on an un-touched doc: once Step 0 has
    // appended any marker, that append bumped the mtime past this un-markered
    // blocker's completed_at. Bias to stale over masking.
    let verdict = if fresh && !doc_markered {
        "fresh"
    } else {
        "stale"
    };
    Some(BlockerVerdict {
        blocker_id: bid,
        verdict: verdict.into(),
        pr_number: Some(pr),
        completed_at: completed,
        reason: None,
    })
}

/// Collapse per-blocker verdicts to one line. STALE > unknown > reconciled >
/// fresh -- a single stale blocker is the actionable signal Step 0 keys on.
fn render_boundary(verdicts: &[BlockerVerdict]) -> String {
    if verdicts.is_empty() {
        // Covers both "no blockers" and "blockers all skipped as not-stale".
        return "fresh (no landed blocker to reconcile)".to_string();
    }
    let stale: Vec<&BlockerVerdict> = verdicts.iter().filter(|v| v.verdict == "stale").collect();
    let unknown: Vec<&BlockerVerdict> =
        verdicts.iter().filter(|v| v.verdict == "unknown").collect();
    let reconciled: Vec<&BlockerVerdict> = verdicts
        .iter()
        .filter(|v| v.verdict == "reconciled")
        .collect();
    if !stale.is_empty() {
        let clauses: Vec<String> = stale
            .iter()
            .map(|v| {
                let pr = match v.pr_number {
                    Some(pr) => format!("PR #{pr}"),
                    None => "no PR".to_string(),
                };
                let merged = v
                    .completed_at
                    .as_ref()
                    .map(|c| format!(", merged {}", &c[..c.len().min(10)]))
                    .unwrap_or_default();
                format!("{} ({pr}{merged})", v.blocker_id)
            })
            .collect();
        return format!("STALE vs {} - Step 0 required", clauses.join(", "));
    }
    if !unknown.is_empty() {
        let clauses: Vec<String> = unknown
            .iter()
            .map(|v| format!("{}: {}", v.blocker_id, v.reason.clone().unwrap_or_default()))
            .collect();
        return format!("unknown ({})", clauses.join("; "));
    }
    if !reconciled.is_empty() {
        let clauses: Vec<String> = reconciled
            .iter()
            .map(|v| format!("{} marker present", v.blocker_id))
            .collect();
        return format!("reconciled ({})", clauses.join(", "));
    }
    "fresh (no done blocker newer than plan)".to_string()
}

fn boundary_line(node_id: Option<&str>, plan_path: Option<&str>, _project_root: &Path) -> String {
    let Some(node_id) = node_id else {
        return "fresh (no node bound)".to_string();
    };
    let graph = match graph_rows() {
        Ok(g) => g,
        Err(exc) => return format!("unknown (graph unreadable: {exc})"),
    };
    let Some(entry) = graph_find(&graph, node_id) else {
        return "unknown (not in graph)".to_string();
    };
    let Some(target) = resolve_target(&entry, plan_path) else {
        return "fresh (no landed blocker to reconcile)".to_string();
    };
    let (text, mtime) = match (
        std::fs::read_to_string(&target),
        std::fs::metadata(&target).and_then(|m| m.modified()),
    ) {
        (Ok(text), Ok(mtime)) => (text, mtime),
        (Err(exc), _) => {
            let blocked: Vec<String> = entry
                .get("blocked_by")
                .and_then(|v| v.as_array())
                .map(|rows| {
                    rows.iter()
                        .filter_map(|b| b.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            return render_boundary(
                &blocked
                    .iter()
                    .map(|b| BlockerVerdict {
                        blocker_id: b.clone(),
                        verdict: "unknown".into(),
                        pr_number: None,
                        completed_at: None,
                        reason: Some(format!("plan unreadable: {exc}")),
                    })
                    .collect::<Vec<_>>(),
            );
        }
        (_, Err(_)) => {
            // An unreadable stat is a total read failure for this line; the
            // blocked_by rows all degrade the same way.
            let blocked: Vec<String> = entry
                .get("blocked_by")
                .and_then(|v| v.as_array())
                .map(|rows| {
                    rows.iter()
                        .filter_map(|b| b.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            return render_boundary(
                &blocked
                    .iter()
                    .map(|b| BlockerVerdict {
                        blocker_id: b.clone(),
                        verdict: "unknown".into(),
                        pr_number: None,
                        completed_at: None,
                        reason: Some("plan unreadable: stat failed".to_string()),
                    })
                    .collect::<Vec<_>>(),
            );
        }
    };
    let mut pairs: Vec<(String, bool)> = entry
        .get("blocked_by")
        .and_then(|v| v.as_array())
        .map(|rows| {
            rows.iter()
                .filter_map(|b| b.as_str().map(|s| (s.to_string(), false)))
                .collect()
        })
        .unwrap_or_default();
    let seen: Vec<String> = pairs.iter().map(|(t, _)| t.to_lowercase()).collect();
    for tok in reconcile_against(&text) {
        if !seen.contains(&tok.to_lowercase()) {
            pairs.push((tok, true));
        }
    }
    let doc_markered = has_any_marker(&text);
    let mut verdicts: Vec<BlockerVerdict> = Vec::new();
    for (token, explicit) in &pairs {
        let found = graph_find(&graph, token);
        if let Some(v) =
            evaluate_blocker(found.as_ref(), *explicit, token, &text, mtime, doc_markered)
        {
            verdicts.push(v);
        }
    }
    render_boundary(&verdicts)
}

// ── the done-when line: config.review read ────────────────────────────────────

use crate::loopcheck::settings::{parse_settings_result, PeerEntry, Settings};

/// The settings chain the Python loader walks, with the same missing-file
/// note per file: the project root's pair, the canonical checkout's pair when
/// the project root is a linked worktree (cold-start's orient reads the
/// repo's config from inside the new worktree), then HOME's settings. The
/// YAML settings files are noted when absent but not parsed (config.toml is
/// the native canonical surface -- `loopcheck` reads nothing else), so a gate
/// that lives only in settings.yaml is a declared gap, not a silent
/// downgrade.
fn load_review_config(project_root: &Path) -> Settings {
    let mut settings = Settings::default();
    let home = std::env::var("HOME").unwrap_or_default();
    let mut chain: Vec<PathBuf> = vec![
        project_root.join(".fno").join("config.toml"),
        project_root.join(".fno").join("settings.yaml"),
    ];
    if let Some(repo) = crate::paths::canonical_repo_root(project_root) {
        // canonical_repo_root canonicalizes; compare like against like so the
        // plain-repo case (repo == project root) does not repeat the pair.
        let project_canon =
            std::fs::canonicalize(project_root).unwrap_or_else(|_| project_root.to_path_buf());
        if repo != project_canon {
            chain.push(repo.join(".fno").join("config.toml"));
            chain.push(repo.join(".fno").join("settings.yaml"));
        }
    }
    if !home.is_empty() {
        chain.push(PathBuf::from(&home).join(".fno").join("settings.yaml"));
    }
    for path in &chain {
        match std::fs::read_to_string(path) {
            Err(_) => {
                eprintln!(
                    "config file at {} is missing; using defaults",
                    path.display()
                );
            }
            Ok(content) => {
                if path.extension().map(|e| e == "toml") == Some(true) {
                    match parse_settings_result(&content) {
                        Ok(parsed) => settings = parsed,
                        Err(e) => {
                            eprintln!(
                                "config file at {} failed to parse: {e}; using defaults",
                                path.display()
                            );
                        }
                    }
                }
            }
        }
    }
    settings
}

/// The must-have-reviewed login list: github_apps (or its legacy alias) UNION
/// the posting identity of every identity-backed peer. The orient line does
/// not carry loop-check's same-model sentinel: it narrows its claim with the
/// per-login producer clause instead.
fn required_bots(settings: &Settings) -> Vec<String> {
    let mut logins: Vec<String> = settings
        .github_apps
        .as_ref()
        .or(settings.required_bots.as_ref())
        .cloned()
        .unwrap_or_default();
    for peer in &settings.peers {
        let id = peer
            .identity
            .clone()
            .or_else(|| settings.peer_identity.clone());
        if let Some(id) = id {
            if !logins.iter().any(|l| l == &id) {
                logins.push(id);
            }
        }
    }
    logins
}

/// The honored-if-present reviewer logins: unset resolves to the built-in
/// default, an explicit `[]` is a real opt-out, a non-empty list EXTENDS the
/// default.
///
/// The built-in default is the fno repo's own review bot, so a user's project
/// names only what its config lists.
fn optional_bots(settings: &Settings, project_root: &Path) -> Vec<String> {
    const DEFAULT_OPTIONAL_APPS: &[&str] = &["chatgpt-codex-connector"];
    if !crate::test_delta::house_rules_apply(project_root) {
        return settings.optional_apps.clone().unwrap_or_default();
    }
    match &settings.optional_apps {
        None => DEFAULT_OPTIONAL_APPS
            .iter()
            .map(|s| s.to_string())
            .collect(),
        Some(list) if list.is_empty() => Vec::new(),
        Some(list) => {
            let mut resolved: Vec<String> = DEFAULT_OPTIONAL_APPS
                .iter()
                .map(|s| s.to_string())
                .collect();
            for login in list {
                if !resolved.iter().any(|r| r == login) {
                    resolved.push(login.clone());
                }
            }
            resolved
        }
    }
}

fn peer_provider(peer: &PeerEntry) -> String {
    peer.provider.trim().to_string()
}

fn peer_identity(peer: &PeerEntry, shared: Option<&String>) -> Option<String> {
    peer.identity
        .clone()
        .filter(|s| !s.is_empty())
        .or_else(|| shared.cloned())
        .filter(|s| !s.is_empty())
}

/// Local-attestation gates: `config.review.reviewers` name their producer
/// directly, and identity-free peers collapse into one composite `peer`
/// requirement. No GitHub reviewer ever posts either -- a head-pinned
/// attestation is the only evidence, which is why the producer travels with
/// the gate.
fn local_review_gates(settings: &Settings) -> Vec<String> {
    let mut gates: Vec<String> = Vec::new();
    for name in &settings.reviewers {
        match crate::loopcheck::self_review_floor::reviewer_entry(name) {
            None => gates.push(name.clone()),
            Some((inv, self_cert, _)) => {
                let mut producer = inv.to_string();
                if self_cert {
                    producer.push_str(" [self-cert: asserts no review evidence]");
                }
                gates.push(format!("{name} -> {producer}"));
            }
        }
    }
    let named: Vec<String> = settings
        .peers
        .iter()
        .filter(|p| peer_identity(p, settings.peer_identity.as_ref()).is_none())
        .map(peer_provider)
        .filter(|p| !p.is_empty())
        .collect();
    if !named.is_empty() {
        let mut unique: Vec<String> = Vec::new();
        for p in named {
            if !unique.contains(&p) {
                unique.push(p);
            }
        }
        let runnable: Vec<String> = unique
            .iter()
            .filter(|p| {
                crate::review_policy::DISPATCHABLE_PROVIDERS.contains(&p.to_lowercase().as_str())
            })
            .cloned()
            .collect();
        if runnable.len() == 1 {
            gates.push(format!(
                "peer -> /fno:review peer {} --attest (cross-model only)",
                runnable[0]
            ));
        } else if !runnable.is_empty() {
            gates.push(format!(
                "peer -> /fno:review peer <provider> --attest (cross-model only, configured: {})",
                runnable.join(", ")
            ));
        } else {
            gates.push(format!(
                "peer -> no /fno:review peer runner for [{}]",
                unique.join(", ")
            ));
        }
    }
    gates
}

/// The emit-attestation recovery command the start receipt names. The
/// binary resolves the plugin root itself (spawn/plugin_root.rs), so the
/// advice names an absolute path that exists in a user's project too; the
/// repo-relative spelling never appears here, and a root with no script
/// names no path at all. The command stays unquoted so the raw text keeps
/// `emit-attestation.sh code-review` contiguous for the spawn allow rule
/// (auto_approve.rs, ruling D3750).
fn emit_recovery_command() -> Option<String> {
    let anchor = match std::env::var_os("FNO_HOME") {
        Some(home) if !home.is_empty() => PathBuf::from(home),
        _ => crate::paths::dirs_home().join(".fno"),
    };
    crate::spawn::plugin_root::plugin_root_candidates(&anchor)
        .into_iter()
        .map(|root| root.join("skills/review/scripts/emit-attestation.sh"))
        .find(|script| script.is_file())
        .map(|script| format!("bash {} code-review", script.display()))
}

/// The inline self-review command and refusal remedy. The lane is
/// `/fno:review` on a slash surface and `$fno:review` on codex; an unknown
/// harness gets the claude spelling (advisory text, never a gate). `None`
/// from the diff sizing leaves the `<level>` placeholder in place.
fn self_review_clause(project_root: &Path) -> String {
    let harness = crate::claims::resolve_harness().unwrap_or_default();
    let spelled = if harness.as_harness() == Harness::Codex {
        "$fno:review"
    } else {
        "/fno:review"
    };
    let level = crate::review_level::diff_review_level(project_root);
    let level = level.unwrap_or("<level>");
    let harness = if harness.is_empty() {
        "unknown"
    } else {
        harness.as_str()
    };
    let recovery = match emit_recovery_command() {
        Some(cmd) => format!(
            " (the lane emits its own attestation; `{cmd}` is the recovery \
             path when emission fails; {EMIT_SHAPE})"
        ),
        None => String::new(),
    };
    format!(
        "self-review required for code ({harness}): run `{spelled} {level} \
         --comment`{recovery}; on refusal, report the literal refusal and stop"
    )
}

fn done_when_line(manifest_raw: &Option<BTreeMap<String, String>>, project_root: &Path) -> String {
    let is = |key: &str, want: &str| manifest_str(manifest_raw, key).to_ascii_lowercase() == want;
    if is("no_ship", "true") || is("advisory", "true") {
        return "advisory: written + eval-green (no PR)".to_string();
    }
    // ONE settings load for the whole line; a missing file names itself.
    let settings = load_review_config(project_root);
    let mut bots = required_bots(&settings);
    let mut optional = optional_bots(&settings, project_root);
    let local = local_review_gates(&settings);
    // no_external skips loop-check's GitHub-login reads entirely: announcing
    // those gates anyway sends the session off to satisfy reviews nothing is
    // waiting on. Local attestations are unaffected.
    if is("no_external", "true") {
        bots = Vec::new();
        optional = Vec::new();
    }
    let bots_str = if !bots.is_empty() {
        bots.join(", ")
    } else if is("no_external", "true") {
        "none (--no-external skips every login gate)".to_string()
    } else if !local.is_empty() {
        "no App bot".to_string()
    } else {
        "none (PR + CI only)".to_string()
    };
    let mut line = format!("PR + CI green + reviewed by [{bots_str}]");
    if !local.is_empty() {
        line.push_str(&format!(" + local attestation [{}]", local.join("; ")));
    }
    if !optional.is_empty() {
        line.push_str(&format!(
            " (optional if present: [{}])",
            optional.join(", ")
        ));
    }
    // Self-review floor: when the obligation is on and no local lane is
    // configured, name this harness's command so a session serves itself.
    if local.is_empty() && settings.self_review_required.unwrap_or(true) {
        let clause = self_review_clause(project_root);
        if !clause.is_empty() {
            line.push_str(&format!("; {clause}"));
        }
    }
    if is("attended", "false") {
        line.push_str("; bg -> hand off the merge");
    }
    line
}

// ── what is owed, and the one next action ────────────────────────────────────

/// What the two lines are decided from.
struct Start<'a> {
    node: Option<&'a str>,
    row: &'a RowRead,
    plan: &'a PlanRead,
    /// This tree holds a live session on the node.
    held: bool,
    /// The run ends in a document, not in a PR.
    advisory: bool,
    /// A blocker landed after the plan was written.
    stale: bool,
    /// The run takes instructions the short path does not cover.
    special_mode: bool,
    /// The run itself is size M or L, typed or raised by the blast floor.
    sized_up: bool,
    /// Another session, or a parent node, worked in this tree before.
    takeover: bool,
    /// The plan, or the node when no plan is bound, names a file in this tree.
    names_a_file: bool,
}

/// How a start reached a tree that already holds a manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    /// This session's own tree, new or repeated.
    Own,
    /// Another session, or a parent node, worked in this tree before.
    Takeover,
}

/// Whether the text names a file that exists in the tree, in backticks or not.
/// Prose tokens such as `e.g` match the shape, so existence decides.
fn names_a_file(text: &str, project_root: &Path) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"[A-Za-z0-9_./-]*[A-Za-z0-9_-]\.[A-Za-z0-9]{1,5}").expect("a literal pattern")
    });
    re.find_iter(text).map(|token| token.as_str()).any(|token| {
        !token.starts_with('/') && !token.contains("..") && project_root.join(token).is_file()
    })
}

/// Why this node takes the full path, or `None` when it takes the short one.
/// A fact that cannot be read is a reason for the full path. The answer
/// changes what a session reads, never what the stop gate checks, so the
/// node's size must not reach init: a size S manifest sets `no_external`.
fn full_path_reason(start: &Start) -> Option<String> {
    let Ok(Some(row)) = start.row else {
        return Some("the node could not be read".into());
    };
    let is = |field: &Option<String>, want: &str| {
        field
            .as_deref()
            .is_some_and(|v| v.trim().eq_ignore_ascii_case(want))
    };
    if start.takeover {
        return Some("another session worked in this tree".into());
    }
    if !is(&row.size, "S") {
        return Some("the node's size is not S".into());
    }
    if start.sized_up {
        return Some("the run is sized above S".into());
    }
    if is(&row.difficulty, "high") {
        return Some("the difficulty is high".into());
    }
    if let Some(pr) = row.pr() {
        return Some(format!("PR #{pr} is open"));
    }
    if row.status() == "done" {
        return Some("the node is done".into());
    }
    if !start.held {
        return Some("this tree does not hold the node".into());
    }
    if start.advisory || start.special_mode {
        return Some("the run mode has its own rules".into());
    }
    if start.stale {
        return Some("a blocker landed after the plan".into());
    }
    if row
        .done_means
        .as_deref()
        .is_none_or(|v| v.trim().is_empty())
    {
        return Some("the node has no acceptance criteria".into());
    }
    match start.plan {
        PlanRead::Absent => {}
        PlanRead::Unreadable(_) => return Some("the plan could not be read".into()),
        PlanRead::Bound { path, text, rung } => {
            if *rung != "ready" {
                return Some("the plan is not ready".into());
            }
            match crate::wave::declared_wave_count(Path::new(path)) {
                Some(1) => {}
                Some(_) => return Some("the plan has more than one wave".into()),
                // None is also what a strategy that does not parse reads as.
                None if text.lines().any(|l| l.trim() == "## Execution Strategy") => {
                    return Some("the plan's waves could not be read".into())
                }
                None => {}
            }
            if !crate::pr_create::open_unknowns(text).is_empty() {
                return Some("the plan has open unknowns".into());
            }
        }
    }
    (!start.names_a_file).then(|| "no file in this tree is named".into())
}

/// The receipt's `path` value.
fn path_line(start: &Start) -> String {
    match full_path_reason(start) {
        Some(reason) => format!("full, because {reason}"),
        None => "small: read references/small-path.md in place of the Phase loads table".into(),
    }
}

/// `(owed, next)`. The plan gaps are the ones `fno do pr create` refuses on,
/// read by its own functions.
fn owed_and_next(start: &Start) -> (String, String) {
    let node = start.node.unwrap_or("<node>");
    let row = match (start.node, start.row) {
        (_, Ok(Some(row))) => Some(row),
        (None, _) => None,
        (Some(_), Ok(None) | Err(_)) => {
            let resolve = format!("`fno backlog get {node}`");
            return (
                format!("unknown | resolve: {resolve}"),
                format!("run {resolve}, because the node could not be read"),
            );
        }
    };
    if row.is_some_and(|r| r.status() == "done") {
        return ("nothing".into(), "stop, the node is done".into());
    }
    let pr = row.and_then(NodeRow::pr);
    let mut owed: Vec<String> = Vec::new();
    let mut plan_step: Option<String> = None;
    match start.plan {
        PlanRead::Absent => {
            plan_step = Some(if full_path_reason(start).is_none() {
                format!(
                    "write the ask as checkable lines with `fno backlog note {node}`, then build"
                )
            } else {
                "open references/init-state.md at the branch for a node with no plan".into()
            });
        }
        PlanRead::Unreadable(_) => {
            owed.push("unknown plan gaps | resolve: open the bound plan".into());
            plan_step = Some("find the bound plan, because it could not be read".into());
        }
        PlanRead::Bound { path, text, rung } => {
            let open = crate::pr_create::open_unknowns(text).len();
            if crate::pr_create::premises_missing(text) {
                owed.push("premise verdicts".into());
                plan_step = Some(
                    "load fno:verify-footnotes and write one verdict per premise under ## Premises"
                        .into(),
                );
            }
            if open > 0 {
                owed.push(format!("{open} open unknowns in the plan"));
                plan_step = plan_step.or(Some("settle the open unknowns in the plan".into()));
            }
            if matches!(*rung, "idea" | "design") {
                owed.push("a ready plan".into());
                plan_step = Some(format!("run the fno:blueprint skill on {path}"));
            }
        }
    }
    if start.stale {
        owed.insert(0, "Step 0".into());
    }
    owed.push(match pr {
        _ if start.advisory => "the written document, eval-green".into(),
        Some(pr) => format!("CI green and a review at the head of PR #{pr}"),
        None => "a PR with CI green and a review at its head".into(),
    });
    let next = if !start.held {
        format!("run `fno do target start {node}`")
    } else if start.stale {
        "do Step 0: read the PR of each stale blocker, then append a landed section to the plan"
            .into()
    } else if let Some(pr) = pr {
        format!("run `fno do pr status {pr}` and clear its first blocker")
    } else {
        plan_step.unwrap_or_else(|| "build: edit the files the plan names, then commit".into())
    };
    (owed.join("; "), next)
}

/// The two lines a refused start prints. A refusal that names its own next
/// step keeps it.
pub(crate) fn refused_lines(refusal: &str) -> String {
    let mut lines = "owed: unknown until a start succeeds".to_string();
    if !refusal.contains("next: ") {
        lines
            .push_str("\nnext: do what the refusal says, and edit nothing before a start succeeds");
    }
    lines
}

// ── assembly + render ─────────────────────────────────────────────────────────

/// Resolve every orientation line. Read-only; never raises.
/// The report lines, shared by the start receipt and `target-status`. The
/// overrides carry the python `load_orientation` contract: an
/// explicit node or plan wins over the manifest's own. `entry` is a start's
/// alone: on `target-status` the run's own PR would turn a small run full.
fn orient_lines(
    project_root: &Path,
    entry: Option<Entry>,
    node_override: Option<String>,
    plan_override: Option<String>,
) -> Vec<(&'static str, String)> {
    let manifest_raw = read_manifest(project_root);
    let node_id = node_override.or_else(|| {
        let nid = manifest_str(&manifest_raw, "graph_node_id");
        (!nid.is_empty() && nid != "null").then_some(nid)
    });
    let plan_path = plan_override.or_else(|| {
        let pp = manifest_str(&manifest_raw, "plan_path");
        let pp = pp.trim_matches(['"', '\'']).to_string();
        (!pp.is_empty() && pp != "null").then_some(pp)
    });
    // Every line below reads the SAME row and the SAME plan text.
    let row = node_id.as_deref().map_or(Ok(None), graph_entry);
    let bound = bound_plan_path(plan_path.clone(), &row);
    let boundary_plan = bound.clone().unwrap_or(plan_path);
    let plan = read_plan(bound);
    let boundary = boundary_line(node_id.as_deref(), boundary_plan.as_deref(), project_root);
    let says = |key: &str| manifest_str(&manifest_raw, key).eq_ignore_ascii_case("true");
    let claim = manifest_str(&manifest_raw, "target_claim_key");
    let ours = node_id
        .as_deref()
        .is_none_or(|n| claim == format!("node:{n}"));
    let held = ours && manifest_liveness(&manifest_raw).0 == "live";
    let named_in = match (&plan, &row) {
        (PlanRead::Bound { text, .. }, _) => text.as_str(),
        (_, Ok(Some(row))) => row.details.as_deref().unwrap_or_default(),
        _ => "",
    };
    let start = Start {
        node: node_id.as_deref(),
        row: &row,
        plan: &plan,
        held,
        advisory: says("no_ship") || says("advisory"),
        stale: boundary.starts_with("STALE"),
        special_mode: authority_granted(&manifest_raw)
            || manifest_str(&manifest_raw, "turn_mode") == "steps"
            || says("batched"),
        sized_up: ["M", "L"]
            .iter()
            .any(|size| manifest_str(&manifest_raw, "target_size").eq_ignore_ascii_case(size)),
        takeover: entry == Some(Entry::Takeover),
        names_a_file: names_a_file(named_in, project_root),
    };
    let (owed, next) = owed_and_next(&start);
    let path = entry.map(|_| path_line(&start));
    let mut lines = vec![
        ("node", node_line(node_id.as_deref(), &row, &manifest_raw)),
        ("attended", attended_line(&manifest_raw)),
        ("worktree", worktree_line(project_root, node_id.as_deref())),
        ("tests", tests_line(project_root)),
        ("plan", plan_line(&plan, project_root)),
        ("boundary-reconcile", boundary),
        ("manifest-live", manifest_live_line(&manifest_raw)),
        ("done-when", done_when_line(&manifest_raw, project_root)),
    ];
    if held {
        lines.push((
            "rules",
            "edit only in this worktree; init has run, so never run it again; stage files by name, never `git add -A`".to_string(),
        ));
    }
    if let Some(path) = path {
        lines.push(("path", path));
    }
    lines.push(("owed", owed));
    lines.push(("next", next));
    lines
}

pub fn report(project_root: &Path, entry: Entry) -> String {
    let lines = orient_lines(project_root, Some(entry), None, None);
    let width = lines.iter().map(|(l, _)| l.len()).max().unwrap_or(0) + 2;
    lines
        .iter()
        .map(|(label, value)| format!("{:<width$} {}", format!("{label}:"), value))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `target-status [node] [--plan-path P] [--json]`: the report as padded
/// `label: value` lines, or one JSON object (a duplicate label keeps its last
/// value). It never reads stdin: an agent's shell holds stdin open, and a read
/// there waits forever. Exit 2 is a usage error.
pub fn run_status(args: &[String]) -> i32 {
    let mut positional: Vec<String> = Vec::new();
    let mut plan = None;
    let mut json = false;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--plan-path" => plan = it.next().cloned(),
            "--json" | "-J" => json = true,
            other if other.starts_with('-') => {
                eprintln!("target-status: unknown flag {other}");
                return 2;
            }
            other => positional.push(other.to_string()),
        }
    }
    let node = positional.first().cloned();
    let root = crate::target_gates::resolve_repo_root();
    let lines: Vec<(String, String)> = orient_lines(&root, None, node, plan)
        .into_iter()
        .map(|(label, value)| (label.to_string(), value))
        .collect();
    if json {
        let mut object = serde_json::Map::new();
        for (label, value) in &lines {
            object.insert(label.clone(), serde_json::Value::String(value.clone()));
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::Value::Object(object))
                .unwrap_or_else(|_| "{}".to_string())
        );
    } else {
        let width = lines
            .iter()
            .map(|(l, _)| l.chars().count())
            .max()
            .unwrap_or(0)
            + 1;
        for (label, value) in &lines {
            println!("{:<width$} {value}", format!("{label}:"), width = width + 1);
        }
    }
    0
}

#[cfg(test)]
#[path = "marker_tests.rs"]
mod marker_tests;

#[cfg(test)]
#[path = "boundary_flow_tests.rs"]
mod boundary_flow_tests;

#[cfg(test)]
#[path = "worktree_line_tests.rs"]
mod worktree_line_tests;

#[cfg(test)]
#[path = "owed_next_tests.rs"]
mod owed_next_tests;
