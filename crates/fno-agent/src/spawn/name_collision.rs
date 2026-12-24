//! One name-collision verdict for every spawn door.
//!
//! Claude's background daemon keeps a pool of pre-warmed spares, and a taken
//! session keeps the spare argv for good; the claim socket on disk is the
//! only idle signal (`footprint_cause`). A registry row whose pid has gone
//! back to the pool holds no work, yet its name refused every spawn for as
//! long as the pool kept the process alive (one idle spare held a lead's
//! name for over eleven hours). The verdict reclaims that row, and a
//! proved-dead corpse too (a row the daemon stamped Exited, Failed or
//! PermanentDead: the pane door's reclaimable statuses, single-sourced
//! here), and refuses every holder that still owns its name, naming the
//! holder pid and the way out.

use std::collections::BTreeSet;

use crate::paths::AgentsHome;
use crate::runtime::footprint_cause::idle_spare_process;
use crate::runtime::process_probe::process_start_time;
use crate::runtime::state::{self, Registry, RegistryEntry};
use crate::spawn::claude_ask::{emit_event, py_repr};

use crate::AgentStatus;

/// The spawn-door decision for one name.
#[derive(Debug)]
pub enum Resolution {
    /// No row carries the name: the spawn proceeds.
    Clear,
    /// The holder freed the name (an idle spare, or a proved-dead corpse)
    /// and the row was reclaimed. `pid` is the verified spare pid, else the
    /// row's recorded pid; a reconciled corpse carries none.
    Reclaimed { pid: Option<u32> },
    /// A holder that is not an idle spare owns the name; the line carries the
    /// holder pid and the way out.
    Refuse(String),
    /// The registry could not be read or written; the line is the failure.
    Registry(String),
}

/// The row's pid when that pid currently serves claude's idle spare pool:
/// pool-shaped argv with the claim socket still on disk, so nothing is being
/// served. A recorded start time must still match the live process, or the
/// pid was recycled and the argv describes a stranger.
pub fn idle_spare_holder_pid(entry: &RegistryEntry) -> Option<u32> {
    let pid = entry.pid?;
    if let Some(recorded) = entry.pid_start_time {
        if process_start_time(pid) != Some(recorded) {
            return None;
        }
    }
    idle_spare_process(pid).then_some(pid)
}

/// A row in one of these statuses does not own its name: the pane door's
/// corpse rule, single-sourced here so every spawn door reads the same
/// statuses. `Orphaned` stays blocking, because restart policy may still
/// revive it.
pub(crate) fn is_reclaimable(status: AgentStatus) -> bool {
    matches!(
        status,
        AgentStatus::Exited | AgentStatus::Failed | AgentStatus::PermanentDead
    )
}

/// Whether the row frees its name to a new spawn: a daemon-stamped corpse
/// (the pane door's reclaimable statuses) or an idle spare. The client
/// pre-check and the lane's reclaim write share this verdict, so both doors
/// refuse and reclaim on the same rule.
pub fn holder_name_free(row: &RegistryEntry) -> bool {
    is_reclaimable(row.status) || idle_spare_holder_pid(row).is_some()
}

/// The refusal for a holder that still owns its name: not an idle spare, not
/// a proved-dead corpse. `already exists` stays
/// in the line: the advance and think dispatchers match on it to classify a
/// dispatch that hit a held name (think as a benign already-claimed skip,
/// advance as a spawn failure naming the holder). The pidless form is
/// byte-kept: rows without a pid (ask rows, seeded rows) refused exactly
/// this before.
pub fn refusal_line(name: &str, row: &RegistryEntry) -> String {
    match row.pid {
        Some(pid) => format!(
            "agent {} already exists (holder pid {pid}); use 'fno agent session rm {}' first or pick another name",
            py_repr(name),
            name
        ),
        None => format!(
            "agent {} already exists; use 'fno agent session rm {}' first or pick another name",
            py_repr(name),
            name
        ),
    }
}

/// The spawn-door decision. Call under the lane's per-agent lock with the
/// lane's already-loaded registry view. The reclaim re-verifies the holder
/// under the registry write lock, so a spare claimed between the read and the
/// write still refuses on the fresh state.
pub fn resolve(home: &AgentsHome, registry: &Registry, name: &str) -> Resolution {
    let Some(row) = registry.find(name) else {
        return Resolution::Clear;
    };
    if !holder_name_free(row) {
        return Resolution::Refuse(refusal_line(name, row));
    }
    let stale = row.clone();
    let registry_path = home.registry_json();
    let retiring = BTreeSet::from([name.to_string()]);
    let dropped = state::update_registry_retiring(&registry_path, &retiring, |reg| {
        let before = reg.entries.len();
        reg.entries
            .retain(|e| !(e.name == name && holder_name_free(e)));
        before - reg.entries.len()
    });
    let dropped = match dropped {
        Ok(dropped) => dropped,
        Err(e) => return Resolution::Registry(format!("registry reclaim write failed: {e}")),
    };
    if dropped == 0 {
        // The spare was claimed (or the row replaced) between the read and
        // the write. Classify on the fresh state instead of proceeding on a
        // verdict that no longer describes the world.
        let fresh = match state::load_registry(&registry_path) {
            Ok(r) => r,
            Err(e) => return Resolution::Registry(format!("registry read failed: {e}")),
        };
        return match fresh.find(name) {
            Some(row) => Resolution::Refuse(refusal_line(name, row)),
            None => Resolution::Clear,
        };
    }
    // The tombstone lands after the removal persists: a stamp written before
    // the write would mark a live session removed if the write was refused.
    // A resolver that holds the pre-write row sees row-gone briefly, and the
    // tombstone heals any retry after it.
    if let Some(session_id) = stale
        .harness_session_id
        .as_deref()
        .map(str::trim)
        .filter(|session_id| !session_id.is_empty())
    {
        // The row is already gone, so a failed stamp must not undo the
        // reclaim; it is named instead of dropped.
        if let Err(e) = crate::rm_tombstone::record(
            home,
            stale.harness_name(),
            session_id,
            stale.short_id.as_str(),
            &stale.name,
            &stale.cwd,
            stale.host_mode.as_deref().unwrap_or_default(),
        ) {
            eprintln!("fno agent spawn: reclaimed '{name}' but its removal tombstone failed: {e}");
        }
        crate::wake_name::stamp_from_row(home, &stale);
    }
    // The payload names the verified spare pid when one was proven, else the
    // row's recorded pid; a reconciled corpse carries none.
    let pid = idle_spare_holder_pid(&stale).or(stale.pid);
    emit_event(
        &home.events_jsonl(),
        "agent_name_reclaimed",
        &[("name", name.into()), ("pid", pid.into())],
    );
    Resolution::Reclaimed { pid }
}

#[cfg(test)]
#[path = "name_collision_tests.rs"]
mod tests;
