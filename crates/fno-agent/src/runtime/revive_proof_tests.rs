use super::*;
use std::fs;
use std::path::PathBuf;

fn tmpdir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "revive-proof-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Stage one session record: the fork's job, kind bg, with a sessionId.
fn stage_session(home: &PathBuf, job: &str, uuid: &str) {
    let sessions = ClaudeHome::at(home).sessions_dir();
    fs::create_dir_all(&sessions).unwrap();
    let record = format!(
        r#"{{"jobId":"{job}","kind":"bg","sessionId":"{uuid}","messagingSocketPath":null}}"#
    );
    fs::write(sessions.join("101.json"), record).unwrap();
}

fn stage_transcript(home: &PathBuf, uuid: &str, body: &str) {
    let dir = ClaudeHome::at(home).projects_dir().join("-tmp-work");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(format!("{uuid}.jsonl")), body).unwrap();
}

fn stage_state(home: &PathBuf, job: &str, state: &str) {
    let dir = ClaudeHome::at(home).jobs_dir_for(job);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("state.json"),
        format!(r#"{{"state":"{state}","updatedAt":null}}"#),
    )
    .unwrap();
}

#[test]
fn refuses_a_fork_that_never_wrote_a_transcript() {
    let home = tmpdir();
    stage_session(&home, "7c5dcf5d", "sess-1");
    stage_state(&home, "7c5dcf5d", "blocked");
    let v = verify(
        &ClaudeHome::at(&home),
        "7c5dcf5d",
        Duration::from_millis(150),
        Duration::from_millis(25),
    );
    assert_eq!(v["ok"], false);
    assert_eq!(v["job_state"], "blocked");
    assert!(v["reason"].as_str().unwrap().contains("transcript absent"));
}

#[test]
fn passes_once_transcript_and_live_state_arrive() {
    let home = tmpdir();
    stage_session(&home, "7c5dcf5d", "sess-1");
    stage_state(&home, "7c5dcf5d", "idle");
    stage_transcript(&home, "sess-1", "{}");
    let v = verify(
        &ClaudeHome::at(&home),
        "7c5dcf5d",
        Duration::from_secs(2),
        Duration::from_millis(25),
    );
    assert_eq!(v["ok"], true);
    assert!(v["transcript"].as_str().unwrap().ends_with("sess-1.jsonl"));
}

#[test]
fn refuses_when_state_stays_wedged_despite_a_transcript() {
    let home = tmpdir();
    stage_session(&home, "7c5dcf5d", "sess-1");
    stage_state(&home, "7c5dcf5d", "blocked");
    stage_transcript(&home, "sess-1", "{}");
    let v = verify(
        &ClaudeHome::at(&home),
        "7c5dcf5d",
        Duration::from_millis(150),
        Duration::from_millis(25),
    );
    assert_eq!(v["ok"], false);
    assert!(v["reason"].as_str().unwrap().contains("transcript present"));
}
