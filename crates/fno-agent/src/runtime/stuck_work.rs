//! What work is stuck: a command process running far past its own deadline, and
//! a single-flight lock whose holder pid is gone. One module answers "is any
//! work stuck on this machine" for the three readers that page or print it
//! (`fno agent status`, arm_watch, the lead check-in), so a hung `backlog
//! advance` can never again run 3h29m with the only signal a banner nobody
//! sees.
//!
//! The read is a snapshot: ps once, the claims dirs once. Findings are
//! self-describing lines so every reader prints the same text without a
//! second renderer.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// The age past which a command with no declared timeout reads hung: 3 x the
/// 10-minute-class default, the wall clock the drain's own lease carries.
// ponytail: fixed 1800 s floor and 300 s holder grace, move to [notify] keys if a lane needs a different clock
const DEFAULT_HUNG_FLOOR_S: u64 = 1800;

/// An `evals run` whose gate log moved within this window is making output
/// progress and reads not hung however long it has run: the daily baseline
/// (42 goldens x 3 repeats) crosses an hour by design, and the 2026-11-08
/// check-in flagged a healthy run at 1h43m two minutes after its log moved.
const EVALS_PROGRESS_WINDOW_S: u64 = 900;

/// A dead-pid `flight:` hold must sit this long before the read names it: the
/// gate reclaims a dead hold on the next acquire, so a fresh corpse is not
/// news.
// ponytail: fixed 1800 s floor and 300 s holder grace, move to [notify] keys
// if a lane needs a different clock
pub(crate) const DEAD_HOLDER_GRACE_S: i64 = 300;

/// How much of a finding's argv a line carries. The notice names the argv so
/// a missing exclusion shape is fixable from the page alone.
const ARGV_CAP: usize = 120;

/// The argv tokens that mark a long-lived shape: not hung, by design.
const LONG_LIVED_TOKENS: [&str; 3] = ["daemon", "attach", "mux"];

/// One stuck thing, self-describing. `key` is the dedupe token part the
/// arm_watch tick folds it into; `line` is the only text a reader prints.
#[derive(Debug)]
pub struct Finding {
    pub kind: &'static str,
    pub key: String,
    pub line: String,
    /// The claims root the lockfile sits under, so a heal releases the same
    /// file this read scanned. Set only on a dead holder.
    pub root: Option<PathBuf>,
    pub holder: Option<String>,
    pub claim_key: Option<String>,
}

/// One `ps` row: pid, age in seconds, whether the process sleeps in the
/// foreground of a terminal (an interactive view waiting on a key), argv.
pub(crate) type PsRow = (u32, u64, bool, String);

/// A command is hung when its age passes three times its declared `--timeout`
/// (else 1800 s). The command rule and the excluded shapes are the whole
/// classifier; every shape here is pinned by a test. A command that sleeps in
/// a terminal's foreground is an interactive view waiting on a key, never
/// hung: `waiting_on_key` names those instead.
pub(crate) fn hung_commands(rows: &[PsRow], now_unix: u64) -> Vec<Finding> {
    let mut findings = Vec::new();
    for (pid, age_s, on_key, args) in rows {
        if *on_key {
            continue;
        }
        let Some(finding) = hung_command(*pid, *age_s, args, now_unix) else {
            continue;
        };
        findings.push(finding);
    }
    findings
}

/// The commands past the hung floor that sleep in a terminal's foreground.
/// They read as information, never as a finding: nothing pages and nothing
/// offers them for a kill.
pub(crate) fn waiting_on_key(rows: &[PsRow], now_unix: u64) -> Vec<String> {
    rows.iter()
        .filter(|(pid, age_s, on_key, args)| {
            *on_key && hung_command_core(*pid, *age_s, args, now_unix, None).is_some()
        })
        .map(|(pid, age_s, _, args)| {
            format!(
                "waiting on a key pid {pid} {} {} (interactive view, not hung; do not kill)",
                fmt_age(*age_s),
                cut(args, ARGV_CAP)
            )
        })
        .collect()
}

/// `ps` STAT for a process that sleeps (`S`, `I`) in the foreground (`+`) of
/// its terminal: blocked on a read from the tty, the shape of a TUI.
fn stat_waits_on_key(stat: &str) -> bool {
    matches!(stat.chars().next(), Some('S') | Some('I')) && stat.contains('+')
}

