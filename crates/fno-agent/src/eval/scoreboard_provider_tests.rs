use super::*;

fn axis_row(h: Option<&str>, m: Option<&str>, tr: &str, nid: Option<&str>) -> Value {
    let mut r = json!({
        "type": "execution",
        "completed": "2026-07-03T10:00:00",
        "termination_reason": tr,
        "cost_usd": 1.0,
    });
    if let Some(v) = h {
        r["harness"] = json!(v);
    }
    if let Some(v) = m {
        r["model"] = json!(v);
    }
    if let Some(v) = nid {
        r["graph_node_id"] = json!(v);
    }
    r
}

fn call(rows: &[Value], entries: &[Value]) -> Value {
    view(&json!({
        "entries": entries,
        "rows": rows,
        "since_days": 5,
        "now": "2026-07-03T20:00:00Z",
    }))
    .expect("view runs")
}

fn graph() -> Vec<Value> {
    vec![
        json!({"id": "x-1", "reverted": false, "merge_status": "merged", "completed_at": "2026-07-03T10:00:00"}),
        json!({"id": "x-2", "reverted": false, "merge_status": "merged", "completed_at": "2026-07-03T10:00:00"}),
    ]
}

#[test]
fn bounce_needs_causal_telemetry_and_median_rides() {
    // Ported: a next-day fix node bounces x-1; x-2 ships clean; the
    // wedged NoProgress row ships nothing and never enters the median.
    let mut entries = graph();
    entries.push(json!({
        "id": "x-fix", "caused_by": "x-1", "created_at": "2026-07-04T00:00:00"
    }));
    let mut r1 = axis_row(Some("claude"), Some("opus"), "DonePRGreen", Some("x-1"));
    r1["iterations"] = json!(3);
    r1["cost_usd"] = json!(2.0);
    let mut r2 = axis_row(Some("claude"), Some("opus"), "DonePRGreen", Some("x-2"));
    r2["iterations"] = json!(7);
    r2["cost_usd"] = json!(2.0);
    let mut wedged = axis_row(Some("claude"), Some("opus"), "NoProgress", None);
    wedged["iterations"] = json!(99);
    wedged["cost_usd"] = json!(1.0);
    let v = call(&[r1, r2, wedged], &entries);
    let r = &v["view"]["rows"][0];
    assert_eq!(r["bounce_rate_pct"], 50, "{r}");
    assert_eq!(r["shipped_linked"], 2);
    // Lower median over the shipped rows' iterations ([3, 7] -> 3), the
    // ported `_percentile` rank.
    assert_eq!(r["median_iterations"], 3.0, "{r}");
    let v = call(
        &[axis_row(
            Some("claude"),
            Some("opus"),
            "DonePRGreen",
            Some("x-1"),
        )],
        &[json!({"id": "x-1"})],
    );
    let r = &v["view"]["rows"][0];
    assert_eq!(
        r["bounce_rate_pct"],
        Value::Null,
        "no W4 fields, no fake 0%: {r}"
    );
    assert_eq!(r["shipped_linked"], 0);
}

#[test]
fn unattributed_never_dropped_and_spend_reconciles() {
    // Ported: the provider-less row lands in a visible unattributed
    // bucket (never dropped, model unknown) and the per-bucket spend
    // sums to the window total.
    let mut rows = vec![
        axis_row(Some("claude"), Some("opus"), "DonePRGreen", Some("x-1")),
        axis_row(None, None, "NoProgress", None),
        axis_row(Some("codex"), None, "DonePRGreen", Some("junk-1")),
    ];
    rows[0]["provider"] = json!("anthropic");
    rows[0]["cost_usd"] = json!(2.0);
    rows[1]["cost_usd"] = json!(3.0);
    rows[2]["provider"] = json!("openai");
    rows[2]["cost_usd"] = json!("abc");
    let v = call(&rows, &graph());
    let rs = v["view"]["rows"].as_array().unwrap();
    let total: f64 = rs
        .iter()
        .map(|r| r["spend_usd"].as_f64().unwrap_or(0.0))
        .sum();
    assert!((total - 5.0).abs() < 1e-9, "spend reconciles: {v}");
    assert_eq!(v["view"]["coverage"]["harness_pct"], 67, "{v}");
    // Only the opus row carries a model.
    assert_eq!(v["view"]["coverage"]["model_pct"], 33);
    // Attributed = the full (harness, provider, model) triple: only the
    // claude/anthropic/opus row is dispatch-ready here.
    assert_eq!(v["view"]["coverage"]["attributed_pct"], 33, "{v}");
    let unattr = rs
        .iter()
        .find(|r| r["harness"] == "unattributed")
        .expect("unattributed bucket kept");
    assert_eq!(unattr["model"], "unknown");
    assert_eq!(unattr["spend_usd"], 3.0);
    let codex = rs
        .iter()
        .find(|r| r["harness"] == "codex")
        .expect("codex bucket kept");
    assert_eq!(codex["spend_usd"], 0.0, "junk cost reads 0.0: {codex}");
    assert_eq!(
        codex["cost_per_shipped_usd"],
        Value::Null,
        "junk cost is unmeasured"
    );
    let last = rs.last().unwrap();
    assert_eq!(
        last["harness"], "unattributed",
        "unattributed sorted last: {v}"
    );
}
