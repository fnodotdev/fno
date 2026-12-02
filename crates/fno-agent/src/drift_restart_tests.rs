use super::*;

#[test]
fn running_fingerprint_parses_and_rejects() {
    // The status-payload parser is the glue between the daemon's reported
    // fingerprint and the pure `classify`; the classification matrix itself is
    // tested in `crate::drift`. No env mutation, so this is parallel-safe.
    let status = json!({"daemon": {
        "exe_path": "/opt/fno-agent-daemon",
        "exe_mtime": 1_700_000_000_000_000_000_i64,
        "exe_size": 4242_u64,
    }});
    let fp = running_fingerprint(&status).expect("parses a full fingerprint");
    assert_eq!(fp.path, PathBuf::from("/opt/fno-agent-daemon"));
    assert_eq!(fp.mtime_nanos, 1_700_000_000_000_000_000);
    assert_eq!(fp.size, 4242);

    // A null/absent field (pre-drift daemon) -> None -> caller reads Unknown.
    let partial = json!({"daemon": {"exe_path": "/opt/x", "exe_size": 1_u64}});
    assert!(running_fingerprint(&partial).is_none());
    assert!(running_fingerprint(&json!({})).is_none());
}

#[test]
fn send_signal_reports_already_gone_for_dead_pid() {
    // AC2-FR support: a reaped child's pid is ESRCH -> AlreadyGone (a
    // successful "it exited"), distinct from the loud Failed path.
    let child = std::process::Command::new("true")
        .spawn()
        .expect("spawn true");
    let pid = child.id();
    let mut child = child;
    let _ = child.wait(); // reap so the pid is fully gone
    std::thread::sleep(Duration::from_millis(50));
    match Pid::new(pid).map(|p| p.signal(libc::SIGTERM)) {
        // pid retired -> ESRCH; not-yet-retired -> Sent. Both acceptable;
        // a Failed (e.g. EPERM) for our own just-reaped child is the bug.
        Some(SignalResult::AlreadyGone) | Some(SignalResult::Sent) => {}
        Some(SignalResult::Failed(e)) => panic!("unexpected Failed: {e}"),
        None => panic!("pid {pid} out of range"),
    }
}

#[tokio::test]
async fn read_response_bounded_fails_not_hangs_on_a_silent_peer() {
    // AC: a peer that accepts (here: holds the duplex open) and
    // never replies must surface as DaemonUnresponsive WITHIN the deadline,
    // not hang forever. The end-to-end shape (a real wedged daemon) is
    // proven in tests/daemon_e2e.rs; this pins the bound itself, fast.
    let (_silent, mut read_side) = tokio::io::duplex(64);
    let deadline = Duration::from_millis(150);
    let started = Instant::now();
    let err = read_response_bounded(&mut read_side, "agent.rm", deadline)
        .await
        .expect_err("silent peer must fail");
    assert!(
        matches!(err, ClientError::DaemonUnresponsive { timeout, .. } if timeout == deadline),
        "wrong error: {err:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the bound did the bounding, not the scheduler"
    );
    assert!(
        err.to_string().contains("listening, not serving"),
        "the error itself teaches the --force remedy"
    );
}
