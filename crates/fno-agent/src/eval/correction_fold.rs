//! The correction fold and its daemon arm. Off-loop, one in flight, reading
//! every harness's transcripts through the provenance sources and appending
//! `agent_corrected` rows to the global event store through its idempotent
//! append. Cursors in the cache class under `corrections/` carry each file's byte
//! offset, a head sample and the session state a tail read cannot rebuild, so
//! a tick reads only appended bytes and a replaced file never double counts.
//!
//! Cadence: a 60 s floor, a 64 MiB read budget, a 200-row append cap, newest
//! files first. A held cursor lock skips the tick; the remainder lands on a
//! later tick. A turn older than first run lands marked backfilled, with its
//! detect-time facts unmeasured.
//!
//! opencode and agy have no appendable file, so they render whole and keep an
//! offset into the render, re-read only when the store's stamp moves. Their
//! renders drop assistant text, so any earlier user row opens the turn and
//! the question filter reads false. pi keeps a file: its raw rows feed the
//! readings and the assistant side, then each row renders for the classifier.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use crate::correction_detect::{detect_agent, detect_user, scrub_quote, ScrubCounts, RULE_VERSION};
use crate::correction_readings::{HarnessReadings, Reading};
use crate::gh_budget::{lock_path, FileLock};
use crate::harness::{AsHarness, Harness};
use crate::operator_witness::SubmitIndex;
use crate::paths::AgentsHome;
use crate::provenance::{
    classify_turn, is_user_turn, turn_text, turn_ts_epoch, BusIndex, ClaudeSource, CodexSource,
    HarnessKind, Provenance, RelayKind, SessionFile, TranscriptSource,
};
use crate::transcript_activity::{head_sample, HEAD_SAMPLE_BYTES};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(crate) const TICK_READ_BUDGET: u64 = 64 * 1024 * 1024;
pub(crate) const MAX_ROWS_PER_TICK: usize = 200;
/// Each tick pays fixed loads (bus and submit indexes, registry, graph) before
/// it reads a byte of transcript, so a 60s tick spent most of its CPU there.
/// At 300s the read budget still admits about 768 MB of transcript an hour.
pub(crate) const TICK_INTERVAL_S: u64 = 300;
const OUTCOME_INTERVAL_S: u64 = 3_600;
/// A session's skill, reference and subagent lists stop growing here, so the
/// one cache file stays small and a row stays under the event size limit.
const FACT_LIST_CAP: usize = 40;
const QUIET_STATE_DROP_S: u64 = 2 * 86_400;
/// Open-call command keys held per session: the oldest entries evict first,
/// and a result pops its own entry, so the cap is a leak brake, not a limit.
const TOOL_CMD_CAP: usize = 128;

/// The session state a tail read cannot rebuild: the open assistant turn's
/// shape, the latest readings, and the ruling's session facts.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct SessionState {
    line: u64,
    turn_open: bool,
    ended_question: bool,
    reacted: bool,
    headless: bool,
    first_user_seen: bool,
    readings: HarnessReadings,
    cwd: Option<String>,
    branch: Option<String>,
    active_skill: Option<String>,
    skills: Vec<String>,
    references: Vec<String>,
    subagents: Vec<String>,
    /// tool_use_id -> command key per open call, popped when its result
    /// lands. Oldest-first eviction keeps a result-less stream bounded.
    #[serde(default)]
    tool_cmds: Vec<(String, String)>,
    /// Codex calls awaiting outputs: (call_id, command key), oldest first.
    /// An output pairs by call_id, else the newest unanswered call.
    #[serde(default)]
    codex_calls: Vec<(Option<String>, String)>,
}

