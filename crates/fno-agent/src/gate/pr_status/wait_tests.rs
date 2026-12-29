use super::*;
use serde_json::json;
use std::cell::Cell;

fn staged_poll<'a>(
    ticks: Vec<(i32, Value)>,
) -> impl FnMut() -> (i32, Value, Vec<String>, usize) + 'a {
    let mut it = ticks.into_iter();
    move || {
        let (code, payload) = it.next().unwrap_or((2, json!({"verdict": "pending"})));
        (code, payload, Vec::new(), 1)
    }
}

#[test]
fn a_conflicting_pr_exits_five_with_the_rebase_receipt() {
    let payloads = vec![(
        2,
        json!({
            "verdict": "pending",
            "settled": false,
            "mergeable": "CONFLICTING",
            "pr_state": "OPEN",
            "head": "abcdef1234567890",
        }),
    )];
    let (code, _stdout, stderr) = wait_status(
        9,
        "settled",
        None,
        1800.0,
        60.0,
        staged_poll(payloads),
        |_| Some(Vec::new()),
        |_| {},
        || 0.0,
    );
    assert_eq!(code, 5, "the rebase receipt exit");
    assert!(stderr.contains("is CONFLICTING at abcdef12"), "{stderr}");
    assert!(stderr.contains("Integrate the base"), "{stderr}");
}

#[test]
fn a_red_verdict_cancels_the_head_runs_and_wakes_at_once() {
    for until in ["settled", "red"] {
        let t = Cell::new(0.0);
        let heads = std::cell::RefCell::new(Vec::new());
        let payloads: Vec<(i32, Value)> = (0..100)
            .map(|_| {
                (
                    1,
                    json!({"verdict": "red", "settled": false, "head": "abcdef1234"}),
                )
            })
            .collect();
        let (code, stdout, stderr) = wait_status(
            9,
            until,
            None,
            1800.0,
            10.0,
            staged_poll(payloads),
            |p| {
                heads.borrow_mut().push(p["head"].clone());
                Some(vec![
                    "wait: red at abcdef12; cancel of run 7 FAILED: 403".into()
                ])
            },
            |s| t.set(t.get() + s),
            || t.get(),
        );
        assert_eq!(code, 1, "{until}: the red verdict's code");
        assert!(stdout.contains("\"verdict\":\"red\""), "{stdout}");
        assert_eq!(t.get(), 0.0, "{until}: the first red tick wakes");
        assert_eq!(*heads.borrow(), vec![json!("abcdef1234")]);
        assert!(stderr.contains("cancel of run 7 FAILED: 403"), "{stderr}");
    }
}

