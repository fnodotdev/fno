//! The nudge ladder for sessions the retirement sweep keeps on an open PR.
//!
//! The keep itself lives in the retire policy: a row whose session has a
//! `do` row on an open node carrying an unmerged `pr_number` never retires,
//! because a retirement here strands the PR with nothing left to drive it.
//! The ladder is the other half of that law: the kept session is quiet, so
//! it gets a nudge to drive the PR to merge, on a ladder that escalates to
//! the operator instead of nudging forever.
//!
//! The decision is pure; every effect (the PR-state read, the mail, the
//! resume, the operator ask, the state file) rides an injected runner or a
//! file seam, so tests stage the world. The ladder fires on the daemon's
//! retire arm only. A manual `reap` command never nudges; its dry run prints
//! the plan (`would nudge <id> (<action>)`) and takes no effect.
//!
//! An owner's per-PR hold (`pr-hold:<slug>#<pr>`, the same subject the
//! authorized-merge gate itself refuses on) outranks the ladder exactly
//! like a merge order: the row pauses, and a held PR gets no "drive it to
//! merge" nudge, because the hold forbids exactly that.

#[allow(unused_imports)]
use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use crate::events::EventEmitter;
use crate::gc_sweep::OpenPrRow;
use crate::harness::{AsHarness, Harness};
use crate::paths::AgentsHome;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Failed nudges before the ladder escalates to the operator and waits for
/// activity.
pub const MAX_ATTEMPTS: u32 = 3;

const NUDGE_SENDER: &str = "fno/pr-nudge";
const NUDGE_SENDER_LINE: &str = "Automatic retry from the fno daemon pr-nudge arm, not a person. A hold from your team or the operator outranks it.";

/// The paused hold re-emits at most once per hour per session, so a stuck
/// merge order names itself without flooding the event log.
const PAUSE_EMIT_FLOOR_S: i64 = 3600;

/// Per-session ladder state, one JSON file beside the terminal-stop markers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LadderState {
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub last_nudge_at: Option<i64>,
    #[serde(default)]
    pub escalated: bool,
    #[serde(default)]
    pub last_pause_emit_at: Option<i64>,
    /// Attempts in this budget whose nudge did not land.
    #[serde(default)]
    pub undelivered: u32,
    /// Mail to this session last came back `queued (durable)`: the lane
    /// could not reach it, so the ladder stays on the Resume rung for a
    /// session that is not mid-turn. Sticky until the state file is dropped
    /// by `cleanup_state_files`.
    #[serde(default)]
    pub mail_durable: bool,
    /// The head whose settled red last bought this row a wake. The same
    /// head never re-arms the ladder.
    #[serde(default)]
    pub red_head: Option<String>,
    /// The resume was refused for a new holder (exit 17): a red wake must
    /// never put a second writer on the branch. Sticky until the state
    /// file is dropped by `cleanup_state_files`.
    #[serde(default)]
    pub reassigned: bool,
    /// The one operator ask for a green PR the merge authority alone holds
    /// (no merge grant on the session). Sticky: a reply from the session
    /// does not re-arm it, and only a read that shows the hold gone clears it.
    #[serde(default)]
    pub authority_escalated: bool,
    /// A drive nudge went out while the PR read settled green and open. A
    /// green PR the nudged session still has not merged needs a merger, not
    /// a second nudge.
    #[serde(default)]
    pub green_nudged: bool,
    /// The one ask for a green PR that a drive nudge did not move. Sticky
    /// like `authority_escalated`: the session's reply to the nudge does not
    /// re-arm it, and only a read that shows the PR no longer settled green
    /// and open clears it.
    #[serde(default)]
    pub green_escalated: bool,
}

/// What this pass does with one open-PR row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NudgeAction {
    /// Nothing is due: the transcript is fresh, the last nudge is young, or
    /// the ladder already escalated and is waiting for activity.
    Wait,
    /// A merge order, the owner's pr-hold, a fleet loop halt, an open
    /// operator question, or the merge authority's own refusal holds the
    /// session: no nudge, and the pause names itself in the event log at
    /// most once per hour.
    Pause,
    /// The attempt budget is spent: file one operator question and wait for
    /// activity.
    Escalate,
    /// The session is live: mail it.
    Mail,
    /// The process is gone: relaunch the same conversation and mail.
    Resume,
}

impl NudgeAction {
    pub fn as_str(&self) -> &'static str {
        match self {
            NudgeAction::Wait => "wait",
            NudgeAction::Pause => "paused",
            NudgeAction::Escalate => "escalate",
            NudgeAction::Mail => "mail",
            NudgeAction::Resume => "resume",
        }
    }
}

/// Step 2's predicate, shared by `decide` and the read site in `apply`:
/// the transcript is quiet past the grace, and the last nudge is at least
/// the grace old. A row that is not due takes no status read at all.
pub fn due(input: &NudgeInput) -> bool {
    let quiet_long_enough = input
        .transcript_age_s
        .is_some_and(|age| age > input.grace_secs);
    let nudged_long_ago = input
        .state
        .last_nudge_at
        .is_none_or(|t| input.now.saturating_sub(t) >= input.grace_secs);
    quiet_long_enough && nudged_long_ago
}

/// The pure ladder decision. Order is the law: reset, red head, wait,
/// pause, escalate, mail, resume. Returns the (possibly reset) state
/// beside the action, so the caller persists what the decision saw.
pub fn decide(input: &NudgeInput) -> (NudgeAction, LadderState) {
    let mut input = input.clone();
    // 1. Reset: activity the ladder did not cause - a transcript write
    // newer than the last nudge - clears the budget. The session answered;
    // it is driving again. An authority escalation stays spent: the session
    // replying "I cannot merge" must not buy a second ask.
    if let (Some(activity), Some(nudged)) = (input.last_activity_at, input.state.last_nudge_at) {
        if activity > nudged {
            input.state.attempts = 0;
            if !input.state.authority_escalated && !input.state.green_escalated {
                input.state.escalated = false;
            }
            input.state.undelivered = 0;
        }
    }
    // 1b. Red head: a settled red at a new head buys exactly one wake. The
    // budget re-arms with one attempt left, a spent or escalated ladder
    // un-escalates, and the head is stamped so the same red never re-arms.
    // A row refused for a new holder never resumes over a second writer;
    // the reset above leaves `reassigned` alone.
    if !input.state.reassigned {
        if let Some(h) = input.red_head.clone() {
            if input.state.red_head.as_deref() != Some(h.as_str()) {
                input.state.attempts = MAX_ATTEMPTS - 1;
                input.state.escalated = false;
                input.state.undelivered = 0;
                input.state.red_head = Some(h);
            }
        }
    }
    let state = input.state.clone();
    // 2. Wait: the transcript is inside the grace, or the last nudge is
    // younger than the grace. Either way the session has had no fair chance
    // to answer yet.
    if !due(&input) {
        return (NudgeAction::Wait, state);
    }
    // 3. Pause: a merge order, the owner's pr-hold, a fleet loop halt, an
    // open operator question, or the merge authority's own refusal holds
    // the row. So does a user gate: the run already ended (Done* in its
    // run row) or the PR reads draft, and the PR sits settled green and
    // open, which leaves a person's verdict as the only gate left. Driving
    // either shape repeats an order the worker cannot act on. The pause
    // names itself at most once per hour. A settled red never parks: the
    // red-head rung above re-armed the budget, and the worker owns a fix.
    let parked = (input.run_terminated || input.pr_draft) && input.settled_green_open;
    if input.merge_order_hold {
        return (NudgeAction::Pause, state);
    }
    // 3a. Authority-only hold: the PR is settled green and open, and the
    // merge authority alone refuses it (no merge grant on this session).
    // Nudging cannot change that, so the operator gets one ask with the
    // grant command, and the ladder then waits. It is checked before the
    // user-gate park, because the park's "a person decides" is this ask.
    if input.merge_authority_only && input.settled_green_open {
        if input.state.escalated {
            return (NudgeAction::Wait, state);
        }
        let mut state = state;
        state.escalated = true;
        state.authority_escalated = true;
        return (NudgeAction::Escalate, state);
    }
    if input.merge_refused || parked {
        return (NudgeAction::Pause, state);
    }
    // 3b. Green after a drive nudge: the PR is settled green and open and
    // the session was already told to drive it. A second nudge repeats an
    // order it answered without acting, so the merger gets one ask and the
    // ladder then waits, whatever the session replies.
    if input.settled_green_open && input.state.green_nudged {
        if input.state.green_escalated {
            return (NudgeAction::Wait, state);
        }
        let mut state = state;
        state.escalated = true;
        state.green_escalated = true;
        return (NudgeAction::Escalate, state);
    }
    // 4. Escalate: the budget is spent and the operator has not heard yet.
    // After this fires once - or after a resume refused for a new holder -
    // the ladder waits for activity - no more nudges, no repeat asks.
    if input.state.attempts >= MAX_ATTEMPTS || input.state.escalated {
        if !input.state.escalated {
            return (NudgeAction::Escalate, state);
        }
        return (NudgeAction::Wait, state);
    }
    // 5/6. A live session reads its mail. Mail to it last queued durable,
    // the lane could not reach it, so a session that is NOT mid-turn takes
    // the resume; a dead process needs a resume regardless. A claude row
    // the roster reads `working` is mid-turn: it keeps taking mail, because
    // the durable leg delivers at the next turn and a resume must not type
    // into a turn.
    if !input.live || (input.state.mail_durable && !input.busy) {
        (NudgeAction::Resume, state)
    } else {
        (NudgeAction::Mail, state)
    }
}

/// Everything the decision reads, cloned cheaply so `decide` can normalize
/// the reset in place.
#[derive(Debug, Clone)]
pub struct NudgeInput {
    pub state: LadderState,
    /// Transcript-quiet seconds for the row, when the seam answered.
    pub transcript_age_s: Option<i64>,
    /// Unix seconds of the transcript's last write, when the age answered.
    pub last_activity_at: Option<i64>,
    /// A live merge order, the owner's pr-hold, or a loop-scoped fleet halt
    /// holds this session.
    pub merge_order_hold: bool,
    pub grace_secs: i64,
    pub now: i64,
    pub live: bool,
    /// Claude: the roster row reads `working`, so the session is mid-turn.
    /// False for every other harness.
    pub busy: bool,
    /// The head of a settled red on an OPEN PR, when this pass read one.
    /// `None` for every other payload, and for a pass that took no read.
    pub red_head: Option<String>,
    /// The status payload's merge receipt refused the merge on the merge
    /// authority's own word (per-run no-merge, config off, posture floor).
    /// A CI verdict word is also a refused blocker but the worker owns the
    /// next push, so only the authority codes hold.
    pub merge_refused: bool,
    /// Every blocker on the merge decision is an authority code (no CI or
    /// review blocker rides along). Implies `merge_refused`.
    pub merge_authority_only: bool,
    /// The node's newest recorded run terminated with a Done* reason: the
    /// loop itself concluded, so a green PR owes the worker no drive order.
    pub run_terminated: bool,
    /// The status payload read the PR as a draft: the lead's hold lives in
    /// GitHub, not the graph, and driving to merge repeats that hold.
    pub pr_draft: bool,
    /// The status read settled green on an OPEN PR, the one shape whose
    /// remaining gate is a person rather than this worker.
    pub settled_green_open: bool,
}

/// The production effect: one bounded subprocess, returning the exit code,
/// stdout, and the stderr tail. Tests stage a fake.
pub type Runner<'a> = &'a mut dyn FnMut(&[String], &str) -> (i32, String, String);

