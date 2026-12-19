use super::*;

fn correction(id: &str, by: &str, kind: &str, quote: &str) -> Value {
    json!({
        "ts": "2026-11-01T00:00:00Z", "type": "agent_corrected",
        "source": "daemon", "session_id": "s1",
        "data": {"correction_id": id, "corrected_by": by, "kind": kind,
                 "quote": quote, "quote_status": "kept", "session_id": "s1", "rule_version": "v1"},
    })
}

#[test]
fn a_new_correction_drafts_once_and_an_expired_case_never_returns() {
    let tmp = tempfile::tempdir().unwrap();
    let journal = tmp.path().join("events.jsonl");
    let dir = tmp.path().join("drafts");
    for (n, row) in [
        correction("corr:1", "user", "correct", "no, use the worktree"),
        correction("corr:2", "user", "correct", "No,  use the WORKTREE"),
        correction(
            "corr:3",
            "user",
            "interrupt",
            "[Request interrupted by user]",
        ),
        correction("corr:4", "machine", "correct", "a gate said no"),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("corr:{n}");
        crate::event_store::append_envelope(&journal, &row.to_string(), Some(&id)).unwrap();
    }
    let now = SystemTime::now();

    let first = pass(&journal, &dir, now).unwrap();
    assert_eq!(first, json!({"new": 1, "open": 1, "expired": 0}));
    let hash = case_hash("no, use the worktree");
    let body = std::fs::read_to_string(dir.join(format!("{hash}.yaml"))).unwrap();
    assert!(
        body.contains("corr:1") && body.contains("needs_review"),
        "{body}"
    );

    let second = pass(&journal, &dir, now).unwrap();
    assert_eq!(second, json!({"new": 0, "open": 1, "expired": 0}));

    let later = now + EXPIRE_AFTER + Duration::from_secs(60);
    let expired = pass(&journal, &dir, later).unwrap();
    assert_eq!(expired, json!({"new": 0, "open": 0, "expired": 1}));

    std::fs::remove_file(dir.join(".watermark")).unwrap();
    let replay = pass(&journal, &dir, later).unwrap();
    assert_eq!(
        replay,
        json!({"new": 0, "open": 0, "expired": 1}),
        "a lost watermark redrafts nothing"
    );
}
