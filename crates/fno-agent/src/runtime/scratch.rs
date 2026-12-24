//! Scratch-shape sweep : notice a recurring job-tmp script shape and
//! file ONE p1 node for it.
//!
//! Agents author throwaway scripts under `<jobs>/<job>/tmp/` to answer
//! questions the fno commands answer badly. The census in
//! `internal/fno/briefs/20260908-scratch-script-shapes-findings.md` split
//! 4422 py/sh files by git blob hash (2675 are exact repo copies) and named
//! recurring shapes over the 1727 authored ones. This module walks the jobs
//! dir, classifies authored scratch with the brief's ordered rule table,
//! folds recurrences as (job, shape) pairs into the global events journal,
//! and files at most one node per run once a shape crosses the
//! jobs-in-window threshold. Reads the census brief before changing the rule
//! table: the table is content rules, first hit wins, and the ordering IS
//! the taxonomy.
//!
//! Anti-silence: state words on stdout, one per line (`ok`, `filed:<id>`,
//! `folded:<id>`, `suppressed:<id>`, `served:<shape>`, `would-file:<shape>`,
//! `insufficient: <reason>`). A sweep whose positive control (the shipped
//! fixture specimens) classifies to nothing emits nothing and says
//! `insufficient: control failed`, so a broken classifier can never read as
//! a quiet machine.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use clap::Parser as _;
use regex::Regex;
use serde_json::json;

/// Compile-once helper for module-static regexes. Must precede its uses
/// (macro_rules resolves in source order).
macro_rules! regex {
    ($pat:expr) => {{
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| Regex::new($pat).expect("static regex"))
    }};
}

/// At most one NEW node per run: the operator's rule is that a long list of
/// new nodes is the failure. The rest wait for tomorrow's sweep.
pub const MAX_FILES_PER_SWEEP: usize = 1;
pub const DEFAULT_THRESHOLD: usize = 3;
pub const DEFAULT_WINDOW_DAYS: i64 = 28;

const BRIEF_PATH: &str = "internal/fno/briefs/20260908-scratch-script-shapes-findings.md";

// ---------------------------------------------------------------------------
// The ordered rule table (census brief section 6, first hit wins)
// ---------------------------------------------------------------------------

struct Rule {
    name: &'static str,
    /// Any one of these matching classifies as the shape.
    any: &'static [&'static str],
    /// All of these matching classifies as the shape (rule 1 and rule 9 need
    /// both halves).
    all: &'static [&'static str],
}

macro_rules! rule {
    ($name:literal, [$($any:literal),* $(,)?] $(, [$($all:literal),* $(,)?])?) => {
        Rule { name: $name, any: &[$($any),*], all: &[$($($all),*)?] }
    };
}

const RULES: &[Rule] = &[
    // 1. Long text through a positional arg: a heredoc / read -d marker AND
    //    an fno command that takes the long body. Both halves required.
    rule!("longtext_arg", [], [
        "read -r -d ''|<<-?\\s*['\"]?[A-Za-z_]|<<-?\\s*\\w",
        "\\bmail (send|reply|ask)|backlog (note|idea|update|encounter|add)|inbox (law|decisions|decide|outstanding|(operator|user) ack)|agents? (spawn|ask)|mux pane send",
    ]),
    // 2. Wrap an fno command to parse or bound its output.
    rule!("fno_wrap_json", [
        "fno \\S+[^\\n]*\\|\\s*(python3?|jq)\\b",
        "subprocess\\.run\\(\\s*\\[\\s*['\"]fno['\"]",
        "index\\('\\{'\\)|find\\('\\{'\\)",
        "json\\.loads\\((out|raw|txt|r\\.stdout)\\b",
    ]),
    // 3. CI state for a commit, main, or PR.
    rule!("ci_probe", [
        "check-runs|check-suites|statusCheckRollup|gh pr checks|gh run (view|list|rerun|watch)|actions/runs|actions/jobs|fno do pr (wait|status|logs)",
    ]),
    // 4. PR review threads: list, reply, resolve.
    rule!("pr_threads", [
        "reviewThreads|resolveReviewThread|pulls/\\d+/comments|pulls/\\d+/reviews|gh pr review|PRRT_|gh api graphql|gh pr comment",
    ]),
    // 5. Wait for the spawn gate, then spawn.
    rule!("gate_wait", [
        "\\buptime\\b|getloadavg|loadavg|sysctl .*load|spawn\\.?gate|load gate|refusing to spawn",
    ]),
    // 6. Is this worker alive.
    rule!("liveness", [
        "getmtime|stat -f|ps (aux|-o|-p|-ef|ax|-A|-eo)|pgrep|kill -0|os\\.kill|lsof|claude agents --json|registry\\.json|registry-json|/claims/|agents/registry|fno agents? ((session|registry|fleet|hq) )?(top|list|org|status|reap|rm|stop)",
    ]),
    // 7. Transcript search and tail.
    rule!("transcript", [
        "\\.claude/projects|\\.codex/sessions|\\.claude/sessions|transcript|last_assistant|tool-results",
    ]),
    // 8. Events journal query.
    rule!("events", [
        "events\\.jsonl|doctor event|review_attestation|attestation",
    ]),
    // 9. Programmatic source patch: a write together with a text mutation,
    //    either order.
    rule!("file_patch", [], [
        "write_text|\\.write\\(|open\\([^)]*['\"]w['\"]\\)",
        "\\.replace\\(|re\\.sub|\\.sub\\(|splitlines|\\.index\\(|\\.insert\\(",
    ]),
    // 10. Git in a worktree.
    rule!("git_wrap", [
        "\\bgit (commit|push|rebase|add|status|diff|fetch|checkout|merge|log|show|worktree|rev-parse|ls-files|stash|reset|branch|cherry-pick)\\b",
    ]),
    // 11. Test or lint runner with an honest exit code.
    rule!("test_lint", [
        "pytest|cargo (test|build|clippy|check)|mypy|ruff|fno test|fno doctor (test|lint|bundle)|shellcheck|scripts/ci/|check-file-budget|lint style",
    ]),
    // 12. PR state for several PRs.
    rule!("pr_state", [
        "gh pr (view|list|merge|create|ready|diff)|fno do pr (info|merge|create|rebase)|pulls/\\d+|mergeable|gh pr status|--body-file",
    ]),
    // 13. Graph read: subtree walk or batch status, Python or Rust store seam.
    rule!("graph", [
        "graph\\.json|graph_store|graph_json|read_graph_strict|fno\\.graph\\.store|fno backlog (get|find|ready|next|board|rank|contain|maintain|groom|reconcile|decisions|demand)|fno inbox (board|decisions)|_kanban_column",
    ]),
    // 14. Import fno internals to probe one function.
    rule!("fno_internal", [
        "(?m)^\\s*(from fno\\.|import fno)\\b",
    ]),
    // 15. Vault doc append.
    rule!("vault_doc", [
        "vault/internal|/handoffs/|/briefs/|/memory/",
    ]),
    // 16. Config probe.
    rule!("config", [
        "fno config|config\\.toml|settings\\.json|tomllib|schema",
    ]),
];

