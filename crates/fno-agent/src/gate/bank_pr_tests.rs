use super::*;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

fn scratch() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let origin = dir.path().join("origin.git");
    let work = dir.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    git(dir.path(), &["init", "--bare", "-b", "main", "origin.git"]);
    git(&work, &["init", "-b", "main"]);
    std::fs::write(work.join("a.txt"), "a").unwrap();
    git(&work, &["add", "."]);
    git(&work, &["commit", "-m", "init"]);
    git(
        &work,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&work, &["push", "-u", "origin", "main"]);
    (dir, work)
}

#[test]
fn step_commits_and_worktree_is_removed() {
    let (_dir, work) = scratch();
    let branch = "evals/test-x";
    let seen = std::cell::RefCell::new(PathBuf::new());
    // No gh in the scratch repo: the call fails after the push, which is
    // the part under test.
    let _ = open_with(&work, branch, "t", "b", |tree| {
        *seen.borrow_mut() = tree.to_path_buf();
        std::fs::write(tree.join("one.txt"), "1").unwrap();
        std::fs::write(tree.join("two.txt"), "2").unwrap();
        git(tree, &["add", "."]);
        git(tree, &["commit", "-m", "both"]);
        Ok(())
    });
    assert!(!seen.borrow().exists(), "worktree removed");
    let log = Command::new("git")
        .args(["--git-dir", "../origin.git", "log", branch, "--format=%s"])
        .current_dir(&work)
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&log.stdout).to_string();
    assert_eq!(log.lines().next(), Some("both"));
}

#[test]
fn commit_edits_commits_once_and_skips_an_empty_retry() {
    let (_dir, work) = scratch();
    // commit_edits commits through the production run(), which inherits
    // the process identity; CI runners have none, and worktrees share
    // the scratch repo's config.
    git(&work, &["config", "user.name", "t"]);
    git(&work, &["config", "user.email", "t@t"]);
    let tree = work.parent().unwrap().join("push-tree");
    git(
        &work,
        &[
            "worktree",
            "add",
            "--detach",
            tree.to_str().unwrap(),
            "HEAD",
        ],
    );
    let edits = [
        (PathBuf::from("evals/bank/golden-a.yaml"), b"a\n".to_vec()),
        (
            PathBuf::from("evals/fixtures/metrics/golden-a.yaml"),
            b"f\n".to_vec(),
        ),
    ];
    commit_edits(&tree, &edits, "add drafts").unwrap();
    // A retry finds the content already on the branch: nothing staged,
    // nothing committed, no refusal.
    commit_edits(&tree, &edits, "add drafts again").unwrap();
    let log = Command::new("git")
        .args(["log", "--format=%s"])
        .current_dir(&tree)
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&log.stdout).to_string();
    assert_eq!(log.lines().next(), Some("add drafts"));
    git(
        &work,
        &["worktree", "remove", "--force", tree.to_str().unwrap()],
    );
}
