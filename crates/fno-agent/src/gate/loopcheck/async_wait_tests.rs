use super::super::{build_block_reason, Coverage, CoverageReport, RangeTiling};
use super::*;

#[test]
fn only_transient_read_failures_take_the_wait_directive() {
    use super::super::bounded_run::ReadErrorKind;
    // The measured wedge shapes: retry-timed by construction.
    assert!(read_failure_is_transient(
        ReadErrorKind::TimedOut,
        "pr_info_rest"
    ));
    assert!(read_failure_is_transient(
        ReadErrorKind::BudgetRefused,
        "pr_info_rest"
    ));
    assert!(read_failure_is_transient(
        ReadErrorKind::Failed,
        "pr_info_rest"
    ));
    // A payload that parsed wrong is a code defect, not a wait.
    assert!(!read_failure_is_transient(
        ReadErrorKind::Failed,
        "pr_info_rest_parse"
    ));
    // Spawn trouble is an environment problem, not a wait.
    assert!(!read_failure_is_transient(
        ReadErrorKind::Unrunnable,
        "pr_info_rest"
    ));
}

/// An open PR whose head matches local HEAD, CI still pending, no
/// findings - the same shape `loopcheck.rs` tests build, with the
/// mergeable field reading CONFLICTING.
fn conflicting_pr() -> PrInfo {
    PrInfo {
        range_tiling: RangeTiling::default(),
        state: PrState::Open,
        number: 404,
        head_oid: "abc".to_string(),
        ci_conclusion: CiConclusion::Pending,
        failing_checks: vec![],
        outside_hold_only: false,
        ci_has_pending: true,
        ci_unmeasured: None,
        merged_unpassed: None,
        mergeable: "CONFLICTING".to_string(),
        merge_slot_holder: None,
        merge_hold: None,
        base_behind: false,
        latest_review_ts: "none".to_string(),
        reviewed: false,
        missing_bots: vec![],
        bot_nudges: vec![],
        stale_bots: vec![],
        unaddressed_findings: vec![],
        review_skipped: false,
        human_approval_owed: false,
        unattested_reviewers: vec![],
        malformed_attestations: 0,
        posture: None,
        coverage: CoverageReport {
            fail_at_head: false,
            github_approval_satisfies: false,
            coverage: Coverage::Covered(0),
            verdicts: vec![],
            min_reviewers_shortfall: None,
        },
    }
}

#[test]
fn conflicting_head_with_stale_settled_checks_still_refuses() {
    // The shape measured on a live conflicting PR: the runs on the head
    // concluded green before the base moved. No new check can start on
    // this head and those results are stale, so the idle still refuses
    // and the receipt still teaches the rebase - whatever the count says.
    let pr = PrInfo {
        ci_conclusion: CiConclusion::Success,
        ci_has_pending: false,
        ..conflicting_pr()
    };
    assert_eq!(async_wait_class(&pr, true, true), None);
    let reason = build_block_reason(&pr, "abc", true, true, None);
    assert!(reason.contains("CONFLICTING"), "got: {reason}");
    assert!(reason.contains("fno do pr push"), "got: {reason}");
    assert!(reason.contains("no new check run"), "got: {reason}");
    assert!(reason.contains("before the base moved"), "got: {reason}");
}

/// A green, shipped, fully-reviewed PR whose sole remaining blocker is
/// the merge slot held by another PR - the measured specimen shape.
fn held_green_pr() -> PrInfo {
    PrInfo {
        ci_conclusion: CiConclusion::Success,
        ci_has_pending: false,
        reviewed: true,
        mergeable: "MERGEABLE".to_string(),
        merge_slot_holder: Some(2135),
        ..conflicting_pr()
    }
}

/// A live merge freeze covers the PR while the user's question is
/// open. Fixture line mirrors `holds_pr_line`'s render.
fn frozen_pr() -> PrInfo {
    PrInfo {
        merge_hold: Some(
            "a merge freeze holds (hold while the operator rules) - \
                 merge-freeze:o/r@sha:abc - only the user lifts it"
                .to_string(),
        ),
        ..held_green_pr()
    }
}

#[test]
fn merge_hold_parks_a_frozen_green_pr_with_no_watcher() {
    // The legal wait this node exists to grant: a green, shipped,
    // finding-free PR under a recorded freeze idles on the hold, instead
    // of the gate re-invoking a worker the user froze until it
    // self-cancels.
    assert_eq!(
        async_wait_class(&frozen_pr(), true, true),
        Some("merge_hold")
    );
    let reason = build_block_reason(&frozen_pr(), "abc", true, true, None);
    assert!(reason.contains("merge freeze holds"), "got: {reason}");
    assert!(reason.contains("a legal wait"), "got: {reason}");
    assert!(
        reason.contains("<watching reason=\"person\" on=\"freeze\" pr=\"404\">"),
        "got: {reason}"
    );
    assert!(!reason.contains("fno do pr wait"), "got: {reason}");
}

#[test]
fn a_real_check_beside_the_hold_refuses_the_idle() {
    // One failing name off the hold list keeps the idle refused and the
    // generic red render: that log is this PR's to read.
    let mut pr = conflicting_pr();
    pr.mergeable = "MERGEABLE".to_string();
    pr.ci_conclusion = CiConclusion::Failure(Some("cargo-test".to_string()));
    pr.failing_checks = vec![
        "channel (fno-sh-fresh)".to_string(),
        "cargo-test".to_string(),
    ];
    assert_eq!(async_wait_class(&pr, true, true), None);
    let reason = build_block_reason(&pr, "abc", true, true, None);
    assert!(reason.contains("CI red"), "got: {reason}");
}

#[test]
fn fire_budget_refusal_names_the_budget_not_a_failed_read() {
    use super::super::bounded_run::GhReadError;
    let text = GhReadError::budget_refused("pr_info_rest").render();
    assert!(text.contains("stop-gate fire budget"), "got: {text}");
    assert!(text.contains("GitHub was never asked"), "got: {text}");
    assert!(!text.contains("failed"), "got: {text}");
}
