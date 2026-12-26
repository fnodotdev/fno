// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;
use serde_json::json;
use std::fs;
use std::process::Command;

// Real git fixtures: the whole point is ancestry evidence, so every AC
// test builds a tiny clone + worktree with actual refs.

/// One git command, panicking on failure - fixtures abort the test loudly.
fn git_in(dir: &std::path::Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-C", dir.to_str().unwrap()])
        .args(args)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .output()
        .expect("git binary available");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A repo with one commit on main and a `cli/` fno source inside.
fn new_repo(dir: &std::path::Path) {
    fs::create_dir_all(dir).unwrap();
    git_in(dir, &["init", "-b", "main", "-q"]);
    fs::write(dir.join("f.txt"), "1\n").unwrap();
    git_in(dir, &["add", "-A"]);
    git_in(dir, &["commit", "-q", "-m", "c1"]);
}

/// A `cli/` source dir beside `crates/fno/Cargo.toml` naming the package
/// `fno`, inside the given root.
fn add_cli(dir: &std::path::Path) -> String {
    let cli = dir.join("cli");
    fs::create_dir_all(&cli).unwrap();
    let krate = dir.join("crates").join("fno");
    fs::create_dir_all(&krate).unwrap();
    fs::write(
        krate.join("Cargo.toml"),
        "[package]\nname = \"fno\"\nversion = \"0.0.0\"\n",
    )
    .unwrap();
    cli.to_string_lossy().into_owned()
}

/// Clone of `origin` plus a linked worktree at origin/main. Returns
/// (clone, worktree cli) paths; tests diverge the worktree by committing.
fn clone_with_worktree(base: &std::path::Path) -> (String, String) {
    let origin = base.join("origin");
    new_repo(&origin);
    add_cli(&origin);
    let clone = base.join("clone");
    git_in(
        base,
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    add_cli(&clone);
    let wt = base.join("wt");
    git_in(
        &clone,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature/x",
            wt.to_str().unwrap(),
        ],
    );
    let wt_cli = add_cli(&wt);
    (clone.to_string_lossy().into_owned(), wt_cli)
}

#[test]
fn ac1_err_divergent_implicit_worktree_refuses() {
    let base = tempfile::tempdir().unwrap();
    let (_clone, wt) = clone_with_worktree(&base.path().join("e1"));
    fs::write(std::path::Path::new(&wt).join("d.txt"), "x\n").unwrap();
    git_in(std::path::Path::new(&wt), &["add", "-A"]);
    git_in(
        std::path::Path::new(&wt),
        &["commit", "-q", "-m", "diverge"],
    );
    let a = resolve(&ResolveArgs {
        override_path: None,
        env_source: None,
        checkout: None,
        cache: None,
        candidate_paths: vec![wt.clone()],
    });
    assert_eq!(a.decision, Decision::Refuse);
    let refusal = a.refusal.unwrap();
    assert!(refusal.contains(&wt), "refusal names the path: {refusal}");
    assert!(refusal.contains("feature/x"), "names the branch: {refusal}");
    assert!(
        refusal.contains("--source"),
        "names the override: {refusal}"
    );
    assert!(
        refusal.contains("not an ancestor"),
        "names the divergence: {refusal}"
    );
}

#[test]
fn ac3_err_unproven_ancestry_refuses_and_names_instrument() {
    let base = tempfile::tempdir().unwrap();
    let (clone, wt) = clone_with_worktree(&base.path().join("e3"));
    git_in(
        std::path::Path::new(&clone),
        &["update-ref", "-d", "refs/remotes/origin/main"],
    );
    git_in(
        std::path::Path::new(&clone),
        &["symbolic-ref", "--delete", "refs/remotes/origin/HEAD"],
    );
    let a = resolve(&ResolveArgs {
        override_path: None,
        env_source: None,
        checkout: None,
        cache: None,
        candidate_paths: vec![wt.clone()],
    });
    assert_eq!(a.decision, Decision::Refuse);
    assert_eq!(a.ancestor, None);
    assert_eq!(a.eligibility, "ancestry_unknown");
    let refusal = a.refusal.unwrap();
    assert!(
        refusal.contains("could not be proven"),
        "names the gap: {refusal}"
    );
}

#[test]
fn ac3_hp_record_writes_legacy_plus_companion() {
    let base = tempfile::tempdir().unwrap();
    let (_clone, wt) = clone_with_worktree(&base.path().join("r1"));
    let a = resolve(&ResolveArgs {
        override_path: None,
        env_source: None,
        checkout: None,
        cache: None,
        candidate_paths: vec![wt.clone()],
    });
    let raw = serde_json::to_string(&a).unwrap();
    let cache = base.path().join("cache").join("source-path");
    let companion = base.path().join("cache").join("source-pin.json");
    let receipt =
        record_from_str(&raw, cache.to_str().unwrap(), companion.to_str().unwrap()).unwrap();
    // doctor_update's source_pin_call parses stdout as a JSON object; the
    // record receipt must satisfy that parse.
    assert!(receipt.is_object());
    assert_eq!(receipt["recorded"], json!(true));
    assert_eq!(receipt["companion"], json!(companion.to_str().unwrap()));
    assert_eq!(fs::read_to_string(&cache).unwrap(), format!("{wt}\n"));
    let pin: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&companion).unwrap()).unwrap();
    assert_eq!(pin["schema"], json!(1));
    assert!(!pin["recorded_at"].as_str().unwrap().is_empty());
    assert_eq!(pin["path"], json!(wt));
    assert_eq!(pin["worktree_kind"], json!("linked_worktree"));
    assert_eq!(pin["ancestor"], json!(true));
    assert_eq!(pin["eligibility"], json!("eligible"));
}

