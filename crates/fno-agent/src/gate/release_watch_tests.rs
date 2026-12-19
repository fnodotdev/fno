use super::*;
use serde_json::json;

fn run(id: u64, created: &str, conclusion: &str) -> Value {
    json!({"id": id, "status": "completed", "conclusion": conclusion,
               "created_at": created, "run_number": id, "event": "schedule",
               "html_url": format!("https://github.com/o/r/actions/runs/{id}")})
}

#[test]
fn the_newest_settled_run_decides_and_a_cancel_is_no_verdict() {
    // Rows out of order; the newest row is a cancelled rc candidate.
    let runs = json!({"workflow_runs": [
        run(1, "2026-10-14T06:30:00Z", "success"),
        run(3, "2026-10-16T06:30:00Z", "cancelled"),
        run(2, "2026-10-15T06:30:00Z", "failure"),
    ]});
    let Some(Verdict::Failed { id, label, .. }) = verdict(&runs) else {
        panic!("the failure under the cancel must read failed");
    };
    assert_eq!((id, label.as_str()), (2, "#2 (schedule, failure)"));
    let healed = [
        run(2, "2026-10-15", "failure"),
        run(4, "2026-10-17", "success"),
    ];
    assert_eq!(
        verdict(&json!({ "workflow_runs": healed })),
        Some(Verdict::Clear)
    );
    assert_eq!(verdict(&json!({"message": "Not Found"})), None);
}

#[test]
fn the_error_line_skips_the_generic_exit_code_trailer() {
    let annotations = json!([
        {"annotation_level": "failure", "message": "Process completed with exit code 1."},
        {"annotation_level": "warning", "message": "a warning"},
        {"annotation_level": "failure",
         "message": "v0.4.1 is released; bump main with sync-version.sh\nsecond line"},
    ]);
    assert_eq!(
        error_line(&annotations).as_deref(),
        Some("v0.4.1 is released; bump main with sync-version.sh")
    );
    let generic = error_line(&json!([annotations[0].clone()]));
    assert_eq!(generic.unwrap(), "Process completed with exit code 1.");
}
