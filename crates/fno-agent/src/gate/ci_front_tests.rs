use super::*;

fn run_row(name: &str, status: &str, conclusion: &str, created: &str) -> Value {
    json!({
        "name": name,
        "status": status,
        "conclusion": conclusion,
        "created_at": created,
        "workflow_id": 1,
        "event": "push",
        "head_sha": "abc",
    })
}

#[test]
fn verdict_reads_green_only_when_every_workflow_completed_green() {
    let runs = vec![
        run_row("ci", "completed", "success", "2026-10-25T00:00:00Z"),
        run_row("wheels", "completed", "success", "2026-10-25T00:01:00Z"),
    ];
    let (verdict, green, checks) = verdict_from_runs(&runs);
    assert_eq!(verdict, "green");
    assert!(green);
    assert_eq!(checks.len(), 2);
    assert_eq!(checks[0]["name"], "ci");
    assert_eq!(checks[0]["conclusion"], "success");
}

#[test]
fn an_in_flight_newest_run_holds_its_workflow_pending() {
    let runs = vec![
        run_row("ci", "completed", "success", "2026-10-25T00:00:00Z"),
        // A newer run of the same workflow superseded the pass and is live.
        run_row("ci", "in_progress", "", "2026-10-25T00:02:00Z"),
    ];
    let (verdict, green, checks) = verdict_from_runs(&runs);
    assert_eq!(verdict, "pending");
    assert!(!green);
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0]["status"], "in_progress");
    assert_eq!(checks[0]["conclusion"], Value::Null);
}

#[test]
fn an_unknown_conclusion_reads_red_fail_closed() {
    let runs = vec![run_row(
        "ci",
        "completed",
        "stale_beyond_vocabulary",
        "2026-10-25T00:00:00Z",
    )];
    let (verdict, green, _) = verdict_from_runs(&runs);
    assert_eq!(verdict, "red");
    assert!(!green);
}

#[test]
fn merge_check_never_reads_green_on_a_cancelled_missing_or_pr_row() {
    let cancelled = vec![
        run_row("guards", "completed", "success", "2026-10-25T00:00:00Z"),
        run_row("rust-ci", "completed", "cancelled", "2026-10-25T00:00:00Z"),
    ];
    assert_eq!(merge_check(&cancelled), "unverified");
    assert_eq!(merge_check(&[]), "unverified");
    let mut pr_row = run_row("rust-ci", "completed", "success", "2026-10-25T00:00:00Z");
    pr_row["event"] = json!("pull_request");
    let runs = vec![
        run_row("guards", "completed", "success", "2026-10-25T00:00:00Z"),
        pr_row,
    ];
    assert_eq!(merge_check(&runs), "unverified");
}
