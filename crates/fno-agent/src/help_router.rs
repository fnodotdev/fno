//! The help router: a help tag maps to its next step and the run
//! takes that step, in-session or off-session. The tag stays the event
//! with its provenance; the router is the follow-through, so a distress
//! is never again a row the world admires and nobody acts on.
//!
//! One session carries two ids: the harness session id and, under a
//! manifest, a run id. The stop hook files a help under the first and
//! loop-check under the second, while the records a route reads (the claim
//! holder, a team holder) carry the first. The router takes both.
//!
//! A route ends in a row the sweep leaves alone. A holder that is the
//! sender records `holder-self`. A fired timer records `fired` with the leg
//! that landed, and a proven read records `read`. A holder the records
//! cannot name takes the lead ladder, so the user page is never its first
//! stop.
//!
//! Route vocabulary: in-session classes block at the stop hook (wave 3);
//! off-session classes mail through burn_watch::wake_with_text (wrapped
//! mail, never --raw); timer classes fire from the daemon arm; the
//! question ladder climbs the owner ladder when the holder's next beat
//! passes without a read, on the one climb rule in `owner_ladder`.

use crate::burn_watch;
use crate::distress::HelpClass;
use crate::owner_ladder::{resolve, unanswered, Ask, Climb, Held, Rung, World};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
pub(crate) const SENDER: &str = "fno/help-router";

