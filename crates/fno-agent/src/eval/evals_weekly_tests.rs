use super::*;

fn at<'a>(value: &'a Value, pointer: &str) -> &'a Value {
    value.pointer(pointer).unwrap_or(&Value::Null)
}

fn trace(model: Option<&str>, percent: Option<f64>, compactions: Option<u64>) -> Value {
    let fact = |v: Value| json!({"value": v, "basis": "transcript_before_turn"});
    let none = json!({"value": null, "basis": "unmeasured", "reason": "test"});
    json!({
        "signal_kind": "user_correction",
        "created_at": "2026-11-18T00:00:00+00:00",
        "model": model.map_or(none.clone(), |m| fact(json!(m))),
        "context_percent": percent.map_or(none.clone(), |p| fact(json!(p))),
        "compaction_count": compactions.map_or(none, |c| fact(json!(c))),
    })
}

#[test]
fn evals_weekly_decay_and_weekly_reports_read_traces_labels_and_history() {
    let mut traces: Vec<Value> = (0..30)
        .map(|i| {
            trace(
                Some("opus"),
                Some(if i < 20 { 10.0 } else { 60.0 }),
                Some(i % 5),
            )
        })
        .collect();
    traces.push(trace(Some("opus"), None, None));
    traces.push(trace(Some("glm"), Some(80.0), Some(1)));
    traces.push(trace(None, None, None));
    let report = decay(&traces);
    let model = |name: &str| {
        at(&report, "/models")
            .as_array()
            .and_then(|m| m.iter().find(|m| at(m, "/model") == &json!(name)))
            .cloned()
            .unwrap()
    };
    let (opus, glm, unmeasured) = (model("opus"), model("glm"), model("unmeasured"));
    assert_eq!(at(&opus, "/n"), &json!(31));
    assert_eq!(at(&opus, "/context_percent/0-25/n"), &json!(20));
    assert_eq!(at(&opus, "/context_percent/0-25/share"), &json!(0.6667));
    assert_eq!(at(&opus, "/context_percent/50-75/n"), &json!(10));
    assert_eq!(at(&opus, "/context_percent/unmeasured/n"), &json!(1));
    assert!(at(&opus, "/context_percent/unmeasured/share").is_null());
    assert_eq!(at(&opus, "/compaction_count/3+/n"), &json!(12));
    assert_eq!(at(&glm, "/context_percent/75-100/n"), &json!(1));
    assert!(at(&glm, "/context_percent/75-100/share").is_null());
    assert_eq!(at(&unmeasured, "/context_percent/0-25/n"), &json!(0));
    assert!(render_decay(&report).contains("0-25: 67% n=20"));

    // The weekly report: slice, judges, stale goldens and trend.
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path();
    let traces = crate::evals::state_evals_dir(state).join("traces");
    std::fs::create_dir_all(&traces).unwrap();
    for (i, kind) in ["no_progress", "no_progress", "revert"].iter().enumerate() {
        let mut t = trace(Some("opus"), Some(30.0), Some(0));
        let fields = t.as_object_mut().unwrap();
        fields.insert("signal_kind".into(), json!(kind));
        fields.insert(
            "session_id".into(),
            json!({"value": format!("s{i}"), "basis": "event"}),
        );
        std::fs::write(traces.join(format!("t{i}.json")), t.to_string()).unwrap();
    }
    let labels: Vec<String> = (0..25)
        .map(|i| {
            json!({"session_id": format!("s{i}"), "judge": "layer", "judge_version": "v1",
                    "label": "model", "span_ref": format!("t-s{i}/ev"), "reason": "r",
                    "created_at": "2026-11-17T00:00:00+00:00"})
            .to_string()
        })
        .collect();
    std::fs::write(
        crate::evals::state_evals_dir(state).join("labels.jsonl"),
        labels.join("\n"),
    )
    .unwrap();
    let history = state.join("history.jsonl");
    let mut lines = Vec::new();
    for (task, tier, pass) in [
        ("steady", "regression", true),
        ("caught", "regression", true),
        ("caught", "regression", false),
        ("graduating", "capability", true),
    ] {
        for _ in 0..4 {
            lines.push(
                json!({"task_id": task, "tier": tier, "pass": pass,
                    "status": "graded", "ts": "2026-11-10T00:00:00Z"})
                .to_string(),
            );
        }
    }
    std::fs::write(&history, lines.join("\n")).unwrap();
    let now = DateTime::parse_from_rfc3339("2026-11-19T12:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let report = weekly(state, &history, now);
    assert_eq!(at(&report, "/week"), &json!("2026-W47"));
    assert_eq!(
        at(&report, "/slice").as_array().map(Vec::len),
        Some(SLICE_N)
    );
    let again = weekly(state, &history, now);
    assert_eq!(at(&report, "/slice"), at(&again, "/slice"));
    let layer = at(&report, "/judges")
        .as_array()
        .and_then(|j| j.iter().find(|j| at(j, "/judge") == &json!("layer")))
        .unwrap();
    assert_eq!(at(layer, "/proved"), &json!(false));
    assert_eq!(
        at(&report, "/stale_goldens"),
        &json!([{"golden": "steady", "grades": 4, "fails": 0}])
    );
    assert_eq!(
        at(&report, "/trend/kinds/no_progress"),
        &json!([0, 0, 0, 2])
    );
    let text = render_weekly(&report);
    assert!(text.contains("unproved until it holds"), "{text}");
    assert!(text.contains("steady\tgrades=4"), "{text}");
}