/// The production runner every arm shares, so the dry run and the daemon
/// cannot disagree about how a command runs.
fn production_run(argv: &[String], cwd: &str) -> (i32, String, String) {
    let bin = argv[0].clone();
    let rest: Vec<String> = argv[1..].to_vec();
    let refs: Vec<&str> = rest.iter().map(String::as_str).collect();
    // A global command (mail, resume, ask) needs no row cwd; the empty
    // string means "stay here", because chdir("") fails the spawn.
    let dir: std::path::PathBuf = if cwd.is_empty() {
        std::path::PathBuf::from(".")
    } else {
        std::path::PathBuf::from(cwd)
    };
    // A resume holds the retire arm up to 180 s and a mail send up to the
    // send bound; move them off the arm if the rungs grow past a few rows a
    // pass.
    let timeout = crate::burn_watch::run_timeout(argv);
    match crate::loopcheck::bounded_read(bin.as_ref(), &refs, &dir, "pr-nudge", timeout) {
        Ok(out) => (
            if out.status.success() {
                0
            } else {
                out.status.code().unwrap_or(1)
            },
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr_tail).into_owned(),
        ),
        Err(e) => (
            1,
            String::new(),
            crate::loopcheck::bounded_read_diagnostic("pr-nudge", &e),
        ),
    }
}

/// The ladder's production runner: a status argv answers in process through
/// the status door (one owner, no CLI cold start); every other argv still
/// spawns. Tests stage their own runner, so the seam stays theirs.
fn ladder_run(argv: &[String], cwd: &str) -> (i32, String, String) {
    if argv.len() > 4 && argv[2] == "pr" && argv[3] == "status" {
        let pr = argv.get(4).and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
        // The ladder runs every sweep pass; the pr_idle beat already
        // refreshes each open PR's row. Reuse that row while it is younger
        // than the beat, so a PR costs one live walk per beat, not two.
        if let Some(answer) =
            crate::pr_status::cache::serve_within(cwd, pr, crate::pr_idle::INTERVAL.as_secs())
        {
            return answer;
        }
        let payload = serde_json::json!({"cwd": cwd, "pr": pr});
        return crate::pr_status::cache::run_door("status-read", &payload);
    }
    production_run(argv, cwd)
}

/// The nudge stage's per-part cpu: the first read (graph rows, live
/// decisions, lead-stopped sessions) and the row loop. These two names,
/// rendered by [`LadderParts::row`], are the one home of the nudge
/// stage's part list.
#[derive(Debug, Clone, Copy)]
pub struct LadderParts {
    pub first_read_cpu_ms: u64,
    pub row_loop_cpu_ms: u64,
}

impl LadderParts {
    /// The stage row's `parts`: each named part beside its cpu_ms.
    pub(crate) fn row(&self) -> serde_json::Value {
        serde_json::json!([
            { "part": "first_read", "cpu_ms": self.first_read_cpu_ms },
            { "part": "row_loop", "cpu_ms": self.row_loop_cpu_ms },
        ])
    }
}

/// The daemon arm: run the ladder over every open-PR row this sweep kept,
/// then drop the state files of sessions that no longer carry one.
pub fn run_ladder(
    home: &AgentsHome,
    emitter: &EventEmitter,
    rows: &[OpenPrRow],
    grace_secs: i64,
) -> LadderParts {
    let now = crate::daemon::now_epoch_secs();
    let read_t = crate::runtime::arm_pass::stage_cpu_ns();
    let reads = SweepReads::read(home);
    let first_read_cpu_ms = crate::runtime::arm_pass::cpu_ms_since(read_t);
    let loop_t = crate::runtime::arm_pass::stage_cpu_ns();
    for row in rows {
        let held = merge_hold_in(home, row, &reads);
        let state = load_state(home, &row.session_id);
        apply(
            home,
            emitter,
            row,
            &state,
            held,
            grace_secs,
            now,
            &mut ladder_run,
        );
    }
    let row_loop_cpu_ms = crate::runtime::arm_pass::cpu_ms_since(loop_t);
    cleanup_state_files(home, rows);
    LadderParts {
        first_read_cpu_ms,
        row_loop_cpu_ms,
    }
}

/// What every row of one sweep reads: the live decision index and the graph
/// rows keyed by id. Read once per sweep, never once per open-PR row.
struct SweepReads {
    /// `None`: neither decision leg is readable.
    decisions: Option<crate::decision_index::Index>,
    /// `None`: the graph is unreadable, so every row reads held.
    graph_by_id: Option<crate::graph_store::RowsById>,
    /// Sessions a lead stopped with no activity since.
    stopped: std::collections::HashSet<String>,
}

impl SweepReads {
    fn read(home: &AgentsHome) -> Self {
        let graph = crate::gc_sweep::read_graph_rows(home);
        Self {
            decisions: live_decisions(home, graph.as_ref().map(|rows| rows.as_slice())),
            graph_by_id: graph.map(crate::graph_store::RowsById::new),
            stopped: crate::gc_sweep::lead_stopped_sessions(home),
        }
    }
}

/// Every hold that forbids the merge this ladder would drive, over the reads
/// the caller took once for the whole sweep.
fn merge_hold_in(home: &AgentsHome, row: &OpenPrRow, reads: &SweepReads) -> bool {
    merge_order_hold(home, reads.decisions.as_ref(), &row.node)
        || authorized_merge_hold(reads.decisions.as_ref(), row)
        || merge_freeze_hold(home, row)
        || node_dispatch_hold_by_id(&row.node, reads.graph_by_id.as_ref())
        || paused_work_hold(row, reads)
        || question_hold(row)
}

/// The reaper's own liveness rule ([`crate::gc::paused_reason`]): a node
/// parked, superseded or under a park ruling, a project a live ruling
/// pauses, or a session its lead stopped leaves nothing to drive.
fn paused_work_hold(row: &OpenPrRow, reads: &SweepReads) -> bool {
    if reads.stopped.contains(&row.session_id.to_ascii_lowercase()) {
        return true;
    }
    let rulings = reads
        .decisions
        .as_ref()
        .map_or(&[][..], |i| i.rows.as_slice());
    paused_node(&row.node, reads.graph_by_id.as_ref(), rulings)
}

fn paused_node(
    node: &str,
    by_id: Option<&crate::graph_store::RowsById>,
    rulings: &[Value],
) -> bool {
    by_id
        .and_then(|by_id| by_id.get(node))
        .is_some_and(|entry| {
            let field = |k: &str| entry.get(k).and_then(Value::as_str);
            crate::gc::paused_reason(
                node,
                field("status").unwrap_or(""),
                field("project"),
                rulings,
            )
            .is_some()
        })
}

fn nudge_pause_hold(home: &AgentsHome, row: &OpenPrRow) -> bool {
    merge_hold_in(home, row, &SweepReads::read(home)) || loop_pause_hold(home, row)
}

/// The node's `dispatch_hold` (plan frontmatter, or the node row when there
/// is no plan), walked up its ancestors as the merge gate walks it. An
/// invalid hold also pauses: the gate refuses that merge too. So does an
/// unreadable graph, which the gate's probe never reads as unheld.
#[cfg(test)]
fn node_dispatch_hold_rows(node: &str, entries: Option<&[Value]>) -> bool {
    node_dispatch_hold_by_id(node, entries.map(rows_by_id).as_ref())
}

#[cfg(test)]
fn rows_by_id(entries: &[Value]) -> crate::graph_store::RowsById {
    crate::graph_store::RowsById::new(std::sync::Arc::new(entries.to_vec()))
}

fn node_dispatch_hold_by_id(node: &str, by_id: Option<&crate::graph_store::RowsById>) -> bool {
    let Some(by_id) = by_id else {
        return true;
    };
    by_id
        .get(node)
        .is_some_and(|entry| crate::backlog_ready::hold_verdict_receipt(entry, by_id).is_some())
}

fn loop_pause_hold(home: &AgentsHome, row: &OpenPrRow) -> bool {
    let subject = crate::fleet_incident::Subject {
        session_ids: vec![row.session_id.clone()],
        node: Some(row.node.clone()),
        territory: None,
        cwd: std::path::Path::new(&row.cwd),
    };
    crate::resume_gate::loop_pause_hold(home, &subject)
}

fn record_pause(
    home: &AgentsHome,
    emitter: &EventEmitter,
    row: &OpenPrRow,
    mut state: LadderState,
    state_param: &LadderState,
    now: i64,
    reason: &str,
) {
    if &state != state_param {
        save_state(home, &row.session_id, &state);
    }
    let pause_due = state
        .last_pause_emit_at
        .is_none_or(|then| now.saturating_sub(then) >= PAUSE_EMIT_FLOOR_S);
    if pause_due {
        let mut fields = serde_json::json!({
            "session_id": row.session_id,
            "node": row.node,
            "pr": row.pr,
        });
        if !reason.is_empty() {
            if let Some(map) = fields.as_object_mut() {
                map.insert("reason".into(), serde_json::json!(reason));
            }
        }
        // The pass goes on when the event write refuses: the state stamp
        // above already carried the pause, and a dropped event line must
        // not fail the row.
        if let Err(e) = emitter.emit("pr_nudge_paused", &fields) {
            eprintln!("pr-nudge: pause event refused: {e}");
        }
        state.last_pause_emit_at = Some(now);
        save_state(home, &row.session_id, &state);
    }
}