fn hung_command(pid: u32, age_s: u64, args: &str, now_unix: u64) -> Option<Finding> {
    let progress = is_evals_run(args)
        .then(|| evals_run_log_fresh(now_unix, args))
        .flatten();
    hung_command_core(pid, age_s, args, now_unix, progress)
}

/// True when the argv is an `evals run` - the daily baseline shape, whose
/// length is design, not stall (`fno-agent evals run ...` and the gate's
/// `fno doctor evals run ...` both classify).
fn is_evals_run(args: &str) -> bool {
    let tokens: Vec<&str> = args.split_whitespace().collect();
    let Some(argv0) = tokens.first() else {
        return false;
    };
    let base = argv0.rsplit('/').next().unwrap_or(argv0);
    let subcommand: Vec<&str> = tokens
        .iter()
        .skip(1)
        .take_while(|a| !a.starts_with('-'))
        .copied()
        .collect();
    matches!(base, "fno" | "fno-agent")
        && subcommand.contains(&"evals")
        && subcommand.contains(&"run")
}

/// An evals run's progress signal is its own log's mtime: the gate's run
/// writes `<history>/evals-gate/main.log`, the arm's scheduled run tees
/// `<history>/evals-run/main.log`. `None` says the shape's log gave no
/// signal (absent or unreadable): the caller falls back to the age rule.
fn evals_run_log_fresh(now_unix: u64, args: &str) -> Option<bool> {
    let history = crate::evals::history_path();
    let parent = history.parent()?;
    evals_run_log_fresh_at(now_unix, parent, args)
}

/// The parameterized seam `evals_run_log_fresh` resolves: the gate's run
/// shapes carry --cohort gate-* and write the gate log; the arm's scheduled
/// run tees its own beside it. A shape matching neither reads the run log,
/// so an unknown shape still errs toward flagging, never toward silence.
fn evals_run_log_fresh_at(now_unix: u64, hist_parent: &Path, args: &str) -> Option<bool> {
    let dir = if is_gate_shape(args) {
        "evals-gate"
    } else {
        "evals-run"
    };
    log_fresh(now_unix, &hist_parent.join(dir).join("main.log"))
}

/// A gate run's shape: the gate passes --cohort gate-<date>-<hash> on every
/// launch, and exec carries the flag through the fno-agent rewrite.
fn is_gate_shape(args: &str) -> bool {
    args.split_whitespace().any(|t| t.starts_with("--cohort"))
}

/// Fresh = the log moved inside the window. Unreadable is no signal (None):
/// the caller falls back to the age rule.
fn log_fresh(now_unix: u64, log: &Path) -> Option<bool> {
    let modified = match std::fs::metadata(log).ok().map(|m| m.modified()) {
        Some(Ok(m)) => m,
        _ => return None,
    };
    let aged = modified
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    Some(now_unix.saturating_sub(aged) <= EVALS_PROGRESS_WINDOW_S)
}

