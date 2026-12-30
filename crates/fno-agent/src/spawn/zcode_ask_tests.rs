use super::*;

use crate::state::Registry;

#[test]
fn create_argv_carries_the_measured_shape() {
    // The seed rides the EQUAL form, probed 2026-09-30: a dash-leading
    // prompt after bare `-p` dies in zcode's parser, and the equal form
    // binds the seed so no launcher flag can be read from it.
    let argv = build_argv(None, "seed", None, true, &[]).unwrap();
    assert_eq!(argv[0], "zcode");
    assert_eq!(argv[1], "--prompt=seed");
    assert_eq!(argv[2], "--mode");
    assert_eq!(argv[3], "yolo");
    assert_eq!(argv[4], "--output-format");
    assert_eq!(argv[5], "stream-json");
    assert!(!argv.contains(&"--resume".to_string()));
    resume_argv_resumes_by_session_id();
    passthrough_args_ride_last();
}

fn resume_argv_resumes_by_session_id() {
    let argv = build_argv(
        Some("sess_60de086c-9278-4b56-addb-39445b2e6636"),
        "continue",
        None,
        true,
        &[],
    )
    .unwrap();
    let resume_at = argv
        .iter()
        .position(|a| a == "--resume")
        .expect("resume carries the flag");
    assert_eq!(
        argv[resume_at + 1],
        "sess_60de086c-9278-4b56-addb-39445b2e6636"
    );
}

fn passthrough_args_ride_last() {
    let argv = build_argv(None, "seed", None, true, &["--verbose".to_string()]).unwrap();
    assert_eq!(argv.last().map(String::as_str), Some("--verbose"));
}

#[test]
fn fenced_args_cannot_replace_the_identity_or_posture() {
    // Passthrough is for tuning flags, not for swapping the identity or
    // the posture fno owns.
    for flag in ["--resume", "--mode=plan", "--output-format=json"] {
        let error = build_argv(None, "seed", None, true, &[flag.to_string()])
            .expect_err("an owned flag in passthrough refuses");
        assert!(error.contains("zcode headless owns"), "{flag}: {error}");
    }
}

#[test]
fn finalize_create_row_adopts_by_sid_or_pid_and_refuses_a_foreign_namesake() {
    // run_turn stamps the row pre-wait with the pid and the watch opt-in,
    // so the end write adopts the row this run holds by sid or pid, fills
    // the identity fields the stamp left default, and refuses a same-name
    // row holding neither.
    const TURN: &str = "sess_6e0f11aa-1111-4111-8111-111111111111";
    const STRANGER: &str = "sess_7a1b22bb-2222-4222-8222-222222222222";
    let mut fresh = RegistryEntry::default();
    fresh.name = "turn-name".into();
    fresh.harness = Some("zcode".into());
    fresh.substrate = Some("headless".into());
    fresh.log_path = Some("agents/logs/turn-name.jsonl".into());
    fresh.session_id = Some(TURN.into());
    fresh.harness_session_id = Some(TURN.into());
    fresh.short_id = "abc123d4".into();
    fresh.origin = Some("spawn".into());
    fresh.provider = Some("zcode".into());

    // Adopt by pid: the stamp row carries no sid yet, so the pid is what
    // names it ours; a recycled pid sitting on a foreign row must not take
    // the adopt, and fill-if-empty keeps an origin the report already wrote.
    let mut other_run = RegistryEntry::default();
    other_run.name = "other-run".into();
    other_run.pid = Some(4242);
    other_run.status = crate::AgentStatus::Exited;
    let mut stamped = RegistryEntry::default();
    stamped.name = "turn-name".into();
    stamped.harness = Some("zcode".into());
    stamped.substrate = Some("headless".into());
    stamped.pid = Some(4242);
    stamped.watch = true;
    stamped.origin = Some("adopted".into());
    let mut reg = Registry::default();
    reg.entries = vec![other_run, stamped];
    assert!(finalize_create_row(
        &mut reg,
        "turn-name",
        &fresh,
        TURN,
        4242,
        true
    ));
    assert_eq!(reg.entries.len(), 2);
    let row = reg
        .entries
        .iter()
        .find(|e| e.name == "turn-name")
        .expect("the stamp row survives");
    assert_eq!(row.status, crate::AgentStatus::Exited);
    assert_eq!(row.result, Some(crate::state::HeadlessResult::Finished));
    assert!(row.watch);
    assert_eq!(row.log_path.as_deref(), Some("agents/logs/turn-name.jsonl"));
    assert_eq!(row.harness_session_id.as_deref(), Some(TURN));
    assert_eq!(row.short_id, "abc123d4");
    assert_eq!(row.origin.as_deref(), Some("adopted"));
    let recycled = reg
        .entries
        .iter()
        .find(|e| e.name == "other-run")
        .expect("the foreign row survives");
    assert_eq!(recycled.status, crate::AgentStatus::Exited);
    assert_eq!(recycled.log_path, None);
    assert!(!recycled.watch);

    // Adopt by sid: the report joined the stamp row mid-turn, so the sid
    // names it ours even after the pid is gone.
    let mut joined = RegistryEntry::default();
    joined.name = "turn-name".into();
    joined.harness_session_id = Some(TURN.into());
    let mut reg = Registry::default();
    reg.entries = vec![joined];
    assert!(finalize_create_row(
        &mut reg,
        "turn-name",
        &fresh,
        TURN,
        4242,
        false
    ));
    let row = reg.entries.first().expect("the joined row survives");
    assert_eq!(row.status, crate::AgentStatus::Exited);
    assert_eq!(row.result, Some(crate::state::HeadlessResult::Finished));
    assert!(!row.watch);

    // Refuse arm: a same-name row holding neither this sid nor this pid is
    // a stranger's; the write refuses and the stranger is untouched.
    let mut foreign = RegistryEntry::default();
    foreign.name = "turn-name".into();
    foreign.harness_session_id = Some(STRANGER.into());
    foreign.pid = Some(9999);
    let mut reg = Registry::default();
    reg.entries = vec![foreign];
    assert!(!finalize_create_row(
        &mut reg,
        "turn-name",
        &fresh,
        TURN,
        4242,
        true
    ));
    let row = reg.entries.first().expect("the foreign row survives");
    assert_ne!(row.status, crate::AgentStatus::Exited);
    assert!(!row.watch);

    // Insert arm: nothing of this run exists, so the lane inserts its own
    // row.
    let mut reg = Registry::default();
    reg.entries = Vec::new();
    assert!(finalize_create_row(
        &mut reg,
        "turn-name",
        &fresh,
        TURN,
        4242,
        true
    ));
    assert_eq!(reg.entries.len(), 1);
    let row = reg.entries.first().expect("the lane's row lands");
    assert_eq!(row.name, "turn-name");
    assert!(row.watch);
    assert_eq!(row.result, Some(crate::state::HeadlessResult::Finished));
}
