use super::*;

#[test]
fn the_drain_reserve_holds_pre_drain_reads_back_and_spares_the_drain() {
    // Lead fires stamp the reserve; every read before the drain sees
    // remaining-minus-reserve, the drain sees the full remaining.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    STOPGATE_READS.with(|cell| {
        *cell.borrow_mut() = (0, Some(deadline), STOPGATE_DRAIN_RESERVE.as_millis() as u64);
    });
    // Pre-drain read: 30s ceiling clamped to 20s minus the reserve,
    // minus only the microseconds between the stamp and the asserts.
    let expected = std::time::Duration::from_secs(20) - STOPGATE_DRAIN_RESERVE;
    let pre_drain = stopgate_read_timeout();
    assert!(
        pre_drain <= expected && pre_drain >= expected - std::time::Duration::from_secs(1),
        "{pre_drain:?}"
    );
    // The reserved read itself: the full 20s.
    let reserved = stopgate_drain_timeout();
    assert!(
        reserved <= std::time::Duration::from_secs(20)
            && reserved >= std::time::Duration::from_secs(19),
        "{reserved:?}"
    );
}

#[test]
fn a_spent_budget_refuses_pre_drain_reads_fast_and_floors_the_drain() {
    let deadline = std::time::Instant::now();
    STOPGATE_READS.with(|cell| {
        *cell.borrow_mut() = (0, Some(deadline), STOPGATE_DRAIN_RESERVE.as_millis() as u64);
    });
    assert_eq!(stopgate_read_timeout(), STOPGATE_PRE_DRAIN_SPENT_BOUND);
    // The drain keeps a floor it can meet: a fresh 30s ceiling collapsed
    // to the deadline, but the harness margin is unspent at the line, so
    // the drain floor still applies - never the 250ms generic floor that
    // no CLI cold start could pass.
    assert_eq!(stopgate_drain_timeout(), STOPGATE_DRAIN_FLOOR);
}

#[test]
fn an_explicit_read_bound_is_an_instruction_the_meta_floor_does_not_override() {
    // Same rule as the drain: an injected small bound forces a kill in
    // tests, and the floor must not talk it out of the kill.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    STOPGATE_READS.with(|cell| {
        *cell.borrow_mut() = (250, Some(deadline), 0);
    });
    let bound = stopgate_pr_meta_timeout();
    assert!(bound <= std::time::Duration::from_millis(251), "{bound:?}");
}
