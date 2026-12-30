// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;
use chrono::TimeZone;

const CFG_BODY: &str = "[post_merge]\n\
        sync_command = 'echo hi'\n\
        sync_paths = ['cli/**']\n\
        auto_run = true\n\
        catchup_window_days = 3\n\
        sync_stale_hours = 24\n";

fn write_cfg(cwd: &Path, body: &str) {
    std::fs::create_dir_all(cwd.join(".fno")).unwrap();
    std::fs::write(cwd.join(".fno/config.toml"), body).unwrap();
}

fn fixed_now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 9, 18, 12, 0, 0).unwrap()
}

fn iso_at_hours_before(hours: i64) -> String {
    (fixed_now() - chrono::Duration::hours(hours))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn view_row(state: &str, sha: &str, files: &[&str], url: &str) -> String {
    json!({
        "state": state,
        "mergeCommit": {"oid": sha},
        "files": files.iter().map(|f| json!({"path": f})).collect::<Vec<_>>(),
        "url": url,
    })
    .to_string()
}

fn list_rows(rows: &[(u64, &str, &str)]) -> String {
    Value::Array(
        rows.iter()
            .map(|(n, m, s)| json!({"number": n, "merged_at": m, "merge_commit_sha": s}))
            .collect(),
    )
    .to_string()
}

/// What the stub's `api` (REST list) branch answers.
enum ListStub {
    Rows(String),
}

/// gh stub serving `pr view` and `api` answers.
fn gh_stub(view: String, list: ListStub) -> GhRun {
    Rc::new(move |args: &[String], _cwd: &Path| {
        if args.first().map(String::as_str) == Some("pr") {
            return Ok(view.clone());
        }
        match &list {
            ListStub::Rows(raw) => Ok(raw.clone()),
        }
    })
}

fn ok_shell() -> ShellRun {
    Rc::new(|_c, _d| ShellOutcome {
        code: 0,
        stdout: "ok".to_string(),
        stderr: String::new(),
        timed_out: false,
    })
}

/// Records whether it ran, then succeeds (or fails with the given code).
fn spy_shell(code: i32) -> (ShellRun, Rc<RefCell<bool>>) {
    let ran = Rc::new(RefCell::new(false));
    let flag = Rc::clone(&ran);
    let shell: ShellRun = Rc::new(move |_c, _d| {
        *flag.borrow_mut() = true;
        ShellOutcome {
            code,
            stdout: if code == 0 {
                "out".to_string()
            } else {
                String::new()
            },
            stderr: if code != 0 {
                "boom".to_string()
            } else {
                String::new()
            },
            timed_out: false,
        }
    });
    (shell, ran)
}

fn deps_with(gh: GhRun, shell: ShellRun, check: Check, now: Now) -> Deps {
    Deps {
        gh,
        git_origin: Rc::new(|_| Some("owner/repo".to_string())),
        shell,
        git_pull: Rc::new(|_| Err("no pull expected".to_string())),
        check,
        now,
        build: Rc::new(|_, _| Build::Published),
    }
}

const SHA: &str = "abcdef1234567890abcdef1234567890abcdef12";
const PR_URL: &str = "https://github.com/owner/repo/pull/5";

fn sync_deps(view: String, shell: ShellRun, check: Check) -> Deps {
    deps_with(
        gh_stub(view, ListStub::Rows("[]".to_string())),
        shell,
        check,
        Rc::new(fixed_now),
    )
}

#[test]
fn the_chain_waits_for_the_ci_build_then_updates_both_halves() {
    let tmp = tempfile::tempdir().unwrap();
    write_cfg(
        tmp.path(),
        &CFG_BODY.replace("'echo hi'", "'git pull && fno update && fno restart'"),
    );
    let ran: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let (seen, ok) = (Rc::clone(&ran), ok_shell());
    let shell: ShellRun = Rc::new(move |c, d| {
        seen.borrow_mut().push(c.to_string());
        ok(c, d)
    });
    let build_at = |build: fn() -> Build, mins: i64| {
        let mut deps = sync_deps(
            view_row("MERGED", SHA, &["cli/x.py"], PR_URL),
            Rc::clone(&shell),
            Rc::new(|_| json!({})),
        );
        deps.build = Rc::new(move |_, _| build());
        deps.now = Rc::new(move || fixed_now() + chrono::Duration::minutes(mins));
        deps
    };
    let pending = || Build::Pending("c".repeat(40));

    // Merge time: no build yet, so nothing runs and the marker waits. A
    // stamp left over from a wait that never reached the gate is ignored.
    std::fs::write(build_wait_path(tmp.path()), iso_at_hours_before(3)).unwrap();
    let deps = build_at(pending, 0);
    let (exit, stdout, _) = run_sync_with_shell(&deps, tmp.path(), 5, &deps.shell);
    assert_eq!(exit, 0);
    assert!(
        stdout.join("\n").contains("(waited 0m of 60m)"),
        "{stdout:?}"
    );
    assert!(ran.borrow().is_empty());
    assert!(!synced_marker(tmp.path(), SHA).exists());

    // The build lands: the full chain runs, update leg included.
    let deps = build_at(|| Build::Published, 25);
    run_sync_with_shell(&deps, tmp.path(), 5, &deps.shell);
    assert_eq!(
        *ran.borrow(),
        vec!["git pull && fno update && fno restart".to_string()]
    );
    assert!(synced_marker(tmp.path(), SHA).exists());
    assert!(!build_wait_path(tmp.path()).exists());

    // A build still missing past the bound: run without the update leg.
    std::fs::remove_file(synced_marker(tmp.path(), SHA)).unwrap();
    ran.borrow_mut().clear();
    run_sync_with_shell(&build_at(pending, 0), tmp.path(), 5, &shell);
    let deps = build_at(pending, BUILD_WAIT_MAX_MINS);
    let (_, _, stderr) = run_sync_with_shell(&deps, tmp.path(), 5, &deps.shell);
    assert!(stderr.join("\n").contains("running without the update leg"));
    assert_eq!(*ran.borrow(), vec!["git pull && fno restart".to_string()]);
}

#[test]
fn wrong_repo_refuses_and_never_shells() {
    let tmp = tempfile::tempdir().unwrap();
    write_cfg(tmp.path(), CFG_BODY);
    let (shell, ran) = spy_shell(0);
    let deps = sync_deps(
        view_row(
            "MERGED",
            SHA,
            &["cli/x.py"],
            "https://github.com/other/repo/pull/5",
        ),
        shell,
        Rc::new(|_| json!({})),
    );
    let (exit, _, stderr) = run_sync_with_shell(&deps, tmp.path(), 5, &deps.shell);
    assert_eq!(exit, 0);
    assert!(!*ran.borrow());
    assert!(stderr
        .join("\n")
        .contains("refusing to sync the wrong repo"));
}

#[test]
fn unset_sync_command_names_the_config_key() {
    let tmp = tempfile::tempdir().unwrap();
    write_cfg(tmp.path(), "[post_merge]\nsync_command = ''\n");
    let (shell, ran) = spy_shell(0);
    let deps = sync_deps(
        view_row("MERGED", SHA, &["cli/x.py"], PR_URL),
        shell,
        Rc::new(|_| json!({})),
    );
    let (exit, stdout, _) = run_sync_with_shell(&deps, tmp.path(), 5, &deps.shell);
    assert_eq!(exit, 0);
    assert!(!*ran.borrow());
    assert!(
        stdout.join("\n").contains("post_merge.sync_command"),
        "{stdout:?}"
    );
}

#[test]
fn held_lease_skips_without_shelling() {
    let tmp = tempfile::tempdir().unwrap();
    write_cfg(tmp.path(), CFG_BODY);
    let (shell, ran) = spy_shell(0);
    let deps = sync_deps(
        view_row("MERGED", SHA, &["cli/x.py"], PR_URL),
        shell,
        Rc::new(|_| json!({})),
    );
    // A live other holder (our pid proves live).
    let opts = crate::claims::AcquireOpts {
        host: None,
        pid: Some(std::process::id()),
        pid_unavailable: false,
        ttl_ms: Some(600_000),
        reason: Some("test".into()),
        metadata: None,
        pid_provenance: Some(crate::claims::HOLDER_PROCESS.to_string()),
        identity: None,
        root: Some(tmp.path().to_path_buf()),
        events_dir: None,
    };
    assert!(matches!(
        crate::claims::acquire(FLIGHT_KEY, "someone-else", opts),
        crate::claims::AcquireOutcome::Acquired(_)
    ));
    let (exit, stdout, _) = run_sync_with_shell(&deps, tmp.path(), 5, &deps.shell);
    assert_eq!(exit, 0);
    assert!(!*ran.borrow());
    let line = stdout.join("\n");
    assert!(line.contains("in progress elsewhere"), "{line}");
    assert!(line.contains("held by someone-else"));
    // The burst contract's dirty mark: the loser leaves its merge SHA for
    // the winner's end-of-run re-pull.
    assert!(pending_dir(tmp.path()).join(SHA).exists());
    crate::claims::release(FLIGHT_KEY, "someone-else", Some(tmp.path()), None).unwrap();
}

#[test]
fn burst_winner_re_pulls_pending_once_and_ends_at_the_newer_head() {
    // The node's burst contract: two merges seconds apart -> ONE chain
    // runs (one update, one restart), the loser marks pending, the
    // winner re-pulls once at the end, HEAD lands at the newer merge.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var_os("FNO_CLAIMS_ROOT");
    let claims_root = tempfile::TempDir::new().unwrap();
    std::env::set_var("FNO_CLAIMS_ROOT", claims_root.path());

    let tmp = tempfile::tempdir().unwrap();
    write_cfg(tmp.path(), CFG_BODY);
    let chain_runs = Rc::new(RefCell::new(0u32));
    let flag = Rc::clone(&chain_runs);
    let shell: ShellRun = Rc::new(move |_c, _d| {
        *flag.borrow_mut() += 1;
        ShellOutcome {
            code: 0,
            stdout: "ok".to_string(),
            stderr: String::new(),
            timed_out: false,
        }
    });
    // The pull stub runs once successfully, then fails, so one test
    // covers both drain outcomes: success clears + receipts, failure
    // keeps the marks for the next sweep.
    let pulls = Rc::new(RefCell::new((0u32, true)));
    let pflag = Rc::clone(&pulls);
    let newer = "1111111111111111111111111111111111111111";
    let git_pull: GitPull = Rc::new(move |_| {
        let (count, ok) = *pflag.borrow();
        *pflag.borrow_mut() = (count + 1, ok);
        if ok {
            Ok(newer.to_string())
        } else {
            Err("exit 1: merge conflict".to_string())
        }
    });
    let mut deps = sync_deps(
        view_row("MERGED", SHA, &["cli/x.py"], PR_URL),
        shell,
        Rc::new(|_| json!({})),
    );
    deps.git_pull = git_pull;

    // Phase 1: merge B lands mid-chain; the winner drains it.
    write_pending(tmp.path(), newer, &mut Vec::new());
    let (exit, stdout, _) = run_sync_with_shell(&deps, tmp.path(), 5, &deps.shell);
    assert_eq!(exit, 0);
    assert_eq!(*chain_runs.borrow(), 1, "one chain, not a second");
    assert_eq!(*pulls.borrow(), (1, true));
    assert!(!pending_dir(tmp.path()).join(newer).exists());
    let line = stdout.join("\n");
    assert!(
        line.contains(&format!(
            "re-pulled 1 pending merge(s), head {}",
            &newer[..12]
        )),
        "{line}"
    );
    let receipt = std::fs::read_to_string(
        tmp.path()
            .join(".fno")
            .join("post-merge-sync-receipt.jsonl"),
    )
    .unwrap();
    let row: Value = serde_json::from_str(receipt.trim()).unwrap();
    assert_eq!(row["exit"], 0);
    assert_eq!(row["re_pulled"], 1);
    assert_eq!(row["pr"], 5);
    // The priority lane this run took must be released: no live hold on
    // this run's own checkout. Sibling tests run in parallel without the
    // env lock and their production acquire resolves the same root, so a
    // foreign record mid-flight is a sibling's transient state, not a
    // leak from this run.
    let own_holder = format!("worktree:{}", tmp.path().display());
    let (state, rec) =
        crate::claims::status(crate::test_run::PRIORITY_KEY, Some(claims_root.path()));
    let own_hold_left = matches!(
        state,
        crate::claims::ClaimState::Live | crate::claims::ClaimState::Suspect
    ) && matches!(&rec, Some(record) if record.holder == own_holder);
    assert!(
        !own_hold_left,
        "priority lane hold left behind: {state:?} {rec:?}"
    );

    // Phase 2: a failing pull keeps the marks for the next sweep.
    pulls.borrow_mut().1 = false;
    // Phase 1 marked this PR synced; drop the marker so phase 2 re-runs.
    let _ = std::fs::remove_file(synced_marker(tmp.path(), SHA));
    write_pending(tmp.path(), newer, &mut Vec::new());
    let (exit, _stdout, stderr) = run_sync_with_shell(&deps, tmp.path(), 5, &deps.shell);
    assert_eq!(exit, 0);
    assert_eq!(*chain_runs.borrow(), 2, "each sync runs its own chain once");
    assert!(pending_dir(tmp.path()).join(newer).exists(), "kept");
    assert!(stderr.join("\n").contains("re-pull failed"));
    match previous {
        Some(v) => std::env::set_var("FNO_CLAIMS_ROOT", v),
        None => std::env::remove_var("FNO_CLAIMS_ROOT"),
    }
}

#[test]
fn divergence_refusal_exits_one() {
    let tmp = tempfile::tempdir().unwrap();
    write_cfg(tmp.path(), CFG_BODY);
    let (shell, ran) = spy_shell(0);
    let deps = sync_deps(
        view_row("MERGED", SHA, &["cli/x.py"], PR_URL),
        shell,
        Rc::new(|_| json!({"refusal": "post-merge sync: canonical checkout is dirty"})),
    );
    let (exit, _, stderr) = run_sync_with_shell(&deps, tmp.path(), 5, &deps.shell);
    assert_eq!(exit, 1);
    assert!(!*ran.borrow());
    assert!(stderr.join("\n").contains("canonical checkout is dirty"));
}

#[test]
fn shell_failure_receipt_surfaces_command_and_output() {
    let tmp = tempfile::tempdir().unwrap();
    write_cfg(tmp.path(), CFG_BODY);
    let (shell, ran) = spy_shell(3);
    let deps = sync_deps(
        view_row("MERGED", SHA, &["cli/x.py"], PR_URL),
        shell,
        Rc::new(|_| json!({})),
    );
    let (exit, _, stderr) = run_sync_with_shell(&deps, tmp.path(), 5, &deps.shell);
    assert_eq!(exit, 3);
    assert!(*ran.borrow());
    assert!(!synced_marker(tmp.path(), SHA).exists());
    let lines = stderr.join("\n");
    assert!(lines.contains("post-merge sync: failed (exit 3); marker withheld, will retry"));
    assert!(lines.contains("  command: echo hi"));
    assert!(lines.contains("  stderr: boom"));
}

// -- catch-up -----------------------------------------------------------

fn catchup_deps(list: ListStub, shell: ShellRun, check: Check) -> Deps {
    catchup_deps_with_view(
        list,
        view_row("MERGED", SHA, &["cli/x.py"], PR_URL),
        shell,
        check,
    )
}

#[test]
fn catchup_synced_stamps_two_older_merges() {
    let tmp = tempfile::tempdir().unwrap();
    write_cfg(tmp.path(), CFG_BODY);
    let (shell, ran) = spy_shell(0);
    // markerless: #7 (1h ago), #6 (2h ago), #5 (3h ago) - all in window.
    let rows = list_rows(&[
        (7, &iso_at_hours_before(1), SHA),
        (
            6,
            &iso_at_hours_before(2),
            "1111111111111111111111111111111111111111",
        ),
        (
            5,
            &iso_at_hours_before(3),
            "2222222222222222222222222222222222222222",
        ),
    ]);
    let deps = catchup_deps(ListStub::Rows(rows), shell, Rc::new(|_| json!({})));
    let out = run_catchup(&deps, tmp.path());
    assert_eq!(out.outcome, "synced");
    assert_eq!(out.pr_number, Some(7));
    assert_eq!(out.swept, 2);
    assert!(*ran.borrow());
    for sha in [
        SHA,
        "1111111111111111111111111111111111111111",
        "2222222222222222222222222222222222222222",
    ] {
        assert!(synced_marker(tmp.path(), sha).exists(), "{sha}");
    }
}

/// A failed catch-up sync names the wrapped sync's own stderr line in
/// `detail`, never a bare "exit N".
#[test]
fn catchup_failure_detail_names_the_sync_stderr_line() {
    let tmp = tempfile::tempdir().unwrap();
    write_cfg(tmp.path(), CFG_BODY);
    let shell: ShellRun = Rc::new(|_c, _d| ShellOutcome {
        code: 1,
        stdout: String::new(),
        stderr: "fatal: could not read from remote repository".to_string(),
        timed_out: false,
    });
    let rows = list_rows(&[(7, &iso_at_hours_before(1), SHA)]);
    let deps = catchup_deps(ListStub::Rows(rows), shell, Rc::new(|_| json!({})));
    let out = run_catchup(&deps, tmp.path());
    assert_eq!(out.outcome, "failed");
    // The wrapped sync labels its captured line, and the detail keeps the
    // label so the cause stays traceable to its source.
    assert_eq!(
        out.detail,
        "exit 1: stderr: fatal: could not read from remote repository"
    );
    // The summary line still trails the captured output.
    let stderr = out.stderr.join("\n");
    assert!(
        stderr.contains("post-merge sync catch-up: sync of PR #7 failed (exit 1)"),
        "{stderr}"
    );
}

/// Like [`catchup_deps`] but the view row is decoupled from the list.
fn catchup_deps_with_view(list: ListStub, view: String, shell: ShellRun, check: Check) -> Deps {
    deps_with(gh_stub(view, list), shell, check, Rc::new(fixed_now))
}

// -- staleness ----------------------------------------------------------

#[test]
fn staleness_stale_names_the_oldest_overdue_merge() {
    let tmp = tempfile::tempdir().unwrap();
    write_cfg(tmp.path(), CFG_BODY);
    // 30h and 25h old, both past the 24h threshold; a third one fresh.
    let rows = list_rows(&[
        (
            8,
            &iso_at_hours_before(5),
            "8888888888888888888888888888888888888888",
        ),
        (7, &iso_at_hours_before(25), SHA),
        (
            6,
            &iso_at_hours_before(30),
            "6666666666666666666666666666666666666666",
        ),
    ]);
    let deps = catchup_deps(ListStub::Rows(rows), ok_shell(), Rc::new(|_| json!({})));
    let st = compute_staleness(&deps, tmp.path(), false);
    assert_eq!(st.state, "stale");
    assert_eq!(st.behind, None);
    assert!(
        st.detail.starts_with("PR #6 merged 30h ago, never synced"),
        "{}",
        st.detail
    );
    assert!(st.detail.contains("(+1 more)"));
    // Newest-first ordering: #8, #7, #6.
    assert_eq!(st.markerless.len(), 3);
    assert_eq!(st.markerless[0].number, 8);
    assert_eq!(st.markerless[2].number, 6);
}

// -- real shell runner (a detached child must not wedge the parent) -----

#[test]
fn real_shell_returns_while_a_detached_child_holds_the_capture_files() {
    let tmp = tempfile::tempdir().unwrap();
    let started = std::time::Instant::now();
    let out = real_shell("sleep 5 & disown; echo ok", tmp.path());
    let elapsed = started.elapsed();
    assert_eq!(out.code, 0);
    assert!(out.stdout.contains("ok"));
    assert!(
        elapsed < std::time::Duration::from_secs(3),
        "elapsed {elapsed:?}"
    );
}

#[test]
fn pull_crates_rev_reads_the_upstream_head_not_the_merge() {
    let tmp = tempfile::tempdir().unwrap();
    let git = |dir: &Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let origin = tmp.path().join("origin");
    std::fs::create_dir_all(origin.join("crates")).unwrap();
    git(&origin, &["init", "-q", "-b", "main"]);
    let commit = |msg: &str| {
        std::fs::write(origin.join("crates").join("f"), msg).unwrap();
        git(&origin, &["add", "."]);
        git(&origin, &["commit", "-q", "-m", msg]);
        git(&origin, &["rev-parse", "HEAD"])
    };
    let merged = commit("merge one");
    let canonical = tmp.path().join("canonical");
    git(
        tmp.path(),
        &["clone", "-q", origin.to_str().unwrap(), "canonical"],
    );
    // A later burst merge whose build superseded the cancelled one.
    let newest = commit("merge two");
    git(&canonical, &["fetch", "-q", "origin"]);
    assert_eq!(pull_crates_rev(&canonical, &merged), Some(newest));

    // No upstream: the merge sha answers.
    git(&canonical, &["branch", "--unset-upstream"]);
    assert_eq!(pull_crates_rev(&canonical, &merged), Some(merged));
}
