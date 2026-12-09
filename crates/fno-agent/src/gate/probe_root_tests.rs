use super::*;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let st = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .status()
        .unwrap();
    assert!(st.success(), "git {args:?} failed in {}", dir.display());
}

fn commit_file(dir: &Path, name: &str, body: &str) {
    std::fs::write(dir.join(name), body).unwrap();
    git(dir, &["add", name]);
    git(dir, &["commit", "-q", "-m", name]);
}

/// bare origin, a `seed` clone that pushes to it, and the `canonical` clone.
fn repo_with_origin() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let origin = tmp.path().join("origin.git");
    git(tmp.path(), &["init", "--bare", "-q", "origin.git"]);
    git(&origin, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    let url = origin.to_string_lossy().into_owned();
    git(tmp.path(), &["clone", "-q", &url, "seed"]);
    let seed = tmp.path().join("seed");
    git(&seed, &["config", "user.email", "t@t"]);
    git(&seed, &["config", "user.name", "t"]);
    commit_file(&seed, "base.md", "base");
    git(&seed, &["push", "-q", "origin", "main"]);
    git(tmp.path(), &["clone", "-q", &url, "canonical"]);
    let canonical = tmp.path().join("canonical");
    git(&canonical, &["config", "user.email", "t@t"]);
    git(&canonical, &["config", "user.name", "t"]);
    (tmp, seed, canonical)
}

#[test]
fn a_canonical_checkout_behind_origin_probes_the_merged_tree_and_cleans_up() {
    let (_tmp, seed, canonical) = repo_with_origin();
    commit_file(&seed, "merged.md", "landed");
    git(&seed, &["push", "-q", "origin", "main"]);
    assert!(!canonical.join("merged.md").exists());

    let root = resolve(&canonical);
    let dir = root.path().to_path_buf();
    assert_ne!(dir, canonical);
    assert!(dir.join("merged.md").exists());
    assert!(
        !canonical.join("merged.md").exists(),
        "the canonical checkout is never advanced"
    );
    drop(root);
    assert!(!dir.exists(), "the temporary tree is removed on drop");
}

#[test]
fn a_canonical_checkout_level_with_origin_is_probed_in_place() {
    let (_tmp, _seed, canonical) = repo_with_origin();
    let root = resolve(&canonical);
    assert_eq!(root.path(), canonical.as_path());
}

#[test]
fn a_canonical_checkout_ahead_of_origin_is_probed_in_place() {
    let (_tmp, seed, canonical) = repo_with_origin();
    commit_file(&seed, "merged.md", "landed");
    git(&seed, &["push", "-q", "origin", "main"]);
    commit_file(&canonical, "local.md", "unpushed");
    let root = resolve(&canonical);
    assert_eq!(root.path(), canonical.as_path());
}

#[test]
fn a_linked_worktree_is_probed_in_place() {
    let (_tmp, seed, canonical) = repo_with_origin();
    commit_file(&seed, "merged.md", "landed");
    git(&seed, &["push", "-q", "origin", "main"]);
    let wt = canonical.parent().unwrap().join("wt");
    git(
        &canonical,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature/x",
            &wt.to_string_lossy(),
        ],
    );
    let root = resolve(&wt);
    assert_eq!(root.path(), wt.as_path());
}

#[test]
fn a_canonical_checkout_on_a_feature_branch_is_probed_in_place() {
    let (_tmp, seed, canonical) = repo_with_origin();
    commit_file(&seed, "merged.md", "landed");
    git(&seed, &["push", "-q", "origin", "main"]);
    git(&canonical, &["checkout", "-q", "-b", "feat"]);
    let root = resolve(&canonical);
    assert_eq!(root.path(), canonical.as_path());
}
