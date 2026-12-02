use super::resolve;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::tempdir;

fn git(cwd: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git is installed for this test");
    assert!(
        output.status.success(),
        "git {:?}: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn canonical_cwd_resolves_the_pr_branch_worktree() {
    let dir = tempdir().unwrap();
    let canonical = dir.path().join("canonical");
    let feature = dir.path().join("feature-worktree");
    std::fs::create_dir(&canonical).unwrap();
    git(&canonical, &["init", "-q", "-b", "main"]);
    git(&canonical, &["config", "user.email", "test@example.com"]);
    git(&canonical, &["config", "user.name", "test"]);
    git(&canonical, &["commit", "-q", "--allow-empty", "-m", "base"]);
    let nested = canonical.join("nested");
    std::fs::create_dir(&nested).unwrap();
    git(
        &canonical,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature/pr-42",
            feature.to_str().unwrap(),
        ],
    );

    assert_eq!(resolve(&canonical, "feature/pr-42").unwrap(), feature);
    assert_eq!(resolve(&nested, "feature/pr-42").unwrap(), feature);
    assert!(resolve(&canonical, "main").unwrap() == PathBuf::from(&canonical));
    // The Python command_call seam (pr/cli.py _select_pr_worktree) reads the
    // command's exit 3 as "no local worktree"; a reword here silently
    // restores the traceback blocker there.
    let err = resolve(&canonical, "feature/missing").unwrap_err();
    assert!(
        err.contains("no local worktree"),
        "message the Python side matches: {err}"
    );
}

#[test]
fn pulls_query_pins_the_session_nodes_repo_row() {
    use super::pulls_query;
    // A docs twin: the operand number reads the repo the node rows pin,
    // never the ambient same-number PR.
    assert_eq!(
        pulls_query(Some("footnote-sh/fno-web"), "341"),
        "repos/footnote-sh/fno-web/pulls/341"
    );
    // Unpinned and blank keep the ambient placeholder the gh read resolves.
    assert_eq!(pulls_query(None, "341"), "repos/{owner}/{repo}/pulls/341");
    assert_eq!(
        pulls_query(Some("  "), "341"),
        "repos/{owner}/{repo}/pulls/341"
    );
}
