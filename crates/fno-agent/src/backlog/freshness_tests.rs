// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;
use std::path::PathBuf;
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

fn init_repo(dir: &Path) {
    git(dir, &["init", "-q"], None);
    git(dir, &["config", "user.email", "t@example.com"], None);
    git(dir, &["config", "user.name", "t"], None);
}

fn commit(dir: &Path, path: &str, body: &str, msg: &str, date: &str) {
    let p = dir.join(path);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&p, body).unwrap();
    git(dir, &["add", path], None);
    git(dir, &["commit", "-q", "-m", msg], Some(date));
}

fn advance_main(dir: &Path) {
    git(dir, &["branch", "-f", "origin/main", "HEAD"], None);
}

fn head_sha(dir: &Path) -> String {
    git_out(dir, &["rev-parse", "HEAD"]).unwrap()
}

fn graph_with(dir: &Path, row: Value) -> PathBuf {
    let graph = dir.join("graph.json");
    crate::graph_store::seed_rows(&graph, &[row]).unwrap();
    graph
}

#[test]
fn a_changed_cited_path_reads_drifted_and_records_the_event() {
    let repo_dir = tempfile::tempdir().unwrap();
    init_repo(repo_dir.path());
    commit(
        repo_dir.path(),
        "src/a.rs",
        "one\n",
        "base",
        "2026-09-01T00:00:00Z",
    );
    git(repo_dir.path(), &["branch", "origin/main"], None);
    let plan_sha = head_sha(repo_dir.path());
    let plan_path = repo_dir.path().join("plan.md");
    std::fs::write(
        &plan_path,
        format!("---\ncode_index:\n  main_sha: {plan_sha}\n---\n\nedit `src/a.rs` now\n"),
    )
    .unwrap();
    commit(
        repo_dir.path(),
        "src/a.rs",
        "two\n",
        "touch",
        "2026-09-02T00:00:00Z",
    );
    advance_main(repo_dir.path());

    let store = tempfile::tempdir().unwrap();
    let graph = graph_with(
        store.path(),
        json!({"id": "x-1", "status": "ready", "created_at": "2026-09-01T00:00:00Z"}),
    );
    crate::paths::pin_test_claims_root(store.path());
    let events = store.path().join("events.jsonl");
    let code = run_report(
        &graph,
        repo_dir.path(),
        "x-1",
        Some(&plan_path),
        true,
        Some(&events),
    );
    assert_eq!(code, 0);
    let report = freshness_report(&graph, repo_dir.path(), "x-1", Some(&plan_path)).unwrap();
    assert_eq!(report["plan"]["verdict"], "drifted");
    assert!(report["plan"]["evidence"]
        .as_str()
        .unwrap()
        .contains("src/a.rs"));
    let _ = crate::event_store::import_all(&events);
    let rows =
        crate::event_store::query_events(&events, &crate::event_store::EventQuery::default())
            .unwrap_or_default();
    let verdict_row = rows
        .iter()
        .find(|r| r.line.contains(EVENT_KIND))
        .unwrap_or_else(|| panic!("no verdict event in {} rows", rows.len()));
    assert!(
        verdict_row.line.contains("\"node\":\"x-1\""),
        "row: {}",
        verdict_row.line
    );
    assert!(
        verdict_row.line.contains("\"premise\":\""),
        "row: {}",
        verdict_row.line
    );
}

#[test]
fn a_plan_without_a_main_sha_reads_unmeasured_and_exits_zero() {
    let repo_dir = tempfile::tempdir().unwrap();
    init_repo(repo_dir.path());
    commit(
        repo_dir.path(),
        "src/a.rs",
        "one\n",
        "base",
        "2026-09-01T00:00:00Z",
    );
    advance_main(repo_dir.path());
    let plan_path = repo_dir.path().join("plan.md");
    std::fs::write(&plan_path, "---\nstatus: ready\n---\n\nedit `src/a.rs`\n").unwrap();

    let store = tempfile::tempdir().unwrap();
    crate::paths::pin_test_claims_root(store.path());
    let graph = graph_with(store.path(), json!({"id": "x-1", "status": "ready"}));
    let report = freshness_report(&graph, repo_dir.path(), "x-1", Some(&plan_path)).unwrap();
    assert!(report["plan"]["verdict"]
        .as_str()
        .unwrap()
        .starts_with("unmeasured:"));
    assert_eq!(
        run_report(
            &graph,
            repo_dir.path(),
            "x-1",
            Some(&plan_path),
            false,
            None
        ),
        0
    );
    // The body form records main_sha in the `## Gate records` fence.
    let fence = "---\nstatus: ready\n---\n\n## Gate records\n\n```yaml\ncode_index:\n  main_sha: abc1234\n  providers: []\n```\n";
    assert_eq!(frontmatter_main_sha(fence).as_deref(), Some("abc1234"));
}

#[test]
fn main_matches_names_commits_since_filing_that_read_like_the_node() {
    let repo_dir = tempfile::tempdir().unwrap();
    init_repo(repo_dir.path());
    commit(
        repo_dir.path(),
        "a",
        "1",
        "fix(spawn): lane walk skips a down local server",
        "2026-09-01T00:00:00Z",
    );
    commit(
        repo_dir.path(),
        "b",
        "2",
        "fix(spawn): lane walk skips a down local server again",
        "2026-11-02T00:00:00Z",
    );
    commit(
        repo_dir.path(),
        "c",
        "3",
        "chore(docs): reword the colour table intro",
        "2026-11-03T00:00:00Z",
    );
    commit(
        repo_dir.path(),
        "d",
        "4",
        "feat(x): unrelated words here\n\nFixes x-aaaa0001",
        "2026-11-04T00:00:00Z",
    );
    advance_main(repo_dir.path());
    let row = json!({
        "id": "x-aaaa0001",
        "title": "Spawn lane walk should skip a down local server",
        "details": "the walk stalls when the local server is down",
        "created_at": "2026-10-01T00:00:00+00:00",
    });
    let found = main_matches(repo_dir.path(), &row, 3);
    let subjects: Vec<&str> = found.iter().map(|m| m.subject.as_str()).collect();
    assert_eq!(
        subjects,
        [
            "feat(x): unrelated words here",
            "fix(spawn): lane walk skips a down local server again"
        ],
        "an id mention ranks first, a pre-filing commit and an unrelated one drop"
    );
}
