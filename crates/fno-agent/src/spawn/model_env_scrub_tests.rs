use super::*;

fn env_of<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    move |k| {
        pairs
            .iter()
            .find(|(key, _)| *key == k)
            .map(|(_, v)| v.to_string())
    }
}

#[test]
fn poisoned_env_names_every_offender() {
    let get = env_of(&[
        ("ANTHROPIC_MODEL", "glm-5.2[1m]"),
        ("ANTHROPIC_DEFAULT_HAIKU_MODEL", "glm-4.5-air"),
    ]);
    let found = incoherent_model_env(&get);
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].0, "ANTHROPIC_MODEL");
    assert_eq!(found[1].0, "ANTHROPIC_DEFAULT_HAIKU_MODEL");
}

#[test]
fn scrub_settings_floors_exactly_the_dropped_vars() {
    // A bg serving session is forked with the DAEMON's env, so only this
    // file reaches it: it must floor each dropped var to "" (claude reads
    // an empty settings value as unset) under the agents tree, and the
    // write must be repeatable (content-addressed, same path twice).
    // The crate-wide env lock: FNO_AGENT_HOME is process-global and the
    // unit tests share one process.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let dir = std::env::temp_dir().join(format!(
        "fno-scrub-settings-{}-{}",
        std::process::id(),
        line!()
    ));
    std::env::set_var("FNO_AGENT_HOME", dir.join("agents"));
    // The machine's own Claude settings must not leak into the file.
    std::fs::create_dir_all(dir.join("empty-cfg")).unwrap();
    let prior_cfg = std::env::var_os("CLAUDE_CONFIG_DIR");
    std::env::set_var("CLAUDE_CONFIG_DIR", dir.join("empty-cfg"));
    let dropped = vec![
        ("ANTHROPIC_MODEL".to_string(), "glm-5.2[1m]".to_string()),
        (
            "ANTHROPIC_DEFAULT_HAIKU_MODEL".to_string(),
            "glm-4.5-air".to_string(),
        ),
    ];
    let path = write_scrub_settings(&dropped, &[], std::path::Path::new("/"))
        .expect("settings floor writes");
    let raw = std::fs::read_to_string(&path).unwrap();
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let env = v.get("env").unwrap().as_object().unwrap();
    assert_eq!(env.len(), 2);
    assert_eq!(env["ANTHROPIC_MODEL"], "");
    assert_eq!(env["ANTHROPIC_DEFAULT_HAIKU_MODEL"], "");
    assert!(
        v.get("autoCompactEnabled").is_some_and(|b| b.is_boolean()),
        "{raw}"
    );
    assert!(path.starts_with(dir.join("agents/route-settings")));
    assert_eq!(
        write_scrub_settings(&dropped, &[], std::path::Path::new("/")).unwrap(),
        path
    );
    std::env::remove_var("FNO_AGENT_HOME");
    match prior_cfg {
        Some(v) => std::env::set_var("CLAUDE_CONFIG_DIR", v),
        None => std::env::remove_var("CLAUDE_CONFIG_DIR"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn scrub_onto_clears_a_coherent_claim_when_no_overlay_restores_it() {
    // The env lock because scrub_onto reads std::env directly. The base is
    // pinned EMPTY (Anthropic's endpoint): a routed test shell exports a
    // foreign base, which is the hand-composed-route case and stands the
    // clear down on purpose.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let prior_base = std::env::var("ANTHROPIC_BASE_URL").ok();
    std::env::set_var("ANTHROPIC_BASE_URL", "");
    std::env::set_var("ANTHROPIC_MODEL", "claude-opus-4-8");
    let mut cmd = std::process::Command::new("claude");
    scrub_onto(&mut cmd, &[]);
    // get_envs reports env_remove as a (key, None) pair - assert the
    // POSITIVE marker: the key is present as explicitly removed.
    let removed: Vec<_> = cmd
        .get_envs()
        .filter(|(_, v)| v.is_none())
        .map(|(k, _)| k.to_string_lossy().to_string())
        .collect();
    std::env::remove_var("ANTHROPIC_MODEL");
    match prior_base {
        Some(v) => std::env::set_var("ANTHROPIC_BASE_URL", v),
        None => std::env::remove_var("ANTHROPIC_BASE_URL"),
    }
    assert!(removed.contains(&"ANTHROPIC_MODEL".to_string()));
}

#[test]
fn a_hand_composed_foreign_route_is_never_cleared() {
    // The inverse, positive: over a foreign base the ambient tier remap is
    // a working route the operator built in their shell (the headless
    // receipt resolves it as the spawn's real model), so the unrouted
    // clear stands down - no removal on the model key.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let prior_base = std::env::var("ANTHROPIC_BASE_URL").ok();
    std::env::set_var("ANTHROPIC_BASE_URL", "https://api.z.ai/api/anthropic");
    std::env::set_var("ANTHROPIC_DEFAULT_OPUS_MODEL", "glm-5.2");
    let mut cmd = std::process::Command::new("claude");
    scrub_onto(&mut cmd, &[]);
    let removed: Vec<_> = cmd
        .get_envs()
        .filter(|(_, v)| v.is_none())
        .map(|(k, _)| k.to_string_lossy().to_string())
        .collect();
    std::env::remove_var("ANTHROPIC_DEFAULT_OPUS_MODEL");
    match prior_base {
        Some(v) => std::env::set_var("ANTHROPIC_BASE_URL", v),
        None => std::env::remove_var("ANTHROPIC_BASE_URL"),
    }
    assert!(
        !removed.iter().any(|k| k.contains("MODEL")),
        "a hand-composed route must not be stripped, got removals {removed:?}"
    );
}

#[test]
fn a_proxy_url_with_an_embedded_url_resolves_the_proxys_own_host() {
    // base_url_host must split on the FIRST "://", matching Python's
    // split("://", 1)[-1]: a proxy URL that carries a second URL in its
    // path (https://gateway.corp/proxy/https://api.anthropic.com) is a
    // foreign endpoint at gateway.corp, not api.anthropic.com. Splitting
    // on the LAST "://" (rsplit) resolved the embedded host instead and
    // wrongly stripped a working routed model var.
    let get = env_of(&[
        ("ANTHROPIC_MODEL", "glm-5.2[1m]"),
        (
            "ANTHROPIC_BASE_URL",
            "https://gateway.corp.com/proxy/https://api.anthropic.com",
        ),
    ]);
    assert!(!base_url_is_anthropic(&get));
    assert!(incoherent_model_env(&get).is_empty());
}

#[test]
fn an_unrouted_child_never_inherits_the_route_stamp() {
    // AC7-HP: ambient stamp, no route in the overlay. The stamp joins the
    // unrouted clear (set-or-clear, never inherit) and rides the notice.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let prior = std::env::var(crate::codex_route::ROUTE_PROVIDER_ENV).ok();
    std::env::set_var(crate::codex_route::ROUTE_PROVIDER_ENV, "zai");
    let mut cmd = std::process::Command::new("claude");
    scrub_onto(&mut cmd, &[]);
    let removed: Vec<_> = cmd
        .get_envs()
        .filter(|(_, v)| v.is_none())
        .map(|(k, _)| k.to_string_lossy().to_string())
        .collect();
    match prior {
        Some(v) => std::env::set_var(crate::codex_route::ROUTE_PROVIDER_ENV, v),
        None => std::env::remove_var(crate::codex_route::ROUTE_PROVIDER_ENV),
    }
    assert!(
        removed.contains(&crate::codex_route::ROUTE_PROVIDER_ENV.to_string()),
        "route stamp must be held off an unrouted child, got removals {removed:?}"
    );
}
