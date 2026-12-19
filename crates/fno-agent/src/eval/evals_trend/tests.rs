//! `evals-trend` tests: the fold semantics the Python fold carried (tier
//! segments, half-open windows, modal-rev compare, graduation), the views,
//! and the exit contract. Pinned clocks via `--now`; fixture histories are
//! tempdir JSONL, never the real one.
use super::*;

use std::fs;
use tempfile::TempDir;

fn ts_rfc(days_ago: f64, now: DateTime<Utc>) -> String {
    (now - chrono::Duration::milliseconds((days_ago * 86400.0 * 1000.0) as i64)).to_rfc3339()
}

fn row_json(task_id: &str, tier: &str, pass: bool, ts: &str) -> String {
    json!({
        "ts": ts, "task_id": task_id, "tier": tier, "pass": pass,
        "reason": "", "duration_s": 1.0, "repeat_index": 0,
        "bank_rev": null, "worker_provider": null,
        "obs": {"fixture_prepared": true, "worker_required": false,
                 "grader_ran": true, "grader_passed": pass},
    })
    .to_string()
}

// The specimen: one run per window flipped a task to REGRESSED and fired exit 4.
#[test]
fn a_flip_fires_on_three_grades_per_window_and_never_on_one() {
    let now = now_pinned();
    let tmp = TempDir::new().unwrap();
    let h = write_history(
        &tmp,
        &[
            row_json("r", "regression", true, &ts_rfc(10.0, now)),
            row_json("r", "regression", false, &ts_rfc(1.0, now)),
        ],
    );
    let rows = read_rows(&h, Some("baseline"), None);
    let (view, regressed) = trend_fold(&rows, 7, now);
    assert!(regressed.is_empty());
    assert_eq!(view["tasks"]["r"]["verdict"], "insufficient");
    assert_eq!(view["regression_alarm"], json!([]));
    let report = report_fold(&rows, 7, now, None, None);
    assert_eq!(report["regression_alarm"], json!([]));
    assert_eq!(report["too_few_grades"], json!(["r"]));

    // Three grades a window is enough: the same flip now regresses and alarms.
    let mut lines = Vec::new();
    for _ in 0..3 {
        lines.push(row_json("r", "regression", true, &ts_rfc(10.0, now)));
    }
    lines.push(row_json("r", "regression", true, &ts_rfc(1.0, now)));
    lines.push(row_json("r", "regression", false, &ts_rfc(1.0, now)));
    lines.push(row_json("r", "regression", false, &ts_rfc(1.0, now)));
    let h = write_history(&tmp, &lines);
    let out = run_evals_trend(&[
        "--history".into(),
        h.clone(),
        "--stale-days".into(),
        "7".into(),
        "--now".into(),
        now.to_rfc3339(),
        "--mode".into(),
        "trend".into(),
    ]);
    assert_eq!(out, 4, "3/3 prior then 1/3 recent is regressed");
    // Summary mode carries both keys; the fold reads the same rows.
    let rows = read_rows(&h, Some("baseline"), None);
    let (view, regressed) = trend_fold(&rows, 7, now);
    assert_eq!(regressed, vec!["r"]);
    assert_eq!(view["regression_alarm"], json!(["r"]));
}

fn write_history(tmp: &TempDir, lines: &[String]) -> String {
    let p = tmp.path().join("history.jsonl");
    fs::write(&p, lines.join("\n") + "\n").unwrap();
    p.to_string_lossy().into_owned()
}

fn now_pinned() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-09-15T12:00:00Z")
        .unwrap()
        .with_timezone(&Utc)
}

// --- attempt-aware denominators + the planned view -------------------------

fn modern_row_json(task_id: &str, tier: &str, passed: bool, ts: &str, attempt: usize) -> String {
    json!({
        "ts": ts, "task_id": task_id, "tier": tier, "pass": passed,
        "attempt_index": attempt,
        "obs": {"fixture_prepared": true, "worker_required": false,
                 "grader_ran": true, "grader_passed": passed},
    })
    .to_string()
}

fn infra_row_json(task_id: &str, tier: &str, ts: &str) -> String {
    json!({
        "ts": ts, "task_id": task_id, "tier": tier, "pass": false,
        "obs": {"fixture_prepared": false, "worker_required": true},
    })
    .to_string()
}

#[test]
fn report_infra_attempt_never_dilutes_the_pass_rate() {
    let now = now_pinned();
    let tmp = TempDir::new().unwrap();
    let h = write_history(
        &tmp,
        &[
            modern_row_json("t", "regression", true, &ts_rfc(1.0, now), 0),
            infra_row_json("t", "regression", &ts_rfc(1.1, now)),
        ],
    );
    let rows = read_rows(&h, Some("baseline"), None);
    let report = report_fold(&rows, 7, now, None, None);
    let t = &report["tasks"][0];
    assert_eq!(t["runs"], 2);
    assert_eq!(t["grades"], 1);
    assert_eq!(t["passes"], 1);
    assert_eq!(t["pass_at_1"], serde_json::json!(1.0)); // not 0.5
    assert_eq!(t["attempts"]["infrastructure"], 1);
    assert!(report["regression_alarm"].as_array().unwrap().is_empty());
}

#[test]
fn a_held_history_parses_added_rows_only_and_a_shorter_file_cold() {
    let now = now_pinned();
    let tmp = TempDir::new().unwrap();
    let row = |id: &str, days: f64| modern_row_json(id, "regression", true, &ts_rfc(days, now), 1);
    let h = write_history(&tmp, &[row("a", 3.0), row("b", 2.0)]);
    let ids = |held: &HeldHistory| -> Vec<String> {
        held.rows.iter().map(|r| r.task_id.clone()).collect()
    };
    let first = read_held(&h, None).unwrap();
    let rows = Arc::clone(&first.rows);
    let same = read_held(&h, Some(first)).unwrap();
    assert!(
        Arc::ptr_eq(&rows, &same.rows),
        "an unchanged file is not read"
    );

    let grown = format!(
        "{}{}\n{{\"task_id\": \"d",
        fs::read_to_string(&h).unwrap(),
        row("c", 1.0)
    );
    fs::write(&h, &grown).unwrap();
    let held = read_held(&h, Some(same)).unwrap();
    assert_eq!(ids(&held), ["a", "b", "c"], "a torn last line waits");

    write_history(&tmp, &[row("z", 1.0)]);
    let held = read_held(&h, Some(held)).unwrap();
    assert_eq!(ids(&held), ["z"]);

    let age = |at| {
        summary_payload(&h, 7, at)
            .pointer("/age_days")
            .and_then(Value::as_f64)
            .unwrap()
    };
    assert_eq!(age(now), 1.0);
    assert_eq!(age(now + chrono::Duration::days(2)), 3.0);
}
