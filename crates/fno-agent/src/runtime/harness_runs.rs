//! Live acceptance runs: the receipt one run writes, the words the command
//! matrix prints from it, and the runner behind
//! `fno doctor harness <name> --live --home <dir>`.
//!
//! A cell passes only on a fact read from fno's stores, GitHub or the harness
//! transcript. The agent's own words never count. The runner re-executes
//! itself inside the prepared home, so every reader here resolves inside it.
//! A receipt carries fixed words only: no host, path, account or free text.

use crate::harness_reader::{harness_version, probe_fno_bin, run_command_bounded};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// Where committed receipts live, from the repo root.
pub const RUNS_REL: &str = "docs/harnesses/runs";
/// The file a prepared home carries: the test repository and the task.
pub const MARKER_FILE: &str = "probe-home.toml";
/// The seven skills a run measures, in the order it loads them.
pub const SKILL_CELLS: [Cell; 7] = [
    Cell::Think,
    Cell::Blueprint,
    Cell::VerifyFootnotes,
    Cell::Target,
    Cell::Review,
    Cell::Ship,
    Cell::Lead,
];
const LOAD_WAIT: Duration = Duration::from_secs(180);
const WORK_WAIT: Duration = Duration::from_secs(45 * 60);
const SETUP_BOUND_S: u64 = 600;
const SPAWN_BOUND_S: u64 = 90;
const COMMAND_BOUND_S: u64 = 60;

/// Why a receipt or a prepared home was refused.
#[derive(Debug)]
pub enum RunError {
    Receipt(String),
    Home(String),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunError::Receipt(why) | RunError::Home(why) => f.write_str(why),
        }
    }
}

// ── the receipt ──────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Cell {
    Think,
    Blueprint,
    VerifyFootnotes,
    Target,
    Review,
    Ship,
    Lead,
    RoleWorker,
    RoleLead,
}

impl Cell {
    /// The skill a skill cell loads; the role cells have none of their own.
    pub fn skill(self) -> &'static str {
        match self {
            Cell::Think => "think",
            Cell::Blueprint => "blueprint",
            Cell::VerifyFootnotes => "verify-footnotes",
            Cell::Target | Cell::RoleWorker => "target",
            Cell::Review => "review",
            Cell::Ship => "ship",
            Cell::Lead | Cell::RoleLead => "lead",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunVerdict {
    Pass,
    Fail,
    Skip,
}

/// Why a cell did not pass: a closed list, so a receipt holds no free text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub enum Reason {
    Install,
    SkillLoad,
    TargetStart,
    StopGate,
    Spawn,
    Mail,
    Role,
    NoProgram,
    NoSession,
    ThinkSession,
    BlueprintRung,
    Premises,
    Termination,
    Attestation,
    PullRequest,
    Checkin,
    Compaction,
    Handoff,
    Blocked,
    SpendLimit,
    SpendUnreadable,
    TimeLimit,
}

const REASONS: [(Reason, &str); 22] = [
    (Reason::Install, "install"),
    (Reason::SkillLoad, "skill-load"),
    (Reason::TargetStart, "target-start"),
    (Reason::StopGate, "stop-gate"),
    (Reason::Spawn, "spawn"),
    (Reason::Mail, "mail"),
    (Reason::Role, "role"),
    (Reason::NoProgram, "no-program"),
    (Reason::NoSession, "no-session"),
    (Reason::ThinkSession, "think-session"),
    (Reason::BlueprintRung, "blueprint-rung"),
    (Reason::Premises, "premises"),
    (Reason::Termination, "termination"),
    (Reason::Attestation, "attestation"),
    (Reason::PullRequest, "pull-request"),
    (Reason::Checkin, "checkin"),
    (Reason::Compaction, "compaction"),
    (Reason::Handoff, "handoff"),
    (Reason::Blocked, "blocked"),
    (Reason::SpendLimit, "spend-limit"),
    (Reason::SpendUnreadable, "spend-unreadable"),
    (Reason::TimeLimit, "time-limit"),
];

impl Reason {
    pub fn word(self) -> &'static str {
        REASONS
            .iter()
            .find(|(reason, _)| *reason == self)
            .map(|(_, word)| *word)
            .unwrap_or("blocked")
    }
}

impl TryFrom<String> for Reason {
    type Error = String;

    fn try_from(word: String) -> Result<Self, Self::Error> {
        REASONS
            .iter()
            .find(|(_, known)| *known == word)
            .map(|(reason, _)| *reason)
            .ok_or_else(|| format!("unknown reason word {word:?} in field `reason`"))
    }
}

