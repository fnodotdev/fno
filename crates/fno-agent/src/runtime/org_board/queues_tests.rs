use super::*;

/// A minimal board: every source reads empty except the two PR streams.
/// Scope narrowed to `x-in` so the cross-territory PR exercises AC8.
fn pr_board_inputs(prs: Value, pr_nodes: Value) -> BoardInputs {
    let empty = SourceRead::ok(json!([]));
    BoardInputs {
        ready: empty.clone(),
        claims: empty.clone(),
        claimed_nodes: empty.clone(),
        holder_activity: HashMap::new(),
        drivers: SourceRead::ok(json!([])),
        holder_activity_error: None,
        holder_activity_starved: false,
        prs: SourceRead::ok(prs),
        pr_nodes: SourceRead::ok(pr_nodes),
        pr_gates: SourceRead::ok(json!([])),
        outstanding: empty.clone(),
        needs: empty.clone(),
        tasks: empty.clone(),
        repo_root: String::new(),
        lane: empty.clone(),
        undispatched: SourceRead::ok(json!([])),
        blocked_child: empty.clone(),
        stranded: SourceRead::ok(json!([])),
        worked: empty,
        entries: None,
        held: Default::default(),
        warnings: Vec::new(),
        autonomous_merge: true,
        scope_ids: Some(HashSet::from(["x-in".to_string()])),
        role_scope: Some("x-in".to_string()),
        foreign_owned: SourceRead::ok(json!([])),
    }
}

