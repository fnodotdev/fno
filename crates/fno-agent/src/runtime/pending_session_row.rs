//! `pending-session-row`: the deferred sessions-row park and open.
//!
//! A spawn whose harness session id does not exist yet cannot open the
//! node's `sessions` row; the owed payload (`phase`, plus `merge_grant`
//! when the phase is `do`) parks on the worker's registry row here, and
//! SessionStart's first id observation opens the row through the same
//! idempotent append the claim path leans on, then clears the field. Both
//! halves live in this crate because both are registry mutations, and the
//! typed `RegistryEntry` is the writer that must not silently drop the
//! field (the `node`/`substrate` lesson). Transport-only, like
//! `launch-workdir`: registers no client action (the shrink law allows
//! none); Python reaches it through `command_call`. One JSON payload in on
//! stdin, one JSON answer out - the route-slot transport shape.

use crate::backlog::api::{self, Store};
use crate::paths::AgentsHome;
use crate::state::update_registry;
use serde_json::{json, Value};
use std::io::Read;
use std::path::{Path, PathBuf};

/// The session phases a parked row may name, mirroring Python store's
/// `_SESSION_PHASES`. A phase out of this vocabulary is a producer bug and
/// refuses rather than stamping a row no reader understands.
const PHASES: &[&str] = &["think", "blueprint", "execute", "review", "ship"];

/// The transport arm. Reads the JSON payload on stdin, dispatches to
/// [`park`]/[`open`], prints the JSON answer, and maps the result to an
/// exit code: 0 answered, 1 failed, 2 misuse.
pub fn run(rest: &[String]) -> i32 {
    if let Some(arg) = rest.first() {
        eprintln!("fno-agent: pending-session-row takes no arguments (got: {arg})");
        return 2;
    }
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        eprintln!("pending-session-row: stdin read failed");
        return 2;
    }
    let payload: Value = match serde_json::from_str(&input) {
        Ok(value) => value,
        Err(e) => {
            eprintln!("pending-session-row: bad payload: {e}");
            return 2;
        }
    };
    match payload.get("action").and_then(Value::as_str) {
        Some("park") => match park(&payload) {
            Ok(answer) => {
                println!("{answer}");
                0
            }
            Err(e) => {
                eprintln!("pending-session-row: park failed: {e}");
                1
            }
        },
        Some("open") => match open(&payload) {
            Ok(answer) => {
                println!("{answer}");
                0
            }
            Err(e) => {
                eprintln!("pending-session-row: open failed: {e}");
                1
            }
        },
        other => {
            eprintln!("pending-session-row: unknown action {other:?}");
            2
        }
    }
}

/// The registry the payload names, or the ambient home when it does not.
/// Python passes `paths.agents_registry_path()` explicitly so a caller
/// pinned to a non-default state root (tests, `config.state_dir`) and the
/// binary agree - the patch door's `--graph` contract.
fn payload_registry(payload: &Value) -> PathBuf {
    match payload
        .get("registry")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        Some(r) => PathBuf::from(r),
        None => AgentsHome::from_env().registry_json(),
    }
}

/// The graph the payload names, or the config-resolved graph when it does
/// not (the same chain Python's `paths.graph_json()` walks).
fn payload_graph(payload: &Value) -> PathBuf {
    match payload
        .get("graph")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        Some(g) => PathBuf::from(g),
        None => crate::org_board::scope::graph_json_path(
            &std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        ),
    }
}

/// Park the owed payload on the named worker's registry row. Answers
/// `{"parked": bool}`; first park wins, so a retried spawn never rewrites
/// the payload a live worker's SessionStart is about to consume. The row
/// stamps `started_at` here because the park IS the spawn instant - the
/// spawn-side path (spawn_lineage) stamps its open at the same moment - so
/// the deferred open never reads a later start than a spawn-side row.
pub(crate) fn park(payload: &Value) -> Result<Value, String> {
    let registry = payload_registry(payload);
    let name = payload
        .get("name")
        .and_then(Value::as_str)
        .ok_or("park payload carries no name")?;
    let phase = payload
        .get("phase")
        .and_then(Value::as_str)
        .ok_or("park payload carries no phase")?;
    if !PHASES.contains(&phase) {
        return Err(format!("park phase {phase:?} is not in the vocabulary"));
    }
    let grant = payload.get("merge_grant").cloned().filter(|v| !v.is_null());
    let started = crate::daemon::now_rfc3339_like();
    let name = name.to_string();
    let parked = update_registry(&registry, |reg| {
        for entry in reg.entries.iter_mut() {
            if entry.name != name {
                continue;
            }
            if entry.pending_session_row.is_none() {
                entry.pending_session_row = Some(json!({
                    "phase": phase, "merge_grant": grant, "started_at": started,
                }));
                return true;
            }
            return false;
        }
        false
    })
    .map_err(|e| e.to_string())?;
    Ok(json!({ "parked": parked }))
}

