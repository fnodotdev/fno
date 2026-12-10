// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::worktree_line;

#[test]
fn names_the_real_branch_on_a_non_main_canonical_checkout() {
    // Gap 13: any checkout that is not a linked worktree read as
    // "canonical main". A plain repo is canonical too, so the line must
    // keep the byte-exact main form there, and name the branch it
    // actually sits on everywhere else.
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        std::process::Command::new("git")
            .current_dir(dir.path())
            .args(args)
            .output()
            .unwrap()
    };
    run(&["init", "-q", "-b", "main"]);
    run(&["config", "user.email", "t@example.com"]);
    run(&["config", "user.name", "t"]);
    std::fs::write(dir.path().join("f.txt"), "x").unwrap();
    run(&["add", "."]);
    run(&["commit", "-q", "-m", "init"]);
    let main_line = worktree_line(dir.path(), Some("x-9"));
    assert!(
        main_line.contains("on canonical main -- create with: fno do target start x-9"),
        "{main_line}"
    );
    run(&["checkout", "-q", "-b", "feature/x"]);
    let branch_line = worktree_line(dir.path(), Some("x-9"));
    assert!(
        branch_line.starts_with("on canonical feature/x -- create with:"),
        "{branch_line}"
    );
    assert!(!branch_line.contains("canonical main"), "{branch_line}");
}
