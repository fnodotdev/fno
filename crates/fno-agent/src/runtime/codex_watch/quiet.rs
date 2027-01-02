//! Read-confirmed recovery for unfinished workers. Runs under the settle arm's
//! existing cadence and one-in-flight gate; a quiet transcript is not death.

use crate::backlog_ready::{hold_verdict_receipt, RowLookup};
use crate::harness::Harness;
use crate::paths::AgentsHome;
use crate::pr_status::cache::CachedFacts;
use crate::state::RegistryEntry;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const SENDER: &str = "fno/quiet-recovery";
const TAIL_BYTES: u64 = 256 * 1024;

/// What a worker parked by order runs to stop these wakes: a park ruling
/// on its node holds the seat until the date lapses (`parked_by_newest_ruling`).
fn park_hint(node: &str) -> String {
    format!("If parked by order: fno inbox decide {node} \"Park: <reason>\" --expiry date:<YYYY-MM-DD>T00:00:00Z --audience internal --why <reason>.")
}

/// A parked session stays shielded for one quiet interval past its watch's
/// ring: the moment its alarm last went off. The ring is the bound itself,
/// or an earlier wake row's stamp when the watch woke ahead of its bound.
/// The worker then needs that interval to wake, act and re-arm (or proceed)
/// before its silence reads as stuck. The shield still requires the watch
/// to be the session's current one, so a superseded watch releases the seat
/// at once; the wake row is not superseding evidence, so it never lifts the
/// shield, and a re-arm supersedes the row inside `settle_watches`. Without
/// the linger, every watch bound evaluated the ladder against a pre-watch
/// activity stamp, flagged the healthy parked worker stuck, and each failed
/// resume salvaged a recovery branch.
const WATCH_LINGER_MS: i64 = 900 * 1000;

/// An unreadable reset stamp holds one vendor window: the shared-account 429
/// names a 5-hour usage pool, so the error's own stamp plus five hours is a
/// conservative floor. The hold can outlast the true reset, never end early.
const QUOTA_UNKNOWN_RESET_HOLD_S: i64 = 5 * 3600;

pub(super) fn watch_shielded(
    watch: &crate::watch_expiry::Watch,
    evidence: &[crate::watch_expiry::Evidence],
    now_ms: i64,
) -> bool {
    let ring = watch
        .wakes(evidence)
        .max()
        .unwrap_or(watch.expires_at_ms)
        .min(watch.expires_at_ms);
    now_ms < ring + WATCH_LINGER_MS && crate::watch_expiry::is_current_watch(watch, evidence)
}

#[derive(Default, Serialize, Deserialize)]
struct Episode {
    activity: i64,
    read_stage: u8,
    pending: Option<(String, i64, u8)>,
    escalated: bool,
    #[serde(default)]
    recovered: bool,
    #[serde(default)]
    recovery_reason: Option<String>,
    /// The future reset of the quota 429 the tail's newest decisive row
    /// carries, when it does. While it stands ahead of now, every ladder
    /// action holds: a nudge, resume or help mail to a quota-blocked worker
    /// is one more rejected request against the shared pool.
    #[serde(default)]
    quota_reset_at: Option<i64>,
    /// The terminal reason the session's run ended with, while its newest
    /// terminal-vocabulary row stands: the hold emits one quiet_worker_skip
    /// per new reason, then waits silently. Cleared when a newer loop_check
    /// row revives the session, so a later finalization emits again.
    #[serde(default)]
    terminal_skip: Option<String>,
    /// The merge hold the ladder last stood down for, so a hold emits one
    /// quiet_worker_skip and a lifted one lets the ladder act again.
    #[serde(default)]
    hold_skip: Option<String>,
    /// The open permission prompt the vendor listing showed for the
    /// worker's row, so a wait emits one quiet_worker_skip and an
    /// answered one lets the ladder act again.
    #[serde(default)]
    prompt_skip: Option<String>,
}

/// A tool call the transcript shows open: a `tool_use` with no `tool_result`
/// yet. A foreground wait (a REST poll loop inside one Bash call) leaves
/// exactly this at the tail while it runs, so the worker is busy, not quiet.
/// Fields: call id, start in unix seconds, timeout in milliseconds.
struct OpenCall {
    id: String,
    started_s: i64,
    timeout_ms: i64,
}

/// The harness default for a tool call that names no timeout (Claude Bash).
const DEFAULT_CALL_TIMEOUT_MS: i64 = 120_000;

#[derive(Default)]
pub(super) struct Tail {
    pub(super) activity: i64,
    started_at: Option<i64>,
    failed: bool,
    read: bool,
    pub(super) touched: i64,
    open_calls: Vec<OpenCall>,
    /// The newest turn closed by itself: a Claude assistant row stopped on
    /// `end_turn`, or a Codex `task_complete`. Any later row, or a row of
    /// any other shape, reads false.
    ended: bool,
}

impl Tail {
    /// The worker's last turn ended by itself with no call open and no
    /// failure: it has nothing left to do, so a merge hold may stand its
    /// recovery down. A worker cut off mid-turn reads false.
    fn rested(&self) -> bool {
        self.ended && !self.failed && self.open_calls.is_empty()
    }

    /// True while an open tool call has not yet passed its own timeout. The
    /// call's timeout is its bound: past it, the call is stale, and the
    /// ladder reads the worker quiet again.
    pub(super) fn call_open(&self, now: i64) -> bool {
        self.open_calls
            .iter()
            .any(|call| now * 1000 < call.started_s * 1000 + call.timeout_ms)
    }
}

/// The timeout a tool call declares, in milliseconds. Claude `input.timeout`
/// and Codex `timeout_ms` both carry it; a call that names none gets the
/// harness default.
fn declared_timeout_ms(declared: Option<DeclaredTimeout>) -> i64 {
    declared
        .and_then(|d| d.timeout.or(d.timeout_ms))
        .filter(|ms| *ms > 0)
        .unwrap_or(DEFAULT_CALL_TIMEOUT_MS)
}

/// The timeout fields a tool call's arguments may carry. Claude puts them in
/// `input`, Codex in its JSON-string `arguments`.
#[derive(Deserialize)]
struct DeclaredTimeout {
    timeout: Option<i64>,
    timeout_ms: Option<i64>,
}

/// One `message.content` item of a Claude row. Only the fields a tool call
/// opens or closes with are read.
#[derive(Deserialize)]
struct ToolItem {
    #[serde(rename = "type")]
    kind: Option<String>,
    id: Option<String>,
    tool_use_id: Option<String>,
    input: Option<Value>,
}

#[derive(Deserialize)]
struct ToolMessage {
    content: Option<Vec<ToolItem>>,
    #[serde(default, deserialize_with = "crate::lenient_de::opt_string")]
    stop_reason: Option<String>,
}

#[derive(Deserialize)]
struct ToolRow {
    message: Option<ToolMessage>,
}

/// A Codex `response_item` payload that opens or closes a call.
#[derive(Deserialize)]
struct CodexCall {
    call_id: Option<String>,
    arguments: Option<String>,
}

/// Fold one transcript row into the set of open tool calls. Claude carries
/// calls as `message.content` items (`tool_use` opens, `tool_result` closes).
/// Codex carries them as payload items (`function_call` opens,
/// `function_call_output` closes), with arguments as a JSON string.
fn fold_tool_calls(
    row: &Value,
    payload: &Value,
    event: &str,
    at: Option<i64>,
    open: &mut Vec<OpenCall>,
) {
    let items = ToolRow::deserialize(row)
        .ok()
        .and_then(|r| r.message)
        .and_then(|m| m.content)
        .unwrap_or_default();
    for item in items {
        match item.kind.as_deref() {
            Some("tool_use") => {
                if let (Some(id), Some(started_s)) = (item.id, at) {
                    let declared = item
                        .input
                        .as_ref()
                        .and_then(|input| DeclaredTimeout::deserialize(input).ok());
                    open.push(OpenCall {
                        id,
                        started_s,
                        timeout_ms: declared_timeout_ms(declared),
                    });
                }
            }
            Some("tool_result") => {
                if let Some(id) = item.tool_use_id {
                    open.retain(|call| call.id != id);
                }
            }
            _ => {}
        }
    }
    let Ok(call) = CodexCall::deserialize(payload) else {
        return;
    };
    match event {
        "function_call" => {
            if let (Some(id), Some(started_s)) = (call.call_id, at) {
                let declared = call
                    .arguments
                    .as_deref()
                    .and_then(|text| serde_json::from_str::<DeclaredTimeout>(text).ok());
                open.push(OpenCall {
                    id,
                    started_s,
                    timeout_ms: declared_timeout_ms(declared),
                });
            }
        }
        "function_call_output" => {
            if let Some(id) = call.call_id {
                open.retain(|open_call| open_call.id != id);
            }
        }
        _ => {}
    }
}

