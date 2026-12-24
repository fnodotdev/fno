// Test harness: these children are short local git calls; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;

#[test]
fn one_batch_counts_like_git_does_and_a_head_it_cannot_read_has_no_count() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let git = |dir: &Path, args: &[&str]| -> String {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let commit = |dir: &Path, text: &str| {
        git(dir, &["commit", "-q", "--allow-empty", "-m", text]);
    };
    git(&repo, &["init", "-q", "-b", "main"]);
    commit(&repo, "one");
    git(&repo, &["worktree", "add", "-q", "-b", "side", "../side"]);
    git(&repo, &["worktree", "add", "-q", "-b", "work", "../work"]);
    commit(&tmp.path().join("side"), "side");
    let work = tmp.path().join("work");
    commit(&work, "work");
    git(&work, &["merge", "-q", "--no-ff", "-m", "merge", "side"]);
    commit(&repo, "two");

    let mut listing = git(&repo, &["worktree", "list", "--porcelain"]);
    let paths: Vec<String> = listing
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .map(str::to_string)
        .collect();
    listing.push_str(&format!("\n\nworktree /lost\nHEAD {}\n", "1".repeat(40)));

    let heads = Heads::read(&repo, &listing);
    let counts = heads.beyond(&repo, "main");
    let by_git: HashMap<String, i64> = paths
        .iter()
        .map(|path| {
            let count = git(
                Path::new(path),
                &["rev-list", "--count", "HEAD", "--not", "main"],
            );
            (path.clone(), count.parse().unwrap())
        })
        .collect();
    assert_eq!(counts, by_git);
    let mut sizes: Vec<i64> = counts.into_values().collect();
    sizes.sort();
    assert_eq!(sizes, [0, 1, 3]);
    assert!(paths.iter().all(|path| heads.age(path).is_some()));
    assert_eq!(heads.age("/lost"), None);
    assert!(heads.beyond(&repo, "no-such-base").is_empty());
}
