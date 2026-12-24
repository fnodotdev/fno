//! Daemon-owned expiry for sessions parked on a local `<watching>` intent.
//!
//! The hook records the declaration in the checked global event stream. This
//! arm folds only a bounded recent window, confirms the same session still
//! owns exactly one live node claim, and uses the burn-watch mail/resume lane.
//! It never signals or kills the watched process.

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::harness::{AsHarness, Harness};
use crate::paths::AgentsHome;

const INTERVAL: Duration = Duration::from_secs(60);
const WINDOW_MS: i64 = 24 * 60 * 60 * 1000;
const MAX_EVENTS: u32 = 10_000;
/// How far past its bound a claude watch runs before the daemon wakes it: the
/// session's own watcher ends at the bound and wakes it first.
const OWN_WATCHER_GRACE_MS: i64 = 2 * 60 * 1000;
/// A wake that no turn followed is sent again after this long.
pub(crate) const RETRY_AFTER_MS: i64 = 5 * 60 * 1000;
/// The first wake plus two repeats. Past it the node's lead gets a blocker.
pub(crate) const MAX_WAKES: usize = 3;
const MAX_LIVE_JOURNAL_BYTES: u64 = 16 * 1024 * 1024;
pub(crate) const WATCH_IDLE: &str = "loop_check_watch_idle";
pub(crate) const WAKE_EVENT: &str = "loop_check_watch_expiry_wake";
/// The daemon-journal rows that say when a session's host started and
/// whether a turn runs on it.
const HOST_REPORTS: &[&str] = &[
    "session_report_stored",
    "inside_leg_report",
    "codex_thread_inside_leg",
];
/// The rows that say a turn started or ended: a hook's own report, and the
/// thread driver's for a codex thread, which no hook reports.
pub(crate) const TURN_REPORTS: &[&str] = &["inside_leg_report", "codex_thread_inside_leg"];
const ACTIVITY_AND_TERMINAL: &[&str] = &[
    "loop_check",
    "termination",
    "mission_complete",
    "agent_stopped",
    "agent_exited",
    "inside_leg_completed",
    "ci_tier_wake",
];

#[derive(Default)]
pub struct Arm {
    last_tick: Mutex<Option<Instant>>,
    in_flight: Arc<AtomicBool>,
}

#[derive(Debug, Clone)]
pub(crate) struct Watch {
    pub event_id: String,
    pub seq: i64,
    /// The address every reader joins on: the harness session id the row
    /// names, or the run id on a row that names none.
    pub session_id: String,
    /// The target run's id. A terminal row from another writer can carry it
    /// alone, so it also says whether a row belongs to this watch's run.
    pub run_id: String,
    /// The authoring session's harness, as the stop gate recorded it.
    pub harness: String,
    /// The PR the tag names; null when the tag names no positive PR number.
    /// The CI-settle poller reads it; the expiry arm ignores it.
    pub pr: Option<i64>,
    pub node: String,
    pub blocker: String,
    pub task_id: Option<String>,
    pub reason: Option<String>,
    pub expires_at_ms: i64,
    pub ts_ms: i64,
    pub cwd: String,
}

#[derive(Debug, Clone)]
pub(crate) struct OverdueWatch {
    pub session_id: String,
    pub overdue_ms: i64,
}

#[derive(Debug, Clone)]
pub(crate) struct Evidence {
    pub event_id: String,
    pub seq: i64,
    pub ts_ms: i64,
    pub kind: String,
    pub session_id: Option<String>,
    pub data: Value,
}

impl Evidence {
    fn run_id(&self) -> Option<&str> {
        self.data.pointer("/session_id").and_then(Value::as_str)
    }
}

impl Watch {
    /// Whether a row comes from this watch's session, by either identity.
    fn owns(&self, row: &Evidence) -> bool {
        row.session_id.as_deref() == Some(self.session_id.as_str())
            || row.run_id() == Some(self.run_id.as_str())
    }

    fn is_before(&self, row: &Evidence) -> bool {
        (row.ts_ms, row.seq) > (self.ts_ms, self.seq)
    }

    /// Whether a later row of this watch's own session ends it.
    fn ended_by(&self, row: &Evidence) -> bool {
        match row.kind.as_str() {
            WATCH_IDLE
            | "termination"
            | "mission_complete"
            | "agent_stopped"
            | "agent_exited"
            | "inside_leg_completed" => true,
            "loop_check" => row.data.get("intent").and_then(Value::as_str) != Some("watching"),
            "ci_tier_wake" => {
                self.blocker == "ci_tier"
                    && row.data.pointer("/via").and_then(Value::as_str) != Some("durable")
            }
            _ => false,
        }
    }