fn rules_compiled() -> &'static Vec<(String, Vec<Regex>, Vec<Regex>)> {
    static COMPILED: OnceLock<Vec<(String, Vec<Regex>, Vec<Regex>)>> = OnceLock::new();
    COMPILED.get_or_init(|| {
        RULES
            .iter()
            .map(|r| {
                let compile = |pats: &[&str]| -> Vec<Regex> {
                    pats.iter()
                        .filter_map(|p| Regex::new(&format!("(?i){p}")).ok())
                        .collect()
                };
                (r.name.to_string(), compile(r.any), compile(r.all))
            })
            .collect()
    })
}

/// The first-hit shape for a scratch file's content, or None (residual:
/// genuinely one-off, never filed).
pub fn classify(content: &str) -> Option<&'static str> {
    let compiled = rules_compiled();
    for (i, (_, any, all)) in compiled.iter().enumerate() {
        let hit = if !any.is_empty() {
            any.iter().any(|re| re.is_match(content))
        } else {
            !all.is_empty() && all.iter().all(|re| re.is_match(content))
        };
        if hit {
            return Some(RULES[i].name);
        }
    }
    None
}

/// Cross-cutting attributes riding beside whatever shape the file is:
/// (monitor, oneoff_probe). Monitors are the lead-mandated emit-on-change
/// loops; oneoff probes announce themselves in their first comment.
pub fn attributes(content: &str) -> (bool, bool) {
    let monitor = {
        let loop_re = regex!(r"(?im)^[^\n]*?(while true|while :|until \[|for i in \$\(seq)");
        match loop_re.find(content) {
            Some(m) => {
                let rest = &content[m.end()..];
                regex!(r"(?i)\bsleep\b").is_match(rest)
            }
            None => false,
        }
    };
    let oneoff = {
        let head: String = content.lines().take(15).collect::<Vec<_>>().join("\n");
        regex!(r"(?i)\b(probe|control|repro|prove|canary|falsify|smoke|differential)\b")
            .is_match(&head)
    };
    (monitor, oneoff)
}

// ---------------------------------------------------------------------------
// Fingerprint: sha256 of the token stream with literals/numbers/paths blanked,
// so byte-near copies in different jobs fold to one recurrence.
// ---------------------------------------------------------------------------

pub fn fingerprint(content: &str) -> String {
    use sha2::{Digest, Sha256};
    let strings = regex!(r#""[^"\n]*"|'[^'\n]*'"#);
    let paths = regex!(r"/[A-Za-z0-9_.\-/]+");
    let numbers = regex!(r"\b\d+(\.\d+)?\b");
    let ws = regex!(r"\s+");
    let blanked = strings.replace_all(content, "S");
    let blanked = paths.replace_all(&blanked, "P");
    let blanked = numbers.replace_all(&blanked, "N");
    let normalized = ws.replace_all(blanked.trim(), " ");
    let mut h = Sha256::new();
    h.update(normalized.as_bytes());
    format!("{:x}", h.finalize())
}

// ---------------------------------------------------------------------------
// Remedies: the census brief section 4 remedy per shape, verified against
// the live CLI surface on 2026-09-14. A node that says which command and which
// flag is a blueprint input; a node that says "agents write scripts" is noise.
// ---------------------------------------------------------------------------

/// A help call whose output matches `pattern` once the remedy has shipped.
struct Probe {
    argv: &'static [&'static str],
    pattern: &'static str,
}

struct Remedy {
    shape: &'static str,
    title: &'static str,
    hint: &'static str,
    /// low = a flag/lint on an existing command, medium = a new command or none.
    difficulty: &'static str,
    /// Only a shape with a missing fno remedy may file a node. The rest are
    /// report-only: they still emit `scratch_shape_observed` rows.
    fileable: bool,
    probe: Option<Probe>,
}

macro_rules! remedy {
    ($shape:literal, $title:literal, $hint:literal, $difficulty:literal, report_only) => {
        Remedy { shape: $shape, title: $title, hint: $hint, difficulty: $difficulty, fileable: false, probe: None }
    };
    ($shape:literal, $title:literal, $hint:literal, $difficulty:literal, [$($argv:literal),+], $pattern:literal) => {
        Remedy {
            shape: $shape, title: $title, hint: $hint, difficulty: $difficulty, fileable: true,
            probe: Some(Probe { argv: &[$($argv),+], pattern: $pattern }),
        }
    };
}

