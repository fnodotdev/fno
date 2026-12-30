use super::*;

const SHA: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678";

fn push(ts_ms: i64, sha: &str) -> Push {
    Push {
        ts_ms,
        branch: "feature/x".into(),
        sha: sha.into(),
        cwd: "/w".into(),
        session_id: Some("s1".into()),
    }
}

fn check(sha: &str, offset_s: i64, outcome: &str) -> Check {
    Check {
        branch: "feature/x".into(),
        sha: sha.into(),
        offset_s,
        outcome: outcome.into(),
    }
}

#[test]
fn a_push_reads_once_at_the_largest_elapsed_offset_and_a_final_outcome_ends_it() {
    let now = 16 * 60 * 1000;
    let p = push(0, SHA);
    assert_eq!(due(&[p.clone()], &[], now), vec![(p.clone(), 900)]);
    // Read at 15m: nothing more until 30m.
    let read = [check(SHA, 900, "pending")];
    assert!(due(&[p.clone()], &read, now).is_empty());
    assert_eq!(
        due(&[p.clone()], &read, 31 * 60 * 1000),
        vec![(p.clone(), 1800)]
    );
    // A wake, a green or a newer head ends the series.
    for outcome in ["woke", "green", "superseded", "red_no_session"] {
        assert!(due(&[p.clone()], &[check(SHA, 60, outcome)], 31 * 60 * 1000).is_empty());
    }
    // Under a minute nothing is due.
    assert!(due(&[p], &[], 59_000).is_empty());
}

fn red() -> Value {
    json!({"head": SHA, "pr_state": "OPEN", "verdict": "red", "green": false})
}

#[test]
fn a_red_on_known_flakes_waits_or_reruns_once_and_any_other_red_is_real() {
    // The real-red wake must pass mail send: one line, house style.
    let names = ["a", "b", "c", "d"];
    let text = wake_text(42, SHA, 900, &names, true);
    assert!(!text.contains('\n') && text.contains("c and 1 more"));
    assert!(crate::backlog::style_check::check(&text, "mail", None).is_empty());
    // The no-cancel variant names the key so the reader knows why the
    // runs survived, and passes mail send too.
    let held = wake_text(42, SHA, 900, &names, false);
    assert!(held.contains("pr.cancel_red_run=false"));
    assert!(held.contains("left running"));
    assert!(crate::backlog::style_check::check(&held, "mail", None).is_empty());
    // A red main carries says nothing was cancelled and passes mail send.
    let carried = main_carried_wake_text(42, SHA, 900, &names);
    assert!(carried.contains("Nothing was cancelled") && !carried.contains('\n'));
    assert!(crate::backlog::style_check::check(&carried, "mail", None).is_empty());
    // A slot pause names the tier, asks for no fix, and passes mail send.
    let passes = [json!({"ts": "2026-12-22T22:09:08Z", "data": {"cancelled": [
        {"pr": 42, "runs": [{"run": 31, "ok": true}, {"run": 32, "ok": true}]}]}})];
    let head = crate::ci_tier::Head {
        cancelled: vec![31, 32],
        ..Default::default()
    };
    let now = ts_ms(&passes[0]).unwrap();
    let note = crate::ci_tier::pause_note(42, SHA, &head, &passes, now).unwrap();
    let paused = slot_pause_wake_text(42, SHA, 1800, &["ci-required"], &note);
    assert!(paused.contains("Failing: ci-required. Slot pause: the CI tier cancelled 2 CI runs"));
    assert!(!paused.contains("fix it"), "{paused}");
    let findings = crate::backlog::style_check::check(&paused, "mail", None);
    assert!(findings.is_empty(), "{paused}");
    let flakes: HashSet<String> = ["stress".to_string()].into();
    let flaky = vec![("stress".to_string(), Some(7))];
    assert_eq!(
        decide(SHA, &red(), &flaky, true, &flakes, false),
        Verdict::FlakeWait
    );
    assert_eq!(
        decide(SHA, &red(), &flaky, false, &flakes, false),
        Verdict::FlakeRerun(vec![7])
    );
    // The rerun was spent on this head: the same red is now real.
    assert_eq!(
        decide(SHA, &red(), &flaky, false, &flakes, true),
        Verdict::Real
    );
    // One failing check off the ledger makes the whole red real, in flight or not.
    let mixed = vec![flaky[0].clone(), ("cargo-test".to_string(), Some(8))];
    assert_eq!(
        decide(SHA, &red(), &mixed, true, &flakes, false),
        Verdict::Real
    );
    // The ci-required aggregate sums up the rows beside it: it neither
    // turns a flake real nor hides a real failure.
    let aggregate = ("ci-required".to_string(), Some(9));
    let summed = vec![aggregate.clone(), ("stress".to_string(), Some(7))];
    assert_eq!(
        decide(SHA, &red(), &summed, false, &flakes, false),
        Verdict::FlakeRerun(vec![7])
    );
    let summed = vec![aggregate, ("cargo-test".to_string(), Some(8))];
    assert_eq!(
        decide(SHA, &red(), &summed, true, &flakes, false),
        Verdict::Real
    );
}

