use super::*;

use super::gh_read::PR_VIEW_FIELDS;

// Hermetic: every child is a stub script in a tempdir, so no test touches
// a real `gh` or `fno`, and every timing case asserts wall-clock bounds
// wide enough to survive parallel test scheduling.

#[test]
fn bounded_run_kills_a_forked_process_group_on_timeout() {
    // A descendant keeps the stderr pipe open past the leader's death;
    // only a process-GROUP kill reaps it, and the run must resolve as a
    // distinct timeout inside the wall-clock budget, never as a hang.
    let tmp = tempfile::tempdir().unwrap();
    let fno = write_exec(
        tmp.path(),
        "fno",
        "#!/bin/sh\n(sleep 30 &) 1>&2\nsleep 30\n",
    );
    let cwd = std::env::temp_dir();
    let started = std::time::Instant::now();
    match run_bounded(
        fno.as_os_str(),
        &[],
        &cwd,
        std::time::Duration::from_millis(200),
    ) {
        BoundedRun::TimedOut(elapsed, _) => {
            assert!(elapsed >= std::time::Duration::from_millis(200));
            // Cleanup slack for spawn + group kill, generous for parallel
            // test scheduling: the point is "bounded", not "precise".
            assert!(started.elapsed() < std::time::Duration::from_secs(10));
        }
        other => panic!("expected TimedOut, got {}", bounded_kind(&other)),
    }
}

// Model: 1 stub, 1 grandchild.
#[test]
fn a_cut_gate_read_is_unknown() {
    let tmp = tempfile::tempdir().unwrap();
    // Not named `gh`: the App token injector keys on that name.
    let gh = write_exec(
        tmp.path(),
        "gh-stub",
        "#!/bin/sh\n(sleep 30) &\necho '{}'\n",
    );
    let started = std::time::Instant::now();
    let err = match bounded_read(
        gh.as_os_str(),
        &["api", "repos/o/r"],
        tmp.path(),
        "pr view",
        std::time::Duration::from_secs(1),
    ) {
        Ok(_) => panic!("a held pipe must never read as a clear answer"),
        Err(err) => err,
    };
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
    assert_eq!(err.kind, ReadErrorKind::Unrunnable);
    assert!(
        err.stderr_tail.starts_with("output cut:"),
        "{}",
        err.stderr_tail
    );
}

/// Render a `BoundedRun` variant name for assertion failures without a
/// Debug derive on the payload-carrying enum.
fn bounded_kind(run: &BoundedRun) -> &'static str {
    match run {
        BoundedRun::Completed(_) => "Completed",
        BoundedRun::TimedOut(..) => "TimedOut",
        BoundedRun::SpawnFailed(_) => "SpawnFailed",
        BoundedRun::WaitFailed => "WaitFailed",
        BoundedRun::Cut(_) => "Cut",
        BoundedRun::Refused => "Refused",
    }
}

/// A bound at the spent line refuses without spawning: enough floored reads
/// would spend the drain's reserved slice, so the transport refuses instead.
#[test]
fn a_bound_at_the_spent_line_refuses_without_spawning() {
    let deadline = std::time::Instant::now();
    crate::loopcheck::stopgate_stamp_fire(0, deadline, 16_000);
    let tmp = tempfile::tempdir().unwrap();
    let run = run_bounded(
        std::ffi::OsStr::new("/bin/sh"),
        &["-c", "echo spawned"],
        tmp.path(),
        crate::loopcheck::read_bounds::STOPGATE_PRE_DRAIN_SPENT_BOUND,
    );
    assert!(
        matches!(run, BoundedRun::Refused),
        "got {}",
        bounded_kind(&run)
    );
}

#[test]
fn no_direct_external_read_bypasses_bounded_runner() {
    // Production region only: test modules may legitimately spawn helper
    // processes. Every child module is production too, so a bypass hiding
    // in a named-by-question child cannot dodge a root-only scan.
    let production = production_source();
    // Positive control first, so an empty scan can never read as green:
    // the centralized runner must exist and carry real call sites.
    assert!(production.contains("fn run_bounded("));
    assert!(
        production.matches("bounded_read(").count() >= 10,
        "the bounded transport must carry its registered read sites"
    );
    assert!(
        production.matches("git_bounded(").count() >= 10,
        "the bounded transport must carry the stop-gate git read sites"
    );
    let bypasses = direct_wait_bypasses(&production);
    assert!(
        bypasses.is_empty(),
        "direct synchronous gh/fno/git waits outside the bounded runner: {bypasses:?}"
    );
}

/// One declaration under the G3 net cap; both rows below still run,
/// byte-identical (the house fold pattern).
#[test]
fn all_in_process_arm_contracts_in_one_declaration() {
    a_bare_coverage_helper_name_reads_in_process();
    an_in_process_read_times_out_at_its_bound();
}