const REMEDIES: &[Remedy] = &[
    remedy!("longtext_arg", "Long text through a positional arg",
        "existing: --body-file on mail send/reply and backlog note, --details-file on backlog idea/update, --prompt-file on agents spawn", "low", report_only),
    remedy!("fno_wrap_json", "Wrap an fno command to parse its output",
        "JSON-stdout contract: every -J command prints exactly one document, [] on empty; documented envelope keys; --timeout on mail send/ask (rank 1)", "low",
        ["mail", "send", "--help"], r"--timeout\b"),
    remedy!("ci_probe", "CI state for a commit, main, or PR",
        "existing: fno do ci status <sha|main|pr> [--watch] prints per-check names; do pr status keeps the merge verdict (rank 4)", "medium",
        ["do", "ci", "--help"], r"(?m)^\s*status <sha"),
    remedy!("pr_threads", "PR review threads: list, reply, resolve",
        "no command today: fno do pr threads list|reply|resolve (rank 11)", "medium",
        ["do", "pr", "--help"], r"(?im)^\s*threads\s"),
    remedy!("gate_wait", "Wait for the spawn gate, then spawn",
        "existing: agents spawn --wait; hidden agents gate-status", "low", report_only),
    remedy!("liveness", "Is this worker alive",
        "no command today: fno agent admit liveness <handle> -J with transcript mtime + pid and a self-row positive control (rank 2)", "medium",
        ["agent", "admit", "--help"], r"(?im)^\s*liveness\s"),
    remedy!("transcript", "Transcript search and tail",
        "existing: agents peek --grep with -A/--all", "low", report_only),
    remedy!("events", "Events journal query",
        "flag: --last / field-exclude on doctor event find; fno review prior-head as the named command the review skill calls (rank 7)", "low",
        ["doctor", "event", "find", "--help"], r"--last\b"),
    remedy!("file_patch", "Programmatic source patch",
        "none: harness bypass-mode policy, not an fno cause", "medium", report_only),
    remedy!("git_wrap", "Git in a worktree",
        "none: worktree Bash isolation; doc remedy in worktree-mechanics", "medium", report_only),
    remedy!("test_lint", "Test or lint runner with an honest exit",
        "existing: fno doctor test --log and fno test --log write EXIT=<rc> as the last line", "low", report_only),
    remedy!("pr_state", "PR state for several PRs",
        "existing: fno do pr info and fno do pr list already answer this (cause two)", "low", report_only),
    remedy!("graph", "Graph read: subtree walk or batch status",
        "existing: fno backlog list in:\"<id>\" -s:done -J walks the whole subtree; fno backlog list n:\"<a>\",\"<b>\" -J reads batch status (quote ids: a bare value is a prefix match)", "low",
        ["backlog", "list", "--help"], r"(?m)^\s*in:"),
    remedy!("fno_internal", "Import fno internals to probe one function",
        "none: one-off probe targeting code under change", "medium", report_only),
    remedy!("vault_doc", "Vault doc append", "none: vault writes", "medium", report_only),
    remedy!("config", "Config probe", "none: one-off", "medium", report_only),
    remedy!("copy_for_diff", "Copy a file at a revision to compare sides",
        "existing: fno do show <rev>:<path> and fno do diff <rev-a> <rev-b> -- <path>, worktree-Bash safe", "medium",
        ["do", "show", "--help"], r"(?m)^Usage: fno do show <rev>:<path>"),
];

const UNKNOWN_REMEDY: Remedy = remedy!(
    "unknown",
    "Recurring scratch shape",
    "no command: unknown recurring shape; see the census brief",
    "medium",
    report_only
);

fn remedy(shape: &str) -> &'static Remedy {
    REMEDIES
        .iter()
        .find(|r| r.shape == shape)
        .unwrap_or(&UNKNOWN_REMEDY)
}

/// True only when the probe call succeeds and its output matches. A failed
/// call reads as not served: a broken probe must never hide a missing remedy.
fn remedy_served(fno: &mut dyn FnMut(&[&str]) -> Result<String, String>, probe: &Probe) -> bool {
    match fno(probe.argv) {
        // Built per call, not via the module macro: a shared call-site
        // static would pin the first pattern ever compiled here.
        Ok(out) => Regex::new(probe.pattern).is_ok_and(|re| re.is_match(&out)),
        Err(_) => false,
    }
}

// ---------------------------------------------------------------------------
// Jobs-dir walker + copied-source filter
// ---------------------------------------------------------------------------

pub struct CandidateFile {
    pub path: PathBuf,
    pub job_id: String,
    /// Directly under `<job>/tmp/` (a flat exact copy is shape 18's evidence;
    /// a nested one is checkout residue).
    pub flat: bool,
    pub lines: usize,
    pub mtime: SystemTime,
}

fn skip_dir_name(name: &str) -> bool {
    matches!(
        name,
        "node_modules" | ".venv" | "site-packages" | "vendor" | "target"
    )
}

fn is_checkout_dir(dir: &Path) -> bool {
    dir.join("__init__.py").exists()
        || dir.join(".git").exists()
        || dir.join("pyproject.toml").exists()
}

/// Walk `<jobs>/<job>/tmp/**` for `.py`/`.sh` files with mtime inside the
/// window.
pub fn walk_jobs(jobs_dir: &Path, window_days: i64, now: SystemTime) -> Vec<CandidateFile> {
    let mut out = Vec::new();
    let window = Duration::from_secs((window_days.max(0) as u64).saturating_mul(86_400));
    let Ok(job_entries) = std::fs::read_dir(jobs_dir) else {
        return out;
    };
    for job in job_entries.flatten() {
        let job_path = job.path();
        if !job_path.is_dir() {
            continue;
        }
        let job_id = job.file_name().to_string_lossy().into_owned();
        let tmp = job_path.join("tmp");
        let mut stack = vec![(tmp, 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            if !dir.is_dir() || is_checkout_dir(&dir) {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if path.is_dir() {
                    if !skip_dir_name(&name) {
                        stack.push((path, depth + 1));
                    }
                    continue;
                }
                if !matches!(
                    path.extension().and_then(|e| e.to_str()),
                    Some("py") | Some("sh")
                ) {
                    continue;
                }
                let Ok(meta) = entry.metadata() else { continue };
                let Ok(mtime) = meta.modified() else { continue };
                if now.duration_since(mtime).unwrap_or(Duration::ZERO) > window {
                    continue;
                }
                let lines = std::fs::read_to_string(&path)
                    .map(|t| t.lines().count())
                    .unwrap_or(0);
                out.push(CandidateFile {
                    path,
                    job_id: job_id.clone(),
                    flat: depth == 0,
                    lines,
                    mtime,
                });
            }
        }
    }
    out
}

/// Every blob sha1 in the repo's object store (one call, ~1s at 48k blobs).
/// Empty on any git trouble: the copied-source filter then lets everything
/// through as authored, which misfiles at most the flat-copy slice of shape
/// 18 and never invents a recurrence.
pub fn repo_blob_set(repo_root: &Path) -> HashSet<String> {
    let Ok(out) = std::process::Command::new("git")
        .args(["cat-file", "--batch-all-objects", "--batch-check"])
        .current_dir(repo_root)
        .output_bounded(LOCAL_SECS)
    else {
        return HashSet::new();
    };
    if !out.status.success() {
        return HashSet::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let sha = parts.next()?;
            let kind = parts.next()?;
            (kind == "blob").then(|| sha.to_string())
        })
        .collect()
}

