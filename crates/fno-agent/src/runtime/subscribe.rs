//! `fno-agent subscribe` -- stream registry state transitions + pane exits as
//! newline-delimited JSON.
//!
//! Client-side and daemon-free by design: the daemon already commits every
//! transition to the events store beside `events.jsonl` (the
//! `inside_leg_report`, `inside_leg_completed`, and `screen_state_change`
//! kinds it emits at the badge transition edges). `subscribe` follows those
//! committed rows by seq and reshapes them into a stable transition schema,
//! rather than threading a broadcast channel through the hot registry-write
//! path. The store is also strictly better substrate for a work-queue
//! consumer than a bounded drop-oldest broadcast: a slow reader never blocks
//! the daemon (the store is the buffer) and never drops the "agent went
//! idle" event it needs -- it just reads it later.
//!
//! ponytail: no per-subscriber bounded queue / lagged marker / rate coalescing.
//! The seq-follow transport does not have the "slow consumer stalls the daemon"
//! problem those solve, and the daemon's own emit cadence bounds the rate. Add
//! them only if a socket-push transport is ever actually required.

use crate::paths::AgentsHome;
use crate::state::{self, Registry};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Write;
use std::time::Duration;

const POLL_INTERVAL: Duration = Duration::from_millis(250);

const TRANSITION_TYPES: &[&str] = &[
    "inside_leg_report",
    "inside_leg_buffer_flushed",
    "inside_leg_completed",
    "screen_state_change",
];
/// ponytail: a row whose ts lags its commit by more than this is missed; widen it if that shows up.
const FOLLOW_SKEW_MS: i64 = 60_000;

/// Where the store-follow stands: the last delivered row's seq and the
/// connect-time wall clock the window filter keys on.
struct Cursor {
    seq: i64,
    ts_ms: i64,
}

fn transition_query(since_ms: i64) -> crate::event_store::EventQuery {
    crate::event_store::EventQuery {
        types: TRANSITION_TYPES.iter().map(|t| t.to_string()).collect(),
        since_ms: Some(since_ms),
        ..Default::default()
    }
}

/// The committed transition lines after `cursor`, oldest first; advances it.
/// A missing or busy store reads as nothing and is retried on the next tick.
fn poll(journal: &std::path::Path, cursor: &mut Cursor) -> Vec<String> {
    let Ok(rows) =
        crate::event_store::query_events(journal, &transition_query(cursor.ts_ms - FOLLOW_SKEW_MS))
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for row in rows {
        if row.seq <= cursor.seq {
            continue;
        }
        cursor.seq = row.seq;
        if row.history_only {
            continue;
        }
        out.push(row.line);
    }
    out
}

/// The cursor at connect: the newest committed seq among recent transition
/// rows, so the stream starts after connect as today (0 when none).
fn connect_cursor(journal: &std::path::Path, now_ms: i64) -> Cursor {
    let mut cursor = Cursor {
        seq: 0,
        ts_ms: now_ms,
    };
    if let Ok(rows) =
        crate::event_store::query_events(journal, &transition_query(now_ms - FOLLOW_SKEW_MS))
    {
        if let Some(last) = rows.last() {
            cursor.seq = last.seq;
        }
    }
    cursor
}

/// One normalized transition, reshaped from an `events.jsonl` line. `agent` is
/// `None` for `inside_leg_report` (that event carries only `session_id`); the
/// follow loop resolves it against the registry before emitting.
#[derive(Debug, Clone, PartialEq)]
pub struct Transition {
    /// Original event kind (passed through for provenance).
    pub kind: String,
    /// `"state"` (a working/blocked/idle transition) or `"exit"` (pane/turn end).
    pub category: &'static str,
    /// Which authority decided the verdict: `"hook"` or `"screen"`.
    pub authority: &'static str,
    /// Agent name when the source event carries it, else `None` (resolve by sid).
    pub agent: Option<String>,
    /// The report's session id, present only on `inside_leg_report`.
    pub session_id: Option<String>,
    /// New state label.
    pub state: String,
    /// Per-source monotonic sequence, when the event carries one.
    pub seq: Option<u64>,
}

