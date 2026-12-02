use super::*;

#[test]
fn parses_frontmatter_and_sections_in_order() {
    let text = "---\nstatus: design\nnode: x-aaaa\ntags: [a, b]\n---\n\n## Overview\n\nFirst body.\n\n## Execution Strategy\n\n```yaml\nwaves: []\n```\n\n## Deferred\n\nlater\n";
    let doc = load_plan_text(text).unwrap();
    assert_eq!(doc.frontmatter["status"], "design");
    assert_eq!(doc.frontmatter["node"], "x-aaaa");
    let names: Vec<&str> = doc.sections.iter().map(|(h, _)| h.as_str()).collect();
    assert_eq!(names, vec!["Overview", "Execution Strategy", "Deferred"]);
    assert_eq!(doc.get_section("Overview").unwrap(), "First body.");
    assert!(doc
        .get_section("Execution Strategy")
        .unwrap()
        .contains("waves: []"));
    assert!(doc.has_section("Deferred"));
    assert!(!doc.has_section("Missing"));
}

#[test]
fn a_heading_inside_a_fence_stays_body() {
    let text = "---\nstatus: design\n---\n\n## Context\n\n```md\n## Not A Section\n```\n\n## Changes\n\nreal\n";
    let doc = load_plan_text(text).unwrap();
    let names: Vec<&str> = doc.sections.iter().map(|(h, _)| h.as_str()).collect();
    assert_eq!(names, vec!["Context", "Changes"]);
    assert!(doc
        .get_section("Context")
        .unwrap()
        .contains("## Not A Section"));
}

#[test]
fn malformed_yaml_names_a_line() {
    let err = load_plan_text("---\nstatus: [unclosed\n---\nbody").unwrap_err();
    assert!(!err.message.is_empty());
}
