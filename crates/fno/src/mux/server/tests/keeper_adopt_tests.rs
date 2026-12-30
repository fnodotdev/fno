//! The keeper re-adoption test family: adoption at the socket stem's
//! birth id, the fresh-id fallback, and the dead-socket unlink.
//! Moved verbatim out of server.rs (file budget shrink). Parent helpers
//! resolve through the glob.
// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;

/// The `fno` image this crate's own build produces (the keeper lane rides
/// it at the nested argv). `None` = skip loudly rather than fake a green:
/// these tests assert REAL process survival.
fn keeper_test_bin() -> Option<std::path::PathBuf> {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/debug/fno");
    p.exists().then(|| p.canonicalize().unwrap_or(p))
}

struct KeeperProcess(std::process::Child);

impl Drop for KeeperProcess {
    fn drop(&mut self) {
        // SIGKILL to a process this test spawned.
        Pid::from_child(&self.0).signal(libc::SIGKILL);
        let _ = self.0.wait();
    }
}

fn spawn_keeper_for_test(
    bin: &std::path::Path,
    sock: &std::path::Path,
    provider: &[&str],
) -> KeeperProcess {
    let mut cmd = std::process::Command::new(bin);
    // The image launches nested: the lane prefix first, then the keeper
    // flags the worker body reads.
    cmd.args(fno_proto::lane::WORKER_LANE_ARGV);
    cmd.args([
        "--pane",
        "--sock",
        &sock.to_string_lossy(),
        "--session",
        "kt",
        "--pane-key",
        "3",
        "--cwd",
        "/tmp",
        "--",
    ]);
    cmd.args(provider);
    // The keeper outlives the server by design, so without an owner
    // it survives this test run as a ppid-1 orphan. The test binary IS the
    // owner; the watchdog inside the keeper reaps it when the run ends.
    cmd.envs(crate::test_owner::self_owner_env());
    let child = cmd
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("keeper spawns");
    KeeperProcess(child)
}
#[test]
fn keeper_readopt_adopts_the_surviving_child_and_binds_it_to_its_member() {
    let Some(bin) = keeper_test_bin() else {
        eprintln!(
            "SKIPPING keeper_readopt_adopts_the_surviving_child_and_binds_it_to_its_member: \
                 build crates/fno first (no built fno image)"
        );
        return;
    };
    let dir = crate::proto::mux_dir().join("panes");
    std::fs::create_dir_all(&dir).unwrap();
    let sock = dir.join("kt-3.sock");
    let _ = std::fs::remove_file(&sock);
    // The provider argv carries the worker name exactly the mesh wrapper
    // carries it, so the re-adopt join runs the real parser.
    let keeper = spawn_keeper_for_test(
        &bin,
        &sock,
        &["env", "FNO_AGENT_SELF=t-keeper-worker", "sleep", "300"],
    );
    // The keeper binds asynchronously; the sweep scans what EXISTS, so
    // wait for the socket before sweeping (a real server start meets
    // keepers that are minutes old, never milliseconds).
    let bound = Instant::now();
    while !sock.exists() {
        assert!(
            bound.elapsed() < Duration::from_secs(10),
            "keeper never bound its socket"
        );
        std::thread::sleep(Duration::from_millis(25));
    }

    let mut core = empty_core();
    core.session_name = "kt".to_string();
    core.keeper_readopt();

    assert_eq!(core.panes.len(), 1, "the live keeper became one pane");
    assert_eq!(
        core.keeper_adopted.len(),
        1,
        "the adoption is staged for restore"
    );
    let pane = core.keeper_adopted[0].pane;
    assert_eq!(
        pane, 3,
        "the pane is adopted at the id its socket stem carries"
    );
    assert!(
        !core.panes[&pane].unreconciled,
        "a reused birth id is reconciled"
    );
    let child_pid = core.keeper_adopted[0]
        .child_pid
        .expect("the adopt names the child pid");
    assert_ne!(
        child_pid,
        keeper.0.id(),
        "the recorded pid is the CHILD's, never the keeper's"
    );
    assert_eq!(
        core.panes[&pane].pty.child_pid(),
        Some(child_pid),
        "pane ls will read the child pid"
    );
    assert_eq!(
        core.panes[&pane].name.as_deref(),
        Some("t-keeper-worker"),
        "the pane is named from the argv's worker token"
    );

    // The restore-side join: the member binds by the worker name read
    // back out of the adopted argv, once, and a stranger never binds.
    let member = crate::squad_store::StoredMember {
        attach_id: String::new(),
        tombstone: false,
        tombstone_reason: None,
        detached: false,
        tab_name: None,
        cwd: Some("/tmp".into()),
        worker: Some("t-keeper-worker".into()),
        harness: Some("claude".into()),
        harness_session_id: Some("sess-1".into()),
        pane_id: None,
    };
    assert_eq!(
        core.take_adopted_for_member(&member),
        Some(pane),
        "the member's pane is the adopted one"
    );
    assert_eq!(
        core.take_adopted_for_member(&member),
        None,
        "the binding is once-only"
    );
}