/// Blob sha1 per candidate path (`git hash-object --stdin-paths`), keyed by
/// path. Absent entries = git refused; the caller treats them as authored.
pub fn blob_hashes(repo_root: &Path, paths: &[&Path]) -> HashMap<PathBuf, String> {
    let mut map = HashMap::new();
    if paths.is_empty() {
        return map;
    }
    let Ok(mut child) = std::process::Command::new("git")
        .args(["hash-object", "--stdin-paths"])
        .current_dir(repo_root)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
    else {
        return map;
    };
    if let Some(stdin) = child.stdin.as_mut() {
        for p in paths {
            let _ = writeln!(stdin, "{}", p.display());
        }
    }
    let Ok(out) = child.wait_with_output() else {
        return map;
    };
    if !out.status.success() {
        return map;
    }
    let shas: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_string)
        .collect();
    for (p, sha) in paths.iter().zip(shas) {
        map.insert((*p).to_path_buf(), sha);
    }
    map
}

// ---------------------------------------------------------------------------
// Journal + graph reads (the dedupe index)
// ---------------------------------------------------------------------------

/// The full history through the store: the journal ingested into its
/// events.db, so no row is lost to a rotation. One 8 MB generation alone
/// forgets observed pairs within about a day.
fn read_journal(path: &Path) -> Vec<serde_json::Value> {
    let _ = crate::event_store::import_all(path);
    crate::event_store::query_events(path, &crate::event_store::EventQuery::default())
        .unwrap_or_default()
        .iter()
        .filter_map(|r| serde_json::from_str(&r.line).ok())
        .collect()
}

fn event_ts(e: &serde_json::Value) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    chrono::DateTime::parse_from_rfc3339(e.get("ts")?.as_str()?).ok()
}

fn observed_pairs(
    events: &[serde_json::Value],
    cut: chrono::DateTime<chrono::Utc>,
) -> HashSet<(String, String)> {
    let mut set = HashSet::new();
    for e in events {
        if e.get("type").and_then(|v| v.as_str()) != Some("scratch_shape_observed") {
            continue;
        }
        let Some(ts) = event_ts(e) else { continue };
        if ts.with_timezone(&chrono::Utc) < cut {
            continue;
        }
        let data = e.get("data");
        let shape = data.and_then(|d| d.get("shape")).and_then(|v| v.as_str());
        let job = data.and_then(|d| d.get("job_id")).and_then(|v| v.as_str());
        if let (Some(s), Some(j)) = (shape, job) {
            set.insert((s.to_string(), j.to_string()));
        }
    }
    set
}

fn parse_utc(v: Option<&serde_json::Value>) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(v?.as_str()?)
        .ok()
        .map(|t| t.with_timezone(&chrono::Utc))
}

/// The `origin_evidence` value every sweep node carries. The graph holds this
/// key, so the filing index survives a journal rotation and a node rename.
fn origin_key(shape: &str) -> String {
    format!("scratch-shape:{shape}")
}

struct KeyedNode {
    id: String,
    status: String,
    completed_at: Option<chrono::DateTime<chrono::Utc>>,
    /// The newest of `created_at` and every `progress_notes[].ts`.
    last_write: Option<chrono::DateTime<chrono::Utc>>,
}

/// origin key -> every graph node carrying a `scratch-shape:` key. Read-only;
/// the sweep never mutates the graph (node birth goes through `fno backlog
/// idea`, the one seam crossing). Through the backend switch: under sqlite the
/// file is a frozen mirror whose misses refile closed work, so rows come from
/// the store reader, never a raw mirror read.
fn keyed_nodes(graph: &Path) -> HashMap<String, Vec<KeyedNode>> {
    let mut map: HashMap<String, Vec<KeyedNode>> = HashMap::new();
    let Ok(rows) = crate::graph_store::read_rows_where(
        graph,
        &crate::backlog::RowQuery {
            fields: Some(
                [
                    "id",
                    "status",
                    "origin_evidence",
                    "progress_notes",
                    "created_at",
                    "completed_at",
                ]
                .into_iter()
                .map(str::to_string)
                .collect(),
            ),
            with_blockers: true,
            ..Default::default()
        },
    ) else {
        return map;
    };
    for node in &rows {
        let (Some(id), Some(status), Some(key)) = (
            node.get("id").and_then(|v| v.as_str()),
            node.get("status").and_then(|v| v.as_str()),
            node.get("origin_evidence")
                .and_then(|v| v.as_str())
                .filter(|k| k.starts_with("scratch-shape:")),
        ) else {
            continue;
        };
        let notes = node
            .get("progress_notes")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .map(|n| parse_utc(n.get("ts")));
        let last_write = std::iter::once(parse_utc(node.get("created_at")))
            .chain(notes)
            .flatten()
            .max();
        map.entry(key.to_string()).or_default().push(KeyedNode {
            id: id.to_string(),
            status: status.to_string(),
            completed_at: parse_utc(node.get("completed_at")),
            last_write,
        });
    }
    map
}

