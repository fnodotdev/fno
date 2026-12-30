//! The install hold: a decision under one subject that stops every unattended
//! `fno update` on this machine.
//!
//! A lead or the user records it with an end. `fno update` reads it once,
//! before it changes anything, so each automatic installer obeys it. A read
//! that fails holds the install too: an unread hold can be a live one.

use serde::Deserialize;
use serde_json::{json, Value};

use crate::backlog::decisions_cli::CoreError;
use crate::decision_index::{node_closure, Expiry, SubjectRows};

pub const SUBJECT: &str = "install-hold";

const HOW: &str = "fno inbox decide install-hold \"<reason>\" --authority role --expiry \
                   date:<RFC 3339>|node:<id> --audience internal --why \"<goal>\"";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reading {
    Clear,
    /// The live hold, in one line.
    Held(String),
    Unreadable(String),
}

/// The decision fields a hold is read through.
#[derive(Default, Deserialize)]
#[serde(default)]
struct HoldRow {
    subject: Option<String>,
    decision_id: Option<String>,
    decision: Option<String>,
    decided_by: Option<String>,
    expiry_ref: Option<Value>,
}

impl HoldRow {
    fn of(row: &Value) -> Self {
        Self::deserialize(row).unwrap_or_default()
    }

    fn line(&self) -> String {
        let end = match self.expiry_ref.as_ref().map(Expiry::deserialize) {
            Some(Ok(Expiry::Date { at })) => format!("until {at}"),
            Some(Ok(Expiry::Node { node_id })) => format!("until {node_id} closes"),
            _ => "with no end".to_string(),
        };
        format!(
            "install hold {} {end}, set by {}: {}",
            self.decision_id.as_deref().unwrap_or("(no id)"),
            self.decided_by.as_deref().unwrap_or("nobody named"),
            self.decision.as_deref().unwrap_or("(no reason)"),
        )
    }
}

/// The hold on this machine now. A machine with no decision store holds none.
pub(crate) fn read() -> Reading {
    if crate::law_match::decision_store_absent() {
        return Reading::Clear;
    }
    let graph = crate::graph_get::default_graph_path();
    if let Some(error) = database_error(&graph) {
        return Reading::Unreadable(error);
    }
    fold(crate::backlog::decisions_cache::at_subjects(&[SUBJECT]))
}

/// What is wrong with a decision database that is there. The store read falls
/// back to the journal and drops a damaged row, both without a word, and the
/// journal can lack the hold.
fn database_error(graph: &std::path::Path) -> Option<String> {
    if !crate::backlog::database_path(graph).exists() {
        return None;
    }
    let connection = match crate::backlog::read_connection(graph) {
        Ok(connection) => connection,
        Err(error) => return Some(format!("the decision database does not open: {error}")),
    };
    match crate::backlog::decisions::read_rows(&connection) {
        Ok((_, 0)) => None,
        Ok((_, damaged)) => Some(damaged_line(damaged)),
        Err(error) => Some(format!("the decision database does not read: {error}")),
    }
}

fn damaged_line(damaged: usize) -> String {
    format!("{damaged} decision row(s) could not be parsed")
}

fn fold(found: Result<SubjectRows, CoreError>) -> Reading {
    match found {
        Err(error) => Reading::Unreadable(error.to_string()),
        Ok(found) => match found.live.rows.first() {
            Some(row) => Reading::Held(HoldRow::of(row).line()),
            // A damaged row can be the hold.
            None if found.live.damaged > 0 => Reading::Unreadable(damaged_line(found.live.damaged)),
            None => Reading::Clear,
        },
    }
}

/// The `source-pin hold` answer `fno update` reads.
pub(crate) fn answer() -> Value {
    match read() {
        Reading::Clear => json!({"state": "clear"}),
        Reading::Held(line) => json!({"state": "held", "line": line}),
        Reading::Unreadable(why) => json!({"state": "unreadable", "line": why}),
    }
}

fn is_hold(subject: &str) -> bool {
    subject.trim().eq_ignore_ascii_case(SUBJECT)
}

/// Why a decision on `subject` cannot be recorded as a hold: the caller is no
/// lead, or it states no end the daemon's read can see. `None` for any other
/// subject.
pub(crate) fn record_refusal(
    subject: &str,
    authority: Option<&str>,
    expiry: Option<&Value>,
) -> Option<String> {
    if !is_hold(subject) {
        return None;
    }
    if !matches!(authority, Some("role" | "operator")) {
        return Some(format!(
            "a lead or the user sets an install hold. A lead runs: {HOW}"
        ));
    }
    match expiry.map(Expiry::deserialize) {
        Some(Ok(Expiry::Date { at })) => chrono::DateTime::parse_from_rfc3339(&at)
            .map_or(true, |end| end <= chrono::Utc::now())
            .then(|| format!("the install hold's end {at} has passed")),
        Some(Ok(Expiry::Node { node_id })) => (!node_is_open(&node_id))
            .then(|| format!("{node_id} is not an open node, so it cannot end an install hold")),
        _ => Some(format!("an install hold needs an end: {HOW}")),
    }
}

/// Why this caller cannot retire `target`: it is an install hold, and the
/// caller is neither a lead nor the user.
pub(crate) fn retire_refusal(
    target: &Value,
    lead_or_user: impl FnOnce() -> bool,
) -> Option<String> {
    let held = HoldRow::of(target).subject.as_deref().is_some_and(is_hold);
    (held && !lead_or_user())
        .then(|| "only a lead or the user lifts an install hold; ask the lead who set it".into())
}

pub(crate) fn node_is_open(id: &str) -> bool {
    let graph = crate::graph_get::default_graph_path();
    crate::graph_store::read_closure_rows(&graph, &[id.to_string()])
        .is_ok_and(|rows| !rows.is_empty() && rows.iter().all(|row| node_closure(row).is_none()))
}

#[cfg(test)]
#[path = "install_hold_tests.rs"]
mod tests;