    /// The stamps of the wake receipts this watch already has.
    pub(crate) fn wakes<'a>(&'a self, evidence: &'a [Evidence]) -> impl Iterator<Item = i64> + 'a {
        evidence
            .iter()
            .filter(move |row| {
                row.kind == WAKE_EVENT
                    && row.data.pointer("/watch_event_id").and_then(Value::as_str)
                        == Some(self.event_id.as_str())
            })
            .map(|row| row.ts_ms)
    }
}

pub(crate) fn should_wake(watch: &Watch, now_ms: i64, evidence: &[Evidence]) -> bool {
    if now_ms < watch.expires_at_ms && !build_finished(watch, evidence) {
        return false;
    }
    watch.wakes(evidence).next().is_none() && is_current_watch(watch, evidence)
}

/// What the daemon's journal says about the host behind one claude session.
/// Only claude runs its own watcher: on codex the daemon is the watcher.
#[derive(Debug, Clone, Default)]
pub(crate) struct HostFacts {
    /// When the session's current host started: its newest `resume` or
    /// `startup` report. A compaction reports in too, and it starts no host,
    /// so it is no restart.
    pub started_ms: Option<i64>,
    /// The newest turn report: whether a turn runs, and when it was sent.
    pub turn: Option<(bool, i64)>,
    /// The newest report of a running turn. A finished turn reports again
    /// after it, so the newest report alone can hide that work happened.
    pub worked_ms: Option<i64>,
}

impl HostFacts {
    /// Whether the session started a turn after `at`.
    pub(crate) fn worked_since(&self, at: i64) -> bool {
        self.worked_ms.is_some_and(|worked| worked > at)
    }
}

/// Why the arm acts on a watch now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Due {
    /// The bound passed, or the parked build ended.
    Bound,
    /// The host that ran the watcher restarted after the watch was set.
    WatcherGone,
    /// Every allowed wake landed and no turn followed.
    Unanswered,
}

/// The blockers whose wait the session watches itself. The stop gate parks
/// the others (`build`, `quota`, `gh_read`) with no watcher to lose.
fn session_watches(watch: &Watch) -> bool {
    !matches!(
        watch.blocker.as_str(),
        "build" | "quota" | "gh_read" | "ci_tier"
    )
}

/// The caller passes a watch from [`current_watches`]. `host` is `None` for a
/// session that runs no watcher of its own; such a watch keeps the plain
/// bound rule.
pub(crate) fn due(
    watch: &Watch,
    now_ms: i64,
    evidence: &[Evidence],
    host: Option<&HostFacts>,
) -> Option<Due> {
    let Some(host) = host else {
        return should_wake(watch, now_ms, evidence).then_some(Due::Bound);
    };
    let restarted = host
        .started_ms
        .filter(|at| session_watches(watch) && *at > watch.ts_ms);
    if let Some(last) = watch.wakes(evidence).max() {
        // A session that reports no turns proves nothing by its silence.
        let silent = host.turn.is_some_and(|(_, at)| at <= last);
        if !silent || now_ms - last < RETRY_AFTER_MS {
            return None;
        }
        match watch.wakes(evidence).count() {
            MAX_WAKES => return Some(Due::Unanswered),
            count if count > MAX_WAKES => return None,
            _ => {}
        }
        return Some(if restarted.is_some() {
            Due::WatcherGone
        } else {
            Due::Bound
        });
    }
    // A turn that runs on the current host ends in a stop, and that stop
    // writes the next row.
    let turn_floor = restarted.unwrap_or(watch.ts_ms);
    if host
        .turn
        .is_some_and(|(working, at)| working && at > turn_floor)
    {
        return None;
    }
    if restarted.is_some() {
        return Some(Due::WatcherGone);
    }
    let grace = if session_watches(watch) {
        OWN_WATCHER_GRACE_MS
    } else {
        0
    };
    (now_ms >= watch.expires_at_ms.saturating_add(grace) || build_finished(watch, evidence))
        .then_some(Due::Bound)
}

