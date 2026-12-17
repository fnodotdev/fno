use super::*;

#[test]
fn confirmation_demands_a_cachedir_tag() {
    let dir = temp_dir("confirm");
    let deps = dir.join("crates/x/target/debug/deps");
    std::fs::create_dir_all(&deps).unwrap();
    let mk = || OrphanedTestBinary {
        pid: 1,
        command: format!("{} 300", deps.join("probe-0123456789abcdef").display()),
        zombies: 0,
        elapsed_seconds: 3600,
    };
    assert!(
        !confirmed(&mk()),
        "no tag yet: shape alone must not confirm"
    );
    std::fs::write(dir.join("crates/x/target/CACHEDIR.TAG"), "Signature: x").unwrap();
    assert!(confirmed(&mk()));
    // The build-dir layout: the tag sits beside `debug/`, five levels above `out/`.
    let out = dir.join("cache/debug/build/x/0123456789abcdef/out");
    std::fs::create_dir_all(&out).unwrap();
    let harness = OrphanedTestBinary {
        command: format!("{} 300", out.join("probe-0123456789abcdef").display()),
        ..mk()
    };
    assert!(is_cargo_test_binary(&harness.command));
    assert!(
        !confirmed(&harness),
        "no tag yet: shape alone must not confirm"
    );
    std::fs::write(dir.join("cache/CACHEDIR.TAG"), "Signature: x").unwrap();
    assert!(confirmed(&harness));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The incident this module's drain fix encodes: a released child reaps,
/// and an owned child that exited unwarned keeps its exit status through a
/// drain tick. The waitpid(-1) sweep stole it and the owner's try_wait
/// failed with ECHILD.
#[test]
fn the_drain_reaps_only_released_children_and_never_steals_an_owned_status() {
    let spawn_exit = |code: u8| {
        std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(format!("exit {code}"))
            .spawn()
            .unwrap()
    };
    // An owned child that has already exited, unreaped: exactly the shape
    // the drain used to steal from.
    let mut owned = spawn_exit(7);
    while owned.try_wait().unwrap().is_none() {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // A released child, exited the same way.
    let released = spawn_exit(0);
    let released_pid = released.id();
    drop(released);
    release_child(released_pid);
    // Drain until the registry empties (first pass may precede its exit).
    for _ in 0..100 {
        reap_daemon_children();
        if detached_children().lock().unwrap().is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(
        detached_children().lock().unwrap().is_empty(),
        "the released child never reaped"
    );
    // The released zombie is gone: a direct waitpid answers ECHILD.
    let mut status: libc::c_int = 0;
    let rc = Pid::new(released_pid)
        .map(|pid| unsafe { libc::waitpid(pid.as_raw(), &mut status, libc::WNOHANG) })
        .unwrap_or(-1);
    assert_eq!(rc, -1, "the released child must already be reaped");
    // The owned child's status survived the drain ticks.
    let status = owned
        .try_wait()
        .unwrap()
        .expect("an owned child's status is never stolen");
    assert_eq!(status.code(), Some(7));
}

/// A unique per-test tempdir so parallel tests never share a fixture.
fn temp_dir(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("fno-orphan-reap-{}-{tag}", std::process::id()))
}

/// An on-demand Claude daemon inherits the lease of the claude that started
/// it. When that owner dies, the daemon and every worker under it carry a
/// dead lease, yet killing them drops every bg session. The sweep holds the
/// whole daemon tree, even a pty host orphaned to ppid 1.
#[test]
fn the_lease_sweep_holds_the_claude_daemon_tree() {
    let ps = [
            "PID PPID S ELAPSED %CPU RSS COMMAND",
            "700 1 S 20:00 0.0 4096 /Users/u/.local/bin/claude daemon run",
            "701 700 S 20:00 0.0 4096 claude bg-pty-host --bg-pty-host /tmp/cc-daemon-501/x/a.pty.sock 200 50 -- /Users/u/.local/share/claude/versions/2.1.321 --bg-spare",
            "702 701 S 20:00 0.0 4096 /Users/u/.local/share/claude/versions/2.1.321 --resume /x.jsonl",
            "703 1 S 20:00 0.0 4096 claude bg-pty-host --bg-pty-host /tmp/cc-daemon-501/x/b.pty.sock 200 50",
            "704 703 S 20:00 0.0 4096 claude bg-spare --bg-spare /tmp/cc-daemon-501/x/b.claim.sock",
            "705 1 S 20:00 0.0 4096 /tmp/rig/bin/footnote daemon run",
        ]
        .join("\n");
    let dead = |_: u32| {
        crate::process_owner::OwnerRead::Owner(crate::process_owner::OwnerLease {
            pid: 500,
            birth: 1,
            session: "dead-owner".into(),
        })
    };
    let registry = BTreeSet::new();
    let killed = std::cell::RefCell::new(Vec::new());
    let seams = LeaseSweepSeams {
        lease_of: &dead,
        owner_alive: &|_, _| false,
        carrier_birth: &|_| Some(1),
        registry_pids: &registry,
        kill: &|pid, _| {
            killed.borrow_mut().push(pid);
            true
        },
    };
    let rows = leased_process_rows(&ps, true, &seams);
    assert_eq!(*killed.borrow(), vec![705], "{rows:?}");
    let held: Vec<u32> = rows
        .iter()
        .filter(|row| row.reason == "held: claude daemon process tree")
        .map(|row| row.pid)
        .collect();
    assert_eq!(held, vec![700, 701, 702, 703, 704], "{rows:?}");
}