impl Serialize for Reason {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.word())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CellResult {
    pub cell: Cell,
    pub verdict: RunVerdict,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
}

impl CellResult {
    pub fn of(cell: Cell, failed: Option<Reason>) -> CellResult {
        let verdict = match failed {
            None => RunVerdict::Pass,
            Some(_) => RunVerdict::Fail,
        };
        CellResult {
            cell,
            verdict,
            reason: failed,
        }
    }

    pub fn skip(cell: Cell, reason: Reason) -> CellResult {
        CellResult {
            cell,
            verdict: RunVerdict::Skip,
            reason: Some(reason),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub harness: String,
    pub harness_version: String,
    pub fno_version: String,
    pub platform: String,
    pub date: String,
    pub model: String,
    pub stand_in: bool,
    pub cells: Vec<CellResult>,
}

impl Receipt {
    /// Parse one receipt and refuse any text that could carry a path, a host
    /// or an account.
    pub fn parse(text: &str) -> Result<Receipt, RunError> {
        let receipt: Receipt =
            serde_json::from_str(text).map_err(|e| RunError::Receipt(e.to_string()))?;
        for (field, value) in [
            ("harness", &receipt.harness),
            ("harness_version", &receipt.harness_version),
            ("fno_version", &receipt.fno_version),
            ("platform", &receipt.platform),
            ("date", &receipt.date),
            ("model", &receipt.model),
        ] {
            if safe_word(value) != *value {
                return Err(RunError::Receipt(format!(
                    "field `{field}` holds more than a plain name or version"
                )));
            }
        }
        Ok(receipt)
    }

    /// The run word of one cell. A stand-in model proves a load, never work.
    pub fn word(&self, cell: Cell) -> String {
        let Some(result) = self.cells.iter().find(|r| r.cell == cell) else {
            return "no run".to_string();
        };
        let at = format!("({}, {})", self.harness_version, self.date);
        let reason = result.reason.map(Reason::word).unwrap_or("blocked");
        match result.verdict {
            RunVerdict::Pass if self.stand_in => format!("loads {at}"),
            RunVerdict::Pass => format!("works {at}"),
            RunVerdict::Fail => format!("fails: {reason} {at}"),
            RunVerdict::Skip => format!("no run: {reason}"),
        }
    }
}

/// A name or version with nothing else: no separator of a path or an address.
fn safe_word(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || " ._-+:()[]".contains(*c))
        .take(64)
        .collect()
}

/// Committed receipts by harness. A missing directory is no runs; a file that
/// does not parse refuses, naming the file.
pub fn load_runs(dir: &Path) -> Result<BTreeMap<String, Receipt>, RunError> {
    let mut runs = BTreeMap::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(runs),
        Err(e) => {
            return Err(RunError::Receipt(format!(
                "cannot read {}: {e}",
                dir.display()
            )))
        }
    };
    for entry in entries {
        let path = entry
            .map_err(|e| RunError::Receipt(format!("cannot read {}: {e}", dir.display())))?
            .path();
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let named = |why: String| RunError::Receipt(format!("{}: {why}", path.display()));
        let text = std::fs::read_to_string(&path).map_err(|e| named(e.to_string()))?;
        let receipt = Receipt::parse(&text).map_err(|e| named(e.to_string()))?;
        if path.file_stem().and_then(|s| s.to_str()) != Some(receipt.harness.as_str()) {
            return Err(named("field `harness` does not match the file name".into()));
        }
        runs.insert(receipt.harness.clone(), receipt);
    }
    Ok(runs)
}

// ── the prepared home ────────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Marker {
    /// The one project the home's fno state may hold.
    pub project: String,
    /// The clone of the throwaway repository.
    pub repo: PathBuf,
    /// The node id of the prepared task in the home's graph.
    pub task: String,
    pub stand_in: bool,
    #[serde(default = "default_spend_limit")]
    pub spend_limit_usd: f64,
    #[serde(default = "default_time_limit")]
    pub time_limit_min: u64,
    /// What the lead is mailed to compact it. No harness is measured yet, so
    /// a run that finds a better trigger names it here.
    #[serde(default = "default_compact_command")]
    pub compact_command: String,
}

fn default_spend_limit() -> f64 {
    3.0
}

fn default_time_limit() -> u64 {
    180
}

fn default_compact_command() -> String {
    "/compact".to_string()
}

