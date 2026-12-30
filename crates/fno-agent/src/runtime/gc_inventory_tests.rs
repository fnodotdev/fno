use super::*;

fn entry(name: &str, harness: &str, sid: &str) -> state::RegistryEntry {
    serde_json::from_str(&format!(
            r#"{{"name":"{name}","short_id":"{name}","harness":"{harness}","harness_session_id":"{sid}","cwd":"/tmp/x","created_at":"2026-09-01T00:00:00Z","status":"live"}}"#
        ))
        .unwrap()
}

fn home_with(entries: &[state::RegistryEntry]) -> AgentsHome {
    let dir = std::env::temp_dir().join(format!(
        "fno-gc-inv-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let home = AgentsHome::at(dir);
    home.ensure_root().unwrap();
    state::update_registry(&home.registry_json(), |r| {
        r.entries.extend(entries.iter().cloned())
    })
    .unwrap();
    home
}

fn silent_readers() -> SourceReaders {
    SourceReaders {
        claude_listing: Box::new(|| Ok(Vec::new())),
        mux_members: Box::new(|| Ok(Vec::new())),
        claude_store: Box::new(|| Ok(BTreeMap::new())),
        codex_store: Box::new(|| Ok(BTreeMap::new())),
    }
}

#[test]
fn inventory_keys_join_by_normalized_session_id_across_sources() {
    let home = home_with(&[entry("w1", "claude", "UUID-1234")]);
    let mut readers = silent_readers();
    readers.claude_listing = Box::new(|| Ok(vec![("uuid-1234".to_string(), None)]));
    readers.mux_members = Box::new(|| Ok(vec![("claude".to_string(), "UUID-1234".to_string())]));
    let inv = census_with(&home, readers);
    assert_eq!(inv.sessions.len(), 1, "{:?}", inv.sessions);
    let s = &inv.sessions[0];
    assert_eq!(s.sources.len(), 3, "{:?}", s.sources);
    assert_eq!(s.registry_name.as_deref(), Some("w1"));
    assert!(inv.incomplete.is_empty());
}

#[test]
fn a_failed_source_read_is_reported_and_never_reads_as_empty() {
    // AC1-EDGE: an unreadable native listing lands in `incomplete`; the
    // census never presents the remaining sources as the whole world.
    let home = home_with(&[entry(
        "w1",
        "claude",
        "aaaaaaaa-1111-2222-3333-444444444444",
    )]);
    let mut readers = silent_readers();
    readers.claude_listing = Box::new(|| Err("claude listing failed".into()));
    let inv = census_with(&home, readers);
    assert_eq!(inv.incomplete.len(), 1);
    assert_eq!(inv.incomplete[0].0, "native-listing");
    assert!(inv
        .sessions
        .iter()
        .any(|s| s.registry_name == Some("w1".into())));
}

#[test]
fn portal_seats_read_from_the_squad_store_name_the_shown_row() {
    let root = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(root.path().join("agents"));
    let shown = entry("reviewer", "codex", "sid-shown");
    let other = entry("other", "codex", "sid-other");
    assert!(!PortalSeats::read(&home).shows(&shown));
    // A named server's store.
    std::fs::create_dir_all(root.path().join("mux")).unwrap();
    std::fs::write(
        root.path().join("mux/squads.work.json"),
        r#"{"squads":[{"tab_trees":[{"tree":{"slot":"portal0"},"slots":[{"name":"portal0","binding":"shell","portal":{"index":0,"row":"sid-shown","session_id":"sid-shown"}}]}]}]}"#,
    )
    .unwrap();
    let seats = PortalSeats::read(&home);
    assert!(seats.shows(&shown));
    assert!(!seats.shows(&other));
}
