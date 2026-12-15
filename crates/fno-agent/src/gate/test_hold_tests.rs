// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;
use crate::census::test_proc_row as row;

/// The lift announcement must not promise agent sessions their test
/// runs back: the run door still refuses them (CI is the gate;
/// `test:priority` is the only lift), and the 2026-11-10 all-clear
/// read to a worker as a broken wrapper (the exit-86 filing). The body
/// that reaches the bus names the standing refusal and its lever.
#[test]
fn the_lift_announcement_does_not_promise_agent_test_runs() {
    // The home sits at <dir>/agents, the incident_claim fixture's
    // shape: a home pinned directly at a temp subdir resolves its bus
    // to the SHARED temp-dir-root bus, where every from_env-pinned
    // test's fleet-incident sends collect and the rolling-hour limit
    // then refuses the send under test.
    let dir = tempfile::TempDir::new().unwrap();
    let home = crate::paths::AgentsHome::at(dir.path().join("agents"));
    std::fs::create_dir_all(home.root()).unwrap();
    let _home = crate::AgentsHomeEnvGuard::set(home.root());
    let path = home.test_pause_json();
    // The announce send writes the bus row and reads the registry
    // store: pre-create the bus directory and seat a registry, or the
    // send fails and the assertion would measure the fixture, not the
    // announcement.
    std::fs::create_dir_all(dir.path().join("db/mail/bus")).unwrap();
    // The write refuses an unresolvable row ("no resolvable handle"), the
    // read refuses a row without an identity token ("no valid identity
    // token": harness, lowercase), and the send refuses an empty audience,
    // so seat one busy entry the way the hold test does: a harness, a
    // session id, Busy.
    let mut entry = crate::state::RegistryEntry::default();
    entry.status = crate::AgentStatus::Busy;
    entry.harness = Some("claude".into());
    entry.harness_session_id = Some("lift-audience-sess".into());
    crate::state::update_registry(&home.registry_json(), |r| r.entries.push(entry)).unwrap();
    // A pause record an older build wrote is what makes this pass a
    // lift rather than a first hold.
    write_state(
        &path,
        &PauseState {
            generation: 7,
            paused: vec![],
            announced: None,
        },
    )
    .unwrap();
    let outcome = reconcile(&home).unwrap();
    assert!(outcome.lifted, "the hold must read as lifted: {outcome:?}");
    outcome
        .announced
        .as_ref()
        .unwrap_or_else(|| panic!("the lift announces: {outcome:?}"));
    let bus = std::fs::read_to_string(crate::mail_paths::bus_log_path(dir.path()))
        .expect("the announcement lands on the bus");
    assert!(
        bus.contains("test:priority"),
        "the all-clear must name the standing agent refusal and its lift lever: {bus}"
    );
}