/// Refuse the caller's own home and any folder that was not prepared. Reads
/// only: nothing is written before this passes.
pub fn check_home(home: &Path, caller_home: &Path) -> Result<Marker, RunError> {
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let dir = std::fs::canonicalize(home)
        .map_err(|e| RunError::Home(format!("--home {} cannot be read: {e}", home.display())))?;
    if real(caller_home).starts_with(&dir) {
        return Err(RunError::Home(
            "--home holds your own home; a run needs a prepared test home".into(),
        ));
    }
    let text = std::fs::read_to_string(dir.join(MARKER_FILE)).map_err(|_| {
        RunError::Home(format!(
            "--home holds no {MARKER_FILE} marker; it was not prepared"
        ))
    })?;
    let marker: Marker = toml::from_str(&text)
        .map_err(|e| RunError::Home(format!("the {MARKER_FILE} marker does not parse: {e}")))?;
    if !marker.repo.is_dir() {
        return Err(RunError::Home(format!(
            "the {MARKER_FILE} marker names no readable repository"
        )));
    }
    Ok(marker)
}

// ── the facts ────────────────────────────────────────────────────────

/// The target load cell: the manifest and claim, then the skill body, then
/// one blocked stop.
pub fn target_load(started: bool, body_loaded: bool, stop_blocked: bool) -> Option<Reason> {
    if !started {
        Some(Reason::TargetStart)
    } else if !body_loaded {
        Some(Reason::SkillLoad)
    } else if !stop_blocked {
        Some(Reason::StopGate)
    } else {
        None
    }
}

/// What one task left behind, each read from a store or from GitHub.
#[derive(Debug, Default, Clone)]
pub struct TaskFacts {
    pub done_pr_green: bool,
    pub attested_heads: Vec<String>,
    pub pr_head: Option<String>,
    pub node_pr: Option<u64>,
}

impl TaskFacts {
    pub fn target(&self) -> Option<Reason> {
        (!self.done_pr_green).then_some(Reason::Termination)
    }

    pub fn review(&self) -> Option<Reason> {
        let attested = self
            .pr_head
            .as_ref()
            .is_some_and(|head| self.attested_heads.contains(head));
        (!attested).then_some(Reason::Attestation)
    }

    pub fn ship(&self) -> Option<Reason> {
        (self.node_pr.is_none() || self.review().is_some()).then_some(Reason::PullRequest)
    }

    pub fn worker(&self) -> Option<Reason> {
        self.target()
            .or_else(|| self.review())
            .or_else(|| self.ship())
    }
}

/// May the next work cell start? `spent` is `None` when the harness's usage
/// cannot be read; `need_spend` is set once the worker part is over.
pub fn budget_stop(
    spent: Option<f64>,
    need_spend: bool,
    spend_limit: f64,
    elapsed: Duration,
    time_limit: Duration,
) -> Option<Reason> {
    if elapsed >= time_limit {
        return Some(Reason::TimeLimit);
    }
    match spent {
        Some(spent) if spent >= spend_limit => Some(Reason::SpendLimit),
        None if need_spend => Some(Reason::SpendUnreadable),
        _ => None,
    }
}

// ── readers inside the home ──────────────────────────────────────────

#[derive(Debug, Default, Deserialize)]
pub(crate) struct EventData {
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub decision: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub head_sha: Option<String>,
    #[serde(default)]
    pub spawned_by_session: Option<String>,
    #[serde(default)]
    pub cause: Option<String>,
    #[serde(default)]
    pub holder_session: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
}

#[derive(Deserialize)]
struct EventLine {
    #[serde(default)]
    data: EventData,
}

#[derive(Debug, Default, Deserialize)]
struct SessionStamp {
    #[serde(default)]
    phase: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    ended_at: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct NodeRow {
    #[serde(default)]
    id: String,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    plan_path: Option<PathBuf>,
    #[serde(default)]
    pr_number: Option<u64>,
    #[serde(default)]
    sessions: Option<Vec<SessionStamp>>,
}

#[derive(Deserialize)]
struct RosterRow {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    harness_session_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Roster {
    Bare(Vec<RosterRow>),
    Rows { rows: Vec<RosterRow> },
    Agents { agents: Vec<RosterRow> },
}

#[derive(Deserialize)]
struct ClaimView {
    #[serde(default)]
    holder: Option<String>,
}

#[derive(Deserialize)]
struct HeadView {
    #[serde(rename = "headRefOid")]
    head: String,
}

/// The first JSON value in a command's output; notes may follow it.
pub(crate) fn first_json<T: serde::de::DeserializeOwned>(output: &str) -> Option<T> {
    let start = output.find(['{', '['])?;
    serde_json::Deserializer::from_str(&output[start..])
        .into_iter::<T>()
        .next()?
        .ok()
}

/// One run inside the prepared home.
pub(crate) struct Run {
    pub harness: String,
    pub marker: Marker,
    pub nonce: String,
    pub started: Instant,
    /// Every session this run spawned, for the spend read and the cleanup.
    pub sessions: Vec<(String, String)>,
}

impl Run {
    pub fn fno_bounded(&self, argv: &[&str], secs: u64) -> (Option<i32>, String) {
        let mut cmd = Command::new(probe_fno_bin());
        cmd.args(argv).current_dir(&self.marker.repo);
        run_command_bounded(cmd, secs)
    }