#[test]
fn a_member_joins_an_adopted_keeper_by_session_id_before_name() {
    let mut core = empty_core();
    let keeper = |pane, session: Option<&str>| {
        let mut argv = vec!["env", "FNO_AGENT_SELF=w", "claude"];
        argv.extend(session.into_iter().flat_map(|id| ["--resume", id]));
        super::super::keeper_adopt::AdoptedKeeper {
            pane,
            child_pid: None,
            argv: argv.into_iter().map(String::from).collect(),
            cwd: "/tmp".into(),
            placed: false,
            row_sessions: Vec::new(),
        }
    };
    let member = |session: Option<&str>| crate::squad_store::StoredMember {
        attach_id: String::new(),
        tombstone: false,
        tombstone_reason: None,
        detached: false,
        tab_name: None,
        cwd: None,
        worker: Some("w".into()),
        harness: Some("claude".into()),
        harness_session_id: session.map(String::from),
        pane_id: None,
    };
    core.keeper_adopted = vec![
        keeper(1, Some("sess-other")),
        keeper(2, None),
        keeper(3, Some("sess-1")),
        keeper(4, Some("sess-launch")),
    ];
    // The session id changed mid-run: only the row naming pane 4 on this
    // server knows the new one.
    let row = |server: &str, pane| {
        let mut row = bg_row("w", "/tmp", None);
        row.harness_session_id = Some("sess-new".into());
        row.mux = Some((server.to_string(), pane));
        row
    };
    let rows = [row("elsewhere", 1), row(&core.session_name, 4)];
    core.note_row_sessions(&rows);
    let changed = member(Some("sess-new"));
    assert_eq!(core.take_adopted_for_member(&changed), Some(4));

    let ours = member(Some("sess-1"));
    assert_eq!(core.take_adopted_for_member(&ours), Some(3));
    assert_eq!(core.take_adopted_for_member(&ours), Some(2));
    assert_eq!(core.take_adopted_for_member(&ours), None);
    assert_eq!(core.take_adopted_for_member(&member(None)), Some(1));
}