/// Fold one transcript row into `ended`: the newest turn-closing row wins.
fn fold_turn_end(row: &Value, kind: &str, event: &str, ended: &mut bool) {
    if kind == "assistant" {
        let stop = ToolRow::deserialize(row)
            .ok()
            .and_then(|r| r.message)
            .and_then(|m| m.stop_reason);
        *ended = stop.as_deref() == Some("end_turn");
    } else if event == "task_complete" {
        *ended = true;
    } else if matches!(kind, "user" | "tool" | "response_item")
        || matches!(event, "task_started" | "item_completed")
    {
        *ended = false;
    }
}

pub(super) fn tail(path: &Path, marker: Option<&str>) -> Option<Tail> {
    let mut file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    let size = meta.len();
    let touched = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64);
    file.seek(SeekFrom::Start(size.saturating_sub(TAIL_BYTES)))
        .ok()?;
    let mut bytes = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let mut out = Tail {
        touched,
        ..Default::default()
    };
    for line in text.lines().skip(usize::from(size > TAIL_BYTES)) {
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if marker.is_some_and(|marker| line.contains(marker)) {
            out.read = true;
            continue;
        }
        let payload = row.get("payload").unwrap_or(&row);
        let kind = row.get("type").and_then(Value::as_str).unwrap_or("");
        let event = payload.get("type").and_then(Value::as_str).unwrap_or("");
        let timestamp = row
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
            .map(|t| t.timestamp());
        fold_tool_calls(&row, payload, event, timestamp, &mut out.open_calls);
        fold_turn_end(&row, kind, event, &mut out.ended);
        if event == "task_started" {
            out.failed = false;
            out.started_at = timestamp.or(out.started_at);
        }
        if event == "task_complete" {
            out.failed = payload.get("error").is_some_and(|e| !e.is_null());
        }
        if matches!(kind, "response_item" | "assistant" | "user" | "tool")
            || matches!(event, "item_completed" | "task_started" | "task_complete")
        {
            if event != "task_complete" {
                out.failed = false;
            }
            if let Some(at) = timestamp {
                out.activity = out.activity.max(at);
            }
        }
    }
    (out.activity > 0 || out.started_at.is_some() || out.read || out.failed || out.touched > 0)
        .then_some(out)
}

pub(crate) fn claim_activity(path: &Path, now: i64) -> Option<(i64, bool)> {
    let tail = tail(path, None)?;
    Some((tail.activity, tail.call_open(now)))
}

/// The future reset a quota-capped transcript tail names, when it does.
/// Real work at the tail, a reset that already passed, and an unreadable
/// tail all read `None`: the hold must never be older news than the worker.
/// The verdict scan is the provider-cap sweep's own, so quiet recovery and
/// the lane readout cannot disagree on what "capped" means. A naive stamp
/// no zone resolves holds one window from the error's stamp. `zone` is read
/// only once a capped excerpt exists, so a healthy tail never touches config.
fn quota_reset_ahead(
    path: Option<&Path>,
    codex: bool,
    now: i64,
    zone: impl FnOnce() -> Option<String>,
) -> Option<i64> {
    let path = path?;
    // The window-miss unknown pairs with a None excerpt, so dropping the
    // third field reads the same not-blocked answer.
    let (ts, excerpt, _unknown) = if codex {
        crate::provider_cap::codex_capped_tail(path)
    } else {
        crate::provider_cap::capped_tail(path)
    };
    let excerpt = excerpt?;
    let zone = zone();
    let reset = crate::provider_cap::reset_epoch_from_excerpt(&excerpt, zone.as_deref(), now)
        .or_else(|| {
            ts.as_deref()
                .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
                .map(|t| t.timestamp() + QUOTA_UNKNOWN_RESET_HOLD_S)
        })?;
    (reset > now).then_some(reset)
}

/// The zone this worker's vendor writes naive reset stamps in: the same
/// account-then-record-then-vendor chain the provider-cap snapshot walks,
/// keyed by the lane the row's model and account name.
fn entry_reset_zone(entry: &RegistryEntry) -> Option<String> {
    let provider = match entry.model.as_deref().filter(|m| !m.is_empty()) {
        Some(model) => crate::provider_cap::provider_from_model(model),
        None => entry.provider.clone().unwrap_or_else(|| "unknown".into()),
    };
    let account = entry
        .account_record_id
        .as_deref()
        .or(entry.launch_account.as_deref())
        .unwrap_or("unknown");
    crate::provider_cap::reset_zone_for(Path::new(&entry.cwd), &provider, account)
}

/// The newest `help_route` row per emitting session, folded from the
/// global journal once per tick: the same rows the help-router sweep acts
/// on, so the shield and the sweep cannot disagree on the newest truth.
/// `(ts, route kind)` per session id (`run`).
fn newest_help_routes(global: &Path) -> std::collections::HashMap<String, (i64, String)> {
    fold_newest_help_routes(crate::event_store::journal_text(global, &["help_route"]).lines())
}

/// One `help_route` journal row as the fold reads it: the emitting session,
/// its stamp, and the route kind. Unknown fields are ignored; a missing
/// stamp or data block reads empty, the same tolerance the journal's
/// mixed lines always got.
#[derive(Deserialize)]
struct HelpRouteRow {
    run: String,
    #[serde(default)]
    ts: String,
    data: Option<HelpRouteData>,
}

#[derive(Deserialize)]
struct HelpRouteData {
    route: Option<String>,
}

fn fold_newest_help_routes<'a>(
    lines: impl Iterator<Item = &'a str>,
) -> std::collections::HashMap<String, (i64, String)> {
    let mut out = std::collections::HashMap::new();
    for line in lines {
        let Ok(row) = serde_json::from_str::<HelpRouteRow>(line) else {
            continue;
        };
        let ts = chrono::DateTime::parse_from_rfc3339(&row.ts)
            .map(|t| t.timestamp())
            .unwrap_or(0);
        let route = row.data.and_then(|d| d.route).unwrap_or_default();
        match out.get(&row.run) {
            Some((prev, _)) if *prev > ts => {}
            _ => {
                out.insert(row.run, (ts, route));
            }
        }
    }
    out
}

/// The seat's park verdict: the session's newest help route still parks it
/// and the worker has produced nothing since the row landed. Activity in
/// the row's own second is still the help emission itself, which the stop
/// hook routes in that second. A dead worker never parks: no wake lands
/// on a gone session, so recovery stays the ladder's.
fn help_parked(park: Option<&(i64, String)>, activity: i64, dead: bool) -> bool {
    !dead && matches!(park, Some((ts, route)) if *ts >= activity && route_parks_the_seat(route))
}

/// Fold the quota reading into the ladder verdict: a blocked worker's nudge,
/// resume and help all hold until the reset ([`Action::Wait`]), and a
/// transition arms or clears the episode's hold so the caller emits exactly
/// one event per change. `Some(true)` arms, `Some(false)` clears, `None` is
/// quiet. A closed-node stop passes through: freeing a finished seat is not
/// a request against the pool.
fn hold(
    decision: Action,
    armed: &mut Option<i64>,
    reading: Option<i64>,
    now: i64,
) -> (Action, Option<bool>) {
    if !matches!(decision, Action::Nudge(_) | Action::Recover | Action::Help) {
        return (decision, None);
    }
    match reading {
        Some(reset) if reset > now => {
            let changed = *armed != Some(reset);
            *armed = Some(reset);
            (Action::Wait, changed.then_some(true))
        }
        _ => {
            let was = armed.take().is_some();
            (decision, was.then_some(false))
        }
    }
}

