use super::*;

fn codex_pane_row(name: &str, session: &str, mux_session: &str, pane: u64) -> RegistryEntry {
    let mut e = RegistryEntry {
        name: name.to_string(),
        ..Default::default()
    };
    e.harness = Some("codex".to_string());
    e.harness_session_id = Some(session.to_string());
    e.mux = Some(state::MuxRef {
        session: mux_session.to_string(),
        pane_id: pane,
    });
    e.pid = Some(4242);
    e.pid_start_time = Some(777);
    e.substrate = Some("pane".to_string());
    e.host_mode = Some("interactive".to_string());
    e
}

fn push_row(home: &AgentsHome, row: RegistryEntry) {
    state::update_registry(&home.registry_json(), |r| r.entries.push(row)).unwrap();
}

fn read_row(home: &AgentsHome, session: &str) -> Option<RegistryEntry> {
    state::load_registry(&home.registry_json())
        .unwrap()
        .entries
        .into_iter()
        .find(|e| e.harness_session_id.as_deref() == Some(session))
}

fn loaded_ok(ids: &[&str]) -> impl Fn() -> Result<Vec<String>, &'static str> {
    let ids: Vec<String> = ids.iter().map(|s| s.to_string()).collect();
    move || Ok(ids.clone())
}

fn tmp_home(tag: &str) -> AgentsHome {
    let dir = std::env::temp_dir().join(format!("fno-lane-heal-{tag}-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    AgentsHome::at(dir)
}

#[test]
fn rebind_clears_the_mux_ref_and_stamps_the_thread_lane() {
    let _guard = crate::path_test_guard();
    let home = tmp_home("rebind");
    push_row(&home, codex_pane_row("w1", "sess-1", "main", 2179));
    let absent = |_s: &str, _p: u64| PaneProbe::Absent;
    let v = heal_dead_pane_binding(
        &home,
        "sess-1",
        true,
        &absent,
        &loaded_ok(&["sess-1", "sess-2"]),
    );
    assert_eq!(v.verdict, "rebound-thread");
    let row = read_row(&home, "sess-1").unwrap();
    assert!(row.mux.is_none());
    assert!(row.pid.is_none());
    assert!(row.pid_start_time.is_none());
    assert_eq!(row.substrate.as_deref(), Some("thread"));
    assert_eq!(row.host_mode.as_deref(), Some("interactive"));
    let events =
        crate::event_store::journal_text(&crate::client_commands::trace_events_path(&home), &[]);
    assert!(events.contains("agent_lane_rebound"));
    assert!(events.contains("2179"));
}

#[test]
fn an_unknown_probe_is_fail_closed() {
    let _guard = crate::path_test_guard();
    let home = tmp_home("unknown");
    push_row(&home, codex_pane_row("w1", "sess-1", "main", 2179));
    let unknown = |_s: &str, _p: u64| PaneProbe::Unknown;
    let v = heal_dead_pane_binding(&home, "sess-1", true, &unknown, &loaded_ok(&["sess-1"]));
    assert_eq!(v.verdict, "unmeasurable");
    assert_eq!(v.reason, Some("mux-probe-unknown"));
    assert!(read_row(&home, "sess-1").unwrap().mux.is_some());
}
