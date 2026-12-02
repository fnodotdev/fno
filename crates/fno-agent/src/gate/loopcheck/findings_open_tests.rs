use super::*;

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
