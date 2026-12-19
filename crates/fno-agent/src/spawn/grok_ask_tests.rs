use super::build_argv;

#[test]
fn fenced_args_cannot_replace_the_grok_session_identity() {
    for flag in [
        "--session-id=other",
        "-s",
        "--resume",
        "-r",
        "--continue",
        "-c",
        "--fork-session",
        "--restore-code",
    ] {
        let error = build_argv(
            "12345678-1234-4234-8234-123456789abc",
            "hello",
            "fno",
            None,
            None,
            false,
            None,
            &[flag.into()],
        )
        .unwrap_err();
        assert!(error.contains("session identity"), "{flag}: {error}");
    }
}

#[test]
fn fenced_args_cannot_replace_grok_model_effort_or_permission_posture() {
    for flag in [
        "--model=other",
        "-m",
        "-mother",
        "--reasoning-effort=low",
        "--effort",
        "--permission-mode=acceptEdits",
        "--always-approve",
    ] {
        let error = build_argv(
            "12345678-1234-4234-8234-123456789abc",
            "hello",
            "fno",
            None,
            None,
            false,
            None,
            &[flag.into()],
        )
        .unwrap_err();
        assert!(error.contains("grok headless owns"), "{flag}: {error}");
    }
}
