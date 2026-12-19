use super::*;
use serde_json::json;

fn node(id: &str, extra: Value, sessions: Value) -> Value {
    let mut row = json!({"id": id, "title": id, "status": "done", "sessions": sessions});
    for (key, value) in extra.as_object().unwrap() {
        row[key] = value.clone();
    }
    row
}

#[test]
fn ship_ends_only_on_a_recorded_merge_or_close() {
    let open = json!([{"phase": "ship", "harness": "claude", "session_id": "s", "started_at": "2026-09-01T00:00:00Z"}]);
    let ended = json!([{"phase": "ship", "harness": "claude", "session_id": "s", "ended_at": "2026-09-02T00:00:00Z"}]);
    let entries = vec![
        node(
            "x-m",
            json!({"pr_number": 1, "cwd": "/r", "merge_status": "merged"}),
            open.clone(),
        ),
        node(
            "x-c",
            json!({"pr_number": 2, "cwd": "/r", "merge_status": "closed"}),
            open.clone(),
        ),
        node("x-o", json!({"pr_number": 3, "cwd": "/r"}), open.clone()),
        node(
            "x-e",
            json!({"pr_number": 4, "cwd": "/r", "merge_status": "merged"}),
            ended,
        ),
        node(
            "x-u",
            json!({"pr_number": 5, "cwd": "/r", "merge_status": "merged"}),
            open,
        ),
    ];
    let mut asked = Vec::new();
    let plan = plan_ship_ends(&entries, &mut |cwd, pr, merged| {
        asked.push((cwd.to_string(), pr, merged));
        (pr != 5).then(|| format!("t{pr}"))
    });
    assert_eq!(
        plan,
        vec![
            ("x-m".to_string(), "t1".to_string(), "merge-commit"),
            ("x-c".to_string(), "t2".to_string(), "pr-closed"),
        ]
    );
    // The unmerged node and the ended row cost no lookup.
    assert_eq!(asked.len(), 3);
}

#[test]
fn phase_end_fills_every_open_ship_row_once() {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    crate::graph_store::seed_rows(
            &graph,
            &[json!({
                "id": "x-s", "slug": "s", "type": "feature", "title": "s",
                "status": "idea", "priority": "p2",
                "sessions": [
                    {"phase": "ship", "harness": "claude", "session_id": "a", "started_at": "2026-09-01T00:00:00Z"},
                    {"phase": "ship", "harness": "codex", "session_id": "b", "started_at": "2026-09-01T01:00:00Z"},
                    {"phase": "execute", "harness": "claude", "session_id": "a", "started_at": "2026-09-01T00:00:00Z"}
                ]
            })],
        )
        .unwrap();
    let store = Store::new(&graph);
    let at = "2026-09-02T00:00:00Z";
    assert!(close_ship_rows_at(&store, &[("x-s".into(), at.into())], "merge").is_empty());
    let row = api::rows(&store).unwrap().remove(0);
    assert_eq!(
        stamps(&row),
        vec![
            ("ship", Some("2026-09-01T00:00:00Z"), Some(at)),
            ("ship", Some("2026-09-01T01:00:00Z"), Some(at)),
            ("execute", Some("2026-09-01T00:00:00Z"), None),
        ]
    );
    assert_eq!(row["sessions"][0]["ended_by"], json!("merge"));
    let again = [(
        "x-s".to_string(),
        "2026-09-03T00:00:00Z".to_string(),
        "merge",
    )];
    assert_eq!(api::phase_end(&store, "ship", &again).unwrap(), 0);
}

/// (phase, started_at, ended_at) per session row.
fn stamps(row: &Value) -> Vec<(&str, Option<&str>, Option<&str>)> {
    row["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["phase"].as_str().unwrap(),
                s["started_at"].as_str(),
                s["ended_at"].as_str(),
            )
        })
        .collect()
}

#[test]
fn a_retired_session_leaves_its_think_and_review_rows_with_both_stamps() {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    crate::graph_store::seed_rows(
            &graph,
            &[json!({
                "id": "x-t", "title": "t", "status": "idea", "priority": "p2",
                "sessions": [
                    {"phase": "think", "harness": "claude", "session_id": "gone-1", "started_at": "2026-09-01T00:00:00Z"},
                    {"phase": "review", "harness": "claude", "session_id": "gone-1", "started_at": "2026-09-01T02:00:00Z"},
                    {"phase": "think", "harness": "claude", "session_id": "alive-2", "started_at": "2026-09-01T03:00:00Z"}
                ]
            })],
        )
        .unwrap();
    let store = Store::new(&graph);
    let retired: HashSet<String> = ["gone-1".to_string()].into();
    assert!(close_session_rows(&store, &retired).is_empty());
    let row = api::rows(&store).unwrap().remove(0);
    let rows = stamps(&row);
    for (phase, started, ended) in &rows[..2] {
        assert!(
            started.is_some() && ended.is_some(),
            "{phase} row: {rows:?}"
        );
    }
    assert_eq!(rows[2].2, None, "a live session's row stays open");
    assert_eq!(row["sessions"][0]["ended_by"], json!("reap-sweep"));
}