#[derive(Debug, PartialEq)]
pub(crate) enum Route {
    InSession(String),
    OffSession { to: Recipient, text: String },
    Timer { backoff_secs: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Recipient {
    Holder,
    Lead,
    Ladder,
    EvidenceHolder,
}

pub(crate) const IN_SESSION_CAP: u64 = 2;

/// The route table: one exhaustive match, no `_` arm, so a new class
/// fails to compile until it has a route.
pub(crate) fn route(class: HelpClass, rung: u64) -> Route {
    match class {
        HelpClass::StalePlan => in_or_escalate(rung, STALE_PLAN_TEXT),
        HelpClass::MissingPrereq => in_or_escalate(rung, MISSING_PREREQ_TEXT),
        HelpClass::CiRed => in_or_escalate(rung, CI_RED_TEXT),
        HelpClass::Stuck => in_or_escalate(rung, STUCK_TEXT),
        HelpClass::Held => Route::OffSession { to: Recipient::Holder, text: format!("A claim on this node is held while the holder is unreachable (help {rung}). Mail the holder or release the claim.") },
        HelpClass::Wait => Route::Timer { backoff_secs: match rung { 0 => 300, 1 => 600, _ => 900 } },
        HelpClass::EnvDenied | HelpClass::GateUnsatisfiable => Route::OffSession { to: Recipient::Lead, text: format!("The run hit an environment or gate refusal it cannot clear (help {rung}). Evidence carries the receipt. A lead decides.") },
        HelpClass::GateDeadlock => Route::OffSession { to: Recipient::EvidenceHolder, text: format!("Two gates wait on each other (help {rung}). The evidence names the holder to break the deadlock. The stop allows as Interrupted.") },
        HelpClass::Question => Route::OffSession { to: Recipient::Ladder, text: format!("A session asks a question (help {rung}). Answer by mail or record a ruling with fno inbox decide. A holder that has not read it by its next beat passes it one lead up.") },
        HelpClass::Budget => match rung {
            0 => Route::Timer { backoff_secs: 300 },
            _ => Route::OffSession { to: Recipient::Lead, text: format!("Budget hit twice (help {rung}). The evidence names the cap axis and value. A lead re-scopes or raises it.") },
        },
        HelpClass::Unclassified => Route::OffSession { to: Recipient::Lead, text: format!("An unclassified help (help {rung}). No route matched. A lead triages it, else it climbs the question ladder.") },
        }
}

/// The rung past every climb in the table: a quiet repeat re-arms here, so
/// a wait that outlived a full backoff takes the longest one.
pub(crate) const SETTLED_RUNG: u64 = IN_SESSION_CAP + 1;

/// What a recipient sees change between rungs: the kind of step and who
/// takes it. The text and the backoff length are not a new step.
fn step_of(route: &Route) -> (u8, Option<Recipient>) {
    match route {
        Route::InSession(_) => (0, None),
        Route::OffSession { to, .. } => (1, Some(*to)),
        Route::Timer { .. } => (2, None),
    }
}

/// True when the class's route takes the same step on the rung before
/// `rung` and on every rung past it: a repeat there is the same step again.
/// The first rung of a new step is the climb itself, never a repeat.
pub(crate) fn settled(class: HelpClass, rung: u64) -> bool {
    let from = rung.saturating_sub(1);
    let at = step_of(&route(class, from));
    (from..=rung + SETTLED_RUNG).all(|r| step_of(&route(class, r)) == at)
}

/// Shared tail of the in-session classes: two in-session blocks per
/// run and class, then the class goes off-session to the lead.
fn in_or_escalate(rung: u64, text: &'static str) -> Route {
    if rung < IN_SESSION_CAP {
        Route::InSession(text.to_string())
    } else {
        Route::OffSession {
            to: Recipient::Lead,
            text: format!("{text} The in-session route is spent at rung {rung}. A lead decides."),
        }
    }
}

/// The in-session route texts (plan task 3.1), kept as constants so the
/// generated routing page and the stop hook quote the same words.
pub(crate) const STALE_PLAN_TEXT: &str =
    "run the architect pass in place: /fno:blueprint rewrite <plan>";
pub(crate) const MISSING_PREREQ_TEXT: &str = "file it with fno backlog idea \"<prereq>\" --wave-of <this node> --difficulty <band>, build it first";
pub(crate) const CI_RED_TEXT: &str = "run /fno:fix";
pub(crate) const STUCK_TEXT: &str = "consult one planner subagent";

/// Execute the route for a just-emitted distress row. Called from
/// `emit_help_distress_blocked` after the row lands, so every emitter path
/// (loopcheck inline scan, stop-hook every-fire scan, distress-scan CLI)
/// routes without a second implementation. `harness_session` is the
/// sender's harness session id, the one a route compares and skips by; `run`
/// alone may be a manifest's run id. Best-effort throughout: a routing
/// failure logs one stderr note and never changes the verdict.
pub(crate) fn route_emitted_distress(
    cwd: &Path,
    run: &str,
    harness_session: Option<&str>,
    node: Option<&str>,
    class: HelpClass,
    reason: &str,
    evidence: Option<&str>,
    rung: u64,
    turn_key: &str,
) {
    if node_is_deferred(cwd, node) {
        return;
    }
    let step = route(class, rung);
    match step {
        Route::InSession(text) => {
            emit_help_route(
                cwd,
                run,
                node,
                class,
                reason,
                rung,
                "in-session",
                "self",
                None,
                None,
                0,
                turn_key,
            );
            let _ = text;
        }
        Route::Timer { backoff_secs } => {
            // The row's `to` is the wake target the sweep fires at, so it
            // names the emitting session by the id a wake resolves, not by
            // the literal word "self".
            emit_help_route(
                cwd,
                run,
                node,
                class,
                reason,
                rung,
                "timer",
                sender_id(run, harness_session),
                None,
                Some(backoff_secs),
                0,
                turn_key,
            );
        }
        Route::OffSession { to, text } => {
            deliver_off_session(
                cwd,
                run,
                harness_session,
                node,
                class,
                reason,
                evidence,
                rung,
                to,
                &text,
                turn_key,
            );
        }
    }
}

/// The id a route addresses the sender by: the harness session id, else the
/// run id. The claim and team records carry the first, and a route compares
/// by it.
fn sender_id<'a>(run: &'a str, harness_session: Option<&'a str>) -> &'a str {
    harness_session
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(run)
}

pub(crate) fn node_is_deferred(cwd: &Path, node: Option<&str>) -> bool {
    node_reads(cwd, node, crate::backlog::model::Status::Deferred)
}

/// True when the graph answers and the node's status is `want`.
fn node_reads(cwd: &Path, node: Option<&str>, want: crate::backlog::model::Status) -> bool {
    let Some(id) = node else { return false };
    let store = crate::backlog::api::Store::new(&crate::graph_get::graph_path_for(cwd));
    matches!(crate::backlog::api::node(&store, id), Ok(Some(n)) if n.status == want)
}

/// A live decision row names this node: the lead already ruled on the
/// escalation, so the route sends nothing and records `ruled` instead. A
/// re-emitted help and a climb both fire without a read proof the
/// transcript never carried, and the store, not the transcript, is the
/// ruling's address. No node, or a store the read cannot open, rules
/// nothing out: the route still sends.
pub(crate) fn node_ruled(node: Option<&str>) -> bool {
    let Some(node) = node.map(str::trim).filter(|n| !n.is_empty()) else {
        return false;
    };
    let graph = crate::graph_get::default_graph_path();
    let jsonl = crate::decision_index::default_state_path("decisions.jsonl");
    let Ok((rows, _)) = crate::decision_index::read_store_rows(&graph, &jsonl) else {
        return false;
    };
    ruled_in_store(rows, node)
}

/// The pure half of `node_ruled`: the live-decisions listing read for one
/// subject, non-empty when a row names the node.
fn ruled_in_store(rows: Vec<Value>, node: &str) -> bool {
    use crate::backlog::decisions_cli::{any_row_reads_graph, list_core_over, GraphEntries};
    let graph = any_row_reads_graph(&rows, Some(node), None).then(|| {
        crate::gc_sweep::graph_snapshot::advisory(|| {
            crate::gc_sweep::graph_snapshot::working_rows(&crate::graph_get::default_graph_path())
        })
    });
    let unread = graph
        .as_ref()
        .and_then(|read| read.as_ref().err())
        .map(|error| error.0.as_str());
    let entries = GraphEntries {
        graph: graph
            .as_ref()
            .and_then(|read| read.as_ref().ok())
            .map(|rows| rows.as_slice()),
        unread,
    };
    !list_core_over(&rows, 0, entries, Some(node), None, Some("live"), false)
        .rows
        .is_empty()
}

/// A live ruling on the node holds the lead legs: the escalation was
/// answered, and re-emitting the help must not re-ask it. True when the
/// route is over and its `ruled` row is written.
#[allow(clippy::too_many_arguments)]
fn route_held_by_ruling(
    cwd: &Path,
    run: &str,
    node: Option<&str>,
    class: HelpClass,
    reason: &str,
    rung: u64,
    to: Recipient,
    turn_key: &str,
) -> bool {
    if !matches!(to, Recipient::Lead | Recipient::Ladder) || !node_ruled(node) {
        return false;
    }
    emit_help_route(
        cwd,
        run,
        node,
        class,
        reason,
        rung,
        "ruled",
        "decision-store",
        None,
        None,
        0,
        turn_key,
    );
    true
}

/// Resolve and deliver one off-session route. The provenance states follow
/// Q10: queued (durable receipt, no live lane), failed (no lane took it),
/// handed (a live lane took it), read (proven in the recipient transcript
/// at the sweep). An
/// unresolvable recipient never skips the leads: a holder the records
/// cannot name takes the ladder from its first rung, and a route that
/// climbs past every lead rung files on the user page. A live ruling on
/// the node holds the lead legs (see `route_held_by_ruling`). A holder that
/// is the sender is no recipient: the route records `holder-self` and sends
/// nothing.
#[allow(clippy::too_many_arguments)]
fn deliver_off_session(
    cwd: &Path,
    run: &str,
    harness_session: Option<&str>,
    node: Option<&str>,
    class: HelpClass,
    reason: &str,
    evidence: Option<&str>,
    rung: u64,
    mut to: Recipient,
    text: &str,
    turn_key: &str,
) {
    // A live holder that reports its own node held has nobody to mail, and
    // a mail to itself comes back as a resume typed over its own turn.
    if to == Recipient::Holder && holder_is_sender(node, run, harness_session) {
        emit_help_route(
            cwd,
            run,
            node,
            class,
            reason,
            rung,
            "holder-self",
            "self",
            None,
            None,
            0,
            turn_key,
        );
        return;
    }
    // A holder or evidence-holder leg is an operational ask no ruling
    // answers, so it still routes.
    if route_held_by_ruling(cwd, run, node, class, reason, rung, to, turn_key) {
        return;
    }
    // The ladder skips the sender by the id a team's holder record carries,
    // the harness session id. A manifest's run id never matches it.
    let from = sender_id(run, harness_session);
    let mut ladder_pos: u64 = 0;
    loop {
        let target = resolve_recipient(to, node, from, evidence, ladder_pos, cwd);
        match target {
            Target::Session(sid) => {
                let body = route_body(
                    run,
                    harness_session,
                    class,
                    turn_key,
                    text,
                    node,
                    reason,
                    evidence,
                );
                let (delivered, leg) = wake(&sid, &body);
                // A durable receipt is the bus: queued, not failed. The
                // DND the recipient armed only delays a bus poll, so the
                // sweep reads the transcript, never the send.
                let (kind, leg_s) = (delivery_kind(delivered, leg), leg);
                emit_help_route(
                    cwd,
                    run,
                    node,
                    class,
                    reason,
                    rung,
                    "off-session",
                    &sid,
                    Some((kind, leg_s)),
                    None,
                    ladder_pos,
                    turn_key,
                );
                return;
            }
            Target::UserPage => {
                if !file_user_question(
                    cwd, run, node, class, reason, evidence, rung, ladder_pos, turn_key,
                ) {
                    hold_for_sweep(cwd, run, node, class, reason, rung, ladder_pos, turn_key);
                }
                return;
            }
            Target::Unresolved => match unresolved_step(to, ladder_pos) {
                // A holder the records cannot name is no rung, so the route
                // takes the ladder from its first rung.
                UnresolvedStep::TakeLadder => {
                    to = Recipient::Ladder;
                    if route_held_by_ruling(cwd, run, node, class, reason, rung, to, turn_key) {
                        return;
                    }
                }
                // Never a skip: climb one rung and try again.
                UnresolvedStep::Climb => ladder_pos += 1,
                UnresolvedStep::Page => {
                    let top = LADDER_TOP + 1;
                    if !file_user_question(
                        cwd, run, node, class, reason, evidence, rung, top, turn_key,
                    ) {
                        hold_for_sweep(cwd, run, node, class, reason, rung, top, turn_key);
                    }
                    return;
                }
            },
        }
    }
}

/// Leave a route whose question did not file for the sweep: a delivery that
/// reached nobody, which climbs again on the next clock.
#[allow(clippy::too_many_arguments)]
fn hold_for_sweep(
    cwd: &Path,
    run: &str,
    node: Option<&str>,
    class: HelpClass,
    reason: &str,
    rung: u64,
    ladder_pos: u64,
    turn_key: &str,
) {
    let failed = Some(("failed", "not-filed"));
    emit_help_route(
        cwd,
        run,
        node,
        class,
        reason,
        rung,
        "off-session",
        "",
        failed,
        None,
        ladder_pos,
        turn_key,
    );
}

/// The top ladder position before the user page: NodeLead 0, HigherUp 1,
/// LeastLoaded 2; 3 reads as the user page.
const LADDER_TOP: u64 = 2;

/// The mail body: the route text, the node, and the evidence receipt, so
/// the recipient can act without opening the row. The read proof lands in
/// the recipient transcript, and the last line names the asking session.
#[allow(clippy::too_many_arguments)]
fn route_body(
    run: &str,
    harness_session: Option<&str>,
    class: HelpClass,
    turn_key: &str,
    text: &str,
    node: Option<&str>,
    reason: &str,
    evidence: Option<&str>,
) -> String {
    let mut body = format!("help-router: {text}");
    if let Some(n) = node {
        body.push_str(&format!(" (node {n}"));
        if !reason.trim().is_empty() {
            body.push_str(&format!(", reason: {reason}"));
        }
        body.push(')');
    } else if !reason.trim().is_empty() {
        body.push_str(&format!(" (reason: {reason})"));
    }
    if let Some(ev) = evidence.filter(|e| !e.trim().is_empty()) {
        body.push_str(&format!("\nevidence: {ev}"));
    }
    let session = harness_session
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("none");
    body.push_str(&format!(
        "\nread-proof: {}\nasker: {session}",
        read_proof(run, class, turn_key)
    ));
    body
}

/// The text the sweep takes as proof that a recipient read one route. It
/// names the route and not only its sender, so the proof of an earlier route
/// never reads a later one.
fn read_proof(run: &str, class: HelpClass, turn_key: &str) -> String {
    format!("{SENDER}|{run}|{}|{turn_key}", class.as_str())
}

/// Whether the node's holder is the sender.
fn holder_is_sender(node: Option<&str>, run: &str, harness_session: Option<&str>) -> bool {
    holder_session(node).is_some_and(|sid| is_sender(&sid, run, harness_session))
}

/// Whether `sid` names the sender. Both ids have to match: the holder and
/// team records carry the harness session id, and a row may carry the
/// manifest's run id instead.
fn is_sender(sid: &str, run: &str, harness_session: Option<&str>) -> bool {
    let sid = sid.trim();
    !sid.is_empty() && (sid == run.trim() || harness_session.is_some_and(|h| h.trim() == sid))
}

enum Target {
    Session(String),
    UserPage,
    Unresolved,
}

/// What the route loop does with a recipient that did not resolve at a
/// ladder position.
#[derive(Debug, PartialEq)]
enum UnresolvedStep {
    /// A direct recipient the records cannot name is no rung: take the
    /// ladder from its first rung, so a lead hears it before the user does.
    TakeLadder,
    /// Climb one rung and try again.
    Climb,
    /// No rung is left: the user page.
    Page,
}

fn unresolved_step(to: Recipient, ladder_pos: u64) -> UnresolvedStep {
    if ladder_pos == 0 && matches!(to, Recipient::Holder | Recipient::EvidenceHolder) {
        UnresolvedStep::TakeLadder
    } else if ladder_pos >= LADDER_TOP {
        UnresolvedStep::Page
    } else {
        UnresolvedStep::Climb
    }
}

fn resolve_recipient(
    to: Recipient,
    node: Option<&str>,
    from_session: &str,
    evidence: Option<&str>,
    ladder_pos: u64,
    config_cwd: &Path,
) -> Target {
    match to {
        Recipient::Holder => holder_session(node)
            .map(Target::Session)
            .unwrap_or(Target::Unresolved),
        Recipient::Lead | Recipient::Ladder => {
            ladder_at(node, from_session, ladder_pos, config_cwd)
        }
        Recipient::EvidenceHolder => evidence
            .and_then(holder_from_evidence)
            .map(Target::Session)
            .unwrap_or(Target::Unresolved),
    }
}

/// The ladder at one position over the landed owner_ladder: NodeLead,
/// HigherUp, LeastLoaded, then the user page. skip-self rides inside
/// resolve through from_session; a world read that fails still reaches the
/// user page, never a silent skip.
fn ladder_at(node: Option<&str>, from_session: &str, pos: u64, config_cwd: &Path) -> Target {
    let Some(start) = ladder_pos_rung(pos) else {
        return Target::UserPage;
    };
    let home = crate::paths::AgentsHome::from_env();
    let w: World = match crate::owner_ladder::world(&home, config_cwd) {
        Ok(w) => w,
        Err(_) => return Target::UserPage,
    };
    let owner = resolve(
        &Ask {
            node,
            from_session: Some(from_session),
            start,
        },
        &w,
    );
    if let Some(sid) = owner.session {
        return Target::Session(sid);
    }
    if owner.rung == Rung::User {
        return Target::UserPage;
    }
    Target::Unresolved
}

/// The landed owner_ladder rung a ladder position names; None is the user
/// page.
fn ladder_pos_rung(pos: u64) -> Option<Rung> {
    match pos {
        0 => Some(Rung::NodeLead),
        1 => Some(Rung::HigherUp),
        2 => Some(Rung::LeastLoaded),
        _ => None,
    }
}

/// The node claim's holder session, else the dispatch record on the claim.
fn holder_session(node: Option<&str>) -> Option<String> {
    let node = node?;
    let (state, rec) = crate::claims::status(&format!("node:{node}"), None);
    if state == crate::claims::ClaimState::Corrupted {
        return None;
    }
    let rec = rec?;
    rec.session_id.filter(|s| !s.trim().is_empty()).or_else(|| {
        rec.metadata
            .get("dispatched_by_session")
            .and_then(Value::as_str)
            .map(str::to_string)
            .filter(|s| !s.trim().is_empty())
    })
}

/// A session id inside the evidence text (the deadlock names its holder).
fn holder_from_evidence(evidence: &str) -> Option<String> {
    let token = evidence
        .split_whitespace()
        .find(|t| t.len() >= 8 && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))?;
    Some(token.trim_end_matches(&[',', ';', ':'][..]).to_string())
}

/// A test's stand-in for the `fno` children a route step runs, so a unit
/// test answers them itself and no mail or resume reaches a live session.
#[cfg(test)]
static STUBBED_RUN: std::sync::Mutex<Option<fn(&[String], &str) -> (i32, String, String)>> =
    std::sync::Mutex::new(None);

/// One `fno` child through the shared bounded runner.
fn run_fno(argv: &[String], cwd: &str) -> (i32, String, String) {
    #[cfg(test)]
    let answer = *STUBBED_RUN.lock().unwrap_or_else(|e| e.into_inner());
    #[cfg(test)]
    if let Some(answer) = answer {
        return answer(argv, cwd);
    }
    burn_watch::run_command(argv, cwd)
}

/// The delivery state a wake's answer records. Only the durable leg is
/// queued: a refused wake or a resume that exited nonzero reached nobody.
fn delivery_kind(delivered: bool, leg: &str) -> &'static str {
    if delivered {
        "handed"
    } else if leg == "durable" {
        "queued"
    } else {
        "failed"
    }
}

