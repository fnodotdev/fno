//! The round trip of a stranded reroute: remember the route a row left, and put
//! it back once the provider's five-hour window has passed.

use super::apply::{run_fno_bounded, WAKE_MESSAGE};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// The provider cap window a stranded 429 waits out before the row goes home.
const RETURN_AFTER_S: f64 = 5.0 * 3600.0;
/// An entry this old is dropped: the row is gone or finished, not coming back.
const KEEP_FOR_S: f64 = 24.0 * 3600.0;
const LIST_TIMEOUT_S: u64 = 20;
const RESUME_TIMEOUT_S: u64 = 60;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct Entry {
    pub(crate) origin_route: String,
    pub(crate) capped_epoch: f64,
}

pub(crate) type Journal = BTreeMap<String, Entry>;

fn journal_path() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let state = crate::agents_config::state_dir(&cwd).unwrap_or_else(|| PathBuf::from(".fno"));
    crate::state_layout::place_in(&state, "recovery", "stranded-reroutes.json")
}

pub(crate) fn load() -> Journal {
    std::fs::read_to_string(journal_path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save(journal: &Journal) {
    let path = journal_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(journal) {
        let _ = std::fs::write(path, text);
    }
}

/// One registry row as the roster prints it: the route it runs and whether it lives.
#[derive(Deserialize, Default)]
struct RosterRow {
    session_id: Option<String>,
    harness_session_id: Option<String>,
    provider: Option<String>,
    observed_model: Option<ObservedModel>,
    liveness: Option<String>,
}

#[derive(Deserialize, Default)]
struct ObservedModel {
    model: Option<String>,
}

#[derive(Deserialize, Default)]
struct Roster {
    #[serde(default)]
    agents: Vec<RosterRow>,
}

/// `(provider/model, alive)` per session id, read once.
fn roster(cwd: &str) -> BTreeMap<String, (Option<String>, bool)> {
    let mut out = BTreeMap::new();
    let Some(output) = run_fno_bounded(&["agents", "list", "--json"], cwd, LIST_TIMEOUT_S) else {
        return out;
    };
    let Ok(roster) = serde_json::from_slice::<Roster>(&output.stdout) else {
        return out;
    };
    for row in roster.agents {
        let route = match (row.provider, row.observed_model.and_then(|m| m.model)) {
            (Some(provider), Some(model)) => Some(format!("{provider}/{model}")),
            _ => None,
        };
        let alive = row.liveness.as_deref() == Some("alive");
        for id in [row.session_id, row.harness_session_id]
            .into_iter()
            .flatten()
        {
            out.insert(id, (route.clone(), alive));
        }
    }
    out
}

/// The route a row runs now, read before the reroute restamps it.
pub(crate) fn current_route(row_id: &str, cwd: &str) -> Option<String> {
    roster(cwd).remove(row_id).and_then(|(route, _)| route)
}

pub(crate) fn record(row_id: &str, origin_route: String, capped_epoch: f64) {
    let mut journal = load();
    journal.insert(
        row_id.to_string(),
        Entry {
            origin_route,
            capped_epoch,
        },
    );
    save(&journal);
}

/// Entries whose window has passed, and entries past keeping (dropped).
pub(crate) fn due(journal: &Journal, now_s: f64) -> Vec<(String, Entry)> {
    journal
        .iter()
        .filter(|(_, e)| now_s >= e.capped_epoch + RETURN_AFTER_S)
        .map(|(id, e)| (id.clone(), e.clone()))
        .collect()
}

/// Send every row whose window passed back to the route it left. A row that is
/// no longer alive is forgotten, never relaunched. A refused resume stays for
/// the next tick until the entry ages out. Returns the rows moved.
pub(crate) fn return_due(cwd: &str, now_s: f64) -> Vec<String> {
    let mut journal = load();
    let before = journal.len();
    journal.retain(|_, e| now_s < e.capped_epoch + KEEP_FOR_S);
    let due = due(&journal, now_s);
    let mut moved = Vec::new();
    if !due.is_empty() {
        let live = roster(cwd);
        for (row_id, entry) in due {
            if !live.get(&row_id).is_some_and(|(_, alive)| *alive) {
                journal.remove(&row_id);
                continue;
            }
            let output = run_fno_bounded(
                &[
                    "agents",
                    "resume",
                    &row_id,
                    "--route",
                    &entry.origin_route,
                    "--message",
                    WAKE_MESSAGE,
                    "--from-name",
                    "fno/watchdog",
                ],
                cwd,
                RESUME_TIMEOUT_S,
            );
            if output.is_some_and(|o| o.status.success()) {
                journal.remove(&row_id);
                moved.push(row_id);
            }
        }
    }
    if journal.len() != before || !moved.is_empty() {
        save(&journal);
    }
    moved
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_returns_only_after_the_five_hour_window() {
        let mut journal = Journal::new();
        journal.insert(
            "s-1".to_string(),
            Entry {
                origin_route: "zai/glm-5.3-flash".to_string(),
                capped_epoch: 1000.0,
            },
        );
        assert!(due(&journal, 1000.0 + RETURN_AFTER_S - 1.0).is_empty());
        assert_eq!(due(&journal, 1000.0 + RETURN_AFTER_S).len(), 1);
    }
}