/// A live keyed node folds (newest first); a closed one completed inside the
/// window suppresses; an older closed one refiles with `--caused-by`.
fn resolve_filing(nodes: &[KeyedNode], cut: chrono::DateTime<chrono::Utc>) -> Filing {
    if let Some(live) = nodes
        .iter()
        .filter(|n| is_live_status(&n.status))
        .max_by_key(|n| n.last_write)
    {
        return Filing::Fold(live.id.clone(), live.last_write);
    }
    let closed_at = |n: &KeyedNode| n.completed_at.or(n.last_write);
    match nodes.iter().max_by_key(|n| closed_at(n)) {
        None => Filing::File(None),
        // No readable close time: suppress, filing a duplicate is worse.
        Some(n) if closed_at(n).is_none_or(|t| t >= cut) => Filing::Suppress(n.id.clone()),
        Some(n) => Filing::File(Some(n.id.clone())),
    }
}

fn is_live_status(status: &str) -> bool {
    // Unknown statuses fold too: filing a duplicate is the worse failure.
    !matches!(status, "done" | "superseded")
}

// ---------------------------------------------------------------------------
// The sweep
// ---------------------------------------------------------------------------

pub struct SweepPaths {
    pub jobs_dir: PathBuf,
    pub journal: PathBuf,
    pub graph: PathBuf,
    /// Root the git blob-set calls run at (canonical checkout for the daily
    /// stage; any worktree of the repo shares the object store).
    pub repo_root: PathBuf,
    pub fixtures_dir: Option<PathBuf>,
}

pub struct SweepOpts {
    pub threshold: usize,
    pub window_days: i64,
    pub dry_run: bool,
}

struct Pair {
    shape: &'static str,
    job_id: String,
    files: usize,
    monitors: usize,
    first_mtime: SystemTime,
    last_mtime: SystemTime,
    /// (mtime, path) for every file in the pair; truncated to the three
    /// newest when the filed node's details are built.
    specimens: Vec<(SystemTime, String)>,
    fingerprint: String,
}

