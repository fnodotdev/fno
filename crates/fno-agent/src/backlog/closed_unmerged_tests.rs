use super::*;

#[test]
fn a_closed_primary_moves_to_a_stamped_additional_pr() {
    let url = "https://github.com/o/r/pull/7";
    let mut node = json!({
        "id": "x-aaaa", "status": "in_review", "pr_number": 7, "pr_url": url,
        "additional_prs": [{"number": 5, "url": null}],
    });
    assert!(!demote_closed_primary(&mut node.clone(), 8), "another PR");
    assert!(demote_closed_primary(&mut node, 7));
    assert_eq!(node["pr_number"], Value::Null);
    assert_eq!(node["pr_url"], Value::Null);
    assert_eq!(node["additional_prs"][0]["number"], 7);
    assert_eq!(node["additional_prs"][0]["url"], url);
    assert_eq!(node["additional_prs"][0]["merge_status"], "closed");
    assert_eq!(node["additional_prs"][1]["number"], 5);
    assert_eq!(node["additional_prs"][1]["merge_status"], "closed");
    // The second sweep finds the move already made.
    assert!(!demote_closed_primary(&mut node, 7));
}