impl SessionState {
    fn new(harness: &str) -> Self {
        SessionState {
            line: 0,
            turn_open: false,
            ended_question: false,
            reacted: false,
            headless: false,
            first_user_seen: false,
            readings: HarnessReadings::empty(harness),
            cwd: None,
            branch: None,
            active_skill: None,
            skills: Vec::new(),
            references: Vec::new(),
            subagents: Vec::new(),
            tool_cmds: Vec::new(),
            codex_calls: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Cursor {
    offset: u64,
    /// Rendered sources: the store stamp the offset was read at.
    #[serde(default)]
    mtime: u64,
    #[serde(default)]
    head: String,
    #[serde(default)]
    head_len: u64,
    /// The row count, kept past a state drop: `L<n>` is a codex turn's key, so
    /// a resumed session must never reuse a number.
    #[serde(default)]
    line: u64,
    /// Dropped once a session goes quiet, so the one cache file stays small.
    /// A session that resumes rebuilds its readings from its next rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    state: Option<SessionState>,
}

/// Typed turns per day, harness and model: the rate's denominator.
type Tally = BTreeMap<String, u64>;

#[derive(Debug, Default, Serialize, Deserialize)]
struct CacheFile {
    version: u32,
    first_run_epoch: u64,
    cursors: BTreeMap<String, Cursor>,
    typed_turns: Tally,
    /// Typed turns per day and seat. Only the fold that stamps a seat adds here,
    /// so this tally and a row's own seat cover the same turns.
    #[serde(default)]
    seat_turns: Tally,
}

#[derive(Debug, Default, Clone, Serialize)]
pub(crate) struct FoldReceipt {
    pub(crate) skipped: bool,
    pub(crate) append_error: Option<String>,
    pub(crate) cache_reset: Option<String>,
    pub(crate) files_read: u64,
    /// Files the listing handed this pass, and how many of those the pass
    /// could not read at all (open, seek, or head-sample failure). The
    /// fail-open rule reports a clean zero-file tick, so without these two
    /// counters a CI-only read failure is indistinguishable from an empty
    /// store.
    pub(crate) listed_files: u64,
    pub(crate) unread_files: u64,
    pub(crate) bytes_read: u64,
    pub(crate) rows_appended: u64,
    pub(crate) rows_replayed: u64,
    pub(crate) rows_capped: bool,
    pub(crate) pending_files: u64,
    pub(crate) replaced: u64,
}

/// Everything one fold pass reads and writes, injected so a test folds a
/// fixture on a temp store.
pub(crate) struct FoldInputs {
    pub(crate) cache: PathBuf,
    pub(crate) journal: PathBuf,
    pub(crate) sources: Vec<Box<dyn TranscriptSource>>,
    pub(crate) bus: BusIndex,
    pub(crate) witness: SubmitIndex,
    pub(crate) detect: DetectFacts,
    pub(crate) now_epoch: u64,
    pub(crate) budget: u64,
    pub(crate) row_cap: usize,
}

// ------------------------------------------------------------ detect-time facts

/// One registry row's facts at detect time.
#[derive(Debug, Clone, Default)]
pub(crate) struct RegistryFacts {
    pub(crate) account: Option<String>,
    pub(crate) route_provider: Option<String>,
    pub(crate) node: Option<String>,
}

/// The facts a row reads from outside its transcript, loaded once per pass.
#[derive(Debug, Default)]
pub(crate) struct DetectFacts {
    pub(crate) registry: BTreeMap<String, RegistryFacts>,
    /// node id -> PR number, from the graph.
    pub(crate) prs: BTreeMap<String, i64>,
    pub(crate) fno_version: String,
    pub(crate) roster: crate::correction_seat::Roster,
}

fn nonempty(row: &Value, pointer: &str) -> Option<String> {
    row.pointer(pointer)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn load_detect_facts(home: &AgentsHome) -> DetectFacts {
    let mut facts = DetectFacts {
        fno_version: env!("CARGO_PKG_VERSION").to_string(),
        ..DetectFacts::default()
    };
    if let Ok(value) = crate::registry_store::read(&home.registry_json()) {
        let rows = value.get("agents").and_then(Value::as_array);
        for row in rows.into_iter().flatten() {
            let Some(sid) = nonempty(row, "/harness_session_id") else {
                continue;
            };
            facts.roster.note_registry_row(&sid, row);
            facts.registry.insert(
                sid,
                RegistryFacts {
                    account: nonempty(row, "/account_record_id")
                        .or_else(|| nonempty(row, "/launch_account")),
                    route_provider: nonempty(row, "/route_provider_id"),
                    node: nonempty(row, "/node"),
                },
            );
        }
    }
    // Only the fields read below: this runs every minute, and a full row read
    // loads every side table and each node's children.
    let query = crate::backlog::RowQuery {
        fields: Some(["id", "pr_number", "sessions"].map(str::to_string).to_vec()),
        ..Default::default()
    };
    if let Ok(rows) =
        crate::graph_store::read_rows_where(&crate::backlog::settings::graph_path(), &query)
    {
        for row in rows {
            facts.roster.note_node(&row);
            let id = row.get("id").and_then(Value::as_str);
            let pr = row.get("pr_number").and_then(Value::as_i64);
            if let (Some(id), Some(pr)) = (id, pr) {
                facts.prs.insert(id.to_string(), pr);
            }
        }
    }
    if let Some(journal) = global_journal(home) {
        if let Err(error) = facts.roster.note_vacated(&journal) {
            eprintln!("correction seat: role rows unread: {error}");
        }
    }
    facts
}

/// The node a branch names: `feature/ab-12cd-some-title` reads `ab-12cd`.
pub(crate) fn node_from_branch(branch: &str) -> Option<String> {
    let re = regex::Regex::new(r"(?:^|/)([a-z]+-[0-9a-f]{4})(?:-|$)").ok()?;
    re.captures(branch).map(|c| c[1].to_string())
}

/// The cwd's head at detect time; unmeasured when the cwd is gone.
fn head_reading(cwd: Option<&str>, now: &str) -> Reading {
    let Some(cwd) = cwd.filter(|c| Path::new(c).is_dir()) else {
        return Reading::unmeasured("the session cwd no longer exists");
    };
    match fno_proto::git::git_at(cwd)
        .args(["rev-parse", "HEAD"])
        .output_bounded(LOCAL_SECS)
    {
        Ok(out) if out.status.success() => Reading::with_basis(
            String::from_utf8_lossy(&out.stdout).trim().to_string(),
            Some(now.to_string()),
            "detect",
        ),
        _ => Reading::unmeasured("git could not read the session cwd"),
    }
}

/// The repository the session worked in, a linked worktree read as its main
/// checkout. Read at detect time, because a worktree is often gone a day later.
fn repo_of(cwd: Option<&str>) -> Option<String> {
    crate::paths::canonical_repo_root(Path::new(cwd?)).map(|root| root.display().to_string())
}

// ------------------------------------------------------------------ row build

fn rfc3339(epoch: f64) -> Option<String> {
    chrono::DateTime::from_timestamp(epoch as i64, 0)
        .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

/// A row before the fold stamps its session facts on it.
struct Detected<'a> {
    id_turn: String,
    id_kind: &'a str,
    corrected_by: &'static str,
    kind: &'static str,
    quote: &'a str,
    extra: Value,
}

struct PassCtx<'a> {
    harness: &'a str,
    session: &'a str,
    source_file: String,
    first_run: u64,
    now_epoch: u64,
    detect: &'a DetectFacts,
    /// A store-backed source's readings, read once per session.
    fixed_readings: Option<&'a HarnessReadings>,
    /// The transcript sits in a subagent directory: its rows are all sidechain,
    /// and a user never types to it.
    subagent: bool,
}

fn seat_of(st: &SessionState, ctx: &PassCtx, now: &str) -> Reading {
    let roster = &ctx.detect.roster;
    crate::correction_seat::seat_reading(ctx.session, &st.skills, roster, now, ctx.subagent)
}

/// The session's readings at this turn, with the provider derived when no row
/// named one.
fn readings_now(st: &SessionState, ctx: &PassCtx) -> HarnessReadings {
    let mut readings = ctx
        .fixed_readings
        .cloned()
        .unwrap_or_else(|| st.readings.clone());
    readings.derive_provider_from_model();
    readings
}

/// The whole event envelope for one detection. The quote is scrubbed here, so
/// no path past this point can write raw words.
fn build_row(
    st: &SessionState,
    ctx: &PassCtx,
    ts: Option<f64>,
    det: Detected,
    turn: &str,
) -> (String, Value) {
    let mut counts = ScrubCounts::default();
    let (quote, quote_status) = scrub_quote(det.quote, &mut counts);
    let id = correction_id(ctx.session, &det.id_turn, det.id_kind);
    let backfilled = ts.is_some_and(|t| (t as u64) < ctx.first_run);
    let mut readings = readings_now(st, ctx);
    let now = rfc3339(ctx.now_epoch as f64).unwrap_or_default();
    let unmeasured_backfill = || Reading::unmeasured("backfilled: read after the fact");
    let reg = ctx.detect.registry.get(ctx.session);
    // A routed session names its real provider on the registry row, and that
    // outranks anything a label can derive.
    if !backfilled {
        if let Some(route) = reg.and_then(|r| r.route_provider.clone()) {
            readings.provider = Reading::with_basis(route, Some(now.clone()), "registry");
        }
    }
    let no_row = "no registry row: the session was not started by a spawn";
    let (account, node_reading, head, fno_version, pr) = if backfilled {
        (
            unmeasured_backfill(),
            st.branch
                .as_deref()
                .and_then(node_from_branch)
                .map(|n| Reading::with_basis(n, None, "branch"))
                .unwrap_or_else(unmeasured_backfill),
            unmeasured_backfill(),
            unmeasured_backfill(),
            unmeasured_backfill(),
        )
    } else {
        let account = reg
            .and_then(|r| r.account.clone())
            .map(|a| Reading::with_basis(a, Some(now.clone()), "registry"))
            .unwrap_or_else(|| Reading::unmeasured(no_row));
        let node = reg
            .and_then(|r| r.node.clone())
            .map(|n| Reading::with_basis(n, Some(now.clone()), "registry"))
            .or_else(|| {
                st.branch
                    .as_deref()
                    .and_then(node_from_branch)
                    .map(|n| Reading::with_basis(n, Some(now.clone()), "branch"))
            })
            .unwrap_or_else(|| Reading::unmeasured("no registry node and no node in the branch"));
        let pr = node
            .value
            .as_deref()
            .and_then(|n| ctx.detect.prs.get(n))
            .map(|n| Reading::with_basis(n.to_string(), Some(now.clone()), "graph"))
            .unwrap_or_else(|| Reading::unmeasured("the graph names no PR for this node"));
        (
            account,
            node,
            head_reading(st.cwd.as_deref(), &now),
            Reading::with_basis(ctx.detect.fno_version.clone(), Some(now.clone()), "daemon"),
            pr,
        )
    };
    let seat = seat_of(st, ctx, &now);
    let mut data = json!({
        "correction_id": id,
        "corrected_by": det.corrected_by,
        "kind": det.kind,
        "session_id": ctx.session,
        "rule_version": RULE_VERSION,
        "confidence": crate::correction_detect::confidence(det.corrected_by),
        "turn": turn,
        "harness": ctx.harness,
        "seat": seat.to_json(),
        "model": readings.model.to_json(),
        "effort": readings.effort.to_json(),
        "provider": readings.provider.to_json(),
        "harness_version": readings.harness_version.to_json(),
        "account": account.to_json(),
        "node": node_reading.to_json(),
        "pr": pr.to_json(),
        "head_sha": head.to_json(),
        "repo": repo_of(st.cwd.as_deref()),
        "fno_version": fno_version.to_json(),
        "active_skill": st.active_skill,
        "skills_loaded": st.skills,
        "skills_referenced": st.references,
        "subagents": st.subagents,
        "quote": quote,
        "quote_status": quote_status,
        "backfilled": backfilled,
        "source_file": crate::correction_detect::scrub_string(&ctx.source_file, &mut counts),
    });
    if let Some(stamp) = ts.and_then(rfc3339) {
        data["ts_turn"] = json!(stamp);
    }
    if let (Some(map), Some(extra)) = (data.as_object_mut(), det.extra.as_object()) {
        for (k, v) in extra {
            map.insert(k.clone(), v.clone());
        }
    }
    let stamp = ts
        .and_then(rfc3339)
        .unwrap_or_else(|| rfc3339(ctx.now_epoch as f64).unwrap_or_default());
    let envelope = json!({"ts": stamp, "type": "agent_corrected", "source": "daemon", "session_id": ctx.session, "data": data});
    (id, envelope)
}

/// The event id: `corr:` plus the corpus row id for the same turn, so a reader
/// can join an event to its corpus row and a replay is ignored by the store.
fn correction_id(session: &str, turn: &str, kind: &str) -> String {
    format!(
        "corr:{}",
        crate::intel_corpus::row_id(session, turn, kind, "0")
    )
}

// ---------------------------------------------------------------- session facts

fn push_capped(list: &mut Vec<String>, item: String) {
    if list.len() < FACT_LIST_CAP && !list.contains(&item) {
        list.push(item);
    }
}

/// A skill reference opened past SKILL.md: `.../skills/<name>/references/<f>`.
fn skill_reference(path: &str) -> Option<String> {
    let (_, tail) = path.rsplit_once("/skills/")?;
    let (skill, rest) = tail.split_once('/')?;
    rest.starts_with("references/")
        .then(|| format!("{skill}/{rest}"))
}

/// The skill a `<command-name>` invocation names.
fn command_skill(text: &str) -> Option<String> {
    crate::runtime::observer::typed_command(text).map(|(name, _)| name.to_string())
}

/// The ruling's session facts from one tool call, per harness shape. Rendered
/// stores drop tool input, so opencode, pi and agy read none of this.
fn collect_tool_call(st: &mut SessionState, tool: &str, input: &Value) {
    let field = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("");
    match tool {
        "Skill" => {
            let skill = field("skill").to_string();
            if !skill.is_empty() {
                st.active_skill = Some(skill.clone());
                push_capped(&mut st.skills, skill);
            }
        }
        "Read" | "Grep" | "Glob" => {
            let path = if tool == "Read" {
                field("file_path")
            } else {
                field("path")
            };
            if let Some(reference) = skill_reference(path) {
                push_capped(&mut st.references, reference);
            }
        }
        "Task" | "Agent" => {
            let name = input
                .get("name")
                .or_else(|| input.get("subagent_type"))
                .or_else(|| input.get("description"))
                .and_then(Value::as_str)
                .unwrap_or("subagent");
            push_capped(&mut st.subagents, name.to_string());
        }
        _ => {}
    }
}

/// The refused call's command key: for Bash, the first program words of
/// `input.command` after the leading wrappers (`cd <dir> &&`, `unset ...;`,
/// `VAR=value`, `timeout N`, `rtk`) - at most 4 words, cut at the first
/// token that starts a flag, quote, path, expansion or number. For any
/// other tool, the tool name. `None` when no key survives.
fn command_key(tool: &str, input: &Value) -> Option<String> {
    let raw = if tool == "Bash" {
        input.get("command").and_then(Value::as_str)?
    } else {
        return Some(tool.to_string());
    };
    let mut rest = raw.trim();
    loop {
        let prev = rest;
        if rest.starts_with("cd ") || rest.starts_with("unset ") {
            if let Some((_, after)) = rest.split_once("&&").or_else(|| rest.split_once(';')) {
                rest = after.trim();
            }
        }
        let mut it = rest.splitn(2, char::is_whitespace);
        let first = it.next().unwrap_or("");
        let tail = it.next().unwrap_or("");
        if first == "rtk" {
            rest = tail.trim();
        } else if first == "timeout" {
            let mut t2 = tail.splitn(2, char::is_whitespace);
            let _duration = t2.next();
            rest = t2.next().map(str::trim).unwrap_or("");
        } else if first.contains('=') && !first.starts_with('-') {
            let head_ok = first
                .chars()
                .take_while(|&c| c != '=')
                .all(|c| c.is_ascii_alphanumeric() || c == '_');
            if head_ok && !tail.is_empty() {
                rest = tail.trim();
            }
        }
        if rest == prev {
            break;
        }
    }
    let mut words: Vec<&str> = rest
        .split_whitespace()
        .take_while(|w| {
            w.chars().next().is_some_and(|c| {
                !(c == '-' || c == '"' || c == '\'' || c == '/' || c == '$' || c.is_ascii_digit())
            })
        })
        .take(4)
        .collect();
    // `fno mail <command>` is a word shorter than a nested group, so its
    // fourth word is the recipient, except under `fno mail admin`.
    if matches!(words.as_slice(), ["fno", "mail", third, _] if *third != "admin") {
        words.truncate(3);
    }
    if words.is_empty() {
        None
    } else if is_help_call(raw) {
        Some(format!("{} --help", words.join(" ")))
    } else {
        Some(words.join(" "))
    }
}

/// The codex call's command key: the quoted `cmd:"..."`/`command:"..."`
/// span when the call text names one, else the JSON `cmd`/`command` field.
/// Codex call text is often a JS expression, so the quote scan runs first.
fn codex_command_key(call: &str) -> Option<String> {
    let span = |key: &str| -> Option<String> {
        let pat = format!("{key}:\"");
        let start = call.find(&pat)? + pat.len();
        let mut out = String::new();
        let mut chars = call[start..].chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => {
                    if let Some(esc) = chars.next() {
                        out.push('\\');
                        out.push(esc);
                    }
                }
                '"' => break,
                _ => out.push(c),
            }
        }
        Some(out)
    };
    let json_field = || {
        serde_json::from_str::<Value>(call).ok().and_then(|v| {
            v.get("cmd")
                .or_else(|| v.get("command"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
    };
    span("cmd").or_else(|| span("command")).or_else(json_field)
}

/// One open call recorded for its result: replace on a repeated id, evict
/// oldest past the cap. Empty or None keys record nothing.
fn push_tool_cmd(st: &mut SessionState, id: &str, key: Option<String>) {
    let Some(key) = key else { return };
    if let Some(slot) = st.tool_cmds.iter_mut().find(|(sid, _)| sid == id) {
        slot.1 = key;
        return;
    }
    st.tool_cmds.push((id.to_string(), key));
    while st.tool_cmds.len() > TOOL_CMD_CAP {
        st.tool_cmds.remove(0);
    }
}

fn pop_tool_cmd(st: &mut SessionState, id: &str) -> Option<String> {
    st.tool_cmds
        .iter()
        .position(|(sid, _)| sid == id)
        .map(|pos| st.tool_cmds.remove(pos).1)
}

/// The codex pairing twin of the tool-cmd map: by call_id, else the newest
/// entry (newest unanswered call when an output row carries no id).
fn push_codex_call(st: &mut SessionState, call_id: Option<&str>, key: Option<String>) {
    let Some(key) = key else { return };
    let id = call_id.map(str::to_string);
    if let Some(slot) = st.codex_calls.iter_mut().find(|(sid, _)| match (sid, &id) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }) {
        slot.1 = key;
        return;
    }
    st.codex_calls.push((id, key));
    while st.codex_calls.len() > TOOL_CMD_CAP {
        st.codex_calls.remove(0);
    }
}

fn pop_codex_call(st: &mut SessionState, call_id: Option<&str>) -> Option<String> {
    let pos = match call_id {
        Some(id) => st
            .codex_calls
            .iter()
            .position(|(sid, _)| sid.as_deref() == Some(id)),
        None => st.codex_calls.len().checked_sub(1),
    };
    pos.map(|pos| st.codex_calls.remove(pos).1)
}

/// A single `--help` command prints usage on purpose: never a refusal, even
/// when its exit status or flag is missing from the transcript. A pipe is
/// still one command. A `;`, `&&`, `||` or newline joins a second command
/// whose refusal this call must not hide.
fn is_help_call(cmd: &str) -> bool {
    if cmd.contains([';', '\n']) || cmd.contains("&&") || cmd.contains("||") {
        return false;
    }
    cmd.split_whitespace()
        .any(|w| matches!(w.trim_matches(|c| c == '"' || c == '\''), "--help"))
}

/// `fno agent spawn` inside a codex shell call names a child session.
fn collect_codex_call(st: &mut SessionState, call: &str) {
    if let Some((_, tail)) = call.split_once("fno agent spawn") {
        let name = tail
            .split_once("--name")
            .and_then(|(_, n)| n.split_whitespace().next())
            .map(|n| n.trim_matches(|c| c == '"' || c == '\'' || c == '\\'))
            .unwrap_or("spawned");
        push_capped(&mut st.subagents, name.to_string());
    }
    if let Some(reference) = call
        .split_whitespace()
        .find_map(|w| skill_reference(w.trim_matches(|c| c == '"' || c == '\'' || c == '\\')))
    {
        push_capped(&mut st.references, reference);
    }
}

fn text_blocks(content: Option<&Vec<Value>>) -> String {
    content
        .map(|blocks| {
            blocks
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default()
}

/// Assistant prose of one raw row, per harness shape; empty otherwise.
fn assistant_text(obj: &Value, harness: &str) -> String {
    match harness {
        "claude" if obj.get("type").and_then(Value::as_str) == Some("assistant") => {
            text_blocks(obj.pointer("/message/content").and_then(Value::as_array))
        }
        "codex" => {
            let p = obj.get("payload");
            let field = |k: &str| p.and_then(|p| p.get(k)).and_then(Value::as_str);
            if field("type") == Some("message") && field("role") == Some("assistant") {
                crate::lead_hygiene::message_text(
                    p.and_then(|p| p.get("content")).unwrap_or(&Value::Null),
                )
            } else {
                String::new()
            }
        }
        "footnote" if obj.get("type").and_then(Value::as_str) == Some("model_response") => {
            text_blocks(obj.pointer("/data/content").and_then(Value::as_array))
        }
        "pi" if obj.pointer("/message/role").and_then(Value::as_str) == Some("assistant") => {
            text_blocks(obj.pointer("/message/content").and_then(Value::as_array))
        }
        _ => String::new(),
    }
}

// ---------------------------------------------------------------------- the scan

/// One scan's outputs: the rows to append and the typed turns to tally.
#[derive(Default)]
struct ScanOut {
    rows: Vec<(String, Value)>,
    typed: Tally,
    seat_typed: Tally,
}

/// The tally key: UTC day, harness, model. An unmeasured model keeps its own
/// bucket and is never folded into a named one.
fn tally_key(ts: Option<f64>, harness: &str, model: &Reading) -> Option<String> {
    let day = chrono::DateTime::from_timestamp(ts? as i64, 0)?.format("%Y-%m-%d");
    let model = model.value.as_deref().unwrap_or("unmeasured");
    Some(format!("{day}|{harness}|{model}"))
}

/// Codex writes refusals as `function_call_output` payload rows with no
/// structural `is_error` flag: `is_refused`'s header check decides, and the
/// same non-timeout gate as the claude exit-code arm admits the row. The
/// command comes from the paired call via the codex call map.
fn scan_codex_output(
    st: &mut SessionState,
    obj: &Value,
    ctx: &PassCtx,
    ts: Option<f64>,
    out: &mut ScanOut,
) {
    let Some(p) = obj.get("payload") else {
        return;
    };
    if !matches!(
        p.get("type").and_then(Value::as_str),
        Some("function_call_output") | Some("custom_tool_call_output")
    ) {
        return;
    }
    let text = crate::session_activity::codex_output_text(p);
    if !crate::refusal_rate::is_refused(&text, None) {
        return;
    }
    let cid = p.get("call_id").and_then(Value::as_str);
    let cmd = pop_codex_call(st, cid);
    if cmd.as_deref().is_some_and(is_help_call) {
        return;
    }
    let Some(bucket) = crate::refusal_rate::buckets_of(&text).find(|b| *b != "timeout") else {
        return;
    };
    // A pipe (`fno x | tail`) exits 0 after a real refusal, so a clean exit
    // clears only the usage text a successful call prints.
    if bucket == "usage_error" && crate::session_activity::codex_output_exited_clean(&text) {
        return;
    }
    let line = crate::refusal_rate::bucket_line(&text, bucket);
    let mut counts = ScrubCounts::default();
    let (reason, _) = scrub_quote(&line, &mut counts);
    let turn = cid
        .map(str::to_string)
        .unwrap_or_else(|| format!("L{}", st.line));
    let mut extra = json!({
        "reason": reason,
        "refusal_class": "command_failed",
        "refusal_bucket": bucket,
        "signature": crate::refusal_rate::refusal_signature(&text),
    });
    if let Some(cmd) = cmd {
        if let Some(map) = extra.as_object_mut() {
            map.insert("command".to_string(), json!(cmd));
        }
    }
    out.rows.push(build_row(
        st,
        ctx,
        ts,
        Detected {
            id_turn: turn.clone(),
            id_kind: "machine_refused",
            corrected_by: "machine",
            kind: "refused",
            quote: &line,
            extra,
        },
        &turn,
    ));
}

/// A tool result's refusal class: a user refusal is a reject, a gate refusal
/// is a machine row. The guard's first line is the row's reason.
fn scan_tool_results(
    st: &mut SessionState,
    obj: &Value,
    ctx: &PassCtx,
    ts: Option<f64>,
    out: &mut ScanOut,
) -> bool {
    let Some(blocks) = obj.pointer("/message/content").and_then(Value::as_array) else {
        return false;
    };
    let mut any = false;
    for block in blocks {
        if block.get("type").and_then(Value::as_str) != Some("tool_result") {
            continue;
        }
        any = true;
        if !crate::provenance::json_truthy(block.get("is_error")) {
            continue;
        }
        let id = block
            .get("tool_use_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let output = match block.get("content") {
            Some(Value::String(s)) => s.clone(),
            Some(c) => crate::lead_hygiene::message_text(c),
            None => String::new(),
        };
        let cmd = pop_tool_cmd(st, id);
        match crate::session_activity::error_class(&output) {
            "user_rejected" if st.turn_open && !st.reacted => {
                st.reacted = true;
                out.rows.push(build_row(
                    st,
                    ctx,
                    ts,
                    Detected {
                        id_turn: format!("{id}:rejected"),
                        id_kind: "reaction",
                        corrected_by: "user",
                        kind: "reject",
                        quote: output.lines().next().unwrap_or(""),
                        extra: json!({"after_question": st.ended_question}),
                    },
                    id,
                ));
            }
            class @ ("hook_blocked" | "permission_denied") => {
                let first = output.lines().next().unwrap_or("");
                let mut counts = ScrubCounts::default();
                let (reason, _) = scrub_quote(first, &mut counts);
                let bucket = if class == "hook_blocked" {
                    "hook"
                } else {
                    "permission"
                };
                let mut extra = json!({
                    "reason": reason,
                    "refusal_class": class,
                    "refusal_bucket": bucket,
                    "signature": crate::refusal_rate::refusal_signature(&output),
                });
                if let Some(cmd) = cmd {
                    if let Some(map) = extra.as_object_mut() {
                        map.insert("command".to_string(), json!(cmd));
                    }
                }
                out.rows.push(build_row(
                    st,
                    ctx,
                    ts,
                    Detected {
                        id_turn: id.to_string(),
                        id_kind: "machine_refused",
                        corrected_by: "machine",
                        kind: "refused",
                        quote: first,
                        extra,
                    },
                    id,
                ));
            }
            class @ ("command_failed" | "tool_use_error") => {
                let bucket = crate::refusal_rate::buckets_of(&output)
                    .find(|b| *b != "timeout")
                    .filter(|_| !cmd.as_deref().is_some_and(is_help_call));
                if let Some(bucket) = bucket {
                    let line = crate::refusal_rate::bucket_line(&output, bucket);
                    let mut counts = ScrubCounts::default();
                    let (reason, _) = scrub_quote(&line, &mut counts);
                    let mut extra = json!({
                        "reason": reason,
                        "refusal_class": class,
                        "refusal_bucket": bucket,
                        "signature": crate::refusal_rate::refusal_signature(&output),
                    });
                    if let Some(cmd) = cmd {
                        if let Some(map) = extra.as_object_mut() {
                            map.insert("command".to_string(), json!(cmd));
                        }
                    }
                    out.rows.push(build_row(
                        st,
                        ctx,
                        ts,
                        Detected {
                            id_turn: id.to_string(),
                            id_kind: "machine_refused",
                            corrected_by: "machine",
                            kind: "refused",
                            quote: &line,
                            extra,
                        },
                        id,
                    ));
                }
            }
            _ => {}
        }
    }
    any
}

/// The corrector's readings on an agent row. A served reading from the
/// `<fno_mail>` tag when it names them, else from the sender's session: its
/// registry row, then its transcript. The sender is the bus join's session,
/// else the one the delivered header's `fmail-` id names in the chats store.
/// Otherwise unmeasured.
fn corrector_facts(text: &str, sender: Option<&str>, ts: &str) -> Value {
    let attr = |name: &str| -> Option<String> {
        let (_, tag) = text.split_once("<fno_mail")?;
        let (tag, _) = tag.split_once('>')?;
        let (_, tail) = tag.split_once(&format!("{name}=\""))?;
        tail.split_once('"').map(|(v, _)| v.to_string())
    };
    let session = sender
        .map(str::to_string)
        .or_else(|| header_fmail_id(text).and_then(|id| crate::chats::message_from_session(&id)));
    let (joined_model, joined_harness) = session.as_deref().map_or((None, None), sender_readings);
    let reading = |value: Option<String>, joined: Option<(String, &'static str)>, what: &str| match (
        value, joined,
    ) {
        (Some(v), _) => Reading::with_basis(v, Some(ts.to_string()), "mail_tag"),
        (None, Some((v, basis))) => Reading::with_basis(v, Some(ts.to_string()), basis),
        (None, None) => Reading::unmeasured(&format!("the mail tag names no {what}")),
    };
    json!({
        "corrected_by_session": session,
        "corrected_by_model": reading(attr("model"), joined_model, "model").to_json(),
        "corrected_by_harness": reading(attr("harness"), joined_harness, "harness").to_json(),
        "verified": false,
    })
}

/// The `fmail-` plus 12 hex id in a delivered header: the first line only, so
/// an id the body quotes never names the sender.
fn header_fmail_id(text: &str) -> Option<String> {
    let header = text.trim_start().lines().next()?;
    let at = header.find("fmail-")?;
    let hex: String = header[at + 6..].chars().take(12).collect();
    (hex.len() == 12 && hex.chars().all(|c| c.is_ascii_hexdigit())).then(|| format!("fmail-{hex}"))
}

type Joined = Option<(String, &'static str)>;

/// A sender session's model and harness: the registry row's reading, else the
/// model its own transcript last answered as. Each carries its basis.
fn sender_readings(session: &str) -> (Joined, Joined) {
    let row = crate::state::try_load_registry(&crate::paths::AgentsHome::shared_registry_json())
        .ok()
        .flatten()
        .and_then(|reg| {
            reg.entries.into_iter().find(|e| {
                e.harness_session_id.as_deref() == Some(session)
                    || e.session_id.as_deref() == Some(session)
            })
        });
    let harness = row.as_ref().and_then(|e| e.harness.clone());
    let model = row
        .as_ref()
        .and_then(|e| e.model.clone())
        .map(|m| (m, "registry"))
        .or_else(|| {
            let seen = crate::backlog::session_cli::observe_model(harness.as_deref()?, session);
            if seen.pointer("/kind").and_then(Value::as_str) != Some("observed") {
                return None;
            }
            let model = seen.pointer("/model").and_then(Value::as_str)?;
            Some((model.to_string(), "transcript"))
        });
    (model, harness.map(|h| (h, "registry")))
}

/// One user-shaped row: classify, then close the assistant turn on a boundary.
#[allow(clippy::too_many_arguments)]
fn scan_user_turn(
    st: &mut SessionState,
    obj: &Value,
    uuid: &str,
    ts: Option<f64>,
    bus: &BusIndex,
    witness: &mut SubmitIndex,
    ctx: &PassCtx,
    out: &mut ScanOut,
) {
    let text = turn_text(obj);
    if text.trim().is_empty() {
        return;
    }
    let mut p = classify_turn(obj, bus, ctx.session);
    if ctx.subagent && p == Provenance::Unknown {
        // The dispatch prompt reads as typed; nobody typed it.
        return;
    }
    if p == Provenance::Unknown {
        let bound = ts
            .and_then(|t| witness.bind(ctx.session, (t * 1000.0) as i64))
            .is_some();
        if bound {
            p = Provenance::Operator;
        }
    }
    if p == Provenance::Harness(HarnessKind::CommandInvocation) {
        if let Some(skill) = command_skill(&text) {
            st.active_skill = Some(skill.clone());
            push_capped(&mut st.skills, skill);
        }
    }
    let typed_shape = matches!(p, Provenance::Unknown | Provenance::Operator);
    let first = typed_shape && !st.first_user_seen;
    st.first_user_seen |= typed_shape;
    let seed = first && st.headless && p == Provenance::Unknown;
    let typed = p == Provenance::Operator || (p == Provenance::Unknown && !seed);
    let interrupt = p == Provenance::Harness(HarnessKind::InterruptMarker);
    let relay = matches!(
        p,
        Provenance::Relay(
            RelayKind::FnoMail
                | RelayKind::BusRow
                | RelayKind::NativePeer
                | RelayKind::CrossSession
        )
    );
    let boundary = typed
        || interrupt
        || seed
        || matches!(
            p,
            Provenance::Relay(_)
                | Provenance::Keepalive
                | Provenance::Harness(
                    HarnessKind::CommandInvocation
                        | HarnessKind::CompactionPreamble
                        | HarnessKind::StopHook
                        | HarnessKind::LoopWakeup
                )
        );
    if !boundary {
        return;
    }
    if typed {
        if let Some(key) = tally_key(ts, ctx.harness, &readings_now(st, ctx).model) {
            *out.typed.entry(key).or_default() += 1;
        }
        let seat = seat_of(st, ctx, "");
        if let Some(day) = ts.and_then(|t| chrono::DateTime::from_timestamp(t as i64, 0)) {
            let seat = seat.value.as_deref().unwrap_or("unmeasured");
            let key = format!("{}|{seat}", day.format("%Y-%m-%d"));
            *out.seat_typed.entry(key).or_default() += 1;
        }
    }
    if st.turn_open && !st.reacted {
        let detected = if interrupt {
            Some(Detected {
                id_turn: uuid.to_string(),
                id_kind: "reaction",
                corrected_by: "user",
                kind: "interrupt",
                quote: "[Request interrupted by user]",
                extra: json!({"after_question": st.ended_question}),
            })
        } else if typed {
            detect_user(&text, st.ended_question).map(|c| Detected {
                id_turn: uuid.to_string(),
                id_kind: "reaction",
                corrected_by: "user",
                kind: c.kind,
                quote: &text,
                extra: json!({
                    "after_question": c.after_question,
                    "typed": if p == Provenance::Operator { "witnessed" } else { "unwitnessed" },
                }),
            })
        } else if relay {
            detect_agent(&text).map(|c| {
                let sender = bus
                    .rows()
                    .iter()
                    .find(|r| {
                        r.to_session.as_deref() == Some(ctx.session) && text.contains(r.body.trim())
                    })
                    .and_then(|r| r.from_session.clone());
                let stamp = ts.and_then(rfc3339).unwrap_or_default();
                Detected {
                    id_turn: uuid.to_string(),
                    id_kind: "agent_mail",
                    corrected_by: "agent",
                    kind: c,
                    quote: crate::correction_detect::mail_body(&text),
                    extra: corrector_facts(&text, sender.as_deref(), &stamp),
                }
            })
        } else {
            None
        };
        if let Some(det) = detected {
            st.reacted = true;
            let row = build_row(st, ctx, ts, det, uuid);
            out.rows.push(row);
        }
    }
    st.turn_open = false;
    st.ended_question = false;
    st.reacted = false;
    if matches!(ctx.harness, "opencode" | "agy" | "pi") {
        // These renders drop the assistant's words: the next user row can only
        // read as a reply to whatever came between.
        st.turn_open = true;
    }
}

/// One parsed row of a transcript, already claude-shaped for the classifier.
#[allow(clippy::too_many_arguments)]
fn scan_row(
    st: &mut SessionState,
    obj: &Value,
    bus: &BusIndex,
    witness: &mut SubmitIndex,
    ctx: &PassCtx,
    out: &mut ScanOut,
) {
    st.line += 1;
    if !ctx.subagent && crate::provenance::json_truthy(obj.get("isSidechain")) {
        return;
    }
    st.readings.observe(obj);
    if st.cwd.is_none() {
        st.cwd = obj
            .get("cwd")
            .or_else(|| obj.pointer("/payload/cwd"))
            .or_else(|| obj.pointer("/data/cwd"))
            .and_then(Value::as_str)
            .map(str::to_string);
    }
    if let Some(branch) = obj.get("gitBranch").and_then(Value::as_str) {
        st.branch = Some(branch.to_string());
    }
    st.headless |= obj
        .get("entrypoint")
        .and_then(Value::as_str)
        .is_some_and(|e| e.starts_with("sdk"));
    if obj.get("type").and_then(Value::as_str) == Some("session_meta") {
        st.headless = obj
            .pointer("/payload/originator")
            .and_then(Value::as_str)
            .is_some_and(|o| o.contains("exec"));
    }
    let ts = turn_ts_epoch(obj);
    // The corpus's turn key: a claude uuid, else the line number.
    let uuid = obj
        .get("uuid")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("L{}", st.line));
    let text = assistant_text(obj, ctx.harness);
    if !text.trim().is_empty() {
        st.turn_open = true;
        st.reacted = false;
        st.ended_question = text.trim_end().ends_with('?');
    }
    if obj.get("type").and_then(Value::as_str) == Some("assistant") {
        let blocks = obj.pointer("/message/content").and_then(Value::as_array);
        for b in blocks.into_iter().flatten() {
            if b.get("type").and_then(Value::as_str) == Some("tool_use") {
                let tool = b.get("name").and_then(Value::as_str).unwrap_or("");
                let input = b.get("input").unwrap_or(&Value::Null);
                collect_tool_call(st, tool, input);
                if let Some(id) = b.get("id").and_then(Value::as_str) {
                    push_tool_cmd(st, id, command_key(tool, input));
                }
            }
        }
    }
    if ctx.harness.as_harness() == Harness::Codex {
        if let Some(call) = crate::transcript_activity::codex_row_call_text(obj) {
            collect_codex_call(st, &call);
            let cid = obj.pointer("/payload/call_id").and_then(Value::as_str);
            push_codex_call(st, cid, codex_command_key(&call));
        }
        scan_codex_output(st, obj, ctx, ts, out);
        if obj.pointer("/payload/type").and_then(Value::as_str) == Some("turn_aborted") {
            let marker = json!({"type": "user", "message": {"role": "user",
                "content": "[Request interrupted by user]"}});
            scan_user_turn(st, &marker, &uuid, ts, bus, witness, ctx, out);
            return;
        }
    }
    if ctx.harness == "footnote" && obj.get("type").and_then(Value::as_str) == Some("child_session")
    {
        let name = obj
            .pointer("/data/session_id")
            .and_then(Value::as_str)
            .unwrap_or("child");
        push_capped(&mut st.subagents, name.to_string());
    }
    if !is_user_turn(obj) {
        return;
    }
    if scan_tool_results(st, obj, ctx, ts, out) {
        return;
    }
    scan_user_turn(st, obj, &uuid, ts, bus, witness, ctx, out);
}

/// One raw line: pi folds its raw row into the readings and the assistant
/// side, then each row it renders runs the shared scan.
fn scan_line(
    st: &mut SessionState,
    line: &str,
    bus: &BusIndex,
    witness: &mut SubmitIndex,
    ctx: &PassCtx,
    out: &mut ScanOut,
) {
    let Ok(obj) = serde_json::from_str::<Value>(line) else {
        return;
    };
    if ctx.harness != "pi" {
        scan_row(st, &obj, bus, witness, ctx, out);
        return;
    }
    st.readings.observe(&obj);
    let text = assistant_text(&obj, "pi");
    if !text.trim().is_empty() {
        st.ended_question = text.trim_end().ends_with('?');
    }
    let was_question = st.ended_question;
    for rendered in crate::pi_transcript::render(line).lines() {
        if let Ok(row) = serde_json::from_str::<Value>(rendered) {
            st.ended_question = was_question;
            scan_row(st, &row, bus, witness, ctx, out);
        }
    }
}

// --------------------------------------------------------------------- the pass

fn append_rows(
    journal: &Path,
    rows: &[(String, Value)],
    receipt: &mut FoldReceipt,
) -> Result<(), String> {
    for (id, envelope) in rows {
        let line = envelope.to_string();
        match crate::event_store::append_envelope(journal, &line, Some(id)) {
            Ok(got) if got.inserted => receipt.rows_appended += 1,
            Ok(_) => {}
            // A replayed turn re-stamps its detect-time facts, so its envelope
            // differs from the stored one. The first write stands. Stopping
            // here would hold this file and every older file forever.
            Err(e) if e.to_string().contains("identity collision") => receipt.rows_replayed += 1,
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

fn merge_tally(into: &mut Tally, from: Tally) {
    for (k, v) in from {
        *into.entry(k).or_default() += v;
    }
}

fn load_cache(path: &Path, now_epoch: u64, receipt: &mut FoldReceipt) -> CacheFile {
    let fresh = CacheFile {
        version: 1,
        first_run_epoch: now_epoch,
        ..CacheFile::default()
    };
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return fresh,
        Err(e) => {
            receipt.cache_reset = Some(format!("unreadable: {e}"));
            return fresh;
        }
    };
    match serde_json::from_str::<CacheFile>(&text) {
        Ok(file) if file.version == 1 => file,
        Ok(file) => {
            receipt.cache_reset = Some(format!("version {} unsupported", file.version));
            fresh
        }
        Err(e) => {
            receipt.cache_reset = Some(format!("unparseable: {e}"));
            fresh
        }
    }
}

/// One append-only file from its cursor to the budget or the row cap. An
/// append failure leaves the prior cursor in place: the replay is idempotent.
#[allow(clippy::too_many_arguments)]
fn fold_file(
    file: &SessionFile,
    cur: &mut Cursor,
    state: &mut SessionState,
    budget: u64,
    row_cap: usize,
    bus: &BusIndex,
    witness: &mut SubmitIndex,
    ctx: &PassCtx,
    out: &mut ScanOut,
    bytes: &mut u64,
) -> bool {
    let Ok(mut f) = std::fs::File::open(&file.path) else {
        return false;
    };
    if f.seek(SeekFrom::Start(cur.offset)).is_err() {
        return false;
    }
    let mut reader = std::io::BufReader::new(&mut f);
    let mut buf = Vec::new();
    while *bytes < budget && out.rows.len() < row_cap {
        buf.clear();
        let Ok(n) = reader.read_until(b'\n', &mut buf) else {
            break;
        };
        // A trailing line with no newline waits for the next tick.
        if n == 0 || buf.last() != Some(&b'\n') {
            break;
        }
        let line = String::from_utf8_lossy(&buf);
        scan_line(state, line.trim_end(), bus, witness, ctx, out);
        cur.offset += n as u64;
        *bytes += n as u64;
    }
    true
}

/// A rendered source: re-read only when the store stamp moved, resume at the
/// offset into the render.
#[allow(clippy::too_many_arguments)]
fn fold_rendered(
    source: &dyn TranscriptSource,
    file: &SessionFile,
    cur: &mut Cursor,
    state: &mut SessionState,
    budget: u64,
    row_cap: usize,
    bus: &BusIndex,
    witness: &mut SubmitIndex,
    ctx: &PassCtx,
    out: &mut ScanOut,
    bytes: &mut u64,
) {
    let text = source.read(file);
    let tail = text.get(cur.offset as usize..).unwrap_or("");
    let mut done = true;
    for line in tail.split_inclusive('\n') {
        if *bytes >= budget || out.rows.len() >= row_cap {
            done = false;
            break;
        }
        scan_line(state, line.trim_end(), bus, witness, ctx, out);
        cur.offset += line.len() as u64;
        *bytes += line.len() as u64;
    }
    if done {
        cur.mtime = file.mtime;
    }
}

/// A subagent file the listing skipped still holds its cursor while it keeps
/// growing: an append bumps the file's mtime, never its directory's. Such a
/// file joins the pass, and a cursor whose file has gone quiet is dropped so
/// the cache file stays small. True when a cursor was dropped.
fn settle_subagent_cursors(
    cache: &mut CacheFile,
    sources: &[Box<dyn TranscriptSource>],
    listed: &mut Vec<(usize, SessionFile)>,
    now: u64,
) -> bool {
    let seen: std::collections::HashSet<String> = listed
        .iter()
        .map(|(_, f)| f.path.display().to_string())
        .collect();
    let claude = sources.iter().position(|s| s.harness() == "claude");
    let mut quiet = Vec::new();
    for key in cache.cursors.keys() {
        if !crate::provenance::is_subagent_path(key) || seen.contains(key) {
            continue;
        }
        let file = (|| {
            let meta = std::fs::metadata(key).ok()?;
            let mtime = meta
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_secs();
            let stem = Path::new(key).file_stem()?.to_str()?;
            (now.saturating_sub(mtime) <= QUIET_STATE_DROP_S).then(|| SessionFile {
                session_id: stem.to_string(),
                path: PathBuf::from(key),
                mtime,
                size: meta.len(),
            })
        })();
        match (file, claude) {
            (Some(file), Some(i)) => listed.push((i, file)),
            _ => quiet.push(key.clone()),
        }
    }
    for key in &quiet {
        cache.cursors.remove(key);
    }
    !quiet.is_empty()
}

/// One pass. Holds the cursor lock for the whole read-modify-write: a held
/// lock skips the tick at once and writes nothing.
pub(crate) fn fold_once(mut inputs: FoldInputs) -> FoldReceipt {
    let mut receipt = FoldReceipt::default();
    if let Some(parent) = inputs.cache.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let Ok(_guard) = FileLock::try_acquire(&lock_path(&inputs.cache)) else {
        receipt.skipped = true;
        return receipt;
    };
    let mut cache = load_cache(&inputs.cache, inputs.now_epoch, &mut receipt);
    let first_run = cache.first_run_epoch;
    let mut listed: Vec<(usize, SessionFile)> = Vec::new();
    for (i, source) in inputs.sources.iter().enumerate() {
        listed.extend(source.sessions(0).into_iter().map(|f| (i, f)));
    }
    let pruned =
        settle_subagent_cursors(&mut cache, &inputs.sources, &mut listed, inputs.now_epoch);
    listed.sort_by(|a, b| b.1.mtime.cmp(&a.1.mtime));
    receipt.listed_files = listed.len() as u64;
    let mut changed = receipt.cache_reset.is_some() || pruned;
    let mut bytes = 0u64;
    for (i, file) in &listed {
        let source = inputs.sources[*i].as_ref();
        let harness = source.harness();
        let rendered = matches!(harness, "opencode" | "agy");
        let key = file.path.display().to_string();
        // Nothing to read in a file already at its end: no head sample, no
        // clone. With the corpus listed every tick, this is the common path.
        if let Some(c) = cache.cursors.get_mut(&key) {
            let idle = if rendered {
                c.mtime == file.mtime
            } else {
                c.offset == file.size
            };
            if idle {
                let quiet = inputs.now_epoch.saturating_sub(file.mtime) > QUIET_STATE_DROP_S;
                if quiet && c.state.take().is_some() {
                    changed = true;
                }
                continue;
            }
        }
        // A spent tick leaves the file for later: an unread file gets no
        // cursor, because a cursor is only worth its bytes once it has moved.
        if bytes >= inputs.budget || receipt.rows_capped {
            receipt.pending_files += 1;
            continue;
        }
        let mut cur = match cache.cursors.get(&key) {
            Some(c) if rendered => c.clone(),
            Some(c) => {
                let sampled = head_sample(&file.path, c.head_len);
                if file.size < c.offset || sampled.as_deref() != Some(c.head.as_str()) {
                    // A replaced file restarts from its current end, so old
                    // content is never counted twice.
                    receipt.replaced += 1;
                    let mut replaced = c.clone();
                    replaced.offset = file.size;
                    replaced.head = sampled.unwrap_or_default();
                    replaced
                } else {
                    c.clone()
                }
            }
            None => {
                let head_len = file.size.min(HEAD_SAMPLE_BYTES);
                let head = if rendered {
                    String::new()
                } else {
                    let Some(head) = head_sample(&file.path, head_len) else {
                        receipt.unread_files += 1;
                        continue;
                    };
                    head
                };
                Cursor {
                    offset: 0,
                    mtime: 0,
                    head,
                    head_len,
                    line: 0,
                    state: None,
                }
            }
        };
        let fixed = (harness.as_harness() == Harness::Opencode)
            .then(|| {
                let display = file.path.to_string_lossy().into_owned();
                display.rsplit_once('#').map(|(db, sid)| {
                    crate::correction_readings::opencode_readings(Path::new(db), sid)
                })
            })
            .flatten();
        let ctx = PassCtx {
            harness,
            session: &file.session_id,
            source_file: key.clone(),
            first_run,
            now_epoch: inputs.now_epoch,
            detect: &inputs.detect,
            fixed_readings: fixed.as_ref(),
            subagent: crate::provenance::is_subagent_path(&key),
        };
        let mut state = cur
            .state
            .take()
            .unwrap_or_else(|| SessionState::new(harness));
        state.line = cur.line;
        let mut out = ScanOut::default();
        let room = inputs
            .row_cap
            .saturating_sub(receipt.rows_appended as usize);
        if rendered {
            fold_rendered(
                source,
                file,
                &mut cur,
                &mut state,
                inputs.budget,
                room,
                &inputs.bus,
                &mut inputs.witness,
                &ctx,
                &mut out,
                &mut bytes,
            );
        } else if !fold_file(
            file,
            &mut cur,
            &mut state,
            inputs.budget,
            room,
            &inputs.bus,
            &mut inputs.witness,
            &ctx,
            &mut out,
            &mut bytes,
        ) {
            receipt.unread_files += 1;
        }
        // The cursor advances only once its rows are stored: a failed append
        // replays this tail next tick, and the store ignores what already landed.
        if let Err(e) = append_rows(&inputs.journal, &out.rows, &mut receipt) {
            receipt.append_error = Some(e);
            break;
        }
        cur.line = state.line;
        cur.state = Some(state);
        merge_tally(&mut cache.typed_turns, out.typed);
        merge_tally(&mut cache.seat_turns, out.seat_typed);
        receipt.files_read += 1;
        receipt.rows_capped = receipt.rows_appended as usize >= inputs.row_cap;
        let unfinished = if rendered {
            cur.mtime != file.mtime
        } else {
            cur.offset < file.size
        };
        if unfinished {
            receipt.pending_files += 1;
        }
        cache.cursors.insert(key, cur);
        changed = true;
    }
    receipt.bytes_read = bytes;
    if changed {
        let body = serde_json::to_string(&cache).unwrap_or_else(|_| "{}".to_string());
        let _ = crate::rundown::write_atomic(&inputs.cache, &body);
    }
    receipt
}

// ----------------------------------------------------------------------- the arm

/// The global store's journal path; `events.jsonl` routes to `db/events.db`.
fn global_journal(home: &AgentsHome) -> Option<PathBuf> {
    home.root().parent().map(|p| p.join("events.jsonl"))
}

/// Every harness, read through its own source. A store that is absent lists
/// nothing, so a machine without a harness costs one failed directory read.
fn all_sources() -> Vec<Box<dyn TranscriptSource>> {
    let (summaries_db, history, conversations_dir) = crate::agy_transcript::agy_stores();
    vec![
        Box::new(ClaudeSource {
            projects_dir: crate::claude_drive::claude_projects_dir(),
            roots: None,
        }),
        Box::new(crate::provenance::ClaudeSubagentSource {
            projects_dir: crate::claude_drive::claude_projects_dir(),
            max_age_days: QUIET_STATE_DROP_S / 86_400,
        }),
        Box::new(CodexSource {
            sessions_dir: None,
            roots: None,
        }),
        Box::new(crate::pi_transcript::PiSource {
            sessions_dir: None,
            roots: None,
            omp: false,
        }),
        Box::new(crate::pi_transcript::PiSource {
            sessions_dir: None,
            roots: None,
            omp: true,
        }),
        Box::new(crate::opencode_transcript::OpencodeSource {
            dbs: crate::opencode_transcript::opencode_stores(),
            roots: None,
        }),
        Box::new(crate::agy_transcript::AgySource {
            summaries_db,
            history,
            conversations_dir,
            roots: None,
        }),
        Box::new(crate::footnote_harness::source::FootnoteSource {
            sessions_root: crate::footnote_harness::transcript::sessions_root(),
            roots: None,
        }),
    ]
}

/// One pass into a chosen directory, for a precision sample: real transcripts,
/// a separate store and cursor file, and the live store untouched.
pub(crate) fn sample_pass(dir: &Path, budget_mib: u64, rows: usize) -> FoldReceipt {
    let home = AgentsHome::from_env();
    let fno_dir = home
        .root()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from(".fno"));
    fold_once(FoldInputs {
        cache: dir.join("cursors.json"),
        journal: dir.join("events.jsonl"),
        sources: all_sources(),
        bus: BusIndex::load(&crate::mail_paths::bus_log_path(&fno_dir)),
        witness: SubmitIndex::load(&home.events_jsonl()),
        detect: load_detect_facts(&home),
        now_epoch: chrono::Utc::now().timestamp().max(0) as u64,
        budget: budget_mib * 1024 * 1024,
        row_cap: rows,
    })
}

/// The cache path under the state root, and the tally the report reads.
pub(crate) fn cache_path(state_dir: &Path) -> PathBuf {
    crate::state_layout::place_in(state_dir, "corrections", "cursors.json")
}

/// The cursor file the pass rewrites: the cache home, seeded from a legacy
/// copy. [`cache_path`] is the read side.
pub(crate) fn write_path(state_dir: &Path) -> PathBuf {
    crate::state_layout::adopt(state_dir, "corrections", "cursors.json")
}

fn run_pass(home: &AgentsHome) -> Option<FoldReceipt> {
    let journal = global_journal(home)?;
    let fno_dir = home.root().parent()?.to_path_buf();
    let inputs = FoldInputs {
        cache: write_path(&fno_dir),
        journal,
        sources: all_sources(),
        bus: BusIndex::load(&crate::mail_paths::bus_log_path(&fno_dir)),
        witness: SubmitIndex::load(&home.events_jsonl()),
        detect: load_detect_facts(home),
        now_epoch: chrono::Utc::now().timestamp().max(0) as u64,
        budget: TICK_READ_BUDGET,
        row_cap: MAX_ROWS_PER_TICK,
    };
    Some(fold_once(inputs))
}

/// The outcome pass, at most hourly, on the fold's own off-loop thread.
fn run_outcome_pass(home: &AgentsHome) {
    let Some(journal) = global_journal(home) else {
        return;
    };
    let Some(fno_dir) = home.root().parent() else {
        return;
    };
    let graph = crate::backlog::settings::graph_path();
    let rows = crate::graph_store::read_rows(&graph).unwrap_or_default();
    let merges = crate::correction_outcome::node_merges(&rows);
    let bus = BusIndex::load(&crate::mail_paths::bus_log_path(fno_dir));
    let now = chrono::Utc::now().timestamp();
    if let Err(error) = crate::correction_outcome::outcome_pass(&journal, &bus, &merges, now) {
        eprintln!("correction outcome: append failed: {error}");
    }
    let roster = load_detect_facts(home).roster;
    if let Err(error) = crate::correction_seat::seat_pass(&journal, &roster, now) {
        eprintln!("correction seat: append failed: {error}");
    }
}

#[derive(Default)]
pub struct Arm {
    last_tick: Mutex<Option<Instant>>,
    last_outcome: Arc<Mutex<Option<Instant>>>,
    in_flight: Arc<AtomicBool>,
}

/// The fleet tick's entry: a 60 s floor, one pass in flight, off the core loop.
pub fn maybe_tick(arm: &Arm, home: AgentsHome, _allowed: crate::own_conversations::Allowed) {
    {
        let mut last = arm.last_tick.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < Duration::from_secs(TICK_INTERVAL_S))
            || arm.in_flight.swap(true, Ordering::SeqCst)
        {
            return;
        }
        *last = Some(Instant::now());
    }
    let flag = Arc::clone(&arm.in_flight);
    let last_outcome = Arc::clone(&arm.last_outcome);
    tokio::task::spawn_blocking(move || {
        let _gate = crate::runtime::arm_pass::Gate::new(
            flag,
            "correction_fold",
            Duration::from_secs(TICK_INTERVAL_S),
        );
        if let Some(receipt) = run_pass(&home) {
            if let Some(error) = receipt.append_error {
                eprintln!("correction fold: append failed: {error}");
            }
        }
        let due = {
            let mut last = last_outcome.lock().unwrap_or_else(|e| e.into_inner());
            let due = last.is_none_or(|t| t.elapsed() >= Duration::from_secs(OUTCOME_INTERVAL_S));
            if due {
                *last = Some(Instant::now());
            }
            due
        };
        if due {
            run_outcome_pass(&home);
        }
    });
}

#[cfg(test)]
#[path = "correction_fold_tests.rs"]
mod tests;
