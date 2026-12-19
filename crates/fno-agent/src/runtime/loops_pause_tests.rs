use super::*;
use std::fs;

#[test]
fn malformed_or_incomplete_sentinels_fail_closed() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("loops-paused.json");
    fs::write(&path, "not json").unwrap();
    assert!(read_state_at(&path, 1).is_paused());
    fs::write(&path, r#"{"who":"op"}"#).unwrap();
    assert!(read_state_at(&path, 1).is_paused());
}

fn stopped_record(gen: u64) -> crate::fleet_incident::IncidentRecord {
    crate::fleet_incident::IncidentRecord {
        version: crate::fleet_incident::STATE_VERSION,
        state: "stopped".into(),
        generation: gen,
        changed_at: "2026-09-13T01:07:00Z".into(),
        changed_by: "op".into(),
        reason: "load 385".into(),
        holds: vec!["spawns".into(), "tests".into()],
        source: Some("file".into()),
        target: None,
        expires_at: None,
        origin: None,
        mail: None,
        mail_session_id: None,
        now: false,
    }
}

#[test]
fn combine_blocks_on_manual_when_the_fleet_is_clear() {
    let paused = PauseState::Paused {
        who: "op".into(),
        paused_at: 1,
        expires_at: None,
        reason: None,
    };
    let clear_record = crate::fleet_incident::IncidentRecord {
        version: crate::fleet_incident::STATE_VERSION,
        state: "clear".into(),
        generation: 2,
        changed_at: String::new(),
        changed_by: String::new(),
        reason: String::new(),
        holds: Vec::new(),
        source: Some("file".into()),
        target: None,
        expires_at: None,
        origin: None,
        mail: None,
        mail_session_id: None,
        now: false,
    };
    let combined = combine(&paused, crate::fleet_incident::Verdict::Clear(clear_record));
    assert_eq!(
        combined,
        DispatchPause::Manual {
            state: "paused".into(),
            detail: "loops paused by op".into(),
        }
    );
    assert_eq!(combined.skip_reason(), "loops_paused");
}

#[test]
fn combine_fails_closed_on_an_unavailable_fleet_record() {
    let combined = combine(
        &PauseState::Clear,
        crate::fleet_incident::Verdict::Unavailable("unreadable: boom".into()),
    );
    assert!(combined.is_paused());
    assert_eq!(combined.skip_reason(), "fleet_stop_unavailable");
    assert!(combined.detail().contains("boom"));
}

#[test]
fn pause_all_breaker_keeps_the_legacy_loop_skip_token() {
    let mut record = stopped_record(8);
    record.holds = vec!["spawns".into(), "loops".into()];
    record.origin = Some("pause-all".into());
    record.reason = "pause-all by operator".into();
    let combined = combine(
        &PauseState::Clear,
        crate::fleet_incident::Verdict::Stopped(record),
    );

    assert_eq!(combined.skip_reason(), "loops_paused");
    assert_eq!(
        combined,
        DispatchPause::Manual {
            state: "paused".into(),
            detail: "loops paused by op: pause-all by operator".into(),
        }
    );
}

#[test]
fn mail_owner_uses_the_full_harness_session_id() {
    let id = "0a1b2c3d-4e5f-6071-8293-a4b5c6d7e8f9";
    assert_eq!(
        mail_session_id_from_whoami(&json!({"harness_session_id": id})),
        Some(id.to_string())
    );
    assert_eq!(
        mail_session_id_from_whoami(&json!({
            "session": {"raw": {"codex_thread_id": "ses_MixedCase"}}
        })),
        Some("ses_MixedCase".to_string())
    );
    assert_eq!(
        mail_session_id_from_whoami(&json!({"fno_id":"short"})),
        None
    );
}
