use super::*;

fn input(seed: &str, node: Option<&str>) -> GateInput {
    GateInput {
        name: "t-x-1".to_string(),
        substrate: "thread".to_string(),
        flags: Default::default(),
        route_provider: None,
        harness: None,
        node: node.map(str::to_string),
        account: None,
        caller_session: None,
        succession_scope: None,
        holder_pid: None,
        seed: Some(seed.to_string()),
        session_phase: None,
        background_job: false,
    }
}

#[test]
fn term_names_the_count_and_the_cap() {
    let term = open_pr_term(Some(36), 20).expect("above cap holds");
    assert!(
        term.contains("36 open PRs") && term.contains("cap 20"),
        "{term}"
    );
    assert_eq!(open_pr_term(Some(20), 20), None, "at the cap passes");
    assert_eq!(open_pr_term(Some(99), 0), None, "0 disables");
    assert_eq!(open_pr_term(None, 20), None, "unreadable fails open");
}

#[test]
fn new_target_seat_over_cap_is_refused_with_the_count() {
    let td = tempfile::tempdir().unwrap();
    let refusal = gate_with(
        td.path(),
        &input("/fno:target x-1", Some("x-1")),
        |_| false,
        |_| Ok(OpenPrs::counted(36)),
    )
    .unwrap_err();
    assert_eq!(refusal.exit_code, EXIT_OPEN_PR_CAP);
    let receipt = refusal.receipt.expect("receipt");
    assert_eq!(receipt["reason"], "open_pr_cap");
    assert_eq!(receipt["open_prs"], 36);
    assert_eq!(receipt["max_open_prs"], 20);
    assert_eq!(
        receipt.pointer("/draft_prs_skipped"),
        Some(&serde_json::json!(0))
    );
}

#[test]
fn drafts_are_skipped_and_the_receipt_names_them() {
    let td = tempfile::tempdir().unwrap();
    let seat = input("/fno:target x-1", Some("x-1"));
    let refusal = gate_with(
        td.path(),
        &seat,
        |_| false,
        |_| {
            Ok(OpenPrs {
                count: 25,
                drafts: 8,
                heads: Vec::new(),
            })
        },
    )
    .unwrap_err();
    let receipt = refusal.receipt.expect("receipt");
    assert_eq!(
        receipt.pointer("/draft_prs_skipped"),
        Some(&serde_json::json!(8))
    );
}

#[test]
fn work_on_a_node_with_a_pr_and_non_target_seeds_still_run() {
    let td = tempfile::tempdir().unwrap();
    let over = |_: &Path| Ok(OpenPrs::counted(36));
    assert!(gate_with(
        td.path(),
        &input("/fno:target x-1", Some("x-1")),
        |_| true,
        over
    )
    .is_ok());
    assert!(gate_with(
        td.path(),
        &input("/fno:fix ci", Some("x-1")),
        |_| false,
        over
    )
    .is_ok());
    assert!(gate_with(
        td.path(),
        &input("/fno:target x-1", Some("x-1")),
        |_| false,
        |_| Ok(OpenPrs::counted(20))
    )
    .is_ok());
}

#[test]
fn a_node_with_an_open_branch_pr_is_exempt_without_a_graph_link() {
    let td = tempfile::tempdir().unwrap();
    let open = |heads: &[&str]| {
        let heads: Vec<String> = heads.iter().map(|h| h.to_string()).collect();
        move |_: &Path| {
            Ok(OpenPrs {
                count: 36,
                drafts: 0,
                heads: heads.clone(),
            })
        }
    };
    let seat = input("/fno:target x-77", Some("x-77"));
    // No feature/ head: only the segment match admits these.
    let held = open(&["feat/x-77-copy-menu", "bugfix/x-77-deskew"]);
    assert!(gate_with(td.path(), &seat, |_| false, held).is_ok());
    let other = open(&["feature/x-77b-other", "feature/x-1-a", "feat/box-x-77-a"]);
    assert!(gate_with(td.path(), &seat, |_| false, other).is_err());
}

#[test]
fn a_prompt_first_seed_names_the_exempt_node_without_a_flag() {
    let td = tempfile::tempdir().unwrap();
    let over = |_: &Path| Ok(OpenPrs::counted(36));
    // The node rides the seed's command slot; the gate resolves it
    // through the seed scanner, whose node-id shape wants the full
    // x-<4 hex> form, and the graph leg exempts the seat.
    assert!(gate_with(
        td.path(),
        &input("/fno:target x-7777", None),
        |node| node == "x-7777",
        over
    )
    .is_ok());
    // A seed whose command slot names no node stays a new-work seat.
    let refusal = gate_with(
        td.path(),
        &input("/fno:target \"polish the mux\"", None),
        |_| false,
        over,
    )
    .unwrap_err();
    assert_eq!(refusal.exit_code, EXIT_OPEN_PR_CAP);
}

#[test]
fn the_graph_leg_reads_the_real_row_store() {
    let td = tempfile::tempdir().unwrap();
    let graph = td.path().join("graph.json");
    let row = serde_json::json!({
        "id": "x-9999",
        "slug": "copy-menu",
        "status": "in_review",
        "title": "copy menu",
        "pr_number": 522,
        "pr_url": "https://github.com/fnodotdev/fno/pull/522"
    });
    crate::graph_store::seed_rows(&graph, &[row]).expect("seed rows");
    assert!(node_has_pr_at(&graph, "x-9999"), "the linked PR reads");
    assert!(
        !node_has_pr_at(&graph, "x-8888"),
        "an unlinked node reads false"
    );
    // Over cap, the exemption through the real reader passes the seat.
    let over = |_: &Path| Ok(OpenPrs::counted(36));
    assert!(gate_with(
        td.path(),
        &input("/fno:target x-9999", Some("x-9999")),
        |node| node_has_pr_at(&graph, node),
        over
    )
    .is_ok());
}

#[test]
fn an_unreadable_count_passes() {
    let td = tempfile::tempdir().unwrap();
    let down = |_: &Path| Err("gh down".to_string());
    assert!(gate_with(td.path(), &input("/fno:target x-1", None), |_| false, down).is_ok());
}