fn hung_command_core(
    pid: u32,
    age_s: u64,
    args: &str,
    now_unix: u64,
    progress: Option<bool>,
) -> Option<Finding> {
    let tokens: Vec<&str> = args.split_whitespace().collect();
    let argv0 = tokens.first()?;
    let base = argv0.rsplit('/').next().unwrap_or(argv0);
    let is_command = matches!(base, "fno" | "fno-agent");
    if !is_command {
        return None;
    }
    // Long-lived shapes: the daemon and the mux clients run for days by
    // design; a bare `fno` is a shell, not a command. The exclusion tokens
    // count only in the subcommand prefix, before the first flag, so an
    // argument like `--project mux` can never swallow a real command.
    let subcommand: Vec<&str> = tokens
        .iter()
        .skip(1)
        .take_while(|a| !a.starts_with('-'))
        .copied()
        .collect();
    if tokens.len() == 1
        || tokens.contains(&"--server")
        || subcommand.iter().any(|a| LONG_LIVED_TOKENS.contains(a))
        || subcommand.windows(2).any(|w| w == ["loop", "run"])
    {
        return None;
    }
    let timeout = declared_timeout(&tokens);
    let floor = 3 * timeout
        .as_ref()
        .map(|(_, s)| *s)
        .unwrap_or(DEFAULT_HUNG_FLOOR_S);
    if age_s <= floor {
        return None;
    }
    if progress == Some(true) {
        return None;
    }
    if progress == Some(false) {
        return Some(Finding {
            kind: "hung_command",
            key: format!("hung:{pid}@{}", now_unix.saturating_sub(age_s)),
            line: format!(
                "hung command pid {pid} {} {} (main.log stale over {}s)",
                fmt_age(age_s),
                cut(args, ARGV_CAP),
                EVALS_PROGRESS_WINDOW_S
            ),
            root: None,
            holder: None,
            claim_key: None,
        });
    }
    let basis = match &timeout {
        Some((raw, _)) => format!("over 3x --timeout {raw}"),
        None => format!("over {DEFAULT_HUNG_FLOOR_S}s"),
    };
    Some(Finding {
        kind: "hung_command",
        key: format!("hung:{pid}@{}", now_unix.saturating_sub(age_s)),
        line: format!(
            "hung command pid {pid} {} {} ({basis})",
            fmt_age(age_s),
            cut(args, ARGV_CAP)
        ),
        root: None,
        holder: None,
        claim_key: None,
    })
}

/// The raw `--timeout <dur>` token, as written (`30`, `30s`, `30m`, `30h`).
fn declared_timeout(tokens: &[&str]) -> Option<(String, u64)> {
    let pos = tokens
        .iter()
        .position(|a| *a == "--timeout" || a.starts_with("--timeout="))?;
    let raw = match tokens[pos].split_once('=') {
        Some((_, value)) => value,
        None => *tokens.get(pos + 1)?,
    };
    let digits = raw.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let n: u64 = digits.parse().ok()?;
    let secs = match raw.chars().last() {
        Some('s') | Some('0'..='9') => n,
        Some('m') => n * 60,
        Some('h') => n * 3600,
        _ => return None,
    };
    Some((raw.to_string(), secs))
}

