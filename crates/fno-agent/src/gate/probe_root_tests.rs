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
    let base = tmp.path().join("trees");
    let config = format!("[paths]\nworktrees_base = \"{}\"\n", base.display());
    std::fs::create_dir(canonical.join(".fno")).unwrap();
    std::fs::write(canonical.join(".fno/config.toml"), config).unwrap();
    (tmp, seed, canonical)
}

#[test]
fn a_killed_add_leaves_no_entry_behind() {
    let (tmp, _seed, canonical) = repo_with_origin();
    for (name, lost) in [("gone", ""), ("half", ".git")] {
        let dir = tmp.path().join(name);
        let path = dir.to_string_lossy().into_owned();
        git(&canonical, &["worktree", "add", "-q", "--detach", &path]);
        git(
            &canonical,
            &["worktree", "lock", "--reason", "initializing", &path],
        );
        if lost.is_empty() {
            std::fs::remove_dir_all(&dir).unwrap();
        } else {
            std::fs::remove_file(dir.join(lost)).unwrap();
        }
        drop(Tree {
            dir: dir.clone(),
            canonical: canonical.clone(),
        });
        assert!(!dir.exists(), "{name}: the folder stays");
        let entries =
            std::fs::read_dir(canonical.join(".git/worktrees")).map_or(0, Iterator::count);
        assert_eq!(entries, 0, "{name}: the entry stays");
    }
}

#[test]
fn a_dead_pass_leaves_nothing_after_the_next_resolve() {
    let (tmp, _seed, canonical) = repo_with_origin();
    let mut child = Command::new("true").spawn().unwrap();
    let dead = child.id();
    child.wait().unwrap();
    let old = now_nanos() - 2 * LEFTOVER_AGE.as_nanos();
    let add = |pid: u32, nanos: u128| {
        let dir = tmp.path().join(format!("{TREE_PREFIX}{pid}-{nanos}"));
        let path = dir.to_string_lossy().into_owned();
        git(&canonical, &["worktree", "add", "-q", "--detach", &path]);
        Tree {
            dir,
            canonical: canonical.clone(),
        }
    };
    let whole = add(dead, old);
    let no_folder = add(dead, old + 1);
    let path = no_folder.dir.to_string_lossy().into_owned();
    git(&canonical, &["worktree", "lock", &path]);
    std::fs::remove_dir_all(&no_folder.dir).unwrap();
    let kept = [add(std::process::id(), old), add(dead, now_nanos())];

    drop(resolve(&canonical));
    let entries = canonical.join(".git/worktrees");
    let there =
        |tree: &Tree| tree.dir.exists() || entries.join(tree.dir.file_name().unwrap()).exists();
    assert!(!there(&whole) && !there(&no_folder), "a leftover stays");
    assert!(kept.iter().all(there), "a live or a young tree went");
}

#[test]
fn a_canonical_checkout_behind_origin_probes_the_merged_tree_and_cleans_up() {
    let (_tmp, seed, canonical) = repo_with_origin();
    commit_file(&seed, "merged.md", "landed");
    git(&seed, &["push", "-q", "origin", "main"]);
    assert!(!canonical.join("merged.md").exists());

    let root = resolve(&canonical);
    let dir = root.path().to_path_buf();
    assert_eq!(dir.parent(), Some(job_worktrees(&canonical).as_path()));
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

#[test]
fn probe_lists_in_one_scope_share_a_clean_tree_until_a_reset_fails() {
    let (_tmp, seed, canonical) = repo_with_origin();
    commit_file(&seed, ".gitignore", "built");
    git(&seed, &["push", "-q", "origin", "main"]);
    let scope = keep_tree();
    let first = resolve(&canonical);
    let dir = first.path().to_path_buf();
    // What one list can leave: an edit, a commit, a branch, an ignored file.
    std::fs::write(dir.join("base.md"), "edited").unwrap();
    std::fs::write(dir.join("built"), "output").unwrap();
    git(&dir, &["checkout", "-q", "-b", "left"]);
    git(&dir, &["config", "user.email", "t@t"]);
    git(&dir, &["config", "user.name", "t"]);
    commit_file(&dir, "stray.md", "stray");
    drop(first);

    commit_file(&seed, "later.md", "landed since");
    git(&seed, &["push", "-q", "origin", "main"]);
    let second = resolve(&canonical);
    assert_eq!(second.path(), dir.as_path(), "one tree for both lists");
    assert_eq!(
        std::fs::read_to_string(dir.join("base.md")).unwrap(),
        "base"
    );
    assert!(!dir.join("built").exists() && !dir.join("stray.md").exists());
    assert!(
        !dir.join("later.md").exists(),
        "one fetch, before the first list, serves the scope"
    );
    git(&canonical, &["cat-file", "-e", "left:stray.md"]);

    std::fs::remove_file(dir.join(".git")).unwrap();
    drop(second);
    let third = resolve(&canonical);
    assert_ne!(third.path(), dir.as_path(), "a failed reset drops the tree");
    assert!(!dir.exists());
    let last = third.path().to_path_buf();
    drop(third);
    assert!(last.exists());
    drop(scope);
    assert!(!last.exists(), "the scope removes its tree");
    let next = resolve(&canonical);
    assert!(next.path().join("later.md").exists(), "a new run fetches");
}