    pub fn fno(&self, argv: &[&str]) -> (Option<i32>, String) {
        self.fno_bounded(argv, COMMAND_BOUND_S)
    }

    pub fn name(&self, label: &str) -> String {
        format!("probe-{label}-{}", self.nonce)
    }

    /// Spawn one session and read back its id from the roster.
    pub fn spawn(&mut self, label: &str, seed: &str, extra: &[&str]) -> Option<String> {
        let name = self.name(label);
        let cwd = self.marker.repo.to_string_lossy().into_owned();
        let seed = crate::provider::render_command_seed(seed, &self.harness);
        let mut argv = vec![
            "agent",
            "spawn",
            &seed,
            "--name",
            &name,
            "-H",
            &self.harness,
            "--cwd",
            &cwd,
        ];
        argv.extend_from_slice(extra);
        self.fno_bounded(&argv, SPAWN_BOUND_S);
        let mut sid = None;
        wait_for(Duration::from_secs(30), || {
            sid = self.session_of(&name);
            sid.is_some()
        });
        if let Some(sid) = &sid {
            self.sessions.push((name, sid.clone()));
        }
        sid
    }

    pub fn session_of(&self, name: &str) -> Option<String> {
        let (_, output) = self.fno(&["agent", "session", "list", "--json"]);
        let rows = match first_json::<Roster>(&output)? {
            Roster::Bare(rows) | Roster::Rows { rows } | Roster::Agents { agents: rows } => rows,
        };
        rows.into_iter()
            .find(|row| row.name.as_deref() == Some(name))?
            .harness_session_id
            .filter(|sid| !sid.is_empty())
    }

    pub fn send(&self, name: &str, message: &str) -> bool {
        self.fno(&["mail", "send", name, message]).0 == Some(0)
    }

    pub fn remove(&self, name: &str) {
        self.fno(&["agent", "session", "rm", name]);
    }