/// One positive control before anything else: classify the shipped fixture
/// specimens with an empty blob set. Every shape fixture must return its
/// directory's name; the monitor fixture must carry the monitor attribute. A
/// classifier that finds nothing here is broken, and a broken classifier
/// must never read as a quiet machine.
fn run_control(fixtures: Option<&Path>) -> Result<(), String> {
    let Some(dir) = fixtures else {
        return Err("control failed (no fixtures dir resolved; set FNO_AGENT_FIXTURES or run from the repo)".to_string());
    };
    let mut checked = 0usize;
    let entries = std::fs::read_dir(dir).map_err(|e| {
        format!(
            "control failed (fixtures not readable at {}: {e})",
            dir.display()
        )
    })?;
    for shape_dir in entries.flatten() {
        let shape_name = shape_dir.file_name().to_string_lossy().into_owned();
        let Ok(files) = std::fs::read_dir(shape_dir.path()) else {
            continue;
        };
        for f in files.flatten() {
            let path = f.path();
            if !path.is_file() {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            if shape_name == "monitor" {
                let (monitor, _) = attributes(&content);
                if !monitor {
                    return Err(format!(
                        "control failed ({} lost the monitor attribute)",
                        path.display()
                    ));
                }
                checked += 1;
                continue;
            }
            if shape_name == "copy_for_diff" {
                // Blob classification is the walker's job with a real blob
                // set; with the control's empty set the rule table may
                // legitimately return None. Presence is the marker here.
                checked += 1;
                continue;
            }
            match classify(&content) {
                Some(hit) if hit == shape_name => checked += 1,
                other => {
                    return Err(format!(
                        "control failed ({} classified {other:?}, dir says {shape_name})",
                        path.display()
                    ));
                }
            }
        }
    }
    if checked == 0 {
        return Err("control failed (no fixture specimens found)".to_string());
    }
    Ok(())
}

fn rfc3339(t: SystemTime) -> String {
    chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// The sweep proper. Returns state lines for stdout (the caller prints
/// them); `emit` is skipped under `--dry-run`. `fno` is the one seam
/// crossing (node birth + the remedy probe), injectable for tests.
pub fn run_sweep(
    paths: &SweepPaths,
    opts: &SweepOpts,
    emit: Option<&crate::events::EventEmitter>,
    fno: &mut dyn FnMut(&[&str]) -> Result<String, String>,
) -> Vec<String> {
    let mut lines = Vec::new();
    if let Err(reason) = run_control(paths.fixtures_dir.as_deref()) {
        lines.push(format!("insufficient: {reason}"));
        return lines;
    }

    let now = SystemTime::now();
    let files = walk_jobs(&paths.jobs_dir, opts.window_days, now);
    if files.is_empty() {
        lines.push("insufficient: 0 candidates".to_string());
        return lines;
    }

    // Copied-source filter, content not name: a blob-hit flat file is shape
    // 18's evidence; a blob-hit nested file is checkout residue.
    let blob_set = repo_blob_set(&paths.repo_root);
    let path_refs: Vec<&Path> = files.iter().map(|f| f.path.as_path()).collect();
    let hashes = blob_hashes(&paths.repo_root, &path_refs);
    let mut pairs: Vec<Pair> = Vec::new();
    for f in &files {
        let is_copy = hashes
            .get(&f.path)
            .is_some_and(|sha| blob_set.contains(sha));
        let shape = if is_copy {
            if f.flat {
                "copy_for_diff"
            } else {
                continue;
            }
        } else {
            match std::fs::read_to_string(&f.path) {
                Ok(content) => match classify(&content) {
                    Some(shape) => shape,
                    None => continue,
                },
                Err(_) => continue,
            }
        };
        let (monitor, _) = std::fs::read_to_string(&f.path)
            .map(|c| attributes(&c))
            .unwrap_or((false, false));
        if let Some(pair) = pairs
            .iter_mut()
            .find(|p| p.shape == shape && p.job_id == f.job_id)
        {
            pair.files += 1;
            pair.monitors += monitor as usize;
            pair.specimens.push((f.mtime, f.path.display().to_string()));
            pair.first_mtime = pair.first_mtime.min(f.mtime);
            pair.last_mtime = pair.last_mtime.max(f.mtime);
        } else {
            pairs.push(Pair {
                shape,
                job_id: f.job_id.clone(),
                files: 1,
                monitors: monitor as usize,
                first_mtime: f.mtime,
                last_mtime: f.mtime,
                specimens: vec![(f.mtime, f.path.display().to_string())],
                fingerprint: std::fs::read_to_string(&f.path)
                    .map(|c| fingerprint(&c))
                    .unwrap_or_default(),
            });
        }
    }

    // Emit only the pairs the journal does not remember. The threshold counts
    // every walked pair: the walk already covers the window by file mtime.
    let cut = chrono::Utc::now() - chrono::Duration::days(opts.window_days);
    let already = observed_pairs(&read_journal(&paths.journal), cut);
    for pair in &pairs {
        if already.contains(&(pair.shape.to_string(), pair.job_id.clone())) {
            continue;
        }
        if let Some(emitter) = emit.filter(|_| !opts.dry_run) {
            let _ = emitter.emit(
                "scratch_shape_observed",
                &json!({
                    "shape": pair.shape,
                    "fingerprint": pair.fingerprint,
                    "job_id": pair.job_id,
                    "path": pair.specimens.first().map(|(_, p)| p.clone()).unwrap_or_default(),
                    "lines": pair.files,
                    "verb_hint": remedy(pair.shape).hint,
                    "first_seen": rfc3339(pair.first_mtime),
                    "last_seen": rfc3339(pair.last_mtime),
                    "monitor": pair.monitors > 0,
                }),
            );
        }
    }

    // Threshold: distinct jobs per fileable shape; rank by jobs then files.
    let mut by_shape: HashMap<&str, Vec<&Pair>> = HashMap::new();
    for pair in &pairs {
        by_shape.entry(pair.shape).or_default().push(pair);
    }
    let mut candidates: Vec<(&str, usize, usize)> = by_shape
        .iter()
        .filter(|(shape, _)| remedy(shape).fileable)
        .map(|(shape, ps)| (*shape, ps.len(), ps.iter().map(|p| p.files).sum()))
        .filter(|(_, jobs, _)| *jobs >= opts.threshold)
        .collect();
    candidates.sort_by(|a, b| b.1.cmp(&a.1).then(b.2.cmp(&a.2)));

    if candidates.is_empty() {
        if lines.is_empty() {
            lines.push("ok".to_string());
        }
        return lines;
    }

    let keyed = keyed_nodes(&paths.graph);
    let mut filed_this_run = 0usize;

    for (shape, jobs, files_n) in &candidates {
        let r = remedy(shape);
        let title = format!("{} recurs: {jobs} jobs wrote it", r.title);
        let resolution = keyed
            .get(&origin_key(shape))
            .map_or(Filing::File(None), |nodes| resolve_filing(nodes, cut));
        match resolution {
            Filing::Fold(node, last_write) => {
                if opts.dry_run {
                    // A fold mutates the target node; under --dry-run the
                    // sweep calls nothing, so the fold prints nothing.
                    continue;
                }
                // Fold only on new evidence, so a same-day re-run or a run
                // right after a rotation adds no empty note.
                let newest = pairs
                    .iter()
                    .filter(|p| p.shape == *shape)
                    .map(|p| chrono::DateTime::<chrono::Utc>::from(p.last_mtime))
                    .max();
                if matches!((newest, last_write), (Some(m), Some(w)) if m <= w) {
                    continue;
                }
                let details = details_body(shape, *jobs, *files_n, &pairs, r.hint);
                match fno(&[
                    "backlog",
                    "idea",
                    &title,
                    "--wave-of",
                    &node,
                    "--difficulty",
                    "low",
                    "-d",
                    &details,
                    "-J",
                ]) {
                    Ok(stdout) => {
                        if let Some(id) = receipt_node(&stdout) {
                            emit_filed(emit, shape, &id, "folded", *jobs, *files_n, None);
                            lines.push(format!("folded:{id}"));
                        }
                    }
                    Err(_) => lines.push(format!("insufficient: fold failed for {shape}")),
                }
            }
            Filing::Suppress(node) => {
                lines.push(format!("suppressed:{node}"));
            }
            Filing::File(caused_by) => {
                if opts.dry_run {
                    lines.push(format!("would-file:{shape}"));
                    continue;
                }
                if filed_this_run >= MAX_FILES_PER_SWEEP {
                    continue; // waits for tomorrow; prints nothing by contract
                }
                if r.probe.as_ref().is_some_and(|p| remedy_served(fno, p)) {
                    lines.push(format!("served:{shape}"));
                    continue;
                }
                let details = details_body(shape, *jobs, *files_n, &pairs, r.hint);
                let key = origin_key(shape);
                let mut argv = vec![
                    "backlog",
                    "idea",
                    &title,
                    "-p",
                    "p1",
                    "--source-kind",
                    "from_observation",
                    "--origin-evidence",
                    &key,
                    // Skips the text-similarity fold offer: the origin key,
                    // not a shared body, decides which node a shape owns.
                    "--separate",
                    "--difficulty",
                    r.difficulty,
                    "--domain",
                    "code",
                    "-d",
                    &details,
                ];
                if let Some(old) = &caused_by {
                    argv.extend(["--caused-by", old]);
                }
                let facts = crate::backlog::create_cli::machine_filing_args(&details);
                argv.extend(facts.iter().map(String::as_str));
                argv.push("-J");
                match fno(&argv).map(|stdout| receipt_node(&stdout)) {
                    Ok(Some(id)) => {
                        filed_this_run += 1;
                        emit_filed(
                            emit,
                            shape,
                            &id,
                            "filed",
                            *jobs,
                            *files_n,
                            caused_by.as_deref(),
                        );
                        lines.push(format!("filed:{id}"));
                    }
                    Ok(None) => {
                        lines.push(format!("insufficient: unreadable idea receipt for {shape}"))
                    }
                    Err(_) => lines.push(format!("insufficient: idea call failed for {shape}")),
                }
            }
        }
    }
    if lines.is_empty() {
        lines.push("ok".to_string());
    }
    lines
}

enum Filing {
    File(Option<String>),
    Fold(String, Option<chrono::DateTime<chrono::Utc>>),
    Suppress(String),
}

fn details_body(shape: &str, jobs: usize, files: usize, pairs: &[Pair], hint: &str) -> String {
    let specimens: Vec<&Pair> = pairs.iter().filter(|p| p.shape == shape).collect();
    let first = specimens
        .iter()
        .map(|p| rfc3339(p.first_mtime))
        .min()
        .unwrap_or_default();
    let last = specimens
        .iter()
        .map(|p| rfc3339(p.last_mtime))
        .max()
        .unwrap_or_default();
    let mut names: Vec<(SystemTime, String)> =
        specimens.iter().flat_map(|p| p.specimens.clone()).collect();
    names.sort_by(|a, b| b.0.cmp(&a.0));
    let names: Vec<String> = names.into_iter().take(3).map(|(_, p)| p).collect();
    format!(
        "Scratch-shape sweep (census {BRIEF_PATH}, section 6 rule table, first hit wins). \
         rule {shape}: {files} authored files across {jobs} jobs inside the window; first {first}, last {last}. \
         Newest specimens: {names}. \
         Command hint: {hint}. \
         One recurrence is one (job, shape) pair: files per job measure one agent's habit, distinct jobs measure fleet need.",
        names = names.join(", ")
    )
}

fn emit_filed(
    emit: Option<&crate::events::EventEmitter>,
    shape: &str,
    node_id: &str,
    outcome: &str,
    jobs: usize,
    files: usize,
    caused_by: Option<&str>,
) {
    if let Some(emitter) = emit {
        let mut payload = json!({
            "shape": shape,
            "node_id": node_id,
            "outcome": outcome,
            "jobs": jobs,
            "files": files,
        });
        if let Some(old) = caused_by {
            payload["caused_by"] = json!(old);
        }
        let _ = emitter.emit("scratch_shape_filed", &payload);
    }
}

/// The last JSON object on the idea receipt's stdout (skill_diff's
/// `_idea_receipt` shape): a plain mint carries `id`, a wave carries
/// `outcome: "wave"` + `node_id`.
fn receipt_node(stdout: &str) -> Option<String> {
    let obj = last_json_object(stdout)?;
    if obj.get("outcome").and_then(|v| v.as_str()) == Some("wave") {
        return obj
            .get("node_id")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .or_else(|| obj.get("id").and_then(|v| v.as_str()).map(str::to_string));
    }
    obj.get("id").and_then(|v| v.as_str()).map(str::to_string)
}

pub(crate) fn last_json_object(stdout: &str) -> Option<serde_json::Value> {
    // Reverse scan: the receipt is the LAST stdout block, and an earlier
    // object (or a nested one) can parse from a prefix only when the JSON
    // extends to end-of-string, which the true last block does.
    for (i, _) in stdout.rmatch_indices('{') {
        if let Ok(obj) = serde_json::from_str::<serde_json::Value>(&stdout[i..]) {
            return Some(obj);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// `fno-agent scratch report`: the ranked human table, read-only
// ---------------------------------------------------------------------------

pub fn run_report(journal: &Path, window_days: i64, json_out: bool) -> String {
    let cut = chrono::Utc::now() - chrono::Duration::days(window_days);
    let events = read_journal(journal);
    struct Row {
        files: usize,
        jobs: HashSet<String>,
        monitors: usize,
        first: String,
        last: String,
        filed: Option<String>,
    }
    let mut rows: HashMap<String, Row> = HashMap::new();
    for e in &events {
        let Some(ts) = event_ts(e) else { continue };
        if ts.with_timezone(&chrono::Utc) < cut {
            continue;
        }
        let Some(data) = e.get("data") else { continue };
        match e.get("type").and_then(|v| v.as_str()) {
            Some("scratch_shape_observed") => {
                let (Some(shape), Some(job)) = (
                    data.get("shape").and_then(|v| v.as_str()),
                    data.get("job_id").and_then(|v| v.as_str()),
                ) else {
                    continue;
                };
                let row = rows.entry(shape.to_string()).or_insert(Row {
                    files: 0,
                    jobs: HashSet::new(),
                    monitors: 0,
                    first: String::new(),
                    last: String::new(),
                    filed: None,
                });
                row.files += 1;
                row.jobs.insert(job.to_string());
                if data.get("monitor").and_then(|v| v.as_bool()) == Some(true) {
                    row.monitors += 1;
                }
                let ts_s = ts.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
                if row.first.is_empty() || ts_s < row.first {
                    row.first = ts_s.clone();
                }
                if ts_s > row.last {
                    row.last = ts_s.clone();
                }
            }
            Some("scratch_shape_filed") => {
                let (Some(shape), Some(node)) = (
                    data.get("shape").and_then(|v| v.as_str()),
                    data.get("node_id").and_then(|v| v.as_str()),
                ) else {
                    continue;
                };
                if let Some(row) = rows.get_mut(shape) {
                    row.filed = Some(node.to_string());
                }
            }
            _ => {}
        }
    }
    let mut ranked: Vec<(&String, &Row)> = rows.iter().collect();
    ranked.sort_by(|a, b| {
        b.1.jobs
            .len()
            .cmp(&a.1.jobs.len())
            .then(b.1.files.cmp(&a.1.files))
    });
    if json_out {
        let out: Vec<serde_json::Value> = ranked
            .iter()
            .map(|(shape, r)| {
                json!({
                    "shape": shape, "files": r.files, "jobs": r.jobs.len(),
                    "monitors": r.monitors, "first_seen": r.first,
                    "last_seen": r.last, "filed_node": r.filed,
                })
            })
            .collect();
        return serde_json::to_string_pretty(&out).unwrap_or_else(|_| "[]".into());
    }
    let mut out = String::from("shape                files jobs monitors first_seen            last_seen             filed\n");
    for (shape, r) in ranked {
        out.push_str(&format!(
            "{shape:<20} {files:>5} {jobs:>4} {monitors:>8} {first:<21} {last:<21} {filed}\n",
            files = r.files,
            jobs = r.jobs.len(),
            monitors = r.monitors,
            first = r.first,
            last = r.last,
            filed = r.filed.as_deref().unwrap_or("-"),
        ));
    }
    if rows.is_empty() {
        out.push_str("insufficient: no scratch_shape_observed rows in the window\n");
    }
    out
}

// ---------------------------------------------------------------------------
// CLI entry (`fno-agent scratch sweep|report`, binary-direct)
// ---------------------------------------------------------------------------

/// Default jobs dir: `$CLAUDE_CONFIG_DIR/jobs`, else `~/.claude/jobs`.
pub(crate) fn default_jobs_dir() -> Option<PathBuf> {
    if let Some(cfg) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(cfg).join("jobs"));
    }
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join(".claude").join("jobs"))
}

/// The durable state root: `FNO_STATE_DIR`, else the configured `state_dir`,
/// else `$HOME/.fno`. The same chain `paths::durable_spaces_root` uses.
pub fn fno_state_root() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if let Some(root) = crate::paths_cli::declared_state_dir(&cwd) {
        return root;
    }
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join(".fno"))
        .unwrap_or_else(|| PathBuf::from(".fno"))
}

