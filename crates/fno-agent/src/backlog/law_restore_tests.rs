use super::*;

fn law(id: &str, authority: &str, ts: &str) -> Value {
    json!({
        "_event_type": "operator_decision", "decision_id": id, "subject": "portal-test",
        "decision": "One pane is never a portal", "authority_source": authority,
        "scope": "project:demo", "reads": [{"cmd": "head -5 a.py"}], "ts": ts,
        "filters": {"harness": "codex"}
    })
}

fn retraction(target: &str, ts: &str) -> Value {
    json!({
        "_event_type": "decision_retracted", "retraction_id": "r-1",
        "target_decision_id": target, "subject": "portal-test", "ts": ts
    })
}

#[test]
fn restore_takes_the_hash_or_the_display_number() {
    assert!(takes_decision_token("d-abc12345"));
    assert!(takes_decision_token("D3478"));
    // A short digit tail reads as a display number, not a hash shape.
    assert!(takes_decision_token("d-142"));
    assert!(!takes_decision_token("portal-test"));
    assert!(!takes_decision_token(""));
}

#[test]
fn law_restore_re_records_a_retracted_chat_law_and_refuses_the_rest() {
    let chat = Caller::as_authority("chat_attested");
    let mut rows = vec![
        law("d-aaaa0001", "chat_attested", "2026-09-01T00:00:00Z"),
        retraction("d-aaaa0001", "2026-09-02T00:00:00Z"),
    ];
    let data = restored_data("d-aaaa0001", &rows, &chat).expect("restores");
    assert_eq!(data["supersedes"], json!("d-aaaa0001"));
    assert_eq!(data["restores"], json!("r-1"));
    assert_eq!(data["authority_source"], json!("chat_attested"));
    assert_eq!(data["decision"], json!("One pane is never a portal"));
    assert_eq!(data["reads"], json!([{"cmd": "head -5 a.py"}]));
    // A dropped filter would widen the restored law.
    assert_eq!(data["filters"], json!({"harness": "codex"}));

    // Once restored, the old id reads superseded by a restore.
    let mut restored = data.clone();
    let map = restored.as_object_mut().unwrap();
    map.insert("decision_id".into(), json!("D7"));
    restored["_event_type"] = json!("operator_decision");
    restored["ts"] = json!("2026-09-03T00:00:00Z");
    rows.push(restored.clone());
    let err = restored_data("d-aaaa0001", &rows, &chat).expect_err("twice");
    assert!(err.contains("was already restored as"), "{err}");

    // The restored row itself is live.
    let new_id = restored["decision_id"].as_str().unwrap().to_string();
    let err = restored_data(&new_id, &rows, &chat).expect_err("live");
    assert_eq!(err, format!("{new_id} is live; nothing to restore"));

    // A superuser law refuses the chat lane.
    let rows = vec![
        law("d-bbbb0002", "operator", "2026-09-01T00:00:00Z"),
        retraction("d-bbbb0002", "2026-09-02T00:00:00Z"),
    ];
    let err = restored_data("d-bbbb0002", &rows, &chat).expect_err("superuser");
    assert!(err.contains("needs superuser authority"), "{err}");
    assert!(restored_data("d-bbbb0002", &rows, &Caller::as_authority("operator")).is_ok());

    // A subject that gained a new live law since refuses.
    let rows = vec![
        law("d-cccc0003", "chat_attested", "2026-09-01T00:00:00Z"),
        retraction("d-cccc0003", "2026-09-02T00:00:00Z"),
        law("d-dddd0004", "chat_attested", "2026-09-03T00:00:00Z"),
    ];
    let err = restored_data("d-cccc0003", &rows, &chat).expect_err("rival");
    assert!(err.starts_with("d-dddd0004 is live"), "{err}");
}
