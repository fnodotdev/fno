use super::*;

/// The measured probe payload, fixture-shaped so the tests never read
/// the live registry.
fn fixture_payload() -> Value {
    serde_json::json!({"mode": "probe", "only": ["lanes"], "tests": true})
}

/// The stamp of one cwd's cached entry, so a test can prove whether a
/// serve recomputed (the stamp moves) or read the cache (it does not).
fn stamp_of(cache: &GateProbeCache, cwd: &str) -> Option<Instant> {
    cache
        .entries
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(cwd)
        .map(|(at, _)| *at)
}

#[test]
fn a_fresh_entry_serves_cached_and_a_compute_is_one_per_ttl() {
    let cache = GateProbeCache::new();
    let (_, age) = cache.serve("/tmp/cwd-a", &fixture_payload()).unwrap();
    assert_eq!(age, 0, "the first serve computes");
    let stamp = stamp_of(&cache, "/tmp/cwd-a");
    cache.serve("/tmp/cwd-a", &fixture_payload()).unwrap();
    assert_eq!(
        stamp_of(&cache, "/tmp/cwd-a"),
        stamp,
        "the second serve reads the cache, it did not recompute"
    );
}

#[test]
fn a_second_cwd_keeps_its_own_entry() {
    let cache = GateProbeCache::new();
    cache.serve("/tmp/cwd-a", &fixture_payload()).unwrap();
    let stamp_a = stamp_of(&cache, "/tmp/cwd-a");
    let (_, age_b) = cache.serve("/tmp/cwd-b", &fixture_payload()).unwrap();
    assert_eq!(age_b, 0, "the other cwd computes its own");
    assert_ne!(
        stamp_of(&cache, "/tmp/cwd-b"),
        stamp_a,
        "cwd-b's stamp is its own compute, not a copy of cwd-a's"
    );
    cache.serve("/tmp/cwd-a", &fixture_payload()).unwrap();
    assert_eq!(
        stamp_of(&cache, "/tmp/cwd-a"),
        stamp_a,
        "the first cwd's entry survived the other cwd's compute"
    );
}

#[test]
fn an_expired_entry_recomputes() {
    let cache = GateProbeCache::new();
    let (first, _) = cache.serve("/tmp/cwd-a", &fixture_payload()).unwrap();
    // Expire by hand: the TTL is 60s and the test must not wait it out.
    let mut map = cache
        .entries
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let old = Instant::now() - GATE_PROBE_CACHE_TTL - Duration::from_secs(1);
    map.insert("/tmp/cwd-a".into(), (old, first.clone()));
    drop(map);
    let (_, age) = cache.serve("/tmp/cwd-a", &fixture_payload()).unwrap();
    assert_eq!(age, 0, "an entry past the TTL computes again");
}

#[test]
fn a_contended_first_read_refuses_rather_than_queue() {
    // Hold the compute lock the way an in-flight compute does, then ask
    // for a cwd with no entry: the serve must refuse, not queue behind
    // the lock and not fabricate an answer.
    let cache = GateProbeCache::new();
    let gate = cache.compute.lock().unwrap();
    let served = cache.serve("/tmp/cwd-first", &fixture_payload());
    assert!(served.is_err(), "a contended first read refuses");
    drop(gate);
    let served = cache.serve("/tmp/cwd-first", &fixture_payload());
    assert!(served.is_ok(), "a cleared compute computes normally");
}

#[test]
fn the_handler_refuses_gate_mode_and_missing_cwd() {
    let req = |params: Value| crate::protocol::Request::new(1, "agent.gate-probe", params);
    let gate = gate_probe_rpc(
        &(),
        &req(serde_json::json!({"cwd": "/tmp/x", "payload": {"mode": "gate"}})),
    );
    assert!(gate.is_err(), "gate mode is refused over the socket");
    let no_cwd = gate_probe_rpc(&(), &req(serde_json::json!({})));
    assert!(no_cwd.is_err(), "a missing cwd is refused");
    let empty = gate_probe_rpc(&(), &req(serde_json::json!({"cwd": ""})));
    assert!(empty.is_err(), "an empty cwd is refused");
    let probe = gate_probe_rpc(&(), &req(serde_json::json!({"cwd": "/tmp/cwd-tests"})));
    assert!(!probe.is_err(), "the default payload serves");
}