/// One wake over the shared runner: mail, resume fallback on a durable
/// receipt. The bool answers "a live lane took it" (handed).
fn wake(sid: &str, text: &str) -> (bool, &'static str) {
    let runner: burn_watch::Runner = &mut run_fno;
    let (delivered, leg) = burn_watch::wake_with_text(sid, false, text, SENDER, runner);
    (delivered, leg)
}

/// The end of the help ladder: one question row on the node. The question
/// ladder holds it from there, and only a class the user alone rules ends on
/// the user's board. False when the question did not file: nothing is
/// recorded then, and the caller leaves the route for the next sweep.
#[allow(clippy::too_many_arguments)]
fn file_user_question(
    cwd: &Path,
    run: &str,
    node: Option<&str>,
    class: HelpClass,
    reason: &str,
    evidence: Option<&str>,
    rung: u64,
    ladder_pos: u64,
    turn_key: &str,
) -> bool {
    let mut because = format!("The help ({}) says: {reason}.", class.as_str());
    if let Some(ev) = evidence.filter(|e| !e.trim().is_empty()) {
        because.push_str(&format!(" Evidence: {ev}"));
    }
    let what = format!("A {} help has no answer: {reason}", class.as_str());
    let why = format!("a help from run {run} at ladder rung {ladder_pos} needs an owner");
    let key = question_key(run, node, class, reason);
    let blocker = crate::question_ladder::Blocker {
        node,
        key: &key,
        what: &what,
        because: &because,
        unblock: "Rule the help, or clear what it names",
        tried: "The route went to every rung the records name, and nobody read it.",
        why: &why,
        user_hold: None,
    };
    let runner: burn_watch::Runner = &mut run_fno;
    if let Err(e) = crate::question_ladder::raise_blocker(cwd, &blocker, runner) {
        eprintln!("help-router: {why}, but the question was not filed: {e}");
        return false;
    }
    emit_help_route(
        cwd,
        run,
        node,
        class,
        reason,
        rung,
        "question-page",
        "user-page",
        None,
        None,
        0,
        turn_key,
    );
    true
}