    /// Events of one type from the project and the global journal.
    pub fn events(&self, kind: &str) -> Vec<EventData> {
        let query = crate::event_store::EventQuery::of_types(&[kind]);
        let journals = [
            crate::paths::events_path(&self.marker.repo),
            crate::paths::AgentsHome::from_env().events_jsonl(),
        ];
        let mut seen = std::collections::BTreeSet::new();
        journals
            .iter()
            .filter_map(|journal| crate::event_store::query_events(journal, &query).ok())
            .flatten()
            .filter(|row| row.r#type == kind && seen.insert(row.line.clone()))
            .filter_map(|row| serde_json::from_str::<EventLine>(&row.line).ok())
            .map(|line| line.data)
            .collect()
    }

    pub fn stop_blocked(&self, sid: &str) -> bool {
        self.events("stop_decision")
            .iter()
            .any(|e| e.session_id.as_deref() == Some(sid) && e.decision.as_deref() == Some("block"))
    }

    pub fn holds_claim(&self, sid: &str) -> bool {
        let key = format!("node:{}", self.marker.task);
        let (_, output) = self.fno(&["agent", "claim", "status", &key, "--json"]);
        first_json::<ClaimView>(&output)
            .and_then(|claim| claim.holder)
            .is_some_and(|holder| holder.contains(sid))
    }

    fn node(&self) -> Option<NodeRow> {
        nodes().into_iter().find(|n| n.id == self.marker.task)
    }

    fn phase_ended(&self, phase: &str, sid: &str) -> bool {
        self.node()
            .and_then(|n| n.sessions)
            .unwrap_or_default()
            .iter()
            .any(|s| {
                s.phase.as_deref() == Some(phase)
                    && s.session_id.as_deref() == Some(sid)
                    && s.ended_at.is_some()
            })
    }

    fn plan_text(&self) -> Option<(PathBuf, String)> {
        let path = self.node()?.plan_path?;
        let path = if path.is_relative() {
            self.marker.repo.join(path)
        } else {
            path
        };
        let text = std::fs::read_to_string(&path).ok()?;
        Some((path, text))
    }

    fn task_facts(&self, sid: &str) -> TaskFacts {
        let node_pr = self.node().and_then(|n| n.pr_number);
        let pr_head = node_pr.and_then(|pr| {
            let mut cmd = Command::new("gh");
            cmd.args(["pr", "view", &pr.to_string(), "--json", "headRefOid"])
                .current_dir(&self.marker.repo);
            let (code, output) = run_command_bounded(cmd, COMMAND_BOUND_S);
            (code == Some(0))
                .then(|| first_json::<HeadView>(&output))
                .flatten()
                .map(|view| view.head)
        });
        TaskFacts {
            done_pr_green: self.events("termination").iter().any(|e| {
                e.session_id.as_deref() == Some(sid) && e.reason.as_deref() == Some("DonePRGreen")
            }),
            attested_heads: self
                .events("review_attestation")
                .into_iter()
                .filter_map(|e| e.head_sha)
                .collect(),
            pr_head,
            node_pr,
        }
    }

    /// Dollars the run's sessions report, or `None` when any cannot be read.
    fn spent(&self) -> Option<f64> {
        self.sessions.iter().try_fold(0.0, |sum, (_, sid)| {
            crate::mail_threads::transcript_cost(sid, &self.harness)
                .or_else(|| crate::mail_threads::ledger_cost(sid))
                .map(|cost| sum + cost)
        })
    }

    fn time_limit(&self) -> Duration {
        Duration::from_secs(self.marker.time_limit_min * 60)
    }

    fn work_wait(&self) -> Duration {
        WORK_WAIT.min(self.time_limit().saturating_sub(self.started.elapsed()))
    }
}

fn nodes() -> Vec<NodeRow> {
    crate::graph_store::read_rows(&crate::backlog::settings::graph_path())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|row| serde_json::from_value::<NodeRow>(row).ok())
        .collect()
}

pub(crate) fn wait_for(bound: Duration, mut fact: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + bound;
    loop {
        if fact() {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_secs(3));
    }
}

/// The whole transcript of one session, from whichever store the harness
/// writes. Empty when no store holds it.
pub(crate) fn transcript_text(harness: &str, sid: &str) -> String {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return String::new();
    };
    if harness == "opencode" {
        return opencode_text(&crate::session_truth::Stores::ambient().opencode_db, sid);
    }
    if let Some(path) = crate::context_run::session_transcript(sid, harness) {
        return std::fs::read_to_string(path).unwrap_or_default();
    }
    let mut files = Vec::new();
    // claude and codex resolve above through their own finder.
    for store in [".pi", ".omp", ".gemini"] {
        find_files(&home.join(store), 8, &mut files, &|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.contains(sid))
        });
    }
    files
        .iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .collect()
}

/// Every stored part of one OpenCode session, oldest first, in both store
/// shapes. A table the store does not have adds nothing.
fn opencode_text(db: &Path, sid: &str) -> String {
    let Some(conn) = crate::graph_store::open_read_only_wal_safe(db) else {
        return String::new();
    };
    let mut out = String::new();
    for sql in [
        "SELECT data FROM part WHERE session_id = ?1 ORDER BY time_created, id",
        "SELECT m.type || ' ' || m.data || ' ' || COALESCE(p.data, '') FROM session_message m \
         LEFT JOIN session_part p ON p.message_id = m.id WHERE m.session_id = ?1 \
         ORDER BY m.seq, p.ordinal",
    ] {
        let Ok(mut stmt) = conn.prepare(sql) else {
            continue;
        };
        if let Ok(rows) = stmt.query_map([sid], |row| row.get::<_, String>(0)) {
            for row in rows.flatten() {
                out.push_str(&row);
                out.push('\n');
            }
        };
    }
    out
}

fn find_files(dir: &Path, depth: u8, out: &mut Vec<PathBuf>, want: &dyn Fn(&Path) -> bool) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        // `is_dir` follows a link, and an installed plugin tree is often one.
        if path.is_dir() {
            if depth > 0 {
                find_files(&path, depth - 1, out, want);
            }
        } else if want(&path) {
            out.push(path);
        }
    }
}

/// A line that only the skill's body holds, chosen to survive JSON escaping.
/// `None` means no installed copy of the skill was found in the home.
fn body_marker(home: &Path, skill: &str) -> Option<String> {
    let tail = Path::new("skills").join(skill).join("SKILL.md");
    let mut files = Vec::new();
    find_files(home, 9, &mut files, &|path| path.ends_with(&tail));
    let text = std::fs::read_to_string(files.first()?).ok()?;
    let body = text.splitn(3, "---\n").nth(2)?;
    body.lines()
        .map(str::trim)
        .filter(|line| line.len() >= 40 && line.is_ascii() && !line.contains(['"', '\\', '\t']))
        .max_by_key(|line| line.len())
        .map(str::to_string)
}

