use super::*;
use serde_json::json;

#[test]
fn level_defaults_to_report_on_absent_and_unrecognized() {
    let settings = json!({"loops": {"mine": {"level": "assisted"}, "weird": {}}});
    assert_eq!(loop_level(&settings, "mine"), "assisted");
    assert_eq!(loop_level(&settings, "weird"), "report");
    assert_eq!(loop_level(&settings, "absent"), "report");
}

#[test]
fn last_tick_reads_the_latest_matching_event_only() {
    let dir = std::env::temp_dir().join(format!("fno-loops-cfg-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("events.jsonl");
    for (ts, name) in [
        ("2026-01-01T00:00:00Z", "a"),
        ("2026-01-02T00:00:00Z", "a"),
        ("2026-01-03T00:00:00Z", "b"),
    ] {
        let row = json!({"ts": ts, "type": "loop_tick", "source": "test", "data": {"name": name}});
        crate::event_store::append_envelope(&path, &row.to_string(), None).unwrap();
    }
    assert!(!path.exists(), "the store is the only file");
    assert_eq!(
        last_tick(&path, "a").as_deref(),
        Some("2026-01-02T00:00:00Z")
    );
    assert_eq!(last_tick(&path, "absent"), None);
    std::fs::remove_dir_all(&dir).ok();
}
