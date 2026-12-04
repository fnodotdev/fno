use super::*;

/// The writer resolves its state root from the env (FNO_STATE_DIR, then
/// config, then $HOME/.fno); a test that writes pins it under the claims
/// env lock, so the sandbox never touches the real state root.
fn state_pin(
    root: &Path,
) -> (
    std::sync::MutexGuard<'static, ()>,
    Option<std::ffi::OsString>,
) {
    let guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let saved = std::env::var_os("FNO_STATE_DIR");
    std::env::set_var("FNO_STATE_DIR", root);
    (guard, saved)
}

fn state_restore(saved: Option<std::ffi::OsString>) {
    match saved {
        Some(v) => std::env::set_var("FNO_STATE_DIR", v),
        None => std::env::remove_var("FNO_STATE_DIR"),
    }
}

fn env_of(pairs: &[(&str, &str)]) -> Map<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), json!(v)))
        .collect()
}

/// The whole-host table the Python side pinned as
/// test_deny_matches_the_whole_host: a substring test got both ends wrong.
#[test]
fn the_deny_decision_parses_the_whole_host() {
    let rows: Vec<(&str, bool)> = vec![
        ("https://api.anthropic.com", false),
        ("https://api.anthropic.com/v1", false),
        ("HTTPS://API.ANTHROPIC.COM", false),
        ("api.anthropic.com", false),
        ("https://api.anthropic.com:443", false),
        // A host that merely STARTS with Anthropic's is somebody else's.
        ("https://api.anthropic.com.proxy.example", true),
        ("https://evil.example/api.anthropic.com", true),
        ("https://api.z.ai/api/anthropic", true),
        ("", false),
    ];
    for (base_url, denied) in rows {
        let got = foreign_endpoint_tool_denies(&env_of(&[("ANTHROPIC_BASE_URL", base_url)]));
        assert_eq!(got.is_empty(), !denied, "{base_url}");
    }
}

#[test]
fn rules_ride_the_settings_file_and_a_plain_lane_keeps_its_own_auth_env() {
    let rules = crate::spawn::auto_approve::Rules {
        allow: vec!["Read(//w/**)".into()],
        ask: vec!["Edit(//w/**/.git)".into()],
    };
    let bytes = payload_bytes(&Map::new(), None, &rules);
    let doc: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        doc.pointer("/permissions/allow"),
        Some(&json!(["Read(//w/**)"]))
    );
    assert_eq!(
        doc.pointer("/permissions/ask"),
        Some(&json!(["Edit(//w/**/.git)"]))
    );
    let none = Map::new();
    // The spawn's REAL command rules ride the payload too: the review
    // emitter's allow rule (D3750) must reach the settings file a native
    // lane writes, not only the Rules struct. A rule that stops at the
    // struct is a grant the worker never sees.
    let real = crate::spawn::auto_approve::command_rules(None);
    let real_bytes = payload_bytes(
        &Map::new(),
        None,
        &crate::spawn::auto_approve::Rules {
            allow: real,
            ask: vec![],
        },
    );
    let real_doc: Value = serde_json::from_slice(&real_bytes).unwrap();
    let real_allow = real_doc
        .pointer("/permissions/allow")
        .and_then(Value::as_array)
        .expect("the payload carries the allow list");
    for rule in crate::spawn::auto_approve::EXTRA_ALLOW_RULES {
        assert!(
            real_allow.iter().any(|r| r.as_str() == Some(rule)),
            "the composed payload drops {rule}"
        );
    }
    let env = env_for_write(&none, &none, false, true).expect("rules alone owe a file");
    assert!(env.is_empty(), "no scrub floor on a plain lane");
    assert!(
        env_for_write(&none, &none, false, false).is_none(),
        "nothing to write"
    );
    let route = env_of(&[("ANTHROPIC_MODEL", "glm-5.2")]);
    assert!(env_for_write(&route, &none, false, false).is_some());
    let root = tempfile::tempdir().unwrap();
    let (guard, saved) = state_pin(root.path());
    let ask = WriteAsk {
        env,
        sandbox: None,
        alias: None,
        session: None,
        rules,
    };
    let path = write(&ask, root.path()).unwrap().path;
    let doc: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(doc.pointer("/env"), Some(&json!({})));
    assert_eq!(
        doc.pointer("/permissions/ask"),
        Some(&json!(["Edit(//w/**/.git)"]))
    );
    state_restore(saved);
    drop(guard);
}