fn queue_rows(board: &Value, name: &str) -> Vec<Value> {
    board["queues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|q| q["name"] == name)
        .map(|q| q["rows"].as_array().unwrap().clone())
        .unwrap_or_default()
}

fn queue_field(board: &Value, name: &str, field: &str) -> String {
    board["queues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|q| q["name"] == name)
        .and_then(|q| q[field].as_str())
        .unwrap_or_default()
        .to_string()
}

/// The check-in reads `undriven_pr`, `unplanned`, `undispatched` and
/// `blocked_child` from a board that asked for no merge verdict, no
/// question liveness and no needs fold. Those four take none of the
/// three, so they stay `ok` when the three read not-read.
#[test]
fn a_dispatch_only_board_keeps_the_check_in_queues_ok() {
    let cause = "not-read: this board asked for dispatch queues only";
    let not_read = SourceRead::over_budget(cause.to_string());
    let mut inputs = pr_board_inputs(json!([]), json!([]));
    inputs.outstanding = not_read.clone();
    inputs.needs = not_read.clone();
    inputs.pr_gates = not_read;
    let board = build_board(&inputs);
    for name in ["undriven_pr", "unplanned", "undispatched", "blocked_child"] {
        assert_eq!(
            queue_field(&board, name, "status"),
            "ok",
            "queue {name}: {}",
            queue_field(&board, name, "error")
        );
    }
    // The control: each not-read source reaches its own consumer by name.
    for name in ["operator_question", "unreachable_worker"] {
        assert_eq!(
            queue_field(&board, name, "status"),
            "over_budget",
            "queue {name}"
        );
        assert!(
            queue_field(&board, name, "error").contains(cause),
            "queue {name}: {}",
            queue_field(&board, name, "error")
        );
    }
}

#[test]
fn a_cross_territory_mergeable_pr_stays_visible_as_out_of_scope() {
    let inputs = pr_board_inputs(
        json!([
            {"number": 101, "title": "in-scope PR"},
            {"number": 202, "title": "cross-territory review nomination"},
        ]),
        json!([
            {"id": "x-in", "pr_number": 101},
            {"id": "x-out", "pr_number": 202},
        ]),
    );

    let board = build_board(&inputs);

    // AC7: the scoped lead's actionable mergeable queue holds only its own PR.
    let mergeable = queue_rows(&board, "mergeable_pr");
    assert_eq!(mergeable.len(), 1);
    assert_eq!(mergeable[0]["number"], 101);
    // AC8: the nomination is demoted, never hidden - the row stays
    // visible with its queue and id, so the review lane can reach it.
    let out = queue_rows(&board, "out_of_scope");
    assert!(
        out.iter()
            .any(|r| r["id"] == "x-out" && r["queue"] == "mergeable_pr"),
        "cross-territory nomination vanished from the board: {out:?}"
    );
}

#[test]
fn a_review_hold_renders_its_blockers_and_reads_not_actionable() {
    // the listing called the PR green and mergeable; the gate
    // holds it. The row stays visible, names its blockers, and the
    // termination reader gets no next-action from it.
    let mut inputs = pr_board_inputs(
        json!([
            {"number": 1709, "title": "green but held"},
        ]),
        json!([{"id": "x-in", "pr_number": 1709}]),
    );
    inputs.pr_gates = SourceRead::ok(json!([
        {"number": 1709, "ready": false,
         "ready_blockers": ["review_in_flight", "review_coverage_uncovered"]},
    ]));

    let board = build_board(&inputs);

    let mergeable = queue_rows(&board, "mergeable_pr");
    assert_eq!(
        mergeable.len(),
        1,
        "the row must stay visible: {mergeable:?}"
    );
    assert_eq!(mergeable[0]["ready"], json!(false));
    assert_eq!(
        mergeable[0]["ready_blockers"],
        json!(["review_in_flight", "review_coverage_uncovered"])
    );
    assert_eq!(mergeable[0]["actionable"], json!(false));
    let q = board["queues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|q| q["name"] == "mergeable_pr")
        .unwrap();
    assert_eq!(
        q["count"],
        json!(0),
        "not-ready rows are not actionable: {q}"
    );
}

#[test]
fn undriven_pr_excludes_owner_held_pr_but_keeps_unheld_driverless_pr() {
    let mut inputs = pr_board_inputs(
        json!([
            {"number": 1709, "title": "owner held"},
            {"number": 1710, "title": "another gate blocker"},
        ]),
        json!([
            {"id": "x-in", "pr_number": 1709},
            {"id": "x-free", "pr_number": 1710},
        ]),
    );
    inputs.scope_ids = Some(HashSet::from(["x-in".to_string(), "x-free".to_string()]));
    inputs.pr_gates = SourceRead::ok(json!([
        {"number": 1709, "ready": false, "ready_blockers": ["pr_hold"]},
        {"number": 1710, "ready": false, "ready_blockers": ["review_in_flight"]},
    ]));

    let board = build_board(&inputs);

    let mergeable = queue_rows(&board, "mergeable_pr");
    assert_eq!(mergeable.len(), 2, "held PRs remain visible: {mergeable:?}");
    let undriven = queue_rows(&board, "undriven_pr");
    assert!(
        undriven.iter().all(|row| row["id"] != "x-in"),
        "owner-held PR was named for dispatch: {undriven:?}"
    );
    assert!(
        undriven.iter().any(|row| row["id"] == "x-free"),
        "unheld driverless PR disappeared: {undriven:?}"
    );
}

fn active_probe(token: &str) -> (String, crate::truth_probe::TruthProbe) {
    (
        token.to_string(),
        crate::truth_probe::TruthProbe {
            state: "working".to_string(),
            provider_refusal: None,
            harness_title: None,
            reachability: Some("reachable".to_string()),
            basis: Some("transcript".to_string()),
            last_activity_age_s: Some(30.0),
            last_activity_basis: None,
            last_event_at: None,
            last_message: None,
            observed_model: Value::Null,
        },
    )
}

#[test]
fn a_scoped_board_keeps_a_p2_undispatched_row_the_unscoped_board_drops() {
    let mut inputs = pr_board_inputs(json!([]), json!([]));
    inputs.undispatched = SourceRead::ok(json!([
        {"id": "x-in", "priority": "p2", "title": "a p2 plan in scope"},
    ]));
    let scoped = build_board(&inputs);
    assert_eq!(queue_rows(&scoped, "undispatched").len(), 1, "{scoped}");
    inputs.scope_ids = None;
    inputs.role_scope = None;
    let unscoped = build_board(&inputs);
    assert!(
        queue_rows(&unscoped, "undispatched").is_empty(),
        "{unscoped}"
    );
}

#[test]
fn undriven_pr_counts_a_driver_on_a_node_that_binds_the_pr() {
    // AC7-HP first half: node A holds open PR P with no driver of its
    // own; node B binds P through additional_prs and has a live driver.
    // The PR has a driver, so A is not listed.
    let mut inputs = pr_board_inputs(
        json!([]),
        json!([
            {"id": "x-aaaa", "priority": "p1", "status": "in_progress",
             "title": "driven through a bound node", "pr_number": 2187},
            {"id": "x-bbbb", "priority": "p2", "status": "in_progress",
             "title": "the bound driver's node",
             "additional_prs": [{"number": 2187, "url": "https://example.com/pr/2187"}]},
        ]),
    );
    inputs.scope_ids = None;
    inputs.role_scope = None;
    inputs.entries = Some(Arc::new(vec![
        json!({
            "id": "x-aaaa", "status": "in_progress", "pr_number": 2187,
        }),
        json!({
            "id": "x-bbbb", "status": "in_progress",
            "additional_prs": [{"number": 2187, "url": "https://example.com/pr/2187"}],
        }),
    ]));
    inputs.drivers = SourceRead::ok(json!([
        {"name": "t-x-bbbb-worker", "node": "x-bbbb", "token": "uuid-bbbb"},
    ]));
    let (token, probe) = active_probe("uuid-bbbb");
    inputs.holder_activity.insert(token, probe);
    let board = build_board(&inputs);
    let rows = queue_rows(&board, "undriven_pr");
    assert!(
        rows.iter().all(|r| r["id"] != "x-aaaa"),
        "a PR driven through a bound node was named undriven: {rows:?}"
    );
}

#[test]
fn an_unread_gate_is_never_filed_as_undriven() {
    // AC8-HP: no gate row leaves `ready` null, which is no
    // evidence of a driverless PR. The PR stays visible under
    // mergeable_pr and out of undriven_pr.
    let inputs = pr_board_inputs(
        json!([
            {"number": 1712, "title": "gate never answered"},
        ]),
        json!([{"id": "x-in", "pr_number": 1712}]),
    );

    let board = build_board(&inputs);

    let mergeable = queue_rows(&board, "mergeable_pr");
    assert_eq!(mergeable.len(), 1, "the row stays visible: {mergeable:?}");
    assert_eq!(mergeable[0]["ready"], Value::Null);
    let undriven = queue_rows(&board, "undriven_pr");
    assert!(
        undriven.iter().all(|r| r["id"] != "x-in"),
        "an unread gate was filed as undriven: {undriven:?}"
    );
}

#[test]
fn an_open_prove_it_fail_becomes_a_failed_verdict_queue_row() {
    let outstanding = json!({
        "verdicts": {"total": 1, "error": null, "items": [{
            "node": "x-aaaa",
            "report": "/plans/a.md.artifacts/coverage/REPORT.md",
            "verdict": "FAIL",
            "claim": "the probe rejects incomplete evidence",
            "status": "done",
            "mtime": "2026-09-08T20:56:56Z",
        }]}
    });
    let rows = verdict_rows_from(&outstanding);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["node"], "x-aaaa");
    let q = queue(
        "failed_verdict",
        "src".to_string(),
        &SourceRead::ok(outstanding),
        rows,
        true,
        String::new(),
        "fno inbox outstanding",
        None,
    );
    assert_eq!(q.count, 1);
    assert_eq!(queue_json(&q)["count"], 1);
    // No open rows, no queue row: silence is the steady state.
    assert!(verdict_rows_from(&json!({})).is_empty());
    assert!(verdict_rows_from(&json!({"verdicts": {"items": []}})).is_empty());
}

#[test]
fn blocked_rows_err_on_a_broken_store() {
    // AC4-ERR
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("events.jsonl");
    std::fs::write(dir.path().join("events.db"), b"not a database").unwrap();
    assert!(read_blocked_rows(&journal).is_err());
}
