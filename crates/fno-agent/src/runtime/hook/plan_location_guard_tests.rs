use super::*;
use std::fs;

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "plg-test-{name}-{}-{}",
        std::process::id(),
        name.len()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

const PLAN_FM: &str =
    "---\nnode: x-5349\nslug: some-plan\ntype: feature\nstatus: ready\n---\n\n# Plan\n";

/// One test, several sections (test-audit net cap): cwd fallback, the
/// session-plans-dir union and its fail-open-empty case, frontmatter
/// detection, the test-path exemption, `under`, and `full_reason`.
#[test]
fn plan_location_guard_behaviors() {
    // A payload `cwd` that does not resolve to a directory at all falls
    // back to the hook process's own cwd, exactly like bash's
    // `[[ -n "$CWD" && -d "$CWD" ]] || CWD="$(pwd)"` - it must not crash,
    // and must not treat the bogus string itself as a real anchor.
    let payload = serde_json::json!({
        "tool_name": "Write",
        "cwd": "/no/such/directory/anywhere-x7q9z",
        "tool_input": {"file_path": "docs/plan.md", "content": "# not a plan\n"}
    })
    .to_string();
    let (code, out) = super::super::captured(&payload, || run(&[]));
    assert_eq!(code, 0);
    assert!(
        serde_json::from_str::<serde_json::Value>(&out).is_ok(),
        "expected valid JSON, got: {out}"
    );

    // The session's own plans dir (resolved from `.fno/config.toml`'s
    // `plans_dir`, the config tier of the `plans_content_dir` chain, which
    // needs no git repo or `work.workspaces` registration) is accepted even
    // when no project is registered - `crate::backlog::plans_dirs::plans_dirs`
    // alone returns nothing here, so this only passes with the session-dir
    // half folded in too. Mirrors `tests/hooks/test_plan_location_guard.sh`'s
    // K2/I1 cases.
    let dir = tmp("session-plans-dir");
    let plans = dir.join("myplans");
    fs::create_dir_all(&plans).unwrap();
    fs::create_dir_all(dir.join(".fno")).unwrap();
    fs::write(dir.join(".fno/config.toml"), "plans_dir = \"myplans\"\n").unwrap();
    let dirs = accepted_plans_dirs(dir.to_str().unwrap());
    let phys = std::fs::canonicalize(&plans).unwrap();
    assert!(
        dirs.contains(&phys),
        "expected {phys:?} among {dirs:?} (session dir dropped)"
    );

    // bash's `fno_plans_dirs_all` short-circuits on `fno_plans_dir || return 1`
    // - when the SESSION's own plans dir cannot be resolved, the whole
    // accepted set is empty, registered projects included, so the guard
    // fails open everywhere rather than enforcing against a partial list.
    let dir = tmp("session-dir-unresolvable");
    fs::create_dir_all(dir.join(".fno")).unwrap();
    // {vault} fails to resolve with obsidian disabled (the default), so the
    // session-dir tier of the chain errors and `plans_content_dir` is None.
    fs::write(
        dir.join(".fno/config.toml"),
        "plans_dir = \"{vault}/plans\"\n",
    )
    .unwrap();
    assert!(accepted_plans_dirs(dir.to_str().unwrap()).is_empty());

    assert!(has_plan_frontmatter(PLAN_FM));
    assert!(!has_plan_frontmatter(
        "---\nnode: x-1\nslug: s\n---\n# note\n"
    ));
    let body = "# Guide\n\nExample:\n\n---\nnode: x-1\nslug: s\ntype: feature\n---\n";
    assert!(!has_plan_frontmatter(body));
    assert!(!has_plan_frontmatter(""));
    assert!(!has_plan_frontmatter("# hello\n"));

    assert!(is_test_path("cli/tests/fixtures/plans/sample.md"));
    assert!(is_test_path("a/testdata/b.md"));
    assert!(!is_test_path("docs/plans/thing.md"));

    assert!(under(
        Path::new("/vault/fno/plans/x.md"),
        Path::new("/vault/fno/plans")
    ));
    assert!(!under(
        Path::new("/vault/fno/plans-archive/x.md"),
        Path::new("/vault/fno/plans")
    ));

    let r = full_reason("plan-location: `x` is outside.");
    assert!(r.contains("fno backlog get <node>"));
    assert!(r.contains("fno do plan path --slug"));
}
