use super::*;
use crate::receipt::ReapReceipt;

fn receipt(sid: &str, name: &str, reaped_at: &str) -> (PathBuf, ReapReceipt) {
    (
        PathBuf::from(format!("/tmp/reap-{name}.json")),
        ReapReceipt {
            row_name: name.into(),
            short_id: "d145".into(),
            harness: "claude".into(),
            harness_session_id: sid.into(),
            cwd: "/tmp/wt".into(),
            log_path: None,
            created_at: "2026-09-04T10:00:00Z".into(),
            reaped_at: reaped_at.into(),
            resume: format!("claude --resume {sid}"),
            ledger: Some(serde_json::json!({"graph_node_id": "x-aaaa"})),
            removed_by: "gc-sweep".into(),
            removal_trigger: "unattended".into(),
            retire_rule: None,
            schema_version: Some(2),
            identity: None,
            native_locator: None,
            model_provenance: None,
            resume_argv: Vec::new(),
            effects: Vec::new(),
            assignment: None,
            details_expired_at: None,
            writer_build: None,
            retirement_contract: None,
        },
    )
}

fn lines(parts: &[&str]) -> String {
    parts.join("\n")
}

/// AC1: the jolly-finch shape. A never-bound teamed row, removed by the
/// spawn that launched it, its identity never captured.
#[test]
fn a_never_bound_teamed_removal_folds_to_one_removal_with_team_and_reason() {
    let agent = lines(&[
        r#"{"ts":"2026-09-28T16:48:49Z","type":"registry_rows_lost","source":"python","data":{"lost":[{"name":"jolly-finch","harness_session_id":""}],"pid":40417,"verb":"fno agent spawn --substrate pane --team"}}"#,
        r#"{"ts":"2026-09-28T16:48:49Z","type":"registry_row_removed","source":"python","data":{"harness":"codex","harness_session_id":"","name":"jolly-finch","pid":40417,"reason":"row 'jolly-finch': missing harness session identity","receipt_staged":false,"remover":"fno","short_id":""}}"#,
    ]);
    let global = lines(&[
        r#"{"ts":"2026-09-28T16:45:58Z","type":"agent_promoted","source":"python","data":{"grantor":"49a80492","level":2,"name":"jolly-finch","scope":"x-eeee,x-4444","vacated_scope":null}}"#,
        r#"{"ts":"2026-09-28T16:45:58Z","type":"agent_session_id_uncaptured","source":"python","data":{"harness":"codex","name":"jolly-finch","reason":"no unique codex rollout for this cwd after spawn"}}"#,
    ]);
    let out = fold(&[], &agent, &global);
    assert_eq!(out.len(), 1, "{out:?}");
    let r = &out[0];
    assert_eq!(r.name, "jolly-finch");
    assert_eq!(r.session_id, None, "never bound: no session id");
    assert_eq!(r.removed_by, "fno");
    assert_eq!(
        r.command.as_deref(),
        Some("fno agent spawn --substrate pane --team")
    );
    assert_eq!(
        r.reason.as_deref(),
        Some("no unique codex rollout for this cwd after spawn")
    );
    assert_eq!(r.team.as_deref(), Some("Lead of x-eeee,x-4444"));
    assert_eq!(r.resume, None, "no receipt, no resume line");
}

/// AC2 first half: a receipt and its event fold to exactly ONE removal,
/// taken from the receipt, carrying the event's basis as the reason.
#[test]
fn a_receipted_removal_folds_once_with_the_event_basis_as_reason() {
    let (path, r) = receipt(
        "11111111-2222-3333-4444-555555555555",
        "warden",
        "2026-09-25T16:19:49Z",
    );
    let agent = lines(&[
        r#"{"ts":"2026-09-25T16:19:48Z","type":"registry_row_removed","source":"daemon","data":{"session_id":"11111111-2222-3333-4444-555555555555"}}"#,
        r#"{"ts":"2026-09-25T16:19:49Z","type":"agent_row_reaped","source":"daemon","data":{"harness_session_id":"11111111-2222-3333-4444-555555555555","basis":"every named node done: x-node"}}"#,
    ]);
    let out = fold(std::slice::from_ref(&(path, r)), &agent, "");
    assert_eq!(out.len(), 1, "the receipt wins, the event is its cause");
    let out = &out[0];
    assert_eq!(out.cause.as_deref(), Some("agent_row_reaped"));
    assert_eq!(out.reason.as_deref(), Some("every named node done: x-node"));
    assert!(out.receipt.is_some());
    assert_eq!(
        out.resume.as_deref(),
        Some("claude --resume 11111111-2222-3333-4444-555555555555")
    );
}

/// AC2 second half: an unreadable agents store degrades to the receipt
/// rows plus one note naming the store, never a failure.
#[test]
fn an_unreadable_agents_store_yields_receipt_rows_and_a_note() {
    let temp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(temp.path().join("agents"));
    let receipts = home.root().join("reap-receipts");
    std::fs::create_dir_all(&receipts).unwrap();
    let (path, r) = receipt(
        "11111111-2222-3333-4444-555555555555",
        "warden",
        "2026-09-25T16:19:49Z",
    );
    std::fs::write(
        receipts.join("claude-11111111.json"),
        serde_json::to_string(&r).unwrap(),
    )
    .unwrap();
    // Corrupt the sqlite store the journal read opens.
    std::fs::write(home.events_jsonl().with_file_name("events.db"), b"not a db").unwrap();
    let (out, notes) = read(&home, None);
    assert_eq!(out.len(), 1, "the receipt still folds");
    assert_eq!(out[0].name, "warden");
    assert!(
        notes.iter().any(|n| n.contains("event store skipped")),
        "notes were {notes:?}"
    );
    let _ = path;
}
