// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;
use std::path::PathBuf;
use std::process::Command;

fn run_git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A repo whose `feat` branch carries base -> pr-commit, plus a linked
/// worktree on branch `wt-branch`. `at` places the worktree: `ancestor`
/// checks it out at the base commit, `ahead` lets it commit one past the
/// PR head. Returns the tempdir, the worktree branch, and the PR head sha.
fn fixture(at: &str) -> (tempfile::TempDir, String, String) {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    run_git(&repo, &["init", "-q", "-b", "main"]);
    run_git(&repo, &["config", "user.email", "t@t"]);
    run_git(&repo, &["config", "user.name", "t"]);
    std::fs::write(repo.join("f.txt"), "one\n").unwrap();
    run_git(&repo, &["add", "f.txt"]);
    run_git(&repo, &["commit", "-q", "-m", "base"]);
    run_git(&repo, &["checkout", "-q", "-b", "feat"]);
    std::fs::write(repo.join("f.txt"), "two\n").unwrap();
    run_git(&repo, &["commit", "-q", "-a", "-m", "pr commit"]);
    let pr_head = {
        let out = Command::new("git")
            .args(["rev-parse", "feat"])
            .current_dir(&repo)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    if at == "ahead" {
        run_git(
            &repo,
            &["worktree", "add", "-q", "-b", "wt-branch", "wt", "feat"],
        );
        std::fs::write(repo.join("wt/f.txt"), "three\n").unwrap();
        run_git(&repo, &["-C", "wt", "add", "-A"]);
        run_git(
            &repo,
            &["-C", "wt", "commit", "-q", "-m", "unpushed commit"],
        );
    } else {
        run_git(
            &repo,
            &["worktree", "add", "-q", "-b", "wt-branch", "wt", "main"],
        );
    }
    (temp, "wt-branch".to_string(), pr_head)
}

/// The claims read inside review_activity must not see the machine's
/// global claims root, so the hold leg answers Free hermetically.
fn with_hermetic_claims<T>(f: impl FnOnce() -> T) -> T {
    let saved = std::env::var_os("FNO_CLAIMS_ROOT");
    let temp = tempfile::tempdir().unwrap();
    std::env::set_var("FNO_CLAIMS_ROOT", temp.path());
    let out = f();
    match saved {
        Some(v) => std::env::set_var("FNO_CLAIMS_ROOT", v),
        None => std::env::remove_var("FNO_CLAIMS_ROOT"),
    }
    out
}

#[test]
fn an_ahead_worktree_still_mismatches_and_a_missing_object_fails_closed() {
    let (temp, branch, pr_head) = fixture("ahead");
    with_hermetic_claims(|| {
        let repo = temp.path().join("repo");
        // Git's own files name the same checkouts and commits as git does,
        // for loose refs and for packed ones.
        let listed = Command::new("git")
            .args(["worktree", "list", "--porcelain"])
            .current_dir(&repo)
            .output()
            .unwrap();
        let listed = parse_worktree_list(&String::from_utf8_lossy(&listed.stdout));
        let paths: Vec<PathBuf> = listed.iter().map(|e| PathBuf::from(&e.path)).collect();
        assert_eq!(crate::pr_worktree::paths_from_files(&repo), Some(paths));
        for pack in [false, true] {
            if pack {
                run_git(&repo, &["pack-refs", "--all"]);
            }
            for want in &listed {
                let name = want.branch.as_deref().unwrap();
                let full = format!("refs/heads/{name}");
                assert_eq!(crate::pr_worktree::ref_from_files(&repo, &full), want.head);
                let Ok(Some(found)) = local_checkout(&repo, name) else {
                    panic!("{name} has a checkout");
                };
                assert_eq!((&found.path, &found.head), (&want.path, &want.head));
            }
        }
        // The worktree holds one commit the PR head lacks: still a mismatch.
        let reading = review_activity(repo.as_path(), &branch, &pr_head);
        assert_eq!(reading["blocker"], WORKTREE_HEAD_MISMATCH, "{}", reading);
        // A PR head the local repo has never seen is a probe failure, never a pass.
        let reading = review_activity(
            repo.as_path(),
            &branch,
            "0123456789abcdef0123456789abcdef01234567",
        );
        assert_eq!(
            reading.get("blocker"),
            Some(&serde_json::json!(WORKTREE_PROBE_FAILED)),
            "{}",
            reading
        );
    });
}
