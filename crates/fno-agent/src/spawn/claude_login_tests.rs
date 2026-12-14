use super::*;

// The envelope captured on 2026-09-21, verbatim in `result`.
const EXPIRED: &str = r#"{"type":"result","subtype":"success","is_error":true,"result":"Failed to authenticate: OAuth session expired and could not be refreshed","terminal_reason":"api_error"}"#;

fn fake_claude(body: &str) -> (tempfile::TempDir, Command) {
    let dir = tempfile::tempdir().unwrap();
    let stub = crate::write_exec_stub(dir.path(), "claude", &format!("#!/bin/bash\n{body}\n"));
    (dir, Command::new(&stub))
}

#[test]
fn expired_envelope_classifies_logged_out() {
    let verdict = classify(false, EXPIRED);
    assert_eq!(
        verdict,
        Login::LoggedOut(
            "Failed to authenticate: OAuth session expired and could not be refreshed".to_string()
        )
    );
}

#[test]
fn refresh_race_reads_unknown_never_logged_out() {
    let verdict = classify(
        false,
        r#"{"is_error":true,"result":"Could not refresh your login because another Claude Code process is refreshing"}"#,
    );
    assert!(matches!(verdict, Login::Unknown(_)));
}

#[test]
fn a_sleeper_hits_the_bound_and_reads_unknown() {
    // The loop, not a bare sleep: when the runner is fork-starved, a
    // bare `sleep 30` makes bash exit at once with empty output, and
    // that reads as a parse failure instead of the timeout verdict
    // this test pins. The loop has no exit, so the kill at the bound
    // always lands on a live process group.
    let (_dir, cmd) = fake_claude("while :; do sleep 30; done");
    let started = std::time::Instant::now();
    let verdict = probe(cmd, 1);
    // The sleeper never exits on its own, so any finite ceiling proves the
    // kill landed; the slack absorbs a loaded runner.
    assert!(started.elapsed() < std::time::Duration::from_secs(1 + 10));
    assert!(
        matches!(&verdict, Login::Unknown(why) if why.contains("timed out after 1s")),
        "{verdict:?}"
    );
}
