//! The session-zombie condition: a registry row the fleet serves as
//! orphaned or harness_error, whose transcript has been quiet for the
//! spawn idle window (one hour) and whose node is done or unclaimed, still holds
//! its claims, and the claim is what keeps the retire pass from reaping it.
//! The remedy releases those claims by holder lookup (the row's name and
//! session id, never a pasted id) through the release-on-stop scan, so a
//! live holder pid keeps its claim with the reading that kept it. The next
//! retire pass then reaps the row. Runs before the registry sweep in the
//! same tick.

use crate::claims::{global_claims_dir, release_for_stopped_session, StoppedHolder};
use crate::daemon::list_rows::{
    registry_truth_handle, rendered_status_from_truth, synthetic_tail_row,
};
use crate::events::EventEmitter;
use crate::graph_store::{work_state, WorkState};
use crate::paths::AgentsHome;
use crate::signal;
use crate::state::RegistryEntry;
use serde_json::json;
use std::path::{Path, PathBuf};

/// The served words that mark a row over.
const ZOMBIE_STATUSES: [&str; 2] = ["orphaned", "harness_error"];

/// True when the served word, the quiet clock and the node read all say the
/// row is over. An unmeasured clock never qualifies, and open work never
/// does.
pub fn is_zombie(served: &str, quiet_s: Option<i64>, floor_s: i64, work: &WorkState) -> bool {
    ZOMBIE_STATUSES.contains(&served)
        && quiet_s.is_some_and(|age| age >= floor_s)
        && !matches!(work, WorkState::Open { .. })
}

fn claim_dirs(e: &RegistryEntry) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = global_claims_dir().into_iter().collect();
    if let Some(space) = crate::paths::space_dir_opt(Path::new(&e.cwd))
        .map(|dir| dir.join("claims"))
        .filter(|dir| !dirs.contains(dir))
    {
        dirs.push(space);
    }
    dirs
}

/// One pass: release the claims of every zombie row. A row speaks once per
/// key through the signal table; an unchanged repeat is quiet.
pub fn sweep(home: &AgentsHome, emitter: &EventEmitter, cwd: &Path) {
    let Ok(registry) = crate::state::load_registry(&home.registry_json()) else {
        return;
    };
    let Some(graph) = crate::gc_sweep::read_graph_entries(home) else {
        return;
    };
    let candidates: Vec<&RegistryEntry> = registry
        .entries
        .iter()
        .filter(|e| {
            e.harness_session_id
                .as_deref()
                .is_some_and(|s| !s.is_empty())
        })
        .collect();
    if candidates.is_empty() {
        return;
    }
    let handles: Vec<String> = candidates
        .iter()
        .map(|e| registry_truth_handle(e))
        .collect();
    let truths = crate::truth_probe::family1_truth_probe_many(&handles);
    let listing = crate::watchdog::tail::sweep_listing();
    let floor_s = crate::gc::SPAWN_IDLE_RETIRE_SECS;
    let cond = signal::condition(signal::SESSION_ZOMBIE, cwd);
    let store = signal::Store::for_home(home);
    for e in candidates {
        let truth = truths.get(&registry_truth_handle(e));
        // The reap judges on the awake clock: after a reboot the time a
        // session sat powered off is not silence it chose.
        let served = rendered_status_from_truth(truth, crate::truth_probe::AgeClock::Awake);
        let served = match synthetic_tail_row(e, &listing) {
            Some(tail) => crate::synthetic_tail::status_override(served, tail.why),
            None => served,
        };
        let quiet_s = truth
            .and_then(|t| t.last_activity_age_s)
            .map(|age| age as i64);
        let sid = e.harness_session_id.clone().unwrap_or_default();
        let work = work_state(&graph.work_index, &sid);
        if !is_zombie(served, quiet_s, floor_s, &work) {
            continue;
        }
        let dirs = claim_dirs(e);
        if dirs.is_empty() {
            continue;
        }
        let target = StoppedHolder {
            name: e.name.clone(),
            harness_session_id: e.harness_session_id.clone(),
        };
        let receipt = release_for_stopped_session(&target, &dirs, None);
        let key = format!("{}:{}", signal::SESSION_ZOMBIE, crate::gc::row_label(e));
        if !store.speak(&cond, &key, served, "daemon", signal::now_epoch()) {
            continue;
        }
        let body = match receipt {
            Ok(r) => json!({
                "name": e.name,
                "session_id": sid,
                "verb": "session-zombie",
                "released": r.released,
                "kept": r.kept,
            }),
            Err(error) => json!({"name": e.name, "verb": "session-zombie", "error": error}),
        };
        if let Err(e) = emitter.emit("agent_stop_claims_released", &body) {
            eprintln!("session-zombie: release event not recorded (non-fatal): {e:?}");
        }
    }
}

#[cfg(test)]
#[path = "session_zombie_tests.rs"]
mod tests;
