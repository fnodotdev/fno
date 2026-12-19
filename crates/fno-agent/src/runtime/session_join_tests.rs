use super::*;

#[test]
fn only_the_asked_sessions_nodes_are_read_and_a_claim_outranks_the_graph() {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.db");
    crate::backlog::open(&graph).unwrap();
    crate::store_conn::open_write(&crate::backlog::database_path(&graph))
        .unwrap()
        .execute_batch(
            "INSERT OR IGNORE INTO harnesses (id) VALUES ('claude');
             INSERT INTO agent_sessions (id) VALUES ('s-live'), ('s-old'), ('s-two');",
        )
        .unwrap();
    let node = |id: &str, pr: i64, sessions: &[&str]| {
        let sessions: Vec<Value> = sessions
            .iter()
            .map(|sid| {
                json!({"phase": "execute", "harness": "claude", "session_id": sid,
                       "started_at": "2026-11-18T02:00:00Z"})
            })
            .collect();
        json!({"id": id, "slug": id, "title": id, "type": "feature", "status": "ready",
               "priority": "p2", "pr_number": pr,
               "pr_url": format!("https://github.com/o/r/pull/{pr}"), "sessions": sessions})
    };
    crate::graph_store::seed_rows(
        &graph,
        &[
            node("x-0009", 1, &["s-live"]),
            node("x-0001", 2, &["s-old", "s-live"]),
            node("x-0002", 3, &["s-old"]),
            node("x-0003", 4, &["s-two"]),
            node("x-0004", 5, &[]),
        ],
    )
    .unwrap();
    let wanted: BTreeSet<String> = ["s-live", "s-two"].map(str::to_string).into();
    assert_eq!(
        session_nodes(&graph, &wanted).unwrap(),
        ["x-0009", "x-0001", "x-0003"]
    );
    let claims = vec![
        ("x-0004", "target-session:S-TWO"),
        ("x-0002", "target-session:s-old"),
        ("x-0002", "lead:s-live"),
    ];
    let map = join(&graph, &wanted, claims);
    assert_eq!(map.len(), 2, "{map:?}");
    let row = |node: &str, pr: i64, basis: &str| json!({"node": node, "pr": pr, "pr_basis": "node", "basis": basis});
    assert_eq!(
        map.get("s-live"),
        Some(&row("x-0009", 1, "graph")),
        "the first node keeps it"
    );
    assert_eq!(map.get("s-two"), Some(&row("x-0004", 5, "claim")));
}