/// A main checkout whose main merged a local branch origin never merged
/// (the 2026-09-19 incident shape): origin/main pinned at the base commit,
/// then a --no-ff merge of a side branch. cli/ stays untracked throughout.
fn divergent_main_checkout(root: &std::path::Path) -> String {
    new_repo(root);
    let cli = add_cli(root);
    git_in(root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git_in(root, &["checkout", "-q", "-b", "side"]);
    fs::write(root.join("side.txt"), "x\n").unwrap();
    git_in(root, &["add", "side.txt"]);
    git_in(root, &["commit", "-q", "-m", "side"]);
    git_in(root, &["checkout", "-q", "main"]);
    git_in(root, &["merge", "-q", "--no-ff", "-m", "merge", "side"]);
    cli
}

#[test]
fn main_checkout_merged_unmerged_branch_refuses() {
    let base = tempfile::tempdir().unwrap();
    let cli = divergent_main_checkout(&base.path().join("m1"));
    let a = resolve(&ResolveArgs {
        override_path: None,
        env_source: None,
        checkout: None,
        cache: None,
        candidate_paths: vec![cli.clone()],
    });
    assert_eq!(a.decision, Decision::Refuse);
    assert_eq!(a.eligibility, "divergent");
    assert_eq!(a.worktree_kind, Some(WorktreeKind::MainCheckout));
    assert_eq!(a.ancestor, Some(false));
    let refusal = a.refusal.unwrap();
    assert!(refusal.contains(&cli), "refusal names the path: {refusal}");
    assert!(
        refusal.contains("main checkout"),
        "names the kind: {refusal}"
    );
    assert!(
        refusal.contains("not an ancestor"),
        "names the divergence: {refusal}"
    );
    assert!(
        refusal.contains("origin/main"),
        "names the remote ref: {refusal}"
    );
    assert!(
        refusal.contains("--source"),
        "names the override: {refusal}"
    );
    let guidance = a.guidance.unwrap();
    assert!(
        guidance.starts_with("update blocked:"),
        "guidance leads with the block: {guidance}"
    );
}

#[test]
fn checkout_outranks_dangling_cache() {
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("repo");
    new_repo(&root);
    let cli = add_cli(&root);
    let cache = base.path().join("gone").join("source-path");
    std::fs::create_dir_all(base.path().join("gone")).unwrap();
    std::fs::write(
        &cache,
        base.path()
            .join("noped")
            .join("cli")
            .to_string_lossy()
            .as_bytes(),
    )
    .unwrap();
    let a = resolve(&ResolveArgs {
        override_path: None,
        env_source: None,
        checkout: Some(cli.clone()),
        cache: Some(cache.to_string_lossy().into_owned()),
        candidate_paths: vec![],
    });
    assert_eq!(a.decision, Decision::Allow);
    assert_eq!(a.origin.as_deref(), Some("checkout"));
    assert_eq!(a.path, Some(cli.clone()));

    // Today's failure, pinned: no checkout bucket and the same dangling
    // cache answers no_source.
    let b = resolve(&ResolveArgs {
        override_path: None,
        env_source: None,
        checkout: None,
        cache: Some(cache.to_string_lossy().into_owned()),
        candidate_paths: vec![],
    });
    assert_eq!(b.eligibility, "no_source");
    assert!(
        b.refusal.unwrap().contains("inside an fno checkout"),
        "refusal names the new remedy"
    );
}

#[test]
fn cached_pin_without_pyproject_still_resolves_with_schema_marker() {
    // The Python deletion removed cli/pyproject.toml, the marker the
    // first validator required. A machine whose only evidence is a
    // cached pin on the post-deletion checkout must still resolve, and
    // every resolve reply must carry the schema marker the front's
    // stale-helper gate reads.
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("repo");
    fs::create_dir_all(&root).unwrap();
    let cli = add_cli(&root);
    let cache = base.path().join("install").join("source-path");
    fs::create_dir_all(cache.parent().unwrap()).unwrap();
    fs::write(&cache, cli.as_bytes()).unwrap();
    let a = resolve(&ResolveArgs {
        override_path: None,
        env_source: None,
        checkout: None,
        cache: Some(cache.to_string_lossy().into_owned()),
        candidate_paths: vec![],
    });
    assert_eq!(a.decision, Decision::Allow);
    assert_eq!(a.origin.as_deref(), Some("cache"));
    assert_eq!(a.path.as_deref(), Some(cli.as_str()));
    let v = serde_json::to_value(&a).unwrap();
    assert_eq!(
        v.get("schema"),
        Some(&serde_json::json!(PIN_SCHEMA)),
        "resolve replies carry the dialect marker"
    );
}

#[test]
fn pyproject_only_cli_is_not_a_source() {
    // A cli/ carrying only the Python-era pyproject.toml marker is not a
    // source: is_fno_source requires crates/fno/Cargo.toml beside it. A
    // close-probe built on the old marker alone once read the correct
    // no_source refusal as a resolver regression. The resolver was
    // right; this pins that reading.
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("repo");
    new_repo(&root);
    let cli = root.join("cli");
    fs::create_dir_all(&cli).unwrap();
    fs::write(cli.join("pyproject.toml"), "[project]\nname = \"fno\"\n").unwrap();
    let a = resolve(&ResolveArgs {
        override_path: None,
        env_source: None,
        checkout: Some(cli.to_string_lossy().into_owned()),
        cache: None,
        candidate_paths: vec![],
    });
    assert_eq!(a.decision, Decision::Refuse);
    assert_eq!(a.eligibility, "no_source");
    assert_eq!(a.path, None);
    assert_eq!(a.origin, None);
    assert!(
        a.refusal.unwrap().contains("inside an fno checkout"),
        "refusal names the run-it-inside remedy"
    );
}

#[test]
fn divergent_checkout_refuses_without_cache_fallback() {
    let base = tempfile::tempdir().unwrap();
    let (clone, wt) = clone_with_worktree(&base.path().join("w2"));
    // The clone's main commits past origin/main: HEAD is no longer an
    // ancestor. The worktree cache entry stays eligible throughout.
    fs::write(std::path::Path::new(&clone).join("new.txt"), "x\n").unwrap();
    git_in(std::path::Path::new(&clone), &["add", "new.txt"]);
    git_in(
        std::path::Path::new(&clone),
        &["commit", "-q", "-m", "ahead"],
    );
    let cache = base.path().join("w2").join("cache").join("source-path");
    std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
    std::fs::write(&cache, &wt).unwrap();
    let clone_cli = std::path::Path::new(&clone)
        .join("cli")
        .to_string_lossy()
        .into_owned();
    let a = resolve(&ResolveArgs {
        override_path: None,
        env_source: None,
        checkout: Some(clone_cli.clone()),
        cache: Some(cache.to_string_lossy().into_owned()),
        candidate_paths: vec![],
    });
    assert_eq!(a.decision, Decision::Refuse);
    assert_eq!(a.origin.as_deref(), Some("checkout"));
    assert_eq!(a.eligibility, "divergent");
    assert_eq!(a.path, Some(clone_cli));
}
