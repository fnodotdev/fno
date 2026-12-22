use super::*;

fn journal_with(rows: &[serde_json::Value]) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("events.jsonl");
    let body: String = rows.iter().map(|r| r.to_string() + "\n").collect();
    std::fs::write(&journal, body).unwrap();
    (dir, journal)
}

fn sample_row(ts: chrono::DateTime<chrono::Utc>, processes: u64) -> serde_json::Value {
    serde_json::json!({"ts": ts.to_rfc3339(), "type": "machine_sample", "source": "daemon",
            "data": {"processes": processes, "swap_used_gb": 15.7, "swap_total_gb": 95.0}})
}

#[test]
fn the_machine_line_folds_the_newest_fresh_sample_and_reads_unmeasured_otherwise() {
    let now = chrono::Utc::now();
    let mut latest = sample_row(now, 144);
    latest["data"]["daemon_cpu_alarm"] = serde_json::json!("over target for 30m");
    let (_dir, journal) =
        journal_with(&[sample_row(now - chrono::Duration::hours(2), 1005), latest]);
    let reading = newest_reading(&[journal]).unwrap();
    assert_eq!(reading["state"], "measured");
    assert_eq!(reading["processes"], 144, "newest row wins");
    assert_eq!(reading["swap_used_gb"], 15.7);
    assert!(reading["age_s"].as_i64().unwrap() >= 0);
    let line = beat_line(&reading);
    assert!(
        line.starts_with("machine: 144 processes, swap 15.7 of 95.0 GB ("),
        "{line}"
    );
    assert!(line.ends_with("s old); over target for 30m"), "{line}");
    // Absent and stale branches read unmeasured, never old news.
    let (_dir, absent) = journal_with(&[]);
    assert_eq!(newest_reading(&[absent]).unwrap()["state"], "unmeasured");
    let (_dir, stale) = journal_with(&[sample_row(now - chrono::Duration::hours(2), 144)]);
    assert_eq!(newest_reading(&[stale]).unwrap()["state"], "unmeasured");
    assert_eq!(
        beat_line(&serde_json::json!({"state": "unmeasured"})),
        "machine: unmeasured"
    );
}
