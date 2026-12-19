use super::*;

fn stall_of(kind: &'static str) -> Stall {
    Stall {
        kind,
        basis: "basis".into(),
    }
}

#[test]
fn verify_loop_needs_span_freshness_and_an_empty_checkout() {
    let now = 10_000;
    let stall = evidence(Some((now - 2400, now - 300)), Some(0), false, now);
    assert!(stall.is_some(), "40 min loop, fresh, no commits");
    assert_eq!(stall.unwrap().kind, "verify-loop");
    assert!(
        evidence(Some((now - 600, now - 300)), Some(0), false, now).is_none(),
        "a 10-minute span is protocol (two runs)"
    );
    assert!(
        evidence(Some((now - 4800, now - 3600)), Some(0), false, now).is_none(),
        "a loop that ended an hour ago is the quiet ladder's case"
    );
    assert!(
        evidence(Some((now - 2400, 300)), Some(0), false, now).is_none(),
        "the newest marker must sit inside the fresh window"
    );
    assert!(
        evidence(Some((now - 2400, now - 300)), Some(3), false, now).is_none(),
        "commits past the base are progress: the deliverable moved"
    );
}

#[test]
fn goal_pause_holds_across_the_bound_before_it_fires() {
    let now = 10_000;
    let paused = stall_of("goal-paused");
    let mut episode = Episode::default();
    // First sight: the window opens, nothing fires yet.
    assert!(!fire_due(&episode, &paused, now));
    // The pause held across the 30-minute bound.
    episode.first_seen = now - STALL_AFTER_S;
    assert!(fire_due(&episode, &paused, now));
    // The verify-loop arm needs no episode time: the transcript span
    // IS the duration proof.
    assert!(fire_due(&episode, &stall_of("verify-loop"), now));
}

#[test]
fn marker_span_reads_a_fixture_tail_and_refuses_untimestamped_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rollout.jsonl");
    std::fs::write(
            &path,
            concat!(
                "{\"timestamp\":\"2026-01-01T00:00:00Z\",\"type\":\"response_item\",\"payload\":{\"type\":\"reasoning\"}}\n",
                "{\"timestamp\":\"2026-01-01T00:40:00Z\",\"type\":\"response_item\",\"payload\":{\"type\":\"custom_tool_call\",\"input\":\"bash validate-plan.sh plan.md\"}}\n",
                "{\"timestamp\":\"2026-01-01T01:15:00Z\",\"type\":\"response_item\",\"payload\":{\"type\":\"custom_tool_call\",\"input\":\"echo hi\"}}\n",
                "{\"timestamp\":\"2026-01-01T01:15:00Z\",\"type\":\"response_item\",\"payload\":{\"type\":\"custom_tool_call\",\"input\":\"bash validate-plan.sh plan.md\"}}\n"
            ),
        )
        .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let span = verify_span(&text, false).unwrap();
    assert_eq!(span.0, 1767228000);
    assert_eq!(span.1, 1767230100);
    assert_eq!((span.1 - span.0) / 60, 35);
    // A marker line with no timestamp never poisons the span.
    std::fs::write(
            &path,
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"custom_tool_call\",\"input\":\"validate-plan.sh\"}}\n",
        )
        .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(verify_span(&text, false).is_none());
}
