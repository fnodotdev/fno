use super::{Creation, Pid, SignalResult};
use std::process::Command;

#[test]
fn new_admits_only_real_pid_range() {
    // AC1-HP: 1..=i32::MAX round-trips as a pid_t.
    let lo = Pid::new(1).expect("1 is a real pid");
    assert_eq!(lo.as_raw(), 1);
    assert_eq!(lo.as_u32(), 1);
    // Display is the bare number, no wrapper.
    assert_eq!(lo.to_string(), "1");
    assert!(lo.is_init());
    let hi = Pid::new(i32::MAX as u32).expect("i32::MAX is the ceiling");
    assert_eq!(hi.as_raw(), i32::MAX);
    assert!(!hi.is_init());
    // AC2-EDGE: 0, u32::MAX and i32::MAX + 1 all refuse.
    assert!(Pid::new(0).is_none(), "pid 0 signals the caller's group");
    assert!(Pid::new(u32::MAX).is_none(), "u32::MAX wraps to -1");
    assert!(Pid::try_from((i32::MAX as u64) + 1).is_err());
    assert!(Pid::try_from(0u64).is_err());
    assert!(Pid::try_from(-1i64).is_err(), "negative pids refuse");
    assert!(Pid::try_from(0i64).is_err());
    assert!(Pid::try_from(i64::from(i32::MAX) + 1).is_err());
}

#[test]
fn current_reads_own_pid() {
    let own = Pid::current();
    assert_eq!(own.as_u32(), std::process::id());
    assert!(own.probe(), "this process may signal itself");
    assert!(own.exists());
    assert!(!own.zombie());
    assert!(own.parent_pid().is_some_and(|pp| pp > 0));
}

#[test]
fn start_time_reads_this_process_on_both_platforms() {
    // AC5-HP: the one start_time body answers on macOS and Linux. The
    // token is per-host, per-boot, compared only for equality, so the
    // assertion is presence, not a value.
    let own = Pid::current();
    assert!(own.start_time().is_some(), "own start time must read");
    assert!(own.started_epoch().is_some());
}

#[test]
fn created_ms_answers_for_this_process() {
    assert!(matches!(Pid::current().created_ms(), Creation::Created(_)));
}

#[cfg(unix)]
#[test]
fn signal_reports_already_gone_for_reaped_child() {
    // AC3-HP: a reaped child's pid answers ESRCH, the success-shaped arm.
    let mut child = Command::new("sh")
        .args(["-c", "true"])
        .spawn()
        .expect("sh exists");
    let pid = Pid::from_child(&child);
    let status = child.wait().expect("wait");
    assert!(status.success());
    match pid.signal(libc::SIGTERM) {
        SignalResult::AlreadyGone => {}
        other => panic!("expected AlreadyGone, got {other:?}"),
    }
    assert!(!pid.exists());
    assert!(!pid.zombie(), "a reaped child is not a zombie");
}

#[cfg(unix)]
#[test]
fn signal_group_kills_the_childs_group_not_ours() {
    // AC4-HP: a child in its own group dies by killpg; the caller's own
    // group is untouched (this test still running proves it).
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    let mut child = Command::new("sh")
        .args(["-c", "sleep 30"])
        .process_group(0)
        .spawn()
        .expect("sh exists");
    let pid = Pid::from_child(&child);
    assert!(pid.probe(), "the child is live");
    assert!(
        std::fs::read_link(format!("/proc/{}/cwd", pid.as_u32())).is_err()
            || cfg!(target_os = "macos")
            || Pid::current().cwd().is_some(),
        "cwd read must not misfire"
    );
    match pid.signal_group(libc::SIGKILL) {
        SignalResult::Sent => {}
        other => panic!("expected Sent, got {other:?}"),
    }
    let status = child.wait().expect("wait");
    assert_eq!(status.signal(), Some(libc::SIGKILL));
}

/// The fd-level vnode read answers a real open file's path. This is
/// the regression pin for the proc_pidinfo/proc_pidfdinfo mixup: the
/// old call always answered an empty list.
#[cfg(target_os = "macos")]
#[test]
fn open_file_paths_reads_an_open_file() {
    let dir = std::env::temp_dir().join(format!("pid-ofp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("marker.txt");
    std::fs::write(&file, b"x").unwrap();
    let f = std::fs::File::open(&file).unwrap();
    let paths = Pid::current().open_file_paths();
    assert!(
        paths.iter().any(|p| p == &file),
        "open file missing from the fd walk: {:?}",
        paths.first().map(|p| p.display().to_string())
    );
    drop(f);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The socket read answers a real loopback connection's peer. This
/// pins the socket_fdinfo offset decode end to end.
#[cfg(target_os = "macos")]
#[test]
fn established_tcp_peers_sees_a_loopback_connection() {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let conn = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let peers = Pid::current().established_tcp_peers();
    assert!(
        peers.contains(&(std::net::IpAddr::from([127, 0, 0, 1]), port)),
        "loopback peer missing: {peers:?}"
    );
    drop(conn);
    drop(listener);
}
