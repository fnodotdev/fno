use super::evaluate_blocker;

fn done_entry(pr: i64) -> serde_json::Value {
    serde_json::json!({
        "id": "x-blk",
        "status": "done",
        "pr_number": pr,
        "completed_at": "2026-07-02T09:12:12+00:00",
    })
}

fn epoch() -> std::time::SystemTime {
    std::time::SystemTime::UNIX_EPOCH
}

#[test]
fn stale_when_the_doc_predates_the_blocker() {
    let entry = done_entry(141);
    let v = evaluate_blocker(Some(&entry), false, "x-blk", "# plan\n", epoch(), false).unwrap();
    assert_eq!(v.verdict, "stale");
    assert_eq!(v.pr_number, Some(141));
    assert_eq!(v.blocker_id, "x-blk");
}

#[test]
fn a_marker_for_one_blocker_false_freshes_no_other() {
    // The doc carries a marker (so its mtime bumped past this blocker's
    // merge) but names a DIFFERENT blocker: the marker reconciles nothing
    // but its own id, and mtime-fresh is untrustworthy on a marked doc,
    // so the verdict biases stale.
    let entry = serde_json::json!({
        "id": "x-late",
        "status": "done",
        "pr_number": 200,
        "completed_at": "2026-07-02T09:12:12+00:00",
    });
    let v = evaluate_blocker(
        Some(&entry),
        false,
        "x-late",
        "# plan\n### x-blk landed (PR #141)\n",
        std::time::SystemTime::now(),
        true,
    )
    .unwrap();
    assert_eq!(v.verdict, "stale");
}