/// Each session's host facts, folded from the daemon's report rows. The
/// reports stay out of [`Evidence`], whose other readers take a session's
/// newest row as its newest act.
pub(crate) fn host_facts(
    home: &AgentsHome,
    now_ms: i64,
) -> Result<BTreeMap<String, HostFacts>, crate::event_store::EventStoreError> {
    let query = crate::event_store::EventQuery {
        since_ms: Some(now_ms.saturating_sub(WINDOW_MS)),
        ..crate::event_store::EventQuery::of_types(HOST_REPORTS)
    };
    let text = crate::event_store::journal_text_checked(&home.events_jsonl(), &query)?;
    let mut facts = BTreeMap::<String, HostFacts>::new();
    // A raw journal comes back whole, so a row of any other kind is skipped.
    for row in text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
    {
        let Some(data) = row.pointer("/data") else {
            continue;
        };
        let (Some(session_id), Some(at)) = (data["session_id"].as_str(), timestamp_ms(&row)) else {
            continue;
        };
        match row.pointer("/type").and_then(Value::as_str) {
            Some("session_report_stored")
                if matches!(data["source"].as_str(), Some("resume" | "startup")) =>
            {
                let host = facts.entry(session_id.to_string()).or_default();
                host.started_ms = host.started_ms.max(Some(at));
            }
            Some(kind) if TURN_REPORTS.contains(&kind) => {
                let host = facts.entry(session_id.to_string()).or_default();
                let working = data.pointer("/state").and_then(Value::as_str) == Some("working");
                if host.turn.map_or(true, |(_, seen)| at >= seen) {
                    host.turn = Some((working, at));
                }
                if working {
                    host.worked_ms = host.worked_ms.max(Some(at));
                }
            }
            _ => {}
        }
    }
    Ok(facts)
}

/// A build park wakes when its parked cargo exits, ahead of the deadline.
/// The park row names the cargo pid and when its wait began; a pid that is
/// gone, or now names a process born after the wait began, is a finished
/// build. A pid this process may not probe reads as still running.
fn build_finished(watch: &Watch, evidence: &[Evidence]) -> bool {
    if watch.blocker != "build" {
        return false;
    }
    let Some(data) = evidence
        .iter()
        .find(|row| row.event_id == watch.event_id)
        .map(|row| &row.data)
    else {
        return false;
    };
    let Some(pid) = data
        .get("build_cargo_pid")
        .and_then(Value::as_i64)
        .filter(|pid| *pid > 0 && *pid <= i64::from(i32::MAX))
    else {
        return false;
    };
    let since_ms = data
        .get("build_since_ms")
        .and_then(Value::as_i64)
        .unwrap_or(i64::MAX);
    match crate::claims::probe_pid(pid as i32) {
        crate::claims::PidProbe::Created(created_ms) => created_ms > since_ms,
        crate::claims::PidProbe::Refused => false,
        crate::claims::PidProbe::Absent => true,
    }
}

pub(crate) fn is_current_watch(watch: &Watch, evidence: &[Evidence]) -> bool {
    !evidence
        .iter()
        .any(|row| watch.is_before(row) && watch.owns(row) && watch.ended_by(row))
}

/// Every session's current watch: [`is_current_watch`] over all of them, with
/// the rows grouped by owner once in place of one full scan per watch.
fn current_watches(evidence: &[Evidence]) -> Vec<Watch> {
    let mut by_session = HashMap::<&str, Vec<&Evidence>>::new();
    let mut by_run = HashMap::<&str, Vec<&Evidence>>::new();
    for row in evidence {
        if let Some(id) = row.session_id.as_deref() {
            by_session.entry(id).or_default().push(row);
        }
        if let Some(id) = row.run_id() {
            by_run.entry(id).or_default().push(row);
        }
    }
    watches(evidence)
        .into_iter()
        .filter(|watch| {
            !by_session
                .get(watch.session_id.as_str())
                .into_iter()
                .chain(by_run.get(watch.run_id.as_str()))
                .flatten()
                .any(|row| watch.is_before(row) && watch.ended_by(row))
        })
        .collect()
}

pub(crate) fn millis_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}

/// The wait blockers whose watch parks a provider seat: the remaining
/// blocker is external (CI pending, an outstanding
/// review, the merge slot, a recorded merge freeze, an outside hold freed
/// by an external deploy), so the seat sits idle until the settle arm's or
/// expiry arm's wake resumes the session.
const SEAT_WAIT_BLOCKERS: &[&str] = &["ci", "review", "merge_slot", "merge_hold", "outside_hold"];

