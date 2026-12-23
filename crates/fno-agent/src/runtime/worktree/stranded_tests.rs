// Test harness: these children are short local git commands; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;
use std::os::unix::fs::PermissionsExt;

/// The sweep pushes with nobody present: no hook runs, and the default branch
/// is never written.
#[test]
fn a_stranded_push_runs_no_hook_and_never_writes_the_default_branch() {
    let tmp = tempfile::tempdir().unwrap();
    let origin = tmp.path().join("origin.git");
    let repo = tmp.path().join("repo");
    let git = |dir: &Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    std::fs::create_dir_all(&repo).unwrap();
    git(
        tmp.path(),
        &["init", "-q", "--bare", "-b", "main", "origin.git"],
    );
    git(&repo, &["init", "-q", "-b", "main"]);
    git(
        &repo,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "a"]);
    git(
        &origin,
        &["fetch", "-q", repo.to_str().unwrap(), "main:main"],
    );
    git(&repo, &["fetch", "-q", "origin"]);
    git(&repo, &["remote", "set-head", "origin", "main"]);
    let old = git(&origin, &["rev-parse", "main"]);
    let ran = tmp.path().join("hook-ran");
    let hook = repo.join(".git/hooks/pre-push");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\n", ran.display())).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "b"]);
    let head = git(&repo, &["rev-parse", "HEAD"]);

    for (branch, landed) in [
        ("main", "recovered/n-1"),
        ("master", "recovered/n-1"),
        ("feature/x", "feature/x"),
    ] {
        if branch != "main" {
            git(&repo, &["checkout", "-q", "-b", branch]);
        }
        let (pushed, out) = push_stranded(&repo, Some(branch), "n-1");
        assert_eq!(pushed, landed);
        assert!(out.is_some_and(|out| out.status.success()), "{branch}");
        assert_eq!(git(&origin, &["rev-parse", landed]), head, "{branch}");
    }
    assert_eq!(git(&origin, &["rev-parse", "main"]), old);
    assert!(!ran.exists(), "a hook ran on a push nobody started");
}
