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

    // The report beside it: a kind that was not read to the end says so, and a
    // file from before the report prints no line.
    let last = r#"{"unfinished_found": {"done_ahead_of_main": 150, "dirty_ownerless_worktree": 9},
        "unfinished_counts": {"done_ahead_of_main": 150, "dirty_ownerless_worktree": null},
        "unfinished_unread_trees": 480}"#;
    assert_eq!(
        unfinished_line(last).unwrap(),
        "Unfinished:   150 done and ahead of main (a squash merge looks the same), \
         9+ dirty trees with no owner; 480 trees left for the next passes (+ is not all read)\n"
    );
    assert_eq!(unfinished_line(r#"{"source": "tick"}"#), None);
}
