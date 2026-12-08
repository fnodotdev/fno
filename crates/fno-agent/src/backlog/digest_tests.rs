use super::*;

// A loop_check line in the Python (Branch A) envelope.
fn loop_check(
    ts: &str,
    session: &str,
    head: &str,
    pr: &str,
    ci: &str,
    reviewed: bool,
    decision: &str,
) -> String {
    format!(
        r#"{{"ts":"{ts}","type":"loop_check","source":"hook","data":{{"session_id":"{session}","fingerprint":"{head}|{pr}|{ci}|none","pr_state":"{pr}","ci":"{ci}","reviewed":{reviewed},"decision":"{decision}","intent":"promise"}}}}"#
    )
}

#[test]
fn happy_names_pr_blocked_and_cost() {
    // Agent committed twice (base -> c1 -> c2 = 2 transitions), opened PR#42,
    // blocked once then resolved.
    let events = [
        loop_check(
            "2026-07-03T01:00:00Z",
            "sess-A",
            "base",
            "none",
            "PENDING",
            false,
            "block",
        ),
        loop_check(
            "2026-07-03T02:00:00Z",
            "sess-A",
            "c1",
            "OPEN",
            "PENDING",
            false,
            "block",
        ),
        loop_check(
            "2026-07-03T03:00:00Z",
            "sess-A",
            "c2",
            "OPEN",
            "SUCCESS",
            true,
            "allow",
        ),
    ]
    .join("\n");
    let runs = [
        serde_json::json!({"session_id":"sess-A","cost_usd":1.5,"pr_number":42,"pr_url":"https://x/pull/42","completed":"2026-07-03T03:00:00Z"}),
    ];

    let d = fold(&events, &runs, "sess-A", "2026-07-03T00:00:00Z");
    assert_eq!(d.pr_number, Some(42), "PR named");
    assert_eq!(d.commits, 2, "base->c1->c2 = 2 commits");
    // Two consecutive block rows are ONE spell (episode), then resolved.
    assert_eq!(d.blocked_episodes, 1);
    assert!(d.resolved, "a later allow resolved the block");
    assert_eq!(d.cost_usd, 1.5);
    assert!(d.reviewed);
    assert_eq!(d.skipped_lines, 0);
    // The rendered lines carry the PR and the block.
    assert!(
        d.lines.iter().any(|l| l.contains("#42")),
        "lines name the PR: {:?}",
        d.lines
    );
    assert!(
        d.lines.iter().any(|l| l.contains("block")),
        "lines name the block"
    );
}

#[test]
fn corrupt_line_is_skipped_and_counted() {
    let events = [
        loop_check(
            "2026-07-03T02:00:00Z",
            "sess-A",
            "c1",
            "OPEN",
            "SUCCESS",
            true,
            "allow",
        ),
        "{ this is not valid json".to_string(),
        "".to_string(),
    ]
    .join("\n");
    let d = fold(&events, &[], "sess-A", "");
    assert_eq!(d.skipped_lines, 1, "one bad line, blank line not counted");
    assert_eq!(d.pr_state.as_deref(), Some("OPEN"));
}

#[test]
fn node_id_selector_resolves_via_run_rows_to_events() {
    // The mux client hands a node id (worktree basename), not a session id.
    // The run row maps the node -> its fno session id, which then finds
    // the loop_check events.
    let runs = [
        serde_json::json!({"graph_node_id":"x-aaaa","worktree":"/w/footnote/x-aaaa","session_id":"20260703T-abc","cost_usd":2.0,"pr_number":99,"pr_url":"https://x/pull/99","completed":"2026-07-03T03:00:00Z"}),
    ];
    let events = loop_check(
        "2026-07-03T02:00:00Z",
        "20260703T-abc",
        "c1",
        "OPEN",
        "SUCCESS",
        true,
        "block",
    );
    let d = fold(&events, &runs, "x-aaaa", "");
    assert_eq!(
        d.pr_number,
        Some(99),
        "PR resolved from the run rows by node id"
    );
    assert_eq!(d.cost_usd, 2.0);
    assert_eq!(
        d.pr_state.as_deref(),
        Some("OPEN"),
        "events found via the resolved session id"
    );
    assert_eq!(d.blocked_episodes, 1);
}

#[test]
fn mirrored_events_are_folded_once() {
    // The same block spell mirrored into both event sources (project +
    // global, concatenated) must not double the episode count.
    let one = loop_check(
        "2026-07-03T01:00:00Z",
        "s",
        "a",
        "OPEN",
        "FAILURE:x",
        false,
        "block",
    );
    let events = [one.clone(), one].join("\n");
    let d = fold(&events, &[], "s", "");
    assert_eq!(d.blocked_episodes, 1, "the duplicate line is folded once");
}

#[test]
fn reblock_after_resolve_reads_unresolved() {
    // block -> allow (resolved) -> block again, still blocked at the end.
    // `resolved` must reflect the LAST episode (unresolved), not the earlier
    // resolution (gemini high-priority finding).
    let events = [
        loop_check(
            "2026-07-03T01:00:00Z",
            "s",
            "a",
            "OPEN",
            "FAILURE:x",
            false,
            "block",
        ),
        loop_check(
            "2026-07-03T02:00:00Z",
            "s",
            "b",
            "OPEN",
            "SUCCESS",
            true,
            "allow",
        ),
        loop_check(
            "2026-07-03T03:00:00Z",
            "s",
            "c",
            "OPEN",
            "FAILURE:y",
            false,
            "block",
        ),
    ]
    .join("\n");
    let d = fold(&events, &[], "s", "");
    assert_eq!(d.blocked_episodes, 2);
    assert!(!d.resolved, "the current (last) block is unresolved");
    assert_eq!(d.state, "blocked");
    assert!(d.lines.iter().any(|l| l.contains("UNRESOLVED")));
}

#[test]
fn since_epoch_scopes_to_the_absence_window() {
    // Two loop_checks: one before the "detach", one after. An epoch bound at
    // the detach time must exclude the earlier one.
    let events = [
        loop_check(
            "2026-07-03T01:00:00Z",
            "sess-A",
            "old",
            "OPEN",
            "PENDING",
            false,
            "block",
        ),
        loop_check(
            "2026-07-03T05:00:00Z",
            "sess-A",
            "new",
            "OPEN",
            "SUCCESS",
            true,
            "allow",
        ),
    ]
    .join("\n");
    // 2026-07-03T03:00:00Z == 1751511600 epoch.
    let detach = crate::state::rfc3339_like_to_secs("2026-07-03T03:00:00Z").unwrap();
    let d = fold_since(&events, &[], "sess-A", Since::Epoch(detach));
    assert_eq!(
        d.blocked_episodes, 0,
        "the pre-detach block is out of window"
    );
    assert!(d.reviewed, "the in-window allow still counts");
    assert!(d.since.starts_with("epoch:"));
}
