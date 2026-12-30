// Test harness: these children are short local git calls; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;
use std::process::Command;

#[test]
fn a_save_takes_work_and_leaves_build_folders_and_large_files_on_disk() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    };
    let write = |path: &str, text: &str| {
        let path = repo.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    git(&["init", "-q"]);
    write("tracked", "one");
    git(&["add", "tracked"]);
    git(&["commit", "-q", "-m", "one"]);

    write("tracked", "two");
    write("src/new [1].rs", "work");
    // A source folder that only has the name of a build folder.
    write("skills/target/new.md", "work");
    write(".cargo-home/registry/src/a.rs", "package");
    write("crates/a/target/CACHEDIR.TAG", "tag");
    write("crates/a/target/debug/out", "build");
    write("web/node_modules/b/index.js", "package");
    // The worker had staged this one before it stopped.
    git(&["add", "web"]);
    std::fs::File::create(repo.join("movie.bin"))
        .unwrap()
        .set_len(MAX_BYTES + 1)
        .unwrap();

    let staged = stage(&Tree::at(repo), None).unwrap();
    assert_eq!(
        staged.landed,
        ["A\tskills/target/new.md", "A\tsrc/new [1].rs", "M\ttracked"]
    );
    let left_out = staged.left_out.unwrap();
    assert!(left_out.contains("4 file(s) in build"), "{left_out}");
    assert!(left_out.contains("1 new file(s) over"), "{left_out}");
    assert!(!left_out.contains("equal to"), "{left_out}");
    assert!(repo.join("web/node_modules/b/index.js").is_file());
}

#[test]
fn a_half_failed_merge_leaves_the_merged_branch_copies_out() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    let write = |path: &str, text: &str| std::fs::write(repo.join(path), text).unwrap();
    let tracked: Vec<String> = (1..=30).map(|n| format!("f{n:02}")).collect();
    git(&["init", "-q", "-b", "main"]);
    for name in &tracked {
        write(name, "one");
    }
    for name in ["mine", "staged", "reverted"] {
        write(name, "one");
    }
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "one"]);
    git(&["branch", "feature"]);
    for name in &tracked {
        write(name, "two");
    }
    write("staged", "two");
    write("added", "two");
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "two"]);
    let merged = git(&["rev-parse", "HEAD"]);
    git(&["checkout", "-q", "feature"]);
    git(&["commit", "-q", "--allow-empty", "-m", "own"]);
    git(&["checkout", "-q", "-b", "work"]);
    write("reverted", "before");
    git(&["commit", "-q", "-am", "reverted"]);

    // What a merge of main leaves when git aborts it half way.
    for name in &tracked {
        write(name, "two");
    }
    write("added", "two");
    write("staged", "two");
    git(&["add", "staged"]);
    // The user's own: an edit, a new file, and a file put back to an old copy.
    write("mine", "edit");
    write("user-new", "work");
    write("reverted", "one");

    let dirty: Vec<String> = tracked
        .iter()
        .cloned()
        .chain(["added", "staged", "mine", "user-new", "reverted"].map(String::from))
        .collect();
    let bytes = || -> Vec<Vec<u8>> {
        dirty
            .iter()
            .map(|n| std::fs::read(repo.join(n)).unwrap())
            .collect()
    };
    let before = bytes();
    let own = ["M\tmine", "M\treverted", "M\tstaged", "A\tuser-new"];
    let check = |staged: Staged| {
        let mut landed = staged.landed;
        landed.sort_by_key(|line| line.split('\t').next_back().map(str::to_string));
        assert_eq!(landed, own);
        let note = staged.left_out.unwrap();
        let want = format!("31 file(s) equal to refs/heads/main at {merged}");
        assert!(note.contains(&want), "{note}");
    };
    check(stage(&Tree::at(repo), None).unwrap());
    assert_eq!(bytes(), before);
    for name in tracked.iter().map(String::as_str).chain(["added"]) {
        assert_eq!(
            git(&["hash-object", name]),
            git(&["rev-parse", &format!("{merged}:{name}")])
        );
    }

    // The default branch moves on after the failed merge: the reflog has it.
    let tree = git(&["rev-parse", "HEAD^{tree}"]);
    let next = git(&["commit-tree", &tree, "-p", &merged, "-m", "three"]);
    git(&["update-ref", "refs/heads/main", &next]);
    git(&["reset", "-q"]);
    git(&["add", "staged"]);
    check(stage(&Tree::at(repo), None).unwrap());

    // Nothing but copies: nothing is staged, and the note says why.
    git(&["reset", "-q"]);
    for name in ["mine", "staged", "reverted"] {
        git(&["checkout", "-q", "--", name]);
    }
    std::fs::remove_file(repo.join("user-new")).unwrap();
    let staged = stage(&Tree::at(repo), None).unwrap();
    assert!(staged.landed.is_empty(), "{:?}", staged.landed);
    assert!(staged.left_out.unwrap().contains("31 file(s) equal to"));
    assert_eq!(git(&["diff", "--cached", "--name-only"]), "");
}
