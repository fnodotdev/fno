use super::*;

#[test]
fn missing_and_stale_worker_coverage_are_not_healthy() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let now = DateTime::parse_from_rfc3339("2026-10-06T20:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    std::fs::write(home.join("registry.json"), json!({"entries":[
            {"harness":"claude","harness_session_id":"live","status":"working","liveness":"alive","liveness_measured_at":"2026-10-06T19:59:30Z"},
            {"harness":"claude","harness_session_id":"stale","status":"working","liveness":"alive","liveness_measured_at":"2026-10-06T19:00:00Z"}
        ]}).to_string()).unwrap();
    let missing = health_at(home, true, now).unwrap();
    assert_eq!(missing["rows_last_hour"], 0);
    assert_eq!(missing["live_claude_workers"], 1);
    assert_eq!(missing["unknown_claude_workers"], 1);
    assert_eq!(missing["uncovered_sessions"], json!(["live"]));
    assert_ne!(missing["status"], "healthy");
    assert!(health_line(&missing).contains("0 API rows"));
    assert_eq!(health_at(home, false, now).unwrap()["status"], "off");
    std::fs::write(home.join("registry.json"), "broken").unwrap();
    assert!(health_at(home, true, now).is_err());
}
