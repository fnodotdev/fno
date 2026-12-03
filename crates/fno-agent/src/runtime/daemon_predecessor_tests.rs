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
}
