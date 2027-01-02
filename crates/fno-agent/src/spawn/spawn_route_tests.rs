use super::*;

const CLAUDE_ONLY: &str = "--route zai/glm-5.3 requires the claude harness; got harness 'opencode' substrate 'thread'. A non-claude harness resolves its provider from its own config: pass --route '' to start without a route.";
const MALFORMED: &str =
    "--route takes 'provider,model' or a declared lane name; got 'no-such-lane'";

fn no_env(_: &str) -> Option<String> {
    None
}

#[test]
fn parse_target_matches_the_python_grammar() {
    assert_eq!(
        parse_target("ZAI/glm-5.3[1m]"),
        Some(("zai".into(), "glm-5.3[1m]".into()))
    );
    assert_eq!(
        parse_target("zai/z-ai/glm-5.3"),
        Some(("zai".into(), "z-ai/glm-5.3".into()))
    );
    assert_eq!(
        parse_target(" zai , glm-5.3 "),
        Some(("zai".into(), "glm-5.3".into()))
    );
    for bad in ["zai", "zai/", "/glm", "a,b,c", "zai/glm 5", "z ai,glm"] {
        assert_eq!(parse_target(bad), None, "{bad}");
    }
}

#[test]
fn refusals_copy_the_python_lane() {
    let cwd = std::env::temp_dir();
    let seam = |route, harness, substrate| route_seam(route, harness, substrate, &cwd, &no_env);
    assert_eq!(seam(None, "claude", "thread"), RouteSeam::None);
    assert_eq!(seam(Some(" "), "codex", "pane"), RouteSeam::None);
    assert_eq!(
        seam(Some("zai/glm-5.3"), "opencode", "thread"),
        RouteSeam::Refuse(CLAUDE_ONLY.into())
    );
    // codex: a thread shares one app-server, so only headless routes.
    assert_eq!(
            seam(Some("zai/glm-5.3"), "codex", "thread"),
            RouteSeam::Refuse(refused(
                "zai/glm-5.3",
                "codex carries a route on the headless lane only; got substrate 'thread'. Pass --as headless, or --route '' to start without a route"
            ))
        );
    // An anthropic-only vendor refuses on codex headless: unconfigured,
    // or a claude-lane record, depending on the host's config stack.
    assert!(matches!(
        seam(Some("deepseek/deepseek-chat"), "codex", "headless"),
        RouteSeam::Refuse(l) if l.starts_with("--route 'deepseek/deepseek-chat' refused (provider \"deepseek\"")
    ));
    assert_eq!(
        seam(Some("zai/glm-5.3"), "claude", "cloud"),
        RouteSeam::Refuse(refused("zai/glm-5.3", "the cloud lane carries no route"))
    );
    assert_eq!(
        seam(Some("no-such-lane"), "claude", "headless"),
        RouteSeam::Refuse(MALFORMED.into())
    );
    assert!(
        matches!(seam(Some("zai/"), "claude", "thread"), RouteSeam::Refuse(l) if l == MALFORMED.replace("'no-such-lane'", "'zai/'"))
    );
}

#[test]
fn a_role_on_another_harness_or_an_unrouted_role_takes_the_primary_model() {
    let cwd = std::env::temp_dir();
    assert_eq!(role_seam(None, "claude", &cwd, &no_env), RouteSeam::None);
    assert_eq!(
        role_seam(Some("tidy"), "codex", &cwd, &no_env),
        RouteSeam::None
    );
    assert_eq!(
        role_seam(Some("implement"), "claude", &cwd, &no_env),
        RouteSeam::None
    );
}

#[test]
fn an_unknown_vendor_refuses_with_the_builder_notice() {
    let cwd = std::env::temp_dir();
    match route_seam(
        Some("no-such-vendor/m-1"),
        "claude",
        "thread",
        &cwd,
        &no_env,
    ) {
        RouteSeam::Refuse(line) => {
            assert!(
                line.starts_with("--route 'no-such-vendor/m-1' refused ("),
                "{line}"
            );
            assert!(
                line.ends_with("); no worker launched, node stays dispatchable."),
                "{line}"
            );
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn a_bare_model_alias_route_names_the_provider_form() {
    let cwd = std::env::temp_dir();
    let RouteSeam::Refuse(line) = route_seam(Some("opus"), "claude", "thread", &cwd, &no_env)
    else {
        panic!("a bare alias is no route");
    };
    assert_eq!(
        line,
        "--route takes 'provider,model' or a declared lane name; got 'opus'; a bare model alias needs its provider: --route anthropic,opus"
    );
}
