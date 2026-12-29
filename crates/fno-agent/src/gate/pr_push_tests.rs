// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;
use crate::gate::pr_rebase::phase_a;
use crate::gate::pr_rebase::tests::{git as run_git, git_exe, init_repo_with_origin, str_field};
use crate::write_exec_stub as write_exec;
use std::process::Command;

#[test]
fn guarded_push_refuses_a_protected_branch_and_runs_no_push() {
    let dir = tempfile::tempdir().unwrap();
    let body = "#!/bin/sh\nD=\"$(dirname \"$0\")\"\necho \"git $*\" >> \"$D/git.log\"\ncase \"$1 $2\" in\n  \"branch --show-current\") echo main; exit 0 ;;\nesac\necho pushed\nexit 0\n";
    let git = write_exec(dir.path(), "git", body);
    let ctx = PushCtx {
        git_bin: git.to_string_lossy().into_owned(),
        gh_bin: "gh".to_string(),
        fno_bin: "fno".to_string(),
        cwd: dir.path().to_path_buf(),
        stamps_dir: dir.path().to_path_buf(),
        force: true,
        lease: None,
        remote_branch: None,
        source: None,
        unattended: false,
    };
    let failed = match guarded_push(&ctx, "") {
        PushOutcome::PushFailed(msg) => msg,
        PushOutcome::Pushed { .. } => panic!("a protected branch pushed"),
        PushOutcome::InFlight { .. } => panic!("in-flight before the guard"),
        PushOutcome::Unreadable(msg) => panic!("unreadable: {msg}"),
    };
    assert!(failed.contains("protected branch 'main'"), "{failed}");
    let log = std::fs::read_to_string(dir.path().join("git.log")).unwrap();
    assert!(!log.contains(" push"), "no git push ran: {log}");

    // The same contract holds one leg earlier, at the run_push guard: an
    // unread branch or tree is a read error (exit 4), never a pushable
    // state. No fetch or push runs past it.
    let unread: [(&str, &str, bool); 3] = [
        // The branch read itself fails, so the protected-branch check has
        // no name to check.
        (
            "branch-read-fails",
            "#!/bin/sh\nD=\"$(dirname \"$0\")\"\necho \"git $*\" >> \"$D/git.log\"\ncase \"$1 $2\" in\n  \"branch --show-current\") echo 'fatal: bad object HEAD' >&2; exit 128 ;;\nesac\nexit 0\n",
            false,
        ),
        // A read that exits 0 and prints no name (a detached HEAD) is the
        // same read error: no name is never a pushable branch.
        (
            "branch-read-empty",
            "#!/bin/sh\nD=\"$(dirname \"$0\")\"\necho \"git $*\" >> \"$D/git.log\"\nif [ \"$1 $2\" = \"branch --show-current\" ]; then exit 0; fi\nexit 0\n",
            false,
        ),
        // The branch read answers (non-protected); the status read fails,
        // so the tree's state is unknown.
        (
            "status-read-fails",
            "#!/bin/sh\nD=\"$(dirname \"$0\")\"\necho \"git $*\" >> \"$D/git.log\"\ncase \"$1 $2\" in\n  \"branch --show-current\") echo feat; exit 0 ;;\n  \"status --porcelain\") echo 'fatal: bad object HEAD' >&2; exit 128 ;;\nesac\nexit 0\n",
            true,
        ),
    ];
    for (name, body, status_ran) in unread {
        let case_dir = tempfile::tempdir().unwrap();
        let stub = write_exec(case_dir.path(), "git", body);
        let argv = [
            "--cwd",
            case_dir.path().to_str().unwrap(),
            "--git-bin",
            stub.to_str().unwrap(),
            "--no-preflight",
            "--stamps-dir",
            case_dir.path().join("stamps").to_str().unwrap(),
        ]
        .map(str::to_string);
        assert_eq!(run_push(&argv), 4, "{name}");
        let case_log = std::fs::read_to_string(case_dir.path().join("git.log")).unwrap();
        assert!(
            case_log.contains("branch --show-current"),
            "{name}: the guard read the branch: {case_log}"
        );
        assert_eq!(
            case_log.contains("status --porcelain"),
            status_ran,
            "{name}: {case_log}"
        );
        assert!(
            !case_log.contains(" fetch"),
            "{name}: stopped before the fetch leg: {case_log}"
        );
        assert!(
            !case_log.contains(" push"),
            "{name}: nothing pushed: {case_log}"
        );
    }

    // phase_a owes the same stop: a failed or empty read names the read
    // error and starts no rebase.
    let _path = crate::path_test_guard();
    let phase_dir = tempfile::tempdir().unwrap();
    let work = init_repo_with_origin(phase_dir.path());
    run_git(&work, &["checkout", "-b", "feat"]);
    let real = git_exe();
    let phase_cases: [(&str, String, i32, &str, &str); 3] = [
        (
            "phase-status-fails",
            format!("#!/bin/sh\nREAL=\"{real}\"\nif [ \"$1\" = \"status\" ]; then echo 'fatal: bad object HEAD' >&2; exit 128; fi\nexec \"$REAL\" \"$@\"\n"),
            2,
            "status_read_failed",
            "git status failed",
        ),
        (
            "phase-branchread-fails",
            format!("#!/bin/sh\nREAL=\"{real}\"\nif [ \"$1\" = \"branch\" ]; then echo 'fatal: bad object HEAD' >&2; exit 128; fi\nexec \"$REAL\" \"$@\"\n"),
            3,
            "refused",
            "git branch read failed",
        ),
        (
            "phase-branchread-empty",
            format!("#!/bin/sh\nREAL=\"{real}\"\nif [ \"$1\" = \"branch\" ]; then exit 0; fi\nexec \"$REAL\" \"$@\"\n"),
            3,
            "refused",
            "git branch read failed",
        ),
    ];
    for (name, body, want_rc, want_status, want_reason) in phase_cases {
        let stub = write_exec(phase_dir.path(), name, &body);
        let (rc, v) = phase_a("origin/main", &work, stub.to_str().unwrap());
        assert_eq!(rc, want_rc, "{name}");
        assert_eq!(str_field(&v, "status"), want_status, "{name}");
        assert!(
            str_field(&v, "reason").contains(want_reason),
            "{name}: {}",
            str_field(&v, "reason")
        );
        assert!(
            !work.join(".git/rebase-merge").exists(),
            "{name}: no rebase started"
        );
    }

    // A renamed branch pushes to the open PR head, not the stale upstream.
    // Local `feat-new` tracks `feat-old`; the open PR's head decides the
    // target. Neither head open: refuse.
    let cases: [(Vec<&str>, Option<&str>); 3] = [
        (vec!["feat-new"], Some("feat-new")),
        (vec!["feat-old"], Some("feat-old")),
        (vec![], None),
    ];
    for (heads, want) in cases {
        let repo = tempfile::tempdir().unwrap();
        renamed_checkout(repo.path(), "feat-old", "feat-new");
        let gh = open_prs_gh(repo.path(), &heads);
        let gh = gh.to_str().unwrap();
        let got = push_target("git", gh, repo.path(), "feat-new", Some("main"));
        match (want, got) {
            (Some(target), Ok(pushed)) => assert_eq!(pushed, target),
            (None, Err((code, _))) => assert_eq!(code, 3),
            (want, got) => panic!("heads {heads:?}: want {want:?}, got {got:?}"),
        }
    }
}

