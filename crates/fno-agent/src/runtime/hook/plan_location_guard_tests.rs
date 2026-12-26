use super::*;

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