#[test]
fn red_is_stale_reads_each_failure_against_its_runs_attempt_start() {
    let fail = |run: u64, done: &str| {
        json!({
            "bucket": "fail",
            "link": format!("https://github.com/o/r/actions/runs/{run}/job/1"),
            "completedAt": done,
        })
    };
    let runs = vec![
        json!({"id": 7, "status": "completed", "run_started_at": "2026-10-22T17:13:00Z"}),
        json!({"id": 8, "status": "completed", "run_started_at": "2026-10-22T16:00:00Z"}),
    ];
    let mut queued = runs.clone();
    queued[0]["status"] = json!("queued");
    let pending =
        json!({"bucket": "pending", "link": "https://github.com/o/r/actions/runs/7/job/2"});
    assert!(
        red_is_stale(&[fail(7, "2026-10-22T16:59:00Z"), pending.clone()], &runs),
        "run 7 restarted after its job failed: the old attempt's red"
    );
    assert!(
        !red_is_stale(&[fail(8, "2026-10-22T16:30:00Z"), pending.clone()], &runs),
        "a failure inside the current attempt is live: the law's cancel runs"
    );
    assert!(
        !red_is_stale(
            &[
                fail(7, "2026-10-22T16:59:00Z"),
                fail(8, "2026-10-22T16:30:00Z")
            ],
            &runs
        ),
        "one live failure keeps the head red"
    );
    assert!(
        !red_is_stale(&[fail(7, "2026-10-22T16:59:00Z")], &runs),
        "nothing in flight: the old failure is final, as after a partial rerun"
    );
    assert!(
        red_is_stale(&[fail(7, "2026-10-22T16:59:00Z")], &queued),
        "a queued rerun with no job row yet is in flight"
    );
    assert!(
        !red_is_stale(&[fail(7, ""), pending.clone()], &runs),
        "no completion time is never stale"
    );
    assert!(
        !red_is_stale(&[fail(9, "2026-10-22T16:59:00Z"), pending.clone()], &runs),
        "an unlisted run is never stale"
    );
    assert!(
        red_is_stale(&[json!({"bucket": "cancel"}), pending.clone()], &runs),
        "a red made only of cancelled checks is no verdict: nothing cancels"
    );
    assert!(
        red_is_stale(&[json!({"bucket": "pass"})], &runs),
        "no live failure: the red was a cached row's"
    );
    let ghost_runs = vec![
        json!({"id": 7, "status": "completed", "run_started_at": "2026-10-22T17:13:00Z"}),
        json!({"id": 8, "status": "completed", "conclusion": "cancelled", "run_started_at": "2026-10-22T16:00:00Z"}),
    ];
    assert!(
        red_is_stale(
            &[fail(8, "2026-10-22T16:30:00Z"), pending.clone()],
            &ghost_runs
        ),
        "a fail row of a run that concluded cancelled is a ghost: the rerun is not cancelled"
    );
    assert!(
        red_is_stale(&[fail(8, "2026-10-22T16:30:00Z")], &ghost_runs),
        "a ghost-only red reads pending, never red-cancel"
    );
    assert!(
        !red_is_stale(
            &[
                fail(8, "2026-10-22T16:30:00Z"),
                fail(7, "2026-10-22T17:20:00Z"),
                pending.clone()
            ],
            &ghost_runs
        ),
        "a live failure beside a ghost still cancels"
    );
    // The ci-required aggregate sums up the rows beside it, so those rows
    // decide. Its own run never restarts with the job it named.
    let aggregate = json!({
        "name": "ci-required",
        "bucket": "fail",
        "link": "https://github.com/o/r/actions/runs/9/job/9",
        "completedAt": "2026-10-22T17:00:00Z",
    });
    let rerun = |status: &str, conclusion: Value, updated: &str| {
        vec![
            json!({"id": 7, "name": "sandbox-e2e", "status": status, "conclusion": conclusion,
                "run_attempt": 2, "run_started_at": "2026-10-22T17:01:00Z", "updated_at": updated}),
            json!({"id": 9, "name": "ci-required", "status": "completed", "conclusion": "failure",
                "run_attempt": 1, "run_started_at": "2026-10-22T16:00:00Z",
                "updated_at": "2026-10-22T17:00:05Z"}),
        ]
    };
    let running = rerun("in_progress", Value::Null, "2026-10-22T17:01:05Z");
    let old = fail(7, "2026-10-22T16:59:00Z");
    assert!(
        red_is_stale(&[aggregate.clone(), pending.clone()], &running),
        "the rerun is running and only the old aggregate is red"
    );
    assert!(
        red_is_stale(&[aggregate.clone(), old], &running),
        "the rerun has no job row yet: the old failure and its aggregate are both old"
    );
    assert!(
        !red_is_stale(
            &[
                aggregate.clone(),
                fail(7, "2026-10-22T17:03:00Z"),
                pending.clone()
            ],
            &running
        ),
        "the rerun failed again: a real red beside the aggregate"
    );
    let pass = json!({"bucket": "pass"});
    let passed = |updated: &str| rerun("completed", json!("success"), updated);
    assert!(
        red_is_stale(
            &[aggregate.clone(), pass.clone()],
            &passed("2026-10-22T17:09:00Z")
        ),
        "the rerun passed after the aggregate failed: the aggregate is out of date"
    );
    assert!(
        !red_is_stale(&[aggregate, pass], &passed("2026-10-22T16:58:00Z")),
        "the aggregate failed after the rerun passed and nothing runs: final"
    );
}

