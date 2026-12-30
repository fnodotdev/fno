use super::*;
use chrono::TimeZone;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn tmp_dir(tag: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!(
        "fno-transcript-activity-{}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed),
        tag
    ));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn write(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, body).unwrap();
}

const SLOW: &str = "everything is so slow";

fn claude_user(ts: &str, text: &str) -> String {
    format!("{{\"type\":\"user\",\"timestamp\":\"{ts}\",\"message\":{{\"content\":\"{text}\"}}}}\n")
}

fn codex_user(ts: &str, text: &str) -> String {
    format!(
            "{{\"timestamp\":\"{ts}\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":\"{text}\"}}}}\n"
        )
}

fn tool_use(ts: &str, command: &str) -> String {
    format!(
            "{{\"type\":\"assistant\",\"timestamp\":\"{ts}\",\"message\":{{\"content\":[{{\"type\":\"tool_use\",\"name\":\"Bash\",\"input\":{{\"command\":\"{command}\"}}}}]}}}}\n"
        )
}

fn roots(dir: &Path) -> Roots {
    Roots {
        claude_projects: dir.join("projects"),
        codex_sessions: Some(dir.join("codex")),
        bus_log: dir.join("bus/messages.jsonl"),
    }
}

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 9, 19, 17, 0, 0).unwrap()
}

fn fixture(roots: &Roots) {
    let projects = roots.claude_projects.clone();
    write(
        &projects.join("-proj/s-1.jsonl"),
        &format!(
            "{}{}{}{}",
            claude_user("2026-09-19T15:02:00Z", SLOW),
            tool_use("2026-09-19T15:05:00Z", "cargo test"),
            claude_user("2026-09-19T16:02:00Z", "hello"),
            tool_use("2026-09-19T16:05:00Z", "cargo build"),
        ),
    );
    write(
        &projects.join("-proj/s-1/subagents/a.jsonl"),
        &claude_user("2026-09-19T15:10:00Z", "so slow"),
    );
    write(
            &roots
                .codex_sessions
                .clone()
                .unwrap()
                .join("rollout-2026-09-19T15-11111111-2222-3333-4444-555555555555.jsonl"),
            &format!(
                "{{\"timestamp\":\"2026-09-19T15:20:00Z\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"session_meta\",\"session_id\":\"codess\",\"cwd\":\"/x\"}}}}\n{{\"timestamp\":\"2026-09-19T15:25:00Z\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"custom_tool_call\",\"input\":\"tools.exec_command({{cmd:\\\"pytest -q\\\"}})\"}}}}\n{}",
                codex_user("2026-09-19T15:30:00Z", "codex hello")
            ),
        );
}

#[test]
fn ac1_counts_hours_runs_and_one_slowdown() {
    let dir = tmp_dir("ac1");
    let r = roots(&dir);
    fixture(&r);
    let cache = dir.join("fleet/activity.json");
    let (activity, receipt) = fold(&cache, &r, now(), 30, None).unwrap();
    let h15 = activity.hours.get("2026-09-19T15").unwrap();
    assert_eq!(h15.claude, 1);
    assert_eq!(h15.subagent, 1);
    assert_eq!(h15.codex, 1);
    assert_eq!(h15.cargo, 1);
    assert_eq!(h15.pytest, 1);
    let h16 = activity.hours.get("2026-09-19T16").unwrap();
    assert_eq!(h16.claude, 1);
    assert_eq!(h16.codex, 0);
    assert_eq!(activity.slowdowns.len(), 1, "exactly one slowdown");
    let s = &activity.slowdowns[0];
    assert_eq!(s.text, "", "a person's own words stay out of the cache");
    assert_eq!(s.harness, "claude");
    assert_eq!(s.session, "s-1");
    assert_eq!(receipt.replaced, 0);
    assert_eq!(receipt.pending_bytes, 0);
    assert!(receipt.cache_reset.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ac3_budget_splits_across_runs_equaling_one() {
    let dir = tmp_dir("ac3");
    let r = roots(&dir);
    fixture(&r);
    let cache = dir.join("fleet/activity.json");
    let (_a1, r1) = fold(&cache, &r, now(), 30, Some(160)).unwrap();
    assert!(r1.pending_files >= 1, "budget stops on a line boundary");
    assert!(r1.pending_bytes > 0);
    let (a2, r2) = fold(&cache, &r, now(), 30, None).unwrap();
    assert!(r2.cache_reset.is_none());
    let (whole, _wr) = {
        let dir2 = tmp_dir("ac3-whole");
        let r2r = roots(&dir2);
        fixture(&r2r);
        let out = fold(&dir2.join("fleet/activity.json"), &r2r, now(), 30, None).unwrap();
        let _ = std::fs::remove_dir_all(&dir2);
        out
    };
    // The two runs together must equal one unbounded fold exactly.
    assert_eq!(a2, whole);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ac4_subagent_notification_and_bus_rows_are_not_slowdowns() {
    let dir = tmp_dir("ac4");
    let r = roots(&dir);
    let projects = &r.claude_projects;
    // A subagent's user turn is the parent's prompt, never a person.
    write(
        &projects.join("-proj/s-3/subagents/a.jsonl"),
        &claude_user("2026-09-19T15:10:00Z", "so slow"),
    );
    // A task-notification row is relay traffic, not a person; the same
    // transcript also carries the bus-delivered turn tested below.
    // A user turn whose text was delivered to this session over the bus
    // is a relay row, not the operator speaking.
    write(
        &r.bus_log,
        &format!("{{\"id\":\"m1\",\"body\":\"so slow\",\"meta\":{{\"to_session\":\"s-3\"}}}}\n"),
    );
    write(
        &projects.join("-proj/s-3.jsonl"),
        &format!(
            "{}{}",
            claude_user(
                "2026-09-19T15:11:00Z",
                "<task-notification>so slow</task-notification>"
            ),
            claude_user("2026-09-19T15:12:00Z", "so slow")
        ),
    );
    let cache = dir.join("fleet/activity.json");
    let (activity, _) = fold(&cache, &r, now(), 30, None).unwrap();
    assert!(activity.slowdowns.is_empty());
    assert_eq!(activity.hours.get("2026-09-19T15").unwrap().subagent, 1);
    let _ = std::fs::remove_dir_all(&dir);
}