/// The key that makes one help one question. The ask door tells rows apart by
/// node, so a help with no node is keyed on its session and its reason.
fn question_key(run: &str, node: Option<&str>, class: HelpClass, reason: &str) -> String {
    let what = match node {
        Some(_) => class.as_str().to_string(),
        None => crate::loopcheck::digest8(&row_text(reason)),
    };
    format!("help:{run}:{what}")
}

/// Text as a route row stores it. A climb reads the reason off its row, so a
/// key made from the reason itself cuts it the same way.
fn row_text(text: &str) -> String {
    text.chars().take(500).collect()
}

fn parse_ts(raw: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|value| value.timestamp())
}

/// One newest route row: fire a past-due timer, record a proven read, or
/// climb one its holder's beat passed without a read. Rows already fired,
/// read or ruled are skipped by their route kind; a climbed row with a
/// delivery sits with its new holder, on a clock of its own.
fn act_on_route_row(
    home: &crate::paths::AgentsHome,
    config_cwd: &Path,
    row: &Value,
    now: i64,
    is_deferred: &mut impl FnMut(Option<&str>) -> bool,
) {
    let kind = row
        .pointer("/data/route")
        .and_then(Value::as_str)
        .unwrap_or("");
    let run = row.get("run").and_then(Value::as_str).unwrap_or("");
    if run.is_empty() {
        return;
    }
    match kind {
        "timer" => {
            let due = row_ts(row)
                + row
                    .pointer("/data/backoff_secs")
                    .and_then(Value::as_u64)
                    .unwrap_or(300) as i64;
            if now >= due && !is_deferred(route_key(row).node) {
                fire_timer(home, row, run);
            }
        }
        "off-session" | "climbed" => {
            let delivery = row
                .pointer("/data/delivery")
                .and_then(Value::as_str)
                .unwrap_or("");
            let to = row
                .pointer("/data/to")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !matches!(delivery, "queued" | "handed" | "failed")
                || is_deferred(route_key(row).node)
            {
                return;
            }
            // A proven read retires the row for good, so no later sweep
            // climbs it once the proof leaves the transcript tail. A queued
            // route counts too: the bus delivers it into the same transcript.
            if recipient_has_read(to, &route_key(row)) {
                follow_up(home, row, "read", row_ladder(row), None);
                return;
            }
            // An unreadable registry says nothing about the holder, so
            // nothing climbs on it.
            let Ok(teams) = crate::territory::live_teams(&home.registry_json()) else {
                return;
            };
            let journals = crate::tick_ledger::journals(home);
            let beat = crate::question_ladder::holder_beat(&teams, to, &journals);
            let interval = crate::lead_verdict_inputs::checkin_interval_secs(config_cwd);
            if unanswered(row_ts(row), beat, interval, now) {
                // The ask door refuses a question on a done node every time,
                // so a climb there would repeat on each sweep for good.
                let done = crate::backlog::model::Status::Done;
                if node_reads(config_cwd, route_key(row).node, done) {
                    follow_up(home, row, "closed", row_ladder(row), None);
                    return;
                }
                // The ruling check runs at climb time: a ruling recorded
                // while the row waited still holds the climb.
                if node_ruled(row.pointer("/node").and_then(Value::as_str)) {
                    follow_up(home, row, "ruled", row_ladder(row), None);
                    return;
                }
                climb(home, config_cwd, row, run, !teams.is_empty());
            }
        }
        _ => {}
    }
}

