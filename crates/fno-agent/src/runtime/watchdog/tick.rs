//! The pr-watch tick's watchdog leg, whole: the tick calls one command and folds
//! its answer into its arm row. The tick's deadline is fatal, so every expensive
//! step reads the budget left first.

use super::apply::outcome_event;
use super::recoverable::{apply_recoverable_with, run_recoverable_sweep};
use super::restart::{Kind, Want};
use super::sweep::{
    breaker_part, emit_event, fresh_non_leave, last_events_signature,
    last_recovery_events_signature, now_epoch_s, payload_verdicts, read_entries, sweep_over,
    union_signature, verdict_signature, write_sweep_file, SweepWrite,
};
use super::tail::{facts_from_entries, tail_facts, TAIL_RECORDS};
use super::{finished_with_the_tree, Verdict, LEAVE, QUIET_AFTER_S, RECOVERABLE, STRANDED};
use crate::backlog::worked::FleetRow;
use serde_json::{json, Value};
use std::cell::{Cell, LazyCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

/// A budget under the roster probe's measured cost buys a guaranteed timeout.
const ROSTER_FLOOR_S: f64 = 8.0;
/// A restart runs outside the phase, so a pass needs time only to check the
/// session again and start one process.
pub(crate) const START_FLOOR_S: f64 = 5.0;
/// One Codex recovery scan's cost over a root.
const RECOVERY_ROOT_FLOOR_S: f64 = 3.0;
const RECOVERY_RECENCY_S: f64 = 24.0 * 3600.0;
/// Codex sessions one pass may adopt. The rest wait for the next pass.
const RECOVERY_ADOPT_CAP: usize = 3;
/// The session lanes stop with this much of the pass left, so the report
/// keeps its time whatever the roster read costs.
const REPORT_FLOOR_S: f64 = 8.0;
/// The report keeps working after its own deadline (a node lookup for each
/// tree, then the publish), so that deadline stops short of the pass's.
const REPORT_TAIL_S: f64 = 4.0;

struct Clock {
    deadline: Instant,
}

impl Clock {
    fn left(&self) -> f64 {
        self.deadline
            .saturating_duration_since(Instant::now())
            .as_secs_f64()
    }
}

fn cwd() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn config_bool(keys: &[&str], default: bool) -> Option<bool> {
    match crate::agents_config::config_lookup(&cwd(), keys) {
        None => Some(default),
        Some(value) => value.as_bool(),
    }
}

/// The lane's arming question, answered as its first false key=value, or None
/// when armed. `mode` None asks only whether the lane runs at all.
fn gate_reason(mode: Option<&str>) -> Option<String> {
    let block = crate::agents_config::config_lookup(&cwd(), &["recovery", "watchdog"]);
    // A one-word `watchdog = "off"` predates the nested block and still parses.
    let (enabled, lane_mode) = match block.as_ref() {
        Some(toml::Value::String(word)) => {
            let word = word.trim().to_lowercase();
            let on = !word.is_empty() && word != "off";
            (on, if on { word } else { "report".to_string() })
        }
        Some(toml::Value::Table(table)) => (
            table
                .get("enabled")
                .and_then(toml::Value::as_bool)
                .unwrap_or(false),
            table
                .get("mode")
                .and_then(toml::Value::as_str)
                .unwrap_or("report")
                .to_string(),
        ),
        _ => (false, "report".to_string()),
    };
    if !enabled {
        return Some("recovery.watchdog.enabled=false".to_string());
    }
    if let Some(wanted) = mode {
        if lane_mode != wanted {
            return Some(format!(
                "recovery.watchdog.mode='{lane_mode}' (wanted {wanted})"
            ));
        }
    }
    match config_bool(&["recovery", "enabled"], true) {
        Some(true) => {}
        Some(false) => return Some("recovery.enabled=false".to_string()),
        None => return Some("watchdog keys unresolved (partial settings)".to_string()),
    }
    match config_bool(&["autonomy", "enabled"], true) {
        Some(true) => {}
        Some(false) => return Some("autonomy.enabled=false".to_string()),
        None => return Some("watchdog keys unresolved (partial settings)".to_string()),
    }
    None
}

pub(crate) fn wake_armed() -> bool {
    gate_reason(Some("wake")).is_none() && crate::autonomy_policy::restart_allowed(&cwd())
}

/// `census watchdog-arming`: one condition, every reader. A freshness reader that
/// does not share the producer's condition once printed a dead cadence for a lane
/// that was off on purpose.
pub fn run_arming() -> i32 {
    let off = gate_reason(None);
    println!(
        "{}",
        json!({"armed": off.is_none(), "wake_armed": wake_armed(), "off_detail": off})
    );
    0
}

/// The transcripts one pass read, by session.
type Entries = BTreeMap<String, Option<Vec<Value>>>;

fn last_turn(entries: &Entries, session: &str) -> Option<f64> {
    let records = entries.get(session)?.as_deref();
    facts_from_entries(records, TAIL_RECORDS)?.last_event_epoch
}

/// The stranded rows, each with its new route. One list read serves them all: a
/// provider outage strands many sessions together. An unread list moves none,
/// because the way home would be lost.
fn reroute_wants(
    rows: &[FleetRow],
    verdicts: &[Verdict],
    want: &dyn Fn(Kind, &FleetRow) -> Want,
    now: f64,
) -> Vec<Want> {
    let stranded: Vec<&FleetRow> = verdicts
        .iter()
        .zip(rows)
        .filter(|(verdict, _)| verdict.verdict == STRANDED)
        .map(|(_, row)| row)
        .collect();
    if stranded.is_empty() {
        return Vec::new();
    }
    let Some(routes) = super::stranded::routes(&cwd().to_string_lossy()) else {
        eprintln!("pr-watch: watchdog cannot read the session routes, no reroute");
        return Vec::new();
    };
    stranded
        .into_iter()
        .map(|row| {
            let mut reroute = want(Kind::Reroute, row);
            let current = routes.get(&row.row_id);
            let (route, home) = super::stranded::plan(current, reroute.last_turn, now);
            reroute.route = Some(route);
            reroute.home = home;
            reroute
        })
        .collect()
}

/// Start at most one restart, and tell the operator of each signed-out session.
fn restart_lane(
    clock: &Clock,
    now: f64,
    rows: &[FleetRow],
    entries: &Entries,
    verdicts: &[Verdict],
) -> i64 {
    let last_turn = |session: &str| last_turn(entries, session);
    // Read on the first question: most passes ask none. A fleet row carries no
    // pid for a claude session, so the vendor's own listing answers.
    let roster = LazyCell::new(crate::claude_roster::read_all_agents_union_fresh);
    // A session missing from a partial listing can still be alive.
    let whole = || roster.is_known();
    let alive = |session: &str| {
        let held = roster.holds_session(session);
        (held || whole()).then_some(held)
    };
    let pids_of = |session: &str| (roster.live_pids(session), whole());
    let want = |kind: Kind, row: &FleetRow| Want {
        kind,
        session: row.row_id.clone(),
        name: row.name.clone(),
        cwd: row.cwd.clone(),
        route: None,
        home: None,
        last_turn: last_turn(&row.row_id),
        host: None,
    };
    let mut signed_out = signed_out_rows(rows, entries);
    signed_out.retain(|(row, _)| !super::restart::revived(&row.row_id, last_turn(&row.row_id)));
    let mut started = None;
    if clock.left() < START_FLOOR_S {
        eprintln!("pr-watch: watchdog restart budget spent, left for the next pass");
    } else {
        let mut wants = super::stranded::return_wants(rows, &last_turn, &alive, now);
        // The one process to replace must be known, or any process reads as the
        // new one. A session with no process has ended, and is not brought back.
        wants.extend(signed_out.iter().filter_map(|(row, _)| {
            let (pids, true) = pids_of(&row.row_id) else {
                return None;
            };
            let &[host] = pids.as_slice() else {
                return None;
            };
            Some(Want {
                host: Some(host),
                ..want(Kind::SignedOut, row)
            })
        }));
        wants.extend(reroute_wants(rows, verdicts, &want, now));
        started = super::restart::run(&wants, &pids_of, now);
    }
    tell_signed_out(&signed_out, started.as_deref(), &last_turn);
    i64::from(started.is_some())
}

/// Adopt the Codex sessions no registry row holds. Returns every result.
fn codex_lane(clock: &Clock, now: f64, roots: &[PathBuf], fresh: &BTreeSet<String>) -> Vec<Value> {
    let mut results: Vec<Value> = Vec::new();
    let mut scans = Vec::new();
    for (done, root) in roots.iter().enumerate() {
        // Per root, not once before the loop.
        if clock.left() < RECOVERY_ROOT_FLOOR_S {
            eprintln!("pr-watch: Codex recovery scan stopped after {done} root(s)");
            break;
        }
        let (_payload, _rows, scan) =
            run_recoverable_sweep(root, RECOVERY_RECENCY_S, Some(now), None);
        if !scan.complete {
            eprintln!(
                "pr-watch: Codex recovery scan refused for {}",
                root.display()
            );
            continue;
        }
        scans.push(scan);
    }
    let allow = adoption_allowance(RECOVERY_ADOPT_CAP);
    let registry = crate::paths::AgentsHome::shared_registry_json();
    for scan in &scans {
        for item in apply_recoverable_with(scan, &registry, Some(&allow)) {
            let outcome = item.get("outcome").and_then(Value::as_str).unwrap_or("");
            let session = item.get("session_id").and_then(Value::as_str).unwrap_or("");
            // A non-applied candidate is refound by every tick until it ages out;
            // publish it once per recovery signature. Deferred was never attempted.
            if outcome == "applied" || (outcome != "deferred" && fresh.contains(session)) {
                emit_event(
                    outcome_event(outcome),
                    json!({
                        "row_id": session,
                        "verdict": RECOVERABLE,
                        "detail": item.get("detail").cloned().unwrap_or(Value::Null),
                        "outcome": outcome,
                    }),
                );
            }
            results.push(item);
        }
    }
    results
}

/// True for the first `cap` calls, then false: one pass tries at most `cap`
/// adoptions, across every root.
fn adoption_allowance(cap: usize) -> impl Fn() -> bool {
    let tried = Cell::new(0);
    move || {
        let next = tried.get() + 1;
        tried.set(next);
        next <= cap
    }
}

/// What the event lane has said after this pass.
fn recovery_signature(results: &[Value], prev_recovery: &str, payload: &Value) -> String {
    // What was published, plus what was already published, minus deferred ids a
    // publish-before-apply never actually said.
    let session_of = |item: &Value| -> String {
        item.get("session_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let outcome_of = |item: &Value| -> String {
        item.get("outcome")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let deferred: BTreeSet<String> = results
        .iter()
        .filter(|i| outcome_of(i) == "deferred")
        .map(session_of)
        .collect();
    let published: BTreeSet<String> = results
        .iter()
        .filter(|i| outcome_of(i) != "deferred")
        .map(session_of)
        .collect();
    let merged = union_signature(&[prev_recovery, &verdict_signature(payload)]);
    let mut parts: Vec<String> = merged
        .split(';')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    parts.extend(published.iter().map(|sid| format!("{sid}:{RECOVERABLE}")));
    parts
        .into_iter()
        .filter(|part| match part.split_once(':') {
            Some((head, _)) => !deferred.contains(head),
            None => true,
        })
        .collect::<Vec<_>>()
        .join(";")
}

/// The restart lane and the Codex recovery lane, over the roster this tick
/// already read. A plain wake is only told: a quiet session is most often
/// parked on a person. Returns the started count and every recovery result.
fn wake_mode(
    clock: &Clock,
    now: f64,
    roots: &[PathBuf],
    outages: &Value,
    rows: &[FleetRow],
    entries: &Entries,
) -> (i64, Vec<Value>) {
    let mut payload = sweep_over(rows, entries, Vec::new(), now, outages);
    if let Some(refused) = payload.get("refused").and_then(Value::as_str) {
        // Zero rows read is an instrument failure: no events, no gates.
        eprintln!("pr-watch: watchdog sweep refused: {refused}");
        payload = json!({"verdicts": [], "counts": {}, "warnings": []});
    }
    let prev_recovery = last_recovery_events_signature();
    let fresh = fresh_non_leave(&payload, &prev_recovery);
    let verdicts = payload_verdicts(&payload);
    for verdict in &verdicts {
        if verdict.verdict != LEAVE && fresh.contains(&verdict.row_id) {
            emit_event(
                "watchdog_verdict",
                json!({"row_id": verdict.row_id, "name": verdict.name, "verdict": verdict.verdict, "basis": verdict.basis}),
            );
        }
    }
    let acted = restart_lane(clock, now, rows, entries, &verdicts);
    let results = codex_lane(clock, now, roots, &fresh);
    write_sweep_file(
        "tick",
        now,
        SweepWrite {
            recovery_events_signature: Some(recovery_signature(&results, &prev_recovery, &payload)),
            provider_outages: Some(outages.clone()),
            ..SweepWrite::default()
        },
    );
    (acted, results)
}

/// When the operator was last told of one signed-out session, under the sweep
/// state root in a session-keyed subfolder.
fn signed_out_stamp_path(session_id: &str) -> Option<PathBuf> {
    let clean: String = session_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    if clean.is_empty() {
        return None;
    }
    Some(
        super::sweep::state_root()
            .join("watchdog-signed-out")
            .join(format!("{clean}.stamp")),
    )
}

/// Was the operator told of this signed-out turn? Only a newer turn tells again.
fn told_of_turn(session_id: &str, last_turn: Option<f64>) -> bool {
    let Some(path) = signed_out_stamp_path(session_id) else {
        return true;
    };
    let told = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| text.trim().parse::<f64>().ok());
    told.is_some_and(|told| last_turn.is_none_or(|turn| turn <= told))
}

fn mark_told(session_id: &str) {
    if let Some(path) = signed_out_stamp_path(session_id) {
        if let Some(dir) = path.parent() {
            drop(std::fs::create_dir_all(dir));
        }
        drop(std::fs::write(&path, now_epoch_s().to_string()));
    }
}

/// The signed-out backstop lane: sessions whose LAST assistant record is
/// the harness-authored reply (model `<synthetic>`) answer every process
/// and socket probe live while the model cannot run - the 2026-11-18
/// logout that burned a lead's prompts for an hour while every instrument
/// read the row as fine. The StopFailure hook is the primary detector; this
/// lane catches what a hook that never fired misses.
/// Only a logout acts: a weekly limit waits on the account and an API 400
/// poisons the transcript (a fresh worker is the fix), so neither respawns.
fn signed_out_rows<'a>(
    rows: &'a [FleetRow],
    entries: &Entries,
) -> Vec<(&'a FleetRow, crate::synthetic_tail::SyntheticTail)> {
    rows.iter()
        .filter(|row| row.agent == "claude")
        .filter_map(|row| {
            let records = entries.get(&row.row_id)?.as_ref()?;
            let tail = crate::synthetic_tail::from_records(records)?;
            (tail.why == crate::synthetic_tail::SyntheticWhy::SignedOut).then_some((row, tail))
        })
        .collect()
}

/// One notice for one signed-out turn, which says what this pass did for it.
fn tell_signed_out(
    signed_out: &[(&FleetRow, crate::synthetic_tail::SyntheticTail)],
    started: Option<&str>,
    last_turn: &dyn Fn(&str) -> Option<f64>,
) {
    for (row, tail) in signed_out {
        if told_of_turn(&row.row_id, last_turn(&row.row_id)) {
            continue;
        }
        let restarted = started == Some(row.row_id.as_str());
        let next = if restarted {
            "a restart is running"
        } else {
            "it needs a restart"
        };
        let notified = crate::operator_notice::notify_operator_confirmed(
            "fno: signed-out session",
            &format!("{} is signed out ({}); {next}", row.name, tail.excerpt),
            None,
        );
        if notified {
            mark_told(&row.row_id);
        }
        let outcome = match (notified, restarted) {
            (true, true) => "asked",
            (true, false) => "page_only",
            (false, _) => "quiet",
        };
        emit_event(
            "signed_out_respawn",
            json!({
                "row_id": row.row_id,
                "name": row.name,
                "excerpt": tail.excerpt,
                "notified": notified,
                "outcome": outcome,
            }),
        );
    }
}

/// `{armed, off_detail}` when the lane is off, else the leg's whole answer. A
/// spent budget is `skip_reason: budget_spent`, not a failure of the sweep.
fn run_leg(clock: &Clock) -> Value {
    if let Some(off) = gate_reason(None) {
        return json!({"armed": false, "off_detail": off, "wake_armed": false});
    }
    let now = now_epoch_s();
    let mut roots = super::unfinished::report_roots();
    if roots.is_empty() {
        if let Some(root) = crate::paths_cli::repo_root() {
            roots.push(root);
        }
    }
    let lane_roots = roots.clone();
    let done = pass(
        clock,
        Floors::LIVE,
        move |lanes| sessions_leg(&lanes, now, &lane_roots),
        |deadline| {
            // The report honors the deadline by leaving late roots unscanned:
            // their dimensions read unknown, never clean.
            let snapshot =
                super::unfinished::build_report_with_deadline(&roots, now, Some(deadline));
            let mail_to =
                crate::agents_config::config_lookup(&cwd(), &["recovery", "watchdog", "mail_to"])
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default();
            let log = |line: &str| eprintln!("pr-watch: {line}");
            super::unfinished::publish_report(&snapshot, "tick", now, &mail_to, Some(&log));
            snapshot
        },
    );
    leg_answer(done)
}

/// The time rules of one pass. Seconds, so a test can shrink them.
#[derive(Clone, Copy)]
struct Floors {
    roster: f64,
    report: f64,
    tail: f64,
}

impl Floors {
    const LIVE: Floors = Floors {
        roster: ROSTER_FLOOR_S,
        report: REPORT_FLOOR_S,
        tail: REPORT_TAIL_S,
    };
}

struct Pass<R> {
    sessions: Value,
    report: R,
    sessions_s: f64,
    report_s: f64,
}

/// The session lanes first, on their own clock that stops `report` short of the
/// pass, then the report with the rest. The lanes act on live sessions; the
/// report is a slow scan that resumes where it stopped. The lanes run on a
/// thread, so a roster read that hangs past their clock costs the report
/// nothing: the pass moves on, and the thread ends with the process.
fn pass<R>(
    clock: &Clock,
    floors: Floors,
    sessions: impl FnOnce(Clock) -> Value + Send + 'static,
    report: impl FnOnce(Instant) -> R,
) -> Pass<R> {
    let started = Instant::now();
    let lanes = Clock {
        deadline: clock
            .deadline
            .checked_sub(Duration::from_secs_f64(floors.report))
            .unwrap_or(started),
    };
    let sessions = if lanes.left() < floors.roster {
        json!({
            "skip_reason": "budget_spent",
            "detail": format!(
                "{:.1}s left for the session lanes, under the {:.0}s a roster probe costs",
                lanes.left(),
                floors.roster
            ),
        })
    } else {
        let wait = Duration::from_secs_f64(lanes.left());
        let (send, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // The pass may have moved on; then nobody reads this answer.
            drop(send.send(sessions(lanes)));
        });
        match answer.recv_timeout(wait) {
            Ok(answer) => answer,
            Err(RecvTimeoutError::Timeout) => json!({
                "skip_reason": "budget_spent",
                "detail": format!(
                    "the session lanes did not finish in {:.1}s",
                    wait.as_secs_f64()
                ),
            }),
            // The thread panicked: a fault, not a spent budget.
            Err(RecvTimeoutError::Disconnected) => json!({
                "skip_reason": "sweep_failed",
                "detail": "the session lanes stopped without an answer",
            }),
        }
    };
    let sessions_s = started.elapsed().as_secs_f64();
    let report_started = Instant::now();
    let deadline = clock
        .deadline
        .checked_sub(Duration::from_secs_f64(floors.tail))
        .filter(|at| *at > report_started)
        .unwrap_or(report_started);
    let report = report(deadline);
    Pass {
        sessions,
        report,
        sessions_s,
        report_s: report_started.elapsed().as_secs_f64(),
    }
}

