use super::*;

/// The transition rules in one table: a first sighting records
/// silently, present-to-absent fires a Drop, absent-to-present after
/// that fires a Regain, and a pid that left the table is forgotten
/// with no event.
#[test]
fn transitions_follow_the_four_rules() {
    let mut prev = HashMap::new();
    let k = ProcKey {
        pid: 7,
        start_us: 1,
    };
    // First sighting: records, fires nothing.
    assert!(transitions(&mut prev, &[(k, true)]).is_empty());
    // Drop on the next tick.
    assert_eq!(transitions(&mut prev, &[(k, false)]), vec![(k, Kind::Drop)]);
    // Regain when it returns.
    assert_eq!(
        transitions(&mut prev, &[(k, true)]),
        vec![(k, Kind::Regain)]
    );
    // Stable ticks stay silent.
    assert!(transitions(&mut prev, &[(k, true)]).is_empty());
    // Death is not a drop: the key leaves, no event, state pruned.
    assert!(transitions(&mut prev, &[]).is_empty());
    assert!(!prev.contains_key(&k));
    // A session first seen without a bridge, then starting one, fires
    // nothing: a start is not a regain.
    let k2 = ProcKey {
        pid: 8,
        start_us: 2,
    };
    assert!(transitions(&mut prev, &[(k2, false)]).is_empty());
    assert!(transitions(&mut prev, &[(k2, true)]).is_empty());
}

/// THE pin for the done-means: a drop journals a row with the pid,
/// the process start token, and the machine load fields.
#[test]
fn the_drop_row_carries_pid_and_load() {
    let (arm, home, dir) = arm_home();
    let key = ProcKey {
        pid: 42,
        start_us: 7,
    };
    let rows = vec![Transition {
        key,
        kind: Kind::Drop,
        command: "/usr/local/bin/claude agents".into(),
    }];
    emit_one(&home, &arm.state, PassOutcome::Rows(rows));
    let log = crate::events::committed_journal_text(&home.events_jsonl());
    assert!(log.contains("remote_control_drop"), "log: {log}");
    assert!(log.contains("\"pid\":42"), "log: {log}");
    assert!(log.contains("\"proc_start_us\":7"), "log: {log}");
    assert!(log.contains("\"load_1m\""), "log: {log}");
    assert!(log.contains("\"load_5m\""), "log: {log}");
    assert!(log.contains("\"load_15m\""), "log: {log}");
    assert!(log.contains("\"cores\""), "log: {log}");
    assert!(
        log.contains("\"command\":\"/usr/local/bin/claude agents\""),
        "log: {log}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The regain row uses its own event name, so a drop window's edges
/// are both findable.
#[test]
fn the_regain_row_uses_its_own_event_name() {
    let (arm, home, dir) = arm_home();
    let key = ProcKey {
        pid: 9,
        start_us: 3,
    };
    let rows = vec![Transition {
        key,
        kind: Kind::Regain,
        command: "claude".into(),
    }];
    emit_one(&home, &arm.state, PassOutcome::Rows(rows));
    let log = crate::events::committed_journal_text(&home.events_jsonl());
    assert!(log.contains("remote_control_regained"), "log: {log}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A quiet pass still writes its tick row, so silence is readable as
/// a ran-and-found-nothing, not a never-ran.
#[test]
fn a_quiet_pass_writes_a_quiet_tick_row() {
    let (arm, home, dir) = arm_home();
    emit_one(&home, &arm.state, PassOutcome::Rows(Vec::new()));
    let log = crate::events::committed_journal_text(&home.events_jsonl());
    assert!(log.contains("\"skip_reason\":\"quiet\""), "log: {log}");
    assert!(
        log.contains("\"arm\":\"remote_control_watch\""),
        "log: {log}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// An unresolved gateway refuses the pass loudly: error tick row, no
/// presence rows, and the remembered state stays untouched.
#[test]
fn an_unresolved_gateway_is_an_error_not_a_guess() {
    let (arm, home, dir) = arm_home();
    let key = ProcKey {
        pid: 11,
        start_us: 5,
    };
    arm.state
        .present
        .lock()
        .unwrap()
        .insert(key, Presence::Live);
    emit_one(&home, &arm.state, PassOutcome::GatewayUnresolved);
    let log = crate::events::committed_journal_text(&home.events_jsonl());
    assert!(log.contains("\"skip_reason\":\"error\""), "log: {log}");
    assert!(
        arm.state.present.lock().unwrap().contains_key(&key),
        "the error path must not prune state"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The address cache resolves once per TTL window and re-resolves
/// after it lapses.
#[test]
fn the_addr_cache_resolves_once_per_ttl() {
    let cache: Mutex<Option<(Instant, HashSet<IpAddr>)>> = Mutex::new(None);
    let mut calls = 0u32;
    {
        let mut resolve = || {
            calls += 1;
            HashSet::from([IpAddr::from([1, 2, 3, 4])])
        };
        assert!(bridge_addrs(&cache, &mut resolve).is_some());
        assert!(bridge_addrs(&cache, &mut resolve).is_some());
    }
    assert_eq!(calls, 1, "the second read inside the TTL pays no resolve");
    {
        let mut guard = cache.lock().unwrap();
        guard.replace((
            Instant::now() - ADDR_CACHE_TTL - Duration::from_secs(1),
            HashSet::new(),
        ));
    }
    {
        let mut resolve = || {
            calls += 1;
            HashSet::from([IpAddr::from([1, 2, 3, 5])])
        };
        assert!(bridge_addrs(&cache, &mut resolve).is_some());
    }
    assert_eq!(calls, 2, "an expired cache re-resolves");
}

/// An empty resolution is a refusal, not an empty presence.
#[test]
fn an_empty_resolution_refuses() {
    let cache: Mutex<Option<(Instant, HashSet<IpAddr>)>> = Mutex::new(None);
    let mut resolve = || HashSet::new();
    assert!(bridge_addrs(&cache, &mut resolve).is_none());
}
