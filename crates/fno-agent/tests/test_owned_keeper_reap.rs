//! A test-owned keeper (pane or graph store) must die with the test run that
//! spawned it, never surviving on the production keeper's outlive-anything
//! contract (x-79bc: `fno agent internal runtime worker --pane` processes
//! with dead pids
//! embedded in their `--sock` path, orphaned because nothing ever bound their
//! lifetime to the test that started them). Real processes throughout: the
//! "owner" is an actual short-lived pid, killed for real, with the keeper's
//! own death confirmed by protocol (Identify refusal) and process liveness -
//! never a log line alone.

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

mod common;

/// The lane bodies this file spawns now ride a re-exec of the test binary
/// itself (the bins are gone); the dispatch gate keeps it a no-op in a
/// normal run. See tests/common/mod.rs.
#[test]
fn lane_child_entry() {
    let Some((which, argv)) = common::lane_child_entry_dispatch() else {
        return;
    };
    match which.as_str() {
        "daemon" => fno_agent::entry::daemon_main(argv),
        "worker" => fno_agent::entry::worker_main(argv),
        other => panic!("unknown lane child role: {other}"),
    }
}

fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 is the existence probe; no signal is delivered.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

/// A short scratch dir: the unix socket path built under it must stay under
/// `SUN_LEN` (~104 bytes on macOS), which a nanosecond timestamp component
/// blew past.
fn scratch_dir(tag: &str) -> PathBuf {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("fno-tok-{tag}-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

struct OwnerProcess(Child);

impl OwnerProcess {
    fn spawn() -> (Self, u32, u64) {
        let child = Command::new("sleep")
            .arg("300")
            .spawn()
            .expect("spawn owner process");
        let pid = child.id();
        let birth = fno_agent::daemon::process_start_time(pid)
            .expect("a just-spawned process must have a readable birth time");
        (Self(child), pid, birth)
    }

    /// Kill for real and reap - the positive control this whole test proves
    /// against: the owner is CONFIRMED gone, not merely "should be by now".
    fn kill_and_reap(mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        assert!(
            !alive(self.0.id()),
            "the owner itself must be dead before asserting on it"
        );
    }
}

struct KillGuard(u32);
impl Drop for KillGuard {
    fn drop(&mut self) {
        // SAFETY: group SIGKILL to the keeper this test started, so its pty
        // child dies with it (the fn-47ea driver pattern).
        unsafe { libc::killpg(self.0 as libc::pid_t, libc::SIGKILL) };
    }
}

#[test]
fn daemon_dies_within_8s_of_its_test_owner() {
    let dir = scratch_dir("daemon");
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let stderr_path = dir.join("daemon.stderr");
    let stderr_file = std::fs::File::create(&stderr_path).unwrap();
    let (owner, owner_pid, owner_birth) = OwnerProcess::spawn();

    let mut daemon = common::lane_child_command("daemon", &[])
        .env("FNO_AGENT_HOME", &home)
        .envs(fno_agent::test_run::self_owner_env())
        .env("FNO_EVENTS_PATH", home.join(".fno/events.jsonl"))
        .env("FNO_AGENT_NO_STARTUP_RECONCILE", "1")
        .env("FNO_AGENT_IDLE_EXIT_SECS", "3600")
        .env("FNO_TEST_OWNER_PID", owner_pid.to_string())
        .env("FNO_TEST_OWNER_BIRTH", owner_birth.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::from(stderr_file))
        .spawn()
        .expect("daemon spawns");
    let daemon_pid = daemon.id();
    let _guard = KillGuard(daemon_pid);

    let deadline = Instant::now() + Duration::from_secs(10);
    while !home.join("supervisor.sock").exists() {
        assert!(Instant::now() < deadline, "daemon socket never appeared");
        std::thread::sleep(Duration::from_millis(25));
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while !fno_agent::event_store::journal_text(&home.join("events.jsonl"), &[])
        .contains("daemon_started")
    {
        assert!(
            Instant::now() < deadline,
            "daemon started event never appeared"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    std::thread::sleep(Duration::from_millis(100));

    owner.kill_and_reap();

    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        match daemon.try_wait().expect("daemon is waitable") {
            Some(_) => break,
            None => {}
        }
        if Instant::now() >= deadline {
            let stderr = std::fs::read_to_string(&stderr_path).unwrap_or_default();
            let events = fno_agent::event_store::journal_text(&home.join("events.jsonl"), &[]);
            panic!("daemon {daemon_pid} was still unreaped 8s after SIGKILL; stderr={stderr:?}; events={events:?}");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let _ = daemon.wait();
    let stderr = std::fs::read_to_string(&stderr_path).unwrap_or_default();
    assert!(
        stderr.contains("test_owner_reaped"),
        "daemon stderr must identify owner reaping; stderr={stderr:?}"
    );
    assert!(
        fno_agent::event_store::journal_text(&home.join("events.jsonl"), &[])
            .contains(r#""type":"daemon_exited""#),
        "daemon event log must carry a positive exit marker"
    );
}

#[test]
fn daemon_refuses_a_dead_owner_at_start() {
    let dir = scratch_dir("daemon-dead-owner");
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let (owner, owner_pid, owner_birth) = OwnerProcess::spawn();
    owner.kill_and_reap();

    let mut daemon = common::lane_child_command("daemon", &[])
        .env("FNO_AGENT_HOME", &home)
        .envs(fno_agent::test_run::self_owner_env())
        .env("FNO_TEST_OWNER_PID", owner_pid.to_string())
        .env("FNO_TEST_OWNER_BIRTH", owner_birth.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("daemon spawns");
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        match daemon.try_wait().expect("daemon is waitable") {
            Some(status) => break status,
            None => {
                assert!(Instant::now() < deadline, "daemon served a dead owner");
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    };
    let output = daemon
        .wait_with_output()
        .expect("daemon output is waitable");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(status.code(), Some(3), "stderr={stderr:?}");
    assert!(!home.join("supervisor.sock").exists());
    assert!(stderr.contains(&owner_pid.to_string()), "stderr={stderr:?}");
}
