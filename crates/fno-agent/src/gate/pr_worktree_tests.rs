// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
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
fn the_resolver_pins_the_read_and_scans_worktrees() {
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
    // The REST query pins to the session node's repo row: a docs twin's
    // number reads its own repo, never the ambient same-number PR. Blank,
    // missing, and out-of-vocabulary pins keep the ambient placeholder gh
    // resolves at cwd.
    use super::pulls_query;
    assert_eq!(
        pulls_query(Some("footnote-sh/fno-web"), "341"),
        "repos/footnote-sh/fno-web/pulls/341"
    );
    assert_eq!(pulls_query(None, "341"), "repos/{owner}/{repo}/pulls/341");
    assert_eq!(
        pulls_query(Some("  "), "341"),
        "repos/{owner}/{repo}/pulls/341"
    );
    assert_eq!(
        pulls_query(Some("../../x"), "341"),
        "repos/{owner}/{repo}/pulls/341"
    );
}

#[test]
fn the_stashed_pulls_payload_serves_one_read_of_the_same_pr_and_repo() {
    use super::{stash_pulls, take_stashed_pulls};
    let pulls = serde_json::json!({"head": {"ref": "feature/x"}, "base": {"repo": {"full_name": "Org/Repo"}}});
    stash_pulls(41, pulls.clone());
    assert_eq!(take_stashed_pulls(41, "org/repo"), Some(pulls.clone()));
    assert_eq!(
        take_stashed_pulls(41, "org/repo"),
        None,
        "a stash serves once"
    );
    stash_pulls(41, pulls.clone());
    assert_eq!(
        take_stashed_pulls(42, "org/repo"),
        None,
        "another PR number"
    );
    stash_pulls(41, pulls);
    assert_eq!(take_stashed_pulls(41, "other/repo"), None, "another repo");
}
