use super::*;

fn env_of(cmd: &std::process::Command) -> Vec<(String, Option<String>)> {
    cmd.get_envs()
        .map(|(k, v)| {
            (
                k.to_string_lossy().to_string(),
                v.map(|v| v.to_string_lossy().to_string()),
            )
        })
        .collect()
}

#[test]
fn a_pinned_birth_command_holds_every_poison_key_back() {
    // AC1-HP: the AC1 key set, plus the prefix cases and one model var.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let poison = [
        "FNO_WAKE_MSG",
        "FNO_ROUTE_PROVIDER",
        "ANTHROPIC_BASE_URL",
        "ANTHROPIC_MODEL",
        "CLAUDE_PID",
        "CODEX_COMPANION_SESSION_ID",
    ];
    let prior: Vec<_> = poison.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    for k in poison {
        std::env::set_var(k, "probe-value");
    }
    let dir = std::env::temp_dir().join(format!("fno-sup-birth-{}", std::process::id()));
    let cmd = supervisor_birth_command(Some(&dir));
    for (k, v) in prior {
        match v {
            Some(v) => std::env::set_var(k, v),
            None => std::env::remove_var(k),
        }
    }
    let envs = env_of(&cmd);
    // The same birth via the CLIENT door: a claude client that
    // auto-starts the daemon fossils its env for every later session, so
    // the door holds the seed group and the identity pair beside the
    // poison set the supervisor birth already covers.
    let client_held: Vec<String> =
        env_of(&client_command(&["claude".to_string(), "--bg".to_string()]))
            .into_iter()
            .filter(|(k, _)| k.starts_with("FNO_SEED_PROV_") || k.starts_with("FNO_AGENT_"))
            .map(|(k, _)| k)
            .collect();
    assert_eq!(
        client_held.len(),
        SEED_PROVENANCE_KEYS.len() + PER_SPAWN_IDENTITY_KEYS.len()
    );
    for k in poison {
        assert!(
            envs.iter().any(|(n, v)| n == k && v.is_none()),
            "poison key {k} was not held back, got {envs:?}"
        );
    }
    assert_eq!(
        envs.iter()
            .find(|(n, _)| n == "CLAUDE_CONFIG_DIR")
            .unwrap()
            .1,
        Some(dir.to_string_lossy().to_string())
    );
    // PATH and HOME are inherited, never explicitly stripped.
    assert!(envs
        .iter()
        .all(|(n, v)| (n != "PATH" && n != "HOME") || v.is_some()));
}

#[test]
fn the_birth_command_holds_the_callers_identity_back() {
    // The supervisor outlives the session that booted it and hosts every
    // later one, so a marker it inherited would name every later session
    // and tag the daemon's own claims with a harness it does not own.
    let envs = env_of(&supervisor_birth_command(None));
    for name in [
        "CODEX_THREAD_ID",
        "CLAUDE_CODE_SESSION_ID",
        "FNO_HARNESS_SESSION_ID",
    ] {
        assert!(
            envs.iter()
                .any(|(key, value)| key == name && value.is_none()),
            "{name} rode into the supervisor birth"
        );
    }
}

#[test]
fn a_temp_config_dir_refuses_a_real_binary() {
    let config_dir = std::env::temp_dir().join("fno-supervisor-test/config");
    let claude_bin = Path::new("/usr/local/bin/claude");

    assert!(!birth_allowed(false, Some(&config_dir), Some(claude_bin)));
}

