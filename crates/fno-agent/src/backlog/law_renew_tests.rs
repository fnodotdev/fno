use super::*;

fn law(id: &str, authority: &str) -> Value {
    json!({
        "_event_type": "operator_decision", "decision_id": id, "subject": "quiet-hours",
        "decision": "No pushes at night", "authority_source": authority,
        "scope": "project:demo", "strength": "warn", "ts": "2026-09-01T00:00:00Z"
    })
}

#[test]
fn renew_supersedes_the_live_law_with_a_new_end_and_refuses_the_rest() {
    let chat = Caller::as_authority("chat_attested");
    let rows = vec![law("d-aaaa0001", "chat_attested")];
    for token in ["quiet-hours", "d-aaaa0001"] {
        let data = renewed_data(token, "2026-12-01", &rows, &chat).expect("renews");
        assert_eq!(data["supersedes"], json!("d-aaaa0001"));
        assert_eq!(data["until"], json!("2026-12-01"));
        assert_eq!(data["strength"], json!("warn"));
        assert_eq!(data["decision"], json!("No pushes at night"));
    }

    let err = renewed_data("nope", "2026-12-01", &rows, &chat).expect_err("none");
    assert!(err.contains("no live decision matches"), "{err}");

    let rows = vec![law("d-bbbb0002", "operator")];
    let err = renewed_data("quiet-hours", "2026-12-01", &rows, &chat).expect_err("superuser");
    assert!(err.contains("needs superuser authority"), "{err}");

    assert_eq!(parse_until("2026-12-01").as_deref(), Ok("2026-12-01"));
    assert!(parse_until("soon").is_err());
}
