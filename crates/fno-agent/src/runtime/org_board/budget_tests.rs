use super::*;
use crate::org_board::SRC_READY;

/// The sequential phase derives its bound from the ONE board deadline
/// minus the concurrent floor; a budget too small to fund the full floor
/// halves its remaining wall between the phases instead of spending the
/// sequential phase outright, and a spent budget spends it.
#[test]
fn sequential_deadline_funds_the_concurrent_floor_or_spends_the_phase() {
    let b = Budget::new(45_000);
    let source = b.source_deadline().expect("a 45s budget funds sources");
    let seq = b
        .sequential_deadline()
        .expect("a 45s budget funds the floor too");
    assert_eq!(
        source.duration_since(seq),
        Duration::from_millis(CONCURRENT_FLOOR_MS)
    );
    let b = Budget::new(10_000);
    let seq = b
        .sequential_deadline()
        .expect("a small budget splits its wall instead of spending the phase");
    let now = Instant::now();
    let left = seq.duration_since(now);
    // The half-split reads against one clock sample with a 5ms window:
    // two now() calls never agree to the millisecond under load.
    let half = b
        .source_deadline()
        .expect("the 10s budget funds sources")
        .duration_since(now)
        / 2;
    assert!(
        left <= half + Duration::from_millis(5),
        "{left:?} vs {half:?}"
    );
    assert!(
        left >= half - Duration::from_millis(5),
        "{left:?} vs {half:?}"
    );
    let b = Budget::new(0);
    assert!(b.sequential_deadline().is_none());
}

#[test]
fn sources_derive_from_one_deadline_and_exhaustion_names_the_last_source() {
    let mut b = Budget::new(5_000);
    let first = b.start("claims");
    std::thread::sleep(Duration::from_millis(10));
    // Every source reads the SAME deadline: the wall each one gets is
    // whatever remains at ITS spawn, never a slice banked at claim time.
    assert_eq!(b.start(SRC_READY), first);
    assert!(first.is_some());
    // A zero budget is spent before any source.
    let mut b = Budget::new(0);
    assert!(b.start("claims").is_none());
    assert_eq!(
        b.spent_error(),
        "not-read: board budget exhausted before any source"
    );
}

#[test]
fn a_nonzero_exit_is_a_failure_never_a_budget_kill() {
    let dir = tempfile::tempdir().unwrap();
    let cmd = vec![
        "/bin/sh".to_string(),
        "-c".to_string(),
        "echo boom >&2; exit 3".to_string(),
    ];
    let err = run_with_timeout(&cmd, dir.path(), Duration::from_secs(10)).unwrap_err();
    assert!(!err.over_budget());
    assert!(err.message().contains("exit 3"), "{}", err.message());
}

/// A read still running at its deadline is abandoned, not joined: the
/// caller holds a budget kill by the deadline, however long the read
/// runs. A read that answers inside the deadline lands unchanged.
#[test]
fn a_slow_in_process_read_is_abandoned_at_its_deadline() {
    let spent = "not-read: board budget exhausted after needs";
    let deadline = Instant::now() + Duration::from_millis(300);
    let started = Instant::now();
    let abandoned = run_in_process_until(deadline, spent, || {
        std::thread::sleep(Duration::from_secs(30));
        SourceRead::ok(Value::Null)
    });
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    assert!(abandoned.over_budget, "{abandoned:?}");
    assert_eq!(abandoned.error.as_deref(), Some(spent));
    let answered = run_in_process_until(Instant::now() + Duration::from_secs(5), spent, || {
        SourceRead::ok(serde_json::json!({"rows": [1]}))
    });
    assert!(answered.is_ok(), "{answered:?}");
    assert_eq!(answered.payload, Some(serde_json::json!({"rows": [1]})));
    let spent_read = run_in_process_until(Instant::now(), spent, || SourceRead::ok(Value::Null));
    assert!(spent_read.over_budget, "{spent_read:?}");
    assert_eq!(spent_read.error.as_deref(), Some(spent));
}
