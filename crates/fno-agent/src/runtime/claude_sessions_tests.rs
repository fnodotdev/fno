use super::*;
use crate::pane_stop::SessionHolder;
use crate::state::RegistryEntry;
use crate::AgentStatus;

fn claude_row(status: AgentStatus) -> RegistryEntry {
    RegistryEntry {
        name: "row".into(),
        legacy_provider: "claude".into(),
        status,
        claude_session_uuid: Some("3228ccad-c078-4b53-a8c9-7199b831eae4".into()),
        ..Default::default()
    }
}

fn ladder(entry: &RegistryEntry) -> RowLiveness {
    let no_sockets = std::collections::HashMap::new();
    row_liveness_with_indexed(entry, &no_sockets, None, |_| Some("working".into()))
}

// Measured 2026-09-14: 7 of 23 stored-exited rows served alive because a
// transcript tail still read `working` long after the worker stopped.
#[test]
fn a_working_transcript_does_not_outrank_a_recorded_exit() {
    assert_eq!(
        ladder(&claude_row(AgentStatus::Exited)),
        RowLiveness::Unknown
    );
    let mut stamped = claude_row(AgentStatus::Orphaned);
    stamped.exited_at = Some("2026-08-01T00:00:02Z".into());
    assert_eq!(ladder(&stamped), RowLiveness::Unknown);
}

// The comeback rung: a transcript written past the exit stamp
// un-ratchets a false reconcile exit, while a transcript that stayed
// quiet after the stamp (a real stop) keeps the ladder silent.
#[test]
fn a_transcript_written_past_the_exit_stamp_answers_alive() {
    let td = tempfile::tempdir().unwrap();
    let path = td.path().join("t.jsonl");
    std::fs::write(&path, b"{}").unwrap();
    let exited_s: i64 = 1_767_225_600; // 2026-01-01T00:00:00Z
    let set_mtime = |secs: i64| {
        let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_times(
            std::fs::FileTimes::new()
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs as u64)),
        )
        .unwrap();
    };
    let row = |mtime_s: i64| {
        let mut e = claude_row(AgentStatus::Exited);
        e.exited_at = Some("2026-01-01T00:00:00Z".into());
        e.transcript_path = Some(path.display().to_string());
        set_mtime(mtime_s);
        e
    };
    // A write inside the comeback margin: a deliberate stop's own
    // teardown lands here, so silence holds.
    assert_eq!(ladder(&row(exited_s + 10)), RowLiveness::Unknown);
    // A write past the margin: the session is still going.
    assert_eq!(ladder(&row(exited_s + 125)), RowLiveness::Alive);
}

// ──: session records name the live holder ────────────────────

const T0: &str = "Mon Sep 21 16:27:44 2026"; // epoch 1_790_008_064
const T0_MS: i64 = 1_790_008_064_000;

fn record_json(pid: u32, session: &str, proc_start: &str, kind: &str) -> String {
    format!(r#"{{"pid":{pid},"sessionId":"{session}","procStart":"{proc_start}","kind":"{kind}"}}"#)
}

fn stage(dir: &std::path::Path, name: &str, body: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(name), body).unwrap();
}

const SID: &str = "aaaaaaaa-1111-2222-3333-444444444444";

/// AC11-ERR: a gone pid, a recycled pid (procStart an hour off), an
/// unparseable procStart on a live pid, and an unreadable dir each
/// answer their own shape.
#[test]
fn x1530_ac11_gone_recycled_unparseable_and_unreadable_each_answer() {
    let tmp = tempfile::tempdir().unwrap();
    let sessions = tmp.path().join("sessions");
    stage(
        &sessions,
        "101.json",
        &record_json(101, SID, T0, "interactive"),
    );
    stage(
        &sessions,
        "102.json",
        &record_json(102, SID, T0, "interactive"),
    );
    stage(
        &sessions,
        "103.json",
        &record_json(103, SID, "not a date", "interactive"),
    );
    let dirs = vec![sessions.clone()];
    let probe = |pid: u32| match pid {
        101 => None,                    // gone: crash leftover
        102 => Some(T0_MS + 3_600_000), // recycled: an hour off
        103 => Some(T0_MS),             // live, procStart unparseable
        _ => None,
    };
    let answer = session_record_holder(&dirs, SID, &probe);
    assert!(
        matches!(
            &answer,
            SessionHolder::Unmeasured(text)
                if text.contains("pid 103") && text.contains("not a date")
        ),
        "{answer:?}"
    );

    // And with the unparseable record removed, the dir holds only a
    // gone pid and a recycled pid: NotHeld, with the dir counted.
    std::fs::remove_file(sessions.join("103.json")).unwrap();
    let answer = session_record_holder(&dirs, SID, &probe);
    match answer {
        SessionHolder::NotHeld(why) => assert!(why.contains("(1 record dir read)"), "{why}"),
        other => panic!("expected NotHeld, got {other:?}"),
    }
}

/// holder_json: NotHeld and Unmeasured never read held true - Unmeasured
/// prints held null, and neither is a cancellation.
#[test]
fn holder_json_never_reads_unmeasured_or_not_held_as_held() {
    let not_held = holder_json(&SessionHolder::NotHeld("no record".into()));
    assert_eq!(not_held["held"], serde_json::json!(false));
    assert_eq!(not_held["proven"], serde_json::json!(false));
    assert!(not_held["pid"].is_null());

    let unmeasured = holder_json(&SessionHolder::Unmeasured("procStart bad".into()));
    assert_eq!(unmeasured["held"], serde_json::json!(null));
    assert_eq!(unmeasured["proven"], serde_json::json!(false));
    assert!(unmeasured["pid"].is_null());
}
