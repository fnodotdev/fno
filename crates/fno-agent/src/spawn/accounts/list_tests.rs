use super::*;

#[test]
fn a_route_or_a_base_url_names_the_provider_and_a_plain_key_names_none() {
    let env = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    };
    let vendor = |url: &str| url.contains("z.ai").then(|| "zai".to_string());
    let got = |route, env| record_provider(route, env, &vendor);
    assert_eq!(got(Some("deepseek/v3"), None).as_deref(), Some("deepseek"));
    let zai = env(&[("ANTHROPIC_BASE_URL", "https://z.ai.example/anthropic")]);
    assert_eq!(got(None, Some(&zai)).as_deref(), Some("zai"));
    let bedrock = env(&[("CLAUDE_CODE_USE_BEDROCK", "1")]);
    assert_eq!(got(None, Some(&bedrock)).as_deref(), Some("bedrock"));
    let plain = env(&[("ANTHROPIC_API_KEY", "k")]);
    assert_eq!(got(None, Some(&plain)), None);
    assert_eq!(got(Some(" "), None), None);
}

#[test]
fn a_saved_claude_login_names_its_plan_and_tier() {
    let blob = |sub: &str, tier: &str| json!({"claudeAiOauth": {"subscriptionType": sub, "rateLimitTier": tier}});
    let max = blob("max", "default_claude_max_20x");
    assert_eq!(claude_plan(&max).as_deref(), Some("Max 20x"));
    let pro = blob("pro", "default_claude_ai");
    assert_eq!(claude_plan(&pro).as_deref(), Some("Pro"));
    assert_eq!(
        claude_plan(&json!({"claudeAiOauth": {"accessToken": "t"}})),
        None
    );
}
