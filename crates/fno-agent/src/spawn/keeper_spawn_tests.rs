use super::*;
use serde_json::json;
use std::sync::{Arc, Mutex};

const SID: &str = "11111111-2222-3333-4444-555555555555";
const WK: &str = "wk-pi";

fn home() -> (tempfile::TempDir, crate::paths::AgentsHome) {
    let dir = tempfile::tempdir().unwrap();
    let home = crate::paths::AgentsHome::at(dir.path().join("agents"));
    std::fs::create_dir_all(home.root()).unwrap();
    (dir, home)
}

fn fake_worker_bin() -> &'static str {
    "/bin/echo"
}

fn test_worker_launch() -> crate::lane::LaneLaunch {
    crate::lane::LaneLaunch::for_image(PathBuf::from(fake_worker_bin()), crate::lane::Lane::Worker)
}

fn no_launch() -> impl Fn(&LaunchSpec) -> Result<u32, String> {
    |_spec| panic!("nothing should launch on this path")
}

fn read_row(home: &crate::paths::AgentsHome, name: &str) -> Option<RegistryEntry> {
    crate::state::load_registry(&home.registry_json())
        .unwrap()
        .entries
        .into_iter()
        .find(|e| e.name == name)
}

/// The whole flow against a fake keeper: launch argv, Identify proof,
/// live row, seed paste + echo proof, and the created receipt.
#[test]
fn a_thread_spawn_launches_proves_and_pastes() {
    let (dir, home) = home();
    let sock = dir.path().join("mux").join("threads").join("wk-pi.sock");
    std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
    // pi's API-key status bar (no cost, no subscription tag), escape-wrapped:
    // the match proves the ANSI strip, not just the frame decode.
    let keeper = Arc::new(FakeKeeper::new(
        &sock,
        b"\x1b[1m0.0%\x1b[0m/1\x1b[2m.0\x1b[0mM (auto)".to_vec(),
    ));
    {
        let k = Arc::clone(&keeper);
        std::thread::spawn(move || k.serve());
    }
    let seams = Seams {
        mint: &|_h, _cwd, _req| Ok(SID.to_string()),
        probe: &|s: &Path| crate::daemon::probe_keeper_socket(s, Duration::from_millis(500)),
        launch: &|_spec| Ok(4242),
        kill: &|_pid| {},
        worker_launch: test_worker_launch(),
    };
    let params = json!({"substrate": "thread"});
    let outcome = dispatch_with(
        &home,
        "pi",
        WK,
        "hello world",
        "tester",
        dir.path(),
        &[],
        &params,
        &seams,
    );
    assert_eq!(outcome.exit_code, 0, "stderr: {}", outcome.stderr);
    let row = read_row(&home, WK).expect("the row is written");
    assert_eq!(row.status, crate::AgentStatus::Live);
    assert_eq!(row.pid, Some(4242));
    assert_eq!(row.keeper_child_pid, Some(4243));
    assert_eq!(row.substrate.as_deref(), Some("thread"));
    assert_eq!(
        row.messaging_socket_path.as_deref(),
        Some(sock.to_str().unwrap())
    );
    let receipt: Value = serde_json::from_str(outcome.stdout.trim()).unwrap();
    assert_eq!(receipt["name"], WK);
    assert_eq!(receipt["short_id"], SID);
    assert_eq!(receipt["harness"], "pi");
    assert_eq!(receipt["status"], "live");
    // The fake keeper recorded the paste with its submit.
    assert_eq!(keeper.pasted(), b"hello world\r");
}

