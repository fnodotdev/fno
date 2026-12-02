use super::*;
use serde_json::json;

fn run_row(id: i64, status: &str, conclusion: &str, head: &str, wf_id: i64) -> Value {
    json!({
        "databaseId": id,
        "status": status,
        "conclusion": conclusion,
        "headSha": head,
        "workflowName": "cli-ci",
        "workflowDatabaseId": wf_id,
    })
}

/// Oracles: "abc2" and later contain the merge commit "abc1"; "abc0"
/// predates it; "old" ancestry cannot be read at all.
fn oracle(head: &str) -> Option<bool> {
    match head {
        "abc2" | "abc3" => Some(true),
        "abc0" => Some(false),
        "old" => None,
        _ => Some(false),
    }
}

#[test]
fn the_newest_verdict_on_a_containing_head_decides_even_when_red() {
    let runs = json!([
        run_row(12, "completed", "failure", "abc2", 7),
        run_row(10, "completed", "success", "abc3", 7),
    ]);
    // Newest-first: run 12 contains the merge commit and failed - the
    // older green on a descendant is superseded. This is exactly the
    // closed-while-main-stayed-red repair the proof exists to catch.
    let proof = classify(&runs, "cli-ci", &oracle);
    assert_eq!(proof, Proof::Red { run_id: 12 });
}

#[test]
fn a_failed_ancestry_read_is_unreadable_never_a_guess() {
    let runs = json!([run_row(14, "completed", "success", "old", 7)]);
    let proof = classify(&runs, "cli-ci", &oracle);
    assert_eq!(proof, Proof::Unreadable("ancestry read failed".to_string()));
}
