//! Native `fno do pr merge`: the argv flow from parse through the merge lock
//! and the authorized-merge decide/effect passes.
//!
//! Staged port. The incarnation fence is a silent no-op at this stage (it
//! lands with the fence stage; absence fails open exactly like a crashed
//! check does on the Python leg). The coverage pre-read and the gh-backed
//! status publish stay Python-side until the follow-ups stage, so the covered
//! head this flow pins is the empty string end to end. A confirmed merge
//! closes its nodes here through `fno backlog reconcile --pr-number`. The
//! rest of the merged-branch cleanup (note fetch, graph sync) is not ported.
//!
//! The flow is transport-only: every merge-permission decision lives in
//! `authorized_merge.rs`, reached through the same `authorized-merge` command
//! hop the terminal arm uses, so this command and the terminal arm cannot
//! disagree about who may merge.

use serde_json::{json, Map, Value};
use std::fs;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CLOSE_LEG_TIMEOUT: Duration = Duration::from_secs(120);
const MERGE_LOCK_WAIT_S: u64 = 120;
const MERGE_LOCK_POLL_S: u64 = 5;
const BIN_MISSING: &str =
    "the fno-agent binary was not found; reinstall fno, run `fno update --rust`, or set FNO_AGENT_BIN";

/// The merge-path fno-child wall bound: `bounds.merge_gh_read_secs` (the
/// one key the pr-worktree resolve and every merge consult shares), so a
/// stalled shim is tuned in one place instead of a hardcoded 30s.
fn command_timeout(cwd: &Path) -> Duration {
    Duration::from_secs(crate::agents_config::merge_gh_read_secs(cwd))
}

/// A `--gh-read-secs` flag reaches the hop children, which are separate
/// processes, through the env knob they already read. No flag adds nothing.
fn read_secs_env() -> Option<(&'static str, String)> {
    match crate::agents_config::merge_gh_read_flag() {
        0 => None,
        secs => Some(("FNO_MERGE_GH_READ_SECS", secs.to_string())),
    }
}

/// Clears the flow's `--gh-read-secs` on every return, so a daemon that runs
/// the flow in-process never bounds later reads with a finished flow's flag.
struct ClearReadFlag;

impl Drop for ClearReadFlag {
    fn drop(&mut self) {
        crate::agents_config::set_merge_gh_read_flag(0);
    }
}

/// Clears the flow's `--flow-ceiling-secs` on every return, same contract
/// as [`ClearReadFlag`].
struct ClearCeilingFlag;

impl Drop for ClearCeilingFlag {
    fn drop(&mut self) {
        crate::agents_config::set_merge_flow_ceiling_flag(0);
    }
}

/// One merge flow's wall ceiling. The pre-effect stage boundaries check it:
/// past the ceiling the flow trips held, naming the stage it was about to
/// enter and the elapsed wall. An effect hop already dispatched keeps its
/// own budget; if the ceiling spends mid-effect, the flow reports the fact
/// beside the effect's real outcome ([`FlowCeiling::honesty_note`]).
struct FlowCeiling {
    start: std::time::Instant,
    secs: u64,
    excluded: Duration,
    stages: Vec<(&'static str, Duration)>,
}

impl FlowCeiling {
    fn start(secs: u64) -> Self {
        FlowCeiling {
            start: std::time::Instant::now(),
            secs,
            excluded: Duration::ZERO,
            stages: Vec::new(),
        }
    }

    fn record(&mut self, name: &'static str, elapsed: Duration) {
        self.stages.push((name, elapsed));
    }

    fn record_work(&mut self, name: &'static str, elapsed: Duration, excluded_before: Duration) {
        self.record(
            name,
            elapsed.saturating_sub(self.excluded.saturating_sub(excluded_before)),
        );
    }

    fn stage_times(&self) -> String {
        self.stages
            .iter()
            .map(|(name, elapsed)| format!("{name}: {:.3}s", elapsed.as_secs_f64()))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn elapsed_s(&self) -> u64 {
        self.start.elapsed().saturating_sub(self.excluded).as_secs()
    }

    fn spent(&self) -> bool {
        self.elapsed_s() >= self.secs
    }

    /// The held reason when the ceiling is spent before `stage`, else None.
    fn tripped(&self, stage: &str) -> Option<String> {
        let elapsed = self.elapsed_s();
        (elapsed >= self.secs).then(|| {
            format!(
                "merge flow ceiling ({}s) fired before {stage} after {elapsed}s; finished stages: {}",
                self.secs, self.stage_times()
            )
        })
    }

    /// The wall a hop may still spend: its own budget, never past the
    /// ceiling's remaining wall.
    fn clamp(&self, hop: Duration) -> Duration {
        hop.min(
            Duration::from_secs(self.secs)
                .saturating_sub(self.start.elapsed().saturating_sub(self.excluded)),
        )
    }

    /// The stderr fact for a ceiling that spent while the effect hop ran:
    /// the flow reports it before the effect's real outcome.
    fn honesty_note(&self) -> Option<String> {
        self.spent().then(|| {
            format!(
                "merge flow ceiling ({}s) fired while the effect hop ran; reporting its real outcome; finished stages: {}",
                self.secs, self.stage_times()
            )
        })
    }
}

/// A ceiling trip: the held receipt naming the ceiling, the live stage and
/// the elapsed wall, plus the JSON line; exit 2.
fn emit_ceiling_trip(flow: &mut FlowResult, pr: i64, reason: &str) -> i32 {
    emit(flow, pr, "held", reason, "none", true, None);
    2
}

/// One flow's collected output: every stdout/stderr line in write order, the
/// final receipt, and the authorized receipt's observed head when one rendered.
pub struct FlowResult {
    pub exit_code: i32,
    /// `(stderr?, line)` in write order; each line carries its own trailing
    /// newline so the operand door can replay the stream interleaving.
    pub lines: Vec<(bool, String)>,
    pub receipt: Option<Value>,
    pub observed_head: Option<Value>,
    timing: Map<String, Value>,
    /// A live line sink the caller owns: `push` mirrors every emitted line to
    /// it as the flow produces it, so a run killed mid-flow leaves the lines
    /// it already produced on the caller's writer.
    sink: Option<Box<dyn FnMut(bool, &str)>>,
}

impl FlowResult {
    fn new() -> Self {
        Self {
            exit_code: 0,
            lines: Vec::new(),
            receipt: None,
            observed_head: None,
            timing: Map::new(),
            sink: None,
        }
    }

