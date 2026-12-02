use super::{lead_wake_clause, try_resume_codex_goal_on_wake};

#[test]
fn only_an_admitted_non_successor_codex_wake_resumes_without_dispatch() {
    let mut called = false;
    let absent = try_resume_codex_goal_on_wake(false, false, Some("codex"), || {
        called = true;
        Ok(serde_json::json!({"status": "active"}))
    })
    .unwrap();
    assert!(absent.is_none());
    assert!(!called, "no admitted wake means no provider action");

    let resumed = try_resume_codex_goal_on_wake(true, false, Some("codex"), || {
        Ok(serde_json::json!({"status": "active"}))
    })
    .unwrap();
    assert_eq!(resumed.unwrap()["status"], "active");
    assert!(
        try_resume_codex_goal_on_wake(true, true, Some("codex"), || {
            Ok(serde_json::json!({"status": "active"}))
        })
        .unwrap()
        .is_none()
    );
    assert!(
        try_resume_codex_goal_on_wake(true, false, Some("claude"), || {
            Ok(serde_json::json!({"status": "active"}))
        })
        .unwrap()
        .is_none()
    );
    assert!(matches!(
        try_resume_codex_goal_on_wake(true, false, Some("codex"), || {
            Err("unreadable goal".to_string())
        }),
        Err(error) if error == "unreadable goal"
    ));
}

#[test]
fn a_mail_wake_names_the_matched_inbox_and_its_ack() {
    let clause = lead_wake_clause(Some("mail"), Some("aa11bb22"));
    assert!(
        clause.contains("mail unread --name aa11bb22"),
        "the drain must read the matched inbox, not a derived one: {clause}"
    );
    assert!(
        clause.contains("mail ack <id> --name aa11bb22"),
        "an unacked row re-wakes the scope: {clause}"
    );
}