/// A bare create form carries no id on the child argv (agy retired its
/// print-turn mint), so Identify answers session_id null and the launch
/// is proven by the keeper pid alone. The strict both-fields equality
/// read that null as a rival keeper and refused every agy thread spawn.
#[test]
fn an_agy_bare_create_identifies_by_pid() {
    let (dir, home) = home();
    // The socket follows the WORKER name the spawn derives, not the
    // harness: dispatch probes <state-root>/<name>.sock, so the fake
    // keeper must bind exactly there (the pi test binds the same shape).
    let sock = dir.path().join("mux").join("threads").join("wk-pi.sock");
    std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
    let keeper = Arc::new(FakeKeeper::with_identify_argv(
        &sock,
        b"? for shortcuts".to_vec(),
        vec![
            "agy".to_string(),
            "--dangerously-skip-permissions".to_string(),
        ],
    ));
    {
        let k = Arc::clone(&keeper);
        std::thread::spawn(move || k.serve());
    }
    let seams = Seams {
        mint: &|_h, _cwd, _req| Ok(SID.to_string()),
        probe: &|s: &Path| crate::daemon::probe_keeper_socket(s, Duration::from_millis(500)),
        launch: &|_spec| Ok(4242),
        kill: &|_pid| {},
        worker_launch: test_worker_launch(),
    };
    let params = json!({"substrate": "thread"});
    let outcome = dispatch_with(
        &home,
        "agy",
        WK,
        "hello world",
        "tester",
        dir.path(),
        &[],
        &params,
        &seams,
    );
    assert_eq!(outcome.exit_code, 0, "stderr: {}", outcome.stderr);
    let row = read_row(&home, WK).expect("the row is written");
    assert_eq!(row.status, crate::AgentStatus::Live);
    assert_eq!(row.pid, Some(4242));
    assert_eq!(row.keeper_child_pid, Some(4243));
}

/// Nothing lands under the name when proof or uniqueness fails: a keeper
/// that never answers Identify is killed and writes no row; an existing
/// name refuses before the launch; a concurrent registry write of the
/// same name stops the keeper it launched.
#[test]
fn a_name_that_never_lands_keeps_no_keeper() {
    let (dir, home) = home();
    // Leg 1: a keeper that never answers Identify.
    let killed: Mutex<Vec<u32>> = Mutex::new(Vec::new());
    let killed_ref = &killed;
    let seams = Seams {
        mint: &|_h, _cwd, _req| Ok(SID.to_string()),
        probe: &|_s| KeeperProbe::NoListener,
        launch: &|_spec| Ok(4242),
        kill: &|pid: u32| killed_ref.lock().unwrap().push(pid),
        worker_launch: test_worker_launch(),
    };
    let params = json!({"substrate": "thread"});
    let outcome = dispatch_with(
        &home,
        "pi",
        WK,
        "",
        "tester",
        dir.path(),
        &[],
        &params,
        &seams,
    );
    assert_eq!(outcome.exit_code, 1, "{}", outcome.stderr);
    assert!(killed_ref.lock().unwrap().contains(&4242));
    assert!(read_row(&home, WK).is_none());

    // Leg 2: an existing name refuses before the keeper launches. Write
    // through update_registry: the store owns the registry (a fence
    // directory stands at registry.json once the table exists), so a raw
    // file write hits EISDIR.
    let existing = RegistryEntry {
        name: WK.to_string(),
        harness: Some("pi".into()),
        harness_session_id: Some(SID.to_string()),
        cwd: "/tmp".into(),
        created_at: "2026-10-20T00:00:00Z".into(),
        ..Default::default()
    };
    crate::state::update_registry(&home.registry_json(), |reg| {
        reg.entries.push(existing);
    })
    .unwrap();
    let outcome = dispatch_with(
        &home,
        "pi",
        WK,
        "",
        "tester",
        dir.path(),
        &[],
        &params,
        &seams,
    );
    assert_eq!(outcome.exit_code, 2);
    assert!(outcome.stderr.contains("already exists"));

    // Leg 3: a concurrent registry write of the same name stops the
    // keeper it launched; no keeper runs that no row tracks.
    let seams = Seams {
        mint: &|_h, _cwd, _req| Ok(SID.to_string()),
        probe: &|_s| {
            KeeperProbe::Answered(serde_json::json!({
                "keeper_pid": 4242,
                "child_pid": 4243,
                "argv": ["pi", "--session-id", SID],
            }))
        },
        launch: &|_spec| {
            let foreign = RegistryEntry {
                name: WK.to_string(),
                harness: Some("pi".into()),
                harness_session_id: Some(SID.to_string()),
                cwd: "/tmp".into(),
                created_at: "2026-10-20T00:00:00Z".into(),
                ..Default::default()
            };
            crate::state::update_registry(&home.registry_json(), |reg| {
                reg.entries.push(foreign.clone());
            })
            .unwrap();
            Ok(4242)
        },
        kill: &|pid: u32| killed_ref.lock().unwrap().push(pid),
        worker_launch: test_worker_launch(),
    };
    let outcome = dispatch_with(
        &home,
        "pi",
        WK,
        "",
        "tester",
        dir.path(),
        &[],
        &params,
        &seams,
    );
    assert_eq!(outcome.exit_code, 2);
    assert!(outcome.stderr.contains("already exists"));
    assert!(killed_ref.lock().unwrap().contains(&4242));
    let reg = crate::state::load_registry(&home.registry_json()).unwrap();
    assert_eq!(reg.entries.len(), 1);
}

