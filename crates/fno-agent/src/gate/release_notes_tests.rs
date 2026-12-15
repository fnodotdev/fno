// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;

fn git_env() -> std::process::Command {
    let mut cmd = std::process::Command::new("git");
    cmd.env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@e")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@e");
    cmd
}

/// A repo whose main is a chain of GitHub-style merge commits. Returns
/// (base, head).
fn merge_repo(dir: &Path, prs: &[(u64, &str)]) -> (String, String) {
    let run = |cmd: &mut std::process::Command| {
        let out = cmd.current_dir(dir).output().unwrap();
        assert!(
            out.status.success(),
            "git failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let mut cmd = git_env();
    cmd.args(["init", "-q", "-b", "main"]);
    run(&mut cmd);
    std::fs::write(dir.join("f.txt"), "x").unwrap();
    run(git_env().args(["add", "."]));
    run(git_env().args(["commit", "-qm", "init"]));
    let base = run(git_env().args(["rev-parse", "HEAD"]));
    for (pr, title) in prs {
        run(git_env().args(["checkout", "-q", "-b", &format!("p{pr}")]));
        std::fs::write(dir.join(format!("{pr}.txt")), pr.to_string()).unwrap();
        run(git_env().args(["add", "."]));
        run(git_env().args(["commit", "-qm", &format!("work #{pr}")]));
        run(git_env().args(["checkout", "-q", "main"]));
        let mut cmd = git_env();
        cmd.args([
            "merge",
            "--no-ff",
            "-q",
            "-m",
            &format!("Merge pull request #{pr} from u/feature/x-{pr}-thing"),
            "-m",
            title,
            &format!("p{pr}"),
        ]);
        run(&mut cmd);
    }
    let head = run(git_env().args(["rev-parse", "HEAD"]));
    (base, head)
}

fn prs_of(notes: &Value, key: &str) -> Vec<u64> {
    notes[key]
        .as_array()
        .map(|a| a.iter().filter_map(|l| l["pr"].as_u64()).collect())
        .unwrap_or_default()
}

/// The builder's whole contract in one declaration (the suite is
/// shrink-only): grouping with highlights excluded from their groups and
/// churn hidden, feat-lead when no feat exists, the chores fallback,
/// null degrades, the 60-merge window, origin URLs, and
/// case-insensitive type prefixes.
#[test]
fn release_notes_contract() {
    // Grouping, hiding, highlights, and the hidden count.
    let dir = tempfile::tempdir().unwrap();
    let (base, _head) = merge_repo(
        dir.path(),
        &[
            (101, "feat(mux): new sidebar"),
            (102, "test(board): cover the sorter"),
            (103, "docs: readme"),
            (104, "fix(agents): stop the crash"),
            (105, "feat(board): card rows"),
            (100, "chore: lint"),
        ],
    );
    let notes = build(&base, dir.path());
    assert_eq!(prs_of(&notes, "highlights"), [105, 101]);
    let areas: Vec<&str> = notes["groups"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|g| g["area"].as_str())
        .collect();
    assert_eq!(areas, ["agents"]);
    let agents = &notes["groups"][0]["lines"];
    assert_eq!(agents[0]["pr"], 104);
    assert_eq!(agents[0]["text"], "stop the crash");
    assert_eq!(agents[0]["url"], Value::Null);
    assert_eq!(notes["hidden_line"], "3 test/docs/ci/chore PRs hidden");

    // No feats: the first two visible lead.
    let dir = tempfile::tempdir().unwrap();
    let (base, _head) = merge_repo(
        dir.path(),
        &[
            (201, "fix(mux): pane restore order"),
            (202, "refactor(agents): fold the prober"),
            (203, "test: cover it"),
        ],
    );
    let notes = build(&base, dir.path());
    assert_eq!(prs_of(&notes, "highlights"), [202, 201]);
    assert_eq!(notes["hidden_line"], "1 test/docs/ci/chore PR hidden");

    // Only churn: the chores group IS the release.
    let dir = tempfile::tempdir().unwrap();
    let (base, _head) = merge_repo(
        dir.path(),
        &[(301, "test: cover it"), (302, "docs: readme")],
    );
    let notes = build(&base, dir.path());
    let areas: Vec<&str> = notes["groups"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|g| g["area"].as_str())
        .collect();
    assert_eq!(areas, ["chores"]);
    assert_eq!(notes["highlights"].as_array().map(Vec::len), Some(0));
    assert!(notes["hidden_line"].is_null());

    // Degrades: no parseable merges and a bad rev both answer null.
    let dir = tempfile::tempdir().unwrap();
    let (base, _head) = merge_repo(dir.path(), &[]);
    assert!(build(&base, dir.path()).is_null());
    assert!(build("deadbeefdead", dir.path()).is_null());

    // The 60-merge window names what it left out.
    let dir = tempfile::tempdir().unwrap();
    let prs: Vec<(u64, &str)> = (1..=65)
        .map(|n| (n, "feat(mux): fill the window"))
        .collect();
    let (base, _head) = merge_repo(dir.path(), &prs);
    let notes = build(&base, dir.path());
    let shown: usize = notes["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["lines"].as_array().map(Vec::len).unwrap_or(0))
        .sum::<usize>()
        + notes["highlights"].as_array().unwrap().len();
    assert!(shown <= 62, "window kept {shown} rows");
    let hidden_line = notes["hidden_line"].as_str().unwrap();
    assert!(
        hidden_line.contains("newest 60 of 65 merges shown"),
        "hidden_line: {hidden_line}"
    );

    // Origin remotes give every line a tappable URL; capitalized type
    // prefixes strip like their lowercase kin.
    run_git_ok(
        dir.path(),
        &["remote", "add", "origin", "git@github.com:o/r.git"],
    );
    assert_eq!(
        origin_pr_url_base(dir.path()).as_deref(),
        Some("https://github.com/o/r/pull")
    );
    run_git_ok(
        dir.path(),
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/o2/r2.git",
        ],
    );
    assert_eq!(
        origin_pr_url_base(dir.path()).as_deref(),
        Some("https://github.com/o2/r2/pull")
    );
    let dir = tempfile::tempdir().unwrap();
    let (base, _head) = merge_repo(dir.path(), &[(501, "Fix(mux): stop the crash")]);
    let notes = build(&base, dir.path());
    assert_eq!(notes["highlights"][0]["text"], "stop the crash");
}

fn run_git_ok(dir: &Path, args: &[&str]) {
    let out = git_env().args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success());
}