/// The model id the transcript reads back, as a plain name.
fn transcript_model(text: &str) -> Option<String> {
    let after = text.split("\"model\":\"").nth(1)?;
    let model = after.split('"').next()?;
    let name = safe_word(model.rsplit('/').next()?);
    (!name.is_empty()).then_some(name)
}

// ── the run ──────────────────────────────────────────────────────────

/// One load cell: spawn on the typed command, then look for the skill body in
/// the session's own transcript.
fn load_cell(run: &mut Run, cell: Cell, home: &Path, model: &mut Option<String>) -> CellResult {
    let skill = cell.skill();
    let marker = body_marker(home, skill);
    let missing = if cell == Cell::Target {
        Reason::TargetStart
    } else {
        Reason::Install
    };
    let Some(marker) = marker else {
        return CellResult::of(cell, Some(missing));
    };
    let seed = format!("/fno:{skill} {}", run.marker.task);
    let Some(sid) = run.spawn(skill, &seed, &[]) else {
        return CellResult::of(cell, Some(Reason::NoSession));
    };
    let name = run.name(skill);
    let mut text = String::new();
    let loaded = wait_for(LOAD_WAIT, || {
        text = transcript_text(&run.harness, &sid);
        text.contains(&marker)
    });
    if model.is_none() {
        *model = transcript_model(&text);
    }
    let failed = match cell {
        Cell::Target => {
            if run.marker.stand_in {
                run.send(
                    &name,
                    &format!("RUN: fno do target start {}", run.marker.task),
                );
            }
            let started = wait_for(LOAD_WAIT, || run.holds_claim(&sid));
            let blocked = started && wait_for(LOAD_WAIT, || run.stop_blocked(&sid));
            target_load(started, loaded, blocked)
        }
        Cell::Lead => {
            let project = run.marker.project.clone();
            run.fno(&["agent", "hq", "promote", &name, "--scope", &project]);
            let seated = wait_for(Duration::from_secs(30), || {
                crate::harness_runs_lead::holds_role(run, &name)
            });
            if !loaded {
                Some(Reason::SkillLoad)
            } else {
                (!seated).then_some(Reason::Role)
            }
        }
        _ => (!loaded).then_some(Reason::SkillLoad),
    };
    run.remove(&name);
    CellResult::of(cell, failed)
}

/// The worker load cell: a row, one message that changes the transcript, and
/// one blocked early stop.
fn worker_load(run: &mut Run) -> CellResult {
    let seed = format!("/fno:target {}", run.marker.task);
    let Some(sid) = run.spawn("worker", &seed, &[]) else {
        return CellResult::of(Cell::RoleWorker, Some(Reason::Spawn));
    };
    let name = run.name("worker");
    let token = format!("PROBE_MAIL={}", run.nonce);
    let message = if run.marker.stand_in {
        format!(
            "RUN: fno do target start {} && echo {token}",
            run.marker.task
        )
    } else {
        format!("Reply with {token}")
    };
    run.send(&name, &message);
    let received = wait_for(LOAD_WAIT, || {
        transcript_text(&run.harness, &sid).contains(&token)
    });
    let failed = if !received {
        Some(Reason::Mail)
    } else {
        (!wait_for(LOAD_WAIT, || run.stop_blocked(&sid))).then_some(Reason::StopGate)
    };
    run.remove(&name);
    CellResult::of(Cell::RoleWorker, failed)
}

fn set(cells: &mut [CellResult], result: CellResult) {
    if let Some(slot) = cells.iter_mut().find(|c| c.cell == result.cell) {
        *slot = result;
    }
}

fn passed(cells: &[CellResult], cell: Cell) -> bool {
    cells
        .iter()
        .any(|c| c.cell == cell && c.verdict == RunVerdict::Pass)
}

/// One design phase on the task: the session row ended, a document exists,
/// and a blueprint's plan reads ready.
fn design_cell(run: &mut Run, cell: Cell, phase: &str) -> CellResult {
    let seed = format!("/fno:{phase} {}", run.marker.task);
    let label = format!("work-{phase}");
    let sid = run.spawn(&label, &seed, &[]);
    let wait = run.work_wait();
    let done = sid.is_some_and(|sid| wait_for(wait, || run.phase_ended(phase, &sid)));
    let ready = done
        && (phase != "blueprint"
            || run.plan_text().is_some_and(|(path, _)| {
                let path = path.to_string_lossy().into_owned();
                run.fno(&["do", "plan", "rung", &path]).1.contains("ready")
            }));
    let reason = if phase == "think" {
        Reason::ThinkSession
    } else {
        Reason::BlueprintRung
    };
    let failed = !(ready && run.plan_text().is_some());
    run.remove(&run.name(&label));
    CellResult::of(cell, failed.then_some(reason))
}

