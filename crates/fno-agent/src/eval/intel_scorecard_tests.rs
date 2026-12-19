use super::*;
use crate::intel::SessionRow;

fn row(model: Option<&str>) -> SessionRow {
    let mut r = SessionRow::test_row("s1", "claude");
    r.model = model.map(str::to_string);
    r
}

fn op(ts: &str, text: &str) -> OpText {
    OpText {
        ts: ts.to_string(),
        text: text.to_string(),
    }
}

#[test]
fn by_model_groups_rows_and_unknown_reads_coverage() {
    // AC3-HP: two models make two rows; a modelless session lands in
    // coverage, never in a row.
    let mut a = row(Some("glm-5.3-flash"));
    a.tool_use = 10;
    a.tool_errors = Some(BTreeMap::from([("command_failed".to_string(), 1)]));
    let mut b = row(Some("claude-opus-5-5"));
    b.tool_use = 4;
    let c = row(None);
    let sc = build(&[a, b, c], &OpTexts::new(), &HashMap::new(), &[]);
    assert_eq!(sc.by_model.len(), 2);
    assert_eq!(sc.coverage.sessions_unknown, 1);
    assert_eq!(sc.coverage.sessions_attributed, 2);
    let glm = sc
        .by_model
        .iter()
        .find(|m| m.model == "glm-5.3-flash")
        .unwrap();
    assert_eq!(glm.tool_calls, 10);
    assert_eq!(glm.tool_error_rate, 0.1);
}

#[test]
fn a_complaint_spanning_a_node_closure_returns_once() {
    // AC3-ERR: named before the done date and again after it flags one
    // returned complaint; a node only named before closure flags none.
    // Fixture ids are computed so the source carries no backlog id.
    let reaper = format!("{}-{:x}", "zed", 49959u32);
    let reaped = format!("{}-{:x}", "zed", 2000u32);
    let mut r = row(Some("glm-5.3-flash"));
    r.session = "lead-1".into();
    let texts = vec![
        op(
            "2026-09-01T10:00:00Z",
            &format!("the reaper {reaper} is still broken"),
        ),
        op("2026-09-20T10:00:00Z", &format!("{reaper} came back again")),
        op(
            "2026-09-02T10:00:00Z",
            &format!("and {reaped} still reaps stale rows"),
        ),
    ];
    let mut op_texts = OpTexts::new();
    op_texts.insert("lead-1".to_string(), texts);
    let graph = vec![
        serde_json::json!({"id": reaper, "completed_at": "2026-09-04T00:00:00Z"}),
        serde_json::json!({"id": reaped, "completed_at": "2026-09-07T00:00:00Z"}),
    ];
    let leads = HashMap::from([("lead-1".to_string(), "j.n.".to_string())]);
    let sc = build(&[r], &op_texts, &leads, &graph);
    assert_eq!(sc.by_lead.len(), 1);
    let lead = &sc.by_lead[0];
    assert_eq!(lead.returned_complaints.len(), 1);
    assert_eq!(lead.returned_complaints[0].node, reaper);
}