/// Reshape one `events.jsonl` line into a [`Transition`], or `None` for any
/// non-transition kind (spawn/stop/reconcile/daemon-lifecycle/... are ignored).
pub fn classify(v: &Value) -> Option<Transition> {
    // Unified envelope: `type` + payload under `data`. The `kind`/flat
    // fallback covers the mixed-binary window (an old daemon binary keeps writing
    // the retired shape until `fno agent restart`) and rotated events.jsonl.1 history.
    // Removal criterion: drop the `.or_else(kind)`/flat fallback once the daemon
    // fleet has restarted on the post-change binary and no rotated file carries a
    // `kind` line.
    let kind = v
        .get("type")
        .or_else(|| v.get("kind"))
        .and_then(|x| x.as_str())?;
    let payload = v.get("data").unwrap_or(v);
    let str_field = |k: &str| payload.get(k).and_then(|x| x.as_str()).map(str::to_string);
    let seq = payload.get("seq").and_then(|x| x.as_u64());
    match kind {
        // Hook report: {session_id, seq, state} -- no name, resolved later.
        "inside_leg_report" => Some(Transition {
            kind: kind.to_string(),
            category: "state",
            authority: "hook",
            agent: None,
            session_id: str_field("session_id"),
            state: str_field("state").unwrap_or_default(),
            seq,
        }),
        // Early-push flush: a report buffered before its row existed, applied at
        // row creation. Carries {name, session_id, state, seq} and is the ONLY
        // event for that transition, so a subscriber must surface it too.
        "inside_leg_buffer_flushed" => Some(Transition {
            kind: kind.to_string(),
            category: "state",
            authority: "hook",
            agent: str_field("name"),
            session_id: str_field("session_id"),
            state: str_field("state").unwrap_or_default(),
            seq,
        }),
        // Ordered exit / turn-done teardown: {name, session_id, final_state, seq}.
        "inside_leg_completed" => Some(Transition {
            kind: kind.to_string(),
            category: "exit",
            authority: "hook",
            agent: str_field("name"),
            session_id: str_field("session_id"),
            state: str_field("final_state").unwrap_or_else(|| "done".to_string()),
            seq,
        }),
        // Scrape verdict change: {name, state, rule, seq, cleared}. A cleared
        // verdict (badge dropped) reads as idle. The scrape sweep ALSO emits this
        // kind for a manifest PARSE ERROR ({provider, error}, no name/state) --
        // that is not a row transition, so require `name` and skip otherwise.
        "screen_state_change" => {
            let name = payload.get("name").and_then(|x| x.as_str())?;
            let cleared = payload
                .get("cleared")
                .and_then(|c| c.as_bool())
                .unwrap_or(false);
            let state = if cleared {
                "idle".to_string()
            } else {
                str_field("state").unwrap_or_else(|| "idle".to_string())
            };
            Some(Transition {
                kind: kind.to_string(),
                category: "state",
                authority: "screen",
                agent: Some(name.to_string()),
                session_id: None,
                state,
                seq,
            })
        }
        _ => None,
    }
}

/// Resolve a hook report's `session_id` to a row name using the daemon's own
/// matcher (any provider id field), so the mapping never drifts from spawn.
fn resolve_name(reg: &Registry, session_id: &str) -> Option<String> {
    reg.entries
        .iter()
        .find(|e| crate::daemon::entry_holds_session(e, session_id))
        .map(|e| e.name.clone())
}

/// Runtime filters for one subscribe stream.
struct Filters {
    agent: Option<String>,
    want_state: bool,
    want_exit: bool,
}