/// The session-start hook can register the minted session under its short
/// id before the spawn writes its row. The spawn takes that row over: the
/// name and lineage land on it, no second row appears, and exit is 0.
#[test]
fn a_spawn_takes_over_the_row_the_session_hook_registered_first() {
    let (dir, home) = home();
    let seams = Seams {
        mint: &|_h, _cwd, _req| Ok(SID.to_string()),
        probe: &|_s| {
            KeeperProbe::Answered(serde_json::json!({
                "keeper_pid": 4242,
                "child_pid": 4243,
                "argv": ["pi", "--session-id", SID],
            }))
        },
        launch: &|_spec| {
            let hook_row = RegistryEntry {
                name: SID[..8].to_string(),
                short_id: SID[..8].to_string(),
                harness: Some("pi".into()),
                harness_session_id: Some(SID.to_string()),
                model: Some("hook-model".into()),
                node: Some("x-cf00".into()),
                node_basis: Some("first-turn".into()),
                cwd: "/tmp".into(),
                created_at: "2026-10-20T00:00:00Z".into(),
                ..Default::default()
            };
            crate::state::update_registry(&home.registry_json(), |reg| {
                reg.entries.push(hook_row.clone());
            })
            .unwrap();
            Ok(4242)
        },
        kill: &|_pid| {},
        worker_launch: test_worker_launch(),
    };
    let params = json!({"substrate": "thread"});
    let outcome = dispatch_with(
        &home,
        "pi",
        WK,
        "",
        "tester",
        dir.path(),
        &[],
        &params,
        &seams,
    );
    assert_eq!(outcome.exit_code, 0, "stderr: {}", outcome.stderr);
    let reg = crate::state::load_registry(&home.registry_json()).unwrap();
    assert_eq!(reg.entries.len(), 1);
    let row = read_row(&home, WK).expect("the hook row now carries the spawn name");
    assert_eq!(row.short_id, SID[..8]);
    assert_eq!(row.origin.as_deref(), Some("spawn"));
    assert_eq!(row.model.as_deref(), Some("hook-model"));
    assert_eq!(row.node_basis.as_deref(), Some("first-turn"));
    assert_eq!(row.created_at, "2026-10-20T00:00:00Z");
    assert_eq!(row.pid, Some(4242));
}

/// Headless and once refuse with the row's own sentence before anything
/// launches.
#[test]
fn headless_and_once_refuse_with_the_rows_own_line() {
    let (dir, home) = home();
    let seams = Seams {
        mint: &|_h, _cwd, _req| Ok(SID.to_string()),
        probe: &|_s| KeeperProbe::NoListener,
        launch: &no_launch(),
        kill: &|_pid| {},
        worker_launch: test_worker_launch(),
    };
    let params = json!({"substrate": "headless"});
    let outcome = dispatch_with(
        &home,
        "pi",
        WK,
        "",
        "tester",
        dir.path(),
        &[],
        &params,
        &seams,
    );
    assert_eq!(outcome.exit_code, 2);
    // pi carries no headless sentence: the once line names its unmeasured
    // headless stance, so the fallback lands there.
    assert_eq!(
        outcome.stderr.trim(),
        keeper_arm("pi").unwrap().once_refusal
    );
}

