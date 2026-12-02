use super::*;
use crate::claims::test_env_lock;

fn temp_path(name: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!(
        "fno-operator-notice-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    p.set_extension("json");
    p
}

fn sent_once(counter: &mut u32) -> impl FnOnce() -> bool + '_ {
    move || {
        *counter += 1;
        true
    }
}

#[test]
fn a_failed_send_leaves_a_measurable_event_row() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let path = temp_path("fail-event");
    write_notice_failure(&path, "lead beat missed", "dispatch refused");
    // The emitter commits into the SQLite store the journal path names; the
    // jsonl file itself stays empty, so the row reads back through the store.
    let rows = crate::event_store::query_events(
        &path,
        &crate::event_store::EventQuery {
            include_rejected: true,
            ..Default::default()
        },
    )
    .unwrap_or_default();
    let row = rows
        .iter()
        .filter_map(|r| serde_json::from_str::<Value>(&r.line).ok())
        .find(|l| l.pointer("/type").and_then(|v| v.as_str()) == Some("operator_notice_failed"))
        .expect("the row names the event type");
    assert_eq!(
        row.pointer("/data/title").and_then(|v| v.as_str()),
        Some("lead beat missed"),
        "the row carries the notice title: {row}"
    );
    assert_eq!(
        row.pointer("/data/error").and_then(|v| v.as_str()),
        Some("dispatch refused"),
        "the row carries the refusal text: {row}"
    );
}

#[test]
fn same_token_dedupes_and_sends_nothing() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let path = temp_path("dedupe");
    let mut sends: u32 = 0;
    assert!(matches!(
        notify_signal_via(
            &path,
            1_000,
            300,
            "k",
            "t1",
            "T",
            "B",
            None,
            sent_once(&mut sends)
        ),
        Verdict::Sent
    ));
    assert_eq!(sends, 1);
    assert!(matches!(
        notify_signal_via(
            &path,
            1_100,
            300,
            "k",
            "t1",
            "T",
            "B",
            None,
            sent_once(&mut sends)
        ),
        Verdict::Deduped
    ));
    assert_eq!(sends, 1);
    std::fs::remove_file(&path).ok();
}

#[test]
fn changed_token_inside_floor_is_held_not_dropped() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let path = temp_path("held");
    let mut sends: u32 = 0;
    notify_signal_via(
        &path,
        1_000,
        3_600,
        "k",
        "t1",
        "T",
        "B",
        None,
        sent_once(&mut sends),
    );
    assert!(matches!(
        notify_signal_via(
            &path,
            1_060,
            3_600,
            "k",
            "t2",
            "T",
            "B",
            None,
            sent_once(&mut sends)
        ),
        Verdict::RateHeld
    ));
    assert_eq!(sends, 1, "held, not sent");
    // The token was NOT written: the next pass after the floor reconsiders t2.
    let store = load_store(&path);
    assert_eq!(store["k"]["token"], "t1");
    std::fs::remove_file(&path).ok();
}

#[test]
fn failed_send_rolls_back_so_the_next_pass_retries() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let path = temp_path("rollback");
    assert!(matches!(
        notify_signal_via(&path, 1_000, 300, "k", "t1", "T", "B", None, || false),
        Verdict::SendFailed
    ));
    let store = load_store(&path);
    assert!(
        store.get("k").is_none(),
        "no state for a notice that never left"
    );
    std::fs::remove_file(&path).ok();
}

#[test]
fn the_failure_body_names_the_failing_workflow_path() {
    let body = main_ci_body(
        "o/r",
        11,
        "failure",
        &[".github/workflows/cli-ci.yml".to_string()],
    );
    assert!(
        body.contains(".github/workflows/cli-ci.yml"),
        "body must name the file: {body}"
    );
}

#[test]
fn percent_encode_ref_keeps_a_slashed_branch_one_segment() {
    assert_eq!(percent_encode_ref("main"), "main");
    assert_eq!(percent_encode_ref("feature/x"), "feature%2Fx");
    assert_eq!(percent_encode_ref("rel-1.2_3~4"), "rel-1.2_3~4");
}

#[test]
fn both_senders_refuse_under_unit_tests_without_a_pin() {
    // The 2026-10-01 leak class: under cargo test, an unpinned FNO_BIN
    // resolves to the real `fno` in the mux seam, and the in-process
    // toast would reach the operator's screen. Both senders refuse.
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let bin = std::env::var_os("FNO_BIN");
    std::env::remove_var("FNO_BIN");
    let fired = notify_operator("T", "B", None);
    let confirmed = notify_operator_confirmed("T", "B", None);
    match bin {
        Some(v) => std::env::set_var("FNO_BIN", v),
        None => std::env::remove_var("FNO_BIN"),
    }
    assert!(!fired);
    assert!(!confirmed);
}

