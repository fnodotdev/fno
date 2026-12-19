use super::*;

#[test]
fn plan_key_scopes_by_last_two_segments() {
    assert_eq!(
        gate_plan_key("/a/plans/p.md", Some("widget")),
        Some("widget::plans/p.md".to_string())
    );
    assert_eq!(
        gate_plan_key("/a/plans/p.md#group-g2", Some("widget")),
        Some("widget::plans/p.md".to_string())
    );
    assert_eq!(gate_plan_key("p.md", None), Some("::p.md".to_string()));
    assert_eq!(gate_plan_key("", Some("w")), None);
}

#[test]
fn the_ledger_version_moves_on_a_run_row_and_on_no_other_event() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("events.jsonl");
    let store = crate::event_store::store_path(&journal);
    let run = |id: &str| json!({"type": "plan", "session_id": id, "project": "widget"});
    crate::loopcheck::seed_run_rows(&journal, &[run("s-1")]);
    let first = runs_stamp(&store).expect("a store has a version");
    let checkin = json!({"ts": "2026-12-01T00:00:00Z", "type": "lead_checkin", "source": "loop",
                         "data": {"scope": "x-aaaa", "change": "noise"}});
    crate::event_store::append_envelope(&journal, &checkin.to_string(), None).unwrap();
    assert_eq!(runs_stamp(&store), Some(first));
    crate::loopcheck::seed_run_rows(&journal, &[run("s-1"), run("s-2")]);
    assert_ne!(runs_stamp(&store), Some(first));
}