    /// Emits one line: to the live sink first, so a caller streaming output
    /// sees it before the flow returns, then into `lines` in write order.
    fn push(&mut self, line: (bool, String)) {
        if let Some(sink) = self.sink.as_mut() {
            sink(line.0, &line.1);
        }
        self.lines.push(line);
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CommandErr {
    message: String,
    returncode: Option<i32>,
}

struct MergeLockGuard {
    key: String,
    holder: String,
}

enum LockOutcome {
    Acquired(MergeLockGuard),
    Held(String),
}

struct Ask<'a> {
    approved: Option<bool>,
    source: &'a str,
    require_checks: bool,
    authority: &'a str,
    accept_flake: bool,
}

/// The `fno do pr merge` operand door. `args` is post-command: `["merge", ...argv]`.
pub(crate) fn run_operand(args: &[String]) -> i32 {
    let authority = std::env::var("FNO_MERGE_AUTHORITY").unwrap_or_else(|_| "manifest".to_string());
    match args.first().map(String::as_str) {
        Some("merge") => {
            let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            // The arm matched a first element, so `get(1..)` is always Some.
            let argv = args.get(1..).unwrap_or(&[]);
            // Lines stream to the terminal as the flow produces them, so a
            // run killed by the ceiling still leaves everything it printed.
            let flow = run_flow(
                argv,
                &cwd,
                &authority,
                300,
                Some(Box::new(|err, line: &str| {
                    if err {
                        eprint!("{line}");
                    } else {
                        print!("{line}");
                    }
                })),
            );
            flow.exit_code
        }
        Some("hold-check") => run_hold_check_operand(&args[1..]),
        // merge-result-check stays on its own command (`pr-merge-result-check`);
        // no operand door asks for it here.
        _ => {
            eprintln!(
                "fno-agent authorized-merge: not native yet; the Python leg still owns this command"
            );
            2
        }
    }
}

/// The dispatch-lane operation handler (`authorized-merge` with
/// `{"op": "merge", ...}`). The answer carries the flow receipt plus `exit`.
pub(crate) fn run_op(op: &str, payload: &Value) -> Result<Value, String> {
    match op {
        "merge" => {
            let argv: Vec<String> = payload
                .get("argv")
                .and_then(Value::as_array)
                .map(|rows| {
                    rows.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let authority = payload
                .get("authority")
                .and_then(Value::as_str)
                .unwrap_or("manifest");
            let cwd = payload
                .get("cwd")
                .and_then(Value::as_str)
                .map(PathBuf::from)
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            let mut flow = run_flow(&argv, &cwd, authority, 300, None);
            // A flow that returns before any emit leaves the caller's last
            // receipt untouched on the Python side; carry only `exit` here.
            let mut answer = match flow.receipt.take() {
                Some(Value::Object(map)) => map,
                _ => Map::new(),
            };
            answer.insert("exit".into(), json!(flow.exit_code));
            if let Some(v) = flow.observed_head.take() {
                answer.insert("observed_head".into(), v);
            }
            Ok(Value::Object(answer))
        }
        // The check-stage door: the status cache-key op and the seams probe
        // ride the payload form; the answer carries the door's streams and
        // exit, the same shape the spawned leaf answered.
        "hold-check" => {
            let pr = payload.get("pr").and_then(Value::as_i64).unwrap_or(0);
            let cwd = payload
                .get("cwd")
                .and_then(Value::as_str)
                .map(PathBuf::from)
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            let mut flow = hold_check_flow(pr, &cwd, false);
            let mut stdout = String::new();
            let mut stderr = String::new();
            for (err, line) in std::mem::take(&mut flow.lines) {
                if err {
                    stderr.push_str(&line);
                } else {
                    stdout.push_str(&line);
                }
            }
            Ok(json!({
                "exit": flow.exit_code,
                "stdout": stdout,
                "stderr": stderr,
            }))
        }
        other => Err(format!(
            "fno-agent authorized-merge: unsupported op {other}\n"
        )),
    }
}

// ---------------------------------------------------------------------------
// hold-check: the status and operator door over the shared dispatch-hold reader.
// ---------------------------------------------------------------------------

/// The `authorized-merge hold-check <pr> [--repo <path>]` operand door.
fn run_hold_check_operand(args: &[String]) -> i32 {
    let mut pr_raw: Option<&str> = None;
    let mut cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--repo" && i + 1 < args.len() {
            cwd = PathBuf::from(&args[i + 1]);
            i += 2;
        } else {
            pr_raw = Some(args[i].as_str());
            i += 1;
        }
    }
    let Some(raw) = pr_raw else {
        eprintln!("hold-check: pr number required\n");
        return 1;
    };
    let Ok(pr) = raw.parse::<i64>() else {
        eprintln!("hold-check: invalid pr number: {raw}\n");
        return 1;
    };
    let mut flow = hold_check_flow(pr, &cwd, true);
    if flow.exit_code == 0 {
        if let Some((blocker, repo)) = visual_hold(pr, &cwd) {
            let why = format!("{}: {}", blocker.code, blocker.detail);
            if crate::merge_gates::visual_holds_merge(&blocker.code) {
                hold_refusal(&mut flow, pr, &cwd, &repo, &why);
            } else {
                flow.push((true, format!("warn: {why}\n")));
            }
        }
        if let Some(why) = docs_hold(pr, &cwd) {
            flow.push((true, format!("warn: {why}\n")));
        }
    }
    for (err, line) in std::mem::take(&mut flow.lines) {
        if err {
            eprint!("{line}");
        } else {
            print!("{line}");
        }
    }
    flow.exit_code
}

/// The visual-approval gate for a raw merge: `Some(detail)` when the PR
/// touches the paint surface with no clear, or when the gate cannot answer.
/// The paint list is read first, so a disarmed project spends no GitHub call.
fn visual_hold(pr: i64, cwd: &Path) -> Option<(crate::authorized_merge::Blocker, String)> {
    let pr = u64::try_from(pr).ok()?;
    let reads = crate::merge_gates::ScopedReads::for_checkout(cwd);
    let facts = match reads.info(cwd, Some(pr)) {
        Ok(facts) => facts,
        Err(e) => {
            return Some((crate::authorized_merge::Blocker::unknown("visual_head_unknown", format!(
                "visual_approval: PR {pr} head is unreadable ({e}), so the visual-approval gate cannot answer"
            )), crate::finalize::repo_identity_from_git_remote(cwd).unwrap_or_default()))
        }
    };
    crate::merge_gates::visual_approval_blocker(&reads, cwd, pr, &facts.head_sha).map(|b| {
        (
            b,
            crate::merge_grant::qualified_repo_from_pr_url(&facts.url).unwrap_or_default(),
        )
    })
}

/// The docs gate for a raw merge: `Some(detail)` when the PR touched a user
/// surface with no `Docs:` line, or when the gate cannot answer. The surface
/// list is read first, so a disarmed project spends no GitHub call.
fn docs_hold(pr: i64, cwd: &Path) -> Option<String> {
    if crate::docs_gate::user_surface_paths(cwd).is_empty() {
        return None;
    }
    let pr = u64::try_from(pr).ok()?;
    let reads = crate::merge_gates::ScopedReads::for_checkout(cwd);
    let facts = match reads.info(cwd, Some(pr)) {
        Ok(facts) => facts,
        Err(e) => {
            return Some(format!(
            "docs_surface_unknown: PR {pr} facts unreadable ({e}), so the docs gate cannot answer"
        ))
        }
    };
    crate::docs_gate::docs_gate_blocker(&reads, cwd, &facts)
        .map(|b| format!("{}: {}", b.code, b.detail))
}

/// The operator report over the same local hold read the merge and hook use.
/// An unavailable read stays distinct from a declared hold in the receipt.
/// `disarm` is true only for the operator door: a status or cache-key read
/// refuses a held PR but never writes to GitHub's queue.
pub(crate) fn hold_check_flow(pr: i64, cwd: &Path, disarm: bool) -> FlowResult {
    hold_check_flow_on(pr, cwd, disarm, None)
}

/// [`hold_check_flow`] over the caller's own read of the PR, when it has one.
pub(crate) fn hold_check_flow_on(
    pr: i64,
    cwd: &Path,
    disarm: bool,
    held: Option<crate::authorized_merge::PrFacts>,
) -> FlowResult {
    let mut flow = FlowResult::new();
    if pr <= 0 {
        flow.push((true, "hold-check: PR number must be positive\n".into()));
        flow.exit_code = 1;
        return flow;
    }
    if crate::tracker::backend_name(None) != "graph" {
        hold_clear(&mut flow, pr);
        return flow;
    }
    let facts = || match held {
        Some(facts) => Ok(facts),
        None => {
            crate::merge_gates::ScopedReads::for_checkout(cwd).info(cwd, u64::try_from(pr).ok())
        }
    };
    let verdict = crate::gate_probes::dispatch_hold_with(cwd, facts, disarm);
    match verdict {
        crate::authorized_merge::ProbeOutcome::Clear => hold_clear(&mut flow, pr),
        crate::authorized_merge::ProbeOutcome::Refused(reason) => {
            flow.push((true, format!("{reason}\n")));
            flow.exit_code = 3;
        }
        crate::authorized_merge::ProbeOutcome::Inconclusive(reason) => {
            hold_unknown(&mut flow, pr, &reason)
        }
    }
    flow
}

fn hold_clear(flow: &mut FlowResult, pr: i64) {
    flow.receipt = Some(receipt_row(
        pr,
        "clear",
        "no plan dispatch hold",
        "none",
        None,
    ));
    flow.push((false, format!("PR {pr}: no plan dispatch hold\n")));
    flow.exit_code = 0;
}

/// A hold read that never answered: refuse this attempt (exit 3) but leave an
/// armed auto-merge alone. No verdict was read, so nothing justifies turning
/// off a merge a green PR already earned; the next gate read decides.
fn hold_unknown(flow: &mut FlowResult, pr: i64, why: &str) {
    flow.receipt = Some(receipt_row(pr, "unknown", why, "none", None));
    flow.push((
        true,
        format!("{why}; PR {pr} stays armed, retry the hold read\n"),
    ));
    flow.exit_code = 3;
}

/// A look refusal retains its queue disarm through the shared scoped owner.
fn hold_refusal(flow: &mut FlowResult, pr: i64, base: &Path, repo: &str, why: &str) {
    flow.receipt = Some(receipt_row(pr, "refused", why, "none", None));
    let note = u64::try_from(pr)
        .map(|pr| crate::merge_hold::disarm_automerge(base, pr, repo))
        .unwrap_or_else(|_| "not issued: PR number is invalid".into());
    flow.push((
        true,
        format!("hold: auto-merge disarm for PR {pr}: {note}\n"),
    ));
    flow.push((true, format!("{why}; refusing to assume unheld\n")));
    flow.exit_code = 3;
}

fn receipt_row(
    pr: i64,
    outcome: &str,
    reason: &str,
    strategy: &str,
    warnings: Option<&Value>,
) -> Value {
    let mut row = Map::new();
    row.insert("pr".into(), json!(pr));
    row.insert("outcome".into(), json!(outcome));
    row.insert("reason".into(), json!(reason));
    row.insert("strategy".into(), json!(strategy));
    row.insert("merge_door_build".into(), merge_door_build());
    if let Some(warnings) = warnings {
        row.insert("warnings".into(), warnings.clone());
    }
    Value::Object(row)
}

// The flow is one linear stage sequence ending in a single receipt; splitting
// it to fit the line cap would scatter the ceiling and sink state across
// helpers. Same treatment as do_merge's argument-count allow.
#[allow(clippy::too_many_lines)]
pub fn run_flow(
    argv: &[String],
    cwd: &Path,
    authority: &str,
    timeout_s: u64,
    sink: Option<Box<dyn FnMut(bool, &str)>>,
) -> FlowResult {
    let mut flow = FlowResult::new();
    flow.sink = sink;
    // First line, every outcome: what bytes ran this merge. A post-merge
    // anomaly once had no way to answer that about itself.
    flow.push((false, merge_door_build_line()));
    let mut repo = cwd.to_path_buf();
    let mut pr_raw: Option<String> = None;
    let mut accept_flake = false;
    let mut named_repo: Option<String> = None;
    let mut gh_read_secs = 0;
    let mut flow_ceiling_secs = 0;
    let mut args = argv.iter();
    while let Some(arg) = args.next() {
        if arg.starts_with("--invoker=") {
            continue;
        }
        if arg == "--gh-read-secs" || arg.starts_with("--gh-read-secs=") {
            let value = match arg.strip_prefix("--gh-read-secs=") {
                Some(v) => Some(v.to_string()),
                None => args.next().cloned(),
            };
            match value
                .and_then(|v| v.trim().parse::<u64>().ok())
                .filter(|v| *v > 0)
            {
                Some(secs) => gh_read_secs = secs,
                None => {
                    flow.push((
                        true,
                        "Error: --gh-read-secs takes a positive number of seconds\n".into(),
                    ));
                    flow.exit_code = 1;
                    return flow;
                }
            }
            continue;
        }
        if arg == "--flow-ceiling-secs" || arg.starts_with("--flow-ceiling-secs=") {
            let value = match arg.strip_prefix("--flow-ceiling-secs=") {
                Some(v) => Some(v.to_string()),
                None => args.next().cloned(),
            };
            match value
                .and_then(|v| v.trim().parse::<u64>().ok())
                .filter(|v| *v > 0)
            {
                Some(secs) => flow_ceiling_secs = secs,
                None => {
                    flow.push((
                        true,
                        "Error: --flow-ceiling-secs takes a positive number of seconds\n".into(),
                    ));
                    flow.exit_code = 1;
                    return flow;
                }
            }
            continue;
        }
        if arg == "--accept-flake" {
            accept_flake = true;
            continue;
        }
        if arg == "--repo" || arg.starts_with("--repo=") {
            let value = match arg.strip_prefix("--repo=") {
                Some(v) => Some(v.to_string()),
                None => args.next().cloned(),
            };
            match value.filter(|v| is_repo_slug(v)) {
                Some(slug) => named_repo = Some(slug),
                None => {
                    flow.push((true, "Error: --repo takes owner/repo\n".into()));
                    flow.exit_code = 1;
                    return flow;
                }
            }
            continue;
        }
        if let Some((slug, number)) = qualified_operand(arg) {
            named_repo = Some(slug);
            pr_raw = Some(number);
            continue;
        }
        match arg.chars().next() {
            Some(c) if c.is_numeric() => pr_raw = Some(arg.clone()),
            _ => {
                flow.push((true, format!("Error: unknown arg '{arg}'\n")));
                flow.exit_code = 1;
                return flow;
            }
        }
    }
    crate::agents_config::set_merge_gh_read_flag(gh_read_secs);
    let _clear_flag = ClearReadFlag;
    crate::agents_config::set_merge_flow_ceiling_flag(flow_ceiling_secs);
    let _clear_ceiling = ClearCeilingFlag;
    let Some(raw) = pr_raw.as_deref() else {
        flow.push((true, "pr_number required\n".into()));
        flow.exit_code = 1;
        return flow;
    };
    if !is_pr_number(raw) {
        emit(
            &mut flow,
            0,
            "failed",
            &format!("invalid pr number: {raw}"),
            "none",
            true,
            None,
        );
        flow.exit_code = 1;
        return flow;
    }
    let pr: i64 = raw.parse().expect("validated pr digits");

    // The flow's wall ceiling starts here, after the flag parse so
    // --flow-ceiling-secs outranks the env. Every pre-effect stage boundary
    // checks it: a spent ceiling trips held with the stage it guarded, so a
    // flow that cannot advance answers instead of hanging.
    let mut ceiling = FlowCeiling::start(crate::agents_config::merge_flow_ceiling_secs(cwd));
    record_stage_times(&mut flow, &ceiling);
    if let Some(reason) = ceiling.tripped("the pr-worktree resolve") {
        flow.exit_code = emit_ceiling_trip(&mut flow, pr, &reason);
        return flow;
    }

    // The merge runs against the cwd checkout's origin. A repo the operand
    // names, or one the session node's rows record for this number, that is
    // not that origin would merge the cwd repo's PR of the same number.
    let node_repo = crate::gate::loopcheck::pr_read::session_node_pr_repo(&repo, pr as u64);
    let origin = crate::pr_list::origin_slug(&repo, None).ok();
    // A row's url can carry an owner the repo has since left, so a node-derived
    // repo compares by repo name; a repo the caller typed compares in full.
    let pinned = match (named_repo.as_deref(), node_repo.as_deref()) {
        (Some(named), _) => Some(named.to_string()),
        (None, Some(node)) => same_repo_name(node, origin.as_deref()),
        (None, None) => None,
    };
    if let Some(why) = repo_mismatch(pinned.as_deref(), origin.as_deref(), pr) {
        emit(&mut flow, pr, "failed", &why, "none", true, None);
        flow.exit_code = 1;
        return flow;
    }

    let _flow_claim = match acquire_flow_claim(&repo, pr) {
        LockOutcome::Acquired(guard) => guard,
        LockOutcome::Held(reason) => {
            emit(&mut flow, pr, "held", &reason, "none", false, None);
            flow.exit_code = 2;
            return flow;
        }
    };
    let stage_start = Instant::now();
    let worktree = resolve_pr_worktree(pr, &repo);
    ceiling.record("worktree resolve", stage_start.elapsed());
    record_stage_times(&mut flow, &ceiling);
    match worktree {
        Ok(wt) if !wt.as_os_str().is_empty() => repo = wt,
        Ok(_) => {}
        Err(message) => {
            let message = ceiling
                .tripped("the authorized-merge decide hop")
                .map(|timing| format!("{message}; {timing}"))
                .unwrap_or(message);
            emit(&mut flow, pr, "held", &message, "none", true, None);
            flow.exit_code = 2;
            return flow;
        }
    }

    // Incarnation fence: silent no-op at this stage. The fence stage adds the
    // claim check; today absence fails open, exactly like a crashed Python
    // check does.

    // Posture: which auto-merge posture to hand the owner. The durable-grant
    // arm replaces the manifest for a parked worker; everything else rides
    // the manifest fields as written, scoped to the caller by `manifest_posture`.
    let approved_field = manifest_field(&repo, "auto_merge_approved").unwrap_or_default();
    let mut posture_source = manifest_field(&repo, "auto_merge_source")
        .unwrap_or_default()
        .trim()
        .to_string();
    let posture_approved: Option<bool>;
    if authority == "durable_grant" {
        let (state, reason) = resolve_durable_grant(pr, &repo);
        if state != "granted" {
            let (word, err) = match state.as_str() {
                "refused" | "absent" => ("skipped", false),
                "held" => ("held", false),
                _ => ("blocked", true),
            };
            emit(
                &mut flow,
                pr,
                word,
                &format!("durable-grant merge not executable: {reason}"),
                "none",
                err,
                None,
            );
            flow.exit_code = 2;
            return flow;
        }
        // The resolver already said eligible and re-checked the standing
        // config itself; naming its own source keeps it out of the
        // manifest-posture arm so the owner still holds it to the live
        // switch and the floor.
        posture_approved = Some(true);
        posture_source = "durable-grant".to_string();
    } else {
        let (approved, source) = manifest_posture(
            &approved_field,
            &posture_source,
            manifest_field(&repo, "harness_session_id").as_deref(),
            &crate::claims::ambient_session_candidates(),
        );
        posture_approved = approved;
        posture_source = source;
    }

    let require_checks = crate::agents_config::auto_merge_require_checks_pass(&repo);

    // (2c) Merge serialization: builds run parallel, merges run one at a
    // time. The authorized-merge gate reads CI freshness under the lock, so
    // a peer merge cannot land between that read and this merge.
    let stage_start = Instant::now();
    let mut lock = acquire_merge_lock(&repo, pr);
    let waited = stage_start.elapsed();
    ceiling.record("merge lock wait", waited);
    ceiling.excluded += waited;
    record_stage_times(&mut flow, &ceiling);
    match &lock {
        LockOutcome::Held(reason) => {
            let reason = ceiling
                .tripped("the authorized-merge decide hop")
                .map(|timing| format!("{reason}; {timing}"))
                .unwrap_or_else(|| reason.clone());
            emit(&mut flow, pr, "held", &reason, "none", false, None);
            flow.exit_code = 2;
            return flow;
        }
        // Binding the guard counts as the field's read; its Drop in `lock`
        // releases the claim only after the merge below finishes.
        LockOutcome::Acquired(_guard) => {}
    }
    let code = do_merge(
        &mut flow,
        pr,
        &repo,
        authority,
        accept_flake,
        timeout_s,
        &mut ceiling,
        posture_approved,
        &posture_source,
        require_checks,
        &mut lock,
    );
    // After the lock drops: the close leg can take minutes under load, and
    // every other merge waits on this lock.
    drop(lock);
    let merged = flow
        .receipt
        .as_ref()
        .and_then(|row| row.get("outcome"))
        .and_then(Value::as_str)
        == Some("merged");
    if merged {
        close_merged_nodes(&mut flow, pr, &repo);
    }
    flow.exit_code = code;
    flow
}

#[derive(Default, serde::Deserialize)]
struct DecisionTiming {
    observed_head: Option<String>,
    #[serde(default)]
    step_seconds: Vec<crate::authorized_merge::step_timer::FinishedStep>,
}

fn record_stage_times(flow: &mut FlowResult, ceiling: &FlowCeiling) {
    let stages: Map<String, Value> = ceiling
        .stages
        .iter()
        .map(|(name, duration)| ((*name).to_owned(), json!(duration.as_secs_f64())))
        .collect();
    flow.timing
        .insert("stage_seconds".into(), Value::Object(stages));
}

#[allow(clippy::too_many_arguments)]
fn do_merge(
    flow: &mut FlowResult,
    pr: i64,
    repo: &Path,
    authority: &str,
    accept_flake: bool,
    timeout_s: u64,
    ceiling: &mut FlowCeiling,
    posture_approved: Option<bool>,
    posture_source: &str,
    require_checks: bool,
    lock: &mut LockOutcome,
) -> i32 {
    let strategy = crate::agents_config::auto_merge_strategy(repo);
    let ask = Ask {
        approved: posture_approved,
        source: posture_source,
        require_checks,
        authority,
        accept_flake,
    };

    // Authorize BEFORE publishing anything. The coverage status greens the
    // head for the web button, which enforces only the coverage context, so
    // stamping it ahead of a refusal would open the door this flow is about
    // to close.
    if let Some(reason) = ceiling.tripped("the authorized-merge decide hop") {
        return emit_ceiling_trip(flow, pr, &reason);
    }
    // The decide hop may not spend past the ceiling: clamp its budget to
    // the remaining wall so a stalled decide dies at the clamp (the kill
    // names the hop through the existing unknown receipt) instead of
    // hanging past the ceiling while holding the merge lock.
    let decide_budget = ceiling.clamp(Duration::from_secs(timeout_s)).as_secs();
    let stage_start = Instant::now();
    let excluded_before = ceiling.excluded;
    let decision = flow_decision(pr, repo, &ask, decide_budget, ceiling, lock);
    ceiling.record_work("decide", stage_start.elapsed(), excluded_before);
    let timing: DecisionTiming = serde_json::from_value(decision.clone()).unwrap_or_default();
    flow.timing
        .insert("decide_steps".into(), json!(timing.step_seconds));
    record_stage_times(flow, ceiling);
    if decision.get("outcome").and_then(Value::as_str) != Some("authorized") {
        if let Some(reason) = ceiling.tripped("the authorized-merge effect hop") {
            flow.push((true, format!("{reason}\n")));
        }
        return emit_authorized_outcome(flow, pr, &decision, &strategy);
    }

    let Some(head) = timing
        .observed_head
        .as_deref()
        .filter(|head| !head.is_empty())
    else {
        return emit_authorized_outcome(
            flow,
            pr,
            &json!({
                "outcome": "unknown", "detail": "authorization did not name an observed head"
            }),
            &strategy,
        );
    };

    // Server-visible receipt of the verdict the gate acted on, posted to the
    // head GitHub names for the PR. The publisher resolves the head once
    // and posts the status through the same in-process path.
    // Best-effort: the durable verdict is the event row, and a failed POST
    // leaves the status absent, which the ruleset reads as not-passing.
    let stage_start = Instant::now();
    let (posted, note) = match u64::try_from(pr) {
        Ok(pr_u64) => crate::loopcheck::coverage_gate::publish::publish(repo, pr_u64, None),
        Err(_) => (false, format!("pr number {pr} is not a u64")),
    };
    ceiling.record("status post", stage_start.elapsed());
    record_stage_times(flow, ceiling);
    if !posted {
        flow.push((
            true,
            format!("pr-merge: coverage status not posted: {note}\n"),
        ));
    }

    // The effect re-runs the whole decision, so the window the receipt opened
    // is closed again by the same guards, and the merge stays pinned to the
    // head those guards read. The second pass is the price of that window,
    // not an oversight: do not fold it into one pass.
    if let Some(reason) = ceiling.tripped("the authorized-merge effect hop") {
        return emit_ceiling_trip(flow, pr, &reason);
    }
    let effect_start = Instant::now();
    let receipt = authorized_merge(pr, repo, &ask, head, timeout_s);
    ceiling.record("effect", effect_start.elapsed());
    record_stage_times(flow, ceiling);
    if let Some(note) = ceiling.honesty_note() {
        flow.push((true, format!("{note}\n")));
    }
    let code = emit_authorized_outcome(flow, pr, &receipt, &strategy);
    if crate::backlog::row_facts::str_field(&receipt, "outcome") == Some("merged") {
        record_folded_pr(flow, pr, repo);
    }
    code
}

/// Record a PR merged into the node's PR branch on that node, best-effort.
/// A merged PR whose base is not the default branch stacks on the open PR
/// whose head is that base branch; the bind read names the node that
/// carries it. The record never rolls the merge back: every miss names
/// itself on the flow, and the merge receipt stays authoritative.
fn record_folded_pr(flow: &mut FlowResult, pr: i64, repo: &Path) {
    let run = crate::stacked_base_stamp::runner("git", "gh");
    let slug = match crate::pr_list::origin_slug(repo, None) {
        Ok(slug) => slug,
        Err(_) => {
            flow.push((
                true,
                "pr-merge: fold not recorded: the origin slug is unreadable\n".to_string(),
            ));
            return;
        }
    };
    let facts = run(&["gh", "api", &format!("repos/{slug}/pulls/{pr}")], repo)
        .filter(|r| r.ok)
        .and_then(|r| serde_json::from_str::<Value>(&r.stdout).ok())
        .unwrap_or(Value::Null);
    let base = pulls_base_ref(&facts);
    if base.is_empty() {
        flow.push((
            true,
            format!("pr-merge: fold not recorded: PR #{pr}'s base ref is unreadable\n"),
        ));
        return;
    }
    let default = crate::gate_probes::default_branch_cached(repo, &slug, &run);
    if base == default.unwrap_or_default() {
        // No stack: the normal merge records no fold, silently.
        return;
    }
    let owner = slug.split('/').next().unwrap_or_default();
    let head = format!("{}:{}", owner, crate::claims::encode_key(&base));
    let endpoint = format!("repos/{slug}/pulls?state=open&head={head}");
    let stacked = run(&["gh", "api", &endpoint], repo)
        .filter(|r| r.ok)
        .and_then(|r| serde_json::from_str::<Value>(&r.stdout).ok())
        .unwrap_or(Value::Null);
    let bound_pr = stacked
        .as_array()
        .and_then(|rows| rows.first())
        .and_then(|row| row.pointer("/number").and_then(Value::as_u64));
    let bound_pr = match fold_target(&base, None, bound_pr) {
        FoldTarget::Bind(bound_pr) => bound_pr,
        FoldTarget::UnreadableBase => {
            flow.push((
                true,
                "pr-merge: fold not recorded: the base ref is unreadable\n".to_string(),
            ));
            return;
        }
        FoldTarget::NoStack => {
            flow.push((
                true,
                format!("pr-merge: fold not recorded: no open PR heads {base}\n"),
            ));
            return;
        }
        // No stack: the normal merge records no fold, silently.
        FoldTarget::DefaultBranch => return,
    };
    let bound = crate::authorized_merge::pr_bound_entry(repo, bound_pr);
    let Some(node_id) = bound
        .as_ref()
        .and_then(|row| crate::backlog::row_facts::str_field(row, "id"))
    else {
        flow.push((
            true,
            format!("pr-merge: fold not recorded: PR #{bound_pr} binds no node\n"),
        ));
        return;
    };
    let store = crate::backlog::api::Store::new(&crate::backlog::settings::graph_path());
    match crate::backlog::api::pull_request_record(
        &store,
        node_id,
        pr,
        Some(&format!("https://github.com/{slug}/pull/{pr}")),
        Some("folded"),
        Some("merged"),
    ) {
        Ok(payload) if payload.success => {}
        Ok(_) => {}
        Err(err) => flow
            .lines
            .push((true, format!("pr-merge: fold not recorded: {}\n", err.0))),
    }
}

/// The base branch of a REST `pulls/<n>` payload. REST carries `base.ref`;
/// `baseRefName` belongs to `gh pr view` and reads null here.
fn pulls_base_ref(pull: &Value) -> String {
    pull.pointer("/base/ref")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// The stacked PR a fold record binds to, or the reason none happens: an
/// unreadable base, the default branch (no stack), or no open PR heading
/// the base branch.
#[derive(Debug)]
enum FoldTarget {
    Bind(u64),
    UnreadableBase,
    DefaultBranch,
    NoStack,
}

fn fold_target(base: &str, default: Option<&str>, stacked_first: Option<u64>) -> FoldTarget {
    if base.is_empty() {
        return FoldTarget::UnreadableBase;
    }
    if base == default.unwrap_or_default() {
        return FoldTarget::DefaultBranch;
    }
    match stacked_first {
        Some(n) => FoldTarget::Bind(n),
        None => FoldTarget::NoStack,
    }
}

/// Close the nodes a merged PR's closure line names, in this process, so a
/// (own session): a killed worker cannot take the closer with it. A failed
/// or timed-out leg is named on stderr with the manual command; the arm and
/// the watcher still sweep it later, so this never changes the merge exit.
fn close_merged_nodes(flow: &mut FlowResult, pr: i64, repo: &Path) {
    use crate::post_merge::ritual::run_leg;
    let mut argv: Vec<String> = [
        "backlog",
        "reconcile",
        "--pr-number",
        &pr.to_string(),
        "--json",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    if let Ok(slug) = crate::pr_list::origin_slug(repo, None) {
        argv.push("--repo".to_string());
        argv.push(slug);
    }
    let run = run_leg(&argv, repo, CLOSE_LEG_TIMEOUT, true);
    if !run.ok() {
        flow.push((
            true,
            format!(
                "pr-merge: node close did not finish (exit {}); run `fno backlog reconcile --pr-number {pr}`, or let the daemon's merge_close arm close the node within 15 minutes\n",
                run.code
            ),
        ));
    }
}

/// Ask the one authorized-merge operation. The decision lives in
/// `authorized_merge.rs`; this module is the transport and the renderer. An
/// unavailable binary is reported as `unknown`, never as a clear answer: a
/// merge whose authorization could not be read has not been authorized.
fn authorized_merge(pr: i64, repo: &Path, ask: &Ask, head: &str, timeout_s: u64) -> Value {
    let mut payload = merge_payload(pr, repo, ask, false);
    payload.insert("covered_head".into(), json!(head));
    match command_call(
        "authorized-merge",
        &Value::Object(payload),
        Duration::from_secs(timeout_s),
    ) {
        Ok(v) => v,
        Err(e) => json!({
            "outcome": "unknown",
            "detail": format!(
                "the authorized-merge owner could not be reached ({}); refusing to merge on an unread authorization",
                e.message
            ),
        }),
    }
}

fn merge_payload(pr: i64, repo: &Path, ask: &Ask, decide_only: bool) -> Map<String, Value> {
    let mut payload = Map::new();
    payload.insert("cwd".into(), json!(repo.to_string_lossy()));
    payload.insert("pr".into(), json!(pr));
    payload.insert("effect".into(), json!("merge"));
    payload.insert("auto_merge_source".into(), json!(ask.source));
    payload.insert("require_checks".into(), json!(ask.require_checks));
    payload.insert("decide_only".into(), json!(decide_only));
    payload.insert("authority".into(), json!(ask.authority));
    payload.insert("accept_flake".into(), json!(ask.accept_flake));
    if let Some(approved) = ask.approved {
        payload.insert("approved".into(), json!(approved));
    }
    payload
}

#[derive(serde::Deserialize)]
struct JudgmentReply {
    outcome: String,
}

fn flow_decision(
    pr: i64,
    repo: &Path,
    ask: &Ask,
    budget: u64,
    ceiling: &mut FlowCeiling,
    lock: &mut LockOutcome,
) -> Value {
    let mut payload = merge_payload(pr, repo, ask, true);
    payload.insert("op".into(), json!("merge-preflight"));
    let preflight = match command_call(
        "authorized-merge",
        &Value::Object(payload),
        Duration::from_secs(budget),
    ) {
        Ok(answer) => answer,
        Err(error) => {
            return json!({"outcome":"unknown", "detail":format!("the authorized-merge owner could not be reached ({}); refusing to merge on an unread authorization", error.message)})
        }
    };
    let reply = serde_json::from_value::<JudgmentReply>(preflight.clone());
    if !matches!(reply, Ok(JudgmentReply { outcome }) if outcome == "judgment_needed") {
        return preflight;
    }
    drop(std::mem::replace(lock, LockOutcome::Held(String::new())));
    let mut judgment = preflight;
    if let Some(object) = judgment.as_object_mut() {
        object.extend(merge_payload(pr, repo, ask, true));
    }
    if let Some(object) = judgment.as_object_mut() {
        object.insert("op".into(), json!("merge-judgment"));
        object.insert("cwd".into(), json!(repo.to_string_lossy()));
    }
    let started = Instant::now();
    let result = command_call(
        "authorized-merge",
        &judgment,
        crate::merge_architect::operation_budget(repo, 60),
    );
    let elapsed = started.elapsed();
    ceiling.record("judgment", elapsed);
    ceiling.excluded += elapsed;
    let answer = match result {
        Ok(answer) => answer,
        Err(error) => {
            return json!({"outcome":"unknown", "detail":format!("the authorized-merge owner could not be reached ({}); refusing to merge on an unread authorization", error.message)})
        }
    };
    let reply = serde_json::from_value::<JudgmentReply>(answer.clone());
    if !matches!(reply, Ok(JudgmentReply { outcome }) if outcome == "judged") {
        return answer;
    }
    let started = Instant::now();
    *lock = acquire_merge_lock(repo, pr);
    let waited = started.elapsed();
    ceiling.record("merge lock reacquire", waited);
    ceiling.excluded += waited;
    if let LockOutcome::Held(reason) = lock {
        return json!({"outcome":"held", "detail":reason});
    }
    if let Some(reason) = ceiling.tripped("the authorized-merge decide hop") {
        return json!({"outcome":"held", "detail":reason});
    }
    let mut payload = merge_payload(pr, repo, ask, true);
    payload.insert("op".into(), json!("merge-preflight"));
    match command_call(
        "authorized-merge",
        &Value::Object(payload),
        ceiling.clamp(Duration::from_secs(budget)),
    ) {
        Ok(answer) => answer,
        Err(error) => {
            json!({"outcome":"unknown", "detail":format!("the authorized-merge owner could not be reached ({}); refusing to merge on an unread authorization", error.message)})
        }
    }
}

/// Receipt word -> (emit word, exit code, stderr?). `failed` is the only arm
/// that spends the failure budget; every other refusal is the retry-or-
/// escalate 2 the merge lane already speaks.
fn outcome_emit(outcome: &str) -> (&'static str, i32, bool) {
    match outcome {
        "merged" => ("merged", 0, false),
        "armed" | "authorized" | "refused" => ("skipped", 2, false),
        "held" | "head_changed" | "unknown" => ("held", 2, false),
        "failed" => ("failed", 1, true),
        _ => ("held", 2, false),
    }
}

/// Render one authorized-merge receipt onto this command's surface.
fn emit_authorized_outcome(flow: &mut FlowResult, pr: i64, receipt: &Value, strategy: &str) -> i32 {
    let outcome = match receipt.get("outcome") {
        None | Some(Value::Null) => "unknown".to_string(),
        Some(v) => py_str(v),
    }
    .pipe_if_empty("unknown");
    if let Some(warnings) = receipt.get("warnings").and_then(Value::as_array) {
        for warning in warnings {
            if let (Some(code), Some(detail)) = (
                warning.get("code").and_then(Value::as_str),
                warning.get("detail").and_then(Value::as_str),
            ) {
                flow.push((true, format!("warn: {code}: {detail}\n")));
            }
        }
    }
    let (word, code, err) = outcome_emit(&outcome);
    let detail = match receipt.get("detail") {
        None | Some(Value::Null) => "no detail".to_string(),
        Some(v) => py_str(v),
    }
    .pipe_if_empty("no detail");
    #[derive(serde::Deserialize)]
    struct Timing {
        #[serde(default)]
        step_seconds: Vec<crate::authorized_merge::step_timer::FinishedStep>,
    }
    if let Ok(timing) = serde_json::from_value::<Timing>(receipt.clone()) {
        if !timing.step_seconds.is_empty() {
            flow.timing
                .entry("step_seconds")
                .or_insert_with(|| json!(timing.step_seconds));
        }
    }
    emit(
        flow,
        pr,
        word,
        &format!("{outcome}: {detail}"),
        strategy,
        err,
        receipt.get("warnings").filter(|value| value.is_array()),
    );
    flow.observed_head = receipt.get("observed_head").cloned();
    // code == 1: the failed arm also syncs the graph merge row; lands with
    // the follow-ups stage. No captured golden at this stage reaches it.
    code
}

trait PipeIfEmpty {
    fn pipe_if_empty(self, fallback: &str) -> String;
}

impl PipeIfEmpty for String {
    fn pipe_if_empty(self, fallback: &str) -> String {
        if self.is_empty() {
            fallback.to_string()
        } else {
            self
        }
    }
}

fn resolve_durable_grant(pr: i64, repo: &Path) -> (String, String) {
    const UNKNOWN: &str = "unknown";
    let payload = json!({"pr": pr, "cwd": repo.to_string_lossy()});
    let raw = crate::merge_grant::run_op("grant-verdict", &payload);
    let out = match serde_json::from_str::<Value>(&raw) {
        Ok(v) => v,
        Err(e) => {
            return (
                UNKNOWN.to_string(),
                format!(
                    "the durable-grant resolver could not be reached ({}); an unread grant never grants",
                    e
                ),
            )
        }
    };
    let state = match out.get("state") {
        None | Some(Value::Null) => UNKNOWN.to_string(),
        Some(v) => py_str(v),
    }
    .pipe_if_empty(UNKNOWN);
    let reason = match out.get("reason") {
        None | Some(Value::Null) => String::new(),
        Some(v) => py_str(v),
    }
    .pipe_if_empty("");
    (state, reason)
}

fn resolve_pr_worktree(pr: i64, repo: &Path) -> Result<PathBuf, String> {
    // The pr-worktree leg answers in process: one fno-agent launch per merge
    // cost 10-20s wall under load, and a failed launch read as a held merge.
    // The bound stays this door's command_timeout; the "no local worktree"
    // refusal keeps its empty-answer mapping, and every other refusal keeps
    // the read's own text for the held receipt.
    match crate::gate::pr_worktree::resolve_pr_with_timeout(
        repo,
        &pr.to_string(),
        "gh",
        command_timeout(repo),
    ) {
        Ok(path) => Ok(path),
        Err(e) if e.contains("no local worktree") => Ok(PathBuf::new()),
        Err(e) => Err(e),
    }
}

/// The build identity a merge door stamps on its own output. A merge once
/// ran on bytes built before the close leg landed; nothing in the receipt
/// could say so, and the misread cost a p1 node. Identity only: the
/// staleness verdict stays with `fno doctor`.
fn merge_door_build() -> Value {
    json!({
        "git_rev": env!("FNO_AGENT_GIT_REV"),
        "crates_rev": env!("FNO_AGENT_CRATES_REV"),
        "dirty": env!("FNO_AGENT_GIT_DIRTY") == "1",
    })
}

fn merge_door_build_line() -> String {
    let rev = env!("FNO_AGENT_GIT_REV");
    let short = if rev.len() >= 12 { &rev[..12] } else { rev };
    let dirty = if env!("FNO_AGENT_GIT_DIRTY") == "1" {
        "-dirty"
    } else {
        ""
    };
    format!("merge-door build {short}{dirty}\n")
}

fn emit(
    flow: &mut FlowResult,
    pr: i64,
    outcome: &str,
    reason: &str,
    strategy: &str,
    err: bool,
    warnings: Option<&Value>,
) {
    let mut row = receipt_row(pr, outcome, reason, strategy, warnings);
    if let Some(object) = row.as_object_mut() {
        object.extend(flow.timing.clone());
    }
    flow.receipt = Some(row.clone());
    flow.push((err, format!("{}\n", row)));
}

pub(crate) fn is_repo_slug(raw: &str) -> bool {
    match raw.split_once('/') {
        Some((owner, name)) => {
            !owner.is_empty() && !name.is_empty() && !name.contains('/') && !raw.contains('#')
        }
        None => false,
    }
}

/// `https://github.com/owner/repo/pull/N[/...]` or `owner/repo#N`: the repo
/// slug and the PR number text.
pub(crate) fn qualified_operand(arg: &str) -> Option<(String, String)> {
    let (slug, number) = match arg
        .strip_prefix("https://github.com/")
        .or_else(|| arg.strip_prefix("http://github.com/"))
    {
        Some(path) => {
            let mut parts = path.split('/');
            let (owner, name, kind, n) =
                (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
            if kind != "pull" {
                return None;
            }
            (format!("{owner}/{name}"), n)
        }
        None => {
            let (slug, n) = arg.split_once('#')?;
            (slug.to_string(), n)
        }
    };
    let number = number.split(['?', '#']).next()?;
    (is_repo_slug(&slug) && is_pr_number(number)).then(|| (slug, number.to_string()))
}

/// The node-derived `slug`, rewritten to the origin's own slug when only the
/// owner differs, so a renamed owner never reads as a foreign repo.
fn same_repo_name(slug: &str, origin: Option<&str>) -> Option<String> {
    let origin = origin?;
    let name = |s: &str| s.rsplit('/').next().unwrap_or(s).to_ascii_lowercase();
    if name(slug) == name(origin) {
        Some(origin.to_string())
    } else {
        Some(slug.to_string())
    }
}

/// The refusal text when the repo a PR belongs to is not the cwd origin.
/// `None` when no repo is named, the origin is unreadable, or they agree.
fn repo_mismatch(named: Option<&str>, origin: Option<&str>, pr: i64) -> Option<String> {
    let (named, origin) = (named?, origin?);
    (!named.eq_ignore_ascii_case(origin)).then(|| {
        format!(
            "PR {pr} belongs to {named}, but this checkout's origin is {origin}; merging from here would target {origin}#{pr}. Run the merge from a {named} checkout"
        )
    })
}

pub(crate) fn is_pr_number(raw: &str) -> bool {
    let mut chars = raw.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_digit() && c != '0')
        && chars.all(|c| c.is_ascii_digit())
}

/// Python truthy spellings for `auto_merge_approved`. Mirrored, not shared:
/// the finalize gate accepts only the literal `true`, so a widening here must
/// not silently move that gate.
fn approved_true(value: &str) -> bool {
    matches!(value.trim().to_lowercase().as_str(), "true" | "yes" | "1")
}

/// The posture `fno do pr merge` hands the owner from the manifest it read.
/// A refusal binds only the session that wrote it, the rule the owner's own
/// fold applies to a status read (`merge_grant::refusal_binds`). Another
/// session's `--no-merge` is that session's dispatch brief, so it hands no
/// posture and the caller's own gates decide: a lead merges the green PR of a
/// worker that ran with the flag. A permit reaches the owner for every caller.
/// A refusal on an unattributed manifest binds every caller.
fn manifest_posture(
    approved_field: &str,
    source: &str,
    manifest_session: Option<&str>,
    caller_sessions: &[String],
) -> (Option<bool>, String) {
    // No manifest, or a manifest predating the field: the live config
    // decides on its own. A manual merge outside a target session is
    // legitimate.
    if approved_field.is_empty() {
        return (None, String::new());
    }
    let approved = approved_true(approved_field);
    if !approved && !crate::merge_grant::refusal_binds(manifest_session, caller_sessions) {
        return (None, String::new());
    }
    (Some(approved), source.to_string())
}

fn manifest_field(repo: &Path, field: &str) -> Option<String> {
    let path = crate::state_path::resolve("target-state", repo)?;
    let content = fs::read_to_string(path).ok()?;
    crate::loopcheck::scan_manifest_field(&content, field)
}

fn resolve_agents_bin() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("FNO_AGENT_BIN").filter(|path| !path.is_empty()) {
        return Some(PathBuf::from(path));
    }
    Some(crate::agent_binary::resolve())
}

/// One command hop into the fno-agent binary: `[bin, command]` with the JSON
/// payload on stdin. Stdout must be one JSON value; a non-zero exit or an
/// unreadable answer is a `CommandErr` naming the binary, never a panic.
fn parse_command_output(command: &str, stdout: &str, trace: &str) -> Result<Value, CommandErr> {
    serde_json::from_str::<Value>(stdout.trim())
        .map(|mut row| {
            if let Some(object) = row.as_object_mut() {
                object.insert(
                    "step_seconds".into(),
                    json!(crate::authorized_merge::step_timer::finished(trace)),
                );
            }
            row
        })
        .map_err(|e| CommandErr {
            message: format!("fno-agent {command} bad output: {e}"),
            returncode: None,
        })
}

fn command_call(command: &str, payload: &Value, timeout: Duration) -> Result<Value, CommandErr> {
    let bin = resolve_agents_bin().ok_or_else(|| CommandErr {
        message: BIN_MISSING.to_string(),
        returncode: None,
    })?;
    let wire = payload.to_string();
    let mut child = Command::new(&bin)
        .arg(command)
        .env(crate::authorized_merge::step_timer::TRACE_ENV, "1")
        .envs(read_secs_env())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| CommandErr {
            message: format!("fno-agent {command} failed: {e}"),
            returncode: None,
        })?;
    {
        // The claim stub lanes never read stdin, so an early EPIPE here is
        // the normal case, not an error.
        let mut stdin = child.stdin.take().expect("piped stdin");
        let _ = stdin.write_all(wire.as_bytes());
    }
    // Drain both pipes while the child runs: a child that fills one pipe's
    // buffer blocks on the write and spends the whole bound doing nothing.
    // stderr lands in a shared buffer so a timeout reads what arrived without
    // waiting on a grandchild that still holds the pipe.
    let stdout_reader = {
        let pipe = child.stdout.take();
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_string(&mut text);
            }
            text
        })
    };
    let stderr_buf = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let stderr_reader = {
        let pipe = child.stderr.take();
        let buf = std::sync::Arc::clone(&stderr_buf);
        std::thread::spawn(move || {
            let Some(pipe) = pipe else { return };
            for line in std::io::BufReader::new(pipe).lines().map_while(Result::ok) {
                if let Ok(mut text) = buf.lock() {
                    text.push_str(&line);
                    text.push('\n');
                }
            }
        })
    };
    let stderr_so_far = || stderr_buf.lock().map(|t| t.clone()).unwrap_or_default();
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let stdout = stdout_reader.join().unwrap_or_default();
                let _ = stderr_reader.join();
                let trace = stderr_so_far();
                let stderr = trace_free(&trace);
                let rc = status.code().unwrap_or(-1);
                if rc != 0 {
                    return Err(CommandErr {
                        message: format!(
                            "fno-agent {command} exited {rc}: {}",
                            stderr.trim().chars().take(200).collect::<String>()
                        ),
                        returncode: Some(rc),
                    });
                }
                return parse_command_output(command, &stdout, &trace);
            }
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    let trace = stderr_so_far();
                    let finished = crate::authorized_merge::step_timer::finished(&trace);
                    let at = crate::authorized_merge::step_timer::unfinished(&trace)
                        .map(|step| format!(" inside step {step}"))
                        .unwrap_or_default();
                    return Err(CommandErr {
                        message: format!(
                            "fno-agent {command} failed: timed out after {}s{at}; finished steps: {}",
                            timeout.as_secs(), json!(finished)
                        ),
                        returncode: None,
                    });
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                return Err(CommandErr {
                    message: format!("fno-agent {command} failed: {e}"),
                    returncode: None,
                })
            }
        }
    }
}