fn ts_rfc3339(unix: i64) -> String {
    chrono::DateTime::from_timestamp(unix, 0)
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .unwrap_or_default()
}

#[test]
fn unstamped_rows_read_due_and_quiet_stamped_rows_do_not() {
    let now = 1_000_000;
    let old = ts_rfc3339(now - 3 * 86_400);
    let fresh = ts_rfc3339(now - 3_600);
    let rows = vec![
        json!({"id": "D2", "ts": old, "question": "snoozed", "quiet": "snoozed until you reply"}),
        json!({"id": "D1", "ts": old, "question": "old one", "quiet": Value::Null}),
        json!({"id": "D4", "ts": old, "question": "unstamped reads due"}),
        json!({"id": "D3", "ts": fresh, "question": "fresh", "quiet": "quiet until tomorrow"}),
    ];
    let due = due_rows(&rows, now);
    let ids: Vec<&str> = due.iter().map(|(id, _, _)| id.as_str()).collect();
    // Oldest first, then id for determinism: D1 and D4 share the window.
    assert_eq!(ids, vec!["D1", "D4"]);
}

#[test]
fn due_token_changes_when_a_window_increments() {
    let due = vec![("D3634".to_string(), 2, "q".to_string())];
    let t2 = due_token(&due);
    let bumped: Vec<(String, u64, String)> = due
        .iter()
        .map(|(id, e, q)| (id.clone(), e + 1, q.clone()))
        .collect();
    assert_ne!(t2, due_token(&bumped));
    assert_eq!(t2, due_token(&due));
}

#[test]
fn due_body_names_oldest_and_hides_the_rest() {
    let due = vec![
        ("D3634".to_string(), 2, "first question".to_string()),
        ("D3636".to_string(), 1, "second question".to_string()),
    ];
    let body = due_body(&due);
    assert!(body.starts_with("2 question(s) overdue"), "{body}");
    assert!(
        body.contains("D3634 asked 3d ago \"first question\""),
        "{body}"
    );
    assert!(
        body.contains("D3636 asked 2d ago \"second question\""),
        "{body}"
    );
    assert!(body.ends_with("Answer: fno inbox outstanding"), "{body}");
    let hidden = due_body(&[
        ("A".to_string(), 1, "q".to_string()),
        ("B".to_string(), 1, "q".to_string()),
        ("C".to_string(), 1, "q".to_string()),
        ("D".to_string(), 1, "q".to_string()),
    ]);
    assert!(hidden.contains("and 1 more"), "{hidden}");
}

#[test]
fn due_pass_sends_three_phase_contract() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let path = temp_path("due-pass");
    let now = 1_000_000u64;
    let row = || json!({"id": "D3634", "ts": ts_rfc3339(now as i64 - 3 * 86_400), "question": "vanished ask"});
    let sends = std::cell::Cell::new(0u32);
    let mut send = |_: &str, _: &str| {
        sends.set(sends.get() + 1);
        true
    };
    let mut acted = 0u64;
    let mut notes: Vec<String> = Vec::new();
    let rows = vec![row()];
    let empty: Vec<Value> = Vec::new();

    // Day one: the first overdue window sends.
    due_pass(
        &path,
        now,
        0,
        Some(&rows),
        &mut acted,
        &mut notes,
        &mut send,
    );
    assert_eq!(sends.get(), 1, "first window sends");
    assert!(notes.contains(&format!("{DUE_KEY}:sent")), "{notes:?}");

    // A re-read of the same state stays quiet.
    due_pass(
        &path,
        now,
        0,
        Some(&rows),
        &mut acted,
        &mut notes,
        &mut send,
    );
    assert_eq!(sends.get(), 1, "same state dedupes");
    assert!(notes.contains(&format!("{DUE_KEY}:deduped")), "{notes:?}");

    // The next window is new state: it re-fires. This is the ladder.
    due_pass(
        &path,
        now + 86_400,
        0,
        Some(&rows),
        &mut acted,
        &mut notes,
        &mut send,
    );
    assert_eq!(sends.get(), 2, "next window re-fires");
    assert!(notes.contains(&format!("{DUE_KEY}:sent")), "{notes:?}");

    // An answer empties the set: the clear note lands and the key is
    // forgotten, so a future due set starts from a clean state.
    due_pass(
        &path,
        now + 86_400,
        0,
        Some(&empty),
        &mut acted,
        &mut notes,
        &mut send,
    );
    assert_eq!(sends.get(), 2);
    assert!(notes.contains(&format!("{DUE_KEY}:clear")), "{notes:?}");
    assert!(load_store(&path).get(DUE_KEY).is_none(), "key forgotten");
    std::fs::remove_file(&path).ok();
}