#[test]
fn keeper_readopt_adopts_at_a_fresh_unreconciled_id_when_the_birth_id_is_taken() {
    let Some(bin) = keeper_test_bin() else {
        eprintln!(
            "SKIPPING keeper_readopt_adopts_at_a_fresh_unreconciled_id_when_the_birth_id_is_taken: \
                 build crates/fno first (no built fno image)"
        );
        return;
    };
    let dir = crate::proto::mux_dir().join("panes");
    std::fs::create_dir_all(&dir).unwrap();
    let sock = dir.join("ku-3.sock");
    let _ = std::fs::remove_file(&sock);
    let _keeper = spawn_keeper_for_test(
        &bin,
        &sock,
        &["env", "FNO_AGENT_SELF=t-keeper-taken", "sleep", "300"],
    );
    let bound = Instant::now();
    while !sock.exists() {
        assert!(
            bound.elapsed() < Duration::from_secs(10),
            "keeper never bound its socket"
        );
        std::thread::sleep(Duration::from_millis(25));
    }

    let mut core = empty_core();
    core.session_name = "ku".to_string();
    core.shells = vec!["/bin/cat".into()];
    core.next_pane_id = 3;
    let squatter = core.spawn_pane(24, 80, "/tmp").unwrap();
    assert_eq!(squatter, 3, "the birth id is occupied before the sweep");
    let (c, mut rx) = client_with_rx(1);
    core.clients.push(c);
    core.keeper_readopt();

    assert_eq!(core.keeper_adopted.len(), 1, "the live keeper is adopted");
    let pane = core.keeper_adopted[0].pane;
    assert_ne!(pane, squatter, "an occupied birth id is never reused");
    assert!(
        core.panes[&pane].unreconciled,
        "a fresh-id adoption is marked unreconciled"
    );
    let hosts: std::collections::HashMap<u64, _> = core
        .pane_infos_with_agents(&[])
        .into_iter()
        .map(|p| (p.pane_id, p.host))
        .collect();
    assert_eq!(
        hosts.get(&pane).cloned().flatten(),
        Some(crate::proto::PaneHost::Keeper {
            sock: sock.to_string_lossy().into_owned()
        }),
        "the listing names the socket the keeper was born on"
    );
    assert_eq!(
        hosts.get(&squatter).cloned().flatten(),
        Some(crate::proto::PaneHost::Inline)
    );
    let notices = drain_notices(&mut rx).join("\n");
    assert!(
        notices.contains("ku-3.sock") && notices.contains("as unreconciled"),
        "the fallback names the socket and the outcome: {notices}"
    );
}

#[test]
fn keeper_readopt_unlinks_a_socket_with_no_live_keeper_and_names_it() {
    let dir = crate::proto::mux_dir().join("panes");
    std::fs::create_dir_all(&dir).unwrap();
    // Three stale sockets: the power-loss shape. Each must be refused at
    // once (stale-is-final), not retried for the handshake deadline, so the
    // whole sweep lands in well under a second where the retrying handshake
    // used to cost 5s per socket (x-dbdb AC1).
    let socks: Vec<_> = ["kt-7.sock", "kt-8.sock", "kt-9.sock"]
        .iter()
        .map(|n| dir.join(n))
        .collect();
    for sock in &socks {
        std::fs::write(sock, b"").unwrap(); // a dead keeper's leftover
    }

    let mut core = empty_core();
    core.session_name = "kt".to_string();
    let started = std::time::Instant::now();
    core.keeper_readopt();
    assert!(
        started.elapsed() < std::time::Duration::from_secs(1),
        "three stale sockets must be refused at once, not retried: {:?}",
        started.elapsed()
    );

    for sock in &socks {
        assert!(
            !sock.exists(),
            "a socket with nothing behind it is removed, not waited on: {}",
            sock.display()
        );
    }
    assert!(
        core.panes.is_empty(),
        "no pane is minted for a stale socket"
    );
}