/// One `ps -axo pid=,etime=,stat=,args=` pass, parsed to a `PsRow`. A
/// non-zero exit or unreadable output is an Err, never an empty list: a
/// blind read must not page as "nothing is stuck".
fn ps_rows() -> Result<Vec<PsRow>, String> {
    let out = std::process::Command::new("ps")
        .args(["-axo", "pid=,etime=,stat=,args="])
        .output_bounded(LOCAL_SECS)
        .map_err(|e| format!("ps failed to run: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "ps exited {}: {}",
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stderr)
                .trim()
                .chars()
                .take(120)
                .collect::<String>()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut rows = Vec::new();
    for line in text.lines() {
        let line = line.trim_start();
        let Some((pid, rest)) = line.split_once(' ') else {
            continue;
        };
        let Ok(pid) = pid.parse::<u32>() else {
            continue;
        };
        let (etime, rest) = match rest.trim_start().split_once(' ') {
            Some((etime, rest)) => (etime, rest.trim_start()),
            None => (rest.trim_start(), ""),
        };
        let (stat, args) = match rest.split_once(' ') {
            Some((stat, args)) => (stat, args.trim()),
            None => (rest, ""),
        };
        let Some(age) = crate::gc::parse_etime(etime) else {
            continue;
        };
        // A declared --timeout marks a bounded batch command, never a view
        // that waits for a person, so it stays on the age rule.
        let on_key =
            stat_waits_on_key(stat) && !args.split_whitespace().any(|a| a.starts_with("--timeout"));
        rows.push((pid, age, on_key, args.to_string()));
    }
    Ok(rows)
}

/// Dead holders among the `flight:` claims: rows `long_holds` already aged
/// past the grace whose pid probe read `absent` on this host. Only `flight:`
/// holds count - they are pid-scoped by design; a session claim outlives its
/// ambient pid on purpose. Each line ends with the release command, so the page
/// alone is enough to clear it.
pub fn dead_holders(dirs: &[PathBuf]) -> Result<Vec<Finding>, String> {
    let now_unix = crate::claims::now_ms() / 1000;
    let mut findings = Vec::new();
    // One dir at a time: a row does not say which dir it came from, and the
    // release must name the root that holds the lockfile.
    for dir in dirs {
        let payload = crate::claims::long_holds(std::slice::from_ref(dir), DEAD_HOLDER_GRACE_S)?;
        let root = claims_root_of(dir);
        let rows: Vec<Value> = payload
            .get("rows")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for row in &rows {
            if row.get("pid_observed").and_then(Value::as_str) != Some("absent") {
                continue;
            }
            let Some(key) = row.get("key").and_then(Value::as_str) else {
                continue;
            };
            let holder = row.get("holder").and_then(Value::as_str).unwrap_or("?");
            let pid = row
                .get("pid")
                .map(|p| p.to_string().trim_matches('"').to_string());
            let held_s = row.get("held_s").and_then(Value::as_i64).unwrap_or(0);
            let anchor = (now_unix - held_s.max(0)).max(0) as u64;
            let repair = match &root {
                Some(r) => format!(
                    "; repair: {} heal=auto",
                    crate::arm_repair::release_command(key, holder, Some(r))
                ),
                None => "; heal=operator".to_string(),
            };
            findings.push(Finding {
                kind: "dead_holder",
                key: format!("holder:{key}@{anchor}"),
                line: format!(
                    "dead holder {key} holder {holder} pid {} absent held {}{repair}",
                    pid.as_deref().unwrap_or("None"),
                    fmt_age(held_s.max(0) as u64)
                ),
                root: root.clone(),
                holder: Some(holder.to_string()),
                claim_key: Some(key.to_string()),
            });
        }
    }
    Ok(findings)
}

/// The claims root behind a `<root>/.fno/claims` dir. The space dir's claims
/// has no such root, so no release command can reach it.
fn claims_root_of(dir: &Path) -> Option<PathBuf> {
    if !dir.ends_with(".fno/claims") {
        return None;
    }
    dir.parent().and_then(Path::parent).map(Path::to_path_buf)
}

/// The claims directories the dead-holder read scans: the global dir, then
/// the project dir (`$FNO_CLAIMS_ROOT/.fno/claims` when set, else the space
/// dir's claims), the order the Python claims io resolves.
pub fn claims_dirs(cwd: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let root = std::env::var_os("FNO_CLAIMS_ROOT")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    // The claims crate owns the `<root>/.fno/claims` layout; the space
    // dir's claims is the fallback the Python io takes with no root set.
    if let Some(resolved) = crate::claims::claims_dir_for(root.as_deref()) {
        dirs.push(resolved);
    }
    if root.is_none() {
        let space = crate::paths::space_dir(cwd).join("claims");
        if !dirs.contains(&space) {
            dirs.push(space);
        }
    }
    dirs
}

/// The sink-health file the dead-sink read scans: the attention state dir,
/// resolved the way the attention arm resolves it.
fn sink_health_file() -> Option<PathBuf> {
    crate::attention_arm::attention_dir()
        .ok()
        .map(|dir| crate::attention_http::sink_health_path(&dir))
}

/// One finding per dead sink in `sink-health.json`: a sink whose
/// consecutive-failure streak is 3 or more and whose last success is missing
/// or predates the streak's start. A missing or unreadable file adds
/// nothing: an unconfigured sink list is quiet.
fn dead_sinks_from_health(path: &Path) -> Vec<Finding> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(map) = serde_json::from_str::<crate::attention_http::SinkHealth>(&raw) else {
        return Vec::new();
    };
    let mut findings = Vec::new();
    for (name, row) in map {
        let Some(first_fail) = row.first_fail_at else {
            continue;
        };
        let dead = row.fail_streak >= crate::attention_http::DEAD_SINK_STREAK_MIN
            && row.last_ok_at.is_none_or(|t| first_fail > t);
        if !dead {
            continue;
        }
        let host = row.url.split("://").nth(1).unwrap_or(row.url.as_str());
        let host = host.split('/').next().unwrap_or(host);
        let last = row.last_error.clone().unwrap_or_else(|| {
            row.last_status
                .map(|s| format!("status {s}"))
                .unwrap_or_else(|| "no status".to_string())
        });
        let last = cut(&last, 120);
        findings.push(Finding {
            kind: "dead_sink",
            key: format!("dead_sink:{name}@{first_fail}"),
            line: format!(
                "attention sink {name} dead since {first_fail}: {} posts failed, last {last} ({host})",
                row.fail_streak
            ),
            root: None,
            holder: None,
            claim_key: None,
        });
    }
    findings
}