#[test]
fn a_new_head_a_closed_pr_or_a_degraded_serve_never_cancels() {
    let failing = vec![("cargo-test".to_string(), Some(8))];
    let none = HashSet::new();
    let moved = json!({"head": "ffff", "pr_state": "OPEN", "verdict": "red"});
    assert_eq!(
        decide(SHA, &moved, &failing, true, &none, false),
        Verdict::Superseded
    );
    let merged = json!({"head": SHA, "pr_state": "MERGED", "verdict": "green"});
    assert_eq!(
        decide(SHA, &merged, &[], false, &none, false),
        Verdict::Superseded
    );
    let mut stale = red();
    stale["stale_reason"] = json!("backoff");
    assert_eq!(
        decide(SHA, &stale, &failing, true, &none, false),
        Verdict::Pending
    );
    // A degraded row for the previous head does not end the series either.
    stale["head"] = json!("ffff");
    assert_eq!(
        decide(SHA, &stale, &failing, true, &none, false),
        Verdict::Pending
    );
    // A red the live rows no longer show is not acted on.
    assert_eq!(
        decide(SHA, &red(), &[], true, &none, false),
        Verdict::Pending
    );
    let green = json!({"head": SHA, "pr_state": "OPEN", "verdict": "green", "green": true});
    assert_eq!(
        decide(SHA, &green, &[], false, &none, false),
        Verdict::Green
    );
}

/// A read that failed ends no series, and a head that moved asks CI nothing.
#[test]
fn only_an_open_pr_at_the_pushed_head_reads_ci() {
    let none = HashSet::new();
    let unread = |_: &Value| -> Option<Value> { panic!("no CI read is due") };
    assert_eq!(facts(SHA, None, unread), None);
    for head in [
        json!({"head_sha": "ffff", "state": "OPEN"}),
        json!({"head_sha": SHA, "state": "MERGED"}),
    ] {
        let payload = facts(SHA, Some(head), unread).unwrap();
        assert_eq!(
            decide(SHA, &payload, &[], false, &none, false),
            Verdict::Superseded
        );
    }
    let current = json!({"head_sha": SHA, "state": "OPEN"});
    assert_eq!(
        facts(SHA, Some(current.clone()), |_| Some(red())),
        Some(red())
    );
    assert_eq!(facts(SHA, Some(current), |_| None), None);
}

#[test]
fn a_body_hold_only_red_wakes_with_the_closure_remedy_and_a_code_failure_stays_real() {
    // The body remedy must pass mail send: one line, house style.
    let names = ["check-pr-node-closure"];
    let text = body_hold_wake_text(42, SHA, 900, &names);
    assert!(
        !text.contains('\n')
            && text.contains("closure-trailer")
            && text.contains("Nothing was cancelled")
    );
    assert!(crate::backlog::style_check::check(&text, "mail", None).is_empty());
    // The classification: a body-hold-only failing set, bare or matrix-leg
    // rendered, reads BodyHold. One code failure beside the guard is a
    // mixed red: Real, the verdict whose arm cancels the head's in-flight
    // runs.
    let none: HashSet<String> = HashSet::new();
    let bare = vec![("check-pr-node-closure".to_string(), Some(7))];
    assert_eq!(
        decide(SHA, &red(), &bare, true, &none, false),
        Verdict::BodyHold
    );
    let leg = vec![("check-pr-node-closure (pull_request)".to_string(), Some(7))];
    assert_eq!(
        decide(SHA, &red(), &leg, true, &none, false),
        Verdict::BodyHold
    );
    let mixed = vec![
        ("check-pr-node-closure".to_string(), Some(7)),
        ("rust-ci".to_string(), Some(8)),
    ];
    assert_eq!(
        decide(SHA, &red(), &mixed, true, &none, false),
        Verdict::Real
    );
}
