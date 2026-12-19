use super::*;

#[test]
fn door_spec_parses_stores_and_refuses_an_unknown_door() {
    let mut at = LawAt::default();
    at.commands.push("fno agent mail send *".into());
    at.set_door("send:by-name:*").unwrap();
    at.set_door("send:@*").unwrap();
    let err = at.set_door("spawn").unwrap_err().0;
    assert!(err.contains("already names send"), "{err}");
    let err = LawAt::default().set_door("teleport").unwrap_err().0;
    assert!(err.contains("send|spawn|merge"), "{err}");

    let mut row = Map::new();
    at.write(&mut row);
    let back = LawAt::of(&Value::Object(row));
    assert_eq!(back, at);
    assert_eq!(
        back.door.as_ref().unwrap().subjects,
        vec!["by-name:*", "@*"]
    );
    assert_eq!(LawAt::of(&json!({"decision": "x"})), LawAt::default());
}

#[test]
fn a_name_recipient_carries_a_by_name_subject_and_an_id_does_not() {
    assert_eq!(send_subjects("nova"), ["nova", "by-name:nova"]);
    let uuid = "0e0b4dc7-e6b9-454a-b0dc-ebc0a2dd33a6";
    assert_eq!(send_subjects(uuid), [uuid]);
    assert_eq!(send_subjects("a8a39a7a"), ["a8a39a7a"]);
    assert_eq!(send_subjects("fno/quiet-recovery"), ["fno/quiet-recovery"]);
}

#[test]
fn law_fires_at_actions_count_per_law_and_a_quiet_window_is_null() {
    let td = tempfile::TempDir::new().unwrap();
    let journal = td.path().join("events.jsonl");
    let hour_ago = chrono::Utc::now().timestamp_millis() - 3_600_000;
    assert_eq!(
        fires_with(&[journal.clone()], hour_ago, &HashMap::new()),
        Value::Null
    );
    let span = |n: u8, law: Option<&str>, event: &str, sid: &str| {
        json!({
                "ts": chrono::Utc::now().to_rfc3339(), "type": "decision_span", "source": "target",
                "data": {"span_kind": "rule", "rule": "r", "law": law, "event": event,
                         "verdict": "warn", "trace": {"trace_id": "none", "span_id": format!("s-{n}"), "actor_kind": "worker",
                                   "comms": "chat", "actor_session": sid}},
            })
            .to_string()
    };
    for line in [
        span(1, Some("d-e952ed19"), "door:send", "a1b2c3d4-0000"),
        span(2, Some("d-e952ed19"), "door:send", "a1b2c3d4-0000"),
        span(3, Some("d-e952ed19"), "prompt", "ffff0000-0000"),
        span(4, None, "pre-tool", "ffff0000-0000"),
    ] {
        crate::event_store::append_envelope(&journal, &line, None).unwrap();
    }
    let labels = HashMap::from([("d-e952ed19".to_string(), "D1051".to_string())]);
    assert_eq!(
        fires_with(&[journal.clone()], hour_ago, &labels),
        json!("D1051 x2 (sessions a1b2c3d4)"),
        "a prompt fire and a law-less rule are not law fires at an action"
    );
    let from_now = chrono::Utc::now().timestamp_millis() + 60_000;
    assert_eq!(
        fires_with(&[journal], from_now, &labels),
        Value::Null,
        "a fire before the previous beat is not reported again"
    );
}