/// Registry-row identity -> the blocker of the session's CURRENT watch, for
/// the seat-wait blockers. Two identities per watch: the watch's address
/// and, for codex, the thread id the registry row keys. Supersession is the
/// same rule the wake arms read: a later loop_check row with a non-watching
/// intent, or any later terminal row, ends the watch and the seat works
/// again. The session's own watcher starts a turn and writes no row here, so
/// the first turn after the watch takes the seat back too.
pub(crate) fn watch_blockers(
    evidence: &[Evidence],
    hosts: &BTreeMap<String, HostFacts>,
) -> BTreeMap<String, String> {
    let worked = |sid: &str, at: i64| hosts.get(sid).is_some_and(|host| host.worked_since(at));
    let mut out = BTreeMap::new();
    for watch in current_watches(evidence) {
        if (!SEAT_WAIT_BLOCKERS.contains(&watch.blocker.as_str()) && watch.blocker != "ci_tier")
            // A delivered wake ends the park even before the session's next
            // loop_check row: the seat is about to work again, and a wake
            // whose session never resumes must not hold the seat either.
            || watch.wakes(evidence).next().is_some()
            || worked(&watch.session_id, watch.ts_ms)
        {
            continue;
        }
        let thread = evidence
            .iter()
            .find(|row| row.event_id == watch.event_id)
            .and_then(|row| row.data.get("codex_thread_id"))
            .and_then(Value::as_str)
            .filter(|thread| !thread.trim().is_empty());
        if thread.is_some_and(|thread| worked(thread, watch.ts_ms)) {
            continue;
        }
        out.insert(watch.session_id.clone(), watch.blocker.clone());
        if let Some(thread) = thread {
            out.insert(thread.to_string(), watch.blocker.clone());
        }
    }
    out
}

pub(crate) fn event_id(line: &str) -> String {
    format!("sha256:{:x}", Sha256::digest(line.as_bytes()))
}

pub(crate) fn read_evidence(home: &AgentsHome, now_ms: i64) -> Result<Vec<Evidence>, String> {
    read_evidence_since(home, now_ms, WINDOW_MS)
}

/// The same fold over a caller-chosen window (a bounded seat-park read).
pub(crate) fn read_evidence_since(
    home: &AgentsHome,
    now_ms: i64,
    window_ms: i64,
) -> Result<Vec<Evidence>, String> {
    let mut types = vec![WATCH_IDLE, WAKE_EVENT];
    types.extend_from_slice(ACTIVITY_AND_TERMINAL);
    let since_ms = Some(now_ms.saturating_sub(window_ms));
    let query = crate::event_store::EventQuery {
        since_ms,
        limit: Some(MAX_EVENTS + 1),
        ..crate::event_store::EventQuery::of_types(&types)
    };
    let global_events = crate::daemon::global_events_path(home);
    let mut rows = journal_rows(&global_events, &query)?;
    // The daemon journals its own stops and exits in the agents home, not
    // the global stream the hooks write. Without this read every
    // `agent_stopped` row is invisible here, so a stop never exempts a row.
    // Watch declarations stay global-only: a watch is the hook's to arm.
    let daemon_events = home.events_jsonl();
    if daemon_events != global_events {
        let terminal = crate::event_store::EventQuery {
            since_ms,
            limit: Some(MAX_EVENTS + 1),
            ..crate::event_store::EventQuery::of_types(DAEMON_TERMINAL)
        };
        // A raw journal comes back whole, so the type filter is applied here.
        rows.extend(
            journal_rows(&daemon_events, &terminal)?
                .into_iter()
                .filter(|(line, _)| {
                    serde_json::from_str::<Value>(line).is_ok_and(|value| {
                        value["type"]
                            .as_str()
                            .is_some_and(|kind| DAEMON_TERMINAL.contains(&kind))
                    })
                }),
        );
    }
    if rows.len() > MAX_EVENTS as usize {
        return Err(format!(
            "watch expiry event window exceeds {MAX_EVENTS} rows"
        ));
    }
    let mut evidence = rows
        .iter()
        .map(|(line, stored_line)| {
            let value: Value = serde_json::from_str(line)
                .map_err(|error| format!("watch expiry event row is invalid: {error}"))?;
            // A row known only through the recovered store replay is copied
            // history, not a live declaration; it must never arm a wake.
            if value["_history_only"] == true {
                return Ok(None);
            }
            let data = value.get("data").cloned().unwrap_or(Value::Null);
            let kind = value
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            // The hook's rows carry the manifest's run id, while the registry
            // and the claims key on the harness session id the row also names.
            let session_id = data
                .pointer("/harness_session_id")
                .and_then(Value::as_str)
                .filter(|id| !id.trim().is_empty())
                .or_else(|| data.pointer("/session_id").and_then(Value::as_str))
                .map(str::to_string);
            let ts_ms = timestamp_ms(&value)
                .ok_or_else(|| "watch expiry event has no valid timestamp".to_string())?;
            // A row written after this pass began belongs to the next pass.
            if ts_ms > now_ms {
                return Ok(None);
            }
            Ok(Some(Evidence {
                event_id: event_id(stored_line),
                seq: 0,
                ts_ms,
                kind,
                session_id,
                data,
            }))
        })
        .filter_map(|row| match row {
            Ok(Some(row)) if row.ts_ms >= now_ms.saturating_sub(window_ms) => Some(Ok(row)),
            Ok(Some(_)) | Ok(None) => None,
            Err(error) => Some(Err(error)),
        })
        .collect::<Result<Vec<_>, String>>()?;
    // Two journals interleave by time; the stable sort keeps each journal's
    // own order on a tie, and `seq` is the merged position.
    evidence.sort_by_key(|row| row.ts_ms);
    for (index, row) in evidence.iter_mut().enumerate() {
        row.seq = index as i64;
    }
    stamp_daemon_sessions(home, &mut evidence);
    Ok(evidence)
}

