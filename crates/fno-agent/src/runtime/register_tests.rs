use super::*;

fn base_row(session: &str) -> RegistryEntry {
    let mut row = RegistryEntry::new(
        Some(session.to_string()),
        crate::state::Lineage::unproven("register bind test"),
    );
    row.status = crate::AgentStatus::Idle;
    row
}

#[test]
fn rollout_source_is_written_and_removed_when_unverified() {
    let mut row = base_row("sid-source");
    stamp_codex_rollout_source(&mut row, Some("vscode"));
    let written = serde_json::to_value(&row).unwrap();
    assert_eq!(
        written
            .get("codex_rollout_source")
            .and_then(serde_json::Value::as_str),
        Some("vscode")
    );

    stamp_codex_rollout_source(&mut row, None);
    let refreshed = serde_json::to_value(&row).unwrap();
    assert!(refreshed.get("codex_rollout_source").is_none());
}

/// The daemon's own pid_live closure shape (daemon.rs): a row with no pid
/// stays live; a recorded pid must still be our live worker.
fn daemon_pid_live(e: &RegistryEntry) -> bool {
    e.pid.map_or(true, |pid| {
        crate::daemon::pid_is_ours(pid, e.pid_start_time)
    })
}

/// AC1-HP: a re-register over a row carrying a dead pid binds the live
/// session pid, and the sweep's pid rule reads the bound row honest while
/// still reaping a control row that carries the dead pid.
#[test]
fn a_re_register_binds_the_live_session_pid() {
    let mut row = base_row("sid-bind");
    row.mux = Some(crate::state::MuxRef {
        session: "mux-s".into(),
        pane_id: 1,
    });
    row.pid = Some(crate::row_verdict::reaped_pid());

    let mut dead = base_row("sid-dead-control");
    dead.mux = Some(crate::state::MuxRef {
        session: "mux-s".into(),
        pane_id: 2,
    });
    dead.pid = Some(crate::row_verdict::reaped_pid());

    bind_own_pid(&mut row, Some(std::process::id()));
    assert_eq!(row.pid, Some(std::process::id()));
    assert_eq!(
        row.pid_start_time,
        crate::process_probe::process_start_time(std::process::id())
    );

    let (changes, _out) = crate::liveness_sweep::plan_reconcile(
        &[row.clone(), dead],
        |_| Ok(true),
        || false,
        daemon_pid_live,
        |_| false,
        |_| false,
        |_| false,
        |_| false,
        |_| crate::client_commands::RowLiveness::Unknown,
        true,
        crate::claims::now_ms(),
    );
    assert_eq!(changes.len(), 2);
    let bound = changes.first().expect("two rows planned");
    assert!(!bound.pid_proven);
    assert_eq!(bound.new_status, None);
    let reaped_row = changes.last().expect("two rows planned");
    assert!(reaped_row.pid_proven);
    assert_eq!(reaped_row.new_status, Some(crate::AgentStatus::Exited));
}

/// AC2-EDGE: an unproven walk clears a dead stored pid (the sweep must
/// stop deciding on it) and leaves a live stored pid standing.
#[test]
fn an_unproven_ambient_clears_a_dead_stored_pid() {
    let mut dead = base_row("sid-unproven-dead");
    dead.pid = Some(crate::row_verdict::reaped_pid());
    dead.pid_start_time = Some(12345);
    bind_own_pid(&mut dead, None);
    assert_eq!(dead.pid, None);
    assert_eq!(dead.pid_start_time, None);

    let mut live = base_row("sid-unproven-live");
    live.pid = Some(std::process::id());
    live.pid_start_time = crate::process_probe::process_start_time(std::process::id());
    bind_own_pid(&mut live, None);
    assert_eq!(live.pid, Some(std::process::id()));
    assert_eq!(
        live.pid_start_time,
        crate::process_probe::process_start_time(std::process::id())
    );
}