/// The roster, the provider outages and the wake lanes, under the lanes' clock.
fn sessions_leg(clock: &Clock, now: f64, roots: &[PathBuf]) -> Value {
    // Measured once per tick, in both modes: a breaker must be visible from a
    // plain report tick.
    let (rows, _warnings) = super::sweep::fleet_rows();
    let entries = read_entries(&rows);
    let outages = super::outage::measure_provider_outages(&rows, now, &entries);
    // The sweep file is the only memory of what the event lane already said, so a
    // first tick after a wipe re-announces the open breaker. That is correct.
    let prev_events = last_events_signature();
    let previous: BTreeSet<&str> = prev_events.split(';').filter(|p| !p.is_empty()).collect();
    let mut emitted: Vec<String> = Vec::new();
    for breaker in outages
        .get("breakers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let part = breaker_part(breaker);
        if !previous.contains(part.as_str()) {
            let text = |key: &str| breaker.get(key).and_then(Value::as_str).unwrap_or("");
            emit_event(
                "provider_breaker_transition",
                json!({
                    "outage_epoch": text("outage_epoch"),
                    "provider": text("provider"),
                    "account": text("account"),
                    "phase": "open",
                    "count": breaker.get("row_ids").and_then(Value::as_array).map_or(0, Vec::len),
                }),
            );
        }
        emitted.push(part);
    }
    let mut stamped: BTreeSet<String> = previous.iter().map(|p| p.to_string()).collect();
    stamped.extend(emitted);
    write_sweep_file(
        "tick",
        now,
        SweepWrite {
            events_signature: Some(stamped.into_iter().collect::<Vec<_>>().join(";")),
            provider_outages: Some(outages.clone()),
            ..SweepWrite::default()
        },
    );
    let wake = wake_armed();
    let (acted, results) = if wake {
        wake_mode(clock, now, roots, &outages, &rows, &entries)
    } else {
        (0, Vec::new())
    };
    let count_outcome = |word: &str| {
        results
            .iter()
            .filter(|i| i.get("outcome").and_then(Value::as_str) == Some(word))
            .count()
    };
    json!({
        "wake_armed": wake,
        "acted": acted,
        "recoverable_applied": count_outcome("applied"),
        "recoverable_remaining": count_outcome("deferred"),
    })
}

