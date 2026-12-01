use super::*;

#[test]
fn surface_rules_answer_in_order() {
    let one = |s: &str| vec![s.to_string()];
    assert_eq!(
        refusal_surface(Some("style_lint"), Some("fno agent mail send"), "", &[]),
        "help:fno agent mail send"
    );
    assert_eq!(
        refusal_surface(Some("usage_error"), Some("gh pr view"), "", &[]),
        "report-only",
        "a non-fno command is nobody's surface to fix"
    );
    assert_eq!(
        refusal_surface(
            Some("hook"),
            Some("fno mail send"),
            "hook:graphql reserve",
            &[]
        ),
        "gate:graphql reserve"
    );
    assert_eq!(
        refusal_surface(
            Some("hook"),
            Some("fno mail send"),
            "hook:graphql reserve",
            &one("fno:review")
        ),
        "skill:fno:review",
        "a dominant active skill outranks the gate tag"
    );
    assert_eq!(
        refusal_surface(
            Some("permission"),
            None,
            "",
            &["".to_string(), "".to_string()]
        ),
        "instructions:permissions"
    );
    assert_eq!(
        refusal_surface(Some("tool_use_error"), Some("Grep"), "", &[]),
        "instructions:Grep"
    );
    assert_eq!(
        refusal_surface(None, Some("fno mail send"), "", &[]),
        "report-only"
    );
    assert_eq!(
        refusal_surface(Some("hook"), None, "no tag here", &[]),
        "unresolved"
    );
    // Half: 2 of 3 rows hold the skill, so it wins; 1 of 3 does not.
    let skills = vec![
        "fno:review".to_string(),
        "fno:review".to_string(),
        String::new(),
    ];
    assert_eq!(
        refusal_surface(Some("permission"), None, "", &skills),
        "skill:fno:review"
    );
}