/// A daemon stop or exit names its row, never its session, so it cannot
/// end a watch or exempt a session. Stamp each one with the session of the
/// row that held that name when it fired: a row born after the event is a
/// respawn under the same name, and the old stop is not its stop.
fn stamp_daemon_sessions(home: &AgentsHome, evidence: &mut [Evidence]) {
    let unstamped =
        |row: &Evidence| DAEMON_TERMINAL.contains(&row.kind.as_str()) && row.session_id.is_none();
    if !evidence.iter().any(unstamped) {
        return;
    }
    let Ok(registry) = crate::state::load_registry(&home.registry_json()) else {
        return;
    };
    for row in evidence.iter_mut().filter(|row| unstamped(row)) {
        let Some(name) = row.data.get("name").and_then(Value::as_str) else {
            continue;
        };
        row.session_id = registry
            .entries
            .iter()
            .filter(|entry| entry.name == name || entry.short_id == name)
            .find(|entry| {
                chrono::DateTime::parse_from_rfc3339(&entry.created_at)
                    .map_or(true, |born| born.timestamp_millis() <= row.ts_ms)
            })
            .and_then(|entry| entry.harness_session_id.clone());
    }
}

/// The kinds the daemon journals in the agents home that end a watch or
/// stand quiet recovery down.
const DAEMON_TERMINAL: &[&str] = &["agent_stopped", "agent_exited", "inside_leg_completed"];

/// One journal's rows in the window, each with the line its identity hashes:
/// recovery provenance re-serializes store rows, but a wake receipt names the
/// hash of the stored line, so identity hashes that line instead.
pub(crate) fn journal_rows(
    journal: &std::path::Path,
    query: &crate::event_store::EventQuery,
) -> Result<Vec<(String, String)>, String> {
    if !crate::event_store::store_path(journal).is_file()
        && std::fs::metadata(journal)
            .map(|metadata| metadata.len() > MAX_LIVE_JOURNAL_BYTES)
            .unwrap_or(false)
    {
        return Err(format!(
            "watch expiry live journal exceeds {MAX_LIVE_JOURNAL_BYTES} bytes"
        ));
    }
    let text = crate::event_store::journal_text_checked(journal, query)?;
    let stored_lines: std::collections::HashMap<i64, String> = if text.contains("\"_store_seq\"") {
        crate::event_store::query_events(journal, query)?
            .into_iter()
            .map(|row| (row.seq, row.line))
            .collect()
    } else {
        Default::default()
    };
    Ok(text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let stored = serde_json::from_str::<Value>(line)
                .ok()
                .and_then(|value| value.get("_store_seq").and_then(Value::as_i64))
                .and_then(|seq| stored_lines.get(&seq).cloned())
                .unwrap_or_else(|| line.to_string());
            (line.to_string(), stored)
        })
        .collect())
}

fn timestamp_ms(value: &Value) -> Option<i64> {
    value.get("ts_ms").and_then(Value::as_i64).or_else(|| {
        value
            .get("ts")
            .and_then(Value::as_str)
            .and_then(|stamp| chrono::DateTime::parse_from_rfc3339(stamp).ok())
            .map(|stamp| stamp.timestamp_millis())
    })
}

/// The watch one idle row declares, or `None` for a row that names no session
/// or no bound.
pub(crate) fn watch_of(row: &Evidence) -> Option<Watch> {
    let data = &row.data;
    let text = |key: &str| data[key].as_str().map(str::to_string);
    let session_id = row.session_id.clone()?;
    Some(Watch {
        event_id: row.event_id.clone(),
        seq: row.seq,
        run_id: row.run_id().unwrap_or(&session_id).to_string(),
        harness: text("harness").unwrap_or_default(),
        session_id,
        pr: data["pr"].as_i64(),
        node: text("node").unwrap_or_default(),
        blocker: text("blocker").unwrap_or_else(|| "unknown".to_string()),
        task_id: text("task_id"),
        reason: text("reason").filter(|reason| !reason.trim().is_empty()),
        expires_at_ms: data["expires_at_ms"].as_i64()?,
        ts_ms: row.ts_ms,
        cwd: text("cwd").unwrap_or_default(),
    })
}

