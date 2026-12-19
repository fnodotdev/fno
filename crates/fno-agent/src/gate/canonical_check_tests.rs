use super::*;
use std::path::PathBuf;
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

fn commit_file(dir: &Path, name: &str, body: &str, msg: &str) {
    std::fs::write(dir.join(name), body).unwrap();
    git(dir, &["add", name]);
    git(dir, &["commit", "-q", "-m", msg]);
}

/// bare origin + `canonical` clone pinned to `main`. Returns the temp dir
/// (must outlive the paths) and the canonical path.
struct Repo {
    _tmp: tempfile::TempDir,
    canonical: PathBuf,
}

fn repo_with_origin() -> Repo {
    let tmp = tempfile::tempdir().unwrap();
    let origin = tmp.path().join("origin.git");
    git(tmp.path(), &["init", "--bare", "-q", "origin.git"]);
    let st = Command::new("git")
        .arg("--git-dir")
        .arg(&origin)
        .args(["symbolic-ref", "HEAD", "refs/heads/main"])
        .status()
        .unwrap();
    assert!(st.success());
    let seed = tmp.path().join("seed");
    git(
        tmp.path(),
        &["clone", "-q", &origin.to_string_lossy(), "seed"],
    );
    git(&seed, &["config", "user.email", "t@t"]);
    git(&seed, &["config", "user.name", "t"]);
    commit_file(&seed, "base.md", "base", "base");
    git(&seed, &["push", "-q", "origin", "main"]);
    let canonical = tmp.path().join("canonical");
    git(
        tmp.path(),
        &["clone", "-q", &origin.to_string_lossy(), "canonical"],
    );
    git(&canonical, &["config", "user.email", "t@t"]);
    git(&canonical, &["config", "user.name", "t"]);
    Repo {
        _tmp: tmp,
        canonical,
    }
}

fn payload_files(files: &[&str]) -> Vec<String> {
    files.iter().map(|f| f.to_string()).collect()
}

#[test]
fn a_plain_repo_is_its_own_canonical_and_a_worktree_is_not() {
    let r = repo_with_origin();
    assert!(is_canonical_checkout(&r.canonical));
    let wt = r.canonical.parent().unwrap().join("wt");
    let wt_str = wt.to_string_lossy().into_owned();
    git(
        &r.canonical,
        &["worktree", "add", "-q", "-b", "feature/x", &wt_str],
    );
    assert!(!is_canonical_checkout(&wt));
}

#[test]
fn overlap_refuses_with_the_attributed_stash_line() {
    let r = repo_with_origin();
    commit_file(&r.canonical, "AGENTS.md", "old", "agents");
    std::fs::write(r.canonical.join("AGENTS.md"), "edited").unwrap();
    std::fs::write(r.canonical.join(".candidate.50371"), "").unwrap();
    let p = probe(&r.canonical, false);
    let refusal = build_refusal(
        &r.canonical,
        &payload_files(&["AGENTS.md"]),
        Some(1924),
        Some(&"a".repeat(40)),
        &p,
    );
    let refusal = refusal.unwrap();
    assert!(refusal.contains("canonical checkout is dirty"));
    assert!(refusal.contains("-- 'AGENTS.md'"));
    assert!(!refusal.contains(".candidate.50371"));
    assert!(refusal.contains("stash push -u -m \"fno post-merge sync"));
    assert!(refusal.contains("PR #1924"));
}

#[test]
fn ahead_refusal_names_the_commit_and_a_reset_keep_recovery() {
    let r = repo_with_origin();
    commit_file(&r.canonical, "local.md", "x", "local work");
    let p = probe(&r.canonical, false);
    let refusal = build_refusal(&r.canonical, &[], Some(1924), Some(&"a".repeat(40)), &p);
    let refusal = refusal.unwrap();
    assert!(refusal.contains("is 1 ahead of origin/main - the pull cannot fast-forward"));
    assert!(refusal.contains("local commits: "));
    assert!(refusal.contains("local work"));
    assert!(refusal.contains("branch rescue/canonical-"));
    assert!(refusal.contains("reset --keep origin/main"));
}

#[test]
fn a_detached_head_recovery_uses_branch_force_not_a_checkout() {
    let r = repo_with_origin();
    let base = git_out(&r.canonical, &["rev-parse", "HEAD"], 10).unwrap();
    git(&r.canonical, &["checkout", "-q", "--detach", &base]);
    let p = probe(&r.canonical, false);
    assert_eq!(p.head_branch, None);
    let recovery = ahead_recovery(&r.canonical, &p);
    assert!(recovery.contains("branch -f main origin/main"));
    assert!(!recovery.contains("reset --keep"));
}

#[test]
fn the_answer_carries_the_contract_keys() {
    let r = repo_with_origin();
    let answer = build_answer(&json!({ "canonical": r.canonical.to_string_lossy() }));
    for key in [
        "default_branch",
        "head_branch",
        "ahead",
        "behind",
        "ahead_commits",
        "dirty",
        "blocking",
        "refusal",
        "notes",
    ] {
        assert!(answer.get(key).is_some(), "missing key {key}");
    }
    assert_eq!(answer["refusal"], Value::Null);
    assert_eq!(answer["default_branch"], "main");
}

/// Advance origin by two commits through the seed clone (older touches
/// `f1`, newest touches `f2`) and fetch in `canonical`, so the probe sees
/// behind 2 with a two-path incoming range.
fn advance_origin_two_commits(r: &Repo) {
    let seed = r.canonical.parent().unwrap().join("seed");
    commit_file(&seed, "f1", "v1", "older touches f1");
    commit_file(&seed, "f2", "v2", "newest touches f2");
    git(&seed, &["push", "-q", "origin", "main"]);
    git(&r.canonical, &["fetch", "-q", "origin"]);
}

#[test]
fn incoming_dirt_from_an_older_merge_blocks() {
    let r = repo_with_origin();
    advance_origin_two_commits(&r);
    std::fs::write(r.canonical.join("f1"), "dirty").unwrap();
    std::fs::write(r.canonical.join("f3"), "dirty").unwrap();
    let p = probe(&r.canonical, false);
    assert_eq!(p.behind, Some(2));
    let refusal = build_refusal(
        &r.canonical,
        &payload_files(&["f2"]),
        Some(7),
        Some(&"a".repeat(40)),
        &p,
    );
    let refusal = refusal.unwrap();
    assert!(refusal.contains("-- 'f1'"));
    assert!(!refusal.contains("'f3'"));
}
