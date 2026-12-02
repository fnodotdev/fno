//! The close-evidence rule. A write that sets `completed_at` on an
//! existing open row must leave that row a finish-line record: a PR ref,
//! a completion note, an artifact link or a retired stamp. The check runs
//! at both publication seams beside the cap invariants, so a bare close
//! on a node that shipped nothing reads as the refusal it is instead of a
//! done line on the board. Keyed on `completed_at`, never on the derived
//! status: the recompute rolls a container to `status: done` with no
//! `completed_at` when its children finish, and that roll is not a close.

use crate::backlog::row_facts::RowFacts;
use serde_json::Value;

/// Does this row carry a PR ref a human could open? Moved from the backlog
/// drain, where it answered "is this node shipped"; here it answers "is
/// this close evidenced". A `pr_number` counts even without a URL: the CLI
/// derives the URL from it on read. An empty `pr_url` is not evidence of a
/// ship.
pub(crate) fn has_pr_ref(row: &Value) -> bool {
    if row.get("pr_number").and_then(|n| n.as_u64()).is_some() {
        return true;
    }
    if row
        .get("pr_url")
        .and_then(|u| u.as_str())
        .is_some_and(|u| !u.trim().is_empty())
    {
        return true;
    }
    row.get("additional_prs")
        .and_then(|a| a.as_array())
        .is_some_and(|a| !a.is_empty())
}

fn nonempty_text(row: &Value, field: &str) -> bool {
    row.get(field)
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
}

fn has_evidence(row: &Value) -> bool {
    if has_pr_ref(row) {
        return true;
    }
    ["completion_note", "artifact_url", "retired"]
        .iter()
        .any(|field| nonempty_text(row, field))
}

fn completed_at_set(row: &Value) -> bool {
    row.get("completed_at")
        .map(|v| !v.is_null())
        .unwrap_or(false)
}

/// Refuse the first row this write closes done while leaving it with no
/// record of why. `pre` is the begin snapshot, `post` the candidate state.
/// A row absent from `pre` was born done (an import or an archive
/// restore), and a row already carrying `completed_at` was closed by an
/// earlier write: neither is a close this write performed, so neither is
/// judged. Already-done rows ride through every later write; only the
/// write that would create the next evidence-less close refuses.
pub fn enforce(pre: &[Value], post: &[Value]) -> Result<(), String> {
    // Borrowed id index over the pre-image, not a per-row find(): every
    // graph write reaches this seam, so a per-row scan is quadratic over
    // the whole graph.
    let pre_by_id = crate::graph_store::index_by_id(pre);
    for row in post {
        let (Some(id), true) = (RowFacts::id_of(row), row.is_object()) else {
            continue;
        };
        if !completed_at_set(row) || has_evidence(row) {
            continue;
        }
        let Some(before) = pre_by_id.get(id).copied() else {
            continue;
        };
        if completed_at_set(before) {
            continue;
        }
        return Err(format!(
            "refused: {id} would close done with no record of why. It carries no \
             pr_number, pr_url or additional_prs, no completion_note and no \
             artifact_url. Nothing was written. Close it with one of: \
             fno backlog done {id} --pr-number <n>, --note \"<why it is done>\", \
             or --link <artifact url>. To stamp the note before a bare close, use \
             the native door: fno-agent backlog update {id} completion_note+=\"<why>\"."
        ));
    }
    Ok(())
}

#[cfg(test)]
#[path = "done_evidence_tests.rs"]
mod tests;