/// A tag named like a protected branch skews `rev-parse --abbrev-ref`
/// (git answers `heads/main` to dodge the tag), so both guards read
/// `branch --show-current`. With the tag planted on a real main checkout,
/// each guard still refuses, and the refusal quotes `main`.
#[test]
fn a_tag_named_main_on_branch_main_still_refuses_push_and_rebase() {
    let _path = crate::path_test_guard();
    // Rebase leg: the tag sits on the checked-out main.
    let tmp = tempfile::tempdir().unwrap();
    let work = init_repo_with_origin(tmp.path());
    let real = git_exe();
    run_git(&work, &["tag", "main"]);
    let (rc, v) = phase_a("origin/main", &work, &real);
    assert_eq!(rc, 3);
    assert_eq!(str_field(&v, "status"), "refused");
    assert!(
        str_field(&v, "reason").contains("on protected branch 'main'"),
        "{}",
        str_field(&v, "reason")
    );
    assert!(
        !work.join(".git/rebase-merge").exists(),
        "no rebase started"
    );

    // Push leg: the same-shaped repo refuses before anything pushes.
    let dir = tempfile::tempdir().unwrap();
    let repo = init_repo_with_origin(dir.path());
    run_git(&repo, &["tag", "main"]);
    let ctx = PushCtx {
        git_bin: real,
        gh_bin: "gh".to_string(),
        fno_bin: "fno".to_string(),
        cwd: repo,
        stamps_dir: dir.path().to_path_buf(),
        force: true,
        lease: None,
        remote_branch: None,
        source: None,
        unattended: false,
    };
    let failed = match guarded_push(&ctx, "") {
        PushOutcome::PushFailed(msg) => msg,
        PushOutcome::Pushed { .. } => panic!("the tagged main pushed"),
        PushOutcome::InFlight { .. } => panic!("in-flight before the guard"),
        PushOutcome::Unreadable(msg) => panic!("unreadable: {msg}"),
    };
    assert!(failed.contains("protected branch 'main'"), "{failed}");
}

#[test]
fn guarded_push_answers_unreadable_when_the_branch_read_fails_or_names_nothing() {
    // guarded_push's protected-branch check needs a name; a read that
    // fails, or answers none, must refuse at that boundary the way the
    // other reads do, never hand the guard an empty pushable name.
    let cases: [(&str, &str, &str); 3] = [
        (
            "branch-read-fails",
            "#!/bin/sh\nD=\"$(dirname \"$0\")\"\necho \"git $*\" >> \"$D/git.log\"\ncase \"$1 $2\" in\n  \"branch --show-current\") echo 'fatal: bad object HEAD' >&2; exit 128 ;;\nesac\nexit 0\n",
            "git branch read failed (fatal: bad object HEAD)",
        ),
        (
            "branch-read-silent-fails",
            "#!/bin/sh\nD=\"$(dirname \"$0\")\"\necho \"git $*\" >> \"$D/git.log\"\ncase \"$1 $2\" in\n  \"branch --show-current\") exit 128 ;;\nesac\nexit 0\n",
            "git branch read failed (git branch exited nonzero)",
        ),
        (
            "branch-read-empty",
            "#!/bin/sh\nD=\"$(dirname \"$0\")\"\necho \"git $*\" >> \"$D/git.log\"\nif [ \"$1 $2\" = \"branch --show-current\" ]; then exit 0; fi\nexit 0\n",
            "git branch read failed (empty branch name)",
        ),
    ];
    for (name, body, want_msg) in cases {
        let dir = tempfile::tempdir().unwrap();
        let git = write_exec(dir.path(), "git", body);
        let ctx = PushCtx {
            git_bin: git.to_string_lossy().into_owned(),
            gh_bin: "gh".to_string(),
            fno_bin: "fno".to_string(),
            cwd: dir.path().to_path_buf(),
            stamps_dir: dir.path().to_path_buf(),
            force: true,
            lease: None,
            remote_branch: None,
            source: None,
            unattended: false,
        };
        let msg = match guarded_push(&ctx, "") {
            PushOutcome::Unreadable(msg) => msg,
            PushOutcome::Pushed { .. } => panic!("{name}: an unread branch pushed"),
            PushOutcome::InFlight { .. } => panic!("{name}: in-flight before the guard"),
            PushOutcome::PushFailed(msg) => panic!("{name}: push-failed: {msg}"),
        };
        assert_eq!(msg, want_msg, "{name}");
        let log = std::fs::read_to_string(dir.path().join("git.log")).unwrap();
        assert!(log.contains("branch --show-current"), "{name}: {log}");
        assert!(!log.contains(" push"), "{name}: nothing pushed: {log}");
    }
}