/// The leg's answer row: the lanes' answer beside the unfinished-report counts
/// and the time each part took.
fn leg_answer(done: Pass<super::unfinished::Snapshot>) -> Value {
    let payload = super::unfinished::snapshot_payload(&done.report);
    let counts: Vec<String> = payload
        .get("counts")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(_, v)| !v.is_null())
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    let steps = format!(
        "sessions={:.1}s report={:.1}s",
        done.sessions_s, done.report_s
    );
    let mut answer = match done.sessions {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    if let Some(detail) = answer
        .get("detail")
        .and_then(Value::as_str)
        .map(|detail| format!("{detail}; {steps}"))
    {
        answer.insert("detail".into(), json!(detail));
    }
    answer.insert("armed".into(), json!(true));
    answer.insert("counts".into(), json!(counts.join(" ")));
    answer.insert("steps".into(), json!(steps));
    Value::Object(answer)
}

/// `census watchdog-fleet`: the roster the claim readers index by node. The
/// warnings travel with the rows, since a blocking one refuses the whole read.
pub fn run_fleet() -> i32 {
    let (rows, warnings) = super::sweep::fleet_rows();
    let rows: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "row_id": row.row_id,
                "name": row.name,
                "state": row.state,
                "node": row.node,
                "cwd": row.cwd,
                "pid": row.pid,
                "pid_start_time": row.pid_start_time,
                "mux": row.mux,
                "stopped_at": row.stopped_at,
            })
        })
        .collect();
    println!("{}", json!({"rows": rows, "warnings": warnings}));
    0
}

