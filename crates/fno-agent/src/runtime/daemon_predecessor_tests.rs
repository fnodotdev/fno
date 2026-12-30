use super::*;

fn pred(pid: u32, alive: bool) -> Predecessor {
    Predecessor { pid, alive }
}

fn now() -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_rfc3339("2026-11-04T22:50:12Z")
        .unwrap()
        .with_timezone(&chrono::Utc)
}

const STARTED: &str = r#"{"ts":"2026-11-04T22:00:00Z","type":"daemon_started","source":"daemon","data":{"pid":54761}}"#;
const LAST_TICK: &str =
    r#"{"ts":"2026-11-04T22:27:12Z","type":"evals_gate_tick","source":"daemon","data":{}}"#;
const HOOK_AFTER: &str =
    r#"{"ts":"2026-11-04T22:49:00Z","type":"tool_use","source":"hook","data":{}}"#;

#[test]
fn start_without_exit_names_the_dead_predecessor_and_the_gap() {
    let log = format!("{STARTED}\n{LAST_TICK}\n{HOOK_AFTER}\n");
    let got = payload_for(&pred(54761, false), &log, 1004, now()).expect("death named");
    assert_eq!(got["old_pid"], 54761);
    assert_eq!(got["new_pid"], 1004);
    assert_eq!(got["exit_code_recovered"], false);
    // 22:27:12 to 22:50:12; the later hook line does not shorten it.
    assert_eq!(got["quiet_secs"], 1380);

    // The daemon's rows sit in the agents store with no raw file beside it,
    // and a busy store pushes the start row far out of the newest rows. The
    // death is still named, and the quiet span runs from the last later row.
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("events.jsonl");
    let start = |pid: u32, at: &str| {
        format!(
            r#"{{"ts":"{at}","type":"daemon_started","source":"daemon","data":{{"pid":{pid},"version":"0.0.22","recovered_drives":0,"recovery_mode":"preserve","interrupted_write_temps":0}}}}"#
        )
    };
    let mut rows = vec![
        start(54761, "2026-11-04T22:00:00Z"),
        r#"{"ts":"2026-11-04T22:00:30Z","type":"daemon_exited","source":"daemon","data":{"clean":true,"reason":"sigterm"}}"#.to_string(),
        start(54800, "2026-11-04T22:01:00Z"),
    ];
    let busy = chrono::DateTime::parse_from_rfc3339("2026-11-04T22:02:00Z").unwrap();
    rows.extend((0..2_100).map(|i| {
        let at = (busy + chrono::Duration::milliseconds(i)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        format!(r#"{{"ts":"{at}","type":"daemon_exe_fingerprint_unavailable","source":"daemon","data":{{}}}}"#)
    }));
    crate::event_store::append_envelopes(&journal, &rows).unwrap();
    assert!(!journal.exists(), "the store is the only file");
    let tail = read_tail(&journal, now().timestamp_millis()).expect("the store answers");
    assert!(payload_for(&pred(54761, false), &tail, 1004, now()).is_none());
    let got = payload_for(&pred(54800, false), &tail, 1004, now()).expect("death named");
    assert_eq!(got.get("old_pid").and_then(Value::as_u64), Some(54800));
    // 22:02:02.099 to 22:50:12.
    assert_eq!(got.get("quiet_secs").and_then(Value::as_i64), Some(2889));
}
