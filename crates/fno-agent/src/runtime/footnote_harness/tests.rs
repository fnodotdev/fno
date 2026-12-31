use super::*;

/// A Claude.ai login never reaches api.anthropic.com; a route env does. A
/// spawn whose footnote binary is missing refuses with the install command
/// and leaves no registry row. A spawn hands the binary a v2 spec that
/// carries the node and the permission mode.
#[test]
fn the_launcher_refuses_a_login_endpoint_and_a_missing_binary() {
    let cwd = Path::new("/");
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |k: &str| pairs.iter().find(|p| p.0 == k).map(|p| p.1.to_string())
    };
    let err = endpoint::resolve_endpoint(
        cwd,
        &env(&[
            ("ANTHROPIC_BASE_URL", "https://api.anthropic.com"),
            ("ANTHROPIC_AUTH_TOKEN", "oauth"),
        ]),
        None,
    )
    .unwrap_err();
    assert!(err.contains("Claude Code lane"), "{err}");
    let ep = endpoint::resolve_endpoint(
        cwd,
        &env(&[
            ("ANTHROPIC_BASE_URL", "https://api.z.ai/api/anthropic"),
            ("ANTHROPIC_AUTH_TOKEN", "k"),
            ("FNO_ROUTE_PROVIDER", "zai"),
        ]),
        None,
    )
    .unwrap();
    assert_eq!(
        (ep.wire.as_str(), ep.provider_id.as_deref(), ep.bearer),
        ("anthropic", Some("zai"), true)
    );
    assert_eq!(ep.route, "env");
    // A model id names its provider as a prefix. A prefix with no provider
    // record is part of the id. An env endpoint keeps the id whole unless its
    // own stamp is the prefix. No endpoint at all names the legal form.
    assert_eq!(
        endpoint::split_model(cwd, &env(&[]), "zai/glm-x"),
        (Some("zai".to_string()), "glm-x")
    );
    for whole in ["glm-test", "no-such-provider/model-x", "zai/"] {
        assert_eq!(endpoint::split_model(cwd, &env(&[]), whole), (None, whole));
    }
    let proxy = env(&[("ANTHROPIC_BASE_URL", "https://proxy.example")]);
    assert_eq!(
        endpoint::split_model(cwd, &proxy, "zai/glm-x"),
        (None, "zai/glm-x")
    );
    let stamped = env(&[
        ("ANTHROPIC_BASE_URL", "https://api.z.ai/api/anthropic"),
        ("FNO_ROUTE_PROVIDER", "zai"),
    ]);
    assert_eq!(
        endpoint::split_model(cwd, &stamped, "zai/glm-x"),
        (None, "glm-x")
    );
    let err = endpoint::resolve_endpoint(cwd, &env(&[]), None).unwrap_err();
    assert!(err.contains("-m <provider>/<model>"), "{err}");
    assert!(!err.contains("-P"), "{err}");

    let tmp = tempfile::tempdir().unwrap();
    // The guard holds the crate's env lock for the rest of the test, so the
    // three launch vars below cannot race another env-reading test.
    let _home = crate::AgentsHomeEnvGuard::set(&tmp.path().join("agents-home"));
    let home = AgentsHome::from_env();
    let vars = [
        ("FNO_FOOTNOTE_BIN", "/nonexistent/footnote"),
        ("ANTHROPIC_BASE_URL", "https://api.z.ai/api/anthropic"),
        ("ANTHROPIC_AUTH_TOKEN", "k"),
        ("ZAI_API_KEY", "zk"),
    ];
    let saved: Vec<_> = vars
        .iter()
        .map(|(k, _)| (*k, std::env::var_os(k)))
        .collect();
    for (k, v) in vars {
        std::env::set_var(k, v);
    }
    // A resumed row names its provider, and that record outranks whatever
    // endpoint the asking session exports.
    let ep = endpoint::resolve_endpoint(tmp.path(), &proxy, Some("zai")).unwrap();
    assert_eq!(
        (ep.route.as_str(), ep.provider_id.as_deref()),
        ("config", Some("zai"))
    );
    let o = dispatch_once(
        &home,
        "fx-missing",
        "hi",
        "tester",
        tmp.path(),
        Some("glm-test"),
        None,
        &serde_json::json!({}),
    );
    let missing = o;
    // A stand-in binary keeps the spec it read and refuses, as a stale
    // binary would.
    let seen = tmp.path().join("spec.json");
    let bin = crate::write_exec_stub(
        tmp.path(),
        "footnote",
        &format!("#!/bin/sh\ncat > '{}'\nexit 2\n", seen.display()),
    );
    std::env::set_var("FNO_FOOTNOTE_BIN", &bin);
    // With no env endpoint, the model id's prefix picks the provider record.
    std::env::remove_var("ANTHROPIC_BASE_URL");
    let refused = dispatch_once(
        &home,
        "fx-plan",
        "hi",
        "tester",
        tmp.path(),
        Some("zai/glm-test"),
        None,
        &serde_json::json!({"node": "x-1", "permission_mode": "plan"}),
    );
    for (k, v) in saved {
        match v {
            Some(v) => std::env::set_var(k, v),
            None => std::env::remove_var(k),
        }
    }
    assert_eq!(missing.exit_code, 2, "{}", missing.stderr);
    assert!(
        missing
            .stderr
            .contains("cargo install --locked --path <your fnh checkout>"),
        "{}",
        missing.stderr
    );
    assert_eq!(refused.exit_code, 2, "{}", refused.stderr);
    let spec: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&seen).unwrap()).unwrap();
    assert_eq!(spec["v"], 2);
    assert_eq!(spec["node"], "x-1");
    assert_eq!(spec["permission_mode"], "plan");
    assert_eq!(spec["model"], "glm-test");
    assert_eq!(spec["endpoint"]["provider_id"], "zai");
    assert_eq!(spec["endpoint"]["route"], "config");
    let reg = load_registry(&home.registry_json()).unwrap();
    assert!(reg.find("fx-missing").is_none());
    assert!(reg.find("fx-plan").is_none());
}