/// A fake gh: green rust-ci check runs, an empty status read, a failed
/// cli-ci run with no check-run link, and a jobs read answering zero.
/// A `fail-runs` flag file makes the runs listing exit non-zero.
fn stub_gh(dir: &std::path::Path) -> PathBuf {
    write_exec(
        dir,
        "gh",
        r#"#!/bin/sh
D="$(dirname "$0")"
for a in "$@"; do case "$a" in
  */actions/runs/*/cancel)
    echo "$a" >> "$D/cancelled.log"
    echo '{}'
    exit 0 ;;
  */check-runs/*/annotations)
    if [ -f "$D/fail-timeout-annotations" ]; then
      echo "gh: annotation read failed" >&2
      exit 1
    fi
    echo '[{"annotation_level":"failure","message":"The job has exceeded the maximum execution time of 35m0s"}]'
    exit 0 ;;
  */check-runs)
    if [ -f "$D/timeout-run" ]; then
      echo '{"check_runs":[{"id":123,"name":"stress","status":"completed","conclusion":"cancelled","output":{"annotations_count":1},"started_at":"2026-09-19T06:00:00Z","completed_at":"2026-09-19T06:40:00Z","html_url":"https://github.com/o/r/actions/runs/123/job/456","check_suite":{"id":88}}]}'
      exit 0
    fi
    if [ -f "$D/cancel-run" ]; then
      echo '{"check_runs":[{"id":124,"name":"cancelled","status":"completed","conclusion":"cancelled","output":{"annotations_count":0},"started_at":"2026-09-19T06:00:00Z","completed_at":"2026-09-19T06:10:00Z","html_url":"https://github.com/o/r/actions/runs/124/job/457","check_suite":{"id":89}}]}'
      exit 0
    fi
    if [ -f "$D/dispatch-red" ]; then
      echo '{"check_runs":[{"id":401,"name":"node-closure","status":"completed","conclusion":"failure","output":{"annotations_count":0},"started_at":"2026-12-27T10:00:00Z","completed_at":"2026-12-27T10:05:00Z","html_url":"https://github.com/o/r/actions/runs/301/job/1","check_suite":{"id":11}},{"id":402,"name":"rust-ci","status":"in_progress","conclusion":null,"started_at":"2026-12-27T10:01:00Z","completed_at":null,"html_url":"https://github.com/o/r/actions/runs/302/job/2","check_suite":{"id":12}},{"id":403,"name":"release build","status":"in_progress","conclusion":null,"started_at":"2026-12-27T10:02:00Z","completed_at":null,"html_url":"https://github.com/o/r/actions/runs/303/job/3","check_suite":{"id":13}}]}'
      exit 0
    fi
    if [ -f "$D/hold-red" ]; then
      echo '{"check_runs":[{"id":310,"name":"channel (fno-sh-fresh)","status":"completed","conclusion":"failure","output":{"annotations_count":0},"started_at":"2026-11-08T10:00:00Z","completed_at":"2026-11-08T10:05:00Z","html_url":"https://github.com/o/r/actions/runs/310/job/3","check_suite":{"id":21}},{"id":311,"name":"rust-ci","status":"in_progress","conclusion":null,"started_at":"2026-11-08T10:01:00Z","completed_at":null,"html_url":"https://github.com/o/r/actions/runs/311/job/4","check_suite":{"id":22}}]}'
      exit 0
    fi
    if [ -f "$D/new-run" ]; then
      echo '{"check_runs":[{"id":201,"name":"node-closure","status":"completed","conclusion":"failure","output":{"annotations_count":0},"started_at":"2026-10-27T20:32:33Z","completed_at":"2026-10-27T20:35:23Z","html_url":"https://github.com/o/r/actions/runs/301/job/1","check_suite":{"id":11}},{"id":202,"name":"node-closure","status":"in_progress","conclusion":null,"started_at":"2026-10-27T20:37:16Z","completed_at":null,"html_url":"https://github.com/o/r/actions/runs/302/job/2","check_suite":{"id":12}}]}'
      exit 0
    fi
    echo '{"check_runs":[{"name":"rust-ci","status":"completed","conclusion":"success","started_at":"2026-09-19T06:00:00Z","completed_at":"2026-09-19T06:05:00Z","html_url":"https://github.com/o/r/actions/runs/35344488345/job/99","check_suite":{"id":7}}]}'
    exit 0 ;;
  */status)
    if [ -f "$D/fail-status" ]; then
      echo "gh: status read failed" >&2
      exit 1
    fi
    if [ -f "$D/gate-red" ]; then
      echo '{"statuses":[{"context":"evals/gate","state":"failure","target_url":"","created_at":"2026-11-08T10:00:00Z","updated_at":"2026-11-08T10:00:00Z"}]}'
      exit 0
    fi
    if [ -f "$D/local-pending" ]; then
      echo '{"statuses":[{"context":"evals/gate","state":"pending","target_url":"","created_at":"2026-11-04T10:00:00Z","updated_at":"2026-11-04T10:00:00Z"}]}'
      exit 0
    fi
    echo '{"statuses":[]}'
    exit 0 ;;
  *actions/runs?head_sha=*)
    if [ -f "$D/fail-runs" ]; then
      echo "gh: runs read failed" >&2
      exit 1
    fi
    if [ -f "$D/dispatch-red" ]; then
      echo '{"total_count":3,"workflow_runs":[{"id":301,"event":"pull_request","name":"guards","check_suite_id":11,"status":"completed","conclusion":"failure","created_at":"2026-12-27T10:00:00Z","run_started_at":"2026-12-27T10:00:00Z"},{"id":302,"event":"pull_request","name":"rust-ci","check_suite_id":12,"status":"in_progress","conclusion":null,"created_at":"2026-12-27T10:01:00Z","run_started_at":"2026-12-27T10:01:00Z"},{"id":303,"event":"workflow_dispatch","name":"cli-ci","check_suite_id":13,"status":"in_progress","conclusion":null,"created_at":"2026-12-27T10:02:00Z","run_started_at":"2026-12-27T10:02:00Z"}]}'
      exit 0
    fi
    if [ -f "$D/hold-red" ]; then
      echo '{"total_count":2,"workflow_runs":[{"id":310,"name":"channel","check_suite_id":21,"path":".github/workflows/install-channel.yml","status":"completed","conclusion":"failure","created_at":"2026-11-08T10:00:00Z","run_started_at":"2026-11-08T10:00:00Z"},{"id":311,"name":"rust-ci","check_suite_id":22,"path":".github/workflows/rust-ci.yml","status":"in_progress","conclusion":null,"created_at":"2026-11-08T10:01:00Z","run_started_at":"2026-11-08T10:01:00Z"}]}'
      exit 0
    fi
    if [ -f "$D/new-run" ]; then
      echo '{"total_count":2,"workflow_runs":[{"id":301,"name":"guards","check_suite_id":11,"path":".github/workflows/guards.yml","status":"completed","conclusion":"failure","created_at":"2026-10-27T20:25:56Z","run_started_at":"2026-10-27T20:25:56Z"},{"id":302,"name":"guards","check_suite_id":12,"path":".github/workflows/guards.yml","status":"in_progress","conclusion":null,"created_at":"2026-10-27T20:37:15Z","run_started_at":"2026-10-27T20:37:15Z"}]}'
      exit 0
    fi
    echo '{"total_count":1,"workflow_runs":[{"id":35366958901,"path":".github/workflows/cli-ci.yml","status":"completed","conclusion":"failure","created_at":"2026-09-19T07:00:00Z","html_url":"https://github.com/o/r/actions/runs/35366958901"}]}'
    exit 0 ;;
  *jobs?per_page=1)
    echo '{"total_count":0}'
    exit 0 ;;
