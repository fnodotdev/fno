use super::*;

// Tests 1-3 touch the shared /tmp ledger lock the production stamp path
// holds, and the lib suite runs multithreaded: a sibling stamp would
// race the busy-lock expectation. Serialize the lock-touching tests.
static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn lock_guard() -> std::sync::MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[test]
fn run_records_prior_event_and_backfills_global() {
    let _g = lock_guard();
    let tmp = tempfile::TempDir::new().unwrap();
    let project = tmp.path().join("project-events.jsonl");
    fs::write(
            &project,
            concat!(
                r#"{"ts":"t","type":"verifier_verdict","source":"target","data":{"graph_node_id":null,"pr_number":null,"verdict":"pass","source":"ship-gate","session_id":"S1"}}"#,
                "\n"
            ),
        )
        .unwrap();
    let global = tmp.path().join("global-events.jsonl");
    let ledger = tmp.path().join("ledger.json");
    let cwd = tmp.path().join("cwd");
    fs::create_dir_all(&cwd).unwrap();
    let never_spawn =
        |_prompt: &str, _cwd: &Path, _sid: &str| -> Result<(i32, String, String), String> {
            panic!("no verifier spawn when a prior verdict is recorded");
        };
    let args = AdviseArgs {
        node_id: Some(String::new()),
        plan_path: None,
        session_id: "S1".to_string(),
        reason: "DonePRGreen".to_string(),
        cwd: cwd.clone(),
        project_events: project.clone(),
        global_events: global.clone(),
        ledger: ledger.clone(),
    };
    let verdict = run(&args, &never_spawn);
    assert_eq!(verdict, "pass");
    let q = crate::event_store::EventQuery::of_types(&["verifier_verdict"]);
    let rows = crate::event_store::query_events(&global, &q).unwrap();
    assert_eq!(rows.len(), 1, "backfill commits exactly one store row");
    let backfilled = rows[0].line.clone();
    assert!(backfilled.contains(r#""type":"verifier_verdict""#));
    assert!(backfilled.contains(r#""session_id":"S1""#));
    assert!(backfilled.contains(r#""verdict":"pass""#));
    assert!(backfilled.contains(r#""source":"ship-gate""#));
    assert_eq!(fs::read_to_string(&project).unwrap().lines().count(), 1);
    assert!(!ledger.exists());
    let _ = run(&args, &never_spawn);
    let after = crate::event_store::query_events(&global, &q).unwrap();
    assert_eq!(after.len(), rows.len(), "second run must not re-backfill");
    assert_eq!(after[0].line, backfilled);
    assert_eq!(fs::read_to_string(&project).unwrap().lines().count(), 1);
}

#[test]
fn stamp_ledger_refuses_when_lock_busy() {
    let _g = lock_guard();
    use std::os::fd::AsRawFd;
    let tmp = tempfile::TempDir::new().unwrap();
    let ledger = tmp.path().join("ledger.json");
    fs::write(&ledger, r#"{"entries":[{"session_id":"S1"}]}"#).unwrap();
    let blocker = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(crate::ledger_axes::LOCK_PATH)
        .unwrap();
    unsafe {
        assert_eq!(
            libc::flock(blocker.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB),
            0
        );
    }
    let started = std::time::Instant::now();
    assert!(!stamp_ledger("S1", "pass", &ledger));
    assert!(started.elapsed() >= std::time::Duration::from_secs(4));
    drop(blocker); // closing the fd releases the flock
    assert!(stamp_ledger("S1", "pass", &ledger));
}

#[test]
fn decide_verdict_unparseable_reply_is_error() {
    let tmp = tempfile::TempDir::new().unwrap();
    let d = tmp.path();
    fs::write(
        d.join("plan.md"),
        "## Acceptance Criteria\n\nAC1-HP: it works\n",
    )
    .unwrap();
    let timeout_spawn =
        |_prompt: &str, _cwd: &Path, _sid: &str| -> Result<(i32, String, String), String> {
            Ok((
                124,
                String::new(),
                "reader timed out after 120s: model lane slow or provider wait".to_string(),
            ))
        };
    assert_eq!(
        decide_verdict("DonePRGreen", Some("plan.md"), d, "S9", &timeout_spawn),
        "error"
    );
    let err_spawn =
        |_prompt: &str, _cwd: &Path, _sid: &str| -> Result<(i32, String, String), String> {
            Err("spawn broke".to_string())
        };
    assert_eq!(
        decide_verdict("DonePRGreen", Some("plan.md"), d, "S9", &err_spawn),
        "error"
    );
}
