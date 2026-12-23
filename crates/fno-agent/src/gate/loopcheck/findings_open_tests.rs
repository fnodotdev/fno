use super::*;

/// The row PR 1523 merged on: one review, then more than 100 changed lines.
/// It was read, so it is a missing review and refuses. The same words over a
/// failed read name the record that did not answer.
#[test]
fn a_stale_review_refuses_and_a_failed_read_is_named() {
    let stale = json!({
        "coverage": "uncovered",
        "review_state": "unreviewed",
        "head_sha": "074b96bb",
        "rounds_used": 1,
        "verdicts": [{"name": "code-review", "verdict": "stale", "freshness": "stale"}],
    });
    assert_eq!(
        covered_conjuncts(&stale, "074b96bb", true, false),
        (false, "uncovered")
    );
    assert_eq!(unread_record(&stale, "recomputed", "", false, false), None);

    // No journal is no review on record. A journal that is there and does not
    // open is a failed read.
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("events.jsonl");
    assert_eq!(unread_journal(&[&journal]), None);
    std::fs::write(dir.path().join("events.db"), "not a database, at all").unwrap();
    assert!(unread_journal(&[&journal]).is_some_and(|why| why.contains("review journal")));

    let named = |row: &Value, recompute: &str, reviews: &str, payload: bool, label: bool| {
        unread_record(row, recompute, reviews, payload, label).unwrap_or_default()
    };
    let unknown = json!({"coverage": "unknown"});
    assert!(named(&unknown, "", "", false, false).contains("review record"));
    let covered = json!({"coverage": "covered"});
    assert!(named(&covered, "recomputed", "", false, false).contains("posture"));
    let why = "recompute unavailable: no answer";
    assert!(named(&stale, why, "", false, false).contains("recomputed at this head"));
    assert_eq!(
        named(&stale, "", "reviews read unavailable: x", false, false),
        "reviews read unavailable: x"
    );
    assert!(named(&stale, "", "", true, false).contains("file list"));
    assert_eq!(named(&stale, "", "", false, true), LABEL_UNREAD);
}

#[test]
fn the_findings_open_word_alone_keeps_a_row_uncovered() {
    let row = serde_json::json!({"coverage": "covered", "review_state": "findings_open"});
    assert_eq!(
        covered_conjuncts(&row, "", false, false),
        (false, "uncovered")
    );
    // The person gate rides this declaration (G3 is shrink-only): with
    // review.human = always the row conjunct reads the owed word from
    // the same verdicts the coverage row already classifies, fail-closed
    // on authorship, and a stale approval never satisfies.
    let covered_row = |verdicts: Value| {
        serde_json::json!({
            "coverage": "covered",
            "review_state": "reviewed",
            "head_sha": "h1",
            "verdicts": verdicts,
        })
    };
    let verdict = |author: bool, verdict_word: &str| {
        serde_json::json!({
            "name": "bob",
            "verdict": verdict_word,
            "human_approval": true,
            "author_approval": author,
        })
    };
    let row = covered_row(json!([]));
    assert_eq!(
        covered_conjuncts(&row, "h1", false, true),
        (false, "human_approval_owed")
    );
    let row = covered_row(json!([verdict(false, "reviewed")]));
    assert_eq!(covered_conjuncts(&row, "h1", false, true), (true, ""));
    let row = covered_row(json!([verdict(true, "reviewed")]));
    assert_eq!(
        covered_conjuncts(&row, "h1", false, true),
        (false, "human_approval_owed")
    );
    let row = covered_row(json!([verdict(false, "stale")]));
    assert_eq!(
        covered_conjuncts(&row, "h1", false, true),
        (false, "human_approval_owed")
    );
}