esac; done
echo '{"check_runs":[]}'
exit 1
"#,
    )
}

fn flight_ctx(gh: &Path, dir: &std::path::Path) -> PushCtx {
    PushCtx {
        git_bin: "git".to_string(),
        gh_bin: gh.to_string_lossy().into_owned(),
        fno_bin: "fno".to_string(),
        cwd: dir.to_path_buf(),
        stamps_dir: dir.to_path_buf(),
        force: false,
        lease: None,
        remote_branch: None,
        source: None,
        unattended: false,
    }
}

/// A red evals/gate status beside a live run is an eval fact, never a CI
/// red: the gate row arms no red-cancel, so a push leaves the live run
/// in flight (PR 4691: five healthy runs cancelled over an evals infra
/// error that named no cohort).
#[test]
fn an_evals_gate_red_arms_no_push_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let gh = stub_gh(dir.path());
    std::fs::write(dir.path().join("gate-red"), b"").unwrap();
    std::fs::write(dir.path().join("new-run"), b"").unwrap();
    let flight = in_flight(&flight_ctx(&gh, dir.path()), "feature/x", "abc123")
        .unwrap()
        .expect("a live run is in flight");
    assert!(!flight.red, "the evals gate red armed a cancel: {flight:?}");
    assert_eq!(flight.runs, vec![302]);
    // The channel (fno-sh-fresh) stub, renamed to the ci-required aggregate:
    // an old summary red beside a live run arms no cancel either.
    std::fs::remove_file(dir.path().join("new-run")).unwrap();
    std::fs::write(dir.path().join("hold-red"), b"").unwrap();
    let stub = std::fs::read_to_string(&gh).unwrap();
    for (name, red) in [("ci-required", false), ("node-closure", true)] {
        let gh = write_exec(
            dir.path(),
            "gh",
            &stub.replace("channel (fno-sh-fresh)", name),
        );
        let flight = in_flight(&flight_ctx(&gh, dir.path()), "feature/x", "abc123")
            .unwrap()
            .expect("a live run is in flight");
        assert_eq!(flight.red, red, "{name}: {flight:?}");
    }
}

/// A run a person started by hand (`workflow_dispatch`) on a red head is no
/// part of the PR's verdict: the push arm and the wait's cancel both spare it
/// and still cancel the superseded `pull_request` run.
#[test]
fn a_red_cancel_spares_a_hand_started_run_on_both_arms() {
    let dir = tempfile::tempdir().unwrap();
    let gh = stub_gh(dir.path());
    std::fs::write(dir.path().join("dispatch-red"), b"").unwrap();
    let flight = in_flight(&flight_ctx(&gh, dir.path()), "feature/x", "abc123")
        .unwrap()
        .expect("live runs are in flight");
    assert!(flight.red, "{flight:?}");
    assert_eq!(flight.runs, vec![302], "the push arm must spare run 303");

    let lines = crate::pr_status::wait::cancel_in_flight(
        gh.to_str().unwrap(),
        dir.path(),
        4254,
        "abc123",
        None,
    )
    .expect("the red head cancels");
    let said = lines.join("\n");
    assert!(said.contains("run 302"), "{said}");
    assert!(!said.contains("303"), "{said}");
    let posted = std::fs::read_to_string(dir.path().join("cancelled.log")).unwrap();
    assert!(posted.contains("/runs/302/cancel"), "{posted}");
    assert!(
        !posted.contains("303"),
        "the wait arm cancelled run 303: {posted}"
    );
}

/// A finished run's annotations never change, so the second pass must not ask
/// GitHub again. The stub fails that read once the answer should be kept.
#[test]
fn a_cancelled_runs_timeout_is_read_once_and_a_failed_read_is_not_kept() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    // The repo name keeps the kept answer apart when tests share a state root.
    let name = repo.file_name().unwrap().to_string_lossy();
    let url = format!("https://github.com/o/{name}.git");
    for args in [vec!["init", "-q"], vec!["remote", "add", "origin", &url]] {
        let git = Command::new("git").args(&args).current_dir(repo).output();
        assert!(git.unwrap().status.success(), "git {args:?}");
    }
    std::fs::create_dir(repo.join(".fno")).unwrap();
    let state = format!("state_dir = {:?}\n", repo.join("state"));
    std::fs::write(repo.join(".fno/config.toml"), state).unwrap();
    let gh = stub_gh(repo);
    std::fs::write(repo.join("timeout-run"), b"").unwrap();
    let broken = repo.join("fail-timeout-annotations");
    let bucket = || {
        let rows = read_checks_rows(gh.to_str().unwrap(), repo, "abc123").unwrap();
        let named = |row: &&Value| row.pointer("/name") == Some(&"stress".into());
        let row = rows.iter().find(named).unwrap();
        row.pointer("/bucket").cloned().unwrap()
    };

    std::fs::write(&broken, b"").unwrap();
    assert_ne!(bucket(), "fail", "the read failed, so no timeout is known");
    std::fs::remove_file(&broken).unwrap();
    assert_eq!(bucket(), "fail", "the failed read was not kept");
    std::fs::write(&broken, b"").unwrap();
    assert_eq!(bucket(), "fail", "the found timeout was kept");
}

