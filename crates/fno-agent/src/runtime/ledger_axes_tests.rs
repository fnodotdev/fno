use super::*;
use tempfile::TempDir;

#[test]
fn utc_iso_and_session_list_shapes() {
    assert_eq!(utc_iso(Some("junk-stamp")).as_deref(), Some("junk-stamp"));
    assert_eq!(
        utc_iso(Some("2026-07-18")).as_deref(),
        Some("2026-07-18T00:00:00+00:00"),
        "a date reads as UTC midnight"
    );
    assert_eq!(utc_iso(None), None);
    assert_eq!(
        sessions_or_unresolved(&["u2".into(), "u2".into(), "".into(), "u3".into()]),
        json!(["u2", "u3"]),
        "distinct, ordered, no blanks"
    );
    assert_eq!(
        sessions_or_unresolved(&[]),
        json!(["unresolved:no-harness-session"])
    );
}

#[test]
fn pr_sessions_reads_the_run_rows_and_classifies_infra_failures() {
    let dir = TempDir::new().unwrap();

    // A MISSING store shapes: the reason embeds the store path.
    let journal = dir.path().join("events.jsonl");
    let (out, reason) = pr_sessions(Some(&journal), 7, Some("o/r"));
    assert_eq!(out, Vec::<String>::new());
    assert_eq!(
        reason,
        Some(format!(
            "no run history at {}",
            crate::event_store::store_path(&journal).display()
        ))
    );
    assert!(!reason_is_infra_failure(reason.as_deref()));

    // A run row owning the PR resolves its sessions.
    crate::loopcheck::seed_run_rows(
        &journal,
        &[json!({"fno_id": "r1", "pr_url": "https://github.com/o/r/pull/9", "sessions": ["z1"]})],
    );
    let (out, reason) = pr_sessions(Some(&journal), 9, Some("o/r"));
    assert_eq!(out, vec!["z1"]);
    assert_eq!(reason, None);

    // A corrupt store reads as unreadable, classified infra.
    let junk = dir.path().join("junk.jsonl");
    std::fs::write(crate::event_store::store_path(&junk), "not a database").unwrap();
    let (out, reason) = pr_sessions(Some(&junk), 9, Some("o/r"));
    assert_eq!(out, Vec::<String>::new());
    assert!(reason
        .as_deref()
        .is_some_and(|r| r.starts_with("run history unreadable: ")));
    assert!(reason_is_infra_failure(reason.as_deref()));
}