/// The read proof (Q10): the recipient transcript grew around the mail.
/// Bounded tail search for the route's proof; a transcript the reader cannot
/// resolve simply never proves a read, and the beat clock decides.
fn recipient_has_read(to: &str, key: &RouteKey<'_>) -> bool {
    let Some(path) = recipient_transcript(to) else {
        return false;
    };
    let marker = read_proof(key.run, key.class, key.turn);
    tail_contains(&path, &marker, 256 * 1024)
}

/// The recipient's transcript: the Claude projects store under every
/// account root, else the codex rollout. An id outside the uuid shape names
/// neither, and a harness that keeps no per-session file proves no read.
/// An opencode or agy recipient is that case: it never proves a read, so
/// its delivered route climbs once the clock passes. Silence is not a read,
/// and holding the route would leave the question without an owner.
fn recipient_transcript(to: &str) -> Option<PathBuf> {
    if !fno_mail::session::is_uuid_shape(to) {
        return None;
    }
    crate::claude_drive::find_transcript_any_root(to)
        .or_else(|| crate::codex_store::codex_rollout_path(None, to))
}

/// The bounded tail check the read proof uses: the last `cap` bytes of the
/// transcript searched for the marker.
fn tail_contains(path: &std::path::PathBuf, marker: &str, cap: u64) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let Ok(len) = file.seek(SeekFrom::End(0)) else {
        return false;
    };
    let start = len.saturating_sub(cap);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return false;
    }
    let mut buf = Vec::new();
    if file.read_to_end(&mut buf).is_err() {
        return false;
    }
    String::from_utf8_lossy(&buf).contains(marker)
}

