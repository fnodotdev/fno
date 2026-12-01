use super::*;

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