fn watches(evidence: &[Evidence]) -> Vec<Watch> {
    let mut latest = BTreeMap::<String, Watch>::new();
    for watch in evidence
        .iter()
        .filter(|row| row.kind == WATCH_IDLE)
        .filter_map(watch_of)
    {
        if latest
            .get(&watch.session_id)
            .map_or(true, |old| (watch.ts_ms, watch.seq) > (old.ts_ms, old.seq))
        {
            latest.insert(watch.session_id.clone(), watch);
        }
    }
    latest.into_values().collect()
}

/// Each session's current `<watching>` bound, past-bound watches included:
/// the node liveness rule decides whether a bound still holds.
pub(crate) fn current_watch_bounds(
    home: &AgentsHome,
    now_ms: i64,
) -> Result<std::collections::HashMap<String, i64>, String> {
    let evidence = read_evidence(home, now_ms)?;
    Ok(current_watches(&evidence)
        .into_iter()
        .map(|watch| (watch.session_id, watch.expires_at_ms))
        .collect())
}

pub(crate) fn overdue(home: &AgentsHome) -> Result<Vec<OverdueWatch>, String> {
    let now_ms = millis_now();
    let evidence = read_evidence(home, now_ms)?;
    let due = current_watches(&evidence)
        .into_iter()
        .filter(|watch| now_ms >= watch.expires_at_ms)
        .collect::<Vec<_>>();
    if due.is_empty() {
        return Ok(Vec::new());
    }
    let claims = current_node_claims(
        home,
        &due.iter().map(|watch| watch.session_id.as_str()).collect(),
    )?;
    let mut overdue = Vec::new();
    for watch in due {
        let Some(owned) = claims.get(&watch.session_id) else {
            continue;
        };
        if owned.is_empty() || (!watch.node.is_empty() && !owned.contains(&watch.node)) {
            continue;
        }
        overdue.push(OverdueWatch {
            session_id: watch.session_id,
            overdue_ms: now_ms.saturating_sub(watch.expires_at_ms),
        });
    }
    Ok(overdue)
}

/// Each live session in `wanted` with its live node claims, sorted. A lead
/// holds several at once. Every
/// call reads the registry and the claims again, because the answer decides a
/// wake.
pub(crate) fn current_node_claims(
    home: &AgentsHome,
    wanted: &HashSet<&str>,
) -> Result<HashMap<String, Vec<String>>, String> {
    if wanted.is_empty() {
        return Ok(HashMap::new());
    }
    let registry = crate::state::load_registry(&home.registry_json())
        .map_err(|error| format!("registry read failed: {error}"))?;
    let mut sessions = HashMap::<String, bool>::new();
    for row in &registry.entries {
        let Some(session_id) = registry_session_id(row).filter(|id| wanted.contains(id)) else {
            continue;
        };
        sessions.entry(session_id.to_string()).or_insert(!matches!(
            row.status,
            crate::AgentStatus::Exited
                | crate::AgentStatus::PermanentDead
                | crate::AgentStatus::Failed
                | crate::AgentStatus::Orphaned
        ));
    }
    let live_sessions: HashSet<String> = sessions
        .into_iter()
        .filter_map(|(session_id, live)| live.then_some(session_id))
        .collect();
    if live_sessions.is_empty() {
        return Ok(HashMap::new());
    }
    // Unjudged rows: a verdict costs a liveness read, so only the rows of a
    // wanted session get one, and one witness answers for all of them.
    let mut records = crate::claims::list_strict(Some("node:"), None, true)
        .map_err(|error| format!("node claim read failed: {error}"))?;
    records.retain(|record| {
        let session_id = record.session_id.as_deref();
        session_id.is_some_and(|id| live_sessions.contains(id))
    });
    let (witness, _answer) = crate::claim_commands::session_witness_primed_for(&records);
    let mut owned = HashMap::<String, Vec<String>>::new();
    for record in &records {
        let (state, _) = crate::claims::classify_with_basis_and_exclusivity(
            record,
            None,
            &|pid| crate::claims::probe_pid(pid),
            None,
            Some(&witness),
        );
        if state != crate::claims::ClaimState::Live {
            continue;
        }
        if let (Some(session_id), Some(node)) =
            (&record.session_id, record.key.strip_prefix("node:"))
        {
            owned
                .entry(session_id.clone())
                .or_default()
                .push(node.to_string());
        }
    }
    let mut claims = HashMap::new();
    for session_id in live_sessions {
        let mut nodes = owned.remove(&session_id).unwrap_or_default();
        nodes.sort();
        claims.insert(session_id, nodes);
    }
    Ok(claims)
}

