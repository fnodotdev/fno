use super::*;

/// The age's instrument parses off the same wire, and on the
/// unknown paths the resolver's reason word stands in for it - but ONLY
/// the three unknown-path words. A `stalled` row's `api-error-tail`
/// reason describes its tail, not the age's instrument, and must never
/// masquerade as one. An older `fno` sending neither key parses None, so
/// absence renders as absence.
#[test]
fn the_activity_basis_parses_with_the_unknown_reason_as_fallback() {
    let answered = serde_json::json!({
        "state": "working",
        "last_activity_age_s": 12.0,
        "last_activity_basis": "last-entry",
    });
    assert_eq!(
        parse_truth_payload(&answered)
            .unwrap()
            .last_activity_basis
            .as_deref(),
        Some("last-entry")
    );
    let unresolvable = serde_json::json!({
        "state": "unknown",
        "reason": "resolver-error",
    });
    assert_eq!(
        parse_truth_payload(&unresolvable)
            .unwrap()
            .last_activity_basis
            .as_deref(),
        Some("resolver-error"),
        "a crashed resolver must not render as a blank row"
    );
    let stalled_with_tail_reason = serde_json::json!({
        "state": "stalled",
        "reason": "api-error-tail",
        "last_activity_basis": "mtime",
    });
    assert_eq!(
        parse_truth_payload(&stalled_with_tail_reason)
            .unwrap()
            .last_activity_basis
            .as_deref(),
        Some("mtime"),
        "a tail reason never stands in for the instrument word"
    );
    let older = serde_json::json!({"state": "working"});
    assert!(parse_truth_payload(&older)
        .unwrap()
        .last_activity_basis
        .is_none());
}

#[test]
fn resume_lowering_treats_a_gone_process_as_dead() {
    // the resume variant lowers a live-seeming state the verdict
    // falsified with PROCESS-gone evidence to "stalled", so the relaunch arm
    // fires for a pane-gone worker instead of the inconclusive refusal.
    assert_eq!(
        lower_state_for_resume("working", Some("unreachable"), Some("pane-gone")),
        "stalled"
    );
    assert_eq!(
        lower_state_for_resume("working", Some("unreachable"), Some("process-gone")),
        "stalled"
    );
    // An exit record is the same affirmative evidence class: reconcile
    // PROVED the child gone before writing it, so a daemon-stopped row
    // relaunches too instead of refusing inconclusive forever.
    assert_eq!(
        lower_state_for_resume("working", Some("unreachable"), Some("exit-recorded")),
        "stalled"
    );
    // A silent / no-evidence unreachable is NOT affirmatively dead: the
    // process may still be alive, so it stays "unreachable" (resume's
    // inconclusive refusal, never a relaunch that would double-write).
    assert_eq!(
        lower_state_for_resume("working", Some("unreachable"), Some("silent")),
        "unreachable"
    );
    assert_eq!(
        lower_state_for_resume("working", Some("unreachable"), None),
        "unreachable"
    );
    // Monotone: a terminal state is never rewritten, and the shared lowering
    // still owns the reachable / no-verdict cases unchanged.
    assert_eq!(
        lower_state_for_resume("done", Some("unreachable"), Some("pane-gone")),
        "done"
    );
    assert_eq!(lower_state_for_resume("working", None, None), "working");
    assert_eq!(
        lower_state_for_resume("working", Some("reachable"), Some("transcript")),
        "working"
    );
}

/// A session silent since before a reboot reads its real silence here,
/// while the awake age it carries beside it stays the boot-clamped value
/// the reapers read. No stamp is no age, never the awake one.
#[test]
fn the_real_age_reads_the_stamp_not_the_awake_clock() {
    let twelve_days_ago = serde_json::json!({
        "state": "stalled",
        "last_activity_age_s": 13_904.0,
        "last_event_at": "2026-12-14T22:00:00Z",
    });
    let probe = parse_truth_payload(&twelve_days_ago).unwrap();
    let now = crate::session_truth::parse_stamp("2026-12-27T01:53:00Z").unwrap();
    assert_eq!(probe.real_age_s(now), Some(1_050_780.0));
    assert_eq!(probe.last_activity_age_s, Some(13_904.0));
    let unstamped = serde_json::json!({"state": "working", "last_activity_age_s": 13_904.0});
    assert_eq!(
        parse_truth_payload(&unstamped).unwrap().real_age_s(now),
        None
    );
}