/// The child's stderr without the step-trace lines, so a failure detail
/// capped at 200 chars still carries the child's own message.
fn trace_free(stderr: &str) -> String {
    stderr
        .lines()
        .filter(|line| !line.starts_with("authorized-merge: step "))
        .collect::<Vec<_>>()
        .join("\n")
}

fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn configured_claim_root() -> Option<PathBuf> {
    std::env::var_os("FNO_CLAIMS_ROOT")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// The merge lock's repo-wide key: one `merge:<canonical-root>` claim per
/// project, so every worktree lane contends on the SAME lock.
fn lock_repo_root(cwd: &Path) -> PathBuf {
    if let Some(v) = std::env::var_os("FNO_REPO_ROOT").filter(|v| !v.is_empty()) {
        return PathBuf::from(v);
    }
    match crate::paths::canonical_repo_root(cwd) {
        Some(p) => p,
        None => crate::paths::worktree_repo_root(cwd),
    }
}

/// Best-effort claim age for the held report; any failure just drops the
/// ", held Ns" suffix from the reason.
fn read_lock_age(key: &str) -> Option<i64> {
    let (_, record) =
        crate::claims::status_checked(key, configured_claim_root().as_deref()).ok()?;
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis() as i64;
    Some(0.max((now_ms - record?.acquired_at) / 1000))
}

impl Drop for MergeLockGuard {
    fn drop(&mut self) {
        // Non-strict release; pid-liveness frees the lock anyway, so errors
        // are ignored.
        let _ = crate::claims::release(
            &self.key,
            &self.holder,
            configured_claim_root().as_deref(),
            None,
        );
    }
}

fn merge_lock_key(cwd: &Path) -> String {
    format!("merge:{}", lock_repo_root(cwd).display())
}

/// Whether no merge holds the door lock: a local claims read that spends no
/// GitHub budget. A suspect or corrupted claim reads busy, so a wait never
/// wakes into a door that would time out.
pub(crate) fn merge_lock_is_free(cwd: &Path) -> bool {
    use crate::claims::ClaimState;
    matches!(
        crate::claims::status(&merge_lock_key(cwd), None).0,
        ClaimState::Free | ClaimState::Stale
    )
}

fn acquire_flow_claim(cwd: &Path, pr: i64) -> LockOutcome {
    let key = format!("merge-flow:{}:{pr}", lock_repo_root(cwd).display());
    static NEXT_FLOW: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let holder = format!(
        "pr-flow:pr{pr}:pid{}:{}",
        std::process::id(),
        NEXT_FLOW.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    match crate::claims::acquire(
        &key,
        &holder,
        crate::claims::AcquireOpts {
            pid: Some(std::process::id()),
            root: configured_claim_root(),
            ..Default::default()
        },
    ) {
        crate::claims::AcquireOutcome::Acquired(_) => {
            LockOutcome::Acquired(MergeLockGuard { key, holder })
        }
        crate::claims::AcquireOutcome::HeldByOther { holder, .. } => {
            LockOutcome::Held(format!("merge flow held by {holder}; wait for that flow"))
        }
        crate::claims::AcquireOutcome::Error(error) => {
            LockOutcome::Held(format!("merge flow claim unavailable: {error:?}"))
        }
    }
}

fn acquire_merge_lock(cwd: &Path, pr: i64) -> LockOutcome {
    let key = merge_lock_key(cwd);
    let holder = format!("pr-merge:pr{pr}:{}", std::process::id());
    let deadline = Instant::now() + Duration::from_secs(MERGE_LOCK_WAIT_S);
    let mut held_detail: Option<String> = None;
    loop {
        match crate::claims::acquire(
            &key,
            &holder,
            crate::claims::AcquireOpts {
                pid: Some(std::process::id()),
                reason: Some("serialized PR merge (LD#9)".into()),
                root: configured_claim_root(),
                ..Default::default()
            },
        ) {
            crate::claims::AcquireOutcome::Acquired(_) => {
                return LockOutcome::Acquired(MergeLockGuard { key, holder })
            }
            crate::claims::AcquireOutcome::HeldByOther { holder: h, .. } => held_detail = Some(h),
            // Stale claims are stolen by the claims layer, so a held report
            // always names a holder live at the last poll. A store error
            // waits out the window like any other holder: at the exact moment
            // two mergers race hardest is when the serialization matters, and
            // GitHub stays the merge authority regardless.
            crate::claims::AcquireOutcome::Error(_) => {}
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_secs(MERGE_LOCK_POLL_S));
    }
    let reason = match held_detail {
        Some(h) => {
            let mut age_part = String::new();
            if let Some(age) = read_lock_age(&key) {
                if age > 0 {
                    age_part = format!(", held {age}s");
                }
            }
            format!(
                "merge serialized: held by {h} (live at last poll{age_part}; waited {MERGE_LOCK_WAIT_S}s); retry"
            )
        }
        None => "merge serialized: another merge holds the lock; retry".to_string(),
    };
    LockOutcome::Held(reason)
}

#[cfg(test)]
#[path = "warning_receipt_tests.rs"]
mod warning_receipt_tests;

#[cfg(test)]
#[path = "merge_door_build_tests.rs"]
mod merge_door_build_tests;

#[cfg(test)]
#[path = "manifest_posture_tests.rs"]
mod manifest_posture_tests;

#[cfg(test)]
#[path = "fold_base_tests.rs"]
mod fold_base_tests;

#[cfg(test)]
#[path = "hop_cut_tests.rs"]
mod hop_cut_tests;

#[cfg(test)]
#[path = "repo_operand_tests.rs"]
mod repo_operand_tests;

#[cfg(test)]
#[path = "ceiling_tests.rs"]
mod ceiling_tests;
