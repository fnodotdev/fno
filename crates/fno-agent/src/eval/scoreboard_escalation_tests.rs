use super::*;

fn esc_event(nid: &str, model: &str, ts: &str, handoff: Option<&str>) -> Value {
    let mut e = json!({
        "ts": ts,
        "type": "delegated",
        "data": {"node_id": nid, "model": model},
    });
    if let Some(h) = handoff {
        e["data"]["handoff_kind"] = json!(h);
    }
    e
}

fn row(nid: &str, model: Option<&str>, tr: &str, cost: f64, completed: &str) -> Value {
    let mut r = json!({
        "type": "execution",
        "graph_node_id": nid,
        "termination_reason": tr,
        "cost_usd": cost,
        "completed": completed,
    });
    if let Some(m) = model {
        r["model"] = json!(m);
    }
    r
}

fn call(rows: &[Value], entries: &[Value], events: &[Value]) -> Value {
    view(&json!({
        "entries": entries,
        "rows": rows,
        "events": events,
        "since_days": 5,
        "now": "2026-07-03T20:00:00Z",
    }))
    .expect("view runs")
}

#[test]
fn escalated_and_stayed_nodes_compare_per_model() {
    let entries = vec![
        json!({"id": "x-1", "merge_status": "merged", "created_at": "2026-07-01T00:00:00", "merged_at": "2026-07-02T12:00:00"}),
        json!({"id": "x-2", "merge_status": "merged", "created_at": "2026-06-30T18:00:00", "completed_at": "2026-07-02T06:00:00"}),
        json!({"id": "x-3", "merge_status": null}),
    ];
    let rows = vec![
        row(
            "x-1",
            Some("glm-5.3-flash"),
            "NoProgress",
            1.0,
            "2026-07-01T10:00:00",
        ),
        row(
            "x-1",
            Some("gpt-6-luna"),
            "DonePRGreen",
            2.0,
            "2026-07-02T10:00:00",
        ),
        row(
            "x-2",
            Some("glm-5.3-flash"),
            "DonePRGreen",
            1.0,
            "2026-07-02T05:00:00",
        ),
        row(
            "x-2",
            Some("opus"),
            "NoProgress",
            0.5,
            "2026-07-02T11:00:00",
        ),
        row(
            "x-3",
            Some("glm-5.3-flash"),
            "NoProgress",
            1.0,
            "2026-07-02T10:00:00",
        ),
    ];
    let events = vec![
        esc_event(
            "x-1",
            "gpt-6-luna",
            "2026-07-01T09:00:00Z",
            Some("capability_escalation"),
        ),
        esc_event("x-3", "gpt-6-luna", "2026-07-01T09:00:00Z", None),
    ];
    let v = call(&rows, &entries, &events);
    let view = &v["view"];
    assert_eq!(view["state"], "ok", "{v}");
    assert_eq!(view["escalated_nodes"], 1, "{v}");
    let rs = view["rows"].as_array().unwrap();
    let esc = rs.iter().find(|r| r["escalated"] == true).unwrap();
    assert_eq!(esc["model"], "gpt-6-luna");
    assert_eq!(esc["nodes"], 1);
    assert_eq!(esc["merged"], 1, "{esc}");
    assert_eq!(esc["median_hours_to_merge"], 36.0);
    assert_eq!(esc["spend_usd"], 3.0, "node spend sums ALL its rows: {esc}");
    let stayed = rs
        .iter()
        .find(|r| r["model"] == "glm-5.3-flash" && r["escalated"] == false)
        .unwrap();
    assert_eq!(stayed["nodes"], 2);
    assert_eq!(stayed["merged"], 1);
    assert_eq!(stayed["median_hours_to_merge"], 36.0);
    assert_eq!(stayed["spend_usd"], 2.5);
    assert_eq!(
        view["model_pct"], 100,
        "every node carries a known model: {view}"
    );
}
