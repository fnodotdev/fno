use super::*;

/// Args: (drifted, ab_active, schedule_pending, idle_elapsed,
/// no_open_rpc). Drift retires without the idle wait and outranks idle
/// and a pending schedule; no drift never retires alone; a live
/// active-backlog supervisor, a pending scheduled-spawn row (idle
/// only), or an open RPC blocks the retirement.
#[test]
fn quiet_retire_reason_truth_table() {
    let rows = [
        ((true, false, false, false, true), Some("drift")),
        ((true, false, false, true, true), Some("drift")),
        ((true, false, true, false, true), Some("drift")),
        ((false, false, false, false, true), None),
        ((false, false, false, true, true), Some("idle")),
        ((false, false, true, true, true), None),
        ((true, true, false, false, true), None),
        ((false, true, false, true, true), None),
        ((true, false, false, false, false), None),
        ((false, false, false, true, false), None),
    ];
    for ((d, ab, sched_pending, idle, rpc), want) in rows {
        assert_eq!(
            quiet_retire_reason(d, ab, sched_pending, idle, rpc),
            want,
            "{d} {ab} {sched_pending} {idle} {rpc}"
        );
    }
}

/// The fresh-verdict gate: a retirement fires only when the probe saw no
/// live worker AND nothing moved (no served request, no registry write)
/// while it ran. AC1-ERR's live-worker and changed-registry refusals.
#[test]
fn probe_verdict_fresh_gates_on_worker_activity_and_registry() {
    let t = Instant::now();
    let m = std::time::SystemTime::now();
    // All quiet: fresh.
    assert!(probe_verdict_fresh(true, t, t, Some(m), Some(m)));
    // A live worker refuses.
    assert!(!probe_verdict_fresh(false, t, t, Some(m), Some(m)));
    // A request served during the probe refuses.
    assert!(!probe_verdict_fresh(
        true,
        t,
        Instant::now(),
        Some(m),
        Some(m)
    ));
    // A registry write during the probe refuses.
    assert!(!probe_verdict_fresh(
        true,
        t,
        t,
        Some(m),
        Some(m + std::time::Duration::from_secs(1))
    ));
    // A vanished or unreadable registry (None vs Some) refuses too.
    assert!(!probe_verdict_fresh(true, t, t, Some(m), None));
    assert!(!probe_verdict_fresh(true, t, t, None, Some(m)));
}