/// `[evals] scratch_threshold` / `scratch_window_days` from the project's
/// `.fno/config.toml`, falling back to the state root's, falling back to the
/// defaults. The Python side (`config._evals.EvalsBlock`) is the sanitizer;
/// this reader is the tolerant mirror.
fn load_evals_config(repo_root: &Path) -> (usize, i64) {
    fn table_at(p: &Path) -> Option<toml::Table> {
        std::fs::read_to_string(p).ok()?.parse::<toml::Table>().ok()
    }
    let table = table_at(&repo_root.join(".fno").join("config.toml"))
        .or_else(|| table_at(&fno_state_root().join("config.toml")))
        .unwrap_or_default();
    let evals = table.get("evals").and_then(|v| v.as_table());
    let threshold = evals
        .and_then(|e| e.get("scratch_threshold"))
        .and_then(|v| v.as_integer())
        .filter(|v| *v > 0)
        .map(|v| v as usize)
        .unwrap_or(DEFAULT_THRESHOLD);
    let window = evals
        .and_then(|e| e.get("scratch_window_days"))
        .and_then(|v| v.as_integer())
        .filter(|v| *v >= 0)
        .unwrap_or(DEFAULT_WINDOW_DAYS);
    (threshold, window)
}

/// `git rev-parse --show-toplevel` from `cwd`, or the cwd itself.
fn repo_root_of_cwd() -> PathBuf {
    crate::paths::worktree_repo_root(
        &std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    )
}

