use super::*;

fn row(cohort: &str, ts: &str) -> Value {
    json!({"experiment_id": cohort, "ts": ts, "task_id": "t", "lane": {"name": "zai-flash"}})
}

fn at(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
}

#[test]
fn decide_reads_window_cohort_and_budget() {
    let now = at("2026-11-10T12:00:00Z");
    let old = vec![row("gate-capability-2026-10-30", "2026-10-30T12:00:00Z")];
    assert_eq!(
        decide(&old, now, 7, 21, 15.0, 0.04, &|_| 0.04),
        Verdict::Launch
    );
    // The gate's daily main run is capability tier too: it is not the leg.
    let main = vec![row("gate-main-abc", "2026-11-10T01:00:00Z")];
    assert_eq!(
        decide(&main, now, 7, 21, 15.0, 0.04, &|_| 0.04),
        Verdict::Launch
    );
    let recent = vec![row("gate-capability-2026-11-07", "2026-11-07T12:00:00Z")];
    assert_eq!(
        decide(&recent, now, 7, 21, 15.0, 0.04, &|_| 0.04),
        Verdict::Fresh
    );
    // 21 tasks x 3 x 0.04 = 2.52 USD beside 14 gate rows today = 0.56 USD.
    let spent: Vec<Value> = (0..14)
        .map(|_| row("gate-main-x", "2026-11-10T01:00:00Z"))
        .collect();
    assert_eq!(
        decide(&spent, now, 7, 21, 3.0, 0.04, &|_| 0.04),
        Verdict::Budget
    );
    assert_eq!(
        decide(&spent, now, 7, 21, 15.0, 0.04, &|_| 0.04),
        Verdict::Launch
    );
}