/// A held fleet test run ends (SIGKILL, not SIGSTOP) within one
/// reconcile pass, and the pid-anchored claims it held (`build:cargo`,
/// a run slot) admit a waiting build at once. The selection matrix the
/// hold kills on (root detection, subtree, spare) travels with it: one
/// end-to-end pass over the surface, nothing unguarded.
#[test]
fn a_hold_ends_fleet_test_subtrees_and_frees_their_claims() {
    use std::os::unix::process::ExitStatusExt as _;

    // The selection matrix the kill runs on: root detection, whole
    // subtree, the spare set.
    assert!(is_test_root("/Users/u/.cargo/bin/cargo test -p fno-agent"));
    assert!(is_test_root("cargo +nightly nextest run"));
    assert!(is_test_root("/venv/bin/python3 /venv/bin/pytest cli/tests"));
    assert!(is_test_root("python3 -m pytest -x"));
    assert!(!is_test_root("cargo build -p fno"));
    assert!(!is_test_root("fno-agent test-run -- cargo test"));
    assert!(!is_test_root("python3 script.py pytest"));
    let table = vec![
        row(10, 1, "claude"),
        row(11, 10, "bash"),
        row(12, 11, "cargo test -p fno-agent"),
        row(13, 12, "rustc --crate-name fno_agent"),
        row(14, 12, "target/debug/deps/fno_agent-abc"),
        row(20, 1, "zsh"),
        row(21, 20, "cargo test"),
        row(30, 10, "python3 -m pytest"),
    ];
    let fleet: HashSet<u32> = [10].into();
    assert_eq!(pick(&table, &fleet, &HashSet::new()), vec![12, 13, 14, 30]);
    let spare: HashSet<u32> = [30].into();
    assert_eq!(pick(&table, &fleet, &spare), vec![12, 13, 14]);

    let root = std::env::temp_dir().join(format!("fno-test-hold-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("bin")).unwrap();
    // The home sits at <root>/agents so the hold's bus lands under
    // <root>, isolated from every other test's fleet-incident sends on
    // the shared temp-dir-root bus (the incident_claim fixture's
    // shape). Pre-create the bus directory the send writes.
    let home = crate::paths::AgentsHome::at(root.join("agents"));
    std::fs::create_dir_all(home.root()).unwrap();
    std::fs::create_dir_all(root.join("db/mail/bus")).unwrap();
    // A real binary named `cargo` that naps. A shebang script will not
    // do: the process table shows the interpreter's argv (`/bin/sh
    // <path>/cargo test ...`), which `is_test_root` never matches.
    let shim = root.join("bin/cargo");
    let source = root.join("bin/shim.rs");
    std::fs::write(
        &source,
        "fn main() { std::thread::sleep(std::time::Duration::from_secs(30)); }\n",
    )
    .unwrap();
    let built = std::process::Command::new("rustc")
        .arg("-o")
        .arg(&shim)
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "rustc failed: {}",
        String::from_utf8_lossy(&built.stderr)
    );
    let mut child = std::process::Command::new(&shim)
        .args(["test", "-p", "held-crate"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();

    let _home = crate::AgentsHomeEnvGuard::set(home.root());
    let mut visible = false;
    for _ in 0..50 {
        let (table, _) = crate::census::process_table();
        if table
            .iter()
            .any(|r| r.pid == pid && is_test_root(&r.command))
        {
            visible = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(visible, "the shim never surfaced as a fleet test root");

    let mut entry = crate::state::RegistryEntry::default();
    entry.name = "held-run-worker".into();
    entry.status = crate::AgentStatus::Busy;
    entry.pid = Some(pid);
    entry.pid_start_time = crate::daemon::process_start_time(pid);
    // The announce read refuses a row without an identity token: the
    // lowercase harness name is what makes this row loadable.
    entry.harness = Some("claude".into());
    entry.harness_session_id = Some("held-run-sess".into());
    crate::state::update_registry(&home.registry_json(), |r| r.entries.push(entry)).unwrap();

    crate::fleet_incident::write_transition_with_metadata(
        &fleet_incident::fleet_stop_path(&home),
        "stopped",
        Some("drill"),
        Some("the user"),
        fleet_incident::SCOPES
            .iter()
            .map(|s| s.to_string())
            .collect(),
        fleet_incident::RecordMetadata::default(),
    )
    .unwrap();

    // The run's slots, anchored to its pid exactly as the admission
    // doors write them.
    let holder = format!("cargo:{}:{}", pid, root.display());
    let opts = |reason: &'static str| crate::claims::AcquireOpts {
        pid: Some(pid),
        reason: Some(reason.into()),
        root: Some(root.clone()),
        ..Default::default()
    };
    assert!(matches!(
        crate::claims::acquire("build:cargo", &holder, opts("held build")),
        crate::claims::AcquireOutcome::Acquired(_)
    ));
    assert!(matches!(
        crate::claims::acquire("test:cargo-run:0", &holder, opts("held slot")),
        crate::claims::AcquireOutcome::Acquired(_)
    ));

    let outcome = reconcile(&home).unwrap();
    assert_eq!(outcome.paused, 0, "a hold must never pause: {outcome:?}");
    let status = child.wait().unwrap();
    // This pass or the machine's own watcher may have ended the run; the
    // contract under test is that a held run ends by SIGKILL and its
    // slots free, not which process delivered the signal.
    assert!(
        outcome.killed >= 1 || status.signal() == Some(libc::SIGKILL),
        "the hold must end the run: {outcome:?} status {status:?}"
    );

    // The reaped pid frees its no-TTL claims: a waiting build admits at
    // once instead of queueing behind the corpse.
    for key in ["build:cargo", "test:cargo-run:0"] {
        let mut next = opts("waiting build");
        next.pid = Some(std::process::id());
        assert!(
            matches!(
                crate::claims::acquire(key, "cargo:next", next),
                crate::claims::AcquireOutcome::Acquired(_)
            ),
            "{key} did not free within one tick"
        );
    }

    // The hold announcement scopes the all-clear's reach like the lift
    // does: an agent told to wait for the all-clear must read there what
    // the all-clear does and does not restore. Surface the send's own
    // verdict first: a bus read can only name NotFound, never why.
    outcome
        .announced
        .as_ref()
        .unwrap_or_else(|| panic!("the hold announces: {outcome:?}"));
    let dot_fno = home.root().parent().unwrap_or(home.root()).to_path_buf();
    let bus = std::fs::read_to_string(crate::mail_paths::bus_log_path(&dot_fno))
        .expect("the hold announcement lands on the bus");
    assert!(
        bus.contains("test:priority"),
        "the hold announcement must name the standing agent refusal and its lift lever: {bus}"
    );
    // A hold the text leaves out reads as open: the 2026-11-19 drill's
    // four-scope stop announced tests alone.
    for held in [
        "spawns (",
        "tests (",
        "merges (",
        "loops (",
        "next turn end",
    ] {
        assert!(
            bus.contains(held),
            "the hold announcement must name {held:?}: {bus}"
        );
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_lift_reruns_only_cancels_that_keep_a_head_red() {
    use crate::ci_tier::Head;
    let head = |in_flight: Vec<u64>, cancelled: Vec<u64>, failed| Head {
        in_flight,
        cancelled,
        failed,
        ..Head::default()
    };
    let named: HashSet<u64> = [2].into();
    assert_eq!(
        stranded(&head(vec![], vec![1, 2, 3], false), &named),
        vec![1, 3]
    );
    assert!(stranded(&head(vec![9], vec![1], false), &named).is_empty());
    assert!(stranded(&head(vec![], vec![1], true), &named).is_empty());
}