/// One row through the decision and its effects. Public so tests can stage
/// the runner instead of the world.
#[allow(clippy::too_many_arguments)]
pub fn apply(
    home: &AgentsHome,
    emitter: &EventEmitter,
    row: &OpenPrRow,
    state_param: &LadderState,
    merge_order_hold: bool,
    grace_secs: i64,
    now: i64,
    runner: Runner,
) {
    let loop_pause = loop_pause_hold(home, row);
    let (action, mut state, status, reason) = decide_with_read(
        row,
        state_param,
        merge_order_hold,
        loop_pause,
        grace_secs,
        now,
        &mut *runner,
    );
    // The saved state read escalated and the decided state does not: activity
    // or a new red head reset the ladder, so the escalation's fleet task
    // closes. A task the ladder no longer argues for must not sit open.
    if state_param.escalated && !state.escalated {
        if let Err(e) = crate::fleet_task::close(
            &crate::provider_cap::questions_path(home),
            "pr-nudge",
            &task_key(row),
            &row.cwd,
            "activity",
            "pr-nudge",
        ) {
            eprintln!("pr-nudge: task close refused: {e}");
        }
    }
    match action {
        NudgeAction::Wait => {
            if &state != state_param {
                save_state(home, &row.session_id, &state);
            }
        }
        NudgeAction::Pause => {
            // A stamped red head must survive the hold, or the wake after
            // the lift would count as a second one.
            record_pause(home, emitter, row, state, state_param, now, reason);
        }
        NudgeAction::Escalate => {
            let key = task_key(row);
            let marker = format!("pr-nudge: {key}");
            let text = if let Some(why) = outside_pr_reason(&status) {
                outside_pr_escalation_text(&marker, &row, &why)
            } else if state.authority_escalated {
                authority_escalation_text(&marker, &row)
            } else if state.green_escalated {
                green_escalation_text(&marker, &row)
            } else {
                escalation_text(&marker, &row.session_id, state.undelivered)
            };
            if let Err(e) = crate::fleet_task::file_once(
                &crate::provider_cap::questions_path(home),
                "pr-nudge",
                &key,
                &row.cwd,
                &text,
                Some(&format!("fno agent session resume {}", row.session_id)),
                Some(&row.node),
            ) {
                eprintln!("pr-nudge: task refused: {e}");
            }
            state.escalated = true;
            save_state(home, &row.session_id, &state);
            let _ = emitter.emit(
                "pr_nudge_escalated",
                &serde_json::json!({
                    "session_id": row.session_id,
                    "node": row.node,
                    "pr": row.pr,
                    "undelivered": state.undelivered,
                }),
            );
        }
        NudgeAction::Mail | NudgeAction::Resume => {
            if nudge_pause_hold(home, row) {
                record_pause(home, emitter, row, state, state_param, now, "held");
                return;
            }
            // Mail and resume are only reachable past `due`, which is where
            // the one status read happened - for a PR row. A dead-worker
            // row carries no PR, so there is no status to read and no
            // actionable gate: the node's open work is the whole message.
            let green_open = status.as_ref().is_some_and(settled_green_open);
            let text = match row.pr {
                Some(_) => {
                    let status = status.expect("mail and resume rungs imply a due row");
                    if !actionable_nudge_status(&status) {
                        if &state != state_param {
                            save_state(home, &row.session_id, &state);
                        }
                        return;
                    }
                    nudge_text(row, &status)
                }
                None => dead_work_text(row),
            };
            let mut resume_argv = vec![
                "fno".to_string(),
                "agent".to_string(),
                "session".to_string(),
                "resume".to_string(),
                row.session_id.clone(),
                "--message".to_string(),
                text.clone(),
                "--from-name".to_string(),
                NUDGE_SENDER.to_string(),
            ];
            // At the row's peak hours the daemon's resume waits: a pause, never
            // an attempt. Mail to a live session still sends.
            let waits = crate::spawn::peak::session_held(home, &row.session_id, now).is_some();
            // The resume's exit code and stderr, when the resume actually
            // ran: the Mail rung only falls back to it, the Resume rung is
            // one.
            let mut resumed_exit: Option<i32> = None;
            let mut resume_stderr = String::new();
            let (code, stdout, landed, fallback) = if action == NudgeAction::Mail {
                let argv = vec![
                    "fno".to_string(),
                    "mail".to_string(),
                    "send".to_string(),
                    "--from-name".to_string(),
                    NUDGE_SENDER.to_string(),
                    "--origin".to_string(),
                    "scheduler".to_string(),
                    row.session_id.clone(),
                    text,
                ];
                let (code, stdout, _) = runner(&argv, "");
                let mut landed = crate::mail_inject::mail_send_accepted(code, &stdout);
                let mut fallback = false;
                // Exit 0 is only a queue acceptance. When the receipt says
                // the lane cannot reach the session (the command prints both
                // `queued (durable)` and `appended (durable)`), remember it;
                // either way the attempt must still have had a chance to
                // land, so the same pass falls back to the
                // content-confirmed resume.
                if !landed {
                    let durable_receipt = crate::mail_inject::mail_send_receipt(&stdout)
                        .contains("durable")
                        || crate::mail_inject::mail_send_queued_for_drain(&stdout);
                    // A busy row is mid-turn: the durable leg delivers at
                    // the next turn (39 of 40 did), and a resume must not
                    // type into a turn. The attempt still counts as
                    // undelivered, so three quiet passes still escalate.
                    if durable_receipt && row.busy {
                        // no stamp, no same-pass fallback
                    } else {
                        if durable_receipt {
                            state.mail_durable = true;
                            if row.harness.as_harness() == Harness::Claude {
                                // The Working resume leg must not enqueue the
                                // same durable message a second time.
                                resume_argv.insert(4, "--message-already-queued".to_string());
                            }
                        }
                        let (resume_code, _, rstderr) = if waits {
                            (
                                crate::resume_gate::RESUME_PAUSED_EXIT,
                                String::new(),
                                String::new(),
                            )
                        } else {
                            runner(&resume_argv, "")
                        };
                        resumed_exit = Some(resume_code);
                        resume_stderr = rstderr;
                        landed = resume_code == 0;
                        fallback = true;
                    }
                }
                (code, stdout, landed, fallback)
            } else {
                let (code, stdout, rstderr) = if waits {
                    (
                        crate::resume_gate::RESUME_PAUSED_EXIT,
                        String::new(),
                        String::new(),
                    )
                } else {
                    runner(&resume_argv, "")
                };
                resumed_exit = Some(code);
                resume_stderr = rstderr;
                (code, stdout, code == 0, false)
            };
            if resumed_exit == Some(crate::resume_gate::RESUME_PAUSED_EXIT) {
                record_pause(home, emitter, row, state, state_param, now, "held");
                return;
            }
            state.attempts += 1;
            if resumed_exit == Some(crate::resume_gate::RESUME_REASSIGNED_EXIT) {
                // The resume refused for a new holder: nudging on would put
                // a second writer on the branch. Wait for activity, and the
                // refusal is not a delivery failure - no undelivered, no
                // operator question. `reassigned` keeps the red-head rung
                // from ever resuming this session over a new holder.
                state.escalated = true;
                state.reassigned = true;
            } else if !landed {
                state.undelivered += 1;
            }
            state.last_nudge_at = Some(now);
            if green_open && landed {
                state.green_nudged = true;
            }
            save_state(home, &row.session_id, &state);
            let receipt_line = crate::mail_inject::mail_send_receipt(&stdout);
            let receipt = if receipt_line.is_empty() {
                format!("exit {code}")
            } else {
                receipt_line.chars().take(200).collect()
            };
            let mut fields = serde_json::json!({
                "session_id": row.session_id,
                "node": row.node,
                "pr": row.pr,
                "action": action.as_str(),
                "attempt": state.attempts,
                "delivered": landed,
                "receipt": receipt,
            });
            if fallback {
                fields["fallback"] = serde_json::json!("resume");
                fields["resume_exit"] = serde_json::json!(resumed_exit.unwrap_or(0));
                if resumed_exit != Some(0) {
                    let r = stderr_reason(&resume_stderr);
                    if !r.is_empty() {
                        fields["resume_reason"] = serde_json::json!(r);
                    }
                }
            }
            if action == NudgeAction::Resume && resumed_exit != Some(0) {
                let r = stderr_reason(&resume_stderr);
                if !r.is_empty() {
                    fields["reason"] = serde_json::json!(r);
                }
            }
            if state.red_head != state_param.red_head {
                if let Some(h) = &state.red_head {
                    fields["red_head"] = serde_json::json!(h);
                }
            }
            let _ = emitter.emit("pr_nudge_sent", &fields);
        }
    }
}

/// The last non-empty stderr line, cut to 200 chars: the reason a failed
/// resume names, read from the command's own words.
fn stderr_reason(stderr: &str) -> String {
    stderr
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .map(|l| l.trim().chars().take(200).collect())
        .unwrap_or_default()
}

/// The fleet-task key for this row: PR rows key on the PR; a dead-worker
/// row carries no PR, so the key names the node and its open work.
fn task_key(row: &OpenPrRow) -> String {
    match row.pr {
        Some(pr) => format!("PR #{pr} on {}", row.node),
        None => format!("dead worker on {}", row.node),
    }
}

/// The nudge body for a dead-worker row (pr: None): the node's open work
/// IS the message. No PR, no status read, no verdict to relay. The text
/// claims nothing it did not measure: no uncommitted-work assertion, and a
/// canonical-checkout row is told to commit nothing there.
fn dead_work_text(row: &OpenPrRow) -> String {
    if crate::canonical_check::is_canonical_checkout(std::path::Path::new(&row.cwd)) {
        return format!(
            "{NUDGE_SENDER_LINE} continue: node {node} is in_progress and its session stopped \
             in the canonical checkout {cwd}. Commit nothing there. Run \
             `fno do target start {node}` and continue the node in its worktree.",
            node = row.node,
            cwd = row.cwd,
        );
    }
    format!(
        "{NUDGE_SENDER_LINE} continue: node {node} is in_progress and its session stopped. \
         Read `git status` in {cwd}; commit only this node's files and drive the node to a PR.",
        node = row.node,
        cwd = row.cwd,
    )
}

/// The one ask for a green PR the merge authority holds. The session needs
/// no nudge: the ruling is the operator's, so the text names the grant
/// subject to rule on and the session it would unblock.
fn authority_escalation_text(marker: &str, row: &OpenPrRow) -> String {
    let pr = row.pr.map(|n| n.to_string()).unwrap_or_default();
    format!(
        "{marker}, session {sid}: PR #{pr} is green and settled, and the merge \
         authority refuses it (no merge grant on this session). Nudges cannot \
         clear that, so none will be sent. To let it merge, rule on the head: \
         `fno inbox decide 'merge-grant:<repo>#{pr}@<head>' <ruling>`.",
        sid = row.session_id,
    )
}

/// The one ask for a green PR a drive nudge did not move: it names the merge
/// command, so whoever rules on it merges or holds in one step.
fn green_escalation_text(marker: &str, row: &OpenPrRow) -> String {
    let pr = row.pr.map(|n| n.to_string()).unwrap_or_default();
    format!(
        "{marker}, session {sid}: PR #{pr} is green and settled, and a drive nudge \
         did not merge it. No more nudges will be sent. Merge it with \
         `fno do pr merge {pr}`, or record a hold.",
        sid = row.session_id,
    )
}

/// The merge gate's own words for an outside-author refusal, when the status
/// receipt carries one. A merge grant cannot clear it, so the ask names the
/// refusal instead of offering the grant ruling.
fn outside_pr_reason(status: &Option<Result<Value, i32>>) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Blocker {
        code: String,
        detail: Option<String>,
    }
    #[derive(serde::Deserialize)]
    struct Decision {
        blockers: Vec<Blocker>,
    }
    #[derive(serde::Deserialize)]
    struct Receipt {
        merge_decision: Decision,
    }
    let payload = status.as_ref()?.as_ref().ok()?;
    let receipt = Receipt::deserialize(payload).ok()?;
    receipt
        .merge_decision
        .blockers
        .into_iter()
        .find(|b| b.code == "outside_pr")
        .map(|b| {
            b.detail
                .unwrap_or_else(|| "the PR author is outside the repo".to_string())
        })
}

fn outside_pr_escalation_text(marker: &str, row: &OpenPrRow, why: &str) -> String {
    let pr = row.pr.map(|n| n.to_string()).unwrap_or_default();
    format!(
        "{marker}, session {sid}: PR #{pr} is green and settled, and the merge \
         gate refuses it: {why}. Nudges cannot clear that, so none will be sent.",
        sid = row.session_id,
    )
}

/// The operator-ask text. Nudges that never landed are named as such, so
/// "3 nudges drew no activity" cannot stand in for nudges the session never
/// saw.
fn escalation_text(marker: &str, sid: &str, undelivered: u32) -> String {
    let note = if undelivered > 0 {
        format!(", and {undelivered} of them never landed in the session")
    } else {
        String::new()
    };
    format!(
        "{marker}, session {sid}: {MAX_ATTEMPTS} nudges drew no activity{note}. \
         The row is kept. Resume it with `fno agent session resume {sid}`, \
         or record a merge order."
    )
}

/// The PR-status read: exit-blind. The command writes its JSON payload to
/// stdout whatever the exit (exit 1 IS the red verdict), so the reader
/// keeps the last non-empty stdout line that parses as a JSON object and
/// reports the exit code only when no line parses.
fn read_status(row: &OpenPrRow, runner: Runner) -> Result<Value, i32> {
    // The caller gates on `row.pr.is_some()` (decide_with_read); this
    // function is never reached for a dead-worker row.
    let pr = row.pr.expect("read_status is only reached for a pr row");
    let argv = vec![
        "fno".to_string(),
        "do".to_string(),
        "pr".to_string(),
        "status".to_string(),
        pr.to_string(),
    ];
    let (code, stdout, _) = runner(&argv, &row.cwd);
    // Reverse scan: the payload is the last JSON object line on stdout.
    let mut parsed = None;
    for line in stdout.lines().rev() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
            if v.is_object() {
                parsed = Some(v);
                break;
            }
        }
    }
    parsed.ok_or(code)
}

/// The head whose settled red this payload names, when it names one: an
/// OPEN, settled, red payload with a non-empty head. Every other payload
/// buys no red wake.
fn settled_red_head(payload: &Value) -> Option<String> {
    let head = payload.get("head").and_then(Value::as_str)?;
    if head.is_empty() {
        return None;
    }
    match (
        payload.get("verdict").and_then(Value::as_str),
        payload.get("settled").and_then(Value::as_bool),
        payload.get("pr_state").and_then(Value::as_str),
    ) {
        (Some("red"), Some(true), Some("OPEN")) => Some(head.to_string()),
        _ => None,
    }
}