/// A fenced `--permission-mode` rides the launch spec (the evals lane's
/// spelling); a spawn without the flag carries no mode, so the harness
/// default stands and bypass is never a default.
#[test]
fn a_fenced_permission_mode_rides_the_launch_spec() {
    let tmp = tempfile::tempdir().unwrap();
    // The guard holds the crate's env lock for the rest of the test.
    let _home = crate::AgentsHomeEnvGuard::set(&tmp.path().join("agents-home"));
    let home = AgentsHome::from_env();
    let seen = tmp.path().join("spec.json");
    let bin = crate::write_exec_stub(
        tmp.path(),
        "footnote",
        &format!("#!/bin/sh\ncat > '{}'\nexit 2\n", seen.display()),
    );
    let vars = [
        ("FNO_FOOTNOTE_BIN", bin.to_str().unwrap().to_string()),
        (
            "ANTHROPIC_BASE_URL",
            "https://api.z.ai/api/anthropic".to_string(),
        ),
        ("ANTHROPIC_AUTH_TOKEN", "k".to_string()),
        ("ZAI_API_KEY", "zk".to_string()),
    ];
    let saved: Vec<_> = vars
        .iter()
        .map(|(k, _)| (*k, std::env::var_os(k)))
        .collect();
    for (k, v) in &vars {
        std::env::set_var(k, v);
    }
    // With no env endpoint, the model id's prefix picks the provider record.
    std::env::remove_var("ANTHROPIC_BASE_URL");
    let fenced = dispatch_once(
        &home,
        "fx-fenced",
        "hi",
        "tester",
        tmp.path(),
        Some("zai/glm-test"),
        None,
        &serde_json::json!({"harness_args": ["--permission-mode", "bypassPermissions"]}),
    );
    let spec: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&seen).unwrap()).unwrap();
    let bare = dispatch_once(
        &home,
        "fx-bare",
        "hi",
        "tester",
        tmp.path(),
        Some("zai/glm-test"),
        None,
        &serde_json::json!({}),
    );
    let bare_spec: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&seen).unwrap()).unwrap();
    for (k, v) in saved {
        match v {
            Some(v) => std::env::set_var(k, v),
            None => std::env::remove_var(k),
        }
    }
    assert_eq!(fenced.exit_code, 2, "{}", fenced.stderr);
    assert_eq!(bare.exit_code, 2, "{}", bare.stderr);
    assert_eq!(spec["permission_mode"], "bypassPermissions");
    assert_eq!(spec["model"], "glm-test");
    assert!(bare_spec["permission_mode"].is_null());
}