/// `census watchdog-tick --budget-s N`: one JSON answer on stdout, always exit 0
/// once the budget parses, so the tick's own wrap stays the only fatal path.
pub fn run(args: &[String]) -> i32 {
    let budget = match args {
        [flag, value] if flag == "--budget-s" => value.parse::<f64>().ok(),
        _ => None,
    };
    let Some(budget) = budget else {
        eprintln!("usage: fno-agent census watchdog-tick --budget-s SECONDS");
        return 2;
    };
    let clock = Clock {
        deadline: Instant::now() + Duration::from_secs_f64(budget.max(0.0)),
    };
    println!("{}", run_leg(&clock));
    0
}

/// `census watchdog-tail --session S --cwd C [--harness H]`: the claim and roster
/// readers' one question. Is this session finished with its tree, and what does
/// its tail read? Unreadable input answers `finished: false`, which keeps a claim.
pub fn run_tail(args: &[String]) -> i32 {
    let mut session = String::new();
    let mut cwd_arg = String::new();
    let mut harness: Option<String> = None;
    let mut index = 0;
    while index + 1 < args.len() {
        match args[index].as_str() {
            "--session" => session = args[index + 1].clone(),
            "--cwd" => cwd_arg = args[index + 1].clone(),
            "--harness" => harness = Some(args[index + 1].clone()),
            other => {
                eprintln!("fno-agent census watchdog-tail: unknown flag {other}");
                return 2;
            }
        }
        index += 2;
    }
    let harness = harness.unwrap_or_else(|| harness_for_session(&session));
    let facts = tail_facts(&session, &cwd_arg, &harness, TAIL_RECORDS);
    let now = now_epoch_s();
    let word = facts.as_ref().and_then(|f| {
        f.last_event_epoch.map(|epoch| {
            crate::session_truth::classify_tail(
                f.last_role.as_deref(),
                &f.last_text,
                Some((now - epoch).max(0.0)),
                crate::session_truth::STALLED_AFTER_S,
            )
        })
    });
    println!(
        "{}",
        json!({
            "has_transcript": facts.is_some(),
            "last_event_epoch": facts.as_ref().and_then(|f| f.last_event_epoch),
            "truth": word,
            "finished": finished_with_the_tree(facts.as_ref(), now, QUIET_AFTER_S),
        })
    );
    0
}

/// The harness owning a session; claude when the registry does not know it.
fn harness_for_session(session_id: &str) -> String {
    crate::state::load_registry(&crate::paths::AgentsHome::from_env().registry_json())
        .ok()
        .and_then(|registry| {
            registry
                .entries
                .iter()
                .find(|e| e.harness_session_id.as_deref() == Some(session_id))
                .and_then(|e| e.harness.clone())
        })
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "claude".to_string())
}

#[cfg(test)]
#[path = "tick_tests.rs"]
mod tests;
