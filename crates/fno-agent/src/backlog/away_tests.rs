use super::*;

#[test]
fn report_keeps_window_rows_and_the_exact_ask() {
    let at = |raw: &str| DateTime::parse_from_rfc3339(raw).unwrap();
    let entries = vec![
        json!({"id":"x-1","title":"in","completed_at":"2026-11-26T03:00:00Z","pr_number":7,"pr_url":"u","merge_status":"merged"}),
        json!({"id":"x-2","title":"old","completed_at":"2026-11-20T03:00:00Z","pr_number":6}),
        json!({"id":"x-3","title":"begun","status":"in_progress","sessions":[{"started_at":"2026-11-26T04:00:00Z"}]}),
    ];
    let ask = Question {
        id: "q-1".into(),
        ask: Some("run fno do pr merge 9".into()),
        ..Question::default()
    };
    let decisions = r#"{"type":"operator_decision","ts":"2026-11-26T05:00:00Z","data":{"decision_id":"D1","subject":"x-1","decision":"ship"}}"#;
    let out = fold_away(
        &entries,
        decisions,
        &[ask],
        at("2026-11-26T00:00:00Z"),
        at("2026-11-26T09:00:00Z"),
    );
    assert_eq!(
        out.pointer("/merged")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(out.pointer("/closed/0/node"), Some(&json!("x-1")));
    assert_eq!(out.pointer("/started/0/node"), Some(&json!("x-3")));
    assert_eq!(out.pointer("/rulings/0/id"), Some(&json!("D1")));
    assert_eq!(
        out.pointer("/waiting/0/action"),
        Some(&json!("run fno do pr merge 9"))
    );
}