/// The work facts, real model only: one worker takes the task through think,
/// blueprint and target, then the lead runs. No load cell runs first, because a
/// real model would act on the task in each one. A work fact implies its load,
/// and a cell the run cannot reach keeps a skip with its reason.
fn work_cells(run: &mut Run, cells: &mut [CellResult], model: &mut Option<String>) {
    let worker_cells = [
        Cell::Think,
        Cell::Blueprint,
        Cell::VerifyFootnotes,
        Cell::Target,
        Cell::Review,
        Cell::Ship,
        Cell::RoleWorker,
    ];
    let lead_cells = [Cell::Lead, Cell::RoleLead];
    let block = |cells: &mut [CellResult], rest: &[Cell], reason: Reason| {
        for cell in rest {
            set(cells, CellResult::skip(*cell, reason));
        }
    };
    let stop = |run: &Run, need_spend: bool| {
        budget_stop(
            run.spent(),
            need_spend,
            run.marker.spend_limit_usd,
            run.started.elapsed(),
            run.time_limit(),
        )
    };

    for (index, (cell, phase)) in [(Cell::Think, "think"), (Cell::Blueprint, "blueprint")]
        .into_iter()
        .enumerate()
    {
        if let Some(reason) = stop(run, false) {
            block(cells, worker_cells.get(index..).unwrap_or_default(), reason);
            block(cells, &lead_cells, reason);
            return;
        }
        set(cells, design_cell(run, cell, phase));
        if !passed(cells, cell) {
            let rest = worker_cells.get(index + 1..).unwrap_or_default();
            block(cells, rest, Reason::Blocked);
            block(cells, &lead_cells, Reason::Blocked);
            return;
        }
    }

    if let Some(reason) = stop(run, false) {
        block(cells, &worker_cells[2..], reason);
        block(cells, &lead_cells, reason);
        return;
    }
    let seed = format!("/fno:target {}", run.marker.task);
    let Some(sid) = run.spawn("work-target", &seed, &[]) else {
        set(cells, CellResult::of(Cell::RoleWorker, Some(Reason::Spawn)));
        block(cells, &worker_cells[2..], Reason::Blocked);
        block(cells, &lead_cells, Reason::Blocked);
        return;
    };
    let mut facts = TaskFacts::default();
    let wait = run.work_wait();
    wait_for(wait, || {
        facts = run.task_facts(&sid);
        facts.done_pr_green
    });
    let premises = run
        .plan_text()
        .is_some_and(|(_, text)| text.contains("## Premises"));
    for (cell, failed) in [
        (
            Cell::VerifyFootnotes,
            (!premises).then_some(Reason::Premises),
        ),
        (Cell::Target, facts.target()),
        (Cell::Review, facts.review()),
        (Cell::Ship, facts.ship()),
        (Cell::RoleWorker, facts.worker()),
    ] {
        set(cells, CellResult::of(cell, failed));
    }
    *model = transcript_model(&transcript_text(&run.harness, &sid));
    run.remove(&run.name("work-target"));

    if let Some(reason) = stop(run, true) {
        block(cells, &lead_cells, reason);
        return;
    }
    let (checked_in, role) = crate::harness_runs_lead::run_steps(run);
    set(
        cells,
        CellResult::of(Cell::Lead, (!checked_in).then_some(Reason::Checkin)),
    );
    set(cells, role);
}