#[derive(Debug, PartialEq)]
enum Action {
    Wait,
    Nudge(u8),
    Recover,
    Help,
    /// The node closed under an idle worker: stop it so the seat frees.
    Stop(&'static str),
}

/// Fold a stand-down reading (a terminal run, a merge hold) into the ladder
/// verdict: a quiet worker's nudge, resume and help become a one-shot skip
/// (one `quiet_worker_skip` per new reason, persisted in the episode), and
/// a revival clears the persisted reason so a later reading emits again. The
/// `Some` side of the pair names the reason to emit now. Stop passes
/// through: freeing a finished seat is not a request against the pool.
fn stand_down(
    decision: Action,
    terminal: Option<&str>,
    skip: &mut Option<String>,
) -> (Action, Option<String>) {
    match (terminal, decision) {
        (Some(reason), Action::Nudge(_) | Action::Recover | Action::Help) => {
            let emit_now = (skip.as_deref() != Some(reason)).then(|| reason.to_string());
            *skip = Some(reason.to_string());
            (Action::Wait, emit_now)
        }
        (None, decision) => {
            *skip = None;
            (decision, None)
        }
        (_, decision) => (decision, None),
    }
}

#[derive(Deserialize, Default)]
struct BoundPr {
    #[serde(default, deserialize_with = "crate::lenient_de::opt_string")]
    id: Option<String>,
    #[serde(default, deserialize_with = "crate::lenient_de::opt_u64")]
    pr_number: Option<u64>,
}

/// The node rows one pass read, by id.
struct PassRows<'a>(&'a [Value]);

impl RowLookup for PassRows<'_> {
    fn row(&self, id: &str) -> Option<&Value> {
        self.0
            .iter()
            .find(|row| crate::lenient_de::parse::<BoundPr>(row).id.as_deref() == Some(id))
    }
}

/// Why a worker with nothing left to do sits under a merge hold, or `None`.
/// A hold counts only on an open node with a bound PR whose newest stored
/// status is settled with no fixable red, and whose last turn ended by
/// itself: a lead sets a node hold while the worker still builds, and a
/// green PR can belong to a worker that died mid-turn, so the hold alone
/// proves nothing. A failed status,
/// node or label read is no hold, and recovery runs as before.
fn merge_hold(
    row: &Value,
    rows: &impl RowLookup,
    rested: bool,
    facts: impl FnOnce(u64) -> Option<CachedFacts>,
    label: impl FnOnce(u64) -> bool,
) -> Option<String> {
    if !rested || closed(row).is_some() {
        return None;
    }
    let pr = crate::lenient_de::parse::<BoundPr>(row).pr_number?;
    let status = facts(pr)?;
    if !status.settled || status.red {
        return None;
    }
    if let Some(hold) = hold_verdict_receipt(row, rows).filter(|r| r.held && !r.unavailable) {
        return Some(hold.guard_reason);
    }
    label(pr).then(|| format!("pr-hold label on #{pr}"))
}

/// The reason a node is closed to its worker, or `None` while work remains.
/// Deferred stays a silent skip: a parked node may come back to the same seat.
pub(super) fn closed(row: &Value) -> Option<&'static str> {
    let field = |k: &str| row.get(k).and_then(Value::as_str);
    match field("status") {
        Some("done") => Some("done"),
        Some("superseded") => Some("superseded"),
        _ if field("superseded_by").is_some_and(|s| !s.is_empty()) => Some("superseded"),
        _ if field("merge_status") == Some("merged") => Some("merged"),
        _ => None,
    }
}

/// On a closed node every move past `Wait` would resume or nudge a worker
/// into work that is already over, so it becomes a stop. A worker still
/// writing its transcript reads `Wait` and is left to finish.
fn on_closed(decision: Action, closed: Option<&'static str>) -> Action {
    match (closed, decision) {
        (_, Action::Wait) => Action::Wait,
        (Some(why), _) => Action::Stop(why),
        (None, decision) => decision,
    }
}

/// The reason the session's run already ended, when its newest
/// terminal-vocabulary row is a termination or mission_complete row newer
/// than the session's newest loop_check row. Ordinary stop passes emit
/// loop_check rows, so a newer loop_check means the session is running
/// again and lifts the hold; the intent field alone is no terminal test (a
/// plain stop pass carries a non-watching intent). Codex native threads key
/// rows by thread id in either field, the same dual join the watch shield
/// uses at the settle check below. A `DoneAwaitingRuling` row is a park and no
/// finish: once a turn followed it (`worked_ms`), the session works again, so
/// its death recovers like any other.
fn terminal_run(
    evidence: &[crate::watch_expiry::Evidence],
    sid: &str,
    worked_ms: Option<i64>,
) -> Option<String> {
    let mut best: Option<((i64, i64), String)> = None;
    for row in evidence.iter().filter(|row| {
        row.session_id.as_deref() == Some(sid)
            || row.data.pointer("/codex_thread_id").and_then(Value::as_str) == Some(sid)
    }) {
        let key = (row.ts_ms, row.seq);
        match row.kind.as_str() {
            "termination" | "mission_complete" => {
                let reason = row
                    .data
                    .pointer("/reason")
                    .and_then(Value::as_str)
                    .filter(|reason| !reason.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| row.kind.clone());
                if reason == "DoneAwaitingRuling" && worked_ms.is_some_and(|at| at > row.ts_ms) {
                    best = None;
                } else if best.as_ref().map_or(true, |(k, _)| key >= *k) {
                    best = Some((key, reason));
                }
            }
            "loop_check" if best.as_ref().is_some_and(|(k, _)| key > *k) => best = None,
            _ => {}
        }
    }
    best.map(|(_, reason)| reason)
}

/// The skip a deliberately-stopped row records when its node also delivered:
/// the revival rule's "record a skip reason instead". `None` proceeds into
/// the ladder - an open node's revival stands.
fn stopped_skip_reason(closed: Option<&'static str>) -> Option<String> {
    closed.map(|why| format!("worker stopped on purpose; node {why}; never revived"))
}

/// The newest live ruling's `(decision_id, decision text)` on `node` when it
/// parks the seat: max by the `(ts, decision_id)` pair among rows whose
/// subject names the node (ties take the later row, as `max_by_key` did),
/// taken only when its text opens with "park".
/// `None` means the seat is not parked. The id rides the sort key it was
/// already read into, so surfacing it costs no extra field read. The resume
/// admission door quotes both in its refusal; the quiet tick reads it
/// through the bool wrapper below, so the pick, the park test and the two
/// readers share one implementation.
pub(crate) fn parked_by_newest_ruling_text<'a>(
    rows: &'a [Value],
    node: &str,
) -> Option<(String, &'a str)> {
    parked_by_newest_ruling_text_with(rows, node, &|token| crate::numbers::resolve_node(token))
}