/// The pinned wait: armed on the sha just pushed. A live read at any
/// other head is exit 6 at once, naming the mismatch; a merged PR can
/// never answer settled for the named commit again.
#[test]
fn a_pinned_wait_exits_six_the_moment_the_head_differs() {
    let t = Cell::new(0.0);
    let payloads = vec![
        (2, json!({"verdict": "pending", "settled": false})),
        (
            0,
            json!({
                "verdict": "green",
                "settled": true,
                "head": "37deafc2abcdef",
                "pr_state": "OPEN",
                "ready": true,
                "ready_blockers": [],
            }),
        ),
    ];
    let (code, stdout, stderr) = wait_status(
        9,
        "settled",
        Some("aaaaaaaa1234aaaaaaaa1234aaaaaaaa1234"),
        1800.0,
        10.0,
        staged_poll(payloads),
        |_| Some(Vec::new()),
        |s| t.set(t.get() + s),
        || t.get(),
    );
    assert_eq!(code, 6, "the pinned mismatch exit");
    assert!(stdout.contains("\"head_mismatch\""), "{stdout}");
    assert!(stdout.contains("\"settled\":false"), "{stdout}");
    assert!(
        stderr.contains("head_mismatch: PR head is 37deafc2abcd"),
        "{stderr}"
    );
    assert!(stderr.contains("expected aaaaaaaa1234"), "{stderr}");
}

/// A fake gh for the cancel read: failing row 201 - the ci-required
/// aggregate when `ci_only`, node-closure otherwise - one live
/// rust-ci run, and the labels answer the parameter picks.
/// `extra_fail` adds a real failing row beside the aggregate red. `quirk`
/// `"lag"` keys the aggregate by its job name and drops its run from the
/// runs listing (the listing trails the check-runs one); `"coverage"` adds a
/// failing review-coverage status; `"closure"` names row 201
/// check-pr-node-closure, a PR-body guard; `"paused"` cancels the rust-ci run;
/// `"rerun"` adds the failed attempt 1 of the rust-ci job; `"main_red"`
/// answers main's run list and jobs with node-closure failing, and
/// `"main_other"` with a different job failing.
fn hold_gate_stub(
    dir: &std::path::Path,
    labels: &str,
    ci_only: bool,
    extra_fail: bool,
    quirk: Option<&str>,
) -> std::path::PathBuf {
    let (extra_checks, extra_runs) = if extra_fail {
        (
            r#"{"id":203,"name":"node-closure","status":"completed","conclusion":"failure","started_at":"2026-11-01T03:00:00Z","completed_at":"2026-11-01T03:05:00Z","html_url":"https://github.com/o/r/actions/runs/303/job/3","check_suite":{"id":13}},"#,
            r#"{"id":303,"name":"node-closure","status":"completed","conclusion":"failure","created_at":"2026-11-01T03:00:00Z","run_started_at":"2026-11-01T03:00:00Z","check_suite_id":13,"path":".github/workflows/node-closure.yml"},"#,
        )
    } else {
        ("", "")
    };
    // Attempt 1 of the rust-ci run, whose attempt 2 is the live row 202.
    let extra_checks = if quirk == Some("rerun") {
        r#"{"id":200,"name":"rust-ci","status":"completed","conclusion":"failure","started_at":"2026-11-01T03:00:00Z","completed_at":"2026-11-01T03:04:00Z","html_url":"https://github.com/o/r/actions/runs/302/job/0","check_suite":{"id":12}},"#
    } else {
        extra_checks
    };
    let lag = quirk == Some("lag");
    let (row_name, row_path) = if lag || quirk == Some("paused") {
        ("ci-required", ".github/workflows/ci-required.yml")
    } else if ci_only {
        (
            "wait for every run at the head",
            ".github/workflows/ci-required.yml",
        )
    } else if quirk == Some("closure") {
        ("check-pr-node-closure", ".github/workflows/guards.yml")
    } else {
        ("node-closure", ".github/workflows/node-closure.yml")
    };
    let main_job = match quirk {
        Some("main_red") => "node-closure",
        Some("main_other") => "some-other-job",
        _ => "",
    };
    let main_reads = if main_job.is_empty() {
        String::new()
    } else {
        format!(
            r#"if [ "$1" = run ] && [ "$2" = list ]; then
  echo '[{{"databaseId":900,"conclusion":"failure","headSha":"m","workflowName":"rust-ci"}}]'
  exit 0
fi
if [ "$1" = run ] && [ "$2" = view ]; then
  echo '{{"jobs":[{{"name":"{main_job}","conclusion":"failure"}}]}}'
  exit 0
fi
"#
        )
    };
    let script = r#"#!/bin/sh
@MAIN_READS@for a in "$@"; do case "$a" in
  *check-runs*)
    echo '{"check_runs":[
      @EXTRA_CHECKS@
      {"id":201,"name":"@ROW_NAME@","status":"completed","conclusion":"failure","started_at":"2026-11-01T03:00:00Z","completed_at":"2026-11-01T03:05:00Z","html_url":"https://github.com/o/r/actions/runs/301/job/1","check_suite":{"id":11}},
      {"id":202,"name":"rust-ci","status":"in_progress","conclusion":null,"started_at":"2026-11-01T03:06:00Z","completed_at":null,"html_url":"https://github.com/o/r/actions/runs/302/job/2","check_suite":{"id":12}}]}'
    exit 0 ;;
  *head_sha=*)
    echo '{"total_count":2,"workflow_runs":[
      @EXTRA_RUNS@
      @RUN_301@
      {"id":302,"name":"rust-ci","status":"in_progress","conclusion":null,"created_at":"2026-11-01T03:06:00Z","run_started_at":"2026-11-01T03:06:00Z","check_suite_id":12,"path":".github/workflows/rust-ci.yml"}]}'
    exit 0 ;;
  *commits/*/status*)
    echo '{"statuses":[@STATUSES@]}'
    exit 0 ;;
  *issues/*/labels*)
    echo '@LABELS@'
    exit 0 ;;
  *cancel*)
    exit 0 ;;