#[test]
fn the_alias_lands_at_lane_name_and_refuses_a_stranger() {
    let root = tempfile::tempdir().unwrap();
    let (guard, saved) = state_pin(root.path());
    let ask = WriteAsk {
        env: env_of(&[("ANTHROPIC_BASE_URL", "https://api.z.ai/api/anthropic")]),
        sandbox: None,
        alias: Some("zai-flash".to_string()),
        session: None,
        rules: Default::default(),
    };
    let receipt = write(&ask, root.path()).unwrap();
    let alias = receipt.alias_path.unwrap();
    assert!(alias.ends_with("lane-zai-flash.json"));
    assert_eq!(
        std::fs::read(&alias).unwrap(),
        std::fs::read(&receipt.path).unwrap()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&alias).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let bad = WriteAsk {
        alias: Some("../escape".to_string()),
        ..ask
    };
    assert!(write(&bad, root.path()).is_err());
    state_restore(saved);
    drop(guard);
}

/// The compose from raw overlays: the scrub floor, the account overlay
/// minus its config dir, the route winning the credential slot, and the
/// self-authed drop of the account secret the route does not name.
#[test]
fn the_compose_floors_overlays_and_drops_the_foreign_secret() {
    let route_env = env_of(&[
        ("ANTHROPIC_BASE_URL", "https://api.z.ai/api/anthropic"),
        ("ANTHROPIC_AUTH_TOKEN", "zk-route"),
        ("ANTHROPIC_MODEL", "glm-5.2"),
    ]);
    let account_env = env_of(&[
        ("ANTHROPIC_API_KEY", "acct-key"),
        ("CLAUDE_CONFIG_DIR", "/accounts/ccm"),
        ("ANTHROPIC_LOG_LEVEL", "debug"),
    ]);
    let spawn_env = env_of(&[("ANTHROPIC_MODEL", "claude-opus-5-5")]);
    let merged = compose_env(&route_env, &account_env, &spawn_env);
    let as_str = |k: &str| merged.get(k).and_then(Value::as_str).expect(k).to_string();
    // The route wins the credential slot; the account secret a
    // self-authed route does not name is dropped, and the config dir
    // never rides the file.
    assert_eq!(
        as_str("ANTHROPIC_BASE_URL"),
        "https://api.z.ai/api/anthropic"
    );
    assert_eq!(as_str("ANTHROPIC_AUTH_TOKEN"), "zk-route");
    assert!(!merged.contains_key("ANTHROPIC_API_KEY"));
    assert!(!merged.contains_key("CLAUDE_CONFIG_DIR"));
    assert_eq!(as_str("ANTHROPIC_LOG_LEVEL"), "debug");
    assert_eq!(as_str("ANTHROPIC_MODEL"), "glm-5.2");
    // The floor covers every scrub var; a key the overlays do not name
    // stays at the floor's empty string.
    assert_eq!(as_str("CLAUDE_CODE_OAUTH_TOKEN"), "");
    assert_eq!(as_str("FNO_ROUTE_PROVIDER"), "");
    assert_eq!(as_str("ANTHROPIC_DEFAULT_FABLE_MODEL"), "");
}

const SESSION_ID: &str = "3e7f0a47-3777-459d-9e8a-6304803bd2d1";

