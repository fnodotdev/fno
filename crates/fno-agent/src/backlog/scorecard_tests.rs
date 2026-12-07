use super::*;
use serde_json::json;

#[test]
fn priced_coverage_splits_unpriced_by_session_ids() {
    let rows = vec![
        json!({"cost_usd": 1.0, "sessions": ["a"]}),
        json!({"cost_usd": 2.0, "sessions": []}),
        json!({"cost_usd": Value::Null, "sessions": ["a"]}),
        json!({"cost_usd": Value::Null, "sessions": []}),
        json!({"sessions": ["a"]}),
    ];
    let cov = priced_coverage(&rows, false);
    assert_eq!(cov.priced, 2, "{cov:?}");
    assert_eq!(cov.total, 5);
    assert_eq!(cov.pct, 40);
    assert_eq!(cov.unpriced_with_sessions, 2);
    assert_eq!(cov.unpriced_legacy, 1);
    assert_eq!(cov.book_present, false);
}

/// A merged node with one execute session; cost_sessions empty unless a
/// cost is given, so the ledger fallback can fill it.
fn node(id: &str, sessions: Value, difficulty: &str, cost: Option<f64>) -> Value {
    let mut n = json!({
        "id": id,
        "status": "done",
        "difficulty": difficulty,
        "merge_status": "merged",
        "completed_at": "2026-10-15T12:00:00Z",
        "sessions": sessions,
    });
    if let Some(c) = cost {
        n["cost_sessions"] = json!([{"session_id": "s1", "cost_usd": c}]);
    }
    n
}

/// Attaches an in-repo PR to a fixture node: the number plus a pr_url
/// naming this repo, the shape the same-repo scope gate reads. The pair
/// grants the CI, review and fix-of-fix surfaces.
fn with_pr_url(mut n: Value, pr: i64) -> Value {
    n["pr_number"] = json!(pr);
    n["pr_url"] = json!(format!("https://github.com/fnodotdev/fno/pull/{pr}"));
    n
}

/// One execute session ending `ended_at` (None: started but never
/// ended); harness/model optional.
fn session(harness: Option<&str>, model: Option<&str>, sid: &str, ended_at: Option<&str>) -> Value {
    let mut s = json!({
        "phase": "execute",
        "session_id": sid,
        "started_at": "2026-10-14T10:00:00Z",
    });
    if let Some(e) = ended_at {
        s["ended_at"] = json!(e);
    }
    if let Some(h) = harness {
        s["harness"] = json!(h);
    }
    if let Some(m) = model {
        s["observed_model"] = json!({"kind": "observed", "model": m});
    }
    s
}

fn ledger_row(sids: &[&str], provider: &str, model: &str, nid: Option<&str>, cost: f64) -> Value {
    let mut r = json!({
        "type": "execution",
        "sessions": sids,
        "provider": provider,
        "model": model,
        "cost_usd": cost,
    });
    if let Some(n) = nid {
        r["graph_node_id"] = json!(n);
    }
    r
}

const NOW: &str = "2026-10-20T12:00:00Z";

fn no_feeds() -> OutcomeFeeds<'static> {
    OutcomeFeeds::default()
}

fn records(nodes: &[Value], ledger_rows: &[Value]) -> Vec<Value> {
    build_records(
        nodes,
        &LedgerIndex::build(ledger_rows),
        Some(&BTreeMap::new()),
        &no_feeds(),
        None,
        28,
        parse_local(NOW).unwrap(),
        None,
    )
    .records
}

