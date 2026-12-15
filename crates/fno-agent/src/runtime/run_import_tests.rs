use super::*;
use serde_json::json;
use tempfile::TempDir;

/// One carrier row for `session`, appended through the judge so the
/// fixture matches what the deployed finalize writes.
fn append_carrier(journal: &Path, session: &str, started: &str) {
    let event = json!({
        "ts": "2026-10-30T12:00:00Z",
        "type": "run_recorded",
        "source": "target",
        "data": {"run": {
            "type": "execution",
            "fno_id": session,
            "session_id": session,
            "started": started,
            "cost_usd": 0.5,
        }},
    });
    append_envelope(journal, &event.to_string(), None).unwrap();
}

fn write_ledger(path: &Path, entries: Value) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, json!({"entries": entries}).to_string()).unwrap();
}

fn stored(journal: &Path, kind: &str) -> Vec<Value> {
    query_events(journal, &EventQuery::of_types(&[kind]))
        .unwrap()
        .iter()
        .filter_map(|row| serde_json::from_str::<Value>(&row.line).ok())
        .collect()
}

#[test]
fn refuses_until_a_carrier_row_exists() {
    let root = TempDir::new().unwrap();
    let out = ledger_history_import(root.path(), "2026-10-30T20:30:00Z", true);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].0, "run-history");
    let Status::Refused(reason) = &out[0].1 else {
        panic!("expected a refusal, got {:?}", out[0].1);
    };
    assert!(reason.contains("carrier"), "reason: {reason}");
    // The twin: a root that already holds the marker imports nothing and
    // parks the file it still holds.
    append_carrier(
        &root.path().join("events.jsonl"),
        "sess-a",
        "2026-10-01T10:00:00Z",
    );
    append_run_event(
        &root.path().join("events.jsonl"),
        "run_history_imported",
        json!({"count": 0, "earliest_started": "2026-10-01T10:00:00Z", "imported_at": "2026-10-30T20:30:00Z"}),
    );
    write_ledger(
        &root.path().join("ledger.json"),
        json!([
            {"session_id": "sess-b", "started": "2026-10-05T10:00:00Z"},
        ]),
    );
    let out = ledger_history_import(root.path(), "2026-10-30T21:00:00Z", true);
    assert_eq!(out, vec![("ledger.json".to_string(), Status::Parked)]);
    assert!(!root.path().join("ledger.json").exists());
    assert!(
        crate::state_layout::backup_dir(root.path(), "2026-10-30T21:00:00Z")
            .join("ledger.json")
            .exists(),
        "the file is parked, never unlinked"
    );
    assert_eq!(
        stored(&root.path().join("events.jsonl"), "run_imported").len(),
        0
    );
    assert!(ledger_history_import(root.path(), "2026-10-30T22:00:00Z", true).is_empty());
}

#[test]
fn imports_uncovered_rows_once() {
    let root = TempDir::new().unwrap();
    let journal = root.path().join("events.jsonl");
    append_carrier(&journal, "sess-a", "2026-10-04T10:00:00Z");
    write_ledger(
        &root.path().join("ledger.json"),
        json!([
            // Covered by the carrier: never imported.
            {"fno_id": "sess-a", "session_id": "sess-a", "started": "2026-10-04T10:00:00Z"},
            // A plain uncovered row: imported under session_id.
            {"session_id": "sess-b", "started": "2026-10-05T10:00:00Z"},
            // A backstop row: keyed by node and PR, no cost.
            {"graph_node_id": "x-node", "pr_number": 7, "completed": "2026-10-06T11:00:00+00:00", "cost_usd": null},
        ]),
    );
    let out = ledger_history_import(root.path(), "2026-10-30T20:30:00Z", true);
    assert_eq!(
        out,
        vec![
            ("run-history".to_string(), Status::Merged),
            ("ledger.json".to_string(), Status::Parked),
        ]
    );
    let imported = stored(&journal, "run_imported");
    assert_eq!(imported.len(), 2);
    assert_eq!(imported[0]["data"]["run"]["session_id"], json!("sess-b"));
    assert_eq!(imported[1]["data"]["run"]["pr_number"], json!(7));
    let markers = stored(&journal, "run_history_imported");
    assert_eq!(markers.len(), 1);
    assert_eq!(markers[0]["data"]["count"], json!(2));
    assert_eq!(
        markers[0]["data"]["earliest_started"],
        json!("2026-10-05T10:00:00Z")
    );
    // The fold answers the carrier plus the two imported rows.
    let runs = crate::event_store::runs::query_runs(&journal, &Default::default()).unwrap();
    assert_eq!(runs.len(), 3);
    // The second pass emits nothing.
    assert!(ledger_history_import(root.path(), "2026-10-30T21:00:00Z", true).is_empty());
    assert_eq!(stored(&journal, "run_imported").len(), 2);
}

#[test]
fn reads_space_files_and_refuses_a_bad_file_by_name() {
    let root = TempDir::new().unwrap();
    let journal = root.path().join("events.jsonl");
    append_carrier(&journal, "sess-a", "2026-10-01T10:00:00Z");
    write_ledger(
        &root.path().join("ledger.json"),
        json!([{"fno_id": "sess-a", "session_id": "sess-a"}]),
    );
    write_ledger(
        &root
            .path()
            .join("spaces")
            .join("-Users-u-code-one")
            .join("ledger.json"),
        json!([{"session_id": "sess-b", "started": "2026-10-05T10:00:00Z"}]),
    );
    std::fs::create_dir_all(root.path().join("spaces").join("-Users-u-code-two")).unwrap();
    std::fs::write(
        root.path()
            .join("spaces")
            .join("-Users-u-code-two")
            .join("ledger.json"),
        "not json",
    )
    .unwrap();
    let out = ledger_history_import(root.path(), "2026-10-30T20:30:00Z", true);
    // The bad file refuses by its root-relative name; the good rows land.
    assert!(out.iter().any(
        |(name, status)| name == "spaces/-Users-u-code-two/ledger.json"
            && matches!(status, Status::Refused(_))
    ));
    // A refused file blocks the marker: the import retries until the
    // file reads, so no run-history row lands on this pass.
    assert!(out.iter().all(|(name, _)| name != "run-history"));
    // Nothing parks before the marker lands.
    assert!(root.path().join("ledger.json").exists());
    assert_eq!(stored(&journal, "run_imported").len(), 1);
    assert_eq!(
        stored(&journal, "run_imported")[0]["data"]["run"]["session_id"],
        json!("sess-b")
    );
}
