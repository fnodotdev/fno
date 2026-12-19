use super::*;
use std::process::Command;

fn git_in(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(dir)
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?}");
}

#[test]
fn gate_blocks_only_a_commit_the_remote_branch_lacks() {
    let root = tempfile::tempdir().unwrap();
    let origin = root.path().join("origin.git");
    let work = root.path().join("work");
    std::fs::create_dir_all(&origin).unwrap();
    git_in(&origin, &["init", "--bare", "-b", "main"]);
    git_in(root.path(), &["clone", origin.to_str().unwrap(), "work"]);
    git_in(&work, &["checkout", "-b", "feature/x"]);
    git_in(&work, &["commit", "--allow-empty", "-m", "first"]);
    // No remote branch yet: nothing was ever pushed, so nothing is claimed.
    assert!(gate(&work, "done").is_none());
    git_in(&work, &["push", "origin", "feature/x"]);
    assert!(gate(&work, "done").is_none());
    git_in(&work, &["commit", "--allow-empty", "-m", "second"]);
    let reason = gate(&work, "done").expect("an unpushed commit blocks");
    assert!(reason.contains("second"), "{reason}");
    assert!(reason.contains("fno do pr push"), "{reason}");
    // A help emission names the refusal and passes.
    assert!(gate(&work, "<help class=\"stuck\">x</help>").is_none());
    // A fix held back for a run in flight is meant to stay local.
    assert!(gate(&work, "<watching reason=\"ci\" pr=\"1\">").is_none());
    git_in(&work, &["push", "origin", "feature/x"]);
    assert!(gate(&work, "done").is_none());
}
