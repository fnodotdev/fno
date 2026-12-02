use super::*;

#[test]
fn the_verdict_renders_as_one_line_with_its_tokens() {
    let payload = json!({
        "regression_pass_rate": 0.875,
        "flake_count": 1,
        "regression_alarm": ["task-a"],
        "regressed": ["task-a", "task-b"],
        "window_days": 7,
        "age_days": 6.2,
        "stale": false,
        "never_ran": false,
    });
    assert_eq!(
        lines(&[Reading::took("evals", payload)]),
        vec![
            "evals: regression pass 88%, flakes 1, last run 6d ago, window 7d, ALARM 1 REGRESSED 2"
                .to_string()
        ]
    );
}

#[test]
fn unmeasured_never_ran_failed_and_absent_read_distinctly() {
    assert_eq!(
        lines(&[Reading::took(
            "evals",
            unmeasured_json("no bank rows in the eval history")
        )]),
        vec!["evals: unmeasured (no bank rows in the eval history)".to_string()]
    );
    assert_eq!(
        lines(&[Reading::took("evals", json!({ "never_ran": true }))]),
        vec!["evals: regression bank never ran".to_string()]
    );
    assert_eq!(
        lines(&[Reading::failed("evals", "history unreadable".into())]),
        vec!["READER FAILED evals: history unreadable".to_string()]
    );
    assert!(lines(&[]).is_empty());
}
