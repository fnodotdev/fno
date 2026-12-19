// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;
use serde_json::json;

fn node(id: &str, typ: &str, slug: &str) -> Value {
    json!({"id": id, "type": typ, "slug": slug})
}

fn feature(id: &str, slug: &str) -> Value {
    node(id, "feature", slug)
}

// -- the parser -----------------------------------------------------------

#[test]
fn ids_never_match_a_partial_hex_prefix() {
    assert_eq!(node_ids("feature/x-aaaa-1234"), vec!["x-aaaa".to_string()]);
    assert_eq!(
        node_ids("x-5b667-fixes-x-bbbb"),
        vec!["x-5b667".to_string(), "x-bbbb".to_string()]
    );
    // Uppercase is not id body ([0-9a-f], not [0-9a-fA-F]): the hex run
    // stops at 'E', so "x-cccc" binds and the tail never reads as id.
    assert_eq!(node_ids("x-cccc-EF12"), vec!["x-cccc".to_string()]);
    // Dash-less minter shape: prefix + hex as one segment.
    assert_eq!(node_ids("feature/xbbbb"), vec!["xbbbb".to_string()]);
    assert_eq!(node_ids("xbbbb-fix"), vec!["xbbbb".to_string()]);
    assert!(node_ids("main").is_empty());
}

#[test]
fn sequential_ids_read_in_sequential_mode_only() {
    // Hex mode: a digit tail is prose, whatever its prefix.
    assert_eq!(
        node_ids_under("feature/t-12-mini", None),
        Vec::<String>::new()
    );
    assert_eq!(node_ids_under("x-15", None), Vec::<String>::new());
    // Sequential mode reads the configured prefix's digit tails.
    assert_eq!(
        node_ids_under("feature/t-12-mini", Some("t")),
        vec!["t-12".to_string()]
    );
    assert_eq!(node_ids_under("t-1", Some("t")), vec!["t-1".to_string()]);
    // Hex ids stay ids in a sequential project: renamed rows keep them.
    assert_eq!(
        node_ids_under("feature/x-aaaa-t-12", Some("t")),
        vec!["x-aaaa".to_string(), "t-12".to_string()]
    );
    // Shape refusals: a leading zero, an over-long digit run, another
    // prefix's token, and a word the digit tail never completes.
    assert_eq!(
        node_ids_under("feature/t-07-mini", Some("t")),
        Vec::<String>::new()
    );
    assert_eq!(
        node_ids_under("feature/t-123456789", Some("t")),
        Vec::<String>::new()
    );
    assert_eq!(
        node_ids_under("feature/u-9-mini", Some("t")),
        Vec::<String>::new()
    );
    assert_eq!(
        node_ids_under("feature/wave-1", Some("t")),
        Vec::<String>::new()
    );
    // The mint contract holds: id plus slug words, exactly one id.
    assert_eq!(
        node_ids_under("feature/t-12-rust-node", Some("t")),
        vec!["t-12".to_string()]
    );
}

// -- the kind map -----------------------------------------------------------

// -- the mint ---------------------------------------------------------------

#[test]
fn every_fixture_mint_round_trips_to_its_node() {
    let fixtures = [
        feature("x-aaaa", "install-channels-for-the-cli"),
        feature("x-aaaa", "fix-dead-beef"),
        feature("x-aaaa", "added-cache"),
        feature("x-aaaa", "extend-reverse-map-x-bbbb"),
        feature("x-bbbb", "bug-w3-x-dddd-unified-only"),
        feature("x-aaaa", "x-aaaa"),
        feature("x-aaaa", ""),
        node("x-eeee", "bug", "wrong-close-on-the-board"),
        node("x-eeee", "chore", "sweep-the-dead-minters"),
        node("xd863", "feature", "compact-legacy-id"),
    ];
    for row in fixtures {
        let name = mint(&row).unwrap();
        let id = row["id"].as_str().unwrap();
        assert_eq!(node_ids(&name), vec![id.to_string()], "for {name}");
    }
}

// -- accepted + resolve -----------------------------------------------------

fn git(cwd: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git ran");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn seed_repo() -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "t"]);
    std::fs::write(repo.join("f.py"), "x = 1\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "seed"]);
    (tmp, repo)
}

fn row_at(repo: &Path) -> Value {
    json!({"id": "x-eeee", "type": "feature", "slug": "some-work", "cwd": repo})
}

#[test]
fn resolve_prefers_local_then_origin_then_the_mint() {
    let (_tmp, repo) = seed_repo();
    let row = row_at(&repo);
    let minted = mint(&row).unwrap();
    // No refs: the mint.
    assert_eq!(resolve(&row).unwrap(), minted);

    // A local legacy branch is reused.
    git(&repo, &["branch", "feature/x-eeee"]);
    assert_eq!(resolve(&row).unwrap(), "feature/x-eeee");

    // Origin-only counts too; the local branch outranks it.
    git(
        &repo,
        &[
            "update-ref",
            "refs/remotes/origin/feature/x-eeee-some-work",
            "HEAD",
        ],
    );
    assert_eq!(resolve(&row).unwrap(), "feature/x-eeee");
    git(&repo, &["branch", "-D", "feature/x-eeee"]);
    assert_eq!(resolve(&row).unwrap(), "feature/x-eeee-some-work");
}

// -- the owner check ----------------------------------------------------------
