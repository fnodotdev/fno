//! The retired-lead marker: one file per session that gave up a lead role on
//! purpose. A stop, `org done` and the old holder's side of a succession each
//! write it. The lead wake, the team-revival sweep, scheduler wakes and
//! workspace restore read it, because a stopped lead otherwise looks the same
//! as a lead that went idle or died. Only `fno agent session resume` and a new role
//! grant clear it. `crates/fno/src/sessions/restore_gate.rs` reads the same files.

use crate::harness::Harness;
use std::collections::HashMap;
use std::path::PathBuf;

use serde_json::{json, Value};

use crate::paths::AgentsHome;
use crate::state::RegistryEntry;

/// The store's directory name under the agents home.
pub(crate) const DIR: &str = "retired-leads";

fn marker_path(home: &AgentsHome, session: &str) -> Option<PathBuf> {
    // The id becomes a file name, so a separator can never escape the store.
    let safe =
        !session.is_empty() && session != "." && session != ".." && !session.contains(['/', '\\']);
    safe.then(|| home.root().join(DIR).join(format!("{session}.json")))
}

/// Record the retirement. Best effort: a failed write costs the guard, never
/// the stop or the vacate that called it, so the failure only warns.
pub(crate) fn write(home: &AgentsHome, session: &str, scope: &str, by: &str) {
    let Some(path) = marker_path(home, session) else {
        return;
    };
    let body = json!({
        "harness_session_id": session,
        "scope": scope,
        "by": by,
        "at": crate::daemon::now_rfc3339_like(),
    });
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| {
            let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
            std::fs::write(&tmp, body.to_string())?;
            std::fs::rename(&tmp, &path)
        });
    if let Err(error) = written {
        eprintln!("retired lead: marker for {session} not written: {error}");
    }
}

/// Lift the retirement: the session holds a role or runs again on request.
pub(crate) fn clear(home: &AgentsHome, session: &str) {
    if let Some(path) = marker_path(home, session) {
        if let Err(error) = std::fs::remove_file(&path) {
            if error.kind() != std::io::ErrorKind::NotFound {
                eprintln!("retired lead: marker for {session} not cleared: {error}");
            }
        }
    }
}

/// Every marker, by session id, with who retired the lead role. A missing store is
/// empty. An unreadable marker is skipped, so a lead keeps its wakes.
pub(crate) fn read_all(home: &AgentsHome) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Ok(dir) = std::fs::read_dir(home.root().join(DIR)) else {
        return out;
    };
    for entry in dir.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(body) = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        else {
            continue;
        };
        if let Some(session) = body["harness_session_id"].as_str() {
            let by = body["by"].as_str().unwrap_or("unknown");
            out.insert(session.to_string(), by.to_string());
        }
    }
    out
}

/// Every session a lead wake must skip this pass, with who stopped it: the
/// markers, plus each role-holding claude row whose job reads `stopped`. An idle lead
/// reads `done`. A reboot also reads `stopped`, so this reading is never written
/// as a marker: boot revival brings that lead back, and its next pass wakes it.
pub(crate) fn wake_refusals(home: &AgentsHome, rows: &[RegistryEntry]) -> HashMap<String, String> {
    let listing = crate::claude_roster::read_all_agents_union();
    let state_of = |short_id: &str| listing.find(short_id).and_then(|row| row.state.clone());
    let mut out = read_all(home);
    out.extend(harness_stopped(rows, &state_of));
    out
}

fn harness_stopped(
    rows: &[RegistryEntry],
    state_of: &dyn Fn(&str) -> Option<String>,
) -> HashMap<String, String> {
    rows.iter()
        .filter(|row| {
            row.harness_kind() == Harness::Claude
                && row
                    .role_scope
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
                && state_of(&row.short_id).is_some_and(|s| s.eq_ignore_ascii_case("stopped"))
        })
        .filter_map(|row| row.harness_session_id.clone())
        .map(|session| (session, "claude stop".to_string()))
        .collect()
}

fn marked(row: &RegistryEntry, retired: &HashMap<String, String>) -> bool {
    row.harness_session_id
        .as_deref()
        .is_some_and(|sid| retired.contains_key(sid))
}

/// The rows a wake or revival may consider: every row but a marked lead,
/// plus one named line per lead it left out.
pub(crate) fn split_rows(
    rows: Vec<RegistryEntry>,
    retired: &HashMap<String, String>,
) -> (Vec<RegistryEntry>, Vec<String>) {
    let mut kept = Vec::with_capacity(rows.len());
    let mut named = Vec::new();
    for row in rows {
        let scope = row.role_scope.as_deref().unwrap_or("").trim().to_string();
        if !scope.is_empty() && marked(&row, retired) {
            let by = row
                .harness_session_id
                .as_deref()
                .and_then(|sid| retired.get(sid))
                .map_or("unknown", String::as_str);
            named.push(format!("{scope}: retired lead {} (by {by})", row.name));
        } else {
            kept.push(row);
        }
    }
    (kept, named)
}

/// The team-revival sweep's input: a stop the user ran stands, even while the
/// roster still lists a pid for the session.
pub(crate) fn unretired(rows: &[RegistryEntry], home: &AgentsHome) -> Vec<RegistryEntry> {
    split_rows(rows.to_vec(), &read_all(home)).0
}

/// True when a scheduler wake must not reach this session: it carries a marker
/// and its row is terminal or gone. A vacated session that still runs keeps its
/// ordinary wakes, because the marker retires the lead role and not the session.
pub(crate) fn refuses_wake(session: &str) -> bool {
    refuses_wake_in(&AgentsHome::from_env(), session)
}

fn refuses_wake_in(home: &AgentsHome, session: &str) -> bool {
    let Some(path) = marker_path(home, session) else {
        return false;
    };
    if !path.is_file() {
        return false;
    }
    let Ok(registry) = crate::state::load_registry(&home.registry_json()) else {
        return false;
    };
    !registry.entries.iter().any(|row| {
        row.harness_session_id.as_deref() == Some(session)
            && crate::territory::holder_row_is_live(row)
    })
}

#[cfg(test)]
#[path = "retired_lead_tests.rs"]
mod tests;