esac; done
echo '{}'
exit 1
"#
        .replace("@MAIN_READS@", &main_reads)
        .replace("@EXTRA_CHECKS@", extra_checks)
        .replace("@EXTRA_RUNS@", extra_runs)
        .replace("@ROW_NAME@", row_name)
        .replace("@ROW_PATH@", row_path)
        .replace("@LABELS@", labels)
        .replace(
            "@STATUSES@",
            if quirk == Some("coverage") {
                r#"{"context":"fno/review-coverage","state":"failure","created_at":"2026-11-01T03:05:00Z","updated_at":"2026-11-01T03:05:00Z"}"#
            } else {
                ""
            },
        );
    let run_301 = if lag {
        String::new()
    } else {
        r#"{"id":301,"name":"@ROW_NAME@","status":"completed","conclusion":"failure","created_at":"2026-11-01T03:00:00Z","run_started_at":"2026-11-01T03:00:00Z","check_suite_id":11,"path":"@ROW_PATH@"},"#
            .replace("@ROW_NAME@", row_name)
            .replace("@ROW_PATH@", row_path)
    };
    let mut script = script.replace("@RUN_301@", &run_301);
    if quirk == Some("paused") {
        script = script.replace(
            r#""status":"in_progress","conclusion":null"#,
            r#""status":"completed","conclusion":"cancelled""#,
        );
    }
    crate::write_exec_stub(dir, "gh", &script)
}

