#[test]
fn origin_first_fill_writes_once_and_names_the_holder() {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    crate::graph_store::seed_rows(
        &graph,
        &[serde_json::json!({"id": "x-aaaa", "title": "t", "status": "ready"})],
    )
    .unwrap();
    // AC19, first clause: the empty origin takes the appending session.
    let holder = super::first_fill_origin(&graph, "x-aaaa", "claude", "sid-earlier").unwrap();
    assert_eq!(holder, None);
    let rows = crate::graph_store::read_rows(&graph).unwrap();
    let row = rows.iter().find(|r| r["id"] == "x-aaaa").unwrap();
    assert_eq!(row["source_session_id"], "sid-earlier");
    assert_eq!(row["source_harness"], "claude");
    // AC19, second clause: a filled origin is never overwritten; the
    // caller's receipt names the session that holds it.
    let holder = super::first_fill_origin(&graph, "x-aaaa", "codex", "sid-later").unwrap();
    assert_eq!(holder.as_deref(), Some("sid-earlier"));
    let rows = crate::graph_store::read_rows(&graph).unwrap();
    let row = rows.iter().find(|r| r["id"] == "x-aaaa").unwrap();
    assert_eq!(row["source_session_id"], "sid-earlier");
    assert_eq!(row["source_harness"], "claude");
}
