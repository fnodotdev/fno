use super::*;

/// One decision_span journal row for the fold.
fn row(span_kind: &str, trace: Value, extra: Value) -> crate::event_store::EventRow {
    let mut data = extra;
    if let Value::Object(map) = &mut data {
        map.insert("span_kind".into(), json!(span_kind));
        map.insert("trace".into(), trace);
    }
    crate::event_store::EventRow {
        seq: 0,
        event_id: String::new(),
        ts_ms: 0,
        r#type: "decision_span".into(),
        source: "target".into(),
        scope: None,
        retention_class: "durable".into(),
        reject_reason: None,
        line: json!({
            "type": "decision_span",
            "source": "target",
            "data": data,
        })
        .to_string(),
        history_only: false,
        recovery_batch: None,
    }
}

/// The lead trace envelope the fixtures share.
fn trace(span_id: &str) -> Value {
    json!({
        "trace_id": "x-1",
        "span_id": span_id,
        "actor_session": "sess-lead",
        "actor_kind": "lead",
        "comms": "mail",
    })
}

#[test]
fn spans_join_into_the_pushback_score() {
    let rows = vec![
        row(
            "ask",
            json!({
                "trace_id": "x-1",
                "span_id": "s-a",
                "actor_session": "sess-w1",
                "actor_kind": "worker",
                "comms": "mail",
                "recipient_session": "sess-lead",
                "recipient_kind": "lead",
            }),
            json!({}),
        ),
        row("route", trace("s-r1"), json!({"route": "self"})),
        row("route", trace("s-r2"), json!({"route": "escalate"})),
        row(
            "correction",
            json!({
                "trace_id": "x-1",
                "span_id": "s-c1",
                "actor_session": "sess-lead",
                "actor_kind": "user",
                "comms": "chat",
            }),
            json!({"overturns": "s-r1"}),
        ),
    ];
    let folded = fold(&rows, "sess-lead");
    assert_eq!(folded["asks"], 1);
    assert_eq!(folded["routes"], 2);
    assert_eq!(folded["answered_self"], 1);
    assert_eq!(folded["escalated"], 1);
    assert_eq!(folded["overturned"], 1);
    assert!((folded["score"].as_f64().unwrap() - 0.5).abs() < 1e-9);

    // An empty trace history reads zeros and a null score, never a
    // fabricated rate.
    let empty = fold(&[], "sess-lead");
    assert_eq!(empty["asks"], 0);
    assert_eq!(empty["routes"], 0);
    assert_eq!(empty["score"], Value::Null);
}
