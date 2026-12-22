use super::*;

#[test]
fn a_spawn_bound_worker_gets_a_start_remedy_but_a_visitor_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let registry = dir.path().join("registry.json");
    let graph = dir.path().join("graph.json");
    let claims = dir.path().join("claims");
    let seed = |status| {
        crate::backlog::graph_store::seed_rows(
            &graph,
            &[serde_json::json!({"id":"node-1234","status":status})],
        )
        .unwrap()
    };
    seed("in_progress");
    let row = crate::state::RegistryEntry {
        harness_session_id: Some("worker".into()),
        origin: Some("spawn".into()),
        node: Some("node-1234".into()),
        cwd: dir.path().display().to_string(),
        ..Default::default()
    };
    let mut data = crate::state::Registry {
        entries: vec![row],
        ..Default::default()
    };
    std::fs::write(&registry, serde_json::to_vec(&data).unwrap()).unwrap();
    assert!(
        reason_in(&registry, "worker", dir.path(), &graph, Some(&claims))
            .unwrap()
            .contains("fno do target start node-1234")
    );
    assert!(reason_in(&registry, "stranger", dir.path(), &graph, Some(&claims)).is_none());
    assert!(reason_in(
        &registry,
        "worker",
        &dir.path().join("elsewhere"),
        &graph,
        Some(&claims)
    )
    .is_none());
    std::fs::create_dir_all(dir.path().join(".fno")).unwrap();
    let manifest = dir.path().join(".fno/target-state.md");
    std::fs::write(&manifest, "harness_session_id: replacement\n").unwrap();
    assert!(reason_in(&registry, "worker", dir.path(), &graph, Some(&claims)).is_none());
    std::fs::remove_file(manifest).unwrap();
    seed("done");
    assert!(reason_in(&registry, "worker", dir.path(), &graph, Some(&claims)).is_none());
    seed("in_progress");
    let outcome = crate::claims::acquire(
        "node:node-1234",
        "target-session:replacement",
        crate::claims::AcquireOpts {
            root: Some(claims.clone()),
            events_dir: Some(dir.path().to_path_buf()),
            pid_unavailable: true,
            ..Default::default()
        },
    );
    assert!(matches!(
        outcome,
        crate::claims::AcquireOutcome::Acquired(_)
    ));
    assert!(reason_in(&registry, "worker", dir.path(), &graph, Some(&claims)).is_none());
    crate::claims::release(
        "node:node-1234",
        "target-session:replacement",
        Some(&claims),
        Some(dir.path()),
    )
    .unwrap();
    assert!(reason_in(&registry, "worker", dir.path(), &graph, Some(&claims)).is_some());
    data.entries[0].node_basis = Some("parent".into());
    std::fs::write(&registry, serde_json::to_vec(&data).unwrap()).unwrap();
    assert!(reason_in(&registry, "worker", dir.path(), &graph, Some(&claims)).is_none());
    std::fs::write(&registry, "broken").unwrap();
    assert!(reason_in(&registry, "worker", dir.path(), &graph, Some(&claims)).is_none());
}
