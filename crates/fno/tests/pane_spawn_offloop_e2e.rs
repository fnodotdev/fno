//! A pane spawn's keeper handshake runs off the core loop: while a `pane run`
//! waits on a keeper that never answers Identify (bounded at 3 s), keys typed
//! into a live pane keep echoing. A command handed to a keeper runs once, even
//! when it ends at once or the keeper never answers.

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::{connect_with_retry, spawn_server, worker_bin, FakeClient, Scratch};
use fno::proto::{
    read_msg_sync, write_msg_sync, ClientMsg, ControlCommand, PanePlacement, ServerMsg,
    BUILD_VERSION, PROTO_VERSION,
};

/// A keeper binary that execs the real worker, until `stall` exists: then it
/// marks `stalled` and sleeps without ever binding its socket, so the
/// server's handshake waits out its whole bound.
fn stalling_keeper(dir: &Path, stall: &Path, stalled: &Path) -> PathBuf {
    let stub = dir.join("keeper-stub.sh");
    std::fs::write(
        &stub,
        format!(
            "#!/bin/sh\nif [ -e '{}' ]; then : > '{}'; exec sleep 30; fi\nexec '{}' \"$@\"\n",
            stall.display(),
            stalled.display(),
            worker_bin().display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    stub
}

fn run_pane(sock: &Path, cwd: &Path, line: &str) -> Result<u64, String> {
    let mut stream = connect_with_retry(sock);
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    write_msg_sync(
        &mut stream,
        &ClientMsg::Control {
            proto: PROTO_VERSION,
            build: BUILD_VERSION.into(),
            command: ControlCommand::PaneRun {
                cwd: cwd.to_string_lossy().into_owned(),
                argv: vec!["/bin/sh".into(), "-c".into(), line.into()],
                cols: None,
                rows: None,
                claim: false,
                placement: PanePlacement::default(),
                worker: None,
                fno_id: None,
            },
        },
    )
    .unwrap();
    match read_msg_sync(&mut stream).unwrap() {
        ServerMsg::PaneSpawned { pane_id, .. } => Ok(pane_id),
        ServerMsg::Err { msg, .. } => Err(msg),
        other => panic!("unexpected pane-run reply: {other:?}"),
    }
}

#[test]
fn stalled_keeper_handshake_keeps_keys_echoing() {
    let scratch = Scratch::new("stalled-keeper");
    let stall = scratch.0.join("stall");
    let stalled = scratch.0.join("stalled");
    let stub = stalling_keeper(&scratch.0, &stall, &stalled);
    let sock = scratch.0.join("s.sock");
    let _server = spawn_server(
        &sock,
        &[
            ("SHELL", "/bin/sh"),
            ("FNO_AGENT_WORKER_BIN", stub.to_str().unwrap()),
        ],
    );
    let cwd = scratch.0.join("w");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut c = FakeClient::attach(&sock, 24, 80, cwd.to_str().unwrap());
    let pane = c
        .wait_layout(10, "first layout", |l| l.panes.len() == 1)
        .focus;
    c.wait_prompt(pane);

    // Every keeper launched from here on stalls its handshake.
    std::fs::write(&stall, "").unwrap();
    let run = {
        let (sock, cwd) = (sock.clone(), cwd.clone());
        std::thread::spawn(move || run_pane(&sock, &cwd, "sleep 30"))
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while !stalled.exists() {
        assert!(Instant::now() < deadline, "the keeper stub never started");
        std::thread::sleep(Duration::from_millis(10));
    }

    let mut typed = String::new();
    for key in ["k", "q", "z"] {
        typed.push_str(key);
        let want = format!("$ {typed}");
        let t0 = Instant::now();
        c.input(key.as_bytes());
        c.wait_pane_text(5, pane, |t| t.contains(&want));
        let took = t0.elapsed();
        assert!(
            took < Duration::from_millis(300),
            "key {key:?} took {took:?} to echo while a keeper handshake was in flight"
        );
    }
    assert!(
        !run.is_finished(),
        "the echoes must be measured while the spawn is still in its handshake"
    );

    // The handshake times out. The keeper was launched with the command, so
    // the server refuses instead of starting it again.
    let refused = run
        .join()
        .unwrap()
        .expect_err("a launched keeper is never followed by a second run");
    assert!(refused.contains("may have run"), "{refused}");
}

/// A keeper binary that execs the real worker, until `flag` exists: then it
/// runs the pane's command itself and ends without ever answering.
fn silent_keeper(dir: &Path, flag: &Path) -> PathBuf {
    let stub = dir.join("silent-keeper.sh");
    std::fs::write(
        &stub,
        format!(
            "#!/bin/sh\nif [ -e '{}' ]; then\n  while [ \"$1\" != -- ]; do shift; done\n  shift\n  \"$@\"\n  exit $?\nfi\nexec '{}' \"$@\"\n",
            flag.display(),
            worker_bin().display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    stub
}

fn line_count(path: &Path) -> usize {
    std::fs::read_to_string(path).map_or(0, |text| text.lines().count())
}

#[test]
fn a_keeper_that_refuses_the_pane_flags_leaves_the_run_inline() {
    let scratch = Scratch::new("old-keeper");
    let stub = scratch.0.join("old-keeper.sh");
    std::fs::write(
        &stub,
        "#!/bin/sh\necho 'runtime worker: unknown arg: --pane-key' >&2\nexit 2\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let sock = scratch.0.join("s.sock");
    let _server = spawn_server(
        &sock,
        &[
            ("SHELL", "/bin/sh"),
            ("FNO_AGENT_WORKER_BIN", stub.to_str().unwrap()),
        ],
    );
    let cwd = scratch.0.join("w");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut c = FakeClient::attach(&sock, 24, 80, cwd.to_str().unwrap());
    c.wait_layout(10, "first layout", |l| l.panes.len() == 1);

    let ran = scratch.0.join("ran");
    let line = format!("echo ran >> '{}'; sleep 5", ran.display());
    run_pane(&sock, &cwd, &line).expect("the run falls back inline");

    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(line_count(&ran), 1);
}

#[test]
fn a_command_handed_to_a_keeper_runs_once() {
    let scratch = Scratch::new("runs-once");
    let flag = scratch.0.join("silent");
    let stub = silent_keeper(&scratch.0, &flag);
    let sock = scratch.0.join("s.sock");
    let _server = spawn_server(
        &sock,
        &[
            ("SHELL", "/bin/sh"),
            ("FNO_AGENT_WORKER_BIN", stub.to_str().unwrap()),
        ],
    );
    let cwd = scratch.0.join("w");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut c = FakeClient::attach(&sock, 24, 80, cwd.to_str().unwrap());
    c.wait_layout(10, "first layout", |l| l.panes.len() == 1);

    // Commands that end before the server can connect.
    let quick = scratch.0.join("quick");
    let line = format!("echo ran >> '{}'; exit 7", quick.display());
    for _ in 0..5 {
        run_pane(&sock, &cwd, &line).expect("a quick command spawns");
    }

    // A keeper that ran the command and answered nothing.
    std::fs::write(&flag, "").unwrap();
    let silent = scratch.0.join("silent-ran");
    let line = format!("echo ran >> '{}'", silent.display());
    let refused = run_pane(&sock, &cwd, &line).expect_err("the run is refused");
    assert!(refused.contains("may have run"), "{refused}");

    // Room for a second run to show before counting.
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(line_count(&quick), 5);
    assert_eq!(line_count(&silent), 1);
}

#[test]
fn fresh_attach_pushes_its_layout_while_the_keeper_handshake_stalls() {
    let scratch = Scratch::new("stalled-attach");
    let stall = scratch.0.join("stall");
    let stalled = scratch.0.join("stalled");
    let stub = stalling_keeper(&scratch.0, &stall, &stalled);
    // Every keeper launch stalls from the start: the fresh attach's OWN
    // shell is the stalled spawn.
    std::fs::write(&stall, "").unwrap();
    let sock = scratch.0.join("s.sock");
    let _server = spawn_server(
        &sock,
        &[
            // The fresh attach's shell must take the keeper road for the
            // stub to be exec'd: shell integration supports bash/zsh only,
            // so /bin/sh would fall straight through to the inline spawn.
            ("SHELL", "/bin/bash"),
            ("FNO_AGENT_WORKER_BIN", stub.to_str().unwrap()),
        ],
    );
    let cwd = scratch.0.join("w");
    std::fs::create_dir_all(&cwd).unwrap();

    // The first Layout must land well inside the 3 s keeper handshake
    // deadline: the fresh-squad attach builds the squad around a reserved
    // pane id and pushes, while the handshake runs off the core loop. The
    // old synchronous spawn held the attach (and every other client) for
    // the full bound.
    let t0 = Instant::now();
    let mut c = FakeClient::attach(&sock, 24, 80, cwd.to_str().unwrap());
    let pane = c
        .wait_layout(10, "first layout", |l| l.panes.len() == 1)
        .focus;
    let to_layout = t0.elapsed();
    assert!(
        to_layout < Duration::from_secs(2),
        "the first Layout took {to_layout:?}; the fresh-squad attach is still waiting on the keeper handshake"
    );

    // The shell spawn is genuinely in flight (the stub exec'd and is
    // mid-stall) while the client is already drawn.
    let deadline = Instant::now() + Duration::from_millis(500);
    while !stalled.exists() {
        assert!(
            Instant::now() < deadline,
            "the keeper stub never started, so nothing was proven in-flight"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        to_layout + Duration::from_millis(500) < Duration::from_secs(3),
        "the stub's stall marker arrived after the handshake could have ended; the timing proof is void"
    );

    // Input typed at the placeholder during the window: buffered for the
    // pending spawn, replayed into the shell at registration.
    c.input(b"echo WIN\n");

    // The stalled spawn still lands: the handshake times out, the shell
    // falls back inline (unkept), and the pane paints.
    c.wait_prompt(pane);

    // Keys typed during the window were buffered for the pending spawn, not
    // dropped on the missing pane entry: the command runs once the shell
    // lands.
    c.wait_pane_text(10, pane, |t| t.contains("echo WIN"));
}