/// `parked_by_newest_ruling_text` over an injected resolver, so tests pin
/// resolution without a store. Production binds `numbers::resolve_node`.
pub(crate) fn parked_by_newest_ruling_text_with<'a>(
    rows: &'a [Value],
    node: &str,
    resolve: &dyn Fn(&str) -> Option<String>,
) -> Option<(String, &'a str)> {
    let mut best: Option<(&Value, (String, String))> = None;
    for row in rows.iter().filter(|r| {
        match r.get("subject").and_then(Value::as_str) {
            Some(subject) if subject == node => true,
            // Older decide doors stored a typed display number ("x-aaaa")
            // where the canonical id is "x-bbbb"; the CLI list reader
            // already resolves both sides, so the daemon predicate
            // resolves the same way. Exact ids never touch the resolver,
            // and an unresolvable token parks nothing (fail-open).
            Some(subject) => resolve(subject).as_deref() == Some(node),
            None => false,
        }
    }) {
        let key = (
            row.get("ts")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            row.get("decision_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        );
        if best.as_ref().map_or(true, |(_, k)| key >= *k) {
            best = Some((row, key));
        }
    }
    let (row, key) = best?;
    let text = row
        .get("decision")
        .and_then(Value::as_str)
        .filter(|text| text.trim().to_lowercase().starts_with("park"))?;
    Some((key.1, text))
}

/// The newest live ruling on `node` parks the seat when its text opens with
/// "park": the coord convention a lead records to hold a node idle ("Park
/// the node under ..."). The newest ruling governs, so a later unpark or any
/// newer decision lifts the park by being newest; retraction, supersession
/// and date expiry lift it by dropping the row from the live set. An
/// unreadable store parks nothing: a damaged decision index must never
/// strand quiet workers. The parked resume route's revive arm reads the same
/// predicate, so the watchdog and the resume door cannot disagree on what
/// "parked" means. Unit tests bind no resolver, so they stay store-free and
/// pin the exact-id tier alone.
#[cfg(test)]
pub(crate) fn parked_by_newest_ruling(rows: &[Value], node: &str) -> bool {
    parked_by_newest_ruling_text_with(rows, node, &|_: &str| None::<String>).is_some()
}

/// The route kinds whose wake owner is not the quiet ladder: a `timer`
/// wait is the help-router sweep's to fire, and an off-session delivery,
/// its ladder climbs, and a user-page filing all wait on a person. A
/// `holder-self` row is a holder reporting its own node held: nothing is
/// mailed, and the hold's owner or the worker's own watcher wakes it. A
/// `ruled` row names a settled escalation and an `in-session` row names a
/// session the stop hook is still driving. An unknown kind holds nothing:
/// a missed park re-wakes a parked worker, while a wrong park strands a
/// worker whose only waker now refuses.
fn route_parks_the_seat(route: &str) -> bool {
    matches!(
        route,
        "timer" | "off-session" | "climbed" | "question-page" | "holder-self"
    )
}

/// How long a session is quiet before the ladder runs out of nudges.
const HELP_QUIET_S: i64 = 2700;

fn action(episode: &mut Episode, tail: &Tail, now: i64, live: bool, dead: bool) -> Action {
    if episode.activity == 0 {
        episode.activity = tail.started_at.unwrap_or_default();
    }
    // The nudge's own delivery writes the transcript: the accepted turn's
    // harness rows advance tail.activity one pass behind the read, so the
    // reset below would wipe read_stage on the very pass the read lands.
    // Resolve the read first and take the contact as the new activity; a
    // real advance after the read still resets on a later pass.
    let mut read_confirmed = false;
    if let Some((_, _, stage)) = episode.pending.as_ref() {
        if tail.read {
            episode.read_stage = *stage;
            episode.pending = None;
            read_confirmed = true;
        }
    }
    if read_confirmed {
        episode.activity = episode.activity.max(tail.activity);
    } else if tail.activity > episode.activity {
        // The recovery turn writes the transcript too, and so does each later
        // contact. Only activity after a gap as long as the whole ladder is
        // new work, so a finished session never earns a second recovery.
        let recovery_turn = episode.recovered
            && (episode.pending.is_some()
                || tail.activity.saturating_sub(episode.activity) < HELP_QUIET_S);
        *episode = Episode {
            activity: tail.activity,
            recovered: recovery_turn,
            recovery_reason: episode.recovery_reason.take().filter(|_| recovery_turn),
            ..Default::default()
        };
    }
    if episode.escalated {
        return Action::Wait;
    }
    // A pid probe can read a working worker as gone (a launcher pid, a tool
    // call in flight). A live own claim or a transcript written inside the
    // first nudge window outranks it: no resume, no salvage, no help.
    let fresh = now.saturating_sub(tail.activity.max(tail.touched)) < 900;
    if dead && !live && !fresh {
        return if episode.recovered {
            Action::Help
        } else {
            Action::Recover
        };
    }
    if episode.pending.is_some() {
        if fresh {
            return Action::Wait;
        }
        return if episode.recovered {
            Action::Help
        } else {
            Action::Recover
        };
    }
    if !live {
        return Action::Wait;
    }
    if episode.activity == 0 && !tail.failed {
        return Action::Wait;
    }
    if tail.failed && episode.read_stage == 0 {
        return Action::Nudge(1);
    }
    let quiet = now.saturating_sub(episode.activity);
    if quiet >= HELP_QUIET_S && episode.read_stage >= 2 {
        Action::Help
    } else if quiet >= 1800 && episode.read_stage == 1 {
        Action::Nudge(2)
    } else if quiet >= 900 && episode.read_stage == 0 {
        Action::Nudge(1)
    } else {
        Action::Wait
    }
}

fn command(args: &[&str], cwd: &str) -> (i32, String, String) {
    crate::burn_watch::run_command(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>(), cwd)
}

/// `{out} {error}` condensed to its last non-empty line - stderr's when
/// stderr carries one, else stdout's - so a Python traceback's dozens of
/// `File "..."` frames never reach a help reason, only its final line.
fn condensed(out: &str, error: &str) -> String {
    let from_error = crate::attention_arm::last_line(error);
    if !from_error.is_empty() {
        from_error
    } else {
        crate::attention_arm::last_line(out)
    }
}

/// The thread resume argv `restore` runs with no session identity of its
/// own: named `fno/quiet-recovery` so the mail envelope's sender guard sees
/// a real arm, not a bare `fno`.
fn resume_argv<'a>(sid: &'a str, text: &'a str) -> [&'a str; 9] {
    [
        "fno",
        "agent",
        "session",
        "resume",
        sid,
        "--message",
        text,
        "--from-name",
        SENDER,
    ]
}

fn help(entry: &RegistryEntry, scope: &str, node: &str, reason: &str) -> Result<(), String> {
    let text = format!("control: <help class=\"stuck\" reason=\"unfinished-worker\">{node}: {} in {}: {reason}. Review the unfinished work and take ownership of this node.</help>", entry.name, entry.cwd);
    let (code, out, error) = command(
        &[
            "fno",
            "mail",
            "send",
            "--from-name",
            SENDER,
            "--origin",
            "scheduler",
            "--to-lead",
            scope,
            &text,
        ],
        &entry.cwd,
    );
    if crate::mail_inject::mail_send_accepted(code, &out) {
        Ok(())
    } else {
        Err(format!("lead delivery refused: {out} {error}"))
    }
}

/// The ways an escalation handoff fails. The caller journals the Display
/// message either way.
#[derive(Debug, thiserror::Error)]
enum HandoffError {
    #[error("no live team owner resolved for node {0}")]
    OwnerMiss(String),
    #[error("{0}")]
    SendRefused(String),
}

/// The escalation handoff: the ladder fires once per episode. The
/// escalation persists before the owner lookup and the send, so a refused
/// delivery journals once instead of re-deciding Help every tick; the
/// caller's error arm does the journaling.
#[allow(clippy::too_many_arguments)]
fn escalate_handoff(
    dir: &Path,
    state_path: &Path,
    sid: &str,
    episode: &mut Episode,
    entry: &RegistryEntry,
    rows: &[Value],
    registry_json: &Path,
    owners: &mut Option<std::collections::HashMap<String, String>>,
    node: &str,
    reason: &str,
) -> Result<(), HandoffError> {
    episode.escalated = true;
    let bytes =
        serde_json::to_vec(episode).map_err(|e| HandoffError::SendRefused(e.to_string()))?;
    let tmp = dir.join(format!("{sid}.tmp"));
    std::fs::write(&tmp, bytes)
        .and_then(|_| std::fs::rename(tmp, state_path))
        .map_err(|e| HandoffError::SendRefused(e.to_string()))?;
    let scope =
        crate::burn_watch::node_owner(Path::new(&entry.cwd), registry_json, rows, owners, node)
            .ok_or_else(|| HandoffError::OwnerMiss(node.to_string()))?;
    help(entry, &scope, node, reason).map_err(|e| HandoffError::SendRefused(e.to_string()))
}

fn send_recovery(entry: &RegistryEntry, sid: &str, text: &str) -> Result<(), String> {
    let (code, out, error) = command(
        &[
            "fno",
            "mail",
            "send",
            "--from-name",
            SENDER,
            "--origin",
            "scheduler",
            sid,
            text,
        ],
        &entry.cwd,
    );
    if crate::mail_inject::mail_send_accepted(code, &out)
        || crate::mail_inject::mail_send_receipt(&out).contains("durable")
        || crate::mail_inject::mail_send_queued_for_drain(&out)
    {
        Ok(())
    } else {
        Err(format!(
            "recovery message refused: {}",
            condensed(&out, &error)
        ))
    }
}

fn restore(entry: &RegistryEntry, sid: &str, text: &str) -> Result<(), String> {
    // Recovery consumes only the resume recipe, not a persisted native locator.
    let receipt = crate::receipt::build_reap_receipt(
        entry,
        None,
        crate::receipt::Writer::RegistryWrite,
        &|_| None,
    )?;
    if !Path::new(&receipt.cwd).is_dir() {
        return Err(format!(
            "recorded worktree is gone; resume: {}",
            receipt.resume
        ));
    }
    if let Some(mux) = entry.mux.as_ref() {
        let (code, out, error) = command(
            &[
                "fno",
                "mux",
                "workspace",
                "restore",
                "--session",
                &mux.session,
                "--member-session",
                sid,
                "--json",
            ],
            &receipt.cwd,
        );
        let answer: Value = serde_json::from_str(out.trim()).unwrap_or(Value::Null);
        if code == 0
            && answer
                .get("members")
                .and_then(Value::as_array)
                .is_some_and(|members| {
                    members.iter().any(|row| {
                        matches!(
                            row.get("outcome").and_then(Value::as_str),
                            Some("resumed" | "focused")
                        )
                    })
                })
        {
            return send_recovery(entry, sid, text);
        }
        return Err(format!(
            "workspace restore refused: {}; resume: {}",
            condensed(&out, &error),
            receipt.resume
        ));
    }
    let (code, out, error) = command(&resume_argv(sid, text), &receipt.cwd);
    if code == 0 {
        Ok(())
    } else {
        Err(format!(
            "thread resume refused: {}; resume: {}",
            condensed(&out, &error),
            receipt.resume
        ))
    }
}

fn salvage(
    entry: &RegistryEntry,
    sid: &str,
    now: i64,
    claude_home: &crate::claude_ask::ClaudeHome,
) -> Result<String, String> {
    // The registry's recorded cwd can still be canonical (a worker launched
    // there, then ran EnterWorktree); the transcript names where it actually
    // ended up. Salvaging the recorded cwd in that case commits canonical's
    // own stray files under a `recovery/` ref - never the worker's.
    let tree = crate::reentry::resolve_resume_cwd(claude_home, entry.cwd.as_str(), sid);
    let tree = fno_proto::git::Tree::at(tree);
    if tree.project().is_none() && crate::canonical_check::is_canonical_checkout(tree.dir()) {
        return Err(format!(
            "salvage skipped: {} is the main worktree, not the worker's",
            tree.dir().display()
        ));
    }
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let index_path = temp.path().join("index");
    let run = |args: &[&str]| -> Result<String, String> {
        let mut cmd = tree.git_on_index(&index_path);
        cmd.args(args);
        let out =
            crate::bounded_cmd::output_with_timeout_result(cmd, 30).map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).to_string())
        }
    };
    let head = run(&["rev-parse", "HEAD"])?.trim().to_string();
    run(&["read-tree", "HEAD"])?;
    let staged = crate::gate::wip_stage::stage(&tree, Some(&index_path))
        .ok_or_else(|| "git could not stage the unfinished files".to_string())?;
    let saved = run(&["write-tree"])?.trim().to_string();
    let commit = run(&[
        "commit-tree",
        &saved,
        "-p",
        &head,
        "-m",
        "chore: preserve unfinished worker changes",
    ])?
    .trim()
    .to_string();
    let branch = format!("refs/heads/recovery/{sid}-{now}");
    run(&[
        "update-ref",
        &branch,
        &commit,
        "0000000000000000000000000000000000000000",
    ])?;
    Ok(format!(
        "salvaged {branch} at {commit}; original index and worktree preserved{}",
        staged
            .left_out
            .map_or(String::new(), |note| format!(". {note}"))
    ))
}