/// The session join: a write that names a session returns the
/// session-named path, lands the digest twin beside it with identical
/// bytes, and stamps 0600 on the twin.
#[test]
fn the_session_entry_lands_beside_its_digest_twin() {
    let root = tempfile::tempdir().unwrap();
    let (guard, saved) = state_pin(root.path());
    let route_env = env_of(&[("ANTHROPIC_BASE_URL", "https://api.z.ai/api/anthropic")]);
    let path = write_composed(
        &route_env,
        &Map::new(),
        None,
        None,
        Some(SESSION_ID),
        root.path(),
        None,
        None,
    )
    .unwrap()
    .unwrap();
    let path = PathBuf::from(&path);
    assert_eq!(
        path.file_name().unwrap().to_string_lossy(),
        format!("session-{SESSION_ID}.json")
    );
    let digest_twin = path
        .parent()
        .unwrap()
        .read_dir()
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .find(|n| n.ends_with(".json") && !n.starts_with("session-"))
        .expect("digest twin present");
    assert_eq!(
        std::fs::read(&path).unwrap(),
        std::fs::read(path.parent().unwrap().join(digest_twin)).unwrap()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    state_restore(saved);
    drop(guard);
}

/// A re-route of the same session replaces the twin with the new route;
/// the digest store keeps one file per payload.
#[test]
fn a_session_reroute_replaces_the_entry() {
    let root = tempfile::tempdir().unwrap();
    let (guard, saved) = state_pin(root.path());
    let first = env_of(&[("ANTHROPIC_BASE_URL", "https://api.z.ai/api/anthropic")]);
    let second = env_of(&[("ANTHROPIC_BASE_URL", "https://api.anthropic.com")]);
    let first_path = write_composed(
        &first,
        &Map::new(),
        None,
        None,
        Some(SESSION_ID),
        root.path(),
        None,
        None,
    )
    .unwrap()
    .unwrap();
    let path = write_composed(
        &second,
        &Map::new(),
        None,
        None,
        Some(SESSION_ID),
        root.path(),
        None,
        None,
    )
    .unwrap()
    .unwrap();
    assert_eq!(first_path, path);
    let body = std::fs::read_to_string(&path).unwrap();
    assert!(body.contains("api.anthropic.com"));
    assert!(!body.contains("api.z.ai"));
    state_restore(saved);
    drop(guard);
}

/// The mint-side publish: a stranger id refuses, and a stale twin from an
/// earlier publish of the same id is replaced, never trusted. Writes land
/// beside `recorded`, so no state-root pin applies.
#[test]
fn publish_session_entry_refuses_a_stranger_and_replaces_a_stale_twin() {
    let dir = tempfile::tempdir().unwrap();
    let recorded = dir.path().join("deadbeef01234567.json");
    std::fs::write(&recorded, b"first").unwrap();
    assert!(publish_session_entry(&recorded, "../escape").is_err());
    assert!(publish_session_entry(&recorded, "short").is_err());
    assert!(!dir
        .path()
        .join(format!("session-{SESSION_ID}.json"))
        .exists());
    let dest = publish_session_entry(&recorded, SESSION_ID).unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"first");
    std::fs::write(&recorded, b"second").unwrap();
    let dest = publish_session_entry(&recorded, SESSION_ID).unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"second");
}

#[test]
fn worker_identity_joins_the_base_file_without_dropping_its_keys() {
    let root = tempfile::tempdir().unwrap();
    let (_guard, saved) = state_pin(root.path());
    let base = write_composed(
        &env_of(&[("ANTHROPIC_MODEL", "m-1")]),
        &Map::new(),
        None,
        None,
        None,
        root.path(),
        None,
        None,
    )
    .unwrap()
    .unwrap();
    let extra = [
        ("FNO_WORKER_NAME", "t-w1"),
        ("FNO_NODE_CLAIM_HOLDER", "h-1"),
    ];
    let path = with_env(Some(Path::new(&base)), &extra, root.path()).unwrap();
    let doc: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(doc.pointer("/env/ANTHROPIC_MODEL"), Some(&json!("m-1")));
    assert_eq!(doc.pointer("/env/FNO_WORKER_NAME"), Some(&json!("t-w1")));
    assert_eq!(
        doc.pointer("/env/FNO_NODE_CLAIM_HOLDER"),
        Some(&json!("h-1"))
    );
    assert_eq!(
        path,
        with_env(Some(Path::new(&base)), &extra, root.path()).unwrap()
    );
    let bare = with_env(None, &extra, root.path()).unwrap();
    let doc: Value = serde_json::from_slice(&std::fs::read(&bare).unwrap()).unwrap();
    assert_eq!(doc.pointer("/env/FNO_WORKER_NAME"), Some(&json!("t-w1")));
    assert_eq!(doc.pointer("/autoMemoryEnabled"), Some(&json!(false)));
    state_restore(saved);
}