/// The cancel surface at its owner boundary. A hold-only red - the
/// ci-required aggregate failing on the pr-hold label with no real row
/// beside it - cancels nothing and journals nothing; None keeps the
/// wait polling. A body-hold red (the PR-body guard failing alone)
/// cancels nothing either; beside a real row it cancels as before.
/// An aggregate red with no failed row beside it cancels nothing without
/// the label too. A real failing row beside the hold and a plain red both
/// cancel, and the journal names the cause: the
/// failing checks, the head, the PR, and each run's result. The stderr
/// lines reach one session; the journal is the record the rest of the
/// fleet reads.
#[test]
fn a_cancel_journals_its_cause_and_a_hold_only_red_cancels_nothing() {
    let home = tempfile::tempdir().unwrap();
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // The env value IS the agents root; the journal lands at its parent.
    let agents = home.path().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    let _home = crate::claims::EnvVarGuard::set(crate::paths::HOME_ENV, agents.to_str().unwrap());
    let journal = home.path().join("events.jsonl");
    let query = crate::event_store::EventQuery::of_types(&["ci_wait_cancel", "ci_cancel_intent"]);
    let foreign = tempfile::tempdir().unwrap();
    for args in [
        vec!["init"],
        vec![
            "remote",
            "add",
            "origin",
            "https://github.com/Code/Repo.git",
        ],
    ] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(foreign.path())
            .status()
            .unwrap()
            .success());
    }
    let lines = cancel_in_flight(
        "/must-not-spawn-gh",
        foreign.path(),
        4254,
        "abc123",
        Some("Docs/Repo"),
    );
    assert_eq!(lines, Some(Vec::new()));
    assert!(!journal.exists());
    // Withhold: attempt 1 of a job failed, attempt 2 runs, and ci-required
    // still reads the red attempt 1 gave it. The rerun answers that red.
    let dir = tempfile::tempdir().unwrap();
    let gh = hold_gate_stub(dir.path(), "[]", true, false, Some("rerun"));
    let lines = cancel_in_flight(gh.to_str().unwrap(), dir.path(), 4254, "abc123", None);
    assert!(lines.is_none(), "{lines:?}");
    assert!(
        !journal.exists(),
        "the old aggregate red cancelled the rerun"
    );
    // Withhold: the only failed row is the aggregate and the pr-hold
    // label is live. No cancel POST, no journal row.
    let dir = tempfile::tempdir().unwrap();
    let gh = hold_gate_stub(dir.path(), r#"[{"name":"pr-hold"}]"#, true, false, None);
    let lines = cancel_in_flight(gh.to_str().unwrap(), dir.path(), 4254, "abc123", None);
    assert!(lines.is_none(), "{lines:?}");
    assert!(!journal.exists(), "the hold-only red wrote no cancel row");
    // The same hold when the runs listing lags the check-runs one: the
    // aggregate's row has no workflow file, only its job name.
    let dir = tempfile::tempdir().unwrap();
    let gh = hold_gate_stub(
        dir.path(),
        r#"[{"name":"pr-hold"}]"#,
        true,
        false,
        Some("lag"),
    );
    let lines = cancel_in_flight(gh.to_str().unwrap(), dir.path(), 4254, "abc123", None);
    assert!(lines.is_none(), "{lines:?}");
    // The same hold beside a failing review-coverage status: a gate, not CI.
    let dir = tempfile::tempdir().unwrap();
    let gh = hold_gate_stub(
        dir.path(),
        r#"[{"name":"pr-hold"}]"#,
        true,
        false,
        Some("coverage"),
    );
    let lines = cancel_in_flight(gh.to_str().unwrap(), dir.path(), 4254, "abc123", None);
    assert!(lines.is_none(), "{lines:?}");
    assert!(!journal.exists(), "neither shape wrote a cancel row");
    // The body hold: the only failed row names check-pr-node-closure, a
    // PR-body guard. Its fix is a body edit, so no cancel POST and no
    // journal row - the rust-ci run still in flight keeps testing.
    let dir = tempfile::tempdir().unwrap();
    let gh = hold_gate_stub(dir.path(), "[]", false, false, Some("closure"));
    let lines = cancel_in_flight(gh.to_str().unwrap(), dir.path(), 4254, "abc123", None);
    assert!(lines.is_none(), "{lines:?}");
    assert!(!journal.exists(), "the body-hold red wrote no cancel row");
    // A body hold beside a real failing row is a mixed red: the real row
    // survives the filter, so the head's runs cancel as before.
    let dir = tempfile::tempdir().unwrap();
    let gh = hold_gate_stub(dir.path(), "[]", false, true, Some("closure"));
    let lines = cancel_in_flight(gh.to_str().unwrap(), dir.path(), 4254, "abc123", None).unwrap();
    assert!(
        lines.iter().all(|l| l.contains("cancelled run 302")),
        "{lines:?}"
    );
    // Journal: a plain red (a real failing row, no label) cancels and
    // the row names its cause. The store lands the row: read it back
    // through the sanctioned reader instead of the flat file the store
    // replaces.
    let dir = tempfile::tempdir().unwrap();
    let gh = hold_gate_stub(dir.path(), "[]", false, false, None);
    let lines = cancel_in_flight(gh.to_str().unwrap(), dir.path(), 4254, "abc123", None).unwrap();
    assert!(
        lines.iter().all(|l| l.contains("cancelled run 302")),
        "{lines:?}"
    );
    let text = crate::event_store::journal_text_checked(&journal, &query).unwrap();
    let rows: Vec<Value> = text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    // Every cancel POST is preceded by a row naming who asked.
    let intent = rows
        .iter()
        .find(|r| r["type"] == "ci_cancel_intent")
        .expect("the intent row landed");
    assert_eq!(intent["data"]["run"], 302);
    assert_eq!(intent["data"]["actor"], "ci_wait");
    assert!(intent["data"]["pid"].is_u64(), "{intent}");
    let row = rows
        .iter()
        .find(|r| r["type"] == "ci_wait_cancel")
        .expect("the cancel row landed");
    assert_eq!(row["data"]["pr"], 4254);
    assert_eq!(row["data"]["head"], "abc123");
    assert_eq!(row["data"]["cause"], json!(["node-closure"]));
    assert_eq!(row["data"]["runs"], json!([{"run": 302, "ok": true}]));
    // The resolver answers None in a bare test process; the row still
    // carries the field.
    assert!(
        row["data"].get("session_id").is_some(),
        "the row carries the session field: {row}"
    );

    // Withhold, label absent: no row beside the aggregate failed, so the
    // aggregate alone cancels no run.
    let dir = tempfile::tempdir().unwrap();
    let gh = hold_gate_stub(dir.path(), "[]", true, false, None);
    let lines = cancel_in_flight(gh.to_str().unwrap(), dir.path(), 4254, "abc123", None);
    assert!(lines.is_none(), "{lines:?}");

    // A slot pause: the aggregate alone is red and the CI tier cancelled the
    // run beside it. With the tier off the same red ends the wait.
    let dir = tempfile::tempdir().unwrap();
    for args in [
        vec!["init"],
        vec![
            "remote",
            "add",
            "origin",
            "https://github.com/acme/widget.git",
        ],
    ] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .status()
            .unwrap()
            .success());
    }
    crate::events::EventEmitter::new(journal.clone(), "daemon")
        .emit(
            "ci_tier_pass",
            &json!({"slug": "acme/widget", "slots": 6, "active": [],
                "cancelled": [{"pr": 4254, "runs": [{"run": 302, "ok": true}]}]}),
        )
        .unwrap();
    let gh = hold_gate_stub(dir.path(), "[]", true, false, Some("paused"));
    std::fs::create_dir_all(dir.path().join(".fno")).unwrap();
    let config = dir.path().join(".fno/config.toml");
    for (enabled, waits) in [(false, false), (true, true)] {
        std::fs::write(&config, format!("[ci_tier]\nenabled = {enabled}\n")).unwrap();
        let lines = cancel_in_flight(gh.to_str().unwrap(), dir.path(), 4254, "abc123", None);
        assert_eq!(lines.is_none(), waits, "tier enabled={enabled}: {lines:?}");
    }

    // Admit, real row beside the hold: a node-closure failure beside
    // the aggregate red cancels even with the label live.
    let dir = tempfile::tempdir().unwrap();
    let gh = hold_gate_stub(dir.path(), r#"[{"name":"pr-hold"}]"#, true, true, None);
    let lines = cancel_in_flight(gh.to_str().unwrap(), dir.path(), 4254, "abc123", None).unwrap();
    assert!(
        lines.iter().all(|l| l.contains("cancelled run 302")),
        "{lines:?}"
    );
}