#[test]
fn keeper_handshake_is_bounded_and_names_the_keepers_death() {
    // x-dbdb AC2 + AC3: the handshake cannot park the server. The adopt
    // road against a listener that never answers Identify errors within the
    // deadline and names the socket; the spawn road against a keeper that
    // dies mid-handshake names the exit signal, never a bare os error.
    let dir = crate::proto::mux_dir().join("panes");
    std::fs::create_dir_all(&dir).unwrap();

    // Adopt road (AC2): a live listener that accepts and never answers.
    let wedged = dir.join("kz-2.sock");
    let _ = std::fs::remove_file(&wedged);
    let _listener = std::os::unix::net::UnixListener::bind(&wedged).unwrap();
    let (tx, _rx) = tokio::sync::mpsc::channel(4);
    let (exit_tx, _exit_rx) = tokio::sync::mpsc::channel(4);
    let started = std::time::Instant::now();
    let err = crate::pty::adopt_keeper_socket(&wedged, 2, tx, exit_tx)
        .err()
        .expect("a keeper that never answers must error, not park the caller");
    assert!(
        started.elapsed() < std::time::Duration::from_millis(3500),
        "the wedged keeper must cost at most the 3s deadline: {:?}",
        started.elapsed()
    );
    assert!(
        err.contains("kz-2.sock"),
        "the error names the socket: {err}"
    );
    assert!(
        err.contains("did not finish the handshake"),
        "the error names the bound it hit: {err}"
    );
    let _ = std::fs::remove_file(&wedged);

    // Spawn road (AC3): a fake keeper binds, accepts one Identify byte,
    // then SIGKILLs itself, so the handshake fails after connect. If the
    // machine has no python3 the spawn road is skipped loudly.
    let python3 = std::process::Command::new("python3")
        .arg("-c")
        .arg("pass")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    if python3.is_err() {
        eprintln!("SKIPPING the spawn road: no python3 for the fake keeper");
        return;
    }
    let fake = crate::write_exec_stub(
        &dir,
        "kz-fake-keeper.py",
        "#!/usr/bin/env python3\nimport socket, os, signal, sys\nargs = sys.argv[1:]\nsock = args[args.index(\"--sock\") + 1]\ns = socket.socket(socket.AF_UNIX)\ns.bind(sock)\ns.listen(1)\nc, _ = s.accept()\nc.recv(1)\nos.kill(os.getpid(), signal.SIGKILL)\n",
    );
    let permit = crate::process_admission::admit_fleet().expect("test permit");
    let (tx2, _rx2) = tokio::sync::mpsc::channel(64);
    let (exit_tx2, _exit_rx2) = tokio::sync::mpsc::channel(4);
    let err = crate::pty::PtyShell::spawn_cmd_keeper_with_permit(
        &fno_proto::lane::LaneLaunch::for_image(fake, fno_proto::lane::Lane::Worker),
        &["sleep".to_string(), "1".to_string()],
        24,
        80,
        None,
        "kz",
        4,
        tx2,
        exit_tx2,
        permit,
        &[],
    )
    .err()
    .expect("the keeper died mid-handshake; spawn must fail");
    let msg = err.to_string();
    assert!(msg.contains("keeper exited"), "names the death: {msg}");
    assert!(msg.contains("signal 9"), "names the signal: {msg}");
}

#[test]
fn take_adopted_for_slot_binds_by_birth_pane_id_once_only() {
    // The SHELL-slot restart join: the stored leaf's pane id (globally
    // monotonic, re-adopted at birth) binds the adoptee to its own leaf.
    // A stranger id never joins, and the join is once-only.
    let Some(bin) = keeper_test_bin() else {
        eprintln!(
            "SKIPPING take_adopted_for_slot_binds_by_birth_pane_id_once_only: \
                 build crates/fno first (no built fno image)"
        );
        return;
    };
    let dir = crate::proto::mux_dir().join("panes");
    std::fs::create_dir_all(&dir).unwrap();
    let sock = dir.join("kt-5.sock");
    let _ = std::fs::remove_file(&sock);
    let _keeper = spawn_keeper_for_test(&bin, &sock, &["sleep", "300"]);
    let bound = Instant::now();
    while !sock.exists() {
        assert!(
            bound.elapsed() < Duration::from_secs(10),
            "keeper never bound its socket"
        );
        std::thread::sleep(Duration::from_millis(25));
    }

    let mut core = empty_core();
    core.session_name = "kt".to_string();
    core.keeper_readopt();
    assert_eq!(core.keeper_adopted.len(), 1, "the keeper pane is staged");
    assert_eq!(core.keeper_adopted[0].pane, 5, "adopted at the birth id");

    assert_eq!(
        core.take_adopted_for_slot(9),
        None,
        "a stranger birth id never joins"
    );
    assert_eq!(
        core.take_adopted_for_slot(5),
        Some(5),
        "the stored leaf's birth id joins the adoptee"
    );
    assert_eq!(core.take_adopted_for_slot(5), None, "the join is once-only");
}

