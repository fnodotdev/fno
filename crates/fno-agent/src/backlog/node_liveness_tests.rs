use super::*;

fn rec(host: &str, session: &str, expires_at: i64) -> ClaimRecord {
    let mut r: ClaimRecord = serde_json::from_value(json!({
        "key": "node:x-1", "holder": "target-session:s", "acquired_at": 0,
        "pid": null, "host": host,
    }))
    .unwrap();
    r.session_id = Some(session.into());
    r.expires_at = Some(expires_at);
    r
}

#[test]
fn verdict_needs_a_live_run_a_bounded_wait_or_a_young_recovery() {
    let now = 10 * RECOVERY_BOUND_MS;
    let here = |state| Facts {
        now_ms: now,
        claim: Some((rec("h", "s", now + 1), state, "pid-absent".into())),
        same_machine: true,
        ..Default::default()
    };
    assert_eq!(
        verdict(&here(ClaimState::Live)),
        Verdict::Live {
            basis: "pid-absent".into()
        }
    );
    // A dead pid alone is evidence, never liveness.
    assert_eq!(
        verdict(&here(ClaimState::Suspect)),
        Verdict::Uncovered {
            reason: "claim-suspect:pid-absent".into()
        }
    );
    let mut watching = here(ClaimState::Suspect);
    watching.watch_bound_ms = Some(now + 5);
    assert!(
        matches!(verdict(&watching), Verdict::Waiting { kind: "watching", bound_ms, .. } if bound_ms == now + 5)
    );
    watching.watch_bound_ms = Some(now - 5);
    assert!(matches!(verdict(&watching), Verdict::Uncovered { .. }));
    let mut recovering = here(ClaimState::Stale);
    recovering.task_since_ms = Some(now - 1);
    assert_eq!(
        verdict(&recovering),
        Verdict::Recovering { since_ms: now - 1 }
    );
    recovering.task_since_ms = Some(now - RECOVERY_BOUND_MS);
    assert!(matches!(verdict(&recovering), Verdict::Uncovered { .. }));
}

#[test]
fn a_listed_working_job_is_never_restarted() {
    use crate::claude_roster::{ClaudeAgentRow, ClaudeAgentsSnapshot};
    let row = |state: &str, pid| ClaudeAgentRow::new("aa92c0d7", Some(state)).with_pid(pid);
    let known = |r| ClaudeAgentsSnapshot::known(vec![r]);
    assert!(listing_shows_running(
        &known(row("working", Some(7))),
        "aa92c0d7"
    ));
    assert!(!listing_shows_running(
        &known(row("stopped", None)),
        "aa92c0d7"
    ));
    assert!(!listing_shows_running(
        &ClaudeAgentsSnapshot::known(vec![]),
        "aa92c0d7"
    ));
    assert!(listing_shows_running(
        &ClaudeAgentsSnapshot::unknown("broken"),
        "aa92c0d7"
    ));
}

#[test]
fn sweep_files_once_past_grace_closes_when_covered_and_the_reader_refuses_stale() {
    let uncovered = Verdict::Uncovered {
        reason: "no-claim".into(),
    };
    assert_eq!(action(&uncovered, 0, GRACE_MS - 1, false), Action::None);
    assert_eq!(action(&uncovered, 0, GRACE_MS, false), Action::File);
    assert_eq!(action(&uncovered, 0, GRACE_MS, true), Action::None);
    assert_eq!(
        action(
            &Verdict::Live {
                basis: "live".into()
            },
            0,
            0,
            true
        ),
        Action::Close
    );
    let mut doc = json!({"measured_at_ms": 0, "nodes": [], "uncovered_without_recovery": 1});
    assert_eq!(reader_exit(&mut doc, 1_000, true), 1);
    doc["uncovered_without_recovery"] = json!(0);
    assert_eq!(reader_exit(&mut doc, (STALE_S + 1) * 1000, true), 2);
}
