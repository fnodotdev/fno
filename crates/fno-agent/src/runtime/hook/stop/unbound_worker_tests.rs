use super::*;

#[test]
fn a_spawn_bound_worker_gets_a_start_remedy_but_a_visitor_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let registry = dir.path().join("registry.json");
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
    assert!(reason_in(&registry, "worker", dir.path())
        .unwrap()
        .contains("fno do target start node-1234"));
    assert!(reason_in(&registry, "stranger", dir.path()).is_none());
    assert!(reason_in(&registry, "worker", &dir.path().join("elsewhere")).is_none());
    data.entries[0].node_basis = Some("parent".into());
    std::fs::write(&registry, serde_json::to_vec(&data).unwrap()).unwrap();
    assert!(reason_in(&registry, "worker", dir.path()).is_none());
    std::fs::write(&registry, "broken").unwrap();
    assert!(reason_in(&registry, "worker", dir.path()).is_none());
}