/// The thread door resolves its mode through the same helper as the headless
/// door, so a fenced `--permission-mode` is honored and an explicit param wins.
#[test]
fn a_fenced_permission_mode_resolves_for_both_doors() {
    let fenced = serde_json::json!({"harness_args": ["--permission-mode=plan"]});
    let both = serde_json::json!({
        "permission_mode": "acceptEdits",
        "harness_args": ["--permission-mode", "plan"],
    });
    assert_eq!(requested_permission_mode(&fenced).as_deref(), Some("plan"));
    assert_eq!(
        requested_permission_mode(&both).as_deref(),
        Some("acceptEdits")
    );
    assert_eq!(requested_permission_mode(&serde_json::json!({})), None);
}

/// The pane spec is the launch spec in a file only its owner reads, because
/// it carries the endpoint key. A missing model refuses before any write. A
/// caller-assigned id names the TUI's first session, so the spec carries it and
/// the session dir ends in it; a malformed id refuses before any write.
#[test]
fn the_pane_spec_is_a_private_file_holding_the_launch_spec() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let _home = crate::AgentsHomeEnvGuard::set(&tmp.path().join("agents-home"));
    let saved = set_env(&[
        ("ANTHROPIC_BASE_URL", "https://api.z.ai/api/anthropic"),
        ("ANTHROPIC_AUTH_TOKEN", "k"),
        // The sessions tree rides beside the spaces root, so the spaces pin
        // is what isolates it now that the agents home plays no part there.
        (
            "FNO_SPACES_DIR",
            &tmp.path().join("spaces").display().to_string(),
        ),
    ]);
    let id = "0b73a1c0-6bd0-4bf7-a30f-9b1fddac1e58";
    let named = write_pane_spec(tmp.path(), "glm-test", None, None, Some(id));
    let malformed: Vec<_> = ["../x", "0B73A1C0-6BD0-4BF7-A30F-9B1FDDAC1E58", ""]
        .into_iter()
        .map(|bad| write_pane_spec(tmp.path(), "glm-test", None, None, Some(bad)))
        .collect();
    let root = transcript::sessions_root();
    let files = std::fs::read_dir(&root).unwrap().count();
    let refused = write_pane_spec(tmp.path(), "", None, None, None);
    let written = write_pane_spec(tmp.path(), "glm-test", Some("x-1"), Some("plan"), None);
    restore_env(saved);
    let (named_path, named_sid) = named.unwrap();
    assert_eq!(named_sid, id);
    let named_spec: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&named_path).unwrap()).unwrap();
    assert_eq!(named_spec["fno_id"], id);
    assert!(named_spec["session_dir"].as_str().unwrap().ends_with(id));
    for bad in malformed {
        assert!(bad.unwrap_err().contains("malformed fno_id"));
    }
    assert_eq!(files, 1);
    assert!(refused.unwrap_err().contains("needs a model"));
    let (path, sid) = written.unwrap();
    assert!(crate::resume_wake::is_uuid_shaped(&sid));
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    let spec: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(spec["v"], 2);
    assert_eq!(spec["fno_id"], sid.as_str());
    assert_eq!(spec["model"], "glm-test");
    assert_eq!(spec["node"], "x-1");
    assert_eq!(spec["permission_mode"], "plan");
    assert!(spec["endpoint"]["key"]
        .as_str()
        .is_some_and(|k| !k.is_empty()));
}