/// The claude listing reader behind [`vendor_stopped`]. In tests,
/// `VENDOR_LISTING` overrides the real read (a unit test cannot populate
/// the live roster, and reading it would spawn the claude CLI), the same
/// posture as `restore_gate`'s registry override.
fn vendor_listing() -> crate::claude_roster::ClaudeAgentsSnapshot {
    #[cfg(test)]
    if let Some(snapshot) = VENDOR_LISTING.with(|slot| slot.borrow().clone()) {
        return snapshot;
    }
    crate::claude_roster::read_all_agents_union()
}

#[cfg(test)]
thread_local! {
    static VENDOR_LISTING: std::cell::RefCell<Option<crate::claude_roster::ClaudeAgentsSnapshot>> =
        const { std::cell::RefCell::new(None) };
}

/// The vendor's own stop word for a claude row, read once per pass on
/// first need. A `claude stop` run outside fno journals no `agent_stopped`
/// row, so the listing's `stopped` word is the only stop record a
/// vendor-side stop ever produces (2026-11-11 specimen: two workers their
/// lead stopped at the claude CLI were revived because no journal row
/// existed). Only the deliberate word holds the seat: `done` and `failed`
/// are the words a worker reaches on its own, and their revival ladder
/// stays. An unreadable or missing listing is unknown, never stopped -
/// a broken instrument must not strand a revivable worker.
fn vendor_stopped(
    entry: &RegistryEntry,
    listing: &mut Option<crate::claude_roster::ClaudeAgentsSnapshot>,
) -> bool {
    if entry.harness_kind() != Harness::Claude {
        return false;
    }
    let snapshot = listing.get_or_insert_with(vendor_listing);
    crate::daemon::roster_death::claude_row_id(entry)
        .and_then(|row_id| snapshot.find(&row_id))
        .and_then(|row| row.state.as_deref())
        .is_some_and(|word| word.trim() == "stopped")
}

pub(super) fn run(
    home: &AgentsHome,
    registry: &crate::state::Registry,
    rows: &[Value],
) -> Result<(), String> {
    run_at(home, registry, rows, chrono::Utc::now().timestamp()).map_err(|e| e.to_string())
}

fn run_at(
    home: &AgentsHome,
    registry: &crate::state::Registry,
    rows: &[Value],
    now: i64,
) -> Result<(), QuietActionError> {
    // A fleet stop that holds spawns orders every worker idle: a resume is
    // re-admission, the scope the loop pause reads for the same reason.
    // Hold every nudge, resume, help and stop until the all-clear; an
    // unreadable breaker holds the way every admission door reads it.
    if crate::fleet_incident::read_at(&crate::fleet_incident::fleet_stop_path(home)).holds("spawns")
    {
        return Ok(());
    }

    let mut pass = QuietPass::new(home, rows).map_err(|e| e.to_string())?;
    pass.now = now;
    for entry in &registry.entries {
        if let Err(error) = pass.process(entry) {
            pass.emitter
                .emit(
                    "quiet_worker_error",
                    &json!({"name": entry.name, "reason": error.to_string()}),
                )
                .map_err(|e| e.to_string())?;
        }
        if pass.acted >= 4 {
            break;
        }
    }
    prune_salvage_refs(registry, &pass.dir, pass.now)?;
    Ok(())
}

#[derive(Clone, Copy)]
struct QuietWorker<'a> {
    entry: &'a RegistryEntry,
    sid: &'a str,
    node: &'a str,
}

struct QuietEligibility<'a> {
    worker: QuietWorker<'a>,
    closed: Option<&'static str>,
    live_claim: bool,
}

struct QuietObservation {
    path: Option<std::path::PathBuf>,
    tail: Tail,
    dead: bool,
}

struct QuietPass<'a> {
    home: &'a AgentsHome,
    rows: &'a [Value],
    rulings: Vec<Value>,
    /// Each ruling number's node, resolved once per pass. A miss is asked
    /// again: a store that failed to answer once must not unpark every seat.
    numbers: std::cell::RefCell<std::collections::HashMap<String, String>>,
    help_parks: std::collections::HashMap<String, (i64, String)>,
    now: i64,
    claude_home: crate::claude_ask::ClaudeHome,
    watches: Vec<crate::watch_expiry::Evidence>,
    stopped: std::collections::HashSet<String>,
    stores: crate::gc_inventory::HarnessStoreIndex,
    loaded: Option<Result<std::collections::HashSet<String>, &'static str>>,
    codex_daemon_dead: Option<bool>,
    emitter: crate::events::EventEmitter,
    dir: std::path::PathBuf,
    settle_watches: Vec<super::SettleWatch>,
    person_parks: std::collections::HashSet<String>,
    hosts: std::collections::BTreeMap<String, crate::watch_expiry::HostFacts>,
    owners: Option<std::collections::HashMap<String, String>>,
    vendor_listing_memo: Option<crate::claude_roster::ClaudeAgentsSnapshot>,
    acted: usize,
}

