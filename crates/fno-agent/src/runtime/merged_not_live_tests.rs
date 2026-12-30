use super::*;

/// The grace rule: a newly stale key only opens, it waits one publish cycle
/// and for this daemon's own two hours, and then installs the newest published
/// build. A failed install or a crash waits for the cycle alone.
#[test]
fn a_stale_build_waits_for_the_cycle_and_the_uptime_unless_urgent() {
    let (young, old) = (MIN_UPTIME - Duration::from_secs(1), MIN_UPTIME);
    assert_eq!(decide(None, old, true), Step::Open);
    assert_eq!(decide(Some(PUBLISH_CYCLE_S - 1), old, true), Step::Wait);
    assert_eq!(decide(Some(PUBLISH_CYCLE_S), young, false), Step::Wait);
    assert_eq!(decide(Some(PUBLISH_CYCLE_S), young, true), Step::Install);
    assert_eq!(decide(Some(PUBLISH_CYCLE_S), old, false), Step::Install);
}

#[test]
fn a_start_after_a_start_with_no_exit_reads_as_a_recent_crash() {
    let dir = tempfile::tempdir().unwrap();
    let home = crate::paths::AgentsHome::at(dir.path().join("agents"));
    home.ensure_root().unwrap();
    let now = signal::now_epoch();
    let log = |kind: &str, age_s: i64| {
        let ts = crate::provider_cap::epoch_to_rfc3339(now - age_s);
        let row = serde_json::json!({"ts": ts, "type": kind, "source": "daemon", "data": {}});
        crate::event_store::append_envelope(&home.events_jsonl(), &row.to_string(), None).unwrap();
    };
    log("daemon_started", 20_000);
    log("daemon_started", 15_000);
    log("daemon_exited", 600);
    log("daemon_started", 590);
    assert!(!crashed_lately(&home, now), "that crash is hours old");
    log("daemon_started", 60);
    assert!(crashed_lately(&home, now));
}

#[test]
fn a_hold_skips_the_install_and_the_tick_names_it() {
    assert!(held(Reading::Clear).is_none());
    let line = "install hold D1 until x-0001 closes".to_string();
    let skip = held(Reading::Held(line.clone())).expect("held");
    assert_eq!((skip.skip, skip.detail), (Some("install_hold"), Some(line)));
    let skip = held(Reading::Unreadable("locked".to_string())).expect("held");
    assert_eq!(skip.skip, Some("install_hold_unreadable"));
    assert!(skip.self_restart.is_none() && skip.acted == 0);
}