/// A work repo off a pushed bare origin: base commit on main carrying
/// one test, then the feature branch. `base_body`/`feat_body` write
/// lib.rs at each commit so one fixture serves refuse and allow.
fn push_repo(dir: &std::path::Path, base_body: &str, feat_body: &str) -> (String, String) {
    let origin = dir.join("origin.git");
    let work = dir.join("work");
    std::fs::create_dir(&origin).unwrap();
    let o = Command::new("git")
        .args(["init", "-q", "--bare", "-b", "main"])
        .current_dir(&origin)
        .output()
        .unwrap();
    assert!(o.status.success());
    std::fs::create_dir(&work).unwrap();
    // Empty core.hooksPath keeps the fixture hermetic: a developer's
    // global pre-push hook (protected branches) would otherwise refuse
    // the fixture's push of main to the throwaway local origin.
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "core.hooksPath="])
            .args(args)
            .current_dir(&work)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "test"]);
    git(&["remote", "add", "origin", origin.to_str().unwrap()]);
    std::fs::write(work.join("lib.rs"), base_body).unwrap();
    // Real repos ignore .fno/: the wiring rows drop a config.toml into
    // the work repo after this commit and the tree must stay clean.
    std::fs::write(work.join(".gitignore"), ".fno/\n").unwrap();
    git(&["add", "lib.rs", ".gitignore"]);
    git(&["commit", "-q", "-m", "base"]);
    git(&["push", "-q", "origin", "main"]);
    git(&["checkout", "-q", "-b", "feature/cap"]);
    std::fs::write(work.join("lib.rs"), feat_body).unwrap();
    git(&["add", "lib.rs"]);
    git(&["commit", "-q", "-m", "feat: exercise the cap"]);
    (
        origin.to_str().unwrap().to_string(),
        work.to_str().unwrap().to_string(),
    )
}

#[test]
fn the_shrink_gate_enforces_the_configured_cap_and_an_unset_knob_allows_net_new_tests() {
    // Unit rows: the OverCap message names the table and the knob, an
    // unset cap reads as no gate at all, and a Diff failure is its own
    // variant.
    let dir = tempfile::tempdir().unwrap();
    let (_origin, work) = push_repo(
        dir.path(),
        "#[test]\nfn kept_case() {}\n",
        "#[test]\nfn kept_case() {}\n#[test]\nfn fresh_case() {}\n",
    );
    let work_path = std::path::Path::new(&work);
    let err = match crate::test_delta::shrink_only_gate("git", work_path, "origin/main", Some(0)) {
        Err(crate::test_delta::ShrinkGate::OverCap(msg)) => msg,
        other => panic!("expected an over-cap refusal: {other:?}"),
    };
    assert!(err.contains("net +1 test declarations"), "{err}");
    assert!(err.contains("| Rust | 1 | 0 | 1 |"), "{err}");
    assert!(err.contains("max_net_new"), "{err}");
    // The cap knob's contract: with it unset, the same net +1 head is no
    // refusal, and the knob reads None from this config-less repo.
    assert_eq!(
        crate::test_delta::shrink_only_gate("git", work_path, "origin/main", None),
        Ok(())
    );
    assert_eq!(crate::test_delta::max_net_new(work_path), None);

    // Wiring rows: the command refuses the +1 head only when the work repo
    // sets the knob, pushes that same head when the knob is absent, and
    // pushes the flat head either way. The flat body keeps the base test
    // and adds a non-test edit, so the delta is genuinely flat.
    for (feat_body, config_body, expected) in [
        (
            "#[test]\nfn kept_case() {}\n#[test]\nfn fresh_case() {}\n",
            Some("[test]\nmax_net_new = 0\n"),
            3,
        ),
        (
            "#[test]\nfn kept_case() {}\n#[test]\nfn fresh_case() {}\n",
            None,
            0,
        ),
        (
            "#[test]\nfn kept_case() {}\n\nfn helper() {}\n",
            Some("[test]\nmax_net_new = 0\n"),
            0,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (_origin, work) = push_repo(dir.path(), "#[test]\nfn kept_case() {}\n", feat_body);
        if let Some(config_body) = config_body {
            let config_dir = std::path::Path::new(&work).join(".fno");
            std::fs::create_dir_all(&config_dir).unwrap();
            std::fs::write(config_dir.join("config.toml"), config_body).unwrap();
        }
        let argv = [
            "--cwd",
            work.as_str(),
            "--no-preflight",
            "--stamps-dir",
            dir.path().join("stamps").to_str().unwrap(),
        ]
        .map(str::to_string);
        assert_eq!(run_push(&argv), expected);
    }

    // Scoped-gate wiring: with the table present, the push of a +1 head
    // refuses even though the config knob is unset. The scoped gate is
    // the CI table read (G3 caps net adds at 0 over plan/lead/review/
    // pr_/eval paths), so a branch that adds such a test passes the
    // unscoped cap and dies only in CI without this.
    let dir = tempfile::tempdir().unwrap();
    let (_origin, work) = push_repo(
        dir.path(),
        "#[test]\nfn kept_case() {}\n",
        "#[test]\nfn kept_case() {}\n#[test]\nfn fresh_case() {}\n",
    );
    let scope_dir = std::path::Path::new(&work).join("docs/test-audit");
    std::fs::create_dir_all(&scope_dir).unwrap();
    std::fs::write(
        scope_dir.join("scopes.tsv"),
        "key\tpath_regex\texclude_regex\tmax_net\nS\tlib\\.rs\t-\t0\n",
    )
    .unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "core.hooksPath="])
            .args(args)
            .current_dir(&work)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["add", "docs"]);
    git(&["commit", "-q", "-m", "table"]);
    let argv = [
        "--cwd",
        work.as_str(),
        "--no-preflight",
        "--stamps-dir",
        dir.path().join("scoped-stamps").to_str().unwrap(),
    ]
    .map(str::to_string);
    assert_eq!(run_push(&argv), 3);
    // Paying the scope (net 0) lets the same branch push.
    std::fs::write(
        std::path::Path::new(&work).join("lib.rs"),
        "#[test]\nfn kept_case() {}\n",
    )
    .unwrap();
    git(&["add", "lib.rs"]);
    git(&["commit", "-q", "-m", "feat: pay the scope"]);
    let argv = [
        "--cwd",
        work.as_str(),
        "--no-preflight",
        "--stamps-dir",
        dir.path().join("second-scoped-stamps").to_str().unwrap(),
    ]
    .map(str::to_string);
    assert_eq!(run_push(&argv), 0);
}