impl<'a> QuietPass<'a> {
    fn new(home: &'a AgentsHome, rows: &'a [Value]) -> Result<Self, QuietActionError> {
        // The live rulings the decisions surface renders, loaded once per tick:
        // the park gate reads the same set `fno inbox decisions` shows.
        let rulings = crate::decision_index::default_store_live()
            .map(|index| index.rows)
            .unwrap_or_default();
        // The newest help route per session, folded once per tick: the park
        // shield reads the same rows the help-router sweep acts on.
        let help_parks = newest_help_routes(&home.events_jsonl());
        let now = chrono::Utc::now().timestamp();
        let claude_home = crate::claude_ask::ClaudeHome::from_env();
        let watches = crate::watch_expiry::read_evidence(home, now * 1000)?;
        // The evidence reader stamps each `agent_stopped` row with the session
        // that held the stopped name at the time, so a respawn under the same
        // name keeps its own recovery.
        let stopped: std::collections::HashSet<_> = watches
            .iter()
            .filter(|e| e.kind == "agent_stopped")
            .filter_map(|e| e.session_id.clone())
            .collect();
        let stores = crate::gc_inventory::HarnessStoreIndex::default();
        let loaded = None;
        let codex_daemon_dead = None;
        let emitter = crate::events::EventEmitter::new(home.events_jsonl(), "daemon");
        let dir = home.root().join("quiet-recovery");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let settle_watches = super::settle_watches(&watches);
        // A wait on a person has no age limit, so the park sweep owns its wake.
        // An unreadable park record holds no seat: a recovery it blocked
        // would strand every quiet worker in the fleet.
        let person_parks: std::collections::HashSet<String> =
            crate::park_sweep::current_parks(home, now * 1000)
                .unwrap_or_else(|error| {
                    eprintln!("quiet-recovery: parks unread, none held: {error}");
                    Vec::new()
                })
                .into_iter()
                .map(|park| park.session_id)
                .collect();
        let hosts = crate::watch_expiry::host_facts(home, now * 1000).map_err(|e| e.to_string())?;
        let owners = None;
        let vendor_listing_memo: Option<crate::claude_roster::ClaudeAgentsSnapshot> = None;
        let acted = 0;
        Ok(Self {
            home,
            rows,
            rulings,
            numbers: Default::default(),
            help_parks,
            now,
            claude_home,
            watches,
            stopped,
            stores,
            loaded,
            codex_daemon_dead,
            emitter,
            dir,
            settle_watches,
            person_parks,
            hosts,
            owners,
            vendor_listing_memo,
            acted,
        })
    }
    fn eligible<'entry>(
        &self,
        entry: &'entry RegistryEntry,
    ) -> Result<Option<QuietEligibility<'entry>>, QuietActionError> {
        if entry.is_headless_once()
            && (entry.node.is_none() || entry.node_basis.as_deref() == Some("first-turn"))
        {
            return Ok(None);
        }
        let Some(sid) = entry
            .harness_session_id
            .as_deref()
            .filter(|s| crate::resume_wake::is_uuid_shaped(s))
        else {
            return Ok(None);
        };
        let Some(node) = entry.node.as_deref() else {
            return Ok(None);
        };
        let Some(row) = self
            .rows
            .iter()
            .find(|r| r.get("id").and_then(Value::as_str) == Some(node))
        else {
            return Ok(None);
        };
        let closed = closed(row);
        if (QuietGuards {
            row,
            node,
            sid,
            rulings: &self.rulings,
            resolve: &|token| {
                if let Some(node) = self.numbers.borrow().get(token) {
                    return Some(node.clone());
                }
                let node = crate::numbers::resolve_node(token)?;
                self.numbers
                    .borrow_mut()
                    .insert(token.to_string(), node.clone());
                Some(node)
            },
            settle_watches: &self.settle_watches,
            watches: &self.watches,
            person_parks: &self.person_parks,
            now: self.now,
        })
        .holds()
        {
            return Ok(None);
        }
        let (claim_state, claim) = crate::claims::status(&format!("node:{node}"), None);
        let own = claim.as_ref().is_some_and(|c| {
            c.session_id.as_deref() == Some(sid) || c.holder == format!("target-session:{sid}")
        });
        if matches!(
            claim_state,
            crate::claims::ClaimState::Live | crate::claims::ClaimState::Suspect
        ) && !own
        {
            return Ok(None);
        }
        if claim_state == crate::claims::ClaimState::Corrupted {
            return Ok(None);
        }
        // A row a lead stopped on purpose is the lead's, not quiet
        // recovery's: send no nudge, no resume and no help for it. When
        // its work also delivered, the revival rule records the skip it
        // mandates; an open node stays the silent grace skip. A claude
        // stop run outside fno journals nothing, so its stop is read
        // off the vendor listing further down, once the row is dead.
        if self.stopped.contains(sid) {
            if let Some(reason) = stopped_skip_reason(closed) {
                self.emitter
                    .emit(
                        "quiet_worker_skip",
                        &json!({"session_id": sid, "node": node, "reason": reason}),
                    )
                    .map_err(|e| e.to_string())?;
            }
            return Ok(None);
        }
        Ok(Some(QuietEligibility {
            worker: QuietWorker { entry, sid, node },
            closed,
            live_claim: own && claim_state == crate::claims::ClaimState::Live,
        }))
    }
    fn process(&mut self, entry: &RegistryEntry) -> Result<(), QuietActionError> {
        let Some(QuietEligibility {
            worker,
            closed,
            live_claim,
        }) = self.eligible(entry)?
        else {
            return Ok(());
        };
        let QuietWorker { sid, node, .. } = worker;
        let state_path = self.dir.join(format!("{sid}.json"));
        let mut episode: Episode = match std::fs::read(&state_path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string())?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Episode::default(),
            Err(e) => return Err(QuietActionError(e.to_string())),
        };
        let Some(QuietObservation { path, tail, dead }) = self.observe(entry, sid, &episode) else {
            return Ok(());
        };
        let read_receipt = episode
            .pending
            .as_ref()
            .filter(|_| tail.read)
            .map(|(marker, _, stage)| (marker.clone(), *stage));
        let decision = on_closed(
            action(&mut episode, &tail, self.now, live_claim, dead),
            closed,
        );
        let decision = self.shield(
            QuietWorker { entry, sid, node },
            &mut episode,
            &tail,
            path.as_deref(),
            decision,
        )?;
        // A recovery held for peak hours waits before the pass counts it, so
        // held rows never use up the pass. The episode stays unconsumed.
        let held = decision == Action::Recover
            && crate::spawn::peak::entry_held(Path::new(&entry.cwd), entry, self.now).is_some();
        let decision = if held { Action::Wait } else { decision };
        if decision != Action::Wait {
            self.acted += 1;
        }
        let handoff = perform_quiet_action(
            QuietAction {
                entry,
                sid,
                node,
                episode: &mut episode,
                tail: &tail,
                now: self.now,
                emitter: &self.emitter,
                claude_home: &self.claude_home,
            },
            decision,
        )
        .map_err(|e| e.to_string())?;
        self.persist(
            QuietWorker { entry, sid, node },
            &mut episode,
            &state_path,
            read_receipt,
            handoff,
        )
    }
    fn observe(
        &mut self,
        entry: &RegistryEntry,
        sid: &str,
        episode: &Episode,
    ) -> Option<QuietObservation> {
        let path = entry
            .transcript_path
            .as_deref()
            .filter(|p| Path::new(p).is_file())
            .map(std::path::PathBuf::from)
            .or_else(|| {
                self.stores
                    .matches(entry)?
                    .into_iter()
                    .max_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
            });
        let native_codex_thread = entry.harness_kind() == Harness::Codex && entry.mux.is_none();
        let daemon_dead = native_codex_thread
            && *self.codex_daemon_dead.get_or_insert_with(|| {
                let adapter = crate::codex_inject::CodexDaemonAdapter::from_environment();
                adapter.provider_pid_start().map_or_else(
                    || !adapter.socket_up(),
                    |(pid, start)| !crate::daemon::pid_is_ours(pid, Some(start)),
                )
            });
        let thread_unloaded = native_codex_thread
            && !daemon_dead
            && self
                .loaded
                .get_or_insert_with(crate::codex_inject::loaded_thread_ids)
                .as_ref()
                .is_ok_and(|roster| !roster.contains(sid));
        let dead = matches!(
            entry.status,
            crate::AgentStatus::Failed
                | crate::AgentStatus::Exited
                | crate::AgentStatus::PermanentDead
        ) || entry.pid.is_some_and(|pid| crate::daemon::pid_is_gone(pid))
            || daemon_dead
            || thread_unloaded;
        // A claude row fno reads dead whose vendor word reads stopped
        // is a deliberate stop the journal never recorded. The listing
        // read is spent only on dead rows, never on a healthy fleet's
        // pass: a vendor-stopped row's pid is gone, so it reads dead
        // on the same probe the rest of the ladder uses.
        if dead && vendor_stopped(entry, &mut self.vendor_listing_memo) {
            return None;
        }
        let transcript_tail = match path.as_deref() {
            Some(path) => tail(path, episode.pending.as_ref().map(|p| p.0.as_str())),
            None if dead => Some(Tail::default()),
            None => None,
        };
        let tail = transcript_tail?;
        // A tool call still open inside its own timeout is a worker in
        // a foreground wait (a REST loop, a long test run). Not quiet.
        // A dead pid cannot be waiting on its own call, so it skips the hold.
        if !dead && tail.call_open(self.now) {
            return None;
        }
        // A worker whose newest help route still parks it waits on the
        // route's own owner, the sweep's timer or a human answer, so the
        // ladder holds. Activity newer than the row lifts the park back
        // into the ordinary ladder: the worker is back, or the owner's
        // wake just landed.
        if help_parked(self.help_parks.get(sid), tail.activity, dead) {
            return None;
        }
        Some(QuietObservation { path, tail, dead })
    }
    /// The merge hold on the worker's bound PR, read only on a tick the
    /// ladder wants to act. A failed read of any kind is no hold.
    fn hold_reading(&self, entry: &RegistryEntry, node: &str, tail: &Tail) -> Option<String> {
        let rows = PassRows(self.rows);
        let cwd = Path::new(&entry.cwd);
        merge_hold(
            rows.row(node)?,
            &rows,
            tail.rested(),
            |pr| crate::pr_status::cache::cached_facts(cwd, pr, None),
            |pr| crate::pr_admission::hold_label_live("gh", cwd, pr),
        )
    }
    /// The worker's row id when the complete claude listing shows it
    /// waiting on a permission prompt, else `None`. The one judge of the
    /// row is the prompt-wait predicate; this adds no second prompt
    /// test. The read rides the same memoized listing [`vendor_stopped`]
    /// uses, so one pass spends one read. A failed or partial listing, a
    /// non-claude harness and an unmatched row hold no seat: recovery
    /// runs as before.
    fn prompt_wait_reading(&mut self, entry: &RegistryEntry) -> Option<String> {
        if entry.harness_kind() != Harness::Claude {
            return None;
        }
        let snapshot = self.vendor_listing_memo.get_or_insert_with(vendor_listing);
        if !snapshot.is_known() {
            return None;
        }
        let carries_pids = snapshot.carries_pids();
        let row_id = crate::daemon::roster_death::claude_row_id(entry)?;
        snapshot
            .find(&row_id)
            .filter(|row| crate::prompt_wait::waiting_on_permission(row, carries_pids))
            .map(|_| row_id)
    }
    fn shield(
        &mut self,
        worker: QuietWorker<'_>,
        episode: &mut Episode,
        tail: &Tail,
        path: Option<&Path>,
        decision: Action,
    ) -> Result<Action, QuietActionError> {
        let QuietWorker { entry, sid, node } = worker;
        // A run that already reached a terminal verdict (DonePRGreen and
        // every other TerminationReason) reads to this ladder like a
        // merely quiet worker: a stale transcript tail plus a live
        // run-driver claim is exactly the ended-run shape. The newest
        // termination row holds every move past Wait - no nudge, resume
        // or help against finished work - while the closed-node stop
        // still passes through, freeing a finished seat is not a request
        // against the pool.
        let worked_ms = self.hosts.get(sid).and_then(|host| host.worked_ms);
        let terminal = terminal_run(&self.watches, sid, worked_ms);
        let (decision, skip_reason) =
            stand_down(decision, terminal.as_deref(), &mut episode.terminal_skip);
        if let Some(reason) = skip_reason {
            self.emitter
                .emit(
                    "quiet_worker_skip",
                    &json!({"session_id": sid, "node": node,
                    "reason": format!("run terminal ({reason}); quiet-recovery stands down")}),
                )
                .map_err(|e| e.to_string())?;
        }
        let held = matches!(decision, Action::Nudge(_) | Action::Recover | Action::Help)
            .then(|| self.hold_reading(entry, node, tail))
            .flatten();
        let (decision, skip_reason) = stand_down(decision, held.as_deref(), &mut episode.hold_skip);
        if let Some(reason) = skip_reason {
            self.emitter
                .emit(
                    "quiet_worker_skip",
                    &json!({"session_id": sid, "node": node,
                    "reason": format!("merge hold ({reason}); quiet-recovery stands down")}),
                )
                .map_err(|e| e.to_string())?;
        }
        // A worker parked on a permission prompt reads exactly like a
        // stuck one: silent transcript, live pid, one takeover mail away
        // from stepping on an answer a person owns. The vendor listing is
        // the only witness for a native claude thread (no pane to
        // scrape), so the prompt-wait predicate folds in as a stand-down
        // reason: no nudge, resume or help against the wait; the
        // prompt-wait notice stays the only message. The read rides the
        // same memoized listing the vendor-stopped check uses and is
        // spent only on a tick the ladder wants to act. A listing that
        // failed or is partial holds no seat, and the closed-node stop
        // still passes through.
        let waiting = matches!(decision, Action::Nudge(_) | Action::Recover | Action::Help)
            .then(|| self.prompt_wait_reading(entry))
            .flatten();
        let (decision, skip_reason) =
            stand_down(decision, waiting.as_deref(), &mut episode.prompt_skip);
        if let Some(reason) = skip_reason {
            self.emitter
                .emit(
                    "quiet_worker_skip",
                    &json!({"session_id": sid, "node": node,
                    "reason": format!("permission prompt ({reason}); quiet-recovery stands down")}),
                )
                .map_err(|e| e.to_string())?;
        }
        // A worker blocked on a provider quota wall reads exactly like a
        // stuck one: silent transcript, failing tail. Every nudge, resume
        // and help mail is one more rejected request against the shared
        // pool, so the ladder holds until the 429's reset; the check-in's
        // lane reading carries the block instead.
        let quota_reading = if matches!(decision, Action::Nudge(_) | Action::Recover | Action::Help)
        {
            quota_reset_ahead(
                path,
                entry.harness_kind() == Harness::Codex,
                self.now,
                || entry_reset_zone(entry),
            )
        } else {
            None
        };
        let (decision, quota_event) = hold(
            decision,
            &mut episode.quota_reset_at,
            quota_reading,
            self.now,
        );
        if let Some(held) = quota_event {
            let row = match quota_reading {
                Some(reset) => json!({"session_id": sid, "node": node, "held": held,
                        "reset_at_iso": crate::provider_cap::epoch_to_rfc3339(reset)}),
                None => json!({"session_id": sid, "node": node, "held": held}),
            };
            self.emitter
                .emit("quiet_worker_quota_hold", &row)
                .map_err(|e| e.to_string())?;
        }
        Ok(decision)
    }
    fn persist(
        &mut self,
        worker: QuietWorker<'_>,
        episode: &mut Episode,
        state_path: &Path,
        read_receipt: Option<(String, u8)>,
        handoff: Option<String>,
    ) -> Result<(), QuietActionError> {
        let QuietWorker { entry, sid, node } = worker;
        if let Some((marker, stage)) = read_receipt {
            if stage == 3 {
                self.emitter
                    .emit(
                        "quiet_worker_recovery",
                        &json!({"session_id": sid, "node": node,
                        "reason": format!("recipient transcript confirms recovery read [{marker}]"),
                        "delivery": "read"}),
                    )
                    .map_err(|e| e.to_string())?;
            } else {
                self.emitter
                    .emit(
                        "quiet_worker_nudge",
                        &json!({"session_id": sid, "node": node,
                        "stage": stage, "marker": marker, "delivery": "read"}),
                    )
                    .map_err(|e| e.to_string())?;
            }
        }
        let bytes = serde_json::to_vec(episode).map_err(|e| e.to_string())?;
        let tmp = state_path.with_extension("tmp");
        std::fs::write(&tmp, bytes)
            .and_then(|_| std::fs::rename(tmp, state_path))
            .map_err(|e| e.to_string())?;
        if let Some(reason) = handoff {
            escalate_handoff(
                &self.dir,
                state_path,
                sid,
                episode,
                entry,
                &crate::gc_sweep::read_graph_rows(self.home)
                    .ok_or_else(|| "graph unreadable".to_string())?
                    .as_slice(),
                &self.home.registry_json(),
                &mut self.owners,
                node,
                &reason,
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

struct QuietGuards<'a> {
    row: &'a Value,
    node: &'a str,
    sid: &'a str,
    rulings: &'a [Value],
    resolve: &'a dyn Fn(&str) -> Option<String>,
    settle_watches: &'a [super::SettleWatch],
    watches: &'a [crate::watch_expiry::Evidence],
    person_parks: &'a std::collections::HashSet<String>,
    now: i64,
}

impl QuietGuards<'_> {
    fn holds(self) -> bool {
        let Self {
            row,
            node,
            sid,
            rulings,
            resolve,
            settle_watches,
            watches,
            person_parks,
            now,
        } = self;
        let field = |k: &str| row.get(k).and_then(Value::as_str);
        let closed = closed(row);
        if field("status") == Some("deferred") {
            return true;
        }

        // A park ruling on the node or a pause ruling on its project
        // holds any worker in the seat: the ruling, not quiet recovery,
        // decides when the work resumes. A closed node keeps its
        // stop-and-free-seat ritual.
        if closed.is_none()
            && crate::gc::paused_reason_with(
                node,
                field("status").unwrap_or(""),
                field("project"),
                rulings,
                resolve,
            )
            .is_some()
        {
            return true;
        }
        if settle_watches.iter().any(|w| {
            (w.watch.session_id == sid || w.codex_thread_id.as_deref() == Some(sid))
                && watch_shielded(&w.watch, watches, now * 1000)
        }) {
            return true;
        }
        if closed.is_none() && person_parks.contains(sid) {
            return true;
        }
        false
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct QuietActionError(String);

impl From<String> for QuietActionError {
    fn from(error: String) -> Self {
        Self(error)
    }
}

struct QuietAction<'a> {
    entry: &'a RegistryEntry,
    sid: &'a str,
    node: &'a str,
    episode: &'a mut Episode,
    tail: &'a Tail,
    now: i64,
    emitter: &'a crate::events::EventEmitter,
    claude_home: &'a crate::claude_ask::ClaudeHome,
}

fn perform_quiet_action(
    context: QuietAction<'_>,
    decision: Action,
) -> Result<Option<String>, QuietActionError> {
    let QuietAction {
        entry,
        sid,
        node,
        episode,
        tail,
        now,
        emitter,
        claude_home,
    } = context;
    let mut handoff = None;
    match decision {
        Action::Wait => {}
        Action::Nudge(stage) => {
            nudge_worker(
                QuietAction {
                    entry,
                    sid,
                    node,
                    episode,
                    tail,
                    now,
                    emitter,
                    claude_home,
                },
                stage,
            )?;
        }
        Action::Recover => {
            let marker = format!("quiet-recovery:{sid}:{}:resume", episode.activity);
            let text = format!("control: The previous worker stopped with unfinished work. Continue the assigned work in this same worktree from the last completed step, preserving all changes. [{marker}]");
            let result = restore(entry, sid, &text);
            episode.recovered = true;
            let reason = match &result {
                Ok(()) => format!("resume sent; transcript read pending [{marker}]"),
                Err(error) => format!(
                    "{error}; {}",
                    salvage(entry, sid, now, claude_home).unwrap_or_else(|e| format!(
                        "salvage refused: {e}; preserve worktree {}",
                        entry.cwd
                    ))
                ),
            };
            emitter
                .emit(
                    "quiet_worker_recovery",
                    &json!({"session_id": sid, "node": node, "reason": reason}),
                )
                .map_err(|e| e.to_string())?;
            if result.is_err() {
                episode.recovery_reason = Some(reason.clone());
                handoff = Some(reason);
                // The escalation intent persists with the state save
                // below, before the handoff runs: a failed owner
                // resolution must not re-decide this on a later pass.
                episode.escalated = true;
            } else {
                episode.recovery_reason = Some(reason.clone());
                episode.pending = Some((marker, now, 3));
            }
        }
        Action::Stop(why) => {
            let (code, out, error) = command(&["fno", "agent", "session", "stop", sid], &entry.cwd);
            episode.escalated = true;
            let receipt = crate::attention_arm::last_line(if code == 0 { &out } else { &error });
            emitter
                        .emit(
                            "quiet_worker_recovery",
                            &json!({"session_id": sid, "node": node,
                        "reason": format!("node {why}: stopped the idle worker instead of resuming it (exit {code}: {receipt})")}),
                        )
                        .map_err(|e| e.to_string())?;
        }
        Action::Help => {
            // Persisted with the save below, before the handoff: one
            // escalation attempt per episode, and the single error
            // row names the failure when the lead never gets it.
            episode.escalated = true;
            handoff =
                Some(episode.recovery_reason.clone().unwrap_or_else(|| {
                    "worker stayed quiet after read-confirmed nudges".to_string()
                }));
        }
    }
    Ok(handoff)
}

fn nudge_worker(context: QuietAction<'_>, stage: u8) -> Result<(), QuietActionError> {
    let QuietAction {
        entry,
        sid,
        node,
        episode,
        tail,
        now,
        emitter,
        ..
    } = context;
    let marker = format!("quiet-recovery:{sid}:{}:{stage}", episode.activity);
    let receipt = crate::receipt::build_reap_receipt(
        entry,
        None,
        crate::receipt::Writer::RegistryWrite,
        &|_| None,
    )?;
    let text = if stage == 1 {
        if tail.failed {
            format!("control: previous turn failed on {node}. Continue the assigned work or emit <help>. [{marker}]")
        } else {
            format!("control: quiet 15 min on {node}, what blocks you? continue or emit <help>. {} [{marker}]", park_hint(node))
        }
    } else {
        format!("control: quiet 30 min on {node}. Continue or emit <help>. {} Exact harness resume: {} [{marker}]", park_hint(node), receipt.resume)
    };
    // A transport ack is only handed. The next transcript read
    // confirms read before this attempt can advance the ladder.
    episode.pending = Some((marker.clone(), now, stage));
    let (code, out, error) = command(
        &[
            "fno",
            "mail",
            "send",
            "--from-name",
            SENDER,
            "--origin",
            "scheduler",
            sid,
            &text,
        ],
        &entry.cwd,
    );
    let delivery = if crate::mail_inject::mail_send_accepted(code, &out) {
        "handed"
    } else if crate::mail_inject::mail_send_receipt(&out).contains("durable") {
        "queued"
    } else {
        "failed"
    };
    emitter
                        .emit(
                            "quiet_worker_nudge",
                            &json!({"session_id": sid, "node": node, "stage": stage,
                    "marker": marker, "delivery": delivery, "exit": code, "receipt": out, "error": error}),
                        )
                        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Salvage refs are checked against git at most once an hour: every check
/// reads each stray path, too much to pay on every daemon tick.
const SALVAGE_PRUNE_INTERVAL_SECS: i64 = 3600;

fn prune_salvage_refs(
    registry: &crate::state::Registry,
    dir: &Path,
    now: i64,
) -> Result<(), String> {
    let stamp = dir.join("salvage-prune.epoch");
    let last = std::fs::read_to_string(&stamp)
        .ok()
        .and_then(|text| text.trim().parse::<i64>().ok());
    if matches!(last, Some(t) if now - t < SALVAGE_PRUNE_INTERVAL_SECS) {
        return Ok(());
    }
    let repos: std::collections::BTreeSet<&str> =
        registry.entries.iter().map(|e| e.cwd.as_str()).collect();
    for repo in repos {
        let pruned = match super::salvage_prune::prune(Path::new(repo), "origin/main", now) {
            Ok(pruned) => pruned,
            Err(error) => {
                eprintln!("salvage prune skipped {repo}: {error}");
                continue;
            }
        };
        for p in pruned {
            eprintln!("salvage ref pruned {}: {}", p.refname, p.sha);
        }
    }
    std::fs::write(&stamp, now.to_string()).map_err(|e| e.to_string())
}

#[cfg(test)]
#[path = "quiet_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "quiet_handoff_tests.rs"]
mod handoff_tests;