#[test]
fn grouping_and_cost_fallback() {
    // AC1-HP: two merged nodes on the same lane, costs 10 and 20, fold
    // into one cell reading cost_per_merged_usd 15.
    let s1 = "sess-1";
    let s2 = "sess-2";
    let nodes = vec![
        node(
            "x-aaaa",
            json!([session(
                Some("claude"),
                None,
                s1,
                Some("2026-10-15T10:00:00Z")
            )]),
            "medium",
            Some(10.0),
        ),
        node(
            "x-bbbb",
            json!([session(
                Some("claude"),
                None,
                s2,
                Some("2026-10-16T10:00:00Z")
            )]),
            "medium",
            Some(20.0),
        ),
    ];
    let ledger_rows = vec![
        ledger_row(&[s1], "anthropic", "sonnet", Some("x-aaaa"), 1.0),
        ledger_row(&[s2], "anthropic", "sonnet", Some("x-bbbb"), 2.0),
    ];
    // One `reverted` key anywhere switches the bounce read on, the same
    // gate the by-provider view applies.
    let mut w4_nodes = nodes;
    w4_nodes[0]["reverted"] = json!(false);
    let recs = records(&w4_nodes, &ledger_rows);
    assert_eq!(recs.len(), 2, "{recs:?}");
    let cells = fold_cells(&recs);
    assert_eq!(cells.len(), 1, "one lane cell: {cells:?}");
    let c = &cells[0];
    assert_eq!(c["kind"], "target/medium");
    assert_eq!(c["harness"], "claude");
    assert_eq!(c["provider"], "anthropic");
    assert_eq!(c["model"], "sonnet", "ledger model fills the axis: {c}");
    assert_eq!(c["nodes"], 2);
    assert_eq!(c["merged"], 2);
    assert_eq!(c["merged_pct"], 100);
    assert_eq!(c["spend_usd"], 30.0);
    assert_eq!(c["cost_per_merged_usd"], 15.0);
    // With a reverted flag anywhere in the graph the bounce read runs,
    // so the cell carries a real 0% rather than null.
    assert!(c["bounce_pct"].is_i64(), "w4 signal present: {c}");

    // Cost fallback: a node with no cost_sessions takes its cost from
    // the ledger row tagged with its graph node id.
    let s3 = "sess-3";
    let nodes = vec![node(
        "x-cccc",
        json!([session(
            Some("claude"),
            None,
            s3,
            Some("2026-10-17T10:00:00Z")
        )]),
        "medium",
        None,
    )];
    let ledger_rows = vec![ledger_row(
        &[s3],
        "anthropic",
        "sonnet",
        Some("x-cccc"),
        7.5,
    )];
    let recs = records(&nodes, &ledger_rows);
    assert_eq!(recs[0]["cost_usd"], 7.5, "ledger cost fills in: {recs:?}");
    let cov = coverage(&recs, 0);
    assert_eq!(cov["nodes"], 1);
    assert_eq!(cov["cost_pct"], 100);
}

#[test]
fn unattributed_never_dropped() {
    // A node whose execute session row carries no harness lands in the
    // visible unattributed bucket, coverage.harness_pct drops, and the
    // unmeasured columns read null: no bounce signal, no friction
    // store, no cost anywhere.
    let nodes = vec![
        node(
            "x-dddd",
            json!([session(
                Some("claude"),
                None,
                "sess-4",
                Some("2026-10-15T10:00:00Z")
            )]),
            "high",
            Some(5.0),
        ),
        node(
            "x-eeee",
            json!([session(None, None, "sess-5", Some("2026-10-16T10:00:00Z"))]),
            "high",
            None,
        ),
    ];
    let built = build_records(
        &nodes,
        &LedgerIndex::build(&[]),
        None,
        &no_feeds(),
        None,
        28,
        parse_local(NOW).unwrap(),
        None,
    );
    assert_eq!(built.records.len(), 2, "{:?}", built.records);
    let cells = fold_cells(&built.records);
    let unattr = cells
        .iter()
        .find(|c| c["harness"] == UNATTRIBUTED)
        .expect("unattributed bucket kept");
    assert_eq!(unattr["nodes"], 1);
    assert_eq!(
        unattr["provider"], UNRECORDED,
        "no ledger row, no provider: {unattr}"
    );
    assert_eq!(unattr["model"], UNKNOWN);
    assert_eq!(
        unattr["bounce_pct"],
        Value::Null,
        "no w4 fields, no fake 0%: {unattr}"
    );
    assert_eq!(
        unattr["ci_failure_per_node"],
        Value::Null,
        "unread friction store stays null: {unattr}"
    );
    assert_eq!(
        unattr["review_findings_per_node"],
        Value::Null,
        "unread review feed stays null: {unattr}"
    );
    assert_eq!(
        unattr["ci_red_pct"],
        Value::Null,
        "no PR-bearing node, no CI surface: {unattr}"
    );
    assert_eq!(
        unattr["ci_red_coverage_pct"], 0,
        "merged present, none measured: coverage reads 0"
    );
    // The priced cell keeps its columns even beside the unmeasured one.
    let priced = cells
        .iter()
        .find(|c| c["harness"] == "claude")
        .expect("priced bucket kept");
    assert_eq!(priced["spend_usd"], 5.0, "{priced}");
    let last = cells.last().unwrap();
    assert_eq!(
        last["harness"], UNATTRIBUTED,
        "unattributed sorted last: {cells:?}"
    );
    let cov = coverage(&built.records, built.dropped_unparsed);
    assert!(
        cov["harness_pct"].as_i64().unwrap() < 100,
        "harness_pct: {cov}"
    );
    assert_eq!(cov["dropped_unparsed"], 0);
}

