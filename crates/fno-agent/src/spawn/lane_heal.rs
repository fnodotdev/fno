//! One owner for healing a registry row whose mux pane ref is dead.
//!
//! Eight readers key on the stored `mux` ref (`keystroke_lane`, the mail send,
//! the codex thread predicates, resume). When the pane the ref names is gone
//! and the row's codex thread is still loaded in the app-server, the FACT is
//! stale, so the fix heals the fact once here and every reader stays as it is.
//! The verdict is data, never an exit code.

use crate::daemon::PaneProbe;
use crate::harness::Harness;
use crate::paths::AgentsHome;
#[cfg(test)]
use crate::state::RegistryEntry;
use crate::state::{self};
use serde::Serialize;

/// What the probe + the loaded-thread list proved about a row's mux ref.
/// Serialized verbatim as the `mail-inject --lane-heal` one JSON output line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LaneVerdict {
    pub verdict: &'static str,
    pub reason: Option<&'static str>,
    pub pane: Option<PaneRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PaneRef {
    pub session: String,
    pub pane_id: u64,
}

fn verdict(name: &'static str, reason: Option<&'static str>, pane: Option<PaneRef>) -> LaneVerdict {
    LaneVerdict {
        verdict: name,
        reason,
        pane,
    }
}

/// Probe the row's pane ref and, on a dead pane whose codex thread is loaded
/// in the app-server, optionally rebind the row to the thread lane.
///
/// `probe` is the pane presence probe (`run_mux_pane_probe` in production);
/// `loaded` answers which codex threads the app-server has loaded. The seams
/// keep the tests free of a mux and a daemon. Rebind (`rebind = true`) writes
/// under [`state::update_registry`] and only when the row's mux STILL equals
/// the probed ref, so a concurrent rebind wins and this call stands down.
pub fn heal_dead_pane_binding(
    home: &AgentsHome,
    session_id: &str,
    rebind: bool,
    probe: &dyn Fn(&str, u64) -> PaneProbe,
    loaded: &dyn Fn() -> Result<Vec<String>, &'static str>,
) -> LaneVerdict {
    let registry_path = home.registry_json();
    let Ok(registry) = state::load_registry(&registry_path) else {
        return verdict("unmeasurable", Some("registry-unreadable"), None);
    };
    let Some(row) = registry
        .entries
        .iter()
        .find(|e| e.harness_session_id.as_deref() == Some(session_id))
    else {
        return verdict("no-mux-ref", None, None);
    };
    let Some(mux) = row.mux.clone() else {
        return verdict("no-mux-ref", None, None);
    };
    let pane = PaneRef {
        session: mux.session.clone(),
        pane_id: mux.pane_id,
    };
    match probe(&mux.session, mux.pane_id) {
        PaneProbe::Present => return verdict("live-pane", None, Some(pane)),
        PaneProbe::Unknown => {
            return verdict("unmeasurable", Some("mux-probe-unknown"), Some(pane))
        }
        PaneProbe::Absent => {}
    }
    if row.harness.as_deref().map(Harness::parse) != Some(Harness::Codex) {
        // A claude dead pane keeps its existing heal owners; nothing is written.
        return verdict("dead-pane", Some("not-codex"), Some(pane));
    }
    let loaded_ids = match loaded() {
        Ok(ids) => ids,
        Err(reason) => return verdict("unmeasurable", Some(reason), Some(pane)),
    };
    if !loaded_ids.iter().any(|id| id == session_id) {
        return verdict("dead-pane", Some("thread-not-loaded"), Some(pane));
    }
    if !rebind {
        // Resume uses this mode: it rebinds to a viewport pane itself, so the
        // verdict only reports the deliverable thread lane.
        return verdict("dead-pane-loaded", None, Some(pane));
    }
    let mut wrote = false;
    let write =
        state::update_registry(&registry_path, |r| {
            let Some(target) = r.entries.iter_mut().find(|e| {
                e.name == row.name && e.harness_session_id.as_deref() == Some(session_id)
            }) else {
                return;
            };
            // A concurrent resume may have rebound the row; only the probed ref
            // is ours to clear.
            if target.mux.as_ref() != Some(&mux) {
                return;
            }
            target.mux = None;
            target.pid = None;
            target.pid_start_time = None;
            target.substrate = Some("thread".to_string());
            target.host_mode = Some("interactive".to_string());
            wrote = true;
        });
    if write.is_err() || !wrote {
        return verdict("unmeasurable", Some("row-changed"), None);
    }
    crate::client_commands::append_agents_event(
        &crate::client_commands::trace_events_path(home),
        "agent_lane_rebound",
        &[
            ("name", serde_json::Value::String(row.name.clone())),
            (
                "session_id",
                serde_json::Value::String(session_id.to_string()),
            ),
            (
                "from_session",
                serde_json::Value::String(mux.session.clone()),
            ),
            ("from_pane_id", serde_json::json!(mux.pane_id)),
            (
                "to",
                serde_json::Value::String("codex-app-server-thread".to_string()),
            ),
        ],
    );
    verdict("rebound-thread", None, None)
}

#[cfg(test)]
#[path = "lane_heal_tests.rs"]
mod tests;
