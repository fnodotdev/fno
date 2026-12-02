use super::*;
use serde_json::json;

fn inputs(kind: &str, now: &str, questions: &str) -> DayInputs {
    DayInputs {
        kind: kind.to_string(),
        now: now.to_string(),
        questions_raw: questions.to_string(),
        questions_state: "read".to_string(),
        questions_path: "questions.jsonl".to_string(),
        ..DayInputs::default()
    }
}

#[test]
fn prior_boundary_limits_completed_work_to_the_interval() {
    let mut input = inputs(
        "start",
        "2026-09-10T18:00:00Z",
        r#"{"ts":"2026-09-10T08:00:00Z","type":"day_boundary","source":"operator","data":{"kind":"end","boundary_id":"day-end-old","cutoff":"2026-09-10T08:00:00Z"}}"#,
    );
    input.graph_entries = vec![
        json!({"id":"x-in","title":"inside","completed_at":"2026-09-10T09:00:00Z"}),
        json!({"id":"x-out","title":"outside","completed_at":"2026-09-10T07:00:00Z"}),
    ];
    input.decisions_raw = r#"{"ts":"2026-09-10T10:00:00Z","type":"decision_retracted","data":{"target_decision_id":"d-x","reason":"r","authority_source":"chat_attested","retracted_by":"testf4c6","quote":"drop it"}}"#.to_string();
    let payload = fold_day(&input).unwrap();
    assert_eq!(payload["completed"]["count"], json!(1));
    assert_eq!(payload["window"]["from"], json!("2026-09-10T08:00:00Z"));
    assert_eq!(payload["prior_boundary_id"], json!("day-end-old"));
    let retraction = &payload["retractions"][0];
    assert_eq!(retraction["target"], json!("d-x"));
    assert_eq!(retraction["quote"], json!("drop it"));
    assert_eq!(retraction["authority_source"], json!("chat_attested"));
}

#[test]
fn same_kind_on_same_local_day_reuses_the_saved_boundary() {
    let input = inputs(
        "start",
        "2026-09-10T12:00:00Z",
        r#"{"ts":"2026-09-10T08:00:00Z","type":"day_boundary","source":"operator","data":{"kind":"start","boundary_id":"day-start-saved","cutoff":"2026-09-10T08:00:00Z","featured":["q-1"]}}"#,
    );
    let payload = fold_day(&input).unwrap();
    assert_eq!(payload["reused"], json!(true));
    assert_eq!(payload["boundary_id"], json!("day-start-saved"));
}

#[test]
fn render_names_the_first_action_within_twelve_lines() {
    let input = inputs(
        "start",
        "2026-09-10T12:00:00Z",
        r#"{"ts":"2026-09-10T08:00:00Z","type":"operator_question","source":"target","data":{"question_id":"q-1","question":"pick the runner"}}"#,
    );
    let payload = fold_day(&input).unwrap();
    let text = render(&payload);
    let first = text.lines().next().unwrap();
    assert!(first.starts_with("Start: answer q-1"), "{first}");
    assert!(first.contains("pick the runner"), "{first}");
    assert!(text.lines().count() <= 12, "{text}");
}

#[test]
fn boundary_event_line_names_required_keys_and_counts_only() {
    let payload = json!({
        "boundary_id": "day-end-20260920-ab12",
        "kind": "end",
        "reused": false,
        "cutoff": "2026-09-20T18:05:00+00:00",
        "prior_boundary_id": null,
        "completed": {"count": 3, "items": []},
        "questions": {"open": 5, "opened": 2, "closed": 1, "featured": ["q-1"], "first_ask": "why"},
        "retractions": [],
        "window": {"from": "2026-09-20T08:00:00+00:00", "to": "2026-09-20T18:05:00+00:00", "label": "since previous boundary"}
    });
    let line = boundary_event_line(&payload).unwrap();
    let event: Value = serde_json::from_str(line.trim()).unwrap();
    assert_eq!(event["type"], json!("day_boundary"));
    assert_eq!(event["source"], json!("target"));
    let data = &event["data"];
    assert_eq!(data["boundary_id"], json!("day-end-20260920-ab12"));
    assert_eq!(data["kind"], json!("end"));
    assert_eq!(data["featured"].as_array().unwrap().len(), 1);
    assert!(data.get("title").is_none(), "the row never carries titles");
    assert!(line.ends_with('\n'));
}

#[test]
fn fold_refuses_a_kind_outside_start_and_end() {
    let input = inputs("noon", "2026-09-10T12:00:00Z", "");
    let error = fold_day(&input).unwrap_err();
    assert!(
        error.contains("--kind must be start, end or away"),
        "{error}"
    );
}

#[test]
fn the_away_payload_carries_the_lead_name() {
    let input = DayInputs {
        kind: "away".to_string(),
        now: "2026-11-26T09:00:00Z".to_string(),
        lead: Some("rebecca".to_string()),
        ..DayInputs::default()
    };
    let payload = fold_day(&input).unwrap();
    assert_eq!(payload.pointer("/away/lead"), Some(&json!("rebecca")));
}