#[test]
fn unread_outcome_feeds_stay_null_never_zero() {
    // AC3-EDGE shape: the node carries an in-repo PR, so every outcome
    // surface exists, but each feed is unread - no friction store, no
    // review feed, no fix walk. All three rates read null with coverage
    // 0, and the fix coverage stays null too: a walk that never ran is
    // not a walked zero. merged_ci95 still reads from the cell's own
    // counts.
    let n = with_pr_url(
        node(
            "x-nofeed",
            json!([session(
                Some("claude"),
                None,
                "sess-nofeed",
                Some("2026-10-15T10:00:00Z")
            )]),
            "low",
            None,
        ),
        4207,
    );
    let mut built = build_records(
        &[n],
        &LedgerIndex::build(&[]),
        None,
        &no_feeds(),
        None,
        28,
        parse_local(NOW).unwrap(),
        None,
    );
    assert_eq!(built.records.len(), 1, "{:?}", built.records);
    assert_eq!(built.records[0]["pr"], 4207);
    let cells = fold_cells(&built.records);
    let c = &cells[0];
    assert_eq!(c["merged"], 1);
    assert_eq!(
        c["merged_ci95"].as_array().map(Vec::as_slice),
        Some(&[json!(0.2065), json!(1.0)][..]),
        "wilson(1, 1) is [0.2065, 1.0]: {c}"
    );
    assert_eq!(c["ci_red_pct"], Value::Null);
    assert_eq!(c["ci_red_coverage_pct"], 0);
    assert_eq!(c["review_findings_per_node"], Value::Null);
    assert_eq!(c["review_findings_coverage_pct"], 0);
    assert_eq!(c["fix_of_fix_pct"], Value::Null);
    assert_eq!(
        c["fix_of_fix_coverage_pct"],
        Value::Null,
        "no stamp pass ran, which is not a walked zero: {c}"
    );
    // A walk that ran but answers no fix PRs is the other shape: the
    // coverage reads its walked 0 while the rate stays null.
    stamp_fix_of_fix(&mut built.records, &HashMap::new());
    let cells = fold_cells(&built.records);
    assert_eq!(cells[0]["fix_of_fix_pct"], Value::Null);
    assert_eq!(
        cells[0]["fix_of_fix_coverage_pct"], 0,
        "walked, no fix PRs: a real coverage zero: {cells:?}"
    );
}

#[test]
fn node_cost_sums_per_run_rows_and_refuses_cumulative_ones() {
    let row = |nid: &str, cost: f64, basis: Option<&str>| {
        let mut r = json!({"type": "execution", "graph_node_id": nid, "cost_usd": cost});
        if let Some(b) = basis {
            r["usage_basis"] = json!(b);
        }
        r
    };
    let rows = vec![
        row("n1", 1.0, Some("per_run")),
        row("n1", 2.0, None),
        row("n1", 40.0, Some("cumulative")),
        row("n1", 80.0, Some("mystery")),
    ];
    let cost = node_cost_usd(&json!({}), "n1", &LedgerIndex::build(&rows));
    assert_eq!(cost, Some(3.0));
    let only_cumulative = vec![row("n2", 9.0, Some("cumulative"))];
    let cost = node_cost_usd(&json!({}), "n2", &LedgerIndex::build(&only_cumulative));
    assert_eq!(cost, None, "a cumulative row alone is unmeasured, not 9.0");
    let node = json!({"cost_sessions": [{"cost_usd": 7.0, "usage_basis": "cumulative"}]});
    let cost = node_cost_usd(&node, "n3", &LedgerIndex::build(&[]));
    assert_eq!(
        cost, None,
        "cumulative cost_sessions are unmeasured, not 0.0"
    );
}