/// Entry for the binary-direct `scratch` command (client.rs). Never lazy-starts
/// a daemon; reads files and prints state words. A present flag with a
/// missing or malformed value is a refusal (exit 2), never a silent default.
pub fn run_cli(args: &[String]) -> i32 {
    let parsed = match crate::cli_args::ScratchArgs::try_parse_from(args) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{}", crate::cli_args::refusal_line("fno-agent scratch", &e));
            return 2;
        }
    };
    match parsed.cmd {
        crate::cli_args::ScratchCmd::Sweep(s) => {
            let jobs_dir = s.jobs_dir.or_else(default_jobs_dir);
            let Some(jobs_dir) = jobs_dir else {
                println!("insufficient: no jobs dir resolved (set --jobs-dir)");
                return 0;
            };
            let repo_root = repo_root_of_cwd();
            let (cfg_threshold, cfg_window) = load_evals_config(&repo_root);
            let threshold = s.threshold.unwrap_or(cfg_threshold);
            let window_days = s.since_days.unwrap_or(cfg_window);
            let fixtures = std::env::var_os("FNO_AGENT_FIXTURES")
                .map(PathBuf::from)
                .or_else(|| {
                    let p = repo_root.join("crates/fno-agent/tests/fixtures/scratch");
                    p.is_dir().then_some(p)
                });
            let paths = SweepPaths {
                jobs_dir,
                journal: fno_state_root().join("events.jsonl"),
                graph: crate::state_layout::graph_anchor(&fno_state_root()),
                repo_root,
                fixtures_dir: fixtures,
            };
            let opts = SweepOpts {
                threshold,
                window_days,
                dry_run: s.dry_run,
            };
            // The one seam crossing: `fno` launches for node birth + the
            // remedy probe. The caller does not own the decision the
            // answer feeds, which is the kind docs/architecture/rust-python-seam.md
            // names legitimate.
            let mut fno = |argv: &[&str]| -> Result<String, String> {
                let out = std::process::Command::new(crate::scrape::fno_bin())
                    .args(argv)
                    .output_bounded(LOCAL_SECS);
                match out {
                    Ok(o) if o.status.success() => {
                        Ok(String::from_utf8_lossy(&o.stdout).into_owned())
                    }
                    Ok(o) => Err(format!(
                        "fno {}: {}",
                        argv.first().unwrap_or(&""),
                        String::from_utf8_lossy(&o.stderr).trim()
                    )),
                    Err(e) => Err(format!("fno spawn failed: {e}")),
                }
            };
            let emit = (!opts.dry_run)
                .then(|| crate::events::EventEmitter::new(paths.journal.clone(), "agents"));
            let lines = run_sweep(&paths, &opts, emit.as_ref(), &mut fno);
            if s.json.json {
                println!(
                    "{}",
                    serde_json::to_string(&lines).unwrap_or_else(|_| "[]".into())
                );
            } else {
                for line in &lines {
                    println!("{line}");
                }
            }
            0
        }
        crate::cli_args::ScratchCmd::Report(r) => {
            let journal = fno_state_root().join("events.jsonl");
            let window = r.since_days.unwrap_or(DEFAULT_WINDOW_DAYS);
            print!("{}", run_report(&journal, window, r.json.json));
            0
        }
    }
}

#[cfg(test)]
#[path = "scratch_tests.rs"]
mod tests;
