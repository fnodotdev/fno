//! The carried-row door of `fno agent registry adopt`, for
//! `fno agent session move`. The source prints its own row, the target writes
//! that row. A row carried whole keeps the model, the route, the node and the
//! spawner, so the target never depends on a launch record it does not have.
//! The door answers success only after a read-back shows the row.
//!
//! - `adopt --row-check` answers 0 on a build that has this door.
//! - `adopt --row-check <account>` answers 0 when this machine can bind it.
//! - `adopt <sid> --print-row` prints the stored row and the manifest worktree.
//! - `adopt <sid> --row <json>` writes the carried row and reads it back.

use crate::paths::AgentsHome;
use crate::state::RegistryEntry;
use serde::Deserialize;
use serde_json::{json, Value};

/// Why the carried row was not written.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum CarryError {
    #[error("the carried row is not a registry row: {0}")]
    BadRow(String),
    #[error("the carried row runs {0:?}; a move is for claude only")]
    NotClaude(String),
    #[error("the carried row names session {0:?}, not the one asked for")]
    OtherSession(String),
    #[error("a row named {name:?} already holds session {session:?} here; remove or rename it")]
    NameTaken { name: String, session: String },
    #[error("the registry write failed: {0}")]
    Write(String),
    #[error("the read-back shows no row named {0:?} for this session")]
    NotStored(String),
}

/// The two keys this door reads off a stored or returned row.
#[derive(Default, Deserialize)]
struct Keys {
    #[serde(default)]
    harness_session_id: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
}

fn keys(row: &Value) -> Keys {
    Keys::deserialize(row).unwrap_or_default()
}

/// True when the registry holds the row an adopt answered with.
pub(crate) fn answered_row_is_stored(home: &AgentsHome, row: &Value) -> bool {
    keys(row)
        .harness_session_id
        .is_some_and(|sid| row_is_stored(home, &sid))
}

/// True when the registry holds a row for `sid`.
pub(crate) fn row_is_stored(home: &AgentsHome, sid: &str) -> bool {
    crate::state::load_registry(&home.registry_json()).is_ok_and(|reg| {
        reg.entries
            .iter()
            .any(|e| e.harness_session_id.as_deref() == Some(sid))
    })
}

/// Clear what a move never carries. The source's processes, panes and readings
/// are true there only, and a row with them would make the target look for a
/// worker that runs elsewhere. A role or a write grant comes only from a grant
/// on this machine, and unknown keys are not read, so none travels.
fn strip_uncarried(entry: &mut RegistryEntry) {
    entry.role_level = None;
    entry.role_scope = None;
    entry.role_grantor = None;
    entry.git_grant = None;
    entry.granted_writable_roots.clear();
    entry.extra.clear();
    entry.status = crate::AgentStatus::Idle;
    entry.substrate = Some("thread".to_string());
    entry.mux = None;
    entry.pid = None;
    entry.pid_start_time = None;
    entry.keeper_child_pid = None;
    entry.messaging_socket_path = None;
    entry.mcp_channel_id = None;
    entry.log_path = None;
    entry.watch = false;
    entry.liveness = None;
    entry.liveness_measured_at = None;
    entry.last_reconciled_at = None;
    entry.last_report_at = None;
    entry.inside_leg = None;
    entry.screen_state = None;
    entry.exited_at = None;
    entry.stop = None;
    entry.pending_session_row = None;
}