/// A bare helper name is served by the in-process adapter arm, and the
/// answer is indistinguishable from the child shape. The fake gh's PPID row
/// is the route proof: the in-process arm execs it under this test process,
/// while the old child path would run it under a spawned `fno-agent`. The
/// argv row proves the metadata routing went to the REST pulls fetch, and
/// the payload proves the REST body maps onto the gh metadata keys the
/// consumer parses.
fn a_bare_coverage_helper_name_reads_in_process() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let calls = dir.path().join("calls.log");
    let calls = calls.to_str().unwrap().to_string();
    let body = r#"{"state":"open","number":42,"head":{"ref":"pick-relay","sha":"feedc0de"},"base":{"ref":"main"},"mergeable":true,"mergeable_state":"clean","user":{"login":"cover-bot"}}"#;
    write_exec(
        dir.path(),
        "gh",
        &format!(
            "#!/bin/sh\nprintf '%s|api %s\\n' \"$PPID\" \"$*\" >> {calls}\nprintf '%s' '{body}'\n"
        ),
    );
    // The inner REST probe and the adapter's own resolver both find gh over
    // PATH; FNO_REAL_GH never reaches bounded_read's spawn, so the fake
    // rides PATH. An empty state root keeps the resolver's proxy-dir read
    // hermetic.
    let saved_path = std::env::var_os("PATH");
    let saved_state = std::env::var_os("FNO_STATE_DIR");
    let state = tempfile::tempdir().unwrap();
    std::env::set_var("FNO_STATE_DIR", state.path());
    let rest = saved_path
        .as_ref()
        .and_then(|p| p.to_str())
        .unwrap_or_default();
    std::env::set_var("PATH", format!("{}:{rest}", dir.path().display()));
    std::env::remove_var("FNO_REAL_GH");
    let read = bounded_read_env(
        std::ffi::OsStr::new("fno-gh-coverage"),
        &[
            "pr",
            "view",
            "42",
            "--repo",
            "owner/name",
            "--json",
            PR_VIEW_FIELDS,
        ],
        dir.path(),
        "pr_info_rest",
        std::time::Duration::from_secs(30),
        &[],
    );
    match saved_path {
        Some(p) => std::env::set_var("PATH", p),
        None => std::env::remove_var("PATH"),
    }
    match saved_state {
        Some(v) => std::env::set_var("FNO_STATE_DIR", v),
        None => std::env::remove_var("FNO_STATE_DIR"),
    }
    let out = match read {
        Ok(out) => out,
        Err(e) => panic!(
            "the read refused: {}",
            bounded_read_diagnostic("inproc", &e)
        ),
    };
    assert_eq!(out.status.code(), Some(0));
    let payload = String::from_utf8_lossy(&out.stdout);
    assert!(
        payload.contains("\"headRefName\":\"pick-relay\"")
            && payload.contains("\"headRefOid\":\"feedc0de\"")
            && payload.contains("\"number\":42")
            && payload.contains("\"baseRefName\":\"main\"")
            && payload.contains("\"login\":\"cover-bot\""),
        "the REST body must map onto the gh metadata keys: {payload}"
    );
    let rows = std::fs::read_to_string(&calls).unwrap_or_default();
    let own_pid = std::process::id().to_string();
    // The row pins the arm's own contract: this process as parent, the REST
    // pulls fetch as route. The ETag door's transport flags
    // (`--allow-escape-sequences -i`) ride between `api` and the path;
    // review_findings_parity.rs pins that shape, so this assert does not.
    assert!(
        rows.contains(&format!("{own_pid}|api api")) && rows.contains("repos/owner/name/pulls/42"),
        "one in-process exec must carry the REST pulls argv and this process as parent: {rows}"
    );
}

/// The in-process arm's bound holds even though a thread cannot be killed:
/// the read answers TimedOut at its bound while the abandoned leg finishes
/// under its own per-spawn bound. The empty tail is the deliberate trade,
/// pinned here against drift: the child path carried the pre-kill stderr,
/// and this arm has no kill, so it has no pre-kill stderr to keep.
fn an_in_process_read_times_out_at_its_bound() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    write_exec(dir.path(), "gh", "#!/bin/sh\nsleep 5\n");
    // Same PATH injection as the route proof: the inner REST probe's spawn
    // is the leg this arm abandons at its bound.
    let saved_path = std::env::var_os("PATH");
    let saved_state = std::env::var_os("FNO_STATE_DIR");
    let state = tempfile::tempdir().unwrap();
    std::env::set_var("FNO_STATE_DIR", state.path());
    let rest = saved_path
        .as_ref()
        .and_then(|p| p.to_str())
        .unwrap_or_default();
    std::env::set_var("PATH", format!("{}:{rest}", dir.path().display()));
    std::env::remove_var("FNO_REAL_GH");
    let read = bounded_read_env(
        std::ffi::OsStr::new("fno-gh-coverage"),
        &[
            "pr",
            "view",
            "42",
            "--repo",
            "owner/name",
            "--json",
            PR_VIEW_FIELDS,
        ],
        dir.path(),
        "pr_info_rest",
        std::time::Duration::from_millis(200),
        &[],
    );
    match saved_path {
        Some(p) => std::env::set_var("PATH", p),
        None => std::env::remove_var("PATH"),
    }
    match saved_state {
        Some(v) => std::env::set_var("FNO_STATE_DIR", v),
        None => std::env::remove_var("FNO_STATE_DIR"),
    }
    let Err(err) = read else {
        panic!("a bound that passes before the answer must read as a timeout");
    };
    assert!(
        matches!(err.kind, ReadErrorKind::TimedOut),
        "got kind {:?} with tail {:?}",
        err.kind,
        err.stderr_tail
    );
    assert!(
        err.elapsed.unwrap_or_default() >= std::time::Duration::from_millis(200),
        "the row names the bound it crossed: {:?}",
        err.elapsed
    );
    assert!(
        err.stderr_tail.is_empty(),
        "a timeout with no kill has no pre-kill stderr to keep: {:?}",
        err.stderr_tail
    );
}
