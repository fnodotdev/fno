use super::*;
use serde_json::json;

fn frontier(model: &str) -> bool {
    model.starts_with("claude-opus")
}

fn node(model: &str) -> Value {
    json!({"sessions": [
        {"phase": "think", "observed_model": null},
        {"phase": "execute", "observed_model": {"kind": "observed", "model": model}},
    ]})
}

fn attestation(model: Option<&str>, verdict: &str, head: &str) -> Value {
    let mut data = json!({"verdict": verdict, "head_sha": head});
    if let Some(model) = model {
        data["model"] = json!(model);
    }
    json!({"type": "review_attestation", "data": data})
}

fn live(max_wait_minutes: u64, head_age_minutes: Option<u64>) -> LapseFacts {
    LapseFacts {
        seat_live: true,
        seat_idle_s: Some(60),
        head_age_minutes,
        max_wait_minutes,
    }
}

fn model_band_ranks_opus_high_and_sonnet_medium_and_unknown_none() {
    let rows = json!({
        "opus": {"name": "opus", "model": "claude-opus-5-5", "band": "high"},
        "sonnet": {"name": "sonnet", "model": "claude-sonnet-5-5", "band": "medium"},
        "flash": {"name": "flash", "model": "glm-5.3-flash[1m]", "band": "medium"},
    });
    let band = |model| crate::spawn_floor::model_band(&rows, &[], &serde_json::Map::new(), model);
    assert_eq!(band("claude-opus-5-5").as_deref(), Some("high"));
    assert_eq!(band("claude-sonnet-5-5").as_deref(), Some("medium"));
    assert_eq!(band("glm-5.3-flash[1m]").as_deref(), Some("medium"));
    assert_eq!(band("mystery-model"), None);
}

fn author_lane_reads_execute_sessions_and_fails_closed_without_one() {
    assert_eq!(
        author_lane(&[node("claude-opus-5-5")], &frontier),
        AuthorLane::Frontier
    );
    assert_eq!(
        author_lane(&[node("claude-sonnet-5-5")], &frontier),
        AuthorLane::Cheap(vec!["claude-sonnet-5-5".into()])
    );
    let think_only = json!({"sessions": [{"phase": "think", "observed_model": null}]});
    assert_eq!(author_lane(&[think_only], &frontier), AuthorLane::Unknown);
    assert_eq!(author_lane(&[], &frontier), AuthorLane::Unknown);
}

fn only_a_frontier_stamped_counted_attestation_discharges_the_review() {
    let counts = |head: &str| head == "a1";
    let opus = [attestation(Some("claude-opus-5-5"), "fail", "a1")];
    assert!(frontier_attested(&opus, &frontier, &counts));
    let sonnet = [attestation(Some("claude-sonnet-5-5"), "pass", "a1")];
    assert!(!frontier_attested(&sonnet, &frontier, &counts));
    let unstamped = [attestation(None, "pass", "a1")];
    assert!(!frontier_attested(&unstamped, &frontier, &counts));
    let stale = [attestation(Some("claude-opus-5-5"), "pass", "b2")];
    assert!(!frontier_attested(&stale, &frontier, &counts));
}

fn a_cheap_lane_is_owed_until_attested_and_a_frontier_lane_never_is() {
    let cheap = || AuthorLane::Cheap(vec!["claude-sonnet-5-5".into()]);
    let owed = decide(cheap(), false, &live(120, Some(5)), "review-seat", "high");
    assert!(owed.owed && owed.lapsed.is_none());
    assert!(owed.reason.contains("high-band"));
    let ProbeOutcome::Refused(line) = owed.outcome(9) else {
        panic!("an owed, unlapsed verdict refuses");
    };
    assert!(line.contains("claude-sonnet-5-5"), "{line}");
    assert!(!decide(cheap(), true, &live(120, Some(5)), "review-seat", "high").owed);
    assert!(
        !decide(
            AuthorLane::Frontier,
            false,
            &live(120, None),
            "review-seat",
            "high"
        )
        .owed
    );
    assert!(
        decide(
            AuthorLane::Unknown,
            false,
            &live(120, None),
            "review-seat",
            "high"
        )
        .owed
    );
}

fn an_owed_verdict_lapses_on_a_down_seat_or_a_spent_wait() {
    let down = LapseFacts {
        seat_live: false,
        seat_idle_s: None,
        head_age_minutes: Some(1),
        max_wait_minutes: 120,
    };
    assert_eq!(
        lapse(&down, "review-seat").as_deref(),
        Some("review seat down")
    );
    assert!(lapse(&live(120, Some(121)), "review-seat")
        .unwrap()
        .contains("120-minute"));
    assert_eq!(lapse(&live(120, Some(120)), "review-seat"), None);
    let idle = LapseFacts {
        seat_idle_s: Some(31 * 60),
        ..live(120, Some(1))
    };
    assert!(lapse(&idle, "review-seat")
        .unwrap()
        .contains("idle over 30"));
}
#[test]
fn the_frontier_gate_reads_lane_attestation_and_lapse() {
    model_band_ranks_opus_high_and_sonnet_medium_and_unknown_none();
    author_lane_reads_execute_sessions_and_fails_closed_without_one();
    only_a_frontier_stamped_counted_attestation_discharges_the_review();
    a_cheap_lane_is_owed_until_attested_and_a_frontier_lane_never_is();
    an_owed_verdict_lapses_on_a_down_seat_or_a_spent_wait();
}
