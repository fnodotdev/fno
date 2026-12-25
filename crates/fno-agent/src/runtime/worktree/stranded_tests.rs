// Test harness: these children are short local git calls; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;

#[test]
fn a_stranded_head_gets_a_local_ref_and_its_origin_gets_nothing() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state");
    std::fs::create_dir(&state).unwrap();
    let _state = crate::claims::EnvVarGuard::set("FNO_STATE_DIR", state.to_str().unwrap());
    let git = |dir: &Path, args: &[&str]| -> String {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["-c", "core.hooksPath=/dev/null"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let (origin, repo) = (tmp.path().join("origin.git"), tmp.path().join("repo"));
    let work = tmp.path().join("work");
    std::fs::create_dir(&repo).unwrap();
    git(tmp.path(), &["init", "-q", "--bare", "origin.git"]);
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "one"]);
    git(&repo, &["remote", "add", "origin", "../origin.git"]);
    git(&repo, &["push", "-q", "origin", "main"]);
    git(&repo, &["worktree", "add", "-q", "-b", "side", "../work"]);
    git(
        &work,
        &["commit", "-q", "--allow-empty", "-m", "unfinished"],
    );
    let on_origin = || git(&origin, &["for-each-ref"]);
    let before = on_origin();

    let judged = |held: bool| {
        let row = classify(
            work.to_str().unwrap(),
            Some("side"),
            1,
            true,
            Some("x-1"),
            Some(&json!({"status": "in_progress"})),
            true,
            None,
            true,
            "now",
            Some(false),
        );
        live_when_held(row, |node| node == "x-1" && held)
    };
    assert_eq!(judged(true).klass, LIVE);
    let row = judged(false);
    assert_eq!(row.klass, STRANDED);
    let kept = |want_ref: &str, want_made: bool| {
        let outcome = act_on_stranded(&row);
        assert_eq!(outcome.pointer("/branch"), Some(&json!("side")));
        assert_eq!(outcome.pointer("/acts/0/ref"), Some(&json!(want_ref)));
        assert_eq!(outcome.pointer("/acts/0/made"), Some(&json!(want_made)));
        assert_eq!(outcome.pointer("/stopped_at"), Some(&Value::Null));
        assert_eq!(
            git(&work, &["rev-parse", want_ref]),
            git(&work, &["rev-parse", "HEAD"])
        );
        assert_eq!(on_origin(), before);
    };
    kept("refs/fno/salvage/work", true);
    kept("refs/fno/salvage/work", false);

    // The ref holds other work: it stays, and this head gets its own.
    git(&work, &["reset", "-q", "--hard", "main"]);
    git(&work, &["commit", "-q", "--allow-empty", "-m", "other"]);
    let held = git(&work, &["rev-parse", "refs/fno/salvage/work"]);
    let head = git(&work, &["rev-parse", "HEAD"]);
    let short: String = head.chars().take(8).collect();
    kept(&format!("refs/fno/salvage/work-{short}"), true);
    assert_eq!(git(&work, &["rev-parse", "refs/fno/salvage/work"]), held);
}

/// fno's own jobs remove the checkouts they make. The sweeps read git's list of
/// worktrees, which names those too.
#[test]
fn no_sweep_takes_a_checkout_that_a_job_of_fno_made() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let state = root.join("state");
    std::fs::create_dir(&state).unwrap();
    let _state = crate::claims::EnvVarGuard::set("FNO_STATE_DIR", state.to_str().unwrap());
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["-c", "core.hooksPath=/dev/null"])
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["commit", "-q", "--allow-empty", "-m", "one"]);
    let ours = crate::paths_cli::job_worktrees(&repo).join("fno-bank-pr-x");
    let person = crate::paths_cli::worktrees_base(&repo).join("repo/work");
    for (tree, branch) in [(&ours, "job"), (&person, "side")] {
        git(&[
            "worktree",
            "add",
            "-q",
            "-b",
            branch,
            tree.to_str().unwrap(),
        ]);
    }

    let person = person.to_string_lossy().into_owned();
    let stranded = sweep(&repo).unwrap();
    let stranded = stranded
        .iter()
        .filter_map(|row| row.facts.get("path")?.as_str());
    assert_eq!(
        stranded.collect::<Vec<_>>(),
        [repo.to_str().unwrap(), &person]
    );
    let by_branch = crate::heal::worktrees_by_branch("git", &repo).unwrap();
    let by_branch = by_branch.iter().map(|(branch, _)| branch.as_str());
    assert_eq!(by_branch.collect::<Vec<_>>(), ["main", "side"]);
    let listed = crate::worktree::status::list_worktrees(&repo);
    let listed = listed.iter().map(|row| row.worktree_path.as_str());
    assert_eq!(listed.collect::<Vec<_>>(), [person.as_str()]);
    for done_node in [false, true] {
        let verdict =
            crate::worktree_reapable::reapable_opts(ours.to_str().unwrap(), true, done_node);
        assert_eq!(verdict.reason, "machine-owned");
    }
}
