//! The headless row lifecycle: the parent lane's two registry stamps around
//! a one-shot child. The parent observes both ends of the run, so it stamps
//! both: [`stamp_spawn`] records the child's pid (the sweep's positive death
//! proof) and, for a lane that passes a pre-minted session id, the sid, so
//! the row holds the child's session from spawn and the report joins it
//! without minting a second row; [`stamp_exit`] writes the observed exit.
//! Both writes are keyed by name, best-effort, and the child's SessionStart
//! report joins the row by the same key, so a repeat of a verifier name
//! grafts onto the older row by design, the report path's own rule.

use std::path::Path;

use crate::paths::AgentsHome;
use crate::state::{self, HeadlessResult, RegistryEntry};
use crate::AgentStatus;

/// The once lane's pre-wait stamp plan: everything the runner needs to
/// stamp the row at spawn (and remove it again when the turn fails),
/// carried from the dispatch layer to the runner that owns the spawn. The
/// ask and resume paths pass no plan, so a resume never touches a
/// registry row it did not make.
pub struct WatchStamp<'a> {
    /// The agents home the registry and the exit watch live under.
    pub home: &'a AgentsHome,
    /// The spawn name the row carries.
    pub name: &'a str,
    /// The child's working directory, stamped on the row.
    pub cwd: &'a Path,
    /// The watcher name the exit-watch arm records.
    pub from_name: &'a str,
    /// The mux watch opt-in this spawn owns.
    pub watch: bool,
}

/// Stamp the run's start onto the row `name` names, inserting the row when
/// no row holds the name yet (the child's report has not landed). The child
/// pid plus its start time give the sweep a positive death proof; the
/// substrate stamp is what makes every later arm read the row as one-shot.
/// Every one-shot lane stamps, so the fleet counts the worker from its first
/// second. `watch` is the `fno agent spawn --mux` opt-in: only a row a person
/// asked to watch keeps its sideline place. `session_id` is the child's
/// pre-minted session id a lane that owns the argv can pass (`--session-id`):
/// the row then holds the sid from spawn and every later join door (find_row
/// Holds, node_bind's sid lookup) binds it instead of minting an adopted
/// row. `None` leaves any existing id in place.
pub fn stamp_spawn(
    home: &AgentsHome,
    name: &str,
    harness: &str,
    cwd: &str,
    pid: u32,
    watch: bool,
    session_id: Option<&str>,
) {
    let start = crate::process_probe::process_start_time(pid);
    let mut held_by_live_row = false;
    let updated = state::update_registry(&home.registry_json(), |reg| {
        if let Some(entry) = row_named(&mut reg.entries, name) {
            // The claude one-shot lane runs no name-collision check, so a live
            // interactive row can hold this name. Stamping it would rewrite
            // that agent as a one-shot, and its exit stamp would retire it.
            if !entry.is_headless_once() && state::is_non_terminal(entry.status) {
                held_by_live_row = true;
                return;
            }
            entry.substrate = Some("headless".to_string());
            entry.watch = watch;
            entry.pid = Some(pid);
            entry.pid_start_time = start;
            // A repeat incarnation is a new run: it carries its own sid.
            if let Some(sid) = session_id {
                entry.harness_session_id = Some(sid.to_string());
            }
            // A repeat name is a new incarnation: re-open a terminal row so
            // the view never paints the previous run's word over a live run,
            // and re-anchor its clock so the fresh boot never reads as past
            // the settle window.
            if !state::is_non_terminal(entry.status) {
                entry.status = AgentStatus::Spawning;
                entry.created_at = crate::daemon::now_rfc3339_like();
            }
            return;
        }
        let mut entry = RegistryEntry::default();
        entry.name = name.to_string();
        entry.harness = Some(harness.to_string());
        entry.substrate = Some("headless".to_string());
        entry.watch = watch;
        entry.cwd = cwd.to_string();
        entry.status = AgentStatus::Spawning;
        entry.pid = Some(pid);
        entry.pid_start_time = start;
        entry.harness_session_id = session_id.map(str::to_string);
        entry.created_at = crate::daemon::now_rfc3339_like();
        reg.entries.push(entry);
    });
    if let Err(error) = updated {
        eprintln!("headless row stamp skipped (spawn): {error}");
    } else if held_by_live_row {
        eprintln!("headless row stamp skipped (spawn): a live row already holds the name {name}");
    }
}

/// Stamp the observed exit onto the row `name` names. No row, no write: a
/// run that never showed owes nothing to the registry. The row must read as
/// one-shot (the substrate stamp) or the stamp refuses: a predicate keyed on
/// the row's own identity can never retire an interactive row that happens
/// to share the name. The parent's observed exit outranks a sweep stamp:
/// `FailedToStart` under a real exit was a wrong word, not history.
pub fn stamp_exit(home: &AgentsHome, name: &str, exit_code: Option<i32>) {
    let result = match exit_code {
        Some(0) | None => HeadlessResult::Finished,
        Some(_) => HeadlessResult::Failed,
    };
    let stamped = state::update_registry(&home.registry_json(), |reg| {
        let Some(entry) = row_named(&mut reg.entries, name) else {
            return;
        };
        if !entry.is_headless_once() {
            return;
        }
        entry.status = AgentStatus::Exited;
        entry.result = Some(result);
    });
    if let Err(error) = stamped {
        eprintln!("headless row stamp skipped (exit): {error}");
    }
}

/// A once lane whose turn failed removes the row it stamped pre-wait: a
/// failed create leaves no row. Only this run's own stamp matches, keyed
/// by name and pid together, so a stranger's row under the name (or a
/// recycled-pid row of another run) survives. Best-effort, like the other
/// stamps; the exit watch is disarmed either way so the daemon never
/// speaks for the dead pid again.
pub fn remove_spawn_stamp(home: &AgentsHome, name: &str, pid: u32) {
    let removed = state::update_registry(&home.registry_json(), |reg| {
        let before = reg.entries.len();
        reg.entries
            .retain(|e| !(e.name == name && e.pid == Some(pid)));
        before != reg.entries.len()
    });
    if let Err(error) = removed {
        eprintln!("headless row stamp removal skipped: {error}");
    }
    crate::runtime::headless_exit_watch::disarm(home, name, pid);
}

/// The row an exact name (then an alias) names. Spawn names are unique in
/// the registry, so at most one row matches; the first wins the same way
/// `find_row`'s `Named` arm does.
fn row_named<'a>(entries: &'a mut [RegistryEntry], name: &'a str) -> Option<&'a mut RegistryEntry> {
    entries
        .iter_mut()
        .find(|e| e.name == name || e.aliases.iter().any(|a| a == name))
}

#[cfg(test)]
#[path = "headless_row_tests.rs"]
mod tests;
