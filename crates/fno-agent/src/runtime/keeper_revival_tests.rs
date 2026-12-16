use super::*;
use serde_json::json;
use std::sync::Mutex;

const SID: &str = "11111111-2222-3333-4444-555555555555";

fn agy_row() -> RegistryEntry {
    RegistryEntry {
        name: "t-revive".to_string(),
        harness: Some("agy".to_string()),
        harness_session_id: Some(SID.to_string()),
        cwd: "/tmp".to_string(),
        status: crate::AgentStatus::Exited,
        created_at: "2026-09-22T00:00:00Z".to_string(),
        ..Default::default()
    }
}

fn base_argv() -> Vec<String> {
    vec![
        "agy".to_string(),
        "--conversation".to_string(),
        SID.to_string(),
    ]
}

fn home() -> (tempfile::TempDir, crate::paths::AgentsHome) {
    let dir = tempfile::tempdir().unwrap();
    let home = crate::paths::AgentsHome::at(dir.path().join("agents"));
    std::fs::create_dir_all(home.root()).unwrap();
    std::fs::write(
        home.registry_json(),
        serde_json::to_vec(&crate::state::Registry {
            schema_version: crate::state::REGISTRY_SCHEMA_VERSION,
            entries: vec![agy_row()],
            ..Default::default()
        })
        .unwrap(),
    )
    .unwrap();
    (dir, home)
}

fn identify(keeper_pid: u32, child_pid: u32) -> Value {
    identify_for(SID, keeper_pid, child_pid)
}

fn identify_for(sid: &str, keeper_pid: u32, child_pid: u32) -> Value {
    json!({
        "keeper_pid": keeper_pid,
        "child_pid": child_pid,
        "argv": ["agy", "--conversation", sid, "--dangerously-skip-permissions"],
    })
}

/// The probe answers each listed verdict in order, then NoListener
/// forever - the shape of a probe that watches a real socket come and go.
fn probe_steps(
    steps: Vec<crate::daemon::KeeperProbe>,
) -> impl Fn(&Path) -> crate::daemon::KeeperProbe {
    let next = Mutex::new(steps.into_iter());
    move |_| {
        next.lock()
            .unwrap()
            .next()
            .unwrap_or(crate::daemon::KeeperProbe::NoListener)
    }
}

struct Harness {
    launched: Mutex<Vec<Vec<String>>>,
    killed: Mutex<Vec<u32>>,
}

impl Harness {
    fn new() -> Self {
        Self {
            launched: Mutex::new(Vec::new()),
            killed: Mutex::new(Vec::new()),
        }
    }
    fn launch(&self, spec: &LaunchSpec) -> Result<u32, String> {
        self.launched.lock().unwrap().push(spec.argv.clone());
        Ok(4242)
    }
    fn kill(&self, pid: u32) {
        self.killed.lock().unwrap().push(pid);
    }
    fn argv(&self) -> Vec<String> {
        self.launched
            .lock()
            .unwrap()
            .first()
            .cloned()
            .unwrap_or_default()
    }
}

fn events_of(home: &crate::paths::AgentsHome) -> String {
    crate::event_store::journal_text(&crate::client_commands::trace_events_path(home), &[])
}

fn read_row(home: &crate::paths::AgentsHome) -> RegistryEntry {
    crate::state::load_registry(&home.registry_json())
        .unwrap()
        .entries
        .into_iter()
        .next()
        .unwrap()
}

