use super::*;
use serde_json::json;

#[test]
fn rules_check_names_every_missing_law_and_dispositions_cover() {
    let laws = vec![
        json!({"decision_id": "d-11111111", "subject": "new-code-language"}),
        json!({"decision_id": "d-22222222", "subject": "merge-grant:x"}),
        json!({"decision_id": "d-33333333", "subject": "mail-raw"}),
    ];
    let text = "[[rule]]\nid = \"rust-only\"\nlaw = \"d-11111111\"\naction = \"block\"\nfamily = \"naming\"\n[rule.when]\npaths = [\"cli/src/fno/*.py\"]\n\n[[disposition]]\nlaw = \"d-22222222\"\nkind = \"grant\"\nreason = \"a head-pinned grant\"\n";
    let answer = check_answer(text, &laws);
    assert_eq!(answer["ok"], false);
    assert_eq!(answer["laws_missing"], json!(["d-33333333"]));
    assert_eq!(answer["laws_annotated"], 2);
    assert_eq!(answer["tier0_by_family"]["naming"], 1);
    let both = format!(
        "{text}\n[[disposition]]\nlaw = \"d-11111111\"\nkind = \"grant\"\nreason = \"x\"\n"
    );
    assert!(check_answer(&both, &laws)["invalid"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("not both"));
    let with_gone = format!(
        "{text}\n[[disposition]]\nlaw = \"d-99999999\"\nkind = \"retire\"\nreason = \"x\"\n"
    );
    let answer = check_answer(&with_gone, &laws);
    assert!(answer["invalid"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("not live"));
}

#[test]
fn rules_measure_scores_bm25() {
    let laws = vec![
        json!({"decision_id": "d-1", "subject": "merge-approval", "decision": "merge the pull request when review passes"}),
        json!({"decision_id": "d-2", "subject": "merge-freeze", "decision": "a freeze holds every release merge"}),
        json!({"decision_id": "d-3", "subject": "review-lane", "decision": "review inside the session"}),
    ];
    let cases = r#"{"cases": [{"name": "freeze", "stage": "review", "query": "may I merge during the freeze", "expected": ["d-2"]}]}"#;
    let answer = measure_answer(cases, &laws);
    assert_eq!(answer["cases"], 1);
    assert_eq!(answer["per_case"][0]["bm25_top10"][0], "d-2");
    assert_eq!(answer["mean"]["bm25_recall_at_5"], 1.0);
    assert_eq!(answer["mean"]["bm25_precision_at_10"], 0.1);
    assert_eq!(measure_answer("not json", &laws)["ok"], false);
}
