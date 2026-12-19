use super::*;

#[test]
fn parse_target_splits_first_slash_and_rejects_whitespace() {
    assert_eq!(
        parse_target("zai/glm-5.3[1m]"),
        Some(("zai".into(), "glm-5.3[1m]".into()))
    );
    assert_eq!(
        parse_target("zai/z-ai/glm-5.3"),
        Some(("zai".into(), "z-ai/glm-5.3".into()))
    );
    assert_eq!(
        parse_target("zai,glm-5.3"),
        Some(("zai".into(), "glm-5.3".into()))
    );
    assert_eq!(parse_target("zai/"), None);
    assert_eq!(parse_target("no separator"), None);
    assert_eq!(parse_target("z ai/m"), None);
}

#[test]
fn roles_overlay_config_over_builtins() {
    let block = json!({"roles": {"BUILD": "zai/glm-5.2", "tidy": "zai/glm-4.6"}});
    let eff = effective_roles(&block);
    assert_eq!(eff["build"], "zai/glm-5.2");
    assert_eq!(eff["tidy"], "zai/glm-4.6");
    assert_eq!(eff["coordinate"], "zai,glm-5.3");
}

#[test]
fn quote_matches_shlex() {
    assert_eq!(quote_shell("zk-golden"), "zk-golden");
    assert_eq!(quote_shell("a b"), "'a b'");
    assert_eq!(quote_shell("it's"), "'it'\\''s'");
}