fn actionable_nudge_status(status: &Result<Value, i32>) -> bool {
    let Ok(payload) = status else {
        return false;
    };
    let settled = payload.get("settled").and_then(Value::as_bool) == Some(true);
    let actionable_verdict = matches!(
        payload.get("verdict").and_then(Value::as_str),
        Some("red" | "green")
    );
    let open = payload.get("pr_state").and_then(Value::as_str) == Some("OPEN");
    settled && actionable_verdict && open
}

/// The status read settled green on an OPEN PR: the one shape whose
/// remaining gate is a person's verdict rather than this worker's next
/// push. A red payload never parks; the red-head rung owns that wake.
/// The draft bit rides the same tail, so one parse feeds both park inputs.
fn settled_green_open(status: &Result<Value, i32>) -> bool {
    park_tail(status).is_some_and(|t| {
        t.settled == Some(true)
            && t.verdict.as_deref() == Some("green")
            && t.pr_state.as_deref() == Some("OPEN")
    })
}

fn park_tail(status: &Result<Value, i32>) -> Option<crate::pr_status::de::StatusParkTail> {
    let payload = status.as_ref().ok()?;
    serde_json::from_value(payload.clone()).ok()
}

/// The newest run row for `node` terminated with a Done* reason. Newest
/// wins because run rows read in commit order: a row without a
/// termination_reason is an in-flight run, and it unparks the row. A
/// Done* termination is the loop's own conclusion, so after it a green PR
/// owes this worker no drive order. No file read settles the park alone;
/// the caller joins it with the status shape.
fn newest_run_terminal_rows(rows: &[Value], node: &str) -> bool {
    rows.iter()
        .rev()
        .find_map(|row| {
            let run: RunTail = serde_json::from_value(row.clone()).ok()?;
            (run.graph_node_id.as_deref() == Some(node)).then_some(run)
        })
        .and_then(|run| run.termination_reason)
        .is_some_and(|reason| reason.starts_with("Done"))
}

/// One run row's fields the park reads, parsed once at the boundary
/// (docs/rust-style.md R1).
#[derive(Deserialize)]
struct RunTail {
    #[serde(default)]
    graph_node_id: Option<String>,
    #[serde(default)]
    termination_reason: Option<String>,
}

/// The file-reading half of [`newest_run_terminal_rows`]. The same
/// test-root guard the merge gate's `run_plan_path` carries: the run store
/// is global history, so an undeclared test process answers false instead
/// of reading the operator's runs.
fn newest_run_terminal(cwd: &std::path::Path, node: &str) -> bool {
    if cfg!(test) && !crate::paths::test_root_declared() {
        return false;
    }
    let rows = crate::loopcheck::run_rows(&crate::paths_cli::global_events_json(cwd));
    newest_run_terminal_rows(&rows, node)
}

/// The merge-authority hold, read from the receipt the status read already
/// carried: the authority fold's own codes name a run, posture or author
/// that forbids the merge, so driving it repeats a refusal. A CI verdict word is
/// also a refused blocker but the worker owns the next push, so only the
/// authority codes hold. Returns `(refused, authority_only)`: `refused` when
/// any blocker is an authority code, `authority_only` when every blocker is
/// one. An unread status or a stripped follower row (no merge_decision key)
/// reads `(false, false)`: fail toward today's behavior.
fn authority_refusal(status: &Result<Value, i32>) -> (bool, bool) {
    const AUTHORITY_CODES: [&str; 4] = [
        "per_run_no_merge",
        "auto_merge_disabled",
        "posture_floor",
        "outside_pr",
    ];
    let Ok(payload) = status else {
        return (false, false);
    };
    let Some(blockers) = payload
        .get("merge_decision")
        .and_then(|m| m.get("blockers"))
        .and_then(Value::as_array)
    else {
        return (false, false);
    };
    let is_authority = |b: &Value| {
        b.get("code")
            .and_then(Value::as_str)
            .is_some_and(|code| AUTHORITY_CODES.contains(&code))
    };
    let refused = blockers.iter().any(is_authority);
    (refused, refused && blockers.iter().all(is_authority))
}

/// The nudge body: the order to drive, plus the PR's own verdict, head and
/// failing checks so the session starts the fix round without a round
/// trip.
fn nudge_text(row: &OpenPrRow, status: &Result<Value, i32>) -> String {
    // Same gate as read_status: this renders a PR row's body only.
    let pr = row.pr.expect("nudge_text is only reached for a pr row");
    let node = &row.node;
    let body = match status {
        Err(code) => format!(
            "continue: PR #{pr} on node {node} is open and not merged. Drive it to merge. \
             fno do pr status {pr}: pr status unread (exit {code})"
        ),
        Ok(payload) => {
            let verdict = payload
                .get("verdict")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let settled = payload
                .get("settled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let head = payload
                .get("head")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let head12: String = head.chars().take(12).collect();
            let failures = render_failures(payload, pr);
            if settled && verdict == "red" && settled_red_head(payload).is_some() {
                format!(
                    "continue: PR #{pr} on node {node} settled red at {head12}. \
                     Fix the failing checks, push, and drive it to merge. Failing: {failures}"
                )
            } else {
                let mut text = format!(
                    "continue: PR #{pr} on node {node} is open and not merged. Drive it to merge. \
                     fno do pr status {pr}: {verdict} {} @ {head12}",
                    if settled { "settled" } else { "unsettled" }
                );
                if !failures.is_empty() {
                    text.push_str(". Failing: ");
                    text.push_str(&failures);
                }
                text
            }
        }
    };
    format!("{NUDGE_SENDER_LINE} {body}")
}

/// The failing checks as one ` | `-joined string. A settled red with no
/// failure detail points at the command; any other shape renders empty so the
/// caller skips the suffix.
fn render_failures(payload: &Value, pr: u64) -> String {
    let Some(items) = payload.get("failures").and_then(Value::as_array) else {
        if settled_red_head(payload).is_some() {
            return format!("see `fno do pr status {pr}`");
        }
        return String::new();
    };
    let rendered: Vec<String> = items.iter().map(failure_item).collect();
    if rendered.is_empty() {
        if settled_red_head(payload).is_some() {
            return format!("see `fno do pr status {pr}`");
        }
        return String::new();
    }
    rendered.join(" | ")
}

/// One failing check as one backticked span, at most 160 characters:
/// `<check> [<step>]: <first_error>`, with `...` marking a cut error.
fn failure_item(entry: &Value) -> String {
    const MAX: usize = 160;
    // The check and step names are workflow-controlled, so they pass the
    // same cleaner as the error line: a crafted label must not close the
    // span and speak as the operator.
    let check = entry
        .get("check")
        .and_then(Value::as_str)
        .map(clean_label)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "?".to_string());
    let step = entry
        .get("step")
        .and_then(Value::as_str)
        .map(clean_label)
        .filter(|s| !s.is_empty())
        .unwrap_or_default();
    let mut body = String::from(check);
    if !step.is_empty() {
        body.push_str(" [");
        body.push_str(&step);
        body.push(']');
    }
    if let Some(err) = entry
        .get("first_error")
        .and_then(Value::as_str)
        .and_then(clean_first_error)
    {
        // item = backtick + body + ": " + err + backtick <= 160.
        let budget = MAX.saturating_sub(4 + body.chars().count());
        if err.chars().count() <= budget {
            body.push_str(": ");
            body.push_str(&err);
        } else if budget >= 8 {
            let cut: String = err.chars().take(budget - 3).collect();
            body.push_str(": ");
            body.push_str(&cut);
            body.push_str("...");
        }
    }
    if body.chars().count() > MAX - 2 {
        let cut: String = body.chars().take(MAX - 5).collect();
        body = format!("{cut}...");
    }
    format!("`{body}`")
}

/// The error line for one item: ANSI stripped, first non-empty line,
/// backticks removed.
fn clean_first_error(err: &str) -> Option<String> {
    let cleaned = clean_label(err);
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// One workflow-controlled label (check, step, or error line) made safe
/// for the mail body: ANSI stripped, first non-empty line, backticks
/// removed.
fn clean_label(label: &str) -> String {
    crate::claude_ask::strip_ansi_csi(label)
        .lines()
        .map(|l| l.trim().replace('`', ""))
        .find(|l| !l.is_empty())
        .unwrap_or_default()
}

/// The live decision store this home's node sits under: the graph
/// decisions merged with the journal's rows, retired/superseded rows
/// already dropped. `None` when neither leg is readable.
/// `graph_rows`, when the sweep already holds them, answer the expiry pass
/// in memory instead of a by-id re-read of every node a decision names.
fn live_decisions(
    home: &AgentsHome,
    graph_rows: Option<&[Value]>,
) -> Option<crate::decision_index::Index> {
    #[cfg(test)]
    DECISION_READS.with(|n| n.set(n.get() + 1));
    // The state dir is where the decisions journal, its store and the graph
    // live; the read merges the graph decisions with the journal's rows.
    let state_dir = home
        .root()
        .parent()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(".fno"));
    let graph = crate::state_layout::graph_anchor(&state_dir);
    let jsonl = state_dir.join("decisions.jsonl");
    match graph_rows {
        Some(rows) => crate::decision_index::read_store_live_with(&graph, &jsonl, rows),
        None => crate::decision_index::read_store_live(&graph, &jsonl).ok(),
    }
}