#[test]
fn revival_launches_the_keeper_on_the_rows_own_form_and_flips_the_row() {
    // AC1-HP
    let (dir, home) = home();
    // Pin the resolver's first rung at a legacy-named worker: the ladder's
    // lower rungs answer whatever binary the machine has (the nested fno
    // image on a build machine), and this test pins the bare spelling.
    let worker_bin = dir.path().join("fno-agent-worker");
    std::fs::write(&worker_bin, b"").unwrap();
    let saved = std::env::var_os("FNO_AGENT_WORKER_BIN");
    std::env::set_var("FNO_AGENT_WORKER_BIN", &worker_bin);
    let row = agy_row();
    let calls = Harness::new();
    let probe = probe_steps(vec![
        crate::daemon::KeeperProbe::NoListener,
        crate::daemon::KeeperProbe::Answered(identify(4242, 4243)),
        crate::daemon::KeeperProbe::Answered(identify(4242, 4243)),
    ]);
    let code = revive_with(
        &home,
        &row,
        "agy",
        SID,
        "/tmp",
        &base_argv(),
        None,
        Path::new("/state/mux/threads/t-revive.sock"),
        probe,
        |spec| calls.launch(spec),
        |pid| calls.kill(pid),
    );
    match saved {
        Some(v) => std::env::set_var("FNO_AGENT_WORKER_BIN", v),
        None => std::env::remove_var("FNO_AGENT_WORKER_BIN"),
    }
    assert_eq!(code, 0);
    let argv = calls.argv();
    assert!(argv[0].ends_with("fno-agent-worker"), "{:?}", argv[0]);
    assert_eq!(
        argv[1..].join(" "),
        format!(
            "--keeper --sock /state/mux/threads/t-revive.sock \
                 --session t-revive --pane-key {SID} --cwd /tmp -- agy --conversation {SID} \
                 --dangerously-skip-permissions"
        )
    );
    let row = read_row(&home);
    assert_eq!(row.status, crate::AgentStatus::Live);
    assert_eq!(row.substrate.as_deref(), Some("thread"));
    assert!(row.mux.is_none());
    assert_eq!(
        row.messaging_socket_path.as_deref(),
        Some("/state/mux/threads/t-revive.sock")
    );
    assert_eq!(row.pid, Some(4242), "pid is the KEEPER on a thread row");
    assert_eq!(row.keeper_child_pid, Some(4243));
    assert_eq!(row.harness_session_id.as_deref(), Some(SID));
    let events = events_of(&home);
    assert_eq!(events.matches("\"agent_resumed\"").count(), 1, "{events}");
    assert!(events.contains("\"substrate\":\"thread\""), "{events}");
}

/// Identity follows the child argv, not the mint: a bare create form
/// (agy retired its print-turn mint) answers session_id null and is
/// proven by the keeper pid alone, an id-carrying form still demands its
/// id, and a rival pid is never ours whichever way it answers.
#[test]
fn identify_proofs_a_bare_create_by_pid_and_an_id_form_by_both() {
    fn spec(child_argv: Vec<String>) -> LaunchSpec {
        LaunchSpec {
            argv: [
                vec![
                    "worker".to_string(),
                    "--keeper".to_string(),
                    "--sock".to_string(),
                    "/s".to_string(),
                    "--session".to_string(),
                    "t-a".to_string(),
                    "--pane-key".to_string(),
                    SID.to_string(),
                    "--cwd".to_string(),
                    "/tmp".to_string(),
                    "--".to_string(),
                ],
                child_argv,
            ]
            .concat(),
            sock: PathBuf::from("/s"),
            cwd: PathBuf::from("/tmp"),
            keeper_log: PathBuf::from("/l"),
            agent_name: "t-a".to_string(),
            harness: "agy".to_string(),
            session_id: SID.to_string(),
        }
    }
    fn answered(keeper_pid: u32) -> impl Fn(&Path) -> crate::daemon::KeeperProbe {
        move |_| {
            crate::daemon::KeeperProbe::Answered(json!({
                "keeper_pid": keeper_pid,
                "child_pid": 4243u32,
                "argv": ["agy", "--dangerously-skip-permissions"],
            }))
        }
    }
    let bare = spec(vec![
        "agy".to_string(),
        "--dangerously-skip-permissions".to_string(),
    ]);
    let (_, out) = launch_and_identify(&bare, answered(4242), |_| Ok(4242)).unwrap();
    assert!(matches!(
        out,
        IdentifyOutcome::Ours {
            keeper_pid: 4242,
            ..
        }
    ));
    let (_, out) = launch_and_identify(&bare, answered(999), |_| Ok(4242)).unwrap();
    assert!(matches!(
        out,
        IdentifyOutcome::Wrong {
            answered_sid: None,
            ..
        }
    ));
    let id_form = spec(vec![
        "agy".to_string(),
        "--conversation".to_string(),
        SID.to_string(),
    ]);
    // The mint rides the argv on an id form, so a null answer there is a
    // rival or a liar, never ours.
    let (_, out) = launch_and_identify(&id_form, answered(4242), |_| Ok(4242)).unwrap();
    assert!(matches!(
        out,
        IdentifyOutcome::Wrong {
            answered_sid: None,
            ..
        }
    ));
}