/// A watch that names no node, on a session holding several live claims.
#[derive(Debug, PartialEq)]
pub(crate) struct AmbiguousClaims(pub(crate) Vec<String>);

impl std::fmt::Display for AmbiguousClaims {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "a watch naming no node cannot pick among live node claims: {}",
            self.0.join(", ")
        )
    }
}

/// The node a wake for `watch_node` may name: that node while the session
/// still owns it live, or the session's sole live claim for a watch that
/// named none.
pub(crate) fn claimed_node(
    owned: &[String],
    watch_node: &str,
) -> Result<Option<String>, AmbiguousClaims> {
    if !watch_node.is_empty() {
        return Ok(owned
            .iter()
            .any(|n| n == watch_node)
            .then(|| watch_node.to_string()));
    }
    match owned {
        [node] => Ok(Some(node.clone())),
        [] => Ok(None),
        _ => Err(AmbiguousClaims(owned.to_vec())),
    }
}

pub(crate) fn registry_session_id(entry: &crate::state::RegistryEntry) -> Option<&str> {
    entry
        .harness_session_id
        .as_deref()
        .or(entry.session_id.as_deref())
}

pub(crate) fn message_for(watch: &Watch, due: Due) -> String {
    if due != Due::WatcherGone {
        return message(watch);
    }
    let target = match (watch.pr, watch.task_id.as_deref()) {
        (Some(pr), _) => format!("PR #{pr}"),
        (None, Some(task)) => format!("task {task}"),
        (None, None) => "its wait".to_string(),
    };
    format!(
        "Automatic watch notice from the fno daemon for node {}. This session's host restarted after it armed its {} watch on {target}, so that watcher is gone and nothing else will wake you. Read the state now. If the wait is not over, arm one new watcher; if it is, continue.",
        watch.node, watch.blocker
    )
}

pub(crate) fn message(watch: &Watch) -> String {
    if watch.blocker == "build" {
        return format!(
            "Automatic wake from the fno daemon for node {}. The cargo build this session parked on at the admission door finished, or its park deadline passed. Read its output and continue. If it still waits, stop it and push instead: commit, run `fno do pr push`, and CI builds and tests it. Every cargo job and its place in line: fno doctor builds.",
            watch.node
        );
    }
    if watch.blocker == "gh_read" {
        return format!(
            "Automatic wake from the fno daemon for node {}. The stop gate's GitHub read failed and parked this session; it re-reads on this wake. Continue your work, or end the turn the way you meant to.",
            watch.node
        );
    }
    if watch.blocker == "ci_tier" {
        return format!("Automatic wake from the fno daemon for node {}. The CI tier wait reached its deadline. Retry the push or wait for the keeper.", watch.node);
    }
    let task = watch.task_id.as_deref().unwrap_or("missing; do not guess");
    let blocker = match watch.reason.as_deref() {
        Some(blocker @ ("ci" | "review" | "merge_slot" | "merge_hold" | "local")) => blocker,
        _ => watch.blocker.as_str(),
    };
    format!(
        "Automatic watch-expiry notice from the fno daemon. Your {blocker} watch expired for node {} (reason: {}). Harness task id: {task}. Check the watcher output or status. If a local task is still running, kill it; then continue or re-arm a bounded watch.",
        watch.node,
        watch.reason.as_deref().unwrap_or("watch deadline expired")
    )
}

pub(crate) fn run_pass(home: &AgentsHome) -> Result<(), String> {
    run_pass_with(home, &mut crate::burn_watch::run_command)
}

