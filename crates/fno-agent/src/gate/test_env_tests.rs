use super::*;

fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[test]
fn classify_buckets_match_the_vocabulary() {
    assert_eq!(classify("CODEX_THREAD_ID"), "ambient");
    assert_eq!(classify("CLAUDECODE"), "ambient");
    assert_eq!(classify("FNO_FUTURE_VAR"), "ambient");
    assert_eq!(classify("TARGET_FUTURE_VAR"), "ambient");
    assert_eq!(classify("TOTALLY_UNKNOWN_VAR"), "unclassified");
    assert_eq!(classify(ambient_leak_canary()), "unclassified");
    assert_eq!(classify("PATH"), "environment");
    assert_eq!(classify("FNO_AGENT_BIN"), "environment");
}

#[test]
fn keep_wins_over_the_prefix_sweep() {
    // An explicit keep beats the FNO_ sweep, so a runner-needed FNO_ name
    // is exempted in one place.
    assert!(!is_ambient("FNO_PYTEST_SHARD"));
    assert!(is_ambient("FNO_RANDOM_NEW_THING"));
}

#[test]
fn neutralise_pins_state_into_the_sandbox_and_drops_the_surface() {
    let tmp = tempfile::tempdir().unwrap();
    let sandbox = tmp.path().join("sb");
    let parent = env(&[
        ("PATH", "/bin:/usr/bin"),
        ("FNO_NODE", "x-live"),
        ("ANTHROPIC_API_KEY", "sk-live"),
        ("HOME", "/Users/someone"),
    ]);
    let out = neutralise(&parent, &sandbox).unwrap();
    assert!(!out.contains_key("FNO_NODE"));
    assert!(!out.contains_key("ANTHROPIC_API_KEY"));
    assert_eq!(out.get("PATH").unwrap(), "/bin:/usr/bin");
    let home = sandbox.join("home");
    assert_eq!(out.get("HOME").unwrap(), home.to_string_lossy().as_ref());
    assert_eq!(
        out.get("CARGO_BUILD_BUILD_DIR").unwrap(),
        format!(
            "{}/.fno/cache/cargo-build/{{workspace-path-hash}}",
            home.to_string_lossy()
        )
        .as_str()
    );
    assert_eq!(out.get("FNO_TEST_HERMETIC").unwrap(), "1");
    assert_eq!(out.get("FNO_THINK_SPAWN").unwrap(), "0");
    assert_eq!(out.get("FNO_SPAWN_GATE").unwrap(), "0");
    assert_eq!(out.get("FNO_E2E").unwrap(), "1");
    assert_eq!(out.get("FNO_NO_CANONICAL_CONFIG").unwrap(), "1");
    // The gitconfig pin is written into the sandbox with the synthetic
    // identity.
    let gitconfig = std::fs::read_to_string(sandbox.join("gitconfig")).unwrap();
    assert!(gitconfig.contains("name = fno doctor test"));
    assert_eq!(
        out.get("GIT_CONFIG_SYSTEM").unwrap(),
        "/dev/null",
        "system git config is refused, not redirected"
    );
}

#[test]
fn neutralise_is_lane_stable_over_a_poisoned_parent() {
    // The invariant the dirty lane rests on: a poisoned parent and a clean
    // parent produce the same result.
    let tmp = tempfile::tempdir().unwrap();
    let fixtures = tmp.path().join("fx");
    let sandbox = tmp.path().join("sb");
    let clean = env(&[("PATH", "/bin"), ("HOME", "/Users/someone")]);
    let poisoned = poison(&clean, &fixtures).unwrap();
    let a = neutralise(&clean, &sandbox).unwrap();
    let b = neutralise(&poisoned, &sandbox).unwrap();
    let a_keys: Vec<String> = a.keys().cloned().collect();
    let b_keys: Vec<String> = b.keys().cloned().collect();
    for k in &a_keys {
        assert_eq!(a[k], b[k], "lane skew on {k}");
    }
    // The canary is the ONE deliberate survivor: nothing scrubs it, so the
    // poisoned lane alone carries it. That residue is the positive control
    // the dirty lane reads, not skew.
    let extra: Vec<String> = b_keys
        .iter()
        .filter(|k| !a.contains_key(k.as_str()))
        .cloned()
        .collect();
    assert_eq!(extra, [ambient_leak_canary().to_string()]);
    assert_eq!(b[ambient_leak_canary()].as_str(), "fno-poison-canary");
}

#[test]
fn poison_sets_the_specimen_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let fixtures = tmp.path().join("fx");
    let clean = env(&[("PATH", "/bin")]);
    let out = poison(&clean, &fixtures).unwrap();
    assert_eq!(
        out.get("CODEX_THREAD_ID").unwrap(),
        "fno-poison-session-codex_thread_id"
    );
    assert_eq!(
        out.get("CLAUDE_PLUGIN_ROOT").unwrap(),
        fixtures
            .join("poison-plugin-root")
            .to_string_lossy()
            .as_ref()
    );
    assert_eq!(out.get("FNO_NODE").unwrap(), "x-poison");
    assert_eq!(
        out.get(ambient_leak_canary()).unwrap(),
        "fno-poison-canary",
        "the missed channel must leak for the dirty lane's positive control"
    );
}

#[test]
fn cache_defaults_resolve_against_the_passwd_home_not_the_env_home() {
    let tmp = tempfile::tempdir().unwrap();
    let sandbox = tmp.path().join("sb");
    let parent = env(&[("HOME", "/Users/someone")]);
    let out = neutralise(&parent, &sandbox).unwrap();
    let expected = passwd_home().unwrap().join(".rustup");
    assert_eq!(
        out.get("RUSTUP_HOME").unwrap(),
        expected.to_string_lossy().as_ref(),
        "an unset cache resolves from the passwd entry, never from $HOME"
    );
}
