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

/// The session's own plans dir (resolved from `.claude/settings.local.json`,
/// tier 1 of the `plans_content_dir` chain, which needs no git repo or
/// `work.workspaces` registration) is accepted even when no project is
/// registered - `crate::backlog::plans_dirs::plans_dirs` alone returns
/// nothing here, so this only passes with the session-dir half folded in
/// too. Mirrors `tests/hooks/test_plan_location_guard.sh`'s K2/I1 cases.
#[test]
fn accepted_plans_dirs_includes_the_unregistered_session_dir() {
    let dir = tmp("session-plans-dir");
    let plans = dir.join("myplans");
    fs::create_dir_all(&plans).unwrap();
    fs::create_dir_all(dir.join(".claude")).unwrap();
    fs::write(
        dir.join(".claude/settings.local.json"),
        r#"{"plansDirectory": "myplans"}"#,
    )
    .unwrap();
    let dirs = accepted_plans_dirs(dir.to_str().unwrap());
    let phys = std::fs::canonicalize(&plans).unwrap();
    assert!(
        dirs.contains(&phys),
        "expected {phys:?} among {dirs:?} (session dir dropped)"
    );
}

/// Lead finding (x-7d0d review): bash's `fno_plans_dirs_all` short-circuits
/// on `fno_plans_dir || return 1` - when the SESSION's own plans dir cannot
/// be resolved, the whole accepted set is empty, registered projects
/// included, so the guard fails open everywhere rather than enforcing
/// against a partial list.
#[test]
fn accepted_plans_dirs_is_empty_when_the_session_dir_is_unresolvable() {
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
}

const PLAN_FM: &str =
    "---\nnode: x-5349\nslug: some-plan\ntype: feature\nstatus: ready\n---\n\n# Plan\n";

#[test]
fn frontmatter_needs_node_slug_and_type_or_status() {
    assert!(has_plan_frontmatter(PLAN_FM));
    assert!(!has_plan_frontmatter(
        "---\nnode: x-1\nslug: s\n---\n# note\n"
    ));
}

#[test]
fn frontmatter_must_open_on_the_leading_line() {
    let body = "# Guide\n\nExample:\n\n---\nnode: x-1\nslug: s\ntype: feature\n---\n";
    assert!(!has_plan_frontmatter(body));
}

#[test]
fn frontmatter_requires_a_real_open() {
    assert!(!has_plan_frontmatter(""));
    assert!(!has_plan_frontmatter("# hello\n"));
}

#[test]
fn test_path_markers_cover_the_scaffolding_shapes() {
    assert!(is_test_path("cli/tests/fixtures/plans/sample.md"));
    assert!(is_test_path("a/testdata/b.md"));
    assert!(!is_test_path("docs/plans/thing.md"));
}

#[test]
fn under_is_a_descendant_test_not_a_prefix_guess() {
    assert!(under(
        Path::new("/vault/fno/plans/x.md"),
        Path::new("/vault/fno/plans")
    ));
    assert!(!under(
        Path::new("/vault/fno/plans-archive/x.md"),
        Path::new("/vault/fno/plans")
    ));
}

#[test]
fn full_reason_names_both_relocation_doors() {
    let r = full_reason("plan-location: `x` is outside.");
    assert!(r.contains("fno backlog get <node>"));
    assert!(r.contains("fno do plan path --slug"));
}
