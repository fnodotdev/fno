use super::*;

fn row(short: &str, state: &str, pid: Option<u32>) -> ClaudeAgentRow {
    ClaudeAgentRow::new(short, Some(state)).with_pid(pid)
}

#[test]
fn now_picks_running_turns_and_pane_workers_but_never_the_stopper() {
    let snapshot = ClaudeAgentsSnapshot::known(vec![
        row("aaaa1111", "busy", Some(1)),
        row("bbbb2222", "idle", Some(2)),
        row("cccc3333", "blocked", Some(3)),
        row("dddd4444", "busy", None),
        row("eeee5555", "busy", Some(5)),
    ]);
    let own = "eeee5555-0000-0000-0000-000000000000";
    let skip = vec![own.to_string()];
    let picked: Vec<&str> = running_turns(&snapshot, &skip)
        .iter()
        .map(|r| r.short_id.as_str())
        .collect();
    assert_eq!(picked, vec!["aaaa1111"]);

    let entry = |sid: &str, substrate: &str, pane: Option<u64>| crate::state::RegistryEntry {
        name: sid.into(),
        harness: Some("codex".into()),
        harness_session_id: Some(sid.into()),
        substrate: Some(substrate.into()),
        mux: pane.map(|pane_id| crate::state::MuxRef {
            session: "main".into(),
            pane_id,
        }),
        ..Default::default()
    };
    let registry = crate::state::Registry {
        entries: vec![
            entry("ffff6666-1", "pane", Some(7)),
            entry(own, "pane", Some(8)),
            entry("abab0000-1", "thread", None),
        ],
        ..Default::default()
    };
    let panes = pane_workers(&registry, &skip);
    let [pane] = panes.as_slice() else {
        panic!("one pane worker, not the stopper or the thread: {panes:?}");
    };
    assert_eq!(pane.pane.as_deref(), Some("main:7"));
    assert_eq!(pane.harness.as_deref(), Some("codex"));
}
