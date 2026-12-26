use super::*;
use serde_json::json;

/// One vocabulary builder shared by every test in this module. The String
/// vectors live in a local binding so the borrows stay valid for the call.
fn with_vocab<F: FnOnce(&TerminalVocabulary)>(f: F) {
    let doc = vec!["DoneAdvisory".to_string()];
    let delivery = vec!["DoneDelivery".to_string()];
    let ship = vec!["DonePRGreen".to_string(), "DoneBatched".to_string()];
    f(&TerminalVocabulary {
        doc: &doc,
        delivery: &delivery,
        ship: &ship,
    })
}

fn row(node: &str, terminal: &str) -> Value {
    json!({"graph_node_id": node, "termination_reason": terminal, "cost_usd": 1.5})
}

fn node(id: &str, merge_status: Option<&str>) -> Value {
    json!({"id": id, "merge_status": merge_status})
}

fn one(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

#[test]
fn in_review_node_cannot_ship_from_done_terminal() {
    with_vocab(|v| {
        let n = one(node("x-1", None));
        let r = one(row("x-1", "DonePRGreen"));
        let out = classify_node(Some(&n), "x-1", &[&r], v);
        assert_eq!(out["class"], "unmerged");
        assert_eq!(out["delivered"], false);
        assert_eq!(out["evidence"], "session_terminal");
    });
}

#[test]
fn malformed_cost_reads_as_unknown_never_zero() {
    with_vocab(|v| {
        let n = one(node("x-1", Some("merged")));
        let mut r = one(row("x-1", "DonePRGreen"));
        r.insert("cost_usd".into(), json!("not-a-number"));
        let out = classify_node(Some(&n), "x-1", &[&r], v);
        assert_eq!(out["cost_known"], false);
    });
}

/// Wednesday-noon timestamps keep local-date bucketing stable on any
/// test machine zone: no boundary shifts for offsets under 12h.
#[test]
fn flow_buckets_confirmed_deliveries_by_local_week() {
    let params = json!({
        "entries": [
            {"id": "x-1", "merge_status": "merged", "merged_at": "2026-09-02T12:00:00"},
            {"id": "x-2", "merge_status": "merged", "merged_at": "2026-09-08T12:00:00"},
            {"id": "d-1", "status": "done", "completed_at": "2026-09-03T12:00:00"},
            {"id": "v-1", "status": "done", "completed_at": "2026-09-04T12:00:00"}
        ],
        "rows": [
            {"graph_node_id": "d-1", "termination_reason": "DoneAdvisory", "completed": "2026-09-03T12:00:00"},
            {"graph_node_id": "v-1", "termination_reason": "DoneDelivery", "completed": "2026-09-04T12:00:00"}
        ],
        "now": "2026-09-09T12:00:00",
        "since_days": 28
    });
    let out = classify(&params).unwrap();
    let flow = &out["flow"];
    assert_eq!(flow["available"], true);
    assert_eq!(flow["window"]["since_days"], 28);
    assert_eq!(flow["window"]["week_start"], "monday");
    // Aug 12 (window start, a Wednesday) .. Sep 9 (now): Mondays Aug 10
    // (partial), Aug 17, Aug 24, Aug 31, Sep 7 (current, partial).
    let weeks = flow["deliveries"]["weeks"].as_array().unwrap();
    assert_eq!(weeks.len(), 5);
    assert_eq!(weeks[0]["week_start"], "2026-08-10");
    assert_eq!(weeks[0]["partial"], true);
    assert_eq!(weeks[1]["partial"], false);
    assert_eq!(weeks[4]["week_start"], "2026-09-07");
    assert_eq!(weeks[4]["partial"], true);
    // Week of Aug 31: x-1 merged + v-1 explicit delivery (code), d-1 doc.
    // Week of Sep 7: x-2 merged.
    assert_eq!(weeks[3]["code"], 2);
    assert_eq!(weeks[3]["doc"], 1);
    assert_eq!(weeks[4]["code"], 1);
    assert_eq!(flow["deliveries"]["code"], 3);
    assert_eq!(flow["deliveries"]["doc"], 1);

    let empty_cycle = classify(&json!({
        "entries": [{"id": "x-open", "status": "ready"}],
        "rows": [],
        "now": "2026-09-09T12:00:00",
        "since_days": 28
    }))
    .unwrap();
    assert_eq!(
        empty_cycle
            .get("flow")
            .and_then(|flow| flow.get("cycle"))
            .and_then(|cycle| cycle.get("reason")),
        Some(&json!("no merged PR dates in window")),
    );
}

/// One declaration under the scoreboard scope's net cap: the three report
/// arms the parity golden cannot reach share it (the golden's window is
/// wide, so no row is out of window, and its diff-less nodes never reach
/// the no-file-table arm). Drift through a `Files to Modify` table itself
/// is pinned by the golden (x-1: unplanned 3, untouched 2).
#[test]
fn plan_report_folds_admit_only_measurable_rows() {
    // A readable plan with a diff that declares no file table cannot be
    // measured: drift stays null rather than reading every file unplanned.
    let plan = "# Plan p\n\n## Context\n\nNothing declared.\n";
    let files = vec!["src/a.rs".to_string()];
    let out = plan_join::score_fidelity(Some(plan), Some("- done"), Some(&files));
    assert_eq!(out.get("scope_drift"), Some(&Value::Null));
    assert_eq!(out.get("data_model_surprise"), Some(&Value::Null));
    // AC5's planned set: an execute row never joins, an unstamped row never
    // joins, an out-of-window blueprint row is excluded even when the node
    // also has an in-window one.
    let now = readers::parse_ts(Some(&json!("2026-12-14T12:00:00Z"))).unwrap();
    let cutoff = now - chrono::Duration::days(7);
    let sessions = vec![
        json!({
            "session_id": "s-old",
            "phase": "blueprint",
            "started_at": "2026-12-01T10:00:00Z",
            "ended_at": "2026-12-01T11:00:00Z",
        }),
        json!({
            "session_id": "s-in",
            "phase": "blueprint",
            "started_at": "2026-12-12T10:00:00Z",
            "ended_at": "2026-12-12T11:00:00Z",
        }),
        json!({
            "session_id": "s-exec",
            "phase": "execute",
            "started_at": "2026-12-12T12:00:00Z",
            "ended_at": "2026-12-12T13:00:00Z",
        }),
        json!({"session_id": "s-nostamp", "phase": "blueprint"}),
    ];
    let typed: Vec<plan_report::SessionRow> = sessions
        .iter()
        .map(|s| serde_json::from_value(s.clone()).unwrap())
        .collect();
    let bp = plan_report::blueprint_rows(&typed, cutoff, now);
    assert_eq!(bp.len(), 1);
    assert_eq!(
        bp.first()
            .and_then(|r| r.session_id.as_ref())
            .and_then(Value::as_str),
        Some("s-in")
    );
    // AC7's gap: only a LATER execute start yields one, and the minimum
    // later start wins.
    let bp_end = readers::parse_ts(Some(&json!("2026-12-10T12:00:00Z"))).unwrap();
    let before = vec![json!({"session_id": "s-e0", "started_at": "2026-12-10T10:00:00Z"})];
    let mixed = vec![
        json!({"session_id": "s-e1", "started_at": "2026-12-10T10:00:00Z"}),
        json!({"session_id": "s-e2", "started_at": "2026-12-10T12:30:00Z"}),
    ];
    let before_row: plan_report::SessionRow =
        serde_json::from_value(before.first().cloned().unwrap()).unwrap();
    let mixed_rows: Vec<plan_report::SessionRow> = mixed
        .iter()
        .map(|s| serde_json::from_value(s.clone()).unwrap())
        .collect();
    assert_eq!(plan_report::gap_hours(bp_end, &[]), None);
    assert_eq!(plan_report::gap_hours(bp_end, &[&before_row]), None);
    assert_eq!(
        plan_report::gap_hours(bp_end, &mixed_rows.iter().collect::<Vec<_>>()),
        Some(0.5)
    );
}