/// A keeper socket that speaks the frame protocol enough for the arm:
/// Identify gets the reply that proves the launch, a seed connection
/// gets the composer paint, pastes are recorded and echoed back.
struct FakeKeeper {
    path: PathBuf,
    ready: Vec<u8>,
    identify_argv: Vec<String>,
    pasted: Mutex<Vec<u8>>,
}

impl FakeKeeper {
    fn new(path: &Path, ready: Vec<u8>) -> Self {
        Self::with_identify_argv(
            path,
            ready,
            vec![
                "pi".to_string(),
                "--session-id".to_string(),
                SID.to_string(),
            ],
        )
    }

    /// The argv the Identify reply reports, parsed back into the reply's
    /// session id exactly as `session_id_from_argv` reads a live keeper's.
    fn with_identify_argv(path: &Path, ready: Vec<u8>, identify_argv: Vec<String>) -> Self {
        Self {
            path: path.to_path_buf(),
            ready,
            identify_argv,
            pasted: Mutex::new(Vec::new()),
        }
    }

    fn pasted(&self) -> Vec<u8> {
        self.pasted.lock().unwrap().clone()
    }

    fn serve(&self) {
        use crate::pane_keeper::{decode, encode, Decode, Frame};
        use std::io::{Read, Write};
        let listener = std::os::unix::net::UnixListener::bind(&self.path).unwrap();
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else {
                return;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
            let mut buf: Vec<u8> = Vec::new();
            let mut saw_identify = false;
            let mut painted = false;
            loop {
                let mut chunk = [0u8; 4096];
                match stream.read(&mut chunk) {
                    Ok(0) => break,
                    Err(_) => {
                        // A quiet seed connection still gets its paint.
                        if !saw_identify && !painted {
                            let _ = stream.write_all(&encode(&Frame::Output(self.ready.clone())));
                            painted = true;
                        }
                        continue;
                    }
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                }
                loop {
                    match decode(&buf) {
                        Decode::NeedMore => break,
                        Decode::Violation(_) => return,
                        Decode::Frame(Frame::Identify, used) => {
                            buf.drain(..used);
                            saw_identify = true;
                            let reply = serde_json::json!({
                                "keeper_pid": 4242,
                                "child_pid": 4243,
                                "argv": self.identify_argv.clone(),
                            });
                            let payload = serde_json::to_vec(&reply).unwrap();
                            let _ = stream.write_all(&encode(&Frame::IdentifyReply(payload)));
                        }
                        Decode::Frame(Frame::Input(payload), used) => {
                            buf.drain(..used);
                            self.pasted.lock().unwrap().extend(payload);
                        }
                        Decode::Frame(Frame::Resize(..), used) => {
                            buf.drain(..used);
                            if !painted {
                                let _ =
                                    stream.write_all(&encode(&Frame::Output(self.ready.clone())));
                                painted = true;
                            }
                        }
                        Decode::Frame(_, used) => {
                            buf.drain(..used);
                        }
                    }
                }
                let pasted = self.pasted.lock().unwrap().clone();
                if pasted.ends_with(b"\r") {
                    // The submitted line repaints: the echo proof.
                    let _ = stream.write_all(&encode(&Frame::Output(pasted)));
                    break;
                }
            }
        }
    }
}

#[test]
fn the_keeper_thread_row_records_the_seed_it_renders() {
    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("s.sock");
    let log = tmp.path().join("k.log");
    let seeded = build_keeper_thread_entry(
        "t-seed",
        "claude",
        tmp.path(),
        "sid-1",
        42,
        None,
        &sock,
        &log,
        Some("/fno:target x-4f5b - verify-footnotes".into()),
    );
    assert_eq!(
        seeded.spawn_payload.as_deref(),
        Some("/fno:target x-4f5b - verify-footnotes"),
        "the row keeps what the lane pasted, so the attended guard can exempt it"
    );
    let bare = build_keeper_thread_entry(
        "t-bare",
        "claude",
        tmp.path(),
        "sid-2",
        42,
        None,
        &sock,
        &log,
        None,
    );
    assert_eq!(bare.spawn_payload, None);
}
