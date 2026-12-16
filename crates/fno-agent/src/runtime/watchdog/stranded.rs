//! The round trip of a stranded reroute: remember the route a row left, and put
//! it back once the provider's five-hour window has passed.

use super::apply::{run_fno_bounded, WAKE_MESSAGE};
use crate::accounts::state::{lock, write_atomic, LOCK_TIMEOUT};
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

/// Re-read under the update lock, apply `change`, replace the file atomically.
/// A writer that cannot get the lock skips this tick and tries the next.
fn update(change: impl FnOnce(&mut Journal)) {
    let path = journal_path();
    let Ok(Some(_guard)) = lock(&path, LOCK_TIMEOUT) else {
        return;
    };
    let mut journal = load();
    change(&mut journal);
    if let Ok(text) = serde_json::to_string_pretty(&journal) {
        if let Err(error) = write_atomic(&path, &text) {
            eprintln!("watchdog: stranded journal write failed: {error}");
        }
    }
}

/// One registry row as the roster prints it: the route it runs and whether it lives.
#[derive(Deserialize, Default)]
struct RosterRow {
    session_id: Option<String>,
    harness_session_id: Option<String>,
    provider: Option<String>,
    observed_model: Option<ObservedModel>,
    requested_model: Option<String>,
    model: Option<String>,
    liveness: Option<String>,
    status: Option<String>,
    spawned_by_session: Option<String>,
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

/// What the roster says about one row.
struct View {
    route: Option<String>,
    alive: bool,
    /// The transcript has stopped moving: a turn boundary, not mid-turn.
    idle: bool,
    lead: Option<String>,
}

/// The route a row was spawned on. The recorded request wins, because the
/// observed model drops the context suffix (`glm-5.3-flash` for a
/// `glm-5.3-flash[1m]` spawn). The observed model is the fallback, and a glm
/// model with no suffix takes the fleet's `[1m]` spawn form. The vendor comes
/// from the model family: the roster's provider field alone has read
/// `anthropic` for a glm row.
fn route_of(provider: Option<&str>, recorded: Option<&str>, observed: &str) -> String {
    let model = recorded.filter(|m| !m.is_empty()).unwrap_or(observed);
    let vendor = if model.starts_with("glm") {
        "zai"
    } else if model.starts_with("claude") {
        "anthropic"
    } else {
        provider.unwrap_or("anthropic")
    };
    if vendor == "zai" && !model.contains('[') {
        format!("{vendor}/{model}[1m]")
    } else {
        format!("{vendor}/{model}")
    }
}

fn roster(cwd: &str) -> BTreeMap<String, View> {
    let mut out = BTreeMap::new();
    let Some(output) = run_fno_bounded(&["agents", "list", "--json"], cwd, LIST_TIMEOUT_S) else {
        return out;
    };
    let Ok(roster) = serde_json::from_slice::<Roster>(&output.stdout) else {
        return out;
    };
    for row in roster.agents {
        let recorded = row.requested_model.or(row.model);
        let route = row
            .observed_model
            .and_then(|m| m.model)
            .map(|model| route_of(row.provider.as_deref(), recorded.as_deref(), &model));
        let alive = row.liveness.as_deref() == Some("alive");
        let idle = row.status.as_deref() == Some("quiet");
        for id in [row.session_id, row.harness_session_id]
            .into_iter()
            .flatten()
        {
            out.insert(
                id,
                View {
                    route: route.clone(),
                    alive,
                    idle,
                    lead: row.spawned_by_session.clone(),
                },
            );
        }
    }
    out
}

/// The route a row runs now and the lead that spawned it, read before the
/// reroute restamps the row.
pub(crate) fn current_view(row_id: &str, cwd: &str) -> (Option<String>, Option<String>) {
    roster(cwd)
        .remove(row_id)
        .map_or((None, None), |v| (v.route, v.lead))
}

/// Whether the provider window that capped this row has already reset.
pub(crate) fn window_passed(capped_epoch: f64, now_s: f64) -> bool {
    now_s >= capped_epoch + RETURN_AFTER_S
}

/// Tell the lead a worker moved, so the move is never silent.
pub(crate) fn mail_lead(lead: &str, cwd: &str, body: &str) {
    let _ = run_fno_bounded(
        &[
            "mail",
            "send",
            "--from-name",
            "fno/watchdog",
            "--",
            lead,
            body,
        ],
        cwd,
        LIST_TIMEOUT_S,
    );
}

pub(crate) fn record(row_id: &str, origin_route: String, capped_epoch: f64) {
    update(|journal| {
        journal.insert(
            row_id.to_string(),
            Entry {
                origin_route,
                capped_epoch,
            },
        );
    });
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
/// no longer alive is forgotten, never relaunched. A row mid-turn, or a refused
/// resume, stays for the next tick until the entry ages out. Returns the rows
/// moved.
pub(crate) fn return_due(cwd: &str, now_s: f64) -> Vec<String> {
    let journal = load();
    let due = due(&journal, now_s);
    let expired: Vec<String> = journal
        .iter()
        .filter(|(_, e)| now_s >= e.capped_epoch + KEEP_FOR_S)
        .map(|(id, _)| id.clone())
        .collect();
    if due.is_empty() && expired.is_empty() {
        return Vec::new();
    }
    let live = roster(cwd);
    let mut moved = Vec::new();
    let mut forget = expired;
    for (row_id, entry) in due {
        let Some(view) = live.get(&row_id) else {
            forget.push(row_id);
            continue;
        };
        if !view.alive {
            forget.push(row_id);
            continue;
        }
        if !view.idle {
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
            forget.push(row_id.clone());
            moved.push(row_id);
        }
    }
    if !forget.is_empty() {
        update(|journal| {
            for id in &forget {
                journal.remove(id);
            }
        });
    }
    moved
}