#[test]
fn revival_argv_rides_the_lane_default_posture() {
    // AC2-HP: the axes are retired, so the revival adds only the lane
    // default - no row pin can reach the argv.
    let base = vec![
        "cursor-agent".to_string(),
        "--resume".to_string(),
        SID.to_string(),
        "--trust".to_string(),
    ];
    let (argv, word) = revival_argv("cursor-agent", &base).unwrap();
    assert_eq!(argv, base);
    assert_eq!(word, "default");

    let (argv, word) = revival_argv("agy", &base_argv()).unwrap();
    assert!(
        argv.iter().any(|a| a == "--dangerously-skip-permissions"),
        "{argv:?}"
    );
    assert_eq!(word, "bypass");
}

#[test]
fn an_already_live_keeper_and_a_silent_one_never_launch() {
    // AC4-EDGE
    let (_dir, home) = home();
    let row = agy_row();
    let calls = Harness::new();
    let sock = Path::new("/state/mux/threads/t-revive.sock");
    let code = revive_with(
        &home,
        &row,
        "agy",
        SID,
        "/tmp",
        &base_argv(),
        None,
        sock,
        probe_steps(vec![crate::daemon::KeeperProbe::Answered(identify(
            900, 901,
        ))]),
        |spec| calls.launch(spec),
        |pid| calls.kill(pid),
    );
    assert_eq!(code, 0);
    assert!(calls.launched.lock().unwrap().is_empty());

    let calls = Harness::new();
    let code = revive_with(
        &home,
        &row,
        "agy",
        SID,
        "/tmp",
        &base_argv(),
        None,
        sock,
        probe_steps(vec![crate::daemon::KeeperProbe::Silent]),
        |spec| calls.launch(spec),
        |pid| calls.kill(pid),
    );
    assert_eq!(code, 13);
    assert!(calls.launched.lock().unwrap().is_empty());
}

#[test]
fn a_row_rebound_to_another_session_stops_the_keeper_and_keeps_the_other_writers_row() {
    // AC6-EDGE
    let (_dir, home) = home();
    let mut row = agy_row();
    let calls = Harness::new();
    // The registry row changes identity while the launch runs.
    let mutated = agy_row();
    std::fs::write(
        home.registry_json(),
        serde_json::to_vec(&crate::state::Registry {
            schema_version: crate::state::REGISTRY_SCHEMA_VERSION,
            entries: vec![mutated],
            ..Default::default()
        })
        .unwrap(),
    )
    .unwrap();
    row.harness_session_id = Some("99999999-8888-7777-6666-555555555555".to_string());
    let code = revive_with(
        &home,
        &row,
        "agy",
        "99999999-8888-7777-6666-555555555555",
        "/tmp",
        &base_argv(),
        None,
        Path::new("/state/mux/threads/t-revive.sock"),
        probe_steps(vec![
            crate::daemon::KeeperProbe::NoListener,
            crate::daemon::KeeperProbe::Answered(identify_for(
                "99999999-8888-7777-6666-555555555555",
                4242,
                4243,
            )),
            crate::daemon::KeeperProbe::Answered(identify_for(
                "99999999-8888-7777-6666-555555555555",
                4242,
                4243,
            )),
        ]),
        |spec| calls.launch(spec),
        |pid| calls.kill(pid),
    );
    assert_eq!(code, 13);
    assert_eq!(calls.killed.lock().unwrap().last(), Some(&4242));
    // Content-equal, not byte-equal: the write path re-serializes whatever
    // it read, so "as the other writer left it" is the ROW, not the bytes.
    let after = read_row(&home);
    assert_eq!(after.status, crate::AgentStatus::Exited);
    assert_eq!(after.harness_session_id.as_deref(), Some(SID));
    assert_eq!(after.name, "t-revive");
}