#[cfg(test)]
thread_local! {
    static DECISION_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The merge-order pause (the only allowed one): a live decision with the
/// subject `merge-order:<node>:after:<lead>` names this node, and the lead
/// node is not done yet. A retracted or superseded decision does not count
/// (`derive_live` retires both).
fn merge_order_hold(
    home: &AgentsHome,
    index: Option<&crate::decision_index::Index>,
    node: &str,
) -> bool {
    let subject_prefix = format!("merge-order:{node}:after:");
    let Some(index) = index else {
        return false;
    };
    let mut newest: Option<(String, String, String)> = None; // (ts, decision_id, lead)
    for row in &index.rows {
        let subject = row.get("subject").and_then(Value::as_str).unwrap_or("");
        if !subject.starts_with(&subject_prefix) {
            continue;
        }
        let did = row.get("decision_id").and_then(Value::as_str).unwrap_or("");
        let ts = row.get("ts").and_then(Value::as_str).unwrap_or("");
        let take = match &newest {
            None => true,
            Some((best_ts, _, _)) => ts >= best_ts.as_str(),
        };
        if take {
            newest = Some((
                ts.to_string(),
                did.to_string(),
                subject[subject_prefix.len()..].to_string(),
            ));
        }
    }
    let Some((_, _did, lead)) = newest else {
        return false;
    };
    if lead.is_empty() {
        return false;
    }
    // The lead must still be open work for the hold to stand.
    !crate::gc_sweep::read_graph_entries(home)
        .and_then(|g| g.statuses.get(&lead).cloned())
        .is_some_and(|status| status == "done")
}

/// The owner's per-PR hold (`pr-hold:<slug>#<pr>`, `HOLD_DECISION`): the
/// same subject the authorized-merge gate itself refuses on
/// (`pr_admission::pr_hold`). A worker whose PR carries this hold must get
/// no nudge to drive it to merge - the hold forbids exactly that. Read in
/// process from the live decision store rather than through the gate's own
/// `gh`-fetched probe, so a held row costs the ladder one local `git
/// remote` read, never a network call. A row with no PR yet has nothing to
/// hold.
/// A release freeze holds every off-pin PR of its repo until the user lifts
/// it, so nudging the owner to merge one only repeats a refusal.
fn merge_freeze_hold(home: &AgentsHome, row: &OpenPrRow) -> bool {
    let Some(pr) = row.pr else {
        return false;
    };
    let slug = crate::backlog::pr_link::resolve_current_repo_slug(Some(&row.cwd));
    crate::merge_freeze::holds_pr(home, pr, slug.as_deref())
}

/// The question-board hold: the stop gate's own open-question predicate
/// (`scan_open_holds`) over the journal union the gate reads. A session
/// parked on an open operator question cannot finish its loop; waking it to
/// drive a merge repeats the block the gate already emitted.
fn question_hold(row: &OpenPrRow) -> bool {
    let mut journals = vec![
        crate::paths::events_path(std::path::Path::new(&row.cwd)),
        crate::loopcheck::global_events_path(),
    ];
    if let Some(canon) = crate::paths::canonical_repo_root(std::path::Path::new(&row.cwd)) {
        let canonical_journal = crate::paths::events_path(&canon);
        if !journals.contains(&canonical_journal) {
            journals.push(canonical_journal);
        }
    }
    // The machine index joins the fold, so this predicate agrees with the
    // stop gate's hold fold: a question the bus beat closed store-side
    // holds neither the gate nor the nudge.
    let index = crate::outstanding::sources(std::path::Path::new(&row.cwd)).questions;
    if !journals.contains(&index) {
        journals.push(index);
    }
    question_hold_in(row, &journals)
}

/// The same predicate over caller-staged journals, so tests can stage the
/// world the way `plan_with` stages the runner.
fn question_hold_in(row: &OpenPrRow, journals: &[std::path::PathBuf]) -> bool {
    let cwd = std::path::Path::new(&row.cwd);
    !crate::loopcheck::scan_open_holds(journals, &row.session_id, &row.node, &|id| {
        crate::loopcheck::node_is_done(cwd, id)
    })
    .is_empty()
}

fn authorized_merge_hold(index: Option<&crate::decision_index::Index>, row: &OpenPrRow) -> bool {
    let Some(pr) = row.pr else {
        return false;
    };
    let Some(slug) = crate::backlog::pr_link::resolve_current_repo_slug(Some(&row.cwd)) else {
        return false;
    };
    let Some(index) = index else {
        return false;
    };
    let subject = crate::pr_admission::hold_subject(&slug, pr);
    index.rows.iter().any(|r| {
        r.get("subject").and_then(Value::as_str) == Some(subject.as_str())
            && crate::pr_admission::is_hold_text(
                r.get("decision").and_then(Value::as_str).unwrap_or(""),
            )
    })
}

/// The session id is the state filename: hex and dashes only, so a stray
/// registry value can never write outside the dir.
fn valid_sid(sid: &str) -> bool {
    !sid.is_empty() && sid.len() <= 64 && sid.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

fn state_path(home: &AgentsHome, sid: &str) -> Option<std::path::PathBuf> {
    if !valid_sid(sid) {
        return None;
    }
    Some(home.pr_nudge_dir().join(format!("{sid}.json")))
}

fn load_state(home: &AgentsHome, sid: &str) -> LadderState {
    let Some(path) = state_path(home, sid) else {
        return LadderState::default();
    };
    std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save_state(home: &AgentsHome, sid: &str, state: &LadderState) {
    let Some(path) = state_path(home, sid) else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(bytes) = serde_json::to_vec(state) {
        let _ = std::fs::write(path, bytes);
    }
}

/// Drop the state files of sessions no longer carrying an open PR: the
/// ladder left the row, so its budget must not survive to a later
/// assignment of the same session id.
fn cleanup_state_files(home: &AgentsHome, rows: &[OpenPrRow]) {
    let dir = home.pr_nudge_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let live: std::collections::HashSet<String> = rows
        .iter()
        .map(|r| format!("{}.json", r.session_id))
        .collect();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.ends_with(".json") || live.contains(name) {
            continue;
        }
        let _ = std::fs::remove_file(entry.path());
    }
}

/// Everything one pass needs to decide: the input built the same way for
/// the daemon arm and the dry run, plus the status read a due row took.
/// The fourth tuple slot names why a Pause fired (`held` for the
/// pre-existing hold set, `terminated_run` or `draft_pr` for the user-gate
/// parks), so the pause event carries it.
fn decide_with_read(
    row: &OpenPrRow,
    state_param: &LadderState,
    merge_order_hold: bool,
    loop_pause_hold: bool,
    grace_secs: i64,
    now: i64,
    runner: Runner,
) -> (
    NudgeAction,
    LadderState,
    Option<Result<Value, i32>>,
    &'static str,
) {
    let run_terminated = newest_run_terminal(std::path::Path::new(&row.cwd), &row.node);
    let mut input = NudgeInput {
        state: state_param.clone(),
        transcript_age_s: row.transcript_age_s,
        last_activity_at: row.transcript_age_s.map(|age| now.saturating_sub(age)),
        merge_order_hold: merge_order_hold || loop_pause_hold,
        grace_secs,
        now,
        live: row.live,
        busy: row.busy,
        red_head: None,
        merge_refused: false,
        merge_authority_only: false,
        run_terminated,
        pr_draft: false,
        settled_green_open: false,
    };
    let mut status = None;
    // ponytail: one status read per due row per retire pass (300 s), and an
    // escalated row is due every pass. Read escalated rows once per grace if the
    // gh budget runs hot. A dead-worker row carries no PR: no read, no red
    // head - the node's open work is the whole reason for the nudge. A held
    // row (merge order, authorized-merge pr-hold, loop pause, or question
    // hold) also skips the read: the decision is Pause either way, and the
    // read is a wasted `gh`-touching call for a row the ladder already knows
    // not to nudge. A user-gate row is unheld by definition, so it takes
    // the read: the draft bit and the settled-green shape live in the
    // payload, and without them the park cannot fire. A refusal leg from
    // the receipt needs the read, so it lands only on a due row the
    // earlier holds did not catch.
    if !input.merge_order_hold && due(&input) && row.pr.is_some() {
        let s = read_status(row, runner);
        input.red_head = s.as_ref().ok().and_then(settled_red_head);
        (input.merge_refused, input.merge_authority_only) = authority_refusal(&s);
        // A good read that no longer shows the authority hold (a grant
        // landed, or the PR moved) lifts the one ask, so the ladder is armed
        // again. An unreadable status never lifts it.
        if s.is_ok() && !input.merge_authority_only && input.state.authority_escalated {
            input.state.authority_escalated = false;
            input.state.escalated = false;
        }
        let tail = park_tail(&s);
        input.pr_draft = tail.as_ref().and_then(|t| t.draft).unwrap_or(false);
        input.settled_green_open = settled_green_open(&s);
        // A good read that no longer shows a settled green open PR (a push
        // moved the head, or it merged) re-arms the green rung.
        if s.is_ok() && !input.settled_green_open {
            input.state.green_nudged = false;
            if input.state.green_escalated {
                input.state.green_escalated = false;
                input.state.escalated = false;
            }
        }
        status = Some(s);
    }
    let (action, state) = decide(&input);
    let reason = match action {
        NudgeAction::Pause if input.merge_order_hold || input.merge_refused => "held",
        NudgeAction::Pause if input.run_terminated => "terminated_run",
        NudgeAction::Pause => "draft_pr",
        _ => "",
    };
    (action, state, status, reason)
}

/// The DRY-RUN plan: decisions only, no effect, no state write. Staged
/// over the caller's runner so the dry run and the daemon arm cannot
/// disagree. The action strings match [`NudgeAction::as_str`] so a
/// rehearsal reads like the real arm's events.
pub fn plan_with(
    home: &AgentsHome,
    rows: &[OpenPrRow],
    grace_secs: i64,
    runner: Runner,
) -> Vec<(String, String)> {
    let now = crate::daemon::now_epoch_secs();
    let reads = SweepReads::read(home);
    rows.iter()
        .map(|row| {
            let state = load_state(home, &row.session_id);
            let merge_order = merge_hold_in(home, row, &reads);
            let loop_paused = loop_pause_hold(home, row);
            let action = decide_with_read(
                row,
                &state,
                merge_order,
                loop_paused,
                grace_secs,
                now,
                &mut *runner,
            )
            .0;
            (row.id.clone(), action.as_str().to_string())
        })
        .collect()
}

/// The dry run with the production runner.
pub fn plan(home: &AgentsHome, rows: &[OpenPrRow], grace_secs: i64) -> Vec<(String, String)> {
    plan_with(home, rows, grace_secs, &mut ladder_run)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(live: bool) -> OpenPrRow {
        OpenPrRow {
            id: "worker-a".into(),
            session_id: "11111111-2222-3333-4444-555555555555".into(),
            harness: "claude".into(),
            node: "x-node".into(),
            pr: Some(1943),
            cwd: "/tmp/wt".into(),
            transcript_age_s: Some(1000),
            live,
            busy: false,
        }
    }

    fn dead_row() -> OpenPrRow {
        OpenPrRow {
            pr: None,
            live: false,
            ..row(false)
        }
    }

    /// A lead's `hold-set` writes `dispatch_hold`, on the node row when the
    /// node has no plan. The nudge must read it: a held node got "drive it to
    /// merge" retries the merge gate would refuse. The same predicate family
    /// holds the user-gate park (the newest Done* run row, the draft
    /// bit, the settled-green shape, and the red head that never parks), so
    /// the pause arm's rows all pin here rather than as separate
    /// declarations: the G3 net cap is 0.
    #[test]
    fn the_pause_predicates_hold_the_nudge() {
        {
            // A green PR held only by the merge authority (the run ended with
            // --no-merge): one operator ask, then the ladder waits.
            let held = |state: LadderState, activity: Option<i64>| crate::pr_nudge::NudgeInput {
                state,
                transcript_age_s: Some(1_000),
                last_activity_at: activity,
                merge_order_hold: false,
                grace_secs: 900,
                now: 1_900,
                live: true,
                busy: false,
                red_head: None,
                merge_refused: true,
                merge_authority_only: true,
                run_terminated: true,
                pr_draft: false,
                settled_green_open: true,
            };
            let (first, state) = decide(&held(LadderState::default(), None));
            assert_eq!(first, NudgeAction::Escalate);
            assert!(state.escalated && state.authority_escalated);
            let (second, state) = decide(&held(state.clone(), None));
            assert_eq!(second, NudgeAction::Wait);
            // A reply from the session does not re-arm the ask.
            let replied = LadderState {
                last_nudge_at: Some(1_000),
                ..state.clone()
            };
            let (third, _) = decide(&held(replied, Some(1_800)));
            assert_eq!(third, NudgeAction::Wait);
            // A CI or review blocker riding along keeps the plain pause.
            let mixed = crate::pr_nudge::NudgeInput {
                merge_authority_only: false,
                ..held(LadderState::default(), None)
            };
            assert_eq!(decide(&mixed).0, NudgeAction::Pause);
        }
        {
            // An outside-PR refusal holds like any authority code; a CI
            // blocker riding along keeps the plain pause.
            let status =
                |blockers: Value| Ok(serde_json::json!({"merge_decision": {"blockers": blockers}}));
            let outside = serde_json::json!([{"code": "outside_pr"}]);
            assert_eq!(authority_refusal(&status(outside.clone())), (true, true));
            let mut both = outside.as_array().unwrap().clone();
            both.push(serde_json::json!({"code": "ci_red"}));
            assert_eq!(authority_refusal(&status(both.into())), (true, false));
            let named = Some(status(serde_json::json!([
                {"code": "outside_pr", "detail": "author is CONTRIBUTOR"}
            ])));
            assert_eq!(
                outside_pr_reason(&named).as_deref(),
                Some("author is CONTRIBUTOR")
            );
        }
        let hold = serde_json::json!({
            "reason": "main cli-ci red", "release_when": "main green",
            "review_on": "2099-01-01", "set_by": "lead"
        });
        let rows = vec![
            serde_json::json!({"id": "x-held", "dispatch_hold": hold}),
            serde_json::json!({"id": "x-child", "parent": "x-held"}),
            serde_json::json!({"id": "x-free"}),
        ];
        assert!(node_dispatch_hold_rows("x-held", Some(&rows)));
        assert!(node_dispatch_hold_rows("x-child", Some(&rows)));
        assert!(!node_dispatch_hold_rows("x-free", Some(&rows)));
        assert!(!node_dispatch_hold_rows("x-missing", Some(&rows)));
        assert!(
            node_dispatch_hold_rows("x-free", None),
            "an unreadable graph never reads as unheld"
        );

        // The heritage specimen: a deferred node, or a live project pause,
        // sends the ladder nothing.
        let by_id = rows_by_id(&[
            serde_json::json!({"id": "n-held", "status": "deferred", "project": "etl"}),
            serde_json::json!({"id": "x-etl", "status": "in_review", "project": "etl"}),
            serde_json::json!({"id": "x-fno", "status": "in_review", "project": "fno"}),
        ]);
        let pause = vec![serde_json::json!({
            "subject": "etl", "decision_id": "D3862", "ts": "2026-12-09T22:24:25Z",
            "decision": "ReadyRule (etl) work is paused: no dispatch, no resume, no PR nudges"
        })];
        assert!(paused_node("n-held", Some(&by_id), &[]));
        assert!(!paused_node("x-etl", Some(&by_id), &[]));
        assert!(paused_node("x-etl", Some(&by_id), &pause));
        assert!(!paused_node("x-fno", Some(&by_id), &pause));

        // One sweep reads the decision index once, however many rows it holds.
        let sweep_dir = tempfile::tempdir().unwrap();
        let sweep_home = AgentsHome::at(sweep_dir.path().join("agents"));
        DECISION_READS.with(|n| n.set(0));
        let reads = SweepReads::read(&sweep_home);
        for _ in 0..15 {
            let _ = merge_order_hold(&sweep_home, reads.decisions.as_ref(), "x-a");
        }
        assert_eq!(DECISION_READS.with(|n| n.get()), 1);

        // The terminal-run lookup: newest entry per node wins.
        let done = serde_json::json!({
            "graph_node_id": "x-node",
            "termination_reason": "DonePRGreen",
        });
        let inflight = serde_json::json!({
            "graph_node_id": "x-node",
            "termination_reason": serde_json::Value::Null,
        });
        let nowork = serde_json::json!({
            "graph_node_id": "x-node",
            "termination_reason": "NoWork",
        });
        let other = serde_json::json!({
            "graph_node_id": "x-other",
            "termination_reason": "DonePRGreen",
        });
        assert!(newest_run_terminal_rows(&[done.clone()], "x-node"));
        assert!(
            !newest_run_terminal_rows(&[done.clone(), inflight.clone()], "x-node"),
            "a newer in-flight run unparks the row"
        );
        assert!(
            newest_run_terminal_rows(&[inflight.clone(), done.clone()], "x-node"),
            "a newer Done* run parks it again"
        );
        assert!(!newest_run_terminal_rows(&[nowork], "x-node"));
        assert!(
            newest_run_terminal_rows(&[done.clone(), other], "x-node"),
            "a newer run for another node is skipped, not a verdict for this one"
        );

        // The park: terminated or draft + settled green open pauses,
        // whatever the budget spent; a red head still wakes with one
        // re-armed attempt; a plain green with neither truth still wakes.
        let park_input =
            |run_terminated: bool, pr_draft: bool, green: bool| crate::pr_nudge::NudgeInput {
                state: LadderState::default(),
                transcript_age_s: Some(1_000),
                last_activity_at: None,
                merge_order_hold: false,
                grace_secs: 900,
                now: 1_900,
                live: true,
                busy: false,
                red_head: None,
                merge_refused: false,
                merge_authority_only: false,
                run_terminated,
                pr_draft,
                settled_green_open: green,
            };
        assert_eq!(decide(&park_input(true, false, true)).0, NudgeAction::Pause);
        assert_eq!(decide(&park_input(false, true, true)).0, NudgeAction::Pause);
        let spent = crate::pr_nudge::NudgeInput {
            state: LadderState {
                attempts: MAX_ATTEMPTS,
                ..LadderState::default()
            },
            ..park_input(true, false, true)
        };
        assert_eq!(
            decide(&spent).0,
            NudgeAction::Pause,
            "the park outranks the operator escalation"
        );
        let red = crate::pr_nudge::NudgeInput {
            red_head: Some("0123456789abcdef".to_string()),
            settled_green_open: false,
            ..park_input(true, false, false)
        };
        let (action, state) = decide(&red);
        assert!(
            matches!(action, NudgeAction::Mail | NudgeAction::Resume),
            "the red-head wake survives a terminal run"
        );
        assert_eq!(state.attempts, MAX_ATTEMPTS - 1, "one red wake re-arms");
        assert_eq!(decide(&park_input(false, false, true)).0, NudgeAction::Mail);
        let stopped = crate::pr_nudge::NudgeInput {
            live: false,
            ..park_input(false, false, true)
        };
        assert_eq!(decide(&stopped).0, NudgeAction::Resume);

        // A green PR the session was already nudged to drive: one ask, then
        // the ladder waits, and the session's reply never re-arms it.
        let nudged = LadderState {
            green_nudged: true,
            last_nudge_at: Some(1_000),
            ..LadderState::default()
        };
        let green = |state: LadderState, activity: Option<i64>| crate::pr_nudge::NudgeInput {
            state,
            last_activity_at: activity,
            ..park_input(false, false, true)
        };
        let (first, state) = decide(&green(nudged, None));
        assert_eq!(first, NudgeAction::Escalate);
        assert!(state.escalated && state.green_escalated);
        let replied = LadderState {
            last_nudge_at: Some(1_000),
            ..state
        };
        assert_eq!(decide(&green(replied, Some(1_800))).0, NudgeAction::Wait);
    }

    /// The status payload the real command writes to stdout whatever the exit
    /// (`_status.py` writes the human line to stderr, the JSON to stdout).
    fn status_payload(verdict: &str, settled: bool, head: &str) -> String {
        format!(
            "{{\"pr\":\"1943\",\"pr_state\":\"OPEN\",\"verdict\":\"{verdict}\",\
             \"settled\":{settled},\"head\":\"{head}\"}}"
        )
    }

    fn status_with_failures(verdict: &str, settled: bool, head: &str, failures: &str) -> String {
        format!(
            "{{\"pr\":\"1943\",\"pr_state\":\"OPEN\",\"verdict\":\"{verdict}\",\
             \"settled\":{settled},\"head\":\"{head}\",\"failures\":{failures}}}"
        )
    }

    /// The last event of `kind` on this home's log, framed `{ts, type,
    /// source, data}` by the unified envelope.
    fn last_event(home: &AgentsHome, kind: &str) -> Value {
        let text = crate::events::committed_journal_text(&home.events_jsonl());
        text.lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter(|v| v.get("type").and_then(Value::as_str) == Some(kind))
            .last()
            .unwrap()
    }

    #[test]
    fn a_resume_at_peak_waits_and_spends_no_attempt() {
        // Monday 2026-12-28T08:00:00Z, inside the shipped z.ai window.
        const PEAK: i64 = 1_798_444_800;
        let r = dead_row();
        let root = tempfile::tempdir().unwrap();
        let home = AgentsHome::at(root.path().to_path_buf());
        std::fs::write(
            home.registry_json(),
            format!(
                r#"{{"schema_version":{},"entries":[{{"name":"w","harness":"claude","provider":"zai","cwd":"/tmp","status":"live","created_at":"2026-01-01T00:00:00Z","harness_session_id":"{}"}}]}}"#,
                crate::state::REGISTRY_SCHEMA_VERSION,
                r.session_id
            ),
        )
        .unwrap();
        let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
        let mut calls = 0;
        let mut runner = |_argv: &[String], _cwd: &str| -> (i32, String, String) {
            calls += 1;
            (0, String::new(), String::new())
        };
        let fresh = LadderState::default();
        apply(&home, &emitter, &r, &fresh, false, 900, PEAK, &mut runner);
        assert_eq!(load_state(&home, &r.session_id).attempts, 0);
        // The first pass after the window wakes it.
        let after = PEAK + 2 * 3_600;
        apply(&home, &emitter, &r, &fresh, false, 900, after, &mut runner);
        assert_eq!(load_state(&home, &r.session_id).attempts, 1);
        assert_eq!(calls, 1);
    }

    #[test]
    fn ladder_rows() {
        // AC2-HP: a hosted receipt lands; no fallback runs.
        let mut text_runner_calls: Vec<Vec<String>> = Vec::new();
        let mut runner = |argv: &[String], _cwd: &str| -> (i32, String, String) {
            text_runner_calls.push(argv.to_vec());
            if argv.contains(&"do".to_string()) {
                (
                    0,
                    status_payload("green", true, "0123456789abcdef"),
                    String::new(),
                )
            } else if argv.contains(&"send".to_string()) {
                (0, "msg-1 accepted-new-turn\n".into(), String::new())
            } else {
                (0, String::new(), String::new())
            }
        };
        let home = AgentsHome::at(std::env::temp_dir().join("fno-pn-mail"));
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());
        let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
        apply(
            &home,
            &emitter,
            &row(true),
            &LadderState::default(),
            false,
            900,
            1900,
            &mut runner,
        );
        assert_eq!(text_runner_calls.len(), 2);
        assert!(text_runner_calls[0].contains(&"do".to_string()));
        let mail = &text_runner_calls[1];
        assert_eq!(mail[1], "mail");
        assert_eq!(mail[2], "send");
        assert_eq!(
            mail.get(3..7).unwrap_or(&[]),
            &[
                "--from-name".to_string(),
                "fno/pr-nudge".to_string(),
                "--origin".to_string(),
                "scheduler".to_string(),
            ][..]
        );
        let mail_text = mail.get(8).map(String::as_str).unwrap_or("");
        assert!(mail_text.starts_with("Automatic retry from the fno daemon pr-nudge arm"));
        assert!(mail_text.contains("PR #1943"));
        assert!(mail_text.contains("green settled @ 0123456789ab"));
        let saved = load_state(&home, &row(true).session_id);
        assert_eq!(saved.attempts, 1);
        assert_eq!(saved.undelivered, 0);
        assert!(!saved.mail_durable);
        let ev = last_event(&home, "pr_nudge_sent");
        assert_eq!(ev["data"]["delivered"], serde_json::json!(true));
        assert_eq!(ev["data"]["receipt"], "msg-1 accepted-new-turn");
        assert!(ev["data"].get("fallback").is_none());
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());

        let r = row(false);
        let settled = status_payload("green", true, "0123456789abcdef");
        let mut resume_argv = None;
        let mut runner = |argv: &[String], _cwd: &str| -> (i32, String, String) {
            if argv.contains(&"do".to_string()) {
                (0, settled.clone(), String::new())
            } else if argv.contains(&"resume".to_string()) {
                resume_argv = Some(argv.to_vec());
                (0, String::new(), String::new())
            } else {
                (0, String::new(), String::new())
            }
        };
        let home = AgentsHome::at(std::env::temp_dir().join("fno-pn-resume"));
        let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
        apply(
            &home,
            &emitter,
            &r,
            &LadderState::default(),
            false,
            900,
            1900,
            &mut runner,
        );
        let resume = resume_argv.expect("settled status should resume a stopped row");
        assert!(resume[6].starts_with("Automatic retry from the fno daemon pr-nudge arm"));
        assert!(!resume[6].contains("<fno_mail"));
        assert_eq!(&resume[resume.len() - 2..], &["--from-name", NUDGE_SENDER]);
        let _ = std::fs::remove_dir_all(std::env::temp_dir().join("fno-pn-resume"));

        // AC3-HP: a pr: None row due for a nudge runs exactly one
        // `fno agent session resume <sid> --message continue: node ...` and
        // never runs `fno do pr status`. The event carries pr: null.
        let mut calls: Vec<Vec<String>> = Vec::new();
        let mut runner = |argv: &[String], _cwd: &str| -> (i32, String, String) {
            calls.push(argv.to_vec());
            (0, String::new(), String::new())
        };
        let r = dead_row();
        let home = AgentsHome::at(std::env::temp_dir().join("fno-pn-dead"));
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());
        let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
        apply(
            &home,
            &emitter,
            &r,
            &LadderState::default(),
            false,
            900,
            1900,
            &mut runner,
        );
        assert_eq!(calls.len(), 1, "one resume, no status read: {calls:?}");
        assert_eq!(&calls[0][1..4], &["agent", "session", "resume"]);
        assert_eq!(calls[0][4], r.session_id);
        assert_eq!(calls[0][5], "--message");
        assert_eq!(&calls[0][7..9], &["--from-name", NUDGE_SENDER]);
        let text = &calls[0][6];
        assert!(text.contains("node x-node is in_progress"));
        // /tmp/wt is not a git checkout, so the canonical read takes the
        // safe side: the nudge must commit nothing there and route the
        // worker to `fno do target start` instead.
        assert!(text.contains("canonical checkout /tmp/wt"));
        assert!(text.contains("fno do target start x-node"));
        assert!(!text.contains("uncommitted work"));
        let saved = load_state(&home, &r.session_id);
        assert_eq!(saved.attempts, 1);
        let ev = last_event(&home, "pr_nudge_sent");
        assert_eq!(ev["data"]["pr"], serde_json::json!(null));
        assert_eq!(ev["data"]["action"], serde_json::json!("resume"));
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());

        // A dead-work row whose cwd IS a linked worktree: the wording asks
        // for a status read and only this node's files, never the
        // canonical-checkout branch.
        let repo = tempfile::tempdir().unwrap();
        let wtdir = tempfile::tempdir().unwrap();
        let git = |args: &[&str], cwd: &std::path::Path| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(cwd)
                .args(args)
                .output_bounded(LOCAL_SECS)
                .expect("git runs");
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "-q"], repo.path());
        git(
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "--allow-empty",
                "-q",
                "-m",
                "init",
            ],
            repo.path(),
        );
        git(
            &[
                "worktree",
                "add",
                "--detach",
                wtdir.path().to_str().unwrap(),
            ],
            repo.path(),
        );
        let wtrow = OpenPrRow {
            cwd: wtdir.path().to_string_lossy().into_owned(),
            ..dead_row()
        };
        let wt_text = dead_work_text(&wtrow);
        assert!(wt_text.contains("git status"), "{wt_text}");
        assert!(
            wt_text.contains(wtdir.path().to_string_lossy().as_ref()),
            "{wt_text}"
        );
        assert!(!wt_text.contains("canonical checkout"), "{wt_text}");
        assert!(!wt_text.contains("uncommitted work"), "{wt_text}");
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());

        // AC3-ERR: 3 undelivered resumes later, one operator question
        // files under `pr-nudge: dead worker on <node>`, pr: null.
        let r = dead_row();
        let spent = LadderState {
            attempts: MAX_ATTEMPTS,
            ..Default::default()
        };
        let mut runner = |argv: &[String], _cwd: &str| -> (i32, String, String) {
            if argv.contains(&"do".to_string()) || argv.contains(&"resume".to_string()) {
                panic!("a spent dead-worker row reads nothing and resumes nothing");
            }
            (0, String::new(), String::new())
        };
        // questions_path sits at home.root()'s PARENT, so the home nests one
        // level down: a home directly under temp_dir() would share the one
        // temp_dir()/questions store with every concurrent test in the binary.
        let esc_root = std::env::temp_dir().join("fno-pn-dead-esc");
        let _ = std::fs::remove_dir_all(&esc_root);
        let home = AgentsHome::at(esc_root.join("agents"));
        let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
        apply(&home, &emitter, &r, &spent, false, 900, 1900, &mut runner);
        let ev = last_event(&home, "pr_nudge_escalated");
        assert_eq!(ev["data"]["pr"], serde_json::json!(null));
        assert_eq!(ev["data"]["node"], serde_json::json!("x-node"));
        let store = crate::provider_cap::questions_path(&home);
        let open = crate::fleet_task::open_tasks(&store).unwrap();
        assert_eq!(open.len(), 1, "one open fleet task: {open:?}");
        assert!(
            open[0].text.contains("pr-nudge: dead worker on x-node"),
            "the escalation marker must name the node: {}",
            open[0].text
        );
        let _ = std::fs::remove_dir_all(&esc_root);

        // AC6-HP: exit 17 from the resume is the gate refusing a second
        // writer on the branch. The ladder waits for activity - escalated,
        // no undelivered, no operator question.
        let r = row(false);
        let mut runner = |argv: &[String], _cwd: &str| -> (i32, String, String) {
            if argv.contains(&"do".to_string()) {
                (
                    0,
                    status_payload("green", true, "0123456789abcdef"),
                    String::new(),
                )
            } else if argv.contains(&"resume".to_string()) {
                (17, String::new(), String::new())
            } else {
                (0, String::new(), String::new())
            }
        };
        let home = AgentsHome::at(std::env::temp_dir().join("fno-pn-refused"));
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());
        let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
        apply(
            &home,
            &emitter,
            &r,
            &LadderState::default(),
            false,
            900,
            1900,
            &mut runner,
        );
        let state = load_state(&home, &r.session_id);
        assert!(state.escalated, "refusal must stop the ladder");
        assert!(state.reassigned, "the refusal stamps the reassigned flag");
        assert_eq!(state.undelivered, 0);
        assert_eq!(state.attempts, 1);
        assert_eq!(
            decide(&crate::pr_nudge::NudgeInput {
                state,
                transcript_age_s: Some(10_000),
                last_activity_at: None,
                merge_order_hold: false,
                grace_secs: 900,
                now: 1900,
                live: false,
                busy: false,
                red_head: None,
                merge_refused: false,
                merge_authority_only: false,
                run_terminated: false,
                pr_draft: false,
                settled_green_open: false,
            })
            .0,
            NudgeAction::Wait
        );
        let _ = std::fs::remove_dir_all(std::env::temp_dir().join("fno-pn-refused"));

        // AC1-HP: exit 0 on a durable queue is not a landing. The same pass
        // resumes with the same text, and the receipt + fallback ride the
        // event.
        let mut mail_text: Option<String> = None;
        let mut resume_text: Option<String> = None;
        let mut saw_resume = false;
        let mut runner = |argv: &[String], _cwd: &str| -> (i32, String, String) {
            if argv.contains(&"do".to_string()) {
                return (
                    0,
                    status_payload("green", true, "0123456789abcdef"),
                    String::new(),
                );
            }
            if argv.contains(&"send".to_string()) {
                mail_text = argv.last().cloned();
                return (
                    0,
                    "msg-1 queued (durable) [live-miss]\n".into(),
                    String::new(),
                );
            }
            if argv.contains(&"resume".to_string()) {
                saw_resume = true;
                resume_text = argv
                    .iter()
                    .position(|a| a == "--message")
                    .and_then(|i| argv.get(i + 1))
                    .cloned();
            }
            (0, String::new(), String::new())
        };
        let home = AgentsHome::at(std::env::temp_dir().join("fno-pn-durable"));
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());
        let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
        apply(
            &home,
            &emitter,
            &row(true),
            &LadderState::default(),
            false,
            900,
            1900,
            &mut runner,
        );
        assert!(saw_resume);
        assert_eq!(
            mail_text, resume_text,
            "the fallback carries the same nudge text"
        );
        let saved = load_state(&home, &row(true).session_id);
        assert_eq!(saved.attempts, 1);
        assert!(saved.mail_durable);
        assert_eq!(saved.undelivered, 0, "the resume landed");
        let ev = last_event(&home, "pr_nudge_sent");
        assert_eq!(ev["data"]["delivered"], serde_json::json!(true));
        assert_eq!(ev["data"]["fallback"], "resume");
        assert_eq!(ev["data"]["receipt"], "msg-1 queued (durable) [live-miss]");
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());

        let saw_marker = std::cell::Cell::new(false);
        let mut runner = |argv: &[String], _cwd: &str| -> (i32, String, String) {
            if argv.contains(&"do".to_string()) {
                (
                    0,
                    status_payload("green", true, "0123456789abcdef"),
                    String::new(),
                )
            } else if argv.contains(&"send".to_string()) {
                (
                    0,
                    "msg-1 queued (durable) [live-miss]\n".into(),
                    String::new(),
                )
            } else if argv.contains(&"resume".to_string()) {
                saw_marker.set(argv.iter().any(|a| a == "--message-already-queued"));
                (16, String::new(), String::new())
            } else {
                (0, String::new(), String::new())
            }
        };
        let home = AgentsHome::at(std::env::temp_dir().join("fno-pn-already-queued"));
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());
        let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
        apply(
            &home,
            &emitter,
            &row(true),
            &LadderState::default(),
            false,
            900,
            1900,
            &mut runner,
        );
        assert!(
            saw_marker.get(),
            "durable fallback must carry its receipt state"
        );
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());

        let r = row(false);
        let stderr_line = "fno agent session resume: t-x (9a879b3b) is 'Working'; \
                           it was not woken and the message was NOT delivered.";
        let mut runner = |argv: &[String], _cwd: &str| -> (i32, String, String) {
            if argv.contains(&"do".to_string()) {
                (
                    0,
                    status_payload("green", true, "0123456789abcdef"),
                    String::new(),
                )
            } else if argv.contains(&"resume".to_string()) {
                (16, String::new(), format!("{stderr_line}\n"))
            } else {
                (0, String::new(), String::new())
            }
        };
        let home = AgentsHome::at(std::env::temp_dir().join("fno-pn-reason"));
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());
        let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
        apply(
            &home,
            &emitter,
            &r,
            &LadderState::default(),
            false,
            900,
            1900,
            &mut runner,
        );
        let ev = last_event(&home, "pr_nudge_sent");
        assert_eq!(ev["data"]["receipt"], "exit 16");
        assert_eq!(ev["data"]["reason"], stderr_line);
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());

        let r = row(true);
        let mut runner = |argv: &[String], _cwd: &str| -> (i32, String, String) {
            if argv.contains(&"do".to_string()) {
                (
                    0,
                    status_payload("green", true, "0123456789abcdef"),
                    String::new(),
                )
            } else if argv.contains(&"send".to_string()) {
                (
                    0,
                    "msg-1 queued (durable) [live-miss]\n".into(),
                    String::new(),
                )
            } else if argv.contains(&"resume".to_string()) {
                (
                    16,
                    String::new(),
                    "fno agent session resume: refused: the second-writer gate holds\n".into(),
                )
            } else {
                (0, String::new(), String::new())
            }
        };
        let home = AgentsHome::at(std::env::temp_dir().join("fno-pn-fallback"));
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());
        let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
        apply(
            &home,
            &emitter,
            &r,
            &LadderState::default(),
            false,
            900,
            1900,
            &mut runner,
        );
        let ev = last_event(&home, "pr_nudge_sent");
        assert_eq!(ev["data"]["fallback"], "resume");
        assert_eq!(ev["data"]["resume_exit"], serde_json::json!(16));
        assert_eq!(
            ev["data"]["resume_reason"],
            "fno agent session resume: refused: the second-writer gate holds"
        );
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());

        let r = row(false);
        let mut runner = |argv: &[String], _cwd: &str| -> (i32, String, String) {
            if argv.contains(&"do".to_string()) {
                (
                    0,
                    status_payload("green", true, "0123456789abcdef"),
                    String::new(),
                )
            } else if argv.contains(&"resume".to_string()) {
                (0, String::new(), "some noise line\n".into())
            } else {
                (0, String::new(), String::new())
            }
        };
        let home = AgentsHome::at(std::env::temp_dir().join("fno-pn-landed"));
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());
        let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
        apply(
            &home,
            &emitter,
            &r,
            &LadderState::default(),
            false,
            900,
            1900,
            &mut runner,
        );
        let ev = last_event(&home, "pr_nudge_sent");
        assert!(ev["data"].get("reason").is_none());
        assert!(ev["data"].get("resume_reason").is_none());
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());

        // The refused-live-leg arm on the nudge lane: the send door prints
        // the demotion JSON ("queued (durable)"), then report_landing
        // appends the failed-live-leg ladder whose last line is the re-send
        // rung, so the last-line durable read missed it and the Mail rung
        // fell to an unflagged resume carrying the full text - a second
        // copy beside the sitting durable one. The busy arm ends after one
        // queue (the mail leg; no resume leg at all), and the idle-claude
        // arm's resume carries --message-already-queued, so the body never
        // types twice. Fixtures ride the real renderers, so rewording either
        // verdict fails beside its own test.
        let exit14_stdout = format!(
            "{}\n{}",
            crate::mail_receipt::demotion(
                "fmail-14",
                Some("no-pane-ref"),
                6.0,
                Some("11111111-2222-3333-4444-555555555555"),
                None,
                None,
                None,
                None,
            ),
            crate::mail_receipt::failed_live_leg(
                "fmail-14",
                "11111111-2222-3333-4444-555555555555",
                Some("no-pane-ref"),
            ),
        );
        // The busy arm: durable and mid-turn - the mail leg is the only leg.
        let busy_row = OpenPrRow {
            busy: true,
            ..row(true)
        };
        let mut calls: Vec<Vec<String>> = Vec::new();
        let mut runner = |argv: &[String], _cwd: &str| -> (i32, String, String) {
            calls.push(argv.to_vec());
            if argv.contains(&"do".to_string()) {
                (
                    0,
                    status_payload("green", true, "0123456789abcdef"),
                    String::new(),
                )
            } else if argv.contains(&"send".to_string()) {
                (14, exit14_stdout.clone(), String::new())
            } else {
                panic!("a busy durable hold must not run a resume leg");
            }
        };
        let home = AgentsHome::at(std::env::temp_dir().join("fno-pn-exit14-busy"));
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());
        let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
        apply(
            &home,
            &emitter,
            &busy_row,
            &LadderState::default(),
            false,
            900,
            1900,
            &mut runner,
        );
        assert_eq!(
            calls.len(),
            2,
            "exit-14 busy hold: status read + one mail queue, no resume leg"
        );
        let saved = load_state(&home, &busy_row.session_id);
        assert_eq!(saved.attempts, 1);
        assert_eq!(saved.undelivered, 1, "the attempt still counts undelivered");
        assert!(!saved.mail_durable);
        let ev = last_event(&home, "pr_nudge_sent");
        assert_eq!(ev["data"]["delivered"], serde_json::json!(false));
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());

        // The idle-claude arm: the resume runs flagged, so the Working hold
        // refuses it and the sitting copy owns the body.
        let mut calls: Vec<Vec<String>> = Vec::new();
        let mut runner = |argv: &[String], _cwd: &str| -> (i32, String, String) {
            calls.push(argv.to_vec());
            if argv.contains(&"do".to_string()) {
                (
                    0,
                    status_payload("green", true, "fedcba9876543210"),
                    String::new(),
                )
            } else if argv.contains(&"send".to_string()) {
                (14, exit14_stdout.clone(), String::new())
            } else {
                (
                    16,
                    String::new(),
                    "already queued and will not be resent".into(),
                )
            }
        };
        let home = AgentsHome::at(std::env::temp_dir().join("fno-pn-exit14-idle"));
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());
        let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
        apply(
            &home,
            &emitter,
            &row(true),
            &LadderState::default(),
            false,
            900,
            1900,
            &mut runner,
        );
        assert_eq!(calls.len(), 3, "status read + mail + flagged resume");
        let resume = calls.last().expect("the flagged resume ran");
        assert!(resume.iter().any(|a| a == "--message-already-queued"));
        let saved = load_state(&home, &row(true).session_id);
        assert_eq!(saved.attempts, 1);
        assert_eq!(saved.undelivered, 1);
        assert!(saved.mail_durable, "the exit-14 send stamps mail_durable");
        let ev = last_event(&home, "pr_nudge_sent");
        assert_eq!(ev["data"]["delivered"], serde_json::json!(false));
        assert_eq!(ev["data"]["fallback"], "resume");
        let _ = std::fs::remove_dir_all(std::env::temp_dir().join("fno-pn-exit14-idle"));
    }

    #[test]
    fn status_rows() {
        // AC4-ERR, AC6-EDGE: exit 1 IS the red verdict - the payload on
        // stdout carries it. Each failing item renders as one clean
        // backticked span: no ANSI, no inner backtick, second line dropped.
        let r = row(true);
        let out = status_with_failures(
            "red",
            true,
            "abcdef1234567890",
            r#"[{"check":"ci / test","step":"Run tests","first_error":"\u001b[31mexpected 200, got 401\nshould retry `now`"}]"#,
        );
        let mut runner = |argv: &[String], _cwd: &str| -> (i32, String, String) {
            if argv.contains(&"do".to_string()) {
                (1, out.clone(), String::new())
            } else {
                (0, String::new(), String::new())
            }
        };
        let status = read_status(&r, &mut runner);
        let text = nudge_text(&r, &status);
        assert!(text.contains("settled red at abcdef123456"), "{text}");
        assert!(
            text.contains("Failing: `ci / test [Run tests]: expected 200, got 401`"),
            "{text}"
        );
        assert!(!text.contains("pr status unread"), "{text}");
        assert!(!text.contains('\u{1b}'), "{text}");
        assert!(!text.contains("should retry"), "{text}");

        let home = AgentsHome::at(std::env::temp_dir().join("fno-pn-state"));
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());
        let st = LadderState {
            attempts: 2,
            last_nudge_at: Some(1234),
            escalated: true,
            ..Default::default()
        };
        save_state(&home, "abc-123", &st);
        assert_eq!(load_state(&home, "abc-123"), st);
        save_state(&home, "../evil", &st);
        assert_eq!(load_state(&home, "../evil"), LadderState::default());
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());

        // AC6-EDGE: every failing item stays one span of at most 160
        // characters, with `...` at the cut.
        let r = row(true);
        let err = "x".repeat(400);
        let out = status_with_failures(
            "red",
            true,
            "abcdef1234567890",
            &format!(r#"[{{"check":"ci","first_error":"{err}"}}]"#),
        );
        let mut runner = |argv: &[String], _cwd: &str| -> (i32, String, String) {
            if argv.contains(&"do".to_string()) {
                (1, out.clone(), String::new())
            } else {
                (0, String::new(), String::new())
            }
        };
        let status = read_status(&r, &mut runner);
        let text = nudge_text(&r, &status);
        let items = text.split("Failing: ").nth(1).unwrap();
        for item in items.split(" | ") {
            assert!(item.chars().count() <= 160, "{item}");
            assert!(item.ends_with("...`"), "{item}");
            assert!(item.starts_with('`'), "{item}");
        }

        let r = row(true);
        let home = AgentsHome::at(std::env::temp_dir().join("fno-pn-unread-retry"));
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());
        let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
        let mut first_calls = Vec::new();
        let mut first_runner = |argv: &[String], _cwd: &str| -> (i32, String, String) {
            first_calls.push(argv.to_vec());
            if argv.contains(&"do".to_string()) {
                (1, String::new(), String::new())
            } else {
                (0, "msg-1 accepted-new-turn\n".into(), String::new())
            }
        };
        apply(
            &home,
            &emitter,
            &r,
            &LadderState::default(),
            false,
            900,
            1900,
            &mut first_runner,
        );
        drop(first_runner);

        assert_eq!(first_calls.len(), 1, "an unread status must not send mail");
        assert!(first_calls[0].contains(&"do".to_string()));
        let state = load_state(&home, &r.session_id);
        assert_eq!(state.attempts, 0);
        assert_eq!(state.undelivered, 0);
        assert_eq!(state.last_nudge_at, None);
        let events = std::fs::read_to_string(home.events_jsonl()).unwrap_or_default();
        assert!(!events.contains("pr_nudge_sent"));

        let settled = status_payload("green", true, "0123456789abcdef");
        let mut next_calls = Vec::new();
        let mut next_runner = |argv: &[String], _cwd: &str| -> (i32, String, String) {
            next_calls.push(argv.to_vec());
            if argv.contains(&"do".to_string()) {
                (0, settled.clone(), String::new())
            } else {
                (0, "msg-2 accepted-new-turn\n".into(), String::new())
            }
        };
        apply(
            &home,
            &emitter,
            &r,
            &state,
            false,
            900,
            1901,
            &mut next_runner,
        );
        drop(next_runner);
        assert_eq!(
            next_calls.len(),
            2,
            "the next pass retries status, then mails"
        );
        assert!(next_calls[1].contains(&"send".to_string()));
        assert_eq!(load_state(&home, &r.session_id).attempts, 1);
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());

        let r = row(false);
        let pending = status_payload("pending", false, "0123456789abcdef");
        let home = AgentsHome::at(std::env::temp_dir().join("fno-pn-unsettled"));
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());
        let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
        let mut calls = Vec::new();
        let mut runner = |argv: &[String], _cwd: &str| -> (i32, String, String) {
            calls.push(argv.to_vec());
            if argv.contains(&"do".to_string()) {
                (2, pending.clone(), String::new())
            } else {
                (0, String::new(), String::new())
            }
        };
        apply(
            &home,
            &emitter,
            &r,
            &LadderState::default(),
            false,
            900,
            1900,
            &mut runner,
        );
        drop(runner);

        assert_eq!(calls.len(), 1, "an unsettled status must not resume");
        assert!(calls[0].contains(&"do".to_string()));
        let state = load_state(&home, &r.session_id);
        assert_eq!(state.attempts, 0);
        assert_eq!(state.undelivered, 0);
        assert_eq!(state.last_nudge_at, None);
        let events = std::fs::read_to_string(home.events_jsonl()).unwrap_or_default();
        assert!(!events.contains("pr_nudge_sent"));
        let _ = std::fs::remove_dir_all(home.root().to_path_buf());

        // Empty stdout with exit 1 remains a read error; apply must keep it
        // silent and retry on the next pass.
        let r = row(true);
        let mut runner = |argv: &[String], _cwd: &str| -> (i32, String, String) {
            if argv.contains(&"do".to_string()) {
                (1, String::new(), String::new())
            } else {
                (0, String::new(), String::new())
            }
        };
        let status = read_status(&r, &mut runner);
        assert!(matches!(status, Err(1)));

        // AC4-ERR: a pending (exit 2) payload names the verdict and head.
        // A red payload that is not settled-OPEN keeps the generic shape
        // and still appends its failures.
        let r = row(true);
        let pending = status_payload("pending", false, "0123456789abcdef");
        let mut runner = |argv: &[String], _cwd: &str| -> (i32, String, String) {
            if argv.contains(&"do".to_string()) {
                (2, pending.clone(), String::new())
            } else {
                (0, String::new(), String::new())
            }
        };
        let text = nudge_text(&r, &read_status(&r, &mut runner));
        assert!(text.contains("pending unsettled @ 0123456789ab"), "{text}");
        let unsettled_red =
            status_with_failures("red", false, "abcdef1234567890", r#"[{"check":"ci"}]"#);
        let mut runner2 = |argv: &[String], _cwd: &str| -> (i32, String, String) {
            if argv.contains(&"do".to_string()) {
                (1, unsettled_red.clone(), String::new())
            } else {
                (0, String::new(), String::new())
            }
        };
        let text2 = nudge_text(&r, &read_status(&r, &mut runner2));
        assert!(text2.contains("red unsettled @ abcdef123456"), "{text2}");
        assert!(text2.contains(". Failing: `ci`"), "{text2}");
    }
}
