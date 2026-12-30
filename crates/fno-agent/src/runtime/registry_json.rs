//! `fno-agent registry-json`: the daemon-free registry projection the hooks
//! read, with the served liveness pair layered on top of the stored
//! eight-key row. Split out of `client_commands.rs` rather than grown there:
//! that file is over the 5,000-line budget and shrink-only.

use crate::client_commands::{load_registry_entries, resume_session_id, to_python_json};
use crate::paths::AgentsHome;
use serde_json::{json, Value};

/// Takes no arguments (Python's Typer command took none); a registry load
/// failure maps to `trace`'s exit 12.
pub fn run_registry_json(rest: &[String], home: &AgentsHome) -> i32 {
    if let Some(arg) = rest.first() {
        eprintln!("fno-agent: registry-json takes no arguments (got: {arg})");
        return 2;
    }
    let registry_path = home.registry_json();
    let rows = match load_registry_entries(&registry_path) {
        Ok(rows) => rows,
        Err(exc) => {
            eprintln!("fno agent internal registry json: registry load failed: {exc}");
            return 12;
        }
    };
    println!("{}", to_python_json(&registry_json_logic(&rows)));
    0
}

/// The row fields this projection reads, deserialized once per row
/// (rust-style R1): the stored row is schema-open, so the registry holds
/// `Value`s, but this projection reads a fixed field set. A row that fails
/// to deserialize (not an object, a malformed field) reads as an all-None
/// row the same way a non-object `Value` answered `.get(..)` with `None`.
#[derive(Default, serde::Deserialize)]
struct ProjectedRow {
    name: Option<String>,
    harness: Option<String>,
    harness_session_id: Option<String>,
    status: Option<String>,
    role_level: Option<Value>,
    role_scope: Option<String>,
    cwd: Option<String>,
    spawned_by_session: Option<String>,
    spawned_by_harness: Option<String>,
    lineage_reason: Option<String>,
    origin: Option<String>,
    liveness: Option<String>,
    liveness_measured_at: Option<String>,
}

/// The pure registry-json projection (no I/O); [`run_registry_json`] writes
/// its output. One row per registry row: the stored keys Python's
/// `cmd_registry_json` emitted, plus `cwd` (the context hook keys the lead
/// manifest path on the row's cwd) and the two SERVED liveness fields derived
/// here by the vendored freshness rule (`served_liveness.rs`), never passed
/// through raw -- past the window (or with no measurement at all) the word
/// reads `unknown` and the basis says why. A stored row's own `liveness`
/// field is the measurement INPUT, not the served word; both served keys
/// shadow it. Keys serialize in the `json!{}` macro's literal field order
/// (`preserve_order` is on for this crate); consumers read by key, never by
/// position.
pub(crate) fn registry_json_logic(rows: &[Value]) -> Value {
    let agents: Vec<Value> = rows
        .iter()
        .map(|row| {
            let r: ProjectedRow = serde_json::from_value(row.clone()).unwrap_or_default();
            let session_id = resume_session_id(row, r.harness.as_deref().unwrap_or(""));
            let word = r.liveness.as_deref();
            let measured_at = r.liveness_measured_at.as_deref();
            json!({
                "name": r.name,
                "session_id": if session_id.is_empty() {
                    Value::Null
                } else {
                    Value::String(session_id.to_string())
                },
                "harness_session_id": r.harness_session_id,
                "status": r.status.unwrap_or_else(|| "live".to_string()),
                "role_level": r.role_level.unwrap_or(Value::Null),
                "role_scope": r.role_scope,
                "cwd": r.cwd,
                "spawned_by_session": r.spawned_by_session,
                "spawned_by_harness": r.spawned_by_harness,
                "lineage_reason": r.lineage_reason,
                "origin": r.origin,
                "liveness": crate::row_truth::served_fresh_liveness(word, measured_at),
                "liveness_basis": crate::row_truth::served_liveness_basis(word, measured_at),
            })
        })
        .collect();
    json!({ "agents": agents })
}

#[cfg(test)]
#[path = "registry_json_tests.rs"]
mod tests;
