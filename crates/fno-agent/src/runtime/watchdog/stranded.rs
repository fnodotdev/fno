//! The round trip of a stranded reroute: remember the route a row left, and put
//! it back once the provider's five-hour window has passed.

use super::apply::{run_fno_bounded, STRANDED_ROUTE};
use super::restart::{Kind, Want};
use super::STRANDED_AFTER_S;
use crate::accounts::state::{lock, write_atomic, LOCK_TIMEOUT};
use crate::backlog::worked::FleetRow;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// The provider cap window a stranded 429 waits out before the row goes home.
const RETURN_AFTER_S: f64 = 5.0 * 3600.0;
/// An entry this old is dropped: the row is gone or finished, not coming back.
const KEEP_FOR_S: f64 = 24.0 * 3600.0;
const LIST_TIMEOUT_S: u64 = 20;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct Entry {
    pub(crate) origin_route: String,
    pub(crate) capped_epoch: f64,
}

pub(crate) type Journal = BTreeMap<String, Entry>;

fn journal_path() -> PathBuf {
    recovery_file("stranded-reroutes.json")
}

pub(crate) fn recovery_file(name: &str) -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let state = crate::agents_config::state_dir(&cwd).unwrap_or_else(|| PathBuf::from(".fno"));
    crate::state_layout::place_in(&state, "recovery", name)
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

/// One registry row as the roster prints it.
#[derive(Deserialize, Default)]
struct RosterRow {
    session_id: Option<String>,
    harness_session_id: Option<String>,
    provider: Option<String>,
    observed_model: Option<ObservedModel>,
    requested_model: Option<String>,
    model: Option<String>,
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

/// The route a row was spawned on. The recorded request wins, because the
/// observed model drops the context suffix (`glm-5.3-flash` for a
/// `glm-5.3-flash[1m]` spawn). The observed model is the fallback, and a glm
/// model with no suffix takes the fleet's `[1m]` spawn form. The vendor comes
/// from the model family: the roster's provider field alone has read
/// `anthropic` for a glm row.
fn route_of(provider: Option<&str>, model: &str) -> String {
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

/// The route each row runs now, read before a reroute restamps it. None when the
/// list cannot be read.
pub(crate) fn routes(cwd: &str) -> Option<BTreeMap<String, String>> {
    let output = run_fno_bounded(&["agent", "session", "list", "--json"], cwd, LIST_TIMEOUT_S)?;
    let roster: Roster = serde_json::from_slice(&output.stdout).ok()?;
    let mut out = BTreeMap::new();
    for row in roster.agents {
        let observed = row.observed_model.and_then(|m| m.model);
        let Some(model) = row
            .requested_model
            .or(row.model)
            .filter(|m| !m.is_empty())
            .or(observed)
        else {
            continue;
        };
        let route = route_of(row.provider.as_deref(), &model);
        for id in [row.session_id, row.harness_session_id]
            .into_iter()
            .flatten()
        {
            out.insert(id, route.clone());
        }
    }
    Some(out)
}

/// Where a stranded row goes, and the way home it then owes. A row found after
/// the window already reset goes straight back to its own route: moving it to
/// the native lane first would stop the session twice.
pub(crate) fn plan(
    current: Option<&String>,
    capped_epoch: Option<f64>,
    now_s: f64,
) -> (String, Option<Entry>) {
    let origin = current.filter(|route| *route != STRANDED_ROUTE).cloned();
    match (origin, capped_epoch) {
        (Some(origin), Some(epoch)) if window_passed(epoch, now_s) => (origin, None),
        (Some(origin_route), Some(capped_epoch)) => (
            STRANDED_ROUTE.to_string(),
            Some(Entry {
                origin_route,
                capped_epoch,
            }),
        ),
        _ => (STRANDED_ROUTE.to_string(), None),
    }
}

/// Whether the provider window that capped this row has already reset.
fn window_passed(capped_epoch: f64, now_s: f64) -> bool {
    now_s >= capped_epoch + RETURN_AFTER_S
}

/// Tell the lead a worker moved, so the move is never silent.
pub(crate) fn mail_lead(lead: &str, cwd: &str, body: &str) {
    let _ = run_fno_bounded(&lead_note_args(lead, body), cwd, LIST_TIMEOUT_S);
}

pub(super) fn lead_note_args<'a>(lead: &'a str, body: &'a str) -> [&'a str; 9] {
    [
        "mail",
        "send",
        "--from-name",
        "fno/watchdog",
        "--origin",
        "scheduler",
        "--",
        lead,
        body,
    ]
}

/// A reroute landed: remember the way home, and tell the lead.
pub(crate) fn moved(row_id: &str, name: &str, cwd: &str, entry: Entry) {
    let body = format!(
        "{name} hit a provider 429 and sat silent. Moved it to {STRANDED_ROUTE}; it returns to {} after the window.",
        entry.origin_route
    );
    update(|journal| {
        journal.insert(row_id.to_string(), entry);
    });
    if let Some(lead) = super::restart::lead_of(row_id) {
        mail_lead(&lead, cwd, &body);
    }
}

pub(crate) fn forget(row_id: &str) {
    update(|journal| {
        journal.remove(row_id);
    });
}

/// The rows whose window has passed, as restarts back to the route they left.
/// A row with no process is forgotten, never relaunched; `alive` is None when
/// the roster could not be read. A row mid-turn stays for a later pass until
/// its entry ages out.
pub(crate) fn return_wants(
    rows: &[FleetRow],
    last_turn: &dyn Fn(&str) -> Option<f64>,
    alive: &dyn Fn(&str) -> Option<bool>,
    now_s: f64,
) -> Vec<Want> {
    let mut wants = Vec::new();
    for (session, entry) in load() {
        if !window_passed(entry.capped_epoch, now_s) {
            continue;
        }
        let kept = now_s < entry.capped_epoch + KEEP_FOR_S;
        // An unread roster is no answer, never a dead session.
        let Some(alive) = alive(&session) else {
            continue;
        };
        if !alive || !kept {
            forget(&session);
            continue;
        }
        let Some(row) = rows.iter().find(|row| row.row_id == session) else {
            continue;
        };
        let last_turn = last_turn(&session);
        if !last_turn.is_some_and(|epoch| now_s - epoch >= STRANDED_AFTER_S) {
            continue;
        }
        wants.push(Want {
            kind: Kind::Return,
            session,
            name: row.name.clone(),
            cwd: row.cwd.clone(),
            route: Some(entry.origin_route),
            home: None,
            last_turn,
            host: None,
        });
    }
    wants
}