/// The holder's beat passed: move the route to the next owner and mail them.
/// The climbed row lands first and on the row's own key, so one clock climbs
/// once. A failed write leaves the row eligible, and the next tick tries
/// again. Past the top lead the route becomes a question row.
fn climb(
    home: &crate::paths::AgentsHome,
    config_cwd: &Path,
    row: &Value,
    run: &str,
    leads_live: bool,
) {
    let key = route_key(row);
    let to_sid = row
        .pointer("/data/to")
        .and_then(Value::as_str)
        .unwrap_or("");
    // A holder the route addressed directly sits before the ladder, so its
    // climb starts at the ladder's first rung. A ladder rung climbs one step.
    let (next, target) = if holder_session(key.node).as_deref() == Some(to_sid) {
        (0, ladder_at(key.node, to_sid, 0, config_cwd))
    } else {
        let Some(target) = rung_above(home, config_cwd, &key, to_sid, leads_live) else {
            return;
        };
        (row_ladder(row) + 1, target)
    };
    match target {
        Target::Session(sid) => {
            let delivery = Some(("queued", "climb"));
            if !follow_up_to(home, row, "climbed", &sid, next, delivery) {
                return; // no durable climb row: a double climb beats a silent one
            }
            let text = "a help climbed the ladder. Its last holder never read it by its next beat; a ruling is owed.";
            let asker = holder_session(key.node).filter(|id| id != to_sid);
            let body = route_body(
                run,
                asker.as_deref(),
                key.class,
                key.turn,
                text,
                key.node,
                key.reason,
                None,
            );
            let _ = wake(&sid, &body);
        }
        // The question files first: a row that says it climbed while nothing
        // was filed would retire the help for good.
        _ => {
            let reason = match key.reason {
                "" => "nobody on the ladder read it",
                reason => reason,
            };
            if file_user_question(
                config_cwd, run, key.node, key.class, reason, None, 0, next, key.turn,
            ) {
                follow_up(home, row, "climbed", next, None);
            }
        }
    }
}

/// The owner above `to_sid` on the shared climb rule. `None` is a world no
/// read answers, which climbs nothing; with no live lead at all the route
/// needs no world to end on the question page.
fn rung_above(
    home: &crate::paths::AgentsHome,
    config_cwd: &Path,
    key: &RouteKey<'_>,
    to_sid: &str,
    leads_live: bool,
) -> Option<Target> {
    if !leads_live {
        return Some(Target::UserPage);
    }
    let w = crate::owner_ladder::world(home, config_cwd).ok()?;
    let held = Held {
        node: key.node,
        holder: to_sid,
        scope: None,
        skip: &[key.run],
    };
    match crate::owner_ladder::climb(&held, &w) {
        Climb::Successor(owner) | Climb::Up(owner) => owner.session.map(Target::Session),
        Climb::Stay | Climb::User => Some(Target::UserPage),
    }
}

/// What a sweep-side row copies from the row it follows. The sweep's key
/// is run, node, class and turn, so a follow-up that drops one of them
/// never supersedes its row.
struct RouteKey<'a> {
    run: &'a str,
    node: Option<&'a str>,
    class: HelpClass,
    turn: &'a str,
    /// Not part of the sweep's key. It rides along so that a later climb and
    /// its question still say what the session asked.
    reason: &'a str,
}

fn route_key(row: &Value) -> RouteKey<'_> {
    RouteKey {
        run: row.pointer("/run").and_then(Value::as_str).unwrap_or(""),
        node: row
            .pointer("/node")
            .and_then(Value::as_str)
            .filter(|n| !n.is_empty()),
        class: HelpClass::parse(
            row.pointer("/data/class")
                .and_then(Value::as_str)
                .unwrap_or(""),
        ),
        turn: row
            .pointer("/data/turn")
            .and_then(Value::as_str)
            .unwrap_or(""),
        reason: row
            .pointer("/data/reason")
            .and_then(Value::as_str)
            .unwrap_or(""),
    }
}