#[test]
fn keeper_survives_shutdown_sweep_and_plain_panes_do_not() {
    // The contract the future sigwait reaper must keep: a shutdown-shaped
    // sweep kills plain pane children and leaves keeper-hosted panes for
    // the next server to re-adopt. Deliberate close (reap_pane) is the
    // only path that kills a keeper pane.
    let mut core = empty_core();
    core.shells = vec!["/bin/sh".into()];
    let plain = core.spawn_pane(24, 80, "/tmp").expect("plain pane spawns");

    let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
    let keeper_pane = {
        let id = core.reserve_pane_id().unwrap();
        core.register_pane(
            id,
            PtyShell::Keeper(crate::pty::KeeperPty::for_test(b, Some(999_999))),
            24,
            80,
            None,
            None,
            "/tmp".into(),
            None,
            None,
            None,
            None,
            None,
            false,
        )
        .unwrap();
        id
    };

    core.kill_all_panes();

    // The plain child is dead (poll: SIGKILL is fast but not instant).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while core.panes[&plain].pty.is_child_alive() {
        assert!(
            std::time::Instant::now() < deadline,
            "the plain pane's child must die in the shutdown sweep"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // The keeper pane got NO kill: nothing arrives on its wire inside a
    // window far longer than the Local kill takes.
    std::thread::sleep(std::time::Duration::from_millis(300));
    let mut probe = a;
    use std::io::Read as _;
    probe
        .set_read_timeout(Some(std::time::Duration::from_millis(200)))
        .unwrap();
    let mut byte = [0u8; 1];
    assert!(
        probe.read(&mut byte).is_err(),
        "the shutdown sweep must never send a Kill frame to a keeper pane"
    );
    assert!(core.panes.contains_key(&keeper_pane));
}

fn wait_for_sock(sock: &std::path::Path) {
    let bound = Instant::now();
    while !sock.exists() {
        assert!(
            bound.elapsed() < Duration::from_secs(10),
            "keeper never bound its socket"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn held_core(session: &str, worker: &str) -> (Core, u64, tokio::sync::mpsc::Receiver<ServerMsg>) {
    let mut core = empty_core();
    core.session_name = session.to_string();
    core.shells = vec!["/bin/cat".into()];
    core.next_pane_id = 10;
    let held = core.spawn_pane(24, 80, "/tmp").unwrap();
    core.session
        .add_squad(1, vec!["/tmp".into()], None, leaf_tab(1, held));
    core.held_workers.insert(
        held,
        HeldWorker {
            name: worker.into(),
            harness: "claude".into(),
            harness_session_id: "sess-held".into(),
            cwd: "/tmp".into(),
        },
    );
    let (mut conn, rx) = client_with_rx(1);
    conn.view = (1, 1);
    core.clients.push(conn);
    (core, held, rx)
}

#[test]
fn focusing_a_held_seat_attaches_the_keeper_that_runs_it_and_starts_nothing() {
    let Some(bin) = keeper_test_bin() else {
        eprintln!(
            "SKIPPING focusing_a_held_seat_attaches_the_keeper_that_runs_it_and_starts_nothing: \
                 build crates/fno first (no built fno image)"
        );
        return;
    };
    let dir = crate::proto::mux_dir().join("panes");
    std::fs::create_dir_all(&dir).unwrap();
    let sock = dir.join("kh-3.sock");
    let _ = std::fs::remove_file(&sock);
    let _keeper = spawn_keeper_for_test(
        &bin,
        &sock,
        &["env", "FNO_AGENT_SELF=t-held-worker", "sleep", "300"],
    );
    wait_for_sock(&sock);

    let (mut core, held, _rx) = held_core("kh", "t-held-worker");
    let verdict = held_focus::probe_keepers(
        crate::pty::keeper_sockets("kh"),
        "t-held-worker",
        Some("sess-held"),
        None,
        false,
        &core.out_tx,
        &core.exit_tx,
    );
    let panes = core.panes.len();
    core.held_keeper_verdict = Some(verdict);

    core.command(1, Command::FocusPane(held));

    assert!(core.held_workers.is_empty(), "the held seat is resolved");
    assert!(
        core.session.find_pane(3).is_some() && core.session.find_pane(held).is_none(),
        "the adopted pane holds the placeholder's seat, at the socket's own key"
    );
    assert!(
        core.panes.get(&3).is_some_and(|p| !p.unreconciled),
        "a birth-key adoption stays reconciled"
    );
    assert_eq!(core.panes.len(), panes, "the placeholder swapped, no spawn");

    // Name and id: the id wins, no id in the argv joins by name, the same
    // name under another id is a conflict, another name and id is no match.
    use held_focus::Join;
    let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let w = Some("t-held-worker");
    let named = |id: &[&str]| {
        let mut v = vec!["env", "FNO_AGENT_SELF=t-held-worker", "claude"];
        v.extend_from_slice(id);
        argv(&v)
    };
    assert!(
        held_focus::adopted_joins(&named(&["--resume", "sess-held"]), w, Some("sess-held"))
            == Join::Exact
    );
    assert!(
        held_focus::adopted_joins(
            &argv(&[
                "env",
                "FNO_AGENT_SELF=other",
                "claude",
                "--resume",
                "sess-held"
            ]),
            w,
            Some("sess-held")
        ) == Join::Exact
    );
    assert!(
        held_focus::adopted_joins(
            &argv(&["env", "FNO_AGENT_SELF=t-held-worker", "sleep", "300"]),
            w,
            Some("sess-held")
        ) == Join::NameOnly
    );
    assert!(
        held_focus::adopted_joins(&named(&["--resume", "sess-b"]), w, Some("sess-held"))
            == Join::Conflict
    );
    assert!(
        held_focus::adopted_joins(
            &argv(&[
                "env",
                "FNO_AGENT_SELF=other",
                "claude",
                "--resume",
                "sess-b"
            ]),
            w,
            Some("sess-held")
        ) == Join::No
    );
}

#[test]
fn focusing_a_held_seat_whose_keeper_cannot_be_attached_keeps_the_seat() {
    let Some(bin) = keeper_test_bin() else {
        eprintln!(
            "SKIPPING focusing_a_held_seat_whose_keeper_cannot_be_attached_keeps_the_seat: \
                 build crates/fno first (no built fno image)"
        );
        return;
    };
    let dir = crate::proto::mux_dir().join("panes");
    std::fs::create_dir_all(&dir).unwrap();
    let sock = dir.join("kj-3.sock");
    let _ = std::fs::remove_file(&sock);
    let _keeper = spawn_keeper_for_test(
        &bin,
        &sock,
        &["env", "FNO_AGENT_SELF=t-seat-worker", "sleep", "300"],
    );
    wait_for_sock(&sock);

    // A first core holds the keeper's subscriber seat.
    let mut first = empty_core();
    first.session_name = "kj".to_string();
    first.keeper_readopt();
    assert_eq!(
        first.keeper_adopted.len(),
        1,
        "the first core holds the seat"
    );

    let (mut core, held, _rx) = held_core("kj", "t-seat-worker");
    let candidates = crate::pty::keeper_sockets("kj");
    let verdict = held_focus::probe_keepers(
        candidates,
        "t-seat-worker",
        Some("sess-held"),
        None,
        false,
        &core.out_tx,
        &core.exit_tx,
    );
    let panes = core.panes.len();
    core.held_keeper_verdict = Some(verdict);
    core.command(1, Command::FocusPane(held));

    assert!(core.panes.contains_key(&held), "the placeholder stays");
    assert!(
        core.panes
            .get(&held)
            .is_some_and(|p| p.vt.text().contains("re-adopt failed")),
        "the seat says why"
    );
    assert!(
        core.held_workers.contains_key(&held),
        "the seat is still held"
    );
    assert_eq!(core.panes.len(), panes, "nothing was spawned");
}
