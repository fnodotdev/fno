use super::*;
use std::fs;
use std::os::unix::fs::symlink;
use std::process::Command;

fn git_init(dir: &Path, branch: &str) {
    fs::create_dir_all(dir).unwrap();
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(dir)
                .env("GIT_AUTHOR_NAME", "Fixture")
                .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
                .env("GIT_COMMITTER_NAME", "Fixture")
                .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
                .status()
                .unwrap()
                .success(),
            "git {args:?}"
        );
    };
    git(&["init", "-q", "-b", branch]);
    fs::write(dir.join("README.md"), "# fixture\n").unwrap();
    git(&["add", "README.md"]);
    git(&["commit", "-q", "-m", "init"]);
}

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "wwp-test-{name}-{}-{}",
        std::process::id(),
        name.len()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn canonical_main_is_protected() {
    let dir = tmp("canon-main");
    git_init(&dir, "main");
    assert_eq!(canonical_protected(&dir), Some("main".to_string()));
}

#[test]
fn canonical_feature_branch_is_not_protected() {
    let dir = tmp("canon-feature");
    git_init(&dir, "main");
    assert!(Command::new("git")
        .args(["checkout", "-q", "-b", "feature/allowed"])
        .current_dir(&dir)
        .status()
        .unwrap()
        .success());
    assert_eq!(canonical_protected(&dir), None);
}

#[test]
fn linked_worktree_is_not_canonical() {
    let dir = tmp("canon-linked-base");
    git_init(&dir, "main");
    let linked = tmp("canon-linked-wt");
    let _ = fs::remove_dir_all(&linked);
    assert!(Command::new("git")
        .args([
            "worktree",
            "add",
            "-q",
            linked.to_str().unwrap(),
            "-b",
            "feature/linked"
        ])
        .current_dir(&dir)
        .status()
        .unwrap()
        .success());
    assert_eq!(canonical_protected(&linked), None);
    assert_eq!(canonical_protected(&dir), Some("main".to_string()));
}

#[test]
fn never_worktree_policy_lifts_canonical_main_protection() {
    let dir = tmp("canon-never-policy");
    git_init(&dir, "main");
    fs::create_dir_all(dir.join(".fno")).unwrap();
    fs::write(
        dir.join(".fno/config.toml"),
        "[worktree]\npolicy = \"never\"\n",
    )
    .unwrap();
    assert_eq!(canonical_protected(&dir), None);
}

/// Lead finding (x-7d0d review, point 4): a subdirectory of a canonical repo
/// has no `.git` entry of its own. The toplevel must be found FIRST, then
/// `.git` tested there, not at `dir` itself.
#[test]
fn canonical_main_subdirectory_is_protected() {
    let dir = tmp("canon-main-subdir");
    git_init(&dir, "main");
    fs::create_dir_all(dir.join("src")).unwrap();
    assert_eq!(
        canonical_protected(&dir.join("src")),
        Some("main".to_string())
    );
}

/// Lead finding (x-7d0d review, point 5): a cwd that does not resolve to a
/// directory at all (an unresolvable session cwd) must not be protected and
/// must not panic.
#[test]
fn a_cwd_that_is_no_folder_is_not_protected() {
    let dir = tmp("canon-no-folder-parent");
    let missing = dir.join("does-not-exist");
    assert_eq!(canonical_protected(&missing), None);
}

#[test]
fn non_git_directory_is_not_protected() {
    let dir = tmp("non-git");
    assert_eq!(canonical_protected(&dir), None);
}

#[test]
fn physical_path_follows_a_symlink_to_tracked_content() {
    let dir = tmp("phys-alias");
    git_init(&dir, "main");
    fs::create_dir_all(dir.join("scratch")).unwrap();
    symlink(dir.join("README.md"), dir.join("scratch/alias")).unwrap();
    let phys = physical_path(&dir.join("scratch/alias")).unwrap();
    assert_eq!(phys, std::fs::canonicalize(dir.join("README.md")).unwrap());
}

#[test]
fn physical_path_detects_a_symlink_loop() {
    let dir = tmp("phys-loop");
    fs::create_dir_all(&dir).unwrap();
    symlink("b", dir.join("a")).unwrap();
    symlink("a", dir.join("b")).unwrap();
    assert_eq!(physical_path(&dir.join("a")), None);
}

#[test]
fn physical_path_keeps_a_not_yet_existing_tail() {
    let dir = tmp("phys-tail");
    fs::create_dir_all(&dir).unwrap();
    let phys = physical_path(&dir.join("brand/new/file.txt")).unwrap();
    assert_eq!(
        phys,
        std::fs::canonicalize(&dir)
            .unwrap()
            .join("brand/new/file.txt")
    );
}

#[test]
fn target_safe_outside_protected_root_is_safe() {
    let dir = tmp("safe-outside-root");
    git_init(&dir, "main");
    let outside = tmp("safe-outside-leaf");
    assert!(target_safe(&outside, &dir));
}

#[test]
fn target_safe_tracked_inside_root_is_unsafe() {
    let dir = tmp("safe-tracked");
    git_init(&dir, "main");
    let phys = std::fs::canonicalize(&dir).unwrap();
    assert!(!target_safe(&phys.join("README.md"), &phys));
}

#[test]
fn target_safe_ignored_inside_root_is_safe() {
    let dir = tmp("safe-ignored");
    git_init(&dir, "main");
    fs::write(dir.join(".gitignore"), "scratch/\n").unwrap();
    Command::new("git")
        .args(["add", ".gitignore"])
        .current_dir(&dir)
        .status()
        .unwrap();
    Command::new("git")
        .args(["commit", "-q", "-m", "ignore"])
        .current_dir(&dir)
        .status()
        .unwrap();
    fs::create_dir_all(dir.join("scratch")).unwrap();
    fs::write(dir.join("scratch/note.md"), "note\n").unwrap();
    let phys = std::fs::canonicalize(&dir).unwrap();
    assert!(target_safe(&phys.join("scratch/note.md"), &phys));
}

#[test]
fn target_safe_root_itself_is_unsafe() {
    let dir = tmp("safe-root-itself");
    git_init(&dir, "main");
    let phys = std::fs::canonicalize(&dir).unwrap();
    assert!(!target_safe(&phys, &phys));
}

#[test]
fn deny_canonical_reason_defaults_an_empty_branch() {
    assert!(deny_canonical_reason("").starts_with("Canonical checkout is shared"));
    assert!(deny_canonical_reason("main").starts_with("Canonical main is shared"));
}