/// A work repo off a bare whose default branch is `default`, with no
/// origin/HEAD anywhere: the clone is a plain init plus remote add, so the
/// resolver must ask the remote itself. The base commit carries one test;
/// `feat_body` writes lib.rs on feature/cap so one fixture serves push and
/// refuse.
fn default_branch_repo(dir: &std::path::Path, default: &str, feat_body: &str) -> (String, String) {
    let origin = dir.join("origin.git");
    let work = dir.join("work");
    std::fs::create_dir(&origin).unwrap();
    let o = Command::new("git")
        .args(["init", "-q", "--bare", "-b", default])
        .current_dir(&origin)
        .output()
        .unwrap();
    assert!(o.status.success());
    std::fs::create_dir(&work).unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "core.hooksPath="])
            .args(args)
            .current_dir(&work)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q", "-b", default]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "test"]);
    git(&["remote", "add", "origin", origin.to_str().unwrap()]);
    std::fs::write(work.join("lib.rs"), "#[test]\nfn kept_case() {}\n").unwrap();
    git(&["add", "lib.rs"]);
    git(&["commit", "-q", "-m", "base"]);
    git(&["push", "-q", "origin", default]);
    git(&["checkout", "-q", "-b", "feature/cap"]);
    std::fs::write(work.join("lib.rs"), feat_body).unwrap();
    git(&["add", "lib.rs"]);
    git(&["commit", "-q", "-m", "feat: off the default branch"]);
    (
        origin.to_str().unwrap().to_string(),
        work.to_str().unwrap().to_string(),
    )
}

/// One resolved base serves the whole push. Admit: off a master-default
/// remote with fno's own untracked files present and no .gitignore, the
/// push exits 0, which proves every range resolved (an unresolved base
/// dies at the commit-log read, exit 4) and the exclude pass hid fno's
/// files. A lying refs/remotes/origin/HEAD sits in the clone the whole
/// run: the push never consults that ref, the resolver asks the remote.
/// Withhold: a push of the default branch itself refuses whatever the
/// name, and an origin with no answer refuses with one line before any
/// range is diffed.
#[test]
fn all_base_branch_contracts_in_one_declaration() {
    let dir = tempfile::tempdir().unwrap();
    let (origin, work) = default_branch_repo(
        dir.path(),
        "master",
        "#[test]\nfn kept_case() {}\n\nfn helper() {}\n",
    );
    std::fs::create_dir_all(format!("{work}/.fno")).unwrap();
    std::fs::write(format!("{work}/.fno/state.json"), "{}\n").unwrap();
    std::fs::create_dir_all(format!("{work}/.claude/worktrees/junk")).unwrap();
    std::fs::write(format!("{work}/.claude/worktrees/junk/note.txt"), "n\n").unwrap();
    // Plant a lying origin/HEAD: the trap this work replaces read that ref
    // and answered "main" when it was unset, so on a master-default repo it
    // answered wrong before any push. The push never consults it: the
    // resolver asks the remote, answers master, and the same push exits 0.
    let lie = Command::new("git")
        .args([
            "-c",
            "core.hooksPath=",
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/heads/main",
        ])
        .current_dir(&work)
        .output()
        .unwrap();
    assert!(lie.status.success());
    let argv = [
        "--cwd",
        work.as_str(),
        "--no-preflight",
        "--stamps-dir",
        dir.path().join("stamps").to_str().unwrap(),
    ]
    .map(str::to_string);
    assert_eq!(run_push(&argv), 0);
    let branches = Command::new("git")
        .args(["-C", origin.as_str(), "branch"])
        .output()
        .unwrap();
    let remote_out = String::from_utf8_lossy(&branches.stdout).into_owned();
    assert!(
        remote_out.contains("feature/cap"),
        "the push landed on the bare remote: {remote_out}"
    );

    // Withhold: on a remote whose default is trunk, a direct trunk push is
    // the default branch itself. PROTECTED holds the four usual names; the
    // resolved answer holds every other name a remote can pick, with the
    // same refusal line. A commit sits unpushed on trunk and the exclude
    // pass hides fno's files, so only the resolved-base refusal can fire.
    let dir = tempfile::tempdir().unwrap();
    let feat_body = "#[test]\nfn kept_case() {}\n\nfn helper() {}\n";
    let (origin, work) = default_branch_repo(dir.path(), "trunk", feat_body);
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "core.hooksPath="])
            .args(args)
            .current_dir(&work)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["checkout", "-q", "trunk"]);
    std::fs::write(
        format!("{work}/lib.rs"),
        "#[test]\nfn kept_case() {}\n\nfn trunk_edit() {}\n",
    )
    .unwrap();
    git(&["add", "lib.rs"]);
    git(&["commit", "-q", "-m", "direct on the default branch"]);
    std::fs::create_dir_all(format!("{work}/.fno")).unwrap();
    std::fs::write(format!("{work}/.fno/state.json"), "{}\n").unwrap();
    let argv = [
        "--cwd",
        work.as_str(),
        "--no-preflight",
        "--stamps-dir",
        dir.path().join("trunk-stamps").to_str().unwrap(),
    ]
    .map(str::to_string);
    assert_eq!(run_push(&argv), 3);

    // Admit: a feature branch that tracks origin/trunk pushes under its own
    // name, and trunk on the remote stays where it was.
    let remote_tip = |name: &str| {
        let out = Command::new("git")
            .args(["-C", origin.as_str(), "rev-parse", "--verify", name])
            .output()
            .unwrap();
        assert!(out.status.success(), "no remote branch {name}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let trunk_before = remote_tip("trunk");
    git(&["checkout", "-q", "-b", "feature/x", "origin/trunk"]);
    git(&["commit", "-q", "--allow-empty", "-m", "feat: off trunk"]);
    assert_eq!(run_push(&argv), 0);
    remote_tip("feature/x");
    assert_eq!(remote_tip("trunk"), trunk_before);

    // Withhold: an origin with no answer refuses with one line. A repo with
    // no origin has nothing to ask; an empty remote answers no HEAD.
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |cwd: &std::path::Path, args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "core.hooksPath="])
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    git(&repo, &["config", "user.name", "test"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "a"]);
    let err = crate::gate::base_branch::resolve("git", &repo).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("could not ask origin"),
        "a repo with no origin refuses with one line: {msg}"
    );
    let bare = dir.path().join("empty.git");
    std::fs::create_dir_all(&bare).unwrap();
    let o = Command::new("git")
        .args([
            "-c",
            "core.hooksPath=",
            "init",
            "-q",
            "--bare",
            "-b",
            "main",
        ])
        .current_dir(&bare)
        .output()
        .unwrap();
    assert!(o.status.success());
    git(&repo, &["remote", "add", "origin", bare.to_str().unwrap()]);
    let err = crate::gate::base_branch::resolve("git", &repo).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("advertises no default branch"),
        "an empty remote refuses with one line: {msg}"
    );
}

