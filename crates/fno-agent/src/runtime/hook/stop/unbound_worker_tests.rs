use super::*;

#[test]
fn a_spawn_bound_worker_gets_a_start_remedy_but_a_visitor_does_not() {
    let _root = crate::paths::DeclaredRoot::declare("unbound-worker");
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
    let reason = |session, cwd: &Path| reason_in(&registry, session, cwd, &graph, Some(&claims));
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
    crate::registry_store::replace_document(&registry, serde_json::to_value(&data).unwrap());
    assert!(reason("worker", dir.path())
        .unwrap()
        .contains("fno do target start node-1234"));
    assert!(reason("stranger", dir.path()).is_none());
    assert!(reason("worker", &dir.path().join("elsewhere")).is_none());
    let manifest = crate::state_path::resolve("target-state", dir.path()).unwrap();
    std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    std::fs::write(&manifest, "harness_session_id: replacement\n").unwrap();
    assert!(reason("worker", dir.path()).is_none());
    std::fs::remove_file(manifest).unwrap();
    seed("done");
    assert!(reason("worker", dir.path()).is_none());
    seed("in_progress");
    let outcome = crate::claims::acquire(
        "node:node-1234",
        "target-session:replacement",
        crate::claims::AcquireOpts {
            root: Some(claims.clone()),
            events_dir: Some(dir.path().to_path_buf()),
            pid_unavailable: true,
            ttl_ms: Some(900_000),
            ..Default::default()
        },
    );
    assert!(
        matches!(outcome, crate::claims::AcquireOutcome::Acquired(_)),
        "{outcome:?}"
    );
    assert!(reason("worker", dir.path()).is_none());
    crate::claims::release(
        "node:node-1234",
        "target-session:replacement",
        Some(&claims),
        Some(dir.path()),
    )
    .unwrap();
    assert!(reason("worker", dir.path()).is_some());
    for (seed, remedy) in [
        (Some("/fno:blueprint node-1234"), false),
        (Some("$fno:think node-1234"), false),
        (Some("/fno:review node-1234"), false),
        (Some("/fno:target node-1234"), true),
        (None, true),
    ] {
        if let Some(row) = data.entries.first_mut() {
            row.spawn_payload = seed.map(str::to_owned);
        }
        crate::registry_store::replace_document(&registry, serde_json::to_value(&data).unwrap());
        assert_eq!(reason("worker", dir.path()).is_some(), remedy, "{seed:?}");
    }
    // A node the session's own text or folder named is only a mention.
    for (basis, seed, remedy) in [
        ("first-turn", "What does task node-1234 say?", false),
        ("first-turn", "Tidy the README, not node-1234.", false),
        ("first-turn", "$fno:target node-1234", true),
        ("first-turn", "/fno:target node-9999", false),
        ("worktree", "What is this folder?", false),
    ] {
        if let Some(row) = data.entries.first_mut() {
            row.node_basis = Some(basis.into());
            row.spawn_payload = Some(seed.into());
        }
        crate::registry_store::replace_document(&registry, serde_json::to_value(&data).unwrap());
        assert_eq!(
            reason("worker", dir.path()).is_some(),
            remedy,
            "{basis} {seed}"
        );
    }
    if let Some(row) = data.entries.first_mut() {
        row.node_basis = Some("parent".into());
    }
    crate::registry_store::replace_document(&registry, serde_json::to_value(&data).unwrap());
    assert!(reason("worker", dir.path()).is_none());
    let broken = dir.path().join("broken.json");
    std::fs::write(&broken, "broken").unwrap();
    assert!(reason_in(&broken, "worker", dir.path(), &graph, Some(&claims)).is_none());
}