#[test]
fn every_fno_registry_key_is_classified_for_the_supervisor() {
    use std::collections::HashSet;

    let held_text = include_str!("../claude_supervisor_held_keys.txt");
    let validate = |registry: &str| -> Result<(), String> {
        let keys: Vec<&str> = registry
            .lines()
            .filter_map(|line| {
                let name = line.strip_prefix("| `")?.split('`').next()?;
                name.starts_with("FNO_").then_some(name)
            })
            .collect();
        if keys.len() <= 100 {
            return Err(format!(
                "expected over 100 FNO_ registry rows, found {}",
                keys.len()
            ));
        }
        let mut held = HashSet::new();
        for name in held_text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
        {
            if !held.insert(name) {
                return Err(format!("{name} occurs more than once in the held list"));
            }
            if !keys.contains(&name) {
                return Err(format!(
                        "{name} is in crates/fno-agent/src/claude_supervisor_held_keys.txt but has no row in docs/env-vars.md"
                    ));
            }
        }
        for name in keys.iter().filter(|name| !name.starts_with("FNO_TEST_")) {
            let kept = !is_poison(name);
            let explicitly_held = held.contains(name);
            if kept == explicitly_held {
                return Err(format!(
                        "{name} has a row in docs/env-vars.md but no supervisor classification: add it to SUPERVISOR_WIDE_FNO_KEYS in crates/fno-agent/src/runtime/claude_supervisor.rs if it configures the machine, or to crates/fno-agent/src/claude_supervisor_held_keys.txt if it names one session"
                    ));
            }
        }
        if !held.contains("FNO_ROUTE_PROVIDER") {
            return Err("FNO_ROUTE_PROVIDER must remain in the supervisor held list".to_string());
        }
        if !is_poison("FNO_WAKE_MSG") {
            return Err("FNO_WAKE_MSG must remain poison by the FNO_ default".to_string());
        }
        Ok(())
    };

    let registry = include_str!("../../../../docs/env-vars.md");
    validate(registry).unwrap();
    let probe = format!("{registry}\n| `FNO_ZZ_PROBE` | rs | probe |\n");
    let error = validate(&probe).unwrap_err();
    assert!(error.contains("FNO_ZZ_PROBE"));
    assert!(error.contains("SUPERVISOR_WIDE_FNO_KEYS"));
    assert!(error.contains("claude_supervisor_held_keys.txt"));
}

fn strip_list(argv: &[&str], extra: &[&str]) -> Vec<String> {
    let args: Vec<&std::ffi::OsStr> = argv[1..].iter().map(std::ffi::OsStr::new).collect();
    let extra: Vec<String> = extra.iter().map(|k| k.to_string()).collect();
    route_carriers_to_strip(std::ffi::OsStr::new(argv[0]), &args, &extra)
}

#[test]
fn a_daemon_hosted_client_drops_every_route_key_once() {
    let keys = strip_list(
        &["/usr/local/bin/claude", "--bg", "--name", "w", "--", "hi"],
        &["API_TIMEOUT_MS", "ANTHROPIC_BASE_URL"],
    );
    let mut expected: Vec<String> = [
        "ANTHROPIC_BASE_URL",
        "ANTHROPIC_AUTH_TOKEN",
        "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
        "CLAUDE_AUTOCOMPACT_PCT_OVERRIDE",
        "FNO_ROUTE_PROVIDER",
    ]
    .into_iter()
    .chain(MODEL_ENV_KEYS)
    .chain(["API_TIMEOUT_MS"])
    .map(str::to_string)
    .collect();
    let mut got = keys.clone();
    got.sort();
    expected.sort();
    assert_eq!(got, expected);
    for argv in [["claude", "respawn", "abc"], ["claude", "attach", "abc"]] {
        assert_eq!(strip_list(&argv, &[]).len(), 5 + MODEL_ENV_KEYS.len());
    }
}

#[test]
fn a_client_hosted_session_keeps_its_route() {
    // An interactive resume runs the session inside the client, so the
    // client env IS the session env.
    assert!(strip_list(&["claude", "--resume", "u-1"], &["API_TIMEOUT_MS"]).is_empty());
    assert!(strip_list(&["codex", "--bg"], &[]).is_empty());
}

#[test]
fn the_strip_removes_route_keys_and_keeps_identity() {
    let mut cmd = std::process::Command::new("claude");
    cmd.args(["--bg", "--name", "w"])
        .env("ANTHROPIC_BASE_URL", "https://api.z.ai")
        .env(MODEL_ENV_KEYS[1], "glm-5.3-flash[1m]")
        .env("FNO_AGENT_SELF", "w")
        .env("CLAUDE_CONFIG_DIR", "/tmp/cfg");
    strip_route_carriers(&mut cmd);
    let env = env_of(&cmd);
    let value = |k: &str| env.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone());
    assert_eq!(value("ANTHROPIC_BASE_URL"), Some(None));
    assert_eq!(value(MODEL_ENV_KEYS[1]), Some(None));
    assert_eq!(value("FNO_AGENT_SELF"), Some(Some("w".to_string())));
    assert_eq!(
        value("CLAUDE_CONFIG_DIR"),
        Some(Some("/tmp/cfg".to_string()))
    );
}