/// A checkout whose branch `local` was renamed from `upstream`. Git keeps
/// the upstream config under the old name, so `@{u}` names origin/<upstream>.
/// The fixture makes that remote-tracking ref exist.
fn renamed_checkout(dir: &std::path::Path, upstream: &str, local: &str) {
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "core.hooksPath="])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q", "-b", local]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "test"]);
    git(&["commit", "-q", "--allow-empty", "-m", "base"]);
    git(&[
        "update-ref",
        &format!("refs/remotes/origin/{upstream}"),
        "HEAD",
    ]);
    git(&["config", &format!("branch.{local}.remote"), "origin"]);
    git(&[
        "config",
        &format!("branch.{local}.merge"),
        &format!("refs/heads/{upstream}"),
    ]);
    // Without a fetch refspec @{u} resolves to refs/heads/<upstream>, which
    // push_target cannot map to origin, and the fixture would test nothing.
    git(&["config", "remote.origin.url", "/nonexistent"]);
    git(&[
        "config",
        "remote.origin.fetch",
        "+refs/heads/*:refs/remotes/origin/*",
    ]);
}

/// A fake gh whose open-PR list has one row per name in `heads`.
/// `open_pr_has_head` filters each row by `head.ref`, so one list answers
/// every head probe.
fn open_prs_gh(dir: &std::path::Path, heads: &[&str]) -> PathBuf {
    let rows: Vec<String> = heads
        .iter()
        .map(|head| format!(r#"{{"head":{{"ref":"{head}"}}}}"#))
        .collect();
    write_exec(
        dir,
        "gh",
        &format!("#!/bin/sh\necho '[{}]'\n", rows.join(",")),
    )
}

#[test]
fn a_fold_merge_names_the_test_files_it_brought_in() {
    let log = "\u{1e}abc1234\n\ncrates/a/src/lib.rs\ncrates/a/src/decide_door_tests.rs\ntests/smoke/x.sh\n\u{1e}def5678\n\ncrates/a/src/lib.rs\n";
    assert_eq!(
        fold_test_files(log),
        vec![(
            "abc1234".to_string(),
            vec![
                "crates/a/src/decide_door_tests.rs".to_string(),
                "tests/smoke/x.sh".to_string()
            ]
        )]
    );
}

#[test]
fn an_inline_tests_module_over_a_main_path_include_names_the_missing_fns() {
    let main = "fn a() {}\n#[cfg(test)]\n#[path = \"a_tests.rs\"]\nmod tests;\n";
    let inline = "fn a() {}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn old() {}\n    #[test]\n    fn added() {}\n}\n";
    assert_eq!(main_tests_include(main).as_deref(), Some("a_tests.rs"));
    assert_eq!(main_tests_include(inline), None);
    assert!(has_inline_tests(inline) && !has_inline_tests(main));
    let main_tests = test_fn_names("#[test]\nfn old() {}\n");
    let missing: Vec<_> = test_fn_names(inline)
        .difference(&main_tests)
        .cloned()
        .collect();
    assert_eq!(missing, vec!["added".to_string()]);
}

/// A doc gate that outlives its bound is a slow machine, not a red: the push
/// skips it and CI runs the script. A gate that exits non-zero inside the
/// bound still refuses.
#[test]
fn a_doc_gate_past_its_bound_skips_and_a_red_one_still_refuses() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    let root = d.display();
    let git = write_exec(
        d,
        "git",
        &format!(
            "#!/bin/sh\ncase \"$1\" in diff) echo docs/a.md;; rev-parse) echo {root};; esac\n"
        ),
    );
    let ci = d.join("scripts").join("ci");
    std::fs::create_dir_all(&ci).unwrap();
    write_exec(&ci, "check-skill-decision-ids.sh", "#!/bin/sh\nsleep 5\n");
    write_exec(&ci, "check-no-internal-refs.sh", "#!/bin/sh\nexit 0\n");
    let git = git.to_string_lossy().into_owned();

    let (_, ok, report) =
        docs_gate_bounded(&git, d, "origin/main", Duration::from_millis(500)).unwrap();
    assert!(ok, "a timeout is no verdict: {report}");

    write_exec(
        &ci,
        "check-skill-decision-ids.sh",
        "#!/bin/sh\necho 'docs/a.md:1:x'\nexit 1\n",
    );
    let (_, ok, report) =
        docs_gate_bounded(&git, d, "origin/main", Duration::from_secs(20)).unwrap();
    assert!(!ok && report.contains("docs/a.md:1"), "{report}");
}

/// A push that gave no exit status is settled by the remote tip: landed when
/// origin holds the sent sha, failed (naming both shas) when it holds another,
/// unknown when the tip cannot be read.
#[test]
fn a_lost_push_is_settled_by_the_remote_tip() {
    let sent = "759025d1b1aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let cases: [(&str, &str); 4] = [
        (
            "echo \"759025d1b1aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\trefs/heads/feat\"",
            "",
        ),
        (
            "echo \"7c3e72e354bbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\trefs/heads/feat\"",
            "7c3e72e354b",
        ),
        ("true", "origin has no refs/heads/feat"),
        ("echo boom >&2; exit 1", "unknown"),
    ];
    for (ls_remote, want) in cases {
        let dir = tempfile::tempdir().unwrap();
        let body = format!(
            "#!/bin/sh\ncase \"$1\" in\n  rev-parse) echo {sent}; exit 0 ;;\n  ls-remote) {ls_remote}; exit 0 ;;\nesac\nexit 0\n"
        );
        let git = write_exec(dir.path(), "git", &body);
        let ctx = PushCtx {
            git_bin: git.to_string_lossy().into_owned(),
            gh_bin: "gh".to_string(),
            fno_bin: "fno".to_string(),
            cwd: dir.path().to_path_buf(),
            stamps_dir: dir.path().to_path_buf(),
            force: true,
            lease: None,
            remote_branch: None,
            source: None,
            unattended: false,
        };
        let got = landed_after_lost_push(&ctx, "feat", "external read pr-push outcome=timeout");
        match (want.is_empty(), got) {
            (true, Ok(())) => {}
            (false, Err(PushOutcome::PushFailed(msg))) => {
                assert!(msg.contains(want), "want {want:?} in {msg:?}");
                assert!(msg.contains("outcome=timeout"), "{msg}");
            }
            (true, Err(_)) => panic!("ls-remote {ls_remote:?}: a landed push read as failed"),
            (false, Ok(())) => panic!("ls-remote {ls_remote:?}: an unlanded push read as landed"),
            (false, Err(_)) => panic!("ls-remote {ls_remote:?}: wrong outcome variant"),
        }
    }
}