/// The report path's in-process open arm: what the retired Python
/// `_flush_pending_session_row` reached through `command_call`, minus the
/// subprocess. Same contract: a row with nothing parked, or a node the
/// graph does not carry, answers and moves on - never an error.
pub(crate) fn open_parked_for(
    registry: &Path,
    graph: &Path,
    name: &str,
    session_id: &str,
) -> Result<Value, String> {
    open(&json!({
        "action": "open",
        "name": name,
        "session_id": session_id,
        "graph": graph.display().to_string(),
        "registry": registry.display().to_string(),
    }))
}

/// Open the parked row. Reads the row's provenance (`node`, `effort`,
/// `harness`, the parked payload), appends the node's sessions row through
/// the idempotent [`api::session_open_parked`], and clears the park - in
/// that order, so a failed graph write keeps the payload. A row with
/// nothing parked, or a node the graph does not carry, answers and moves
/// on: a provenance miss is never an error.
fn open(payload: &Value) -> Result<Value, String> {
    let registry = payload_registry(payload);
    let name = payload
        .get("name")
        .and_then(Value::as_str)
        .ok_or("open payload carries no name")?
        .to_string();
    let session_id = payload
        .get("session_id")
        .and_then(Value::as_str)
        .ok_or("open payload carries no session_id")?;
    let rows = crate::client_commands::load_registry_entries(&registry)
        .map_err(|e| format!("registry load failed: {e}"))?;
    let Some(row) = rows
        .iter()
        .find(|r| r.get("name").and_then(Value::as_str) == Some(name.as_str()))
    else {
        return Ok(json!({ "opened": false, "reason": "no row" }));
    };
    let Some(parked) = row
        .get("pending_session_row")
        .cloned()
        .filter(|v| v.is_object())
    else {
        return Ok(json!({ "opened": false, "reason": "nothing parked" }));
    };
    let Some(node) = row
        .get("node")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        // No node on the row: the payload can never open. Drop the corpse.
        clear_park(&registry, &name).map_err(|e| e.to_string())?;
        return Ok(json!({ "opened": false, "cleared": true, "reason": "no node on row" }));
    };
    let phase = parked
        .get("phase")
        .and_then(Value::as_str)
        .ok_or("parked payload carries no phase")?;
    // One-release input alias, matching Python's PHASE_INPUT_ALIASES: a
    // payload parked before the rename still opens. Drop the alias when the
    // release window closes.
    let phase = match phase {
        "do" => "execute",
        other => other,
    };
    if !PHASES.contains(&phase) {
        return Err(format!("parked phase {phase:?} is not in the vocabulary"));
    }
    let harness = row.get("harness").and_then(Value::as_str).unwrap_or("");
    let effort = row.get("effort").and_then(Value::as_str);
    let grant = parked.get("merge_grant").cloned().filter(|v| !v.is_null());
    // The park instant, stamped at spawn; a payload parked before this field
    // existed falls back to now rather than failing the open.
    let started = parked
        .get("started_at")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| crate::daemon::now_rfc3339_like());
    let store = Store::new(&payload_graph(payload));
    let found = api::session_open_parked(
        &store,
        node,
        phase,
        harness,
        session_id,
        effort,
        grant.clone(),
        &started,
    )
    .map_err(|e| e.0)?;
    // The park came from the registry, which no worker is granted.
    if let Some(grant) = grant.filter(|_| found) {
        crate::trust_store::record_grant(node, harness, session_id, &grant);
    }
    // Clear only after the graph write answered: a node the graph does not
    // carry can never open, so the payload clears there too (found=false).
    let cleared = clear_park(&registry, &name)
        .map_err(|e| e.to_string())
        .is_ok();
    Ok(json!({ "opened": found, "cleared": cleared }))
}

fn clear_park(registry: &Path, name: &str) -> Result<(), crate::state::StateError> {
    let name = name.to_string();
    update_registry(&registry, |reg| {
        for entry in reg.entries.iter_mut() {
            if entry.name == name {
                entry.pending_session_row = None;
            }
        }
    })
}

#[cfg(test)]
#[path = "pending_session_row_tests.rs"]
mod tests;
