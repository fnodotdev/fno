//! Which of a node's prose fields is the current answer about that node.
//! `details` is the original filing and nothing rewrites it; the newest
//! thread row is the live reading (the feed is the state), with
//! current_state as the legacy fallback; `plan_path` names the document
//! that owns the file list once a plan exists. A reader that sees only the
//! first of those reaches a confident wrong answer.

use serde_json::Value;

pub const READING_KEY: &str = "_reading";

/// The newest feed row carrying prose, by its own time. The list position
/// decides only between equal times: a note that reached the shared backlog
/// late stands after newer ones. Ask rows (`comment`) and their answers
/// (`reply`) are the question thread, not the reading, so only the feed
/// kinds select here.
const FEED_KINDS: [&str; 4] = ["progress", "finding", "ruling", "collision"];
fn newest_thread_row(row: &Value) -> Option<&Value> {
    row.get("progress_notes")
        .and_then(Value::as_array)
        .and_then(|rows| {
            rows.iter()
                .filter(|r| {
                    FEED_KINDS.contains(&r.get("kind").and_then(Value::as_str).unwrap_or(""))
                        && r.get("text")
                            .and_then(Value::as_str)
                            .is_some_and(|t| !t.is_empty())
                })
                .max_by_key(|r| crate::backlog::maintenance_archive::parse_ts(r.pointer("/ts")))
        })
}

/// The one-line precedence marker, or `None` when the row has neither a
/// thread, a current state, nor a plan (an ordinary row's bytes are then
/// unchanged).
pub fn reading_for(row: &Value) -> Option<String> {
    let mut clauses: Vec<String> = Vec::new();
    if let Some(newest) = newest_thread_row(row) {
        clauses.push(format!(
            "the thread's newest row ({}, {}) is the live reading",
            newest.get("kind").and_then(Value::as_str).unwrap_or("note"),
            newest
                .get("ts")
                .and_then(Value::as_str)
                .unwrap_or("unknown"),
        ));
    } else if let Some(view) = crate::backlog::node_state::read_state(row) {
        if !view.body.is_empty() {
            clauses.push(format!(
                "current_state (rev {}, {}) is the live reading",
                view.revision,
                view.updated_at.as_deref().unwrap_or("unknown"),
            ));
        }
    }
    if row
        .get("plan_path")
        .and_then(Value::as_str)
        .is_some_and(|p| !p.is_empty())
    {
        clauses.push("plan_path is authoritative for the file list".to_string());
    }
    if clauses.is_empty() {
        return None;
    }
    if row
        .get("details")
        .and_then(Value::as_str)
        .is_some_and(|d| !d.is_empty())
    {
        clauses.push("details is the original filing and may be stale".to_string());
    }
    Some(clauses.join("; "))
}

/// Insert `READING_KEY` as the FIRST key of every row that has a reading.
/// Read-only callers only: the marker is derived and must never be persisted.
pub fn attach_reading(rows: &mut [Value]) {
    for row in rows.iter_mut() {
        if let (Some(reading), Some(obj)) = (reading_for(row), row.as_object_mut()) {
            obj.shift_insert(0, READING_KEY.to_string(), Value::String(reading));
        }
    }
}

#[cfg(test)]
#[path = "node_reading_tests.rs"]
mod tests;