/// A background push takes no hook. The same push from a worker or a person
/// keeps the repo's hooks, and so does the fold that comes before it.
#[test]
fn only_an_unattended_push_and_fold_skip_the_hooks() {
    let dir = tempfile::tempdir().unwrap();
    let git = |cwd: &Path, args: &[&str]| {
        let out = Command::new("git")
            .current_dir(cwd)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
    };
    for (unattended, want) in [(false, true), (true, false)] {
        let root = dir.path().join(format!("run-{unattended}"));
        let repo = root.join("repo");
        let origin = root.join("origin.git");
        std::fs::create_dir_all(&repo).unwrap();
        git(&root, &["init", "-q", "--bare", "origin.git"]);
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.name", "t"]);
        git(&repo, &["config", "user.email", "t@t"]);
        git(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "a"]);
        git(&repo, &["checkout", "-q", "-b", "feature/x"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "b"]);
        git(&repo, &["checkout", "-q", "main"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "c"]);
        git(&repo, &["update-ref", "refs/remotes/origin/main", "main"]);
        git(&repo, &["checkout", "-q", "feature/x"]);
        let hooks = repo.join(".git/hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        for hook in ["post-merge", "pre-push"] {
            let mark = root.join(hook);
            write_exec(
                &hooks,
                hook,
                &format!("#!/bin/sh\ntouch '{}'\n", mark.display()),
            );
        }
        assert!(integrate_origin_main("git", &repo, "origin/main", unattended).is_ok());
        let ctx = PushCtx {
            git_bin: "git".to_string(),
            gh_bin: "gh".to_string(),
            fno_bin: "fno".to_string(),
            cwd: repo,
            stamps_dir: root.clone(),
            force: true,
            lease: None,
            remote_branch: Some("feature/x".to_string()),
            source: None,
            unattended,
        };
        assert!(push_once(&ctx, "feature/x").is_ok());
        for hook in ["post-merge", "pre-push"] {
            assert_eq!(
                root.join(hook).exists(),
                want,
                "{hook}, unattended={unattended}"
            );
        }
    }
}

#[test]
fn effective_push_timeout_honors_remaining_in_both_directions_and_the_floor_with_none() {
    let raised = Duration::from_secs(1800);
    assert_eq!(effective_push_timeout(Some(raised)), raised);
    let shorter = Duration::from_secs(5);
    assert_eq!(effective_push_timeout(Some(shorter)), shorter);
    assert_eq!(effective_push_timeout(None), PUSH_TIMEOUT);
}

#[test]
fn a_spent_deadline_names_the_slow_step_and_the_step_that_never_started() {
    use crate::bounded_cmd::{push_deadline_finish, push_deadline_slowest, push_deadline_start};
    let cwd = std::env::temp_dir();
    let read = |script: &str| {
        crate::loopcheck::bounded_read(
            "sh".as_ref(),
            &["-c", script],
            &cwd,
            "pr-push-fmt",
            FMT_TIMEOUT,
        )
    };
    push_deadline_start(Duration::from_millis(500));
    let slow = read("sleep 30");
    let late = read("exit 0");
    let slowest = push_deadline_slowest();
    let _ = push_deadline_finish();

    assert!(slow.is_err_and(|e| !e.never_started()));
    let (label, took) = slowest.expect("the slow step was timed");
    assert_eq!(label, "sh -c sleep 30");
    assert!(took >= Duration::from_millis(400), "{took:?}");
    let Err(late) = late else {
        panic!("a read started with no time left");
    };
    let line = crate::loopcheck::bounded_read_diagnostic("pr-push-fmt", &late);
    assert!(line.ends_with(crate::bounded_cmd::NEVER_STARTED), "{line}");
    assert!(late.timeout_bound().is_none());
}

#[test]
fn a_fmt_run_that_is_cut_is_unfinished_and_one_that_fails_is_red() {
    let _path = crate::path_test_guard();
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    std::fs::create_dir_all(d.join("crates").join("fno")).unwrap();
    let root = d.display();
    let git = write_exec(
        d,
        "git",
        &format!(
            "#!/bin/sh\ncase \"$1\" in diff) echo crates/fno/src/a.rs;; rev-parse) echo {root};; esac\n"
        ),
    );
    write_exec(
        d,
        "rustup",
        "#!/bin/sh\nif [ \"$1\" = toolchain ]; then echo 1.94.1; exit 0; fi\nif [ -f \"$(dirname \"$0\")/hang\" ]; then sleep 30; fi\necho 'Diff in a.rs'; exit 1\n",
    );
    let git = git.to_string_lossy().into_owned();
    let saved = std::env::var_os("PATH").unwrap_or_default();
    let mut path = d.as_os_str().to_os_string();
    path.push(":");
    path.push(&saved);
    std::env::set_var("PATH", &path);

    let red = fmt_gate(&git, d, "origin/main");
    std::fs::write(d.join("hang"), "").unwrap();
    crate::bounded_cmd::push_deadline_start(Duration::from_secs(3));
    let cut = fmt_gate(&git, d, "origin/main");
    let _ = crate::bounded_cmd::push_deadline_finish();
    std::env::set_var("PATH", saved);

    assert!(matches!(&red, Some((PreflightMode::Fmt, false, r)) if r.contains("Diff in a.rs")));
    assert!(
        matches!(&cut, Some((PreflightMode::Unfinished, false, r)) if r.contains("cargo fmt --check"))
    );
}
