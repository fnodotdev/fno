use super::*;
use serde_json::Value;
use std::fs;

#[test]
fn emit_run_summary_writes_extended_envelope() {
    let tmp = tempfile::tempdir().unwrap();
    let events = tmp.path().join("events.jsonl");
    // pre-seed one started with no matching done -> exposes the gap (AC2-FR).
    fs::write(
            &events,
            "{\"ts\":\"2026-01-01T00:00:00Z\",\"type\":\"task_started\",\"source\":\"target\",\"run\":\"R9\",\"data\":{}}\n",
        )
        .unwrap();
    emit_run_summary(
        &events,
        &events,
        "R9",
        Some("prj-0001"),
        true,
        "DonePRGreen",
        None,
    );
    let rows = crate::event_store::query_events(
        &events,
        &crate::event_store::EventQuery {
            types: vec!["run_summary".to_string()],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(rows.len(), 1, "one committed run_summary");
    let last: Value = serde_json::from_str(&rows[0].line).unwrap();
    assert_eq!(last["type"], "run_summary");
    assert_eq!(last["v"], 1);
    assert_eq!(last["run"], "R9");
    assert_eq!(last["node"], "prj-0001");
    assert_eq!(last["outcome"], "SUCCESS");
    assert_eq!(last["data"]["tasks_started"], 1);
    assert_eq!(last["data"]["tasks_done"], 0);
    assert_eq!(last["data"]["termination_reason"], "DonePRGreen");
}