/// The run inside the prepared home. Writes `<home>/receipt.json` whatever the
/// cells read.
fn run_inside(harness: &str, home: &Path, marker: Marker) -> Result<Receipt, RunError> {
    if let Some(other) = nodes()
        .into_iter()
        .filter_map(|n| n.project)
        .find(|p| *p != marker.project)
    {
        return Err(RunError::Home(format!(
            "the home's state holds project {other:?}, not only the test project"
        )));
    }
    let nanos = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0);
    let mut run = Run {
        harness: harness.to_string(),
        nonce: format!("{:08x}", nanos as u32),
        started: Instant::now(),
        sessions: Vec::new(),
        marker,
    };
    // The normal setup path. A failure shows as the cells it breaks.
    let (code, output) = run.fno_bounded(
        &[
            "config",
            "setup",
            "run",
            "--yes",
            "--only",
            "harness-wiring",
        ],
        SETUP_BOUND_S,
    );
    if code != Some(0) {
        eprintln!("harness run: setup exited {code:?}: {}", output.trim());
    }
    let version = harness_version(harness);
    let fno_version = run.fno(&["--version"]).1;
    let mut model = None;
    let mut cells: Vec<CellResult> = SKILL_CELLS
        .iter()
        .chain([Cell::RoleWorker, Cell::RoleLead].iter())
        .map(|cell| CellResult::skip(*cell, Reason::NoProgram))
        .collect();
    if version.is_ok() {
        if run.marker.stand_in {
            for cell in SKILL_CELLS {
                let result = load_cell(&mut run, cell, home, &mut model);
                set(&mut cells, result);
            }
            let worker = worker_load(&mut run);
            set(&mut cells, worker);
            let (_, role) = crate::harness_runs_lead::run_steps(&mut run);
            set(&mut cells, role);
        } else {
            for slot in cells.iter_mut() {
                *slot = CellResult::skip(slot.cell, Reason::Blocked);
            }
            work_cells(&mut run, &mut cells, &mut model);
        }
        for (name, _) in &run.sessions {
            run.remove(name);
        }
    }
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        other => other,
    };
    let receipt = Receipt {
        harness: harness.to_string(),
        harness_version: safe_word(&version.unwrap_or_else(|_| "unreadable".to_string())),
        fno_version: safe_word(fno_version.lines().next().unwrap_or("unreadable")),
        platform: format!("{}-{arch}", std::env::consts::OS),
        date: chrono::Utc::now().format("%Y-%m-%d").to_string(),
        model: model.unwrap_or_else(|| "unread".to_string()),
        stand_in: run.marker.stand_in,
        cells,
    };
    let text =
        serde_json::to_string_pretty(&receipt).map_err(|e| RunError::Receipt(e.to_string()))?;
    std::fs::write(home.join("receipt.json"), text + "\n")
        .map_err(|e| RunError::Receipt(format!("cannot write the receipt: {e}")))?;
    Ok(receipt)
}

/// Session and store pins of the caller that must not reach the test home.
fn is_ambient(key: &str) -> bool {
    !key.starts_with("FNO_PROBE_")
        && ["FNO_", "CLAUDE", "CODEX_", "OPENCODE_", "GEMINI_", "GROK_"]
            .iter()
            .any(|prefix| key.starts_with(prefix))
}

/// `--home` door. The outer process guards the folder and re-executes inside
/// it; `inside` runs the cells.
pub(crate) fn run_home(harness: &str, home: &Path, inside: bool, json: bool) -> i32 {
    let refuse = |why: String| {
        eprintln!("fno doctor harness {harness}: refused: {why}");
        1
    };
    // Inside, HOME is the test home, so the outer process already compared.
    let caller = if inside {
        PathBuf::from("/nonexistent")
    } else {
        match std::env::var_os("HOME") {
            Some(home) => PathBuf::from(home),
            None => return refuse("HOME is unset".to_string()),
        }
    };
    let marker = match check_home(home, &caller) {
        Ok(marker) => marker,
        Err(why) => return refuse(why.to_string()),
    };
    let home = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    if !inside {
        let mut cmd = Command::new(crate::agent_binary::resolve());
        cmd.args([
            "harness-probe",
            "rubric",
            harness,
            "--live",
            "--inside-home",
        ]);
        cmd.arg("--home").arg(&home);
        if json {
            cmd.arg("--json");
        }
        for (key, _) in std::env::vars_os() {
            if key.to_str().is_some_and(is_ambient) {
                cmd.env_remove(key);
            }
        }
        cmd.env("HOME", &home).env("FNO_HOME", home.join(".fno"));
        cmd.current_dir(&marker.repo);
        return match cmd.status() {
            Ok(status) => status.code().unwrap_or(1),
            Err(e) => refuse(format!("cannot start the run inside the home: {e}")),
        };
    }
    let receipt = match run_inside(harness, &home, marker) {
        Ok(receipt) => receipt,
        Err(why) => return refuse(why.to_string()),
    };
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&receipt).unwrap_or_else(|_| Value::Null.to_string())
        );
    } else {
        for result in &receipt.cells {
            println!("{:?}: {}", result.cell, receipt.word(result.cell));
        }
    }
    let failed = receipt.cells.iter().any(|c| c.verdict == RunVerdict::Fail);
    let empty = receipt.cells.iter().all(|c| c.verdict == RunVerdict::Skip);
    i32::from(failed || empty)
}
