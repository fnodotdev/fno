use super::*;
use serde_json::json;
use std::fs;
use std::os::unix::net::UnixListener;

const UUID: &str = "0a1b2c3d-4e5f-6071-8293-a4b5c6d7e8f9";

fn home_with_tail(text: &str) -> tempfile::TempDir {
    let td = tempfile::tempdir().unwrap();
    let proj = td.path().join(".claude").join("projects").join("proj");
    fs::create_dir_all(&proj).unwrap();
    let reply = json!({
        "type": "assistant",
        "message": {
            "model": "<synthetic>",
            "role": "assistant",
            "content": [{"type": "text", "text": text}]
        }
    });
    let prompt = json!({
        "type": "user",
        "message": {"role": "user", "content": [{"type": "text", "text": "continue"}]}
    });
    fs::write(
        proj.join(format!("{UUID}.jsonl")),
        format!("{reply}\n{prompt}\n"),
    )
    .unwrap();
    td
}

fn thread_row(short: &str) -> Value {
    json!({
        "name": "w", "provider": "claude", "substrate": "thread",
        "short_id": short, "claude_session_uuid": UUID,
    })
}

fn stage_live_socket(td: &std::path::Path, short: &str) -> UnixListener {
    let sessions = td.join(".claude").join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    let sock_path = td.join("live.sock");
    let listener = UnixListener::bind(&sock_path).unwrap();
    fs::write(
            sessions.join(format!("{short}.json")),
            format!(
                "{{\"jobId\":\"{short}\",\"kind\":\"bg\",\"messagingSocketPath\":\"{}\",\"sessionId\":\"s\",\"cwd\":\"/tmp\"}}",
                sock_path.to_str().unwrap()
            ),
        )
        .unwrap();
    listener
}

fn stage_job_state(td: &std::path::Path, short: &str) {
    let jobs = td.join(".claude").join("jobs").join(short);
    fs::create_dir_all(&jobs).unwrap();
    fs::write(jobs.join("state.json"), "{\"state\":\"idle\"}").unwrap();
}

/// The logout shape: the supervisor socket ANSWERS while the model
/// cannot run. The synthetic tail outranks the socket, so the row takes
/// the dead treatment (the uuid rides back for the caller to resolve the
/// same-id respawn plan in runtime/reentry.rs), never the attach arm.
#[test]
fn a_signed_out_thread_worker_takes_the_reseat_arm_even_with_a_live_socket() {
    let td = home_with_tail("Not logged in. Please run /login");
    let ch = ClaudeHome::at(td.path());
    let _listener = stage_live_socket(td.path(), "7c5dcf5d");
    stage_job_state(td.path(), "7c5dcf5d");
    let (argv, claim) =
        claude_resume_argv_with_truth(&ch, &thread_row("7c5dcf5d"), "w", |_| None).unwrap();
    assert_eq!(
        claim.as_deref(),
        Some(UUID),
        "the dead treatment carries the uuid"
    );
    assert_eq!(argv.first(), Some(&"claude".to_string()));
    assert_eq!(argv.get(1), Some(&"--resume".to_string()));
}

/// Signed out with no respawn target (no job state on disk): refuse
/// naming the logout, never the misleading "is live".
#[test]
fn a_signed_out_row_without_a_respawn_target_refuses_naming_the_logout() {
    let td = home_with_tail("Not logged in. Please run /login");
    let ch = ClaudeHome::at(td.path());
    let _listener = stage_live_socket(td.path(), "7c5dcf5d");
    let outcome = claude_resume_argv_with_truth(&ch, &thread_row("7c5dcf5d"), "w", |_| None);
    assert_eq!(outcome, Err(13));
}
