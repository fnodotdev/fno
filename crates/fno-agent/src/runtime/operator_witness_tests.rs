use super::*;
use std::path::PathBuf;

/// A unique scratch dir per call: parallel tests share one process pid,
/// and one shared dir would let a rebuild race another test's load.
fn test_dir(tag: &str) -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    std::env::temp_dir().join(format!(
        "fno-witness-test-{}-{}-{tag}",
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ))
}

fn write_journal(path: &Path, rows: &[serde_json::Value]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let mut text = String::new();
    for row in rows {
        text.push_str(&row.to_string());
        text.push('\n');
    }
    std::fs::write(path, text).unwrap();
}

fn submit_row(session: Option<&str>, submit_ms: i64) -> serde_json::Value {
    serde_json::json!({
        "ts": "2026-09-21T18:00:00Z",
        "type": "operator_submit",
        "source": "daemon",
        "data": {
            "mux_session": "main",
            "pane": 7,
            "via": "pane",
            "submit_ms": submit_ms,
            "resolution": "ok",
            "harness_session": session,
        }
    })
}

#[test]
fn load_joins_decision_rows_on_the_session_prefix() {
    let dir = test_dir("prefix");
    let _ = std::fs::remove_dir_all(&dir);
    let journal = dir.join("events.jsonl");
    write_journal(
        &journal,
        &[submit_row(
            Some("ccccdddd-1111-2222-3333-444455556666"),
            4_000,
        )],
    );
    let index = SubmitIndex::load(&journal);
    // Decision rows record the 8-char prefix; the exact read misses it.
    assert!(!index.has_session("ccccdddd"));
    // The 4s submit witnesses a ruling at 5s, not one hours later.
    assert!(index.has_submit_near("ccccdddd", 5));
    assert!(!index.has_submit_near("ccccdddd", 40_000));
    assert!(!index.has_submit_near("ccccddd9", 5));
    assert!(!index.has_submit_near("", 5));
}

#[test]
fn bind_consumes_one_submit_per_turn_inside_the_window() {
    let dir = test_dir("bind");
    let _ = std::fs::remove_dir_all(&dir);
    let journal = dir.join("events.jsonl");
    write_journal(&journal, &[submit_row(Some("s1"), 1_000)]);
    let mut index = SubmitIndex::load(&journal);
    assert_eq!(index.bind("s1", 1_500), Some(500));
    assert_eq!(index.bind("s1", 2_500), None, "one submit, one turn");
}

#[test]
fn bind_refuses_a_submit_outside_the_window() {
    let dir = test_dir("refuse");
    let journal = dir.join("events.jsonl");
    write_journal(&journal, &[submit_row(Some("s1"), 1_000)]);
    let mut index = SubmitIndex::load(&journal);
    assert_eq!(index.bind("s1", 32_000), None, "31s is past the +30s bound");
}

#[test]
fn typing_state_survives_a_broken_journal() {
    let dir = test_dir("typing-broken");
    let _ = std::fs::remove_dir_all(&dir);
    let journal = dir.join("missing");
    let ts = typing_state(&journal, "s1", 1_000_000);
    assert!(
        !ts.recent && !ts.draft,
        "a broken journal never blocks mail"
    );
}
