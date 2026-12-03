use super::*;
use crate::store_remote::test_primary;

fn line(ts: &str, reviewer: &str, head: &str) -> String {
    json!({
        "type": "review_attestation",
        "ts": ts,
        "data": {"reviewer": reviewer, "head_sha": head, "verdict": "pass"},
    })
    .to_string()
}

#[test]
fn the_push_stamps_the_writing_machine_and_keeps_the_original_writer() {
    let primary = test_primary::start();
    // A row already carrying a machine keeps its writer: a peer re-pushing
    // a pulled line never claims it.
    let mut foreign: Value =
        serde_json::from_str(&line("2026-10-13T09:00:00Z", "peer", "bbb")).unwrap();
    foreign["data"]["attest_machine"] = json!("foreign-machine");
    push_line(&foreign.to_string(), "github.com/o/r", &primary.remote).unwrap();
    push_line(
        &line("2026-10-13T09:00:01Z", "code-review", "ccc"),
        "github.com/o/r",
        &primary.remote,
    )
    .unwrap();
    let rows = pull_lines("github.com/o/r", &primary.remote).unwrap();
    let first: Value = serde_json::from_str(&rows[0]).unwrap();
    assert_eq!(
        first
            .pointer("/data/attest_machine")
            .and_then(Value::as_str),
        Some("foreign-machine")
    );
    // This machine's own row carries its id, whatever the host answers:
    // an unreadable host id is unknown, not a wrong stamp.
    let second: Value = serde_json::from_str(&rows[1]).unwrap();
    let machine = crate::claims::machine_id();
    assert_eq!(
        second
            .pointer("/data/attest_machine")
            .and_then(Value::as_str),
        if machine.is_empty() {
            None
        } else {
            Some(machine.as_str())
        },
    );
}

#[test]
fn push_then_pull_roundtrips_once_scoped_and_refuses_non_attestations() {
    let primary = test_primary::start();
    let wrong = json!({"type": "review_coverage", "ts": "t", "data": {}}).to_string();
    assert!(push_line(&wrong, "github.com/o/r", &primary.remote).is_err());
    let once = line("2026-10-13T09:00:00Z", "code-review", "abc123");
    push_line(&once, "github.com/o/r", &primary.remote).unwrap();
    // The same committed line hashes the same: the retry is a no-op.
    push_line(&once, "github.com/o/r", &primary.remote).unwrap();
    // Another repo's row stays scoped out of this repo's pull.
    push_line(
        &line("2026-10-13T09:00:01Z", "peer", "bbb"),
        "github.com/o/other",
        &primary.remote,
    )
    .unwrap();
    let rows = pull_lines("github.com/o/r", &primary.remote).unwrap();
    assert_eq!(rows.len(), 1);
    let val: Value = serde_json::from_str(&rows[0]).unwrap();
    assert_eq!(
        val.pointer("/data/repo").and_then(Value::as_str),
        Some("github.com/o/r")
    );
    assert_eq!(
        val.pointer("/data/head_sha").and_then(Value::as_str),
        Some("abc123")
    );
}

/// The conflict refusal byte-matches the Python exception text the
/// attest_retract golden froze (repr-style single quotes); real ancestry
/// cannot be faked from an integration process.
#[test]
fn retraction_conflict_message_matches_the_python_text() {
    assert_eq!(
        retraction_conflict_message("CLAUDE_CODE_SESSION_ID", "ancestor-session", "env-session"),
        "error: attester identity conflict on CLAUDE_CODE_SESSION_ID: process ancestry \
carries 'ancestor-session', the emitting environment carries 'env-session'. No retraction \
emitted under an identity the caller overrode."
    );
}