/// A failing check that also fails in main's latest run is no red this
/// push heals, so the wait cancels nothing and says main carries it. Main
/// carrying only some other job, or no readable main at all (the stub
/// answers nothing for `run list`), cancels as before.
#[test]
fn a_red_main_carries_cancels_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let gh = hold_gate_stub(dir.path(), "[]", false, false, Some("main_red"));
    let lines = cancel_in_flight(gh.to_str().unwrap(), dir.path(), 4254, "abc123", None).unwrap();
    assert!(
        lines.iter().all(|l| !l.contains("cancelled run")),
        "{lines:?}"
    );
    assert!(
        lines.iter().any(|l| l.contains("also fails on main")),
        "{lines:?}"
    );
    let dir = tempfile::tempdir().unwrap();
    let gh = hold_gate_stub(dir.path(), "[]", false, false, Some("main_other"));
    let lines = cancel_in_flight(gh.to_str().unwrap(), dir.path(), 4254, "abc123", None).unwrap();
    assert!(
        lines.iter().all(|l| l.contains("cancelled run 302")),
        "{lines:?}"
    );
}

#[test]
fn a_bare_wait_in_a_checkout_with_no_pr_refuses_instead_of_polling_pr_zero() {
    // PR 0 404s on every tick; the old loop burned its whole timeout on
    // the same error. The bare spelling now resolves the branch's PR once
    // up front, and a checkout that names no PR refuses with the explicit
    // spelling before the first tick.
    let dir = std::env::temp_dir().join(format!("fno-pr-wait-bare-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let payload = json!({
        "cwd": dir.to_string_lossy(),
        "pr": 0,
        "until": "settled",
        "timeout": "2s",
        "interval": "1s",
    });
    let (code, stdout, stderr) = run_wait(&payload);
    assert_eq!(code, 2);
    assert!(stdout.is_empty());
    assert!(stderr.contains("fno do pr wait <number>"), "{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_slot_wait_wakes_on_the_release_and_never_reads_unreadable_as_free() {
    let t = Cell::new(0.0);
    let reads = Cell::new(0);
    let (code, _out, err) = wait_slot(
        7,
        900.0,
        10.0,
        || {
            reads.set(reads.get() + 1);
            // Busy for the first three reads, freed mid-wait.
            Some(reads.get() <= 3)
        },
        |s| t.set(t.get() + s),
        || t.get(),
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(t.get(), 30.0, "woke on the release, far inside the bound");
    assert!(err.contains("merge slot is free for PR 7"), "{err}");

    // An unreadable slot is no-answer, never free.
    let t = Cell::new(0.0);
    let (code, _out, err) = wait_slot(7, 30.0, 10.0, || None, |s| t.set(t.get() + s), || t.get());
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("stayed busy"), "{err}");
}

struct PullBody(&'static str);

impl GhProbe for PullBody {
    fn run_gh(&self, _cwd: &Path, _args: &[String]) -> crate::gate::pr_status_facts::GhReply {
        Ok((true, self.0.to_string(), String::new()))
    }
}

#[test]
fn the_review_wait_refuses_a_conflicting_open_pr_before_it_sleeps() {
    let cwd = Path::new(".");
    let dirty = r#"{"state":"open","mergeable_state":"dirty","head":{"sha":"abcdef1234567890"}}"#;
    assert_eq!(
        conflicting_open_head(&PullBody(dirty), cwd, "o/r", 9).as_deref(),
        Some("abcdef12")
    );
    let receipt = conflict_receipt(9, "abcdef12");
    assert!(receipt.contains("is CONFLICTING at abcdef12"), "{receipt}");
    for clean in [
        r#"{"state":"open","mergeable_state":"clean","head":{"sha":"abcdef1234"}}"#,
        r#"{"state":"open","mergeable_state":"unknown","head":{"sha":"abcdef1234"}}"#,
        r#"{"state":"closed","mergeable_state":"dirty","head":{"sha":"abcdef1234"}}"#,
        "not json",
    ] {
        assert_eq!(
            conflicting_open_head(&PullBody(clean), cwd, "o/r", 9),
            None,
            "{clean}"
        );
    }
}

#[test]
fn a_red_spares_the_run_hosting_the_bell_shots_job() {
    let row = |name: &str, run: u64| {
        json!({"name": name, "bucket": "pending",
               "link": format!("https://github.com/o/r/actions/runs/{run}/job/1")})
    };
    let shots = row("bell panel snapshot shots", 301);
    let lint = row("lint", 301);
    let other = row("hook latency", 302);
    assert_eq!(cancellable_runs(&[&shots, &lint, &other], &[]), vec![302]);
    assert_eq!(cancellable_runs(&[&lint, &other], &[]), vec![301, 302]);
}

#[test]
fn a_second_same_session_wait_on_one_pr_and_mode_exits_with_a_named_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let take = |session: &str, pr: u64, until: &str| {
        single_wait_guard(Some(dir.path()), Some(session), "o/r", pr, until, &|_| {
            false
        })
    };
    let first = take("sess-a", 9, "settled").unwrap();
    assert!(first.is_some(), "the first wait takes the lock");
    let receipt = take("sess-a", 9, "settled").unwrap_err().to_string();
    assert!(
        receipt.contains("already runs a wait on PR 9 --until settled"),
        "{receipt}"
    );
    assert!(
        receipt.contains(&format!("pid {}", std::process::id())),
        "{receipt}"
    );
    for (session, pr, until) in [
        ("sess-a", 9, "review"),
        ("sess-a", 10, "settled"),
        ("sess-b", 9, "settled"),
    ] {
        assert!(
            take(session, pr, until).unwrap().is_some(),
            "{session} {pr} {until}"
        );
    }
    drop(first);
    assert!(
        take("sess-a", 9, "settled").unwrap().is_some(),
        "the lock frees on drop"
    );
    assert!(
        single_wait_guard(Some(dir.path()), None, "o/r", 9, "settled", &|_| false)
            .unwrap()
            .is_none()
    );
    replay_an_orphan_of_the_last_host_does_not_block_a_new_wait();
    replay_a_read_that_never_returns_ends_at_the_bound();
}

/// Pid 40517: `--timeout 10m`, alive at 38 minutes behind one read that never
/// came back.
fn replay_a_read_that_never_returns_ends_at_the_bound() {
    let step = Step::new("the PR lookup");
    let inner = step.clone();
    // Held open so the hung read stays hung, and dropped at the test's end so
    // its thread leaves.
    let (_hold, hung) = std::sync::mpsc::channel::<()>();
    let (reached, at_read) = std::sync::mpsc::channel::<()>();
    let (code, stdout, stderr) = bounded_wait(2.0, Duration::from_millis(300), &step, move || {
        inner.set("the live status read");
        reached.send(()).ok();
        hung.recv().ok();
        (0, String::new(), "late".into())
    });
    at_read.recv().expect("the read started");
    assert_eq!((code, stdout.as_str()), (2, ""), "{stderr}");
    assert!(
        stderr.contains("the live status read never came back"),
        "{stderr}"
    );
    let answer = bounded_wait(60.0, WAIT_GRACE, &step, || (1, "out".into(), "err".into()));
    assert_eq!(answer, (1, "out".into(), "err".into()), "a live answer");
}

/// The refused re-arm of 04:39:17Z: the host restarted, the old wait was
/// reparented to launchd, and the guard still said "it wakes this session".
fn replay_an_orphan_of_the_last_host_does_not_block_a_new_wait() {
    const SPARE: &str = "claude bg-spare --bg-spare /tmp/cc-daemon-501/a/spare/b.claim.sock";
    let table: BTreeMap<u32, ProcRow> = [
        (10, 1, SPARE),
        (11, 10, "/bin/zsh -c fno do pr wait 1428"),
        (12, 11, "fno do pr wait 1428"),
        (13, 10, "fno do pr wait 1428"),
        (20, 1, "/bin/zsh -c fno do pr wait 1428"),
        (21, 20, "fno do pr wait 1428"),
        (30, 1, SPARE),
        (31, 30, "fno do pr wait 1428"),
        (41, 40, "fno do pr wait 1428"),
    ]
    .into_iter()
    .map(|(pid, ppid, command)| {
        let row = ProcRow {
            pid,
            ppid,
            state: 'S',
            elapsed_s: 0,
            cpu_pct: 0.0,
            rss_kb: 0,
            command: command.to_string(),
        };
        (pid, row)
    })
    .collect();
    // The table cannot read launchd; the short read answers for it.
    let hidden = |pid: u32| (pid == 1).then(|| (0, "launchd".to_string()));
    for (me, holder, orphan, why) in [
        (12, 21, true, "the holder lost its host"),
        (12, 31, true, "the holder answers to another host"),
        (12, 13, false, "one host runs both"),
        (12, 41, false, "a broken chain proves nothing"),
        (12, 99, false, "an unread holder proves nothing"),
        (21, 13, false, "no host of my own to compare"),
    ] {
        assert_eq!(
            holder_is_orphan(&table, &hidden, me, holder),
            orphan,
            "{why}"
        );
    }

    let dir = tempfile::tempdir().unwrap();
    let take = |orphan: bool| {
        single_wait_guard(
            Some(dir.path()),
            Some("sess-a"),
            "o/r",
            1428,
            "settled",
            &move |_| orphan,
        )
    };
    let old = take(false).unwrap();
    let new = take(true).unwrap();
    assert!(old.is_some() && new.is_some(), "the new wait runs");
    assert!(
        take(false).is_err(),
        "the new wait holds the shape for this host"
    );
}
