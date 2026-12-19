use super::*;

#[test]
fn hard_ceiling_overrides_generous_provider_policy() {
    // Provider asks for 100 retries; LD36 caps it at 10.
    let policy = RestartPolicy::new(100, Backoff::default());
    assert_eq!(policy.effective_ceiling(), HARD_FAILURE_CEILING);
    assert_eq!(
        policy.decide(9),
        RestartDecision::Restart {
            after: policy.backoff.delay_for(9)
        }
    );
    assert_eq!(policy.decide(10), RestartDecision::PermanentDead);
    assert_eq!(policy.decide(50), RestartDecision::PermanentDead);
}

#[test]
fn backoff_grows_and_caps() {
    let backoff = Backoff {
        base: Duration::from_millis(100),
        factor_milli: 2000, // x2
        max: Duration::from_millis(800),
    };
    assert_eq!(backoff.delay_for(1), Duration::from_millis(100));
    assert_eq!(backoff.delay_for(2), Duration::from_millis(200));
    assert_eq!(backoff.delay_for(3), Duration::from_millis(400));
    assert_eq!(backoff.delay_for(4), Duration::from_millis(800));
    // Past the cap, stays capped.
    assert_eq!(backoff.delay_for(10), Duration::from_millis(800));
}

#[test]
fn shrinking_factor_floors_above_zero() {
    // A misconfigured factor < 1.0 shrinks the delay; truncation toward 0
    // would otherwise produce a zero-delay hot restart loop.
    let backoff = Backoff {
        base: Duration::from_millis(2),
        factor_milli: 100, // 0.1x: shrinks fast
        max: Duration::from_secs(30),
    };
    // By the 5th failure the scaled value is well below 1ms; must floor.
    assert!(
        backoff.delay_for(5) >= Duration::from_millis(1),
        "backoff must never floor to zero: got {:?}",
        backoff.delay_for(5)
    );
}
