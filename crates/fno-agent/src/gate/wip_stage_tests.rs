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
    assert!(repo.join("web/node_modules/b/index.js").is_file());
}
