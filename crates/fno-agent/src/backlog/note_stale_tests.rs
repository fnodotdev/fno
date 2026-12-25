// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;
use std::process::Command;

fn git(dir: &Path, args: &[&str], env_date: Option<&str>) {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir).args(args);
    if let Some(d) = env_date {
        cmd.env("GIT_COMMITTER_DATE", d).env("GIT_AUTHOR_DATE", d);
    }
    let out = cmd.output().expect("git");
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

fn committed_plan(dir: &Path, date: &str) -> std::path::PathBuf {
    git(dir, &["init", "-q"], None);
    git(dir, &["config", "user.email", "t@example.com"], None);
    git(dir, &["config", "user.name", "t"], None);
    let plan = dir.join("plan.md");
    std::fs::write(&plan, "# plan\n").unwrap();
    git(dir, &["add", "plan.md"], None);
    git(dir, &["commit", "-q", "-m", "plan"], Some(date));
    plan
}

fn graph_with(dir: &Path, row: Value) -> std::path::PathBuf {
    let graph = dir.join("graph.json");
    crate::graph_store::seed_rows(&graph, &[row]).unwrap();
    graph
}

#[test]
fn a_note_newer_than_the_commit_is_stale_on_the_commit_basis() {
    let repo = tempfile::tempdir().unwrap();
    let plan = committed_plan(repo.path(), "2026-09-01T00:00:00Z");
    let store = tempfile::tempdir().unwrap();
    let graph = graph_with(
        store.path(),
        json!({"id": "x-1", "progress_notes": [
            {"ts": "2026-08-01T00:00:00Z", "note": "old"},
            {"ts": "2026-09-02T00:00:00Z", "note": "new"},
        ]}),
    );
    let r = stale_report(&graph, "x-1", &plan).unwrap();
    assert_eq!(r["stale"], true);
    assert_eq!(r["basis"], "commit");
    assert_eq!(r["newer_notes"], 1);
}
