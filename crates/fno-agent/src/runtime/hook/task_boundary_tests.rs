use super::*;

#[test]
fn two_task_commits_land_two_starts_and_two_dones() {
    let dir = tempfile::tempdir().unwrap();
    let plan = dir.path().join("plan.md");
    std::fs::write(&plan, "## Changes\n\n### 1. First\n\n### 2. Second\n").unwrap();
    assert_eq!(commit_task("Task 2: Second", &plan).as_deref(), Some("2"));
    assert_eq!(commit_task("Task 9: absent", &plan), None);

    let (events, start) = (
        dir.path().join("events.jsonl"),
        Some("2026-10-28T09:00:00Z"),
    );
    for (task, at) in [("1", "2026-10-28T10:00:00Z"), ("2", "2026-10-28T11:00:00Z")] {
        let commit = ("abc".to_string(), at.to_string());
        for _ in 0..2 {
            emit(&events, ["r1", "x-1", task], &commit, start).unwrap();
        }
    }
    let query = crate::event_store::EventQuery {
        node_id: Some("x-1".into()),
        ..Default::default()
    };
    let rows: Vec<Value> = crate::event_store::query_events(&events, &query)
        .unwrap()
        .iter()
        .map(|r| serde_json::from_str(&r.line).unwrap())
        .collect();
    let of = |t: &str| rows.iter().filter(|v| v["type"] == t).collect::<Vec<_>>();
    assert_eq!((of("task_started").len(), of("task_done").len()), (2, 2));
    assert_eq!(of("task_started")[1]["ts"], "2026-10-28T10:00:00Z");
    // The waves lead reports task 2 again: run_summary still counts two.
    let lead = json!({"ts": "2026-10-28T11:01:00Z", "v": 1, "type": "task_done",
            "source": "target", "run": "r1", "node": "x-1", "task": "2",
            "outcome": "DONE_WITH_CONCERNS", "data": {}});
    crate::claims::append_event_line(&events, &lead, std::time::Duration::from_secs(2)).unwrap();
    let counts = crate::finalize_run_summary::count_run_tasks(&events, "r1");
    assert_eq!(counts, (2, 2, 0));
}