/// The full read: hung commands, dead holders, then dead attention sinks. An
/// error from either leg fails the whole read - a partially blind answer
/// reads as a failed read, never as a clean empty. The sink-health read is
/// the one exception: a missing or unreadable `sink-health.json` adds
/// nothing and never fails the read, because an unconfigured sink list is
/// quiet.
pub fn collect(cwd: &Path) -> Result<Vec<Finding>, String> {
    let now_unix = unix_now();
    let mut findings = hung_commands(&ps_rows()?, now_unix);
    findings.extend(dead_holders(&claims_dirs(cwd))?);
    if let Some(path) = sink_health_file() {
        findings.extend(dead_sinks_from_health(&path));
    }
    Ok(findings)
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The `fno agent status` JSON shape: the two finding lists, or one error.
pub fn status_value(cwd: &Path) -> Value {
    match collect(cwd) {
        Ok(findings) => {
            // A blind second ps pass names no views, never an error: the
            // findings read above already failed loud on an unreadable ps.
            let waiting = ps_rows()
                .map(|rows| waiting_on_key(&rows, unix_now()))
                .unwrap_or_default();
            let hung: Vec<&str> = findings
                .iter()
                .filter(|f| f.kind == "hung_command")
                .map(|f| f.line.as_str())
                .collect();
            let holders: Vec<&str> = findings
                .iter()
                .filter(|f| f.kind == "dead_holder")
                .map(|f| f.line.as_str())
                .collect();
            let sinks: Vec<&str> = findings
                .iter()
                .filter(|f| f.kind == "dead_sink")
                .map(|f| f.line.as_str())
                .collect();
            json!({"hung_commands": hung, "dead_holders": holders, "dead_sinks": sinks, "waiting_on_key": waiting})
        }
        Err(e) => json!({"error": e}),
    }
}

/// The `stuck work:` block the human status prints: nothing when the read is
/// clean, one line per finding, the reason when the read failed.
pub fn render_lines(value: &Value) -> Vec<String> {
    if let Some(err) = value.get("error").and_then(Value::as_str) {
        return vec![format!("stuck work: unreadable ({err})")];
    }
    let hung = value
        .get("hung_commands")
        .and_then(Value::as_array)
        .map(|a| a.len())
        .unwrap_or(0);
    let holders = value
        .get("dead_holders")
        .and_then(Value::as_array)
        .map(|a| a.len())
        .unwrap_or(0);
    let sinks = value
        .get("dead_sinks")
        .and_then(Value::as_array)
        .map(|a| a.len())
        .unwrap_or(0);
    let waiting: Vec<String> = value
        .get("waiting_on_key")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    if hung + holders + sinks == 0 {
        return waiting;
    }
    let mut lines = vec!["stuck work:".to_string()];
    for item in value
        .get("hung_commands")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .chain(
            value
                .get("dead_holders")
                .and_then(Value::as_array)
                .into_iter()
                .flatten(),
        )
        .chain(
            value
                .get("dead_sinks")
                .and_then(Value::as_array)
                .into_iter()
                .flatten(),
        )
    {
        if let Some(text) = item.as_str() {
            lines.push(format!("  {text}"));
        }
    }
    lines.extend(waiting);
    lines
}

/// Compact floored age, `45s` / `12m` / `3h29m`.
fn fmt_age(seconds: u64) -> String {
    let h = seconds / 3600;
    let m = (seconds % 3600) / 60;
    if h > 0 {
        if m > 0 {
            format!("{h}h{m}m")
        } else {
            format!("{h}h")
        }
    } else if m > 0 {
        format!("{m}m")
    } else {
        format!("{seconds}s")
    }
}

fn cut(text: &str, cap: usize) -> &str {
    match text.char_indices().nth(cap) {
        Some((idx, _)) => &text[..idx],
        None => text,
    }
}

#[cfg(test)]
#[path = "stuck_work_tests.rs"]
mod tests;
