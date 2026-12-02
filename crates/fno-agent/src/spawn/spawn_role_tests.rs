use super::*;

fn block(enabled: bool, extra: &[(&str, &str)]) -> RoutingBlock {
    let mut roles: BTreeMap<String, String> = DEFAULT_ROUTED_ROLES
        .iter()
        .map(|r| (r.to_string(), format!("zai,{DEFAULT_SECONDARY_MODEL}")))
        .collect();
    for (k, v) in extra {
        roles.insert(k.to_string(), v.to_string());
    }
    RoutingBlock { enabled, roles }
}

fn none(_: &str) -> Result<Business, String> {
    Ok(Business::NotFound)
}

fn no_env(_: &str) -> Option<String> {
    None
}

#[test]
fn a_protected_role_never_routes_and_says_so() {
    let mut notes = Vec::new();
    let got = resolve_with(
        " Implement ",
        &block(true, &[("implement", "zai/glm-5.3")]),
        &std::env::temp_dir(),
        &no_env,
        &mut notes,
        &none,
    );
    assert_eq!(got, Ok(None));
    assert_eq!(
        notes,
        vec!["protected-role(implement) floor=high; never routed to a secondary provider"]
    );
}

#[test]
fn an_unrouted_or_disabled_role_launches_on_the_primary_model() {
    let cwd = std::env::temp_dir();
    let mut notes = Vec::new();
    assert_eq!(
        resolve_with("lead", &block(true, &[]), &cwd, &no_env, &mut notes, &none),
        Ok(None)
    );
    assert_eq!(
        resolve_with("tidy", &block(false, &[]), &cwd, &no_env, &mut notes, &none),
        Ok(None)
    );
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn a_blocked_business_role_refuses_before_the_guard() {
    let blocked = |_: &str| -> Result<Business, String> { Err("blocked line".into()) };
    let mut notes = Vec::new();
    let got = resolve_with(
        "implement",
        &block(true, &[]),
        &std::env::temp_dir(),
        &no_env,
        &mut notes,
        &blocked,
    );
    assert_eq!(got, Err("blocked line".into()));
}

#[test]
fn a_business_projection_completes_from_the_legacy_table_or_refuses() {
    let b = block(true, &[]);
    let hint = |p: Option<&str>, m: Option<&str>| Business::Hint {
        provider: p.map(str::to_string),
        model: m.map(str::to_string),
    };
    assert_eq!(
        target("tidy", &b, hint(Some(""), Some("glm-5.2"))),
        Ok(Some(("zai".into(), "glm-5.2".into())))
    );
    assert_eq!(
        target("tidy", &b, Business::Unrouted),
        Ok(None),
        "a role with no projection routes nowhere"
    );
    assert_eq!(
        target("writer", &b, hint(Some("zai"), None)),
        Err(
            "resolved business role 'writer' has an incomplete routing projection: \
                 missing model; no configured legacy target can complete it; no worker launched"
                .into()
        )
    );
}