/// A pane row binds the TUI's session as `harness_session_id`, and its birth
/// `fno_id` names no transcript, so an ask resumes the bound session. A
/// headless row sets both ids to one value and resumes as before.
#[test]
fn an_ask_resumes_the_session_the_harness_id_names() {
    let tmp = tempfile::tempdir().unwrap();
    let _home = crate::AgentsHomeEnvGuard::set(&tmp.path().join("agents-home"));
    let home = AgentsHome::from_env();
    let birth = "0b73a1c0-6bd0-4bf7-a30f-9b1fddac1e58";
    let bound = "5a1c0f2e-9d34-4c7b-8e21-3f6a7b9c0d12";
    let plain = "c4e8d2a6-1f37-4a90-b5d3-72e0a9f14c68";
    for id in [bound, plain] {
        let dir = transcript::session_dir(&transcript::sessions_root(), tmp.path(), id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(transcript::transcript_file(&dir, id), "").unwrap();
    }
    let rows = [("fx-pane", birth, bound), ("fx-headless", plain, plain)];
    for (name, fno_id, harness_id) in rows {
        let mut row = RegistryEntry {
            name: name.to_string(),
            harness: Some("footnote".into()),
            harness_session_id: Some(harness_id.into()),
            requested_model: Some("glm-test".into()),
            cwd: tmp.path().to_string_lossy().to_string(),
            ..RegistryEntry::new(
                Some(harness_id.into()),
                crate::spawn_lineage::ambient_lineage(),
            )
        };
        row.fno_id = Some(fno_id.into());
        update_registry(&home.registry_json(), |reg| {
            reg.entries.push(row.clone());
            true
        })
        .unwrap();
    }
    let seen = tmp.path().join("spec.json");
    let bin = crate::write_exec_stub(
        tmp.path(),
        "footnote",
        &format!("#!/bin/sh\ncat > '{}'\nexit 2\n", seen.display()),
    );
    let saved = set_env(&[
        ("FNO_FOOTNOTE_BIN", bin.to_str().unwrap()),
        ("ANTHROPIC_BASE_URL", "https://api.z.ai/api/anthropic"),
        ("ANTHROPIC_AUTH_TOKEN", "k"),
    ]);
    let specs: Vec<_> = rows
        .into_iter()
        .map(|(name, _, want)| {
            let _ = std::fs::remove_file(&seen);
            let code = maybe_run_ask(&home, &serde_json::json!({"message": "hi"}), name);
            let body = std::fs::read_to_string(&seen).unwrap_or_default();
            (code, serde_json::from_str::<serde_json::Value>(&body), want)
        })
        .collect();
    restore_env(saved);
    for (code, spec, want) in specs {
        let spec = spec.expect("the stand-in binary never read a spec");
        assert_eq!(code, Some(2));
        assert_eq!(spec["mode"], "resume");
        assert_eq!(spec["fno_id"], want);
        assert!(spec["session_dir"].as_str().unwrap().ends_with(want));
    }
}

/// A launched footnote learns its graph store from FNO_GRAPH_JSON, resolved
/// through the porcelain state-root resolver anchored at the child's cwd, so
/// a sandboxed launch names the sandbox store and never the machine's
/// `$HOME/.fno`.
#[test]
fn the_launched_child_is_named_its_graph_store_in_the_env() {
    let tmp = tempfile::tempdir().unwrap();
    let _home = crate::AgentsHomeEnvGuard::set(&tmp.path().join("agents-home"));
    let seen = tmp.path().join("graph-env.txt");
    let bin = crate::write_exec_stub(
        tmp.path(),
        "footnote",
        &format!(
            "#!/bin/sh\nprintenv FNO_GRAPH_JSON > '{}'\n",
            seen.display()
        ),
    );
    let saved = set_env(&[
        ("FNO_FOOTNOTE_BIN", bin.to_str().unwrap()),
        ("FNO_STATE_DIR", tmp.path().join("state").to_str().unwrap()),
    ]);
    let saved_graph = std::env::var_os("FNO_GRAPH_JSON");
    std::env::remove_var("FNO_GRAPH_JSON");
    let status = spawn(tmp.path()).unwrap().wait().unwrap();
    // Read while the sandbox env still holds: the exact value the child got.
    let want = crate::backlog::settings::graph_path_at(Some(tmp.path()));
    restore_env(saved);
    match saved_graph {
        Some(v) => std::env::set_var("FNO_GRAPH_JSON", v),
        None => std::env::remove_var("FNO_GRAPH_JSON"),
    }
    assert!(status.success(), "the stub exited {status}");
    let got = std::fs::read_to_string(&seen).unwrap();
    assert_eq!(got.trim(), want.to_string_lossy().as_ref());
    assert!(
        want.starts_with(tmp.path()),
        "the sandbox store, never $HOME/.fno: {}",
        want.display()
    );
}

/// A configured `state_dir` (a settings candidate, no env pin) reaches the
/// launched child: the porcelain resolver walks the settings files, where the
/// launch value never came from before.
#[test]
fn the_launch_serves_a_configured_state_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let _home = crate::AgentsHomeEnvGuard::set(&tmp.path().join("agents-home"));
    let state = tmp.path().join("cfg-state");
    let settings = tmp.path().join("settings.toml");
    std::fs::write(&settings, format!("state_dir = \"{}\"\n", state.display())).unwrap();
    let seen = tmp.path().join("graph-env.txt");
    let bin = crate::write_exec_stub(
        tmp.path(),
        "footnote",
        &format!(
            "#!/bin/sh\nprintenv FNO_GRAPH_JSON > '{}'\n",
            seen.display()
        ),
    );
    let saved = set_env(&[
        ("FNO_FOOTNOTE_BIN", bin.to_str().unwrap()),
        ("FNO_GLOBAL_SETTINGS_PATH", settings.to_str().unwrap()),
    ]);
    let saved_state_dir = std::env::var_os("FNO_STATE_DIR");
    let saved_config = std::env::var_os("FNO_CONFIG");
    std::env::remove_var("FNO_STATE_DIR");
    std::env::remove_var("FNO_CONFIG");
    let saved_graph = std::env::var_os("FNO_GRAPH_JSON");
    std::env::remove_var("FNO_GRAPH_JSON");
    let status = spawn(tmp.path()).unwrap().wait().unwrap();
    let want = crate::backlog::settings::graph_path_at(Some(tmp.path()));
    restore_env(saved);
    for (k, v) in [
        ("FNO_STATE_DIR", saved_state_dir),
        ("FNO_CONFIG", saved_config),
        ("FNO_GRAPH_JSON", saved_graph),
    ] {
        match v {
            Some(v) => std::env::set_var(k, v),
            None => std::env::remove_var(k),
        }
    }
    assert!(status.success(), "the stub exited {status}");
    let got = std::fs::read_to_string(&seen).unwrap();
    assert_eq!(got.trim(), want.to_string_lossy().as_ref());
    assert!(
        got.trim().starts_with(state.to_str().unwrap()),
        "the configured store, never the agents home or $HOME/.fno: {got:?}"
    );
}