/// Classify one raw `events.jsonl` line, resolve its agent name, apply the
/// filters, and emit one NDJSON transition. `reg` caches the registry for
/// session_id->name resolution (refreshed on a miss); `last_state` tracks the
/// prior state per agent so each emission carries `old_state`.
fn process_line(
    line: &str,
    home: &AgentsHome,
    filters: &Filters,
    reg: &mut Option<Registry>,
    last_state: &mut HashMap<String, String>,
) {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return;
    };
    let Some(t) = classify(&v) else { return };
    match t.category {
        "state" if !filters.want_state => return,
        "exit" if !filters.want_exit => return,
        _ => {}
    }
    // Resolve the name (enrich a name-less hook report by session id).
    let agent = match (t.agent.clone(), &t.session_id) {
        (Some(name), _) => Some(name),
        (None, Some(sid)) => {
            let mut found = reg.as_ref().and_then(|r| resolve_name(r, sid));
            if found.is_none() {
                *reg = state::load_registry(&home.registry_json()).ok();
                found = reg.as_ref().and_then(|r| resolve_name(r, sid));
            }
            found
        }
        (None, None) => None,
    };
    // --agent filter: an unresolved agent can't match.
    if let Some(want) = &filters.agent {
        if agent.as_deref() != Some(want.as_str()) {
            return;
        }
    }
    let old = agent.as_ref().and_then(|a| last_state.get(a).cloned());
    let out_line = json!({
        "agent": agent,
        "event": t.category,
        "state": t.state,
        "old_state": old,
        "authority": t.authority,
        "seq": t.seq,
        "kind": t.kind,
    })
    .to_string();
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{out_line}");
    let _ = out.flush();
    if let Some(a) = agent {
        last_state.insert(a, t.state);
    }
}

/// `fno-agent subscribe [--agent <name>] [--kinds state,exit] [--json]`
pub async fn run_subscribe(rest: &[String], home: &AgentsHome) -> i32 {
    let mut agent_filter: Option<String> = None;
    let mut want_state = true;
    let mut want_exit = true;
    let mut kinds_set = false;

    let mut it = rest.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--agent" => match it.next() {
                Some(v) => agent_filter = Some(v.clone()),
                None => {
                    eprintln!("fno-agent: --agent needs a value");
                    return 2;
                }
            },
            "--kinds" => {
                match it.next() {
                    Some(v) => {
                        // First --kinds resets to the named subset; unknown names error.
                        want_state = false;
                        want_exit = false;
                        kinds_set = true;
                        for k in v.split(',').map(str::trim).filter(|k| !k.is_empty()) {
                            match k {
                                "state" => want_state = true,
                                "exit" => want_exit = true,
                                other => {
                                    eprintln!("fno-agent: subscribe --kinds must be state|exit (got {other})");
                                    return 2;
                                }
                            }
                        }
                    }
                    None => {
                        eprintln!("fno-agent: --kinds needs a value");
                        return 2;
                    }
                }
            }
            // --json is the only output shape (a JSON stream), accepted for parity.
            "--json" | "-J" => {}
            other if other.starts_with("--") => {
                eprintln!("fno-agent: subscribe: unknown flag: {other}");
                return 2;
            }
            other => {
                eprintln!("fno-agent: subscribe: unexpected argument: {other}");
                return 2;
            }
        }
    }
    if kinds_set && !want_state && !want_exit {
        eprintln!("fno-agent: subscribe --kinds selected nothing (use state and/or exit)");
        return 2;
    }

    let filters = Filters {
        agent: agent_filter,
        want_state,
        want_exit,
    };
    let path = home.events_jsonl();
    let mut last_state: HashMap<String, String> = HashMap::new();
    // Cache the registry for session_id->name resolution; refresh on a miss.
    let mut reg: Option<Registry> = state::load_registry(&home.registry_json()).ok();

    // Follow the store by seq: start after connect -- subscribe is a push
    // stream of transitions after connect, not a history dump.
    let now_ms = chrono::Utc::now().timestamp_millis();
    let mut cursor = connect_cursor(&path, now_ms);

    loop {
        for line in poll(&path, &mut cursor) {
            process_line(&line, home, &filters, &mut reg, &mut last_state);
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

#[cfg(test)]
#[path = "subscribe_tests.rs"]
mod tests;
