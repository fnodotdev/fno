//! Tests for the requeue gate's stored-status read and its reachable-row
//! refusal line.

use super::*;

#[test]
fn stored_status_reads_the_field_every_row_carries() {
    // A raw row (nodes_raw) has no persisted_status, so the gate must read
    // the stored field: a row that only carries status reads its stored
    // word.
    assert_eq!(
        stored_status(&serde_json::json!({"status": "in_progress"})),
        "in_progress"
    );
    // A row with no status field reads empty, the gate's unwrap_or("").
    assert_eq!(stored_status(&serde_json::json!({"id": "x-1"})), "");
}

#[test]
fn requeue_refusal_names_reap_open() {
    // The refusal fills the reap-open line from the row the gate read, so
    // the person closes that exact record, never a guess.
    let line = requeue_reachable_refusal("x-aaaa1111", "claude", "sess-7", "row open 90m");
    assert!(
        line.contains(
            "fno backlog session reap-open x-aaaa1111 --harness claude --session-id sess-7 --phase execute"
        ),
        "the refusal must name the exact reap-open line, got: {line}"
    );
}