/// `runner` is injected so replay tests record wakes instead of sending them.
pub(crate) fn run_pass_with(
    home: &AgentsHome,
    runner: crate::burn_watch::Runner<'_>,
) -> Result<(), String> {
    let mut runner = runner;
    let now_ms = millis_now();
    let evidence = read_evidence(home, now_ms)?;
    let current = current_watches(&evidence);
    if current.is_empty() {
        return Ok(());
    }
    let hosts = host_facts(home, now_ms)?;
    let unseen = HostFacts::default();
    let due = current
        .into_iter()
        .filter_map(|watch| {
            let host = (watch.harness.as_harness() == Harness::Claude)
                .then(|| hosts.get(&watch.session_id).unwrap_or(&unseen));
            let why = due(&watch, now_ms, &evidence, host)?;
            Some((watch, why))
        })
        .collect::<Vec<_>>();
    if due.is_empty() {
        return Ok(());
    }
    let claims = current_node_claims(
        home,
        &due.iter()
            .flat_map(|(watch, _)| [watch.session_id.as_str(), watch.run_id.as_str()])
            .collect(),
    )?;
    let emitter =
        crate::events::EventEmitter::new(crate::daemon::global_events_path(home), "daemon");
    let mut failures = PassFailures::default();
    for (watch, why) in due {
        let claim = claims
            .get(&watch.session_id)
            .or_else(|| claims.get(&watch.run_id))
            .map_or(Ok(None), |owned| claimed_node(owned, &watch.node))
            .map_err(|e| e.to_string());
        let node = match claim {
            Ok(Some(node)) => node,
            Ok(None) => continue,
            Err(error) => {
                failures.eligibility += 1;
                failures.first.get_or_insert(error);
                continue;
            }
        };
        let mut claimed_watch = watch.clone();
        claimed_watch.node = node;
        let (delivered, via) = match act(&claimed_watch, why, &mut runner) {
            Ok(sent) => sent,
            Err(error) => {
                failures.delivery += 1;
                failures.first.get_or_insert_with(|| error.to_string());
                continue;
            }
        };
        if let Err(error) = emitter.emit(
            WAKE_EVENT,
            &serde_json::json!({
                "session_id": watch.session_id,
                "node": claimed_watch.node,
                "watch_event_id": watch.event_id,
                "blocker": claimed_watch.blocker,
                "task_id": watch.task_id,
                "expires_at_ms": watch.expires_at_ms,
                "delivered": delivered,
                "via": via,
                "reason": match why {
                    Due::WatcherGone => "the session's host restarted; its watcher is gone",
                    Due::Unanswered => "three wakes landed and no turn followed",
                    Due::Bound => watch.reason.as_deref().unwrap_or("watch deadline expired"),
                }
            }),
        ) {
            failures.receipt += 1;
            failures.first.get_or_insert_with(|| {
                format!(
                    "wake {} was accepted via {via}, but its receipt could not be stored: {error}",
                    watch.event_id
                )
            });
        }
    }
    failures.summary().map_or(Ok(()), Err)
}

/// Send one due watch's wake, or raise it once its wakes went unanswered.
fn act(
    watch: &Watch,
    why: Due,
    runner: crate::burn_watch::Runner<'_>,
) -> Result<(bool, &'static str), crate::park_sweep::SweepError> {
    if why == Due::Unanswered {
        crate::park_sweep::raise_no_turn(
            &watch.node,
            &watch.session_id,
            std::path::Path::new(&watch.cwd),
            runner,
        )?;
        return Ok((false, "durable"));
    }
    let text = message_for(watch, why);
    let (delivered, via) = crate::burn_watch::wake_with_text(
        &watch.session_id,
        false,
        &text,
        crate::burn_watch::SENDER,
        runner,
    );
    if crate::burn_watch::wake_reached(delivered, via) && (watch.blocker != "ci_tier" || delivered)
    {
        Ok((delivered, via))
    } else {
        Err(crate::park_sweep::SweepError::Wake {
            session: watch.session_id.clone(),
            via,
        })
    }
}

#[derive(Default)]
struct PassFailures {
    eligibility: usize,
    delivery: usize,
    receipt: usize,
    first: Option<String>,
}

impl PassFailures {
    fn summary(self) -> Option<String> {
        if self.eligibility + self.delivery + self.receipt == 0 {
            return None;
        }
        Some(format!(
            "eligibility failures={}, delivery failures={}, receipt failures={}; accepted wakes with missing receipts retry at least once and may redeliver; first error: {}",
            self.eligibility,
            self.delivery,
            self.receipt,
            self.first.unwrap_or_else(|| "unknown watch-expiry failure".into())
        ))
    }
}

pub fn maybe_tick(arm: &Arm, home: AgentsHome) {
    {
        let mut last = arm
            .last_tick
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if last.is_some_and(|tick| tick.elapsed() < INTERVAL)
            || arm.in_flight.swap(true, Ordering::SeqCst)
        {
            return;
        }
        *last = Some(Instant::now());
    }
    let flag = Arc::clone(&arm.in_flight);
    tokio::task::spawn_blocking(move || {
        let _gate = crate::runtime::arm_pass::Gate::new(flag, "watch_expiry", INTERVAL);
        if let Err(error) = run_pass(&home) {
            eprintln!("watch-expiry: {error}");
        }
        if let Err(error) = crate::park_sweep::run_pass(&home) {
            eprintln!("park sweep: {error}");
        }
    });
}

#[cfg(test)]
#[path = "watch_expiry_tests.rs"]
mod tests;