/// A declared sandbox beats an inherited FNO_GRAPH_JSON: with the var set and
/// `FNO_STATE_DIR` naming a root, the child gets the sandbox store.
#[test]
fn a_declared_sandbox_beats_an_inherited_graph_env() {
    let tmp = tempfile::tempdir().unwrap();
    let _home = crate::AgentsHomeEnvGuard::set(&tmp.path().join("agents-home"));
    let inherited = tmp.path().join("elsewhere").join("store.json");
    let seen = tmp.path().join("graph-env.txt");
    let bin = crate::write_exec_stub(
        tmp.path(),
        "footnote",
        &format!(
            "#!/bin/sh\nprintenv FNO_GRAPH_JSON > '{}'\n",
            seen.display()
        ),
    );
    let saved = set_env(&[
        ("FNO_FOOTNOTE_BIN", bin.to_str().unwrap()),
        ("FNO_STATE_DIR", tmp.path().join("state").to_str().unwrap()),
        ("FNO_GRAPH_JSON", inherited.to_str().unwrap()),
    ]);
    let status = spawn(tmp.path()).unwrap().wait().unwrap();
    let want = crate::backlog::settings::graph_path_at(Some(tmp.path()));
    restore_env(saved);
    assert!(status.success(), "the stub exited {status}");
    let got = std::fs::read_to_string(&seen).unwrap();
    assert_eq!(got.trim(), want.to_string_lossy().as_ref());
    assert!(
        got.trim()
            .starts_with(tmp.path().join("state").to_str().unwrap()),
        "the sandbox store, never the inherited {}: {got:?}",
        inherited.display()
    );
}

/// With only the pin set (no declared sandbox), the launch keeps the
/// inherited FNO_GRAPH_JSON instead of resolving past it.
#[test]
fn the_launch_keeps_an_inherited_graph_env_without_a_sandbox() {
    let tmp = tempfile::tempdir().unwrap();
    let _home = crate::AgentsHomeEnvGuard::set(&tmp.path().join("agents-home"));
    let inherited = tmp.path().join("kept").join("store.json");
    let seen = tmp.path().join("graph-env.txt");
    let bin = crate::write_exec_stub(
        tmp.path(),
        "footnote",
        &format!(
            "#!/bin/sh\nprintenv FNO_GRAPH_JSON > '{}'\n",
            seen.display()
        ),
    );
    let saved = set_env(&[
        ("FNO_FOOTNOTE_BIN", bin.to_str().unwrap()),
        ("FNO_GRAPH_JSON", inherited.to_str().unwrap()),
    ]);
    let saved_state_dir = std::env::var_os("FNO_STATE_DIR");
    let saved_config = std::env::var_os("FNO_CONFIG");
    std::env::remove_var("FNO_STATE_DIR");
    std::env::remove_var("FNO_CONFIG");
    let status = spawn(tmp.path()).unwrap().wait().unwrap();
    restore_env(saved);
    match saved_state_dir {
        Some(v) => std::env::set_var("FNO_STATE_DIR", v),
        None => std::env::remove_var("FNO_STATE_DIR"),
    }
    match saved_config {
        Some(v) => std::env::set_var("FNO_CONFIG", v),
        None => std::env::remove_var("FNO_CONFIG"),
    }
    assert!(status.success(), "the stub exited {status}");
    let got = std::fs::read_to_string(&seen).unwrap();
    assert_eq!(got.trim(), inherited.to_string_lossy().as_ref());
}

