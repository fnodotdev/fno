use super::*;
use crate::event_store::{query_events, EventQuery};
use serde_json::json;
use std::path::PathBuf;

fn temp_events_path(tag: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!(
        "fno-agent-events-test-{}-{}-{}.jsonl",
        tag,
        std::process::id(),
        // nanos for uniqueness across same-pid tests
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    p
}

fn committed_lines(path: &Path) -> Vec<Value> {
    let rows = query_events(
        path,
        &EventQuery {
            include_rejected: true,
            ..Default::default()
        },
    )
    .unwrap_or_default();
    rows.iter()
        .filter_map(|r| serde_json::from_str::<Value>(&r.line).ok())
        .collect()
}

#[test]
fn oversized_payload_becomes_meta_event_not_silence() {
    let path = temp_events_path("oversize");
    let em = EventEmitter::new(&path, "daemon");
    let huge = "x".repeat(crate::events_limits::max_data_bytes() + 1);
    em.emit("agent_spawned", &json!({"blob": huge})).unwrap();

    let lines = committed_lines(&path);
    assert_eq!(lines.len(), 1, "exactly one line: the meta-event");
    let l = &lines[0];
    assert_eq!(l["type"], "event_payload_too_large");
    assert_eq!(l["data"]["intended_kind"], "agent_spawned");
    assert!(l["data"]["size"].as_u64().unwrap() > crate::events_limits::max_data_bytes() as u64);
}

#[test]
fn ephemeral_kind_is_stored_with_its_class_no_sibling() {
    let path = temp_events_path("ephemeral");
    let em = EventEmitter::new(&path, "daemon");
    em.emit("mux_pane_counters", &json!({"session": "s1", "panes": []}))
        .unwrap();

    let rows = query_events(&path, &EventQuery::default()).unwrap();
    assert_eq!(rows.len(), 1, "the gauge is stored");
    assert_eq!(rows[0].retention_class, "ephemeral");
    assert!(
        !PathBuf::from(format!(
            "{}{}",
            path.display(),
            crate::event_store::EPHEMERAL_SUFFIX
        ))
        .exists(),
        "the sibling journal is never created"
    );
}
