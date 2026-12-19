use super::*;

#[test]
fn apply_fills_gaps_and_never_overwrites() {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    crate::graph_store::seed_rows(
            &graph,
            &[json!({
                "id": "x-f", "slug": "f", "type": "feature", "title": "f",
                "status": "idea", "priority": "p2",
                "sessions": [{"phase": "think", "harness": "claude", "session_id": "s", "ended_at": "2026-09-01T09:00:00Z"}]
            })],
        )
        .unwrap();
    let store = Store::new(&graph);
    let fill = SessionFill {
        phase: "think".into(),
        harness: "claude".into(),
        session_id: "s".into(),
        started_at: Some("2026-09-01T08:00:00Z".into()),
        ended_at: Some("2026-09-01T10:00:00Z".into()),
        ended_by: "transcript".into(),
    };
    let fills = [("x-f".to_string(), fill)];
    assert_eq!(api::session_backfill(&store, &fills).unwrap(), 1);
    let row = api::rows(&store).unwrap().remove(0);
    assert_eq!(
        row["sessions"][0]["started_at"],
        json!("2026-09-01T08:00:00Z")
    );
    assert_eq!(
        row["sessions"][0]["ended_at"],
        json!("2026-09-01T09:00:00Z")
    );
    assert_eq!(
        api::session_backfill(&store, &fills).unwrap(),
        0,
        "idempotent"
    );
}
