use super::*;

#[test]
fn a_narrower_successor_is_refused_until_the_leftover_is_filed() {
    fn check(
        covers: Option<&str>,
        marker_ok: Option<&str>,
        leftover: Option<&Value>,
    ) -> Result<String, String> {
        let narrow = json!({"id": "x-new", "details": "Pass 2 (not this\nnode): identifiers."});
        coverage_clause(&narrow, "x-new", "x-old", covers, marker_ok, leftover)
    }
    let refused = check(Some("renames all"), None, None).unwrap_err();
    assert!(refused.contains("\"not this node\""), "{refused}");
    assert!(refused.contains("--marker-ok"), "{refused}");
    assert_eq!(
        check(Some("renames all"), Some("pass 2 is a perf pass"), None).unwrap(),
        "covers: renames all; \"not this node\" does not apply: pass 2 is a perf pass"
    );
    let stamp = "2026-10-01T00:00:00Z";
    for (row, state) in [
        (json!({"id": "x-rest", "completed_at": stamp}), "done"),
        (json!({"id": "x-rest", "deferred_at": stamp}), "deferred"),
        (json!({"id": "x-old"}), "third node"),
    ] {
        let err = check(None, None, Some(&row)).unwrap_err();
        assert!(err.contains(state), "{err}");
    }
    let filed = json!({"id": "x-rest"});
    assert_eq!(check(None, None, Some(&filed)).unwrap(), "leftover: x-rest");
    let whole = json!({"id": "x-new"});
    assert!(coverage_clause(&whole, "x-new", "x-old", Some("  "), None, None).is_err());
    assert_eq!(
        coverage_clause(&whole, "x-new", "x-old", Some("renames all"), None, None).unwrap(),
        "covers: renames all"
    );
}

#[test]
fn settlement_applies_and_summarizes() {
    let mut entries = vec![
        json!({"id": "x-a", "blocked_by": ["x-done"]}),
        json!({"id": "x-b", "blocked_by": ["x-live"]}),
    ];
    let settlement = json!({
        "blocked_by": {"x-a": []},
        "receipts": [
            {"kind": "blocked_by_pruned"},
            {"kind": "blocked_by_rewired"},
            {"kind": "blocked_by_held"},
            {"kind": "blocked_by_held"},
        ],
    });
    let receipts = apply_edge_settlement(&mut entries, &settlement);
    assert_eq!(entries[0]["blocked_by"], json!([]));
    assert_eq!(entries[1]["blocked_by"], json!(["x-live"]));
    assert_eq!(receipts.len(), 4);
    assert_eq!(
            summarize_edge_settlement(&receipts),
            "blocked_by edges settled: 1 pruned, 1 rewired, 2 held (a deferred or missing blocker stays)"
        );
}
