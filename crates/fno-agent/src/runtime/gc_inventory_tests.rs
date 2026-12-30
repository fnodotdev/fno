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
    // An open tab shows the row whose pane it holds, on that server only.
    std::fs::write(
        root.path().join("mux/squads.json"),
        r#"{"squads":[{"tab_trees":[{"tree":{"slot":"p1"},"slots":[{"name":"p1","binding":"shell","pane_id":14}]}]}]}"#,
    )
    .unwrap();
    let seats = PortalSeats::read(&home);
    let mut tabbed = entry("tabbed", "claude", "sid-tab");
    tabbed.mux = Some(crate::state::MuxRef {
        session: "main".into(),
        pane_id: 14,
    });
    assert!(seats.shows(&tabbed));
    tabbed.mux = Some(crate::state::MuxRef {
        session: "work".into(),
        pane_id: 14,
    });
    assert!(!seats.shows(&tabbed));
    // A hook or screen report of an open prompt, however old; a chat question is not one.
    assert!(!open_prompt(&tabbed));
    let blocked = |reason: &str| {
        Some(crate::state::InsideLegReport {
            state: crate::state::InsideLegState::Blocked,
            seq: 1,
            reason: Some(reason.to_string()),
            received_at: "2020-01-01T00:00:00Z".to_string(),
            ttl_ms: Some(1),
            posture: None,
        })
    };
    tabbed.inside_leg = blocked("permission: Bash");
    assert!(open_prompt(&tabbed));
    tabbed.inside_leg = blocked("waiting on the user: which one?");
    assert!(!open_prompt(&tabbed));
}
