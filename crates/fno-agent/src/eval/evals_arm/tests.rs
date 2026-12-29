//! `evals-arm` tests: one per surviving deleted phase test plus the two
//! claim paths. No test runs the real bank: `--fno-bin` is a fixture
//! shell script, and tick mode runs run mode through an injected spawner that
//! re-parses the child argv in-process.
use super::*;

use serde_json::Value;
use tempfile::TempDir;

/// The checkout the run grades: `<tmp>/repo` carrying an `evals/bank` dir.
fn bank_repo_dir(tmp: &TempDir) -> PathBuf {
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(repo.join("evals").join("bank")).unwrap();
    repo
}

fn base_args(tmp: &TempDir, extra: &[&str]) -> Vec<String> {
    let repo = bank_repo_dir(tmp);
    let mut v: Vec<String> = [
        "--history",
        &tmp.path().join("history.jsonl").to_string_lossy(),
        "--events",
        &tmp.path().join("events.jsonl").to_string_lossy(),
        "--fno-bin",
        &tmp.path().join("fno-bin.sh").to_string_lossy(),
        "--schedule-days",
        "7",
        "--stale-days",
        "7",
        "--claims-root",
        &tmp.path().join("claims-root").to_string_lossy(),
        "--repo",
        &repo.to_string_lossy(),
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    v.extend(extra.iter().map(|s| s.to_string()));
    v
}

fn reg_row(task_id: &str, ts_rfc3339: &str) -> String {
    serde_json::json!({
        "ts": ts_rfc3339, "task_id": task_id, "tier": "regression",
        "pass": true, "reason": "", "duration_s": 1.0, "repeat_index": 0,
        "bank_rev": null, "worker_provider": null,
    })
    .to_string()
}

/// A row JSON stamped at echo time (second granularity), shell-quoted for a
/// fixture script's double-quoted `echo`, so `$(date)` substitutes and the
/// row lands strictly after `--started`.
fn stamped_row(task_id: &str) -> String {
    reg_row(task_id, "")
        .replace("\"ts\":\"\"", "\"ts\":\"__TS__\"")
        .replace('"', "\\\"")
        .replace("__TS__", "$(date -u +%Y-%m-%dT%H:%M:%SZ)")
}

/// Fixture `fno-bin`: `doctor evals run` appends ROWS (stamped one second
/// after the run window opens, so `ts >= started` holds at second
/// granularity), echoes a stderr marker (the run tee's payload) and records
/// its cwd in `cwd.log`; `inbox notify` records the call.
fn write_fixture(tmp: &TempDir, rows: &[String], history: &Path, notify_log: &Path) {
    let mut script = format!(
        "#!/bin/sh\ncase \"$1/$2\" in\n  doctor/evals)\n    pwd -P > '{}'\n    echo run-stdout-progress-line\n    echo run-stderr-progress-marker >&2\n    sleep 1\n",
        tmp.path().join("cwd.log").to_string_lossy()
    );
    for row in rows {
        let stamped = row
            .replace("\"ts\":\"\"", "\"ts\":\"__TS__\"")
            .replace('"', "\\\"")
            .replace("__TS__", "$(date -u +%Y-%m-%dT%H:%M:%SZ)");
        script += &format!(
            "    echo \"{}\" >> '{}'\n",
            stamped,
            history.to_string_lossy()
        );
    }
    script += "    ;;\n  inbox/notify)\n    echo \"$*\" >> '";
    script += &notify_log.to_string_lossy();
    script += "'\n    ;;\nesac\n";
    crate::write_exec_stub(tmp.path(), "fno-bin.sh", &script);
}

/// The injected spawner: re-parses the child argv (the same contract the real
/// binary exec satisfies) and runs run mode on a detached thread.
fn thread_spawner() -> impl Fn(&[String]) -> Result<u32, String> {
    |argv: &[String]| {
        assert_eq!(argv[1], "evals-arm");
        assert_eq!(argv[2], "--run");
        let child = parse_args(&argv[2..])?;
        std::thread::spawn(move || {
            run_run_mode(&child);
        });
        Ok(std::process::id())
    }
}

/// The journal rows the bounds table asserts on, typed per R1: parse once,
/// read fields; no string-key chains.
#[derive(serde::Deserialize)]
struct StaleRow {
    data: StaleRowData,
}

#[derive(serde::Deserialize)]
struct StaleRowData {
    reason: String,
}

#[derive(serde::Deserialize)]
struct ScheduledRunRow {
    data: ScheduledRunData,
}

#[derive(serde::Deserialize)]
struct ScheduledRunData {
    task_count: u64,
}

fn wait_for_row(events: &Path, kind: &str, timeout: Duration) -> Option<Value> {
    // Committed rows, not journal bytes: the store cutover commits ticks in
    // the store beside the journal.
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let rows =
            crate::event_store::query_events(events, &crate::event_store::EventQuery::default())
                .unwrap_or_default();
        for r in rows.iter().rev() {
            if let Ok(v) = serde_json::from_str::<Value>(&r.line) {
                if v.get("type").and_then(Value::as_str) == Some(kind) {
                    return Some(v);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

fn claim_state(root: &Path) -> claims::ClaimState {
    claims::status(CLAIM_KEY, Some(root)).0
}

fn ok_gate() -> GateReading {
    GateReading {
        slots: 0,
        max_live: 5,
        ram_gb: Some(16.0),
        min_free_gb: 1.0,
    }
}

/// The clear verdict as a closure run_tick_mode reads; the incident test
/// passes `armed` instead.
fn clear() -> crate::loops_pause::DispatchPause {
    crate::loops_pause::DispatchPause::Clear
}

// AC2-HP: summary 9 days old, schedule 7, gate headroom, fixture appends 3
// rows -> one evals_scheduled_run with task_count 3, claim free at the end.
// A completing run also proves the admit arms: the run tee lands its stderr
// in evals-run/main.log, and rows landing inside the probe's cadence never
// trip the progress bound.
#[test]
fn fires_past_window_journals_run_and_frees_claim() {
    // With no bank at all: a first tick says nothing, and a bank that ran
    // long ago and is gone still journals.
    let bare = TempDir::new().unwrap();
    write_fixture(
        &bare,
        &[],
        &bare.path().join("history.jsonl"),
        &bare.path().join("notify.log"),
    );
    for (summary, loud) in [
        (r#"{"age_days": null, "never_ran": true}"#, false),
        (r#"{"age_days": 30.0, "never_ran": false}"#, true),
    ] {
        let store = bare.path().join("questions.db");
        let store = store.to_string_lossy();
        let extra = ["--summary-json", summary, "--questions-store", &store];
        let o = parse_args(&base_args(&bare, &extra)).unwrap();
        std::fs::remove_dir_all(bare.path().join("repo").join("evals")).unwrap();
        run_tick_mode(&o, &ok_gate, &clear, &thread_spawner());
        // Rows are committed to the stores, not to the files the paths name.
        let events = crate::event_store::query_events(
            &bare.path().join("events.jsonl"),
            &crate::event_store::EventQuery::default(),
        )
        .unwrap_or_default();
        assert_eq!(!events.is_empty(), loud);
        assert_eq!(bare.path().join("notify.log").exists(), loud);
        let tasks = crate::fleet_task::open_tasks(&bare.path().join("questions.db")).unwrap();
        assert_eq!(!tasks.is_empty(), loud);
    }

    let tmp = TempDir::new().unwrap();
    let history = tmp.path().join("history.jsonl");
    let notify_log = tmp.path().join("notify.log");
    let events = tmp.path().join("events.jsonl");
    let rows: Vec<String> = (1..=3)
        .map(|i| reg_row(&format!("reg-task-{i}"), ""))
        .collect();
    write_fixture(&tmp, &rows, &history, &notify_log);
    let summary = r#"{"age_days": 9.0, "never_ran": false}"#;
    let args = base_args(&tmp, &["--summary-json", summary]);
    let o = parse_args(&args).unwrap();

    run_tick_mode(&o, &ok_gate, &clear, &thread_spawner());

    let row = wait_for_row(&events, "evals_scheduled_run", Duration::from_secs(20))
        .expect("scheduled-run row within 20s");
    let data = row.get("data").unwrap();
    assert_eq!(data.get("task_count"), Some(&Value::from(3)));
    assert_eq!(data.get("passes"), Some(&Value::from(3)));
    assert_eq!(data.get("window_days"), Some(&Value::from(7)));
    let claims_root = tmp.path().join("claims-root");
    assert_eq!(claim_state(&claims_root), claims::ClaimState::Free);
    // The bank resolves from the child's cwd, so the run must sit in the
    // repo, never in the launchd tick's $HOME.
    let ran_in = std::fs::read_to_string(tmp.path().join("cwd.log")).unwrap();
    assert_eq!(
        Path::new(ran_in.trim()),
        bank_repo_dir(&tmp).canonicalize().unwrap()
    );
    // The run tee: the child's stdout (the per-task progress stream) and
    // stderr both reach the log the hung-command checkin stats.
    let log = std::fs::read_to_string(tmp.path().join("evals-run").join("main.log"))
        .expect("the run tee must exist");
    assert!(log.contains("run-stdout-progress-line"), "{log}");
    assert!(log.contains("run-stderr-progress-marker"), "{log}");
}

// A graded failure files one node; plumbing files none; an open node holds
// the next run's filing. The fake `fno` logs each filing.
#[test]
fn graded_failure_files_one_node_and_an_open_node_holds_the_next() {
    let tmp = TempDir::new().unwrap();
    let log = tmp.path().join("idea.log");
    let script = format!(
        "#!/bin/sh\ncase \"$1/$2\" in\n  backlog/idea)\n    echo \"$*\" >> '{}'\n    printf '%s\\n' \"$@\" > '{}.args'\n    ;;\nesac\n",
        log.to_string_lossy(),
        log.to_string_lossy()
    );
    crate::write_exec_stub(tmp.path(), "fno-bin.sh", &script);
    let graph = tmp.path().join("graph.json");
    crate::graph_store::seed_rows(&graph, &[]).unwrap();
    let args = base_args(
        &tmp,
        &[
            "--run",
            "--started",
            &Utc::now().to_rfc3339(),
            "--graph",
            &graph.to_string_lossy(),
        ],
    );
    let o = parse_args(&args).unwrap();
    let grade = |task: &str, ran: bool| {
        serde_json::json!({
            "task_id": task, "pass": false, "reason": "exit 1",
            "attempt_id": "att-1234", "run_id": "run-5678", "ts": "2026-11-14T10:48:27Z",
            "obs": {
                "fixture_prepared": ran, "worker_required": ran, "worker_started": ran,
                "grader_ran": ran, "grader_passed": false,
            },
        })
    };
    let rows = vec![grade("real-fail", true), grade("plumbing-fail", false)];

    let (filed, refused) = file_regression_nodes(&o, &rows);
    assert_eq!(filed, vec!["real-fail".to_string()], "refused: {refused:?}");
    let logged = std::fs::read_to_string(&log).unwrap();
    assert_eq!(logged.lines().count(), 1);
    let captured = std::fs::read_to_string(log.with_extension("log.args")).unwrap();
    let argv: Vec<String> = captured.lines().skip(2).map(str::to_string).collect();
    assert!(
        matches!(
            crate::backlog::create_cli::parse_idea(&argv),
            crate::backlog::create_cli::ParsedIdea::Args(_)
        ),
        "machine argv must parse: {captured}"
    );
    assert!(logged.contains("--origin-evidence evals-regression:real-fail"));
    assert!(logged.contains("--audience internal"), "{logged}");
    assert!(logged.contains("--machine-filing"), "{logged}");
    assert!(
        logged.contains("--why Repair failed evaluation coverage"),
        "{logged}"
    );
    assert!(
        !logged.contains("--no-epic"),
        "machine orphans stay visible: {logged}"
    );
    assert!(
        logged.contains("Evidence: attempt att-1234, run run-5678, ts 2026-11-14T10:48:27Z."),
        "details carry the journal anchor: {logged}"
    );

    // An id-less graded row still classifies graded, and files with no
    // Evidence sentence rather than a stub anchor.
    let bare = graded_failures(&[serde_json::json!({
        "task_id": "bare-fail", "pass": false, "reason": "exit 1",
        "obs": {
            "fixture_prepared": true, "worker_required": true, "worker_started": true,
            "grader_ran": true, "grader_passed": false,
        },
    })]);
    assert_eq!(bare.values().next().map(|f| f.anchor.as_str()), Some(""));

    let open = serde_json::json!({
        "id": "x-open", "title": "t", "type": "bug", "status": "idea", "priority": "p2",
        "origin_evidence": "evals-regression:real-fail",
    });
    crate::graph_store::seed_rows(&graph, &[open]).unwrap();
    let (filed, _) = file_regression_nodes(&o, &rows);
    assert!(filed.is_empty(), "an open node holds the filing");
}

/// A fixture whose `doctor evals run` appends one row after a second, then
/// sleeps far past every bound: the flatline shape.
fn flatline_fixture(tmp: &TempDir, history: &Path, notify_log: &Path, tail: &str) {
    let stamped = stamped_row("flatline-task");
    let script = format!(
        "#!/bin/sh\ncase \"$1/$2\" in\n  doctor/evals)\n    sleep 1\n    echo \"{}\" >> '{}'\n    sleep {}\n    ;;\n  inbox/notify)\n    echo \"$*\" >> '{}'\n    ;;\nesac\n",
        stamped,
        history.to_string_lossy(),
        tail,
        notify_log.to_string_lossy(),
    );
    crate::write_exec_stub(tmp.path(), "fno-bin.sh", &script);
}

/// A fixture whose `doctor evals run` appends a row every second for six
/// seconds, then exits: the slow-but-moving shape.
fn moving_fixture(tmp: &TempDir, history: &Path, notify_log: &Path) {
    let stamped = stamped_row("moving-task");
    let script = format!(
        "#!/bin/sh\ncase \"$1/$2\" in\n  doctor/evals)\n    sleep 1\n    i=0\n    while [ $i -lt 6 ]; do\n      echo \"{}\" >> '{}'\n      sleep 1\n      i=$((i+1))\n    done\n    ;;\n  inbox/notify)\n    echo \"$*\" >> '{}'\n    ;;\nesac\n",
        stamped,
        history.to_string_lossy(),
        notify_log.to_string_lossy(),
    );
    crate::write_exec_stub(tmp.path(), "fno-bin.sh", &script);
}

/// One bound-contract table: each bound kills its flatlined child, journals
/// its own reason, and releases the claim; a moving run survives its bound
/// and finishes. Extends the campaign ledger's
/// `run_timeout_kills_group_journals_timeout` keep with the progress bound
/// and the admit arm instead of near-duplicate declarations.
#[test]
fn run_timeout_kills_group_journals_timeout() {
    // Row 1: the wall budget. A fixture sleeping far past the budget dies at
    // `--run-timeout-s` and journals "timeout".
    let tmp = TempDir::new().unwrap();
    let events = tmp.path().join("events.jsonl");
    let notify_log = tmp.path().join("notify.log");
    let mut script = String::from("#!/bin/sh\ncase \"$1/$2\" in\n  doctor/evals)\n    sleep 30\n    ;;\n  inbox/notify)\n    echo \"$*\" >> '");
    script += &notify_log.to_string_lossy();
    script += "'\n    ;;\nesac\n";
    crate::write_exec_stub(tmp.path(), "fno-bin.sh", &script);
    let args = base_args(
        &tmp,
        &[
            "--run",
            "--started",
            &Utc::now().to_rfc3339(),
            "--run-timeout-s",
            "1",
        ],
    );
    let o = parse_args(&args).unwrap();

    run_run_mode(&o);

    let row = wait_for_row(&events, "evals_stale", Duration::from_secs(5)).unwrap();
    assert_eq!(row["data"]["reason"], "timeout");
    assert_eq!(
        claim_state(&tmp.path().join("claims-root")),
        claims::ClaimState::Free
    );

    // Row 2: the progress bound. A run that appends one row and then
    // flatlines dies at `--run-progress-stale-s`, well before the wall
    // budget, and journals "progress_stale".
    let tmp = TempDir::new().unwrap();
    let events = tmp.path().join("events.jsonl");
    let history = tmp.path().join("history.jsonl");
    flatline_fixture(&tmp, &history, &tmp.path().join("notify.log"), "60");
    let args = base_args(
        &tmp,
        &[
            "--run",
            "--started",
            &Utc::now().to_rfc3339(),
            "--run-timeout-s",
            "60",
            "--run-progress-stale-s",
            "3",
        ],
    );
    let o = parse_args(&args).unwrap();

    run_run_mode(&o);

    let row = wait_for_row(&events, "evals_stale", Duration::from_secs(10)).unwrap();
    let parsed: StaleRow = serde_json::from_value(row).unwrap();
    assert_eq!(parsed.data.reason, "progress_stale");
    assert_eq!(
        claim_state(&tmp.path().join("claims-root")),
        claims::ClaimState::Free
    );

    // Row 3, the admit arm: rows landing every second keep a run alive past
    // a five-second bound, and it finishes into the success path.
    let tmp = TempDir::new().unwrap();
    let events = tmp.path().join("events.jsonl");
    let history = tmp.path().join("history.jsonl");
    moving_fixture(&tmp, &history, &tmp.path().join("notify.log"));
    let args = base_args(
        &tmp,
        &[
            "--run",
            "--started",
            &Utc::now().to_rfc3339(),
            "--run-timeout-s",
            "30",
            "--run-progress-stale-s",
            "5",
        ],
    );
    let o = parse_args(&args).unwrap();

    run_run_mode(&o);

    let stale = wait_for_row(&events, "evals_stale", Duration::from_secs(2));
    assert!(
        stale.is_none(),
        "a moving run must not journal stale: {stale:?}"
    );
    let ok = wait_for_row(&events, "evals_scheduled_run", Duration::from_secs(20)).unwrap();
    let parsed: ScheduledRunRow = serde_json::from_value(ok.clone()).unwrap();
    assert!(parsed.data.task_count >= 1, "{}", ok);
}
