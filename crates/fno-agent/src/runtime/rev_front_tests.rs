use super::*;
use std::process::Command;

fn words(w: &[&str]) -> Vec<String> {
    w.iter().map(|s| s.to_string()).collect()
}

fn repo_with_two_commits() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let git = |a: &[&str]| {
        let ok = Command::new("git")
            .args(a)
            .current_dir(dir.path())
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .stdout(Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {a:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(dir.path().join("f.txt"), "one\n").unwrap();
    git(&["add", "f.txt"]);
    git(&["commit", "-q", "-m", "a"]);
    git(&["tag", "v1"]);
    std::fs::write(dir.path().join("f.txt"), "two\n").unwrap();
    git(&["commit", "-q", "-am", "b"]);
    dir
}

#[test]
fn spec_splits_at_the_first_colon_and_refuses_flags() {
    assert_eq!(split_spec("v1:a/b:c.txt"), Some(("v1", "a/b:c.txt")));
    assert_eq!(split_spec("v1:"), None);
    assert_eq!(split_spec(":f.txt"), None);
    assert_eq!(split_spec("--output=x:f"), None);
    assert_eq!(split_spec("nocolon"), None);
}

#[test]
fn show_and_diff_read_real_history() {
    let repo = repo_with_two_commits();
    let run = |a: &[&str]| {
        let mut out = Vec::new();
        let code = run_in(repo.path(), &words(a), &mut out);
        (code, String::from_utf8(out).unwrap())
    };
    assert_eq!(run(&["show", "v1:f.txt"]), (0, "one\n".to_string()));
    assert_eq!(run(&["show", "v1:missing"]).0, 4);
    let (code, diff) = run(&["diff", "v1", "HEAD", "--", "f.txt"]);
    assert_eq!(code, 0);
    assert!(diff.contains("-one\n+two\n"), "diff body: {diff}");
    assert_eq!(
        run(&["diff", "v1", "HEAD", "--", "other.txt"]),
        (0, String::new())
    );
    assert_eq!(run(&["diff", "v1", "nope"]).0, 4);
}

#[test]
fn usage_errors_exit_three_and_unknown_word_exits_two() {
    let run = |a: &[&str]| run_in(Path::new("."), &words(a), &mut Vec::new());
    assert_eq!(run(&["show"]), 3);
    assert_eq!(run(&["show", "a", "b"]), 3);
    assert_eq!(run(&["diff", "only-one"]), 3);
    assert_eq!(run(&["diff", "-x", "HEAD"]), 3);
    assert_eq!(run(&["frobnicate"]), 2);
    assert_eq!(run(&["show", "--help"]), 0);
}