fn set_env(vars: &[(&'static str, &str)]) -> Vec<(&'static str, Option<std::ffi::OsString>)> {
    let saved = vars
        .iter()
        .map(|(k, _)| (*k, std::env::var_os(k)))
        .collect();
    for (k, v) in vars {
        std::env::set_var(k, v);
    }
    saved
}

fn restore_env(saved: Vec<(&'static str, Option<std::ffi::OsString>)>) {
    for (k, v) in saved {
        match v {
            Some(v) => std::env::set_var(k, v),
            None => std::env::remove_var(k),
        }
    }
}

/// fnh ends a run a hook stopped with `continue: false` in the `stopped`
/// state. The ledger files it under `Interrupted`, a clean external stop,
/// never the `Aborted` catch-all a failure reads as.
#[test]
fn a_hook_stopped_terminal_files_under_interrupted() {
    let spec: LaunchSpec = serde_json::from_value(serde_json::json!({
        "v": LAUNCH_SPEC_V,
        "mode": "create",
        "fno_id": "test-id",
        "session_dir": "/tmp/s",
        "cwd": "/tmp",
        "model": "test-model",
        "message": "hi",
        "timeout_secs": null,
        "node": null,
        "plan_path": null,
        "cost_cap_usd": null,
        "wall_cap_minutes": null,
        "plugin_root": null,
        "parent_session_id": null,
        "permission_mode": null,
        "fork_from": null,
        "fork_seq": null,
        "price_cache": "/tmp/p",
        "context_window": 200000,
        "endpoint": {
            "base_url": "http://127.0.0.1:1",
            "key": "k",
            "bearer": true,
            "wire": "anthropic",
            "provider_id": null,
            "route": "config"
        }
    }))
    .unwrap();
    let records = vec![
        serde_json::json!({"type": "header", "ts": "t0", "data": {}}),
        serde_json::json!({"type": "terminal", "ts": "t1", "data": {
            "state": "stopped",
            "reason": "a hook asked to stop: done for today"
        }}),
    ];
    let row = execution_row(&records, &spec, None).expect("a stopped run writes a row");
    assert_eq!(
        row.pointer("/termination_reason"),
        Some(&serde_json::json!("Interrupted"))
    );
}

#[test]
fn a_server_with_no_named_key_never_reads_a_vendor_variable() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config.toml");
    std::fs::write(
        &config,
        "[model_routing.providers.own]\nprotocol = \"openai\"\n\
         base_url = \"http://10.0.0.2:6464/v1\"\n\
         [model_routing.providers.own-claude]\n\
         base_url = \"http://10.0.0.2:6464\"\n\
         [model_routing.providers.real]\nprotocol = \"openai\"\n\
         base_url = \"https://api.openai.com/v1\"\n",
    )
    .unwrap();
    let vars = ["FNO_CONFIG", "OPENAI_API_KEY", "ANTHROPIC_API_KEY"];
    let saved: Vec<_> = vars.iter().map(|k| (*k, std::env::var_os(k))).collect();
    std::env::set_var("FNO_CONFIG", &config);
    std::env::set_var("OPENAI_API_KEY", "dummy-openai");
    std::env::set_var("ANTHROPIC_API_KEY", "dummy-anthropic");
    let none = |_: &str| None;
    for server in ["own", "own-claude"] {
        let err = endpoint::resolve_endpoint(tmp.path(), &none, Some(server)).unwrap_err();
        assert!(err.contains("api_key_env"), "{err}");
        assert!(!err.contains("dummy"), "{err}");
    }
    let real = endpoint::resolve_endpoint(tmp.path(), &none, Some("real")).unwrap();
    assert_eq!(real.key, "dummy-openai");
    for (k, v) in saved {
        match v {
            Some(v) => std::env::set_var(k, v),
            None => std::env::remove_var(k),
        }
    }
}