/// The ladder position a row stored.
fn row_ladder(row: &Value) -> u64 {
    row.pointer("/data/ladder")
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

/// One sweep-side route row, on the same key as the row it follows.
fn follow_up_row(
    key: &RouteKey<'_>,
    route: &str,
    to: &str,
    ladder: u64,
    delivery: Option<(&str, &str)>,
) -> Value {
    let mut data = json!({
        "class": key.class.as_str(),
        "route": route,
        "to": to,
        "ladder": ladder,
        "turn": key.turn,
        "reason": key.reason,
    });
    if let Some((kind, leg)) = delivery {
        if let Some(obj) = data.as_object_mut() {
            obj.insert("delivery".to_string(), json!(kind));
            obj.insert("leg".to_string(), json!(leg));
        }
    }
    let mut row = json!({
        "ts": crate::loopcheck::now_rfc3339_utc(),
        "v": 1,
        "type": "help_route",
        "source": "help-router",
        "run": key.run,
        "data": data,
    });
    if let Some(node) = key.node {
        if let Some(obj) = row.as_object_mut() {
            obj.insert("node".to_string(), json!(node));
        }
    }
    row
}

/// Write the row that follows `row` in the journal the sweep reads, so it
/// supersedes `row` there: `read`, `ruled`, `closed`, `climbed` or `fired`. Everything
/// but `route`, `ladder` and `delivery` copies from `row`, and a climb to a
/// new holder names it through [`follow_up_to`]. False when
/// nothing landed: the row it failed to retire stays eligible, and the next
/// tick tries again.
fn follow_up(
    home: &crate::paths::AgentsHome,
    row: &Value,
    route: &str,
    ladder: u64,
    delivery: Option<(&str, &str)>,
) -> bool {
    let to_sid = row
        .pointer("/data/to")
        .and_then(Value::as_str)
        .unwrap_or("");
    follow_up_to(home, row, route, to_sid, ladder, delivery)
}

fn follow_up_to(
    home: &crate::paths::AgentsHome,
    row: &Value,
    route: &str,
    to_sid: &str,
    ladder: u64,
    delivery: Option<(&str, &str)>,
) -> bool {
    match crate::claims::append_event_line(
        &home.events_jsonl(),
        &follow_up_row(&route_key(row), route, to_sid, ladder, delivery),
        std::time::Duration::from_secs(2),
    ) {
        Ok(()) => true,
        Err(error) => {
            eprintln!("help-router: {route} row write failed (non-fatal): {error}");
            false
        }
    }
}

/// The wait elapsed: wake the session with the timer's resolution. A
/// budget-class timer is the terminal route's resume leg: the body names
/// the resume, not a wait re-check. One wake retires the timer with its leg,
/// landed or not. A retry would queue a second mail for a session that
/// cannot be woken, so a lost wake is a row and never a second ask.
fn fire_timer(home: &crate::paths::AgentsHome, row: &Value, run: &str) {
    let to = row
        .pointer("/data/to")
        .and_then(Value::as_str)
        .unwrap_or(run);
    let body = if row.pointer("/data/class").and_then(Value::as_str) == Some("budget") {
        "help-router: your budget resume is due. The run was cut on its budget cap; resume from the resume receipt with the same cap. If the resumed run trips the cap again, the route asks the lead instead of you."
    } else {
        "help-router: your wait backoff elapsed. Re-check the condition you were waiting on; if it cleared, carry on, else re-emit <help class=\"wait\"> with fresh evidence."
    };
    let (delivered, leg) = wake(to, body);
    follow_up(
        home,
        row,
        "fired",
        0,
        Some((delivery_kind(delivered, leg), leg)),
    );
}

/// The `help_route` follow-up event: one row per route step, so a failed
/// step is visible and the sweep has its memory. Mirrors to the journal
/// the daemon sweep reads (sessions keep project logs of their own).
#[allow(clippy::too_many_arguments)]
fn emit_help_route(
    cwd: &Path,
    run: &str,
    node: Option<&str>,
    class: HelpClass,
    reason: &str,
    rung: u64,
    route_kind: &str,
    to: &str,
    delivery: Option<(&str, &str)>,
    backoff_secs: Option<u64>,
    ladder_pos: u64,
    turn_key: &str,
) {
    let mut data = json!({
        "class": class.as_str(),
        "reason": row_text(reason),
        "rung": rung,
        "route": route_kind,
        "to": row_text(to),
        "turn": row_text(turn_key),
    });
    if let Some((kind, leg)) = delivery {
        data["delivery"] = json!(kind);
        data["leg"] = json!(leg);
    }
    if let Some(secs) = backoff_secs {
        data["backoff_secs"] = json!(secs);
    }
    if route_kind == "off-session" {
        data["ladder"] = json!(ladder_pos);
    }
    let mut env = json!({
        "ts": crate::loopcheck::now_rfc3339_utc(),
        "v": 1,
        "type": "help_route",
        "source": "help-router",
        "run": run,
        "data": data,
    });
    if let Some(n) = node {
        env["node"] = json!(n);
    }
    let line_timeout = std::time::Duration::from_secs(2);
    let project = crate::paths::events_path(cwd);
    if let Err(error) = crate::claims::append_event_line(&project, &env, line_timeout) {
        eprintln!("help-router: route row write failed (non-fatal): {error}");
    }
    let sweep_journal = crate::paths::AgentsHome::from_env_opt().map(|home| home.events_jsonl());
    if let Some(global) = sweep_journal.filter(|global| *global != project) {
        if let Err(error) = crate::claims::append_event_line(&global, &env, line_timeout) {
            eprintln!(
                "help-router: route row mirror to {} failed (non-fatal): {error}",
                global.display()
            );
        }
    }
}

/// The sweep period: the daemon arm re-checks clocks and timers each tick.
const SWEEP_INTERVAL_SECS: u64 = 60;

/// The daemon arm state for the help-router sweep.
pub struct Arm {
    last_tick: std::sync::Mutex<Option<std::time::Instant>>,
    in_flight: std::sync::Arc<std::sync::atomic::AtomicBool>,
    config_cwd: PathBuf,
}

impl Arm {
    pub fn new(config_cwd: PathBuf) -> Self {
        Arm {
            last_tick: std::sync::Mutex::new(None),
            in_flight: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            config_cwd,
        }
    }
}

/// The cadence-gated sweep: fires timer routes past their backoff and
/// climbs every row, help or question, its holder's next beat left
/// unanswered.
pub fn maybe_tick(arm: &Arm, home: crate::paths::AgentsHome) {
    let due = {
        let mut last = arm.last_tick.lock().unwrap_or_else(|e| e.into_inner());
        let now = std::time::Instant::now();
        let fire = last.is_none_or(|t| t.elapsed().as_secs() >= SWEEP_INTERVAL_SECS);
        if fire {
            *last = Some(now);
        }
        fire
    };
    if !due {
        return;
    }
    if arm
        .in_flight
        .swap(true, std::sync::atomic::Ordering::SeqCst)
    {
        return;
    }
    let config_cwd = arm.config_cwd.clone();
    let flag = std::sync::Arc::clone(&arm.in_flight);
    tokio::task::spawn_blocking(move || {
        let _gate = crate::runtime::arm_pass::Gate::new(
            flag,
            "help_router",
            std::time::Duration::from_secs(SWEEP_INTERVAL_SECS),
        );
        sweep(&home, &config_cwd);
        crate::question_ladder::climb_unanswered(&home, &config_cwd, now_epoch());
    });
}

fn read_deferred_nodes(cwd: &Path) -> std::collections::HashSet<String> {
    crate::graph_store::read_deferred_node_ids(&crate::graph_get::graph_path_for(cwd))
        .unwrap_or_default()
}

/// One sweep pass over the global log: timers past due fire their wake;
/// off-session deliveries past the holder's beat without a read proof climb.
fn sweep(home: &crate::paths::AgentsHome, config_cwd: &Path) {
    sweep_with_deferred_read(home, config_cwd, || read_deferred_nodes(config_cwd));
}

fn sweep_with_deferred_read(
    home: &crate::paths::AgentsHome,
    config_cwd: &Path,
    mut read_deferred: impl FnMut() -> std::collections::HashSet<String>,
) {
    let global = home.events_jsonl();
    let now = now_epoch();
    let rows = crate::event_store::journal_text(&global, &["help_route"]);
    let mut newest: std::collections::HashMap<String, Value> = std::collections::HashMap::new();
    for line in rows.lines() {
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let key = row_key(&row);
        match newest.get(&key) {
            Some(prev) if row_ts(prev) > row_ts(&row) => {}
            _ => {
                newest.insert(key, row);
            }
        }
    }
    let deferred = std::cell::OnceCell::new();
    let mut is_deferred = |node: Option<&str>| {
        node.is_some_and(|id| deferred.get_or_init(&mut read_deferred).contains(id))
    };
    for (_key, row) in newest {
        act_on_route_row(home, config_cwd, &row, now, &mut is_deferred);
    }
}

/// The sweep key: the four fields `route_key` reads, so a follow-up row
/// lands on the key of the row it follows.
fn row_key(row: &Value) -> String {
    let key = route_key(row);
    format!(
        "{}|{}|{}|{}",
        key.run,
        key.node.unwrap_or(""),
        key.class.as_str(),
        key.turn
    )
}

fn row_ts(row: &Value) -> i64 {
    row.get("ts")
        .and_then(Value::as_str)
        .and_then(parse_ts)
        .unwrap_or(0)
}

fn now_epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// The generated routing page (docs/architecture/help-routing.md), rendered
/// from the enum and the route table so the doc cannot drift. The
/// completeness test blesses with HELP_ROUTING_BLESS=1.
pub fn render_routing_page() -> String {
    let all = [
        HelpClass::StalePlan,
        HelpClass::MissingPrereq,
        HelpClass::CiRed,
        HelpClass::Stuck,
        HelpClass::Held,
        HelpClass::Wait,
        HelpClass::EnvDenied,
        HelpClass::GateDeadlock,
        HelpClass::GateUnsatisfiable,
        HelpClass::Question,
        HelpClass::Budget,
        HelpClass::Unclassified,
    ];
    let mut out = String::from(
        "<!-- generated: crates/fno-agent/src/help_router.rs renders this; HELP_ROUTING_BLESS=1 rewrites it. Edits are refused by generated-write-guard. -->\n\n# Help routing\n\nEvery `<help class=... reason=... evidence=...>` routes to its next step. The run takes that step in the same session or by mail to the rung that owns it. The chain ends only at a guard that names its owner.\n\n| Class | First route (rung 0) | Escalation |\n|---|---|---|\n",
    );
    for class in all {
        let first = route(class, 0);
        let next = route(class, 2);
        let first_kind = route_kind(&first);
        let next_kind = route_kind(&next);
        out.push_str(&format!(
            "| `{}` | {} | {} |\n",
            class.as_str(),
            route_cell(&first, first_kind),
            route_cell(&next, next_kind),
        ));
    }
    out.push_str("\n## Flow\n\n```mermaid\nflowchart TD\n    help[\"<help class=...>\"] --> scan[\"stop-hook scan writes the blocked row\"]\n    scan --> route{\"route(class, rung)\"}\n    route -->|in-session| block[\"stop hook blocks with the route text (2-cap)\"]\n    route -->|off-session| mail[\"fno/help-router mail to the owner rung\"]\n    route -->|timer| wait[\"daemon arm fires the wake after the backoff\"]\n    mail -->|unread at the next beat| climb[\"climb the owner ladder one rung\"]\n    climb --> page[\"past the top lead it becomes a question row\"]\n```\n\n## Emission rule\n\nEmit the tag, then take the routed step. STOP only for irreversible, money, public surface, or taste. The in-session classes block at most twice per run and class (the third help mails the lead). Question climbs the owner ladder one lead at a time, on the holder's beat.\n\n## Delivery legs and the beat clock\n\nOff-session routes deliver through `burn_watch::wake_with_text`: mail from `fno/help-router` first. A durable receipt triggers the resume fallback. Both legs start with the same header line, `` `@fno/help-router · <mail id>` ``, so a notice never reads as words the user typed. The route row records the leg that landed (queued, handed, failed). A read is proven in the recipient transcript at the sweep. A delivery the holder has not read by its next beat climbs to the nearest live lead above it. The clock is the first check-in after the delivery plus 10 minutes, and one check-in interval plus 10 minutes when no check-in lands. A holder that is no live lead has 10 minutes. Past the top lead the route becomes a question row on the node, and the question ladder holds it ([attention items](attention-items.md)).\n\nA live decision on the escalation's node records `ruled` instead and sends nothing, so a lead's ruling cannot be re-asked.
");
    out
}

fn route_kind(r: &Route) -> &'static str {
    match r {
        Route::InSession(_) => "in-session",
        Route::OffSession { to, .. } => match to {
            Recipient::Holder => "off-session, node holder",
            Recipient::Lead => "off-session, lead",
            Recipient::Ladder => "off-session, ladder",
            Recipient::EvidenceHolder => "off-session, evidence holder",
        },
        Route::Timer { .. } => "timer",
    }
}

fn route_cell(r: &Route, kind: &'static str) -> String {
    match r {
        Route::InSession(text) => format!("in-session: {text}"),
        Route::OffSession { text, .. } => format!("{kind}: {}", text.trim()),
        Route::Timer { backoff_secs } => format!("timer: {backoff_secs}s backoff, 5m/10m/15m cap"),
    }
}

#[cfg(test)]
#[path = "help_router_tests.rs"]
mod tests;
