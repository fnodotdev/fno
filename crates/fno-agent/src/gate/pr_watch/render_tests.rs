use super::*;

#[test]
fn sweep_staleness_reads_the_tick_epoch_not_the_file() {
    let tmp = tempfile::TempDir::new().unwrap();
    let path = tmp.path().join("watchdog-sweep.json");
    // No sweep ever ran: the loudest case, not a clean one.
    let missing = sweep_staleness_at(&path, 10_000.0, 1_200.0);
    assert!(missing.stale);
    assert_eq!(missing.age_s, None);
    assert_eq!(missing.source, None);

    // A tick-sourced sweep: the age measures the last TICK, so a
    // hand-touched file cannot hide a dead cadence.
    std::fs::write(
        &path,
        r#"{"source": "tick", "at": "x", "last_tick_epoch": 9500}"#,
    )
    .unwrap();
    let fresh = sweep_staleness_at(&path, 10_000.0, 1_200.0);
    assert!(!fresh.stale);
    assert_eq!(fresh.age_s, Some(500));

    let stale = sweep_staleness_at(&path, 12_000.0, 1_200.0);
    assert!(stale.stale);
    assert_eq!(stale.age_s, Some(2500));
}