/// Write the carried row under its own name, keyed on the session id. A row
/// this session already has here (a half-finished earlier move) is finished in
/// place and keeps its process facts, its role and its grants.
pub(crate) fn write_carried_row(
    home: &AgentsHome,
    sid: &str,
    row_json: &str,
) -> Result<String, CarryError> {
    let mut entry: RegistryEntry =
        serde_json::from_str(row_json).map_err(|e| CarryError::BadRow(e.to_string()))?;
    if entry.harness_session_id.as_deref() != Some(sid) {
        return Err(CarryError::OtherSession(
            entry.harness_session_id.unwrap_or_default(),
        ));
    }
    if entry.harness.as_deref() != Some("claude") {
        return Err(CarryError::NotClaude(entry.harness.unwrap_or_default()));
    }
    strip_uncarried(&mut entry);
    let name = entry.name.clone();
    let path = home.registry_json();
    let taken = crate::state::update_registry(&path, |reg| {
        if let Some(other) = reg
            .entries
            .iter()
            .find(|e| e.name == entry.name && e.harness_session_id.as_deref() != Some(sid))
        {
            return Some(other.harness_session_id.clone().unwrap_or_default());
        }
        match reg
            .entries
            .iter_mut()
            .find(|e| e.harness_session_id.as_deref() == Some(sid))
        {
            Some(old) => {
                let mut merged = entry.clone();
                merged.role_level = old.role_level;
                merged.role_scope = old.role_scope.clone();
                merged.role_grantor = old.role_grantor.clone();
                merged.git_grant = old.git_grant.clone();
                merged.granted_writable_roots = old.granted_writable_roots.clone();
                merged.extra = old.extra.clone();
                if old.pid.is_some() || old.mux.is_some() {
                    merged.status = old.status;
                    merged.substrate = old.substrate.clone();
                    merged.pid = old.pid;
                    merged.pid_start_time = old.pid_start_time;
                    merged.mux = old.mux.clone();
                    merged.log_path = old.log_path.clone();
                }
                *old = merged;
            }
            None => reg.entries.push(entry.clone()),
        }
        None
    })
    .map_err(|e| CarryError::Write(e.to_string()))?;
    if let Some(session) = taken {
        return Err(CarryError::NameTaken { name, session });
    }
    let stored = crate::state::load_registry(&path).is_ok_and(|reg| {
        reg.entries
            .iter()
            .any(|e| e.name == name && e.harness_session_id.as_deref() == Some(sid))
    });
    if stored {
        Ok(name)
    } else {
        Err(CarryError::NotStored(name))
    }
}

/// The stored row for `sid` plus the worktree its target manifest owns.
fn print_row(home: &AgentsHome, sid: &str) -> Option<Value> {
    let rows = crate::client_commands::read_registry_entries(&home.registry_json()).ok()?;
    let row = rows
        .into_iter()
        .find(|r| keys(r).harness_session_id.as_deref() == Some(sid))?;
    let cwd = keys(&row).cwd.unwrap_or_default();
    let manifest_cwd =
        crate::manifest_lookup::find_manifest_for_session_at(sid, std::path::Path::new(&cwd))
            .ok()
            .flatten()
            .map(|m| m.owner_cwd);
    Some(json!({ "row": row, "manifest_cwd": manifest_cwd }))
}

/// The exit code when `rest` asks for this door, `None` for a plain adopt.
pub(crate) fn dispatch(rest: &[String], home: &AgentsHome) -> Option<i32> {
    let words: Vec<&str> = rest.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["--row-check"] => {
            println!("row-carry");
            Some(0)
        }
        ["--row-check", account] => Some(match crate::reentry::account_binding(account) {
            Ok(_) => 0,
            Err(e) => {
                eprintln!("fno agent registry adopt: {e}");
                13
            }
        }),
        [sid, "--print-row"] => Some(match print_row(home, sid) {
            Some(out) => {
                println!("{out}");
                0
            }
            None => {
                eprintln!("fno agent registry adopt: no registry row for session {sid}");
                13
            }
        }),
        [sid, "--row", row] => Some(match write_carried_row(home, sid, row) {
            Ok(name) => {
                println!("{name}");
                eprintln!("adopted {name} (carried row, read back)");
                0
            }
            Err(e) => {
                eprintln!("fno agent registry adopt: {e}");
                13
            }
        }),
        _ => None,
    }
}

#[cfg(test)]
#[path = "adopt_row_tests.rs"]
mod tests;
