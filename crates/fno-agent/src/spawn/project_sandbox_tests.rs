use super::*;

#[test]
fn codex_login_verdict_reads_stderr_text() {
    assert_eq!(classify_codex_login("Not logged in\n", false), "logged_out");
    assert_eq!(
        classify_codex_login("Logged in using ChatGPT\n", true),
        "logged_in"
    );
    assert_eq!(classify_codex_login("boom", false), "unknown");
}

fn env_lock() -> std::sync::MutexGuard<'static, ()> {
    crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn set_home(home: &Path) -> Option<std::ffi::OsString> {
    let old = std::env::var_os("HOME");
    std::env::set_var("HOME", home);
    old
}

fn restore_env(key: &str, old: Option<std::ffi::OsString>) {
    match old {
        Some(value) => std::env::set_var(key, value),
        None => std::env::remove_var(key),
    }
}

/// A temp HOME holding every real-home input create links or carries:
/// the keychain dir (its absence refuses create), ssh, and the tool
/// carry sources.
fn fake_real_home(home: &Path) {
    std::fs::create_dir_all(home.join("Library/Keychains")).unwrap();
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::write(home.join(".gitconfig"), "[user]\n").unwrap();
    std::fs::create_dir_all(home.join(".config/gh")).unwrap();
    std::fs::create_dir_all(home.join(".cargo")).unwrap();
    std::fs::create_dir_all(home.join(".rustup")).unwrap();
}

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

// Create is the write door: a traversal or overlong name refuses before
// anything exists, and an existing root refuses rather than clobbering
// the logins stored under it.
#[test]
fn create_refuses_bad_names_and_existing_roots() {
    let _env = env_lock();
    let temp = tempfile::tempdir().unwrap();
    let old_home = set_home(temp.path());
    fake_real_home(temp.path());

    let rc_bad = run(&args(&["create", "../x"]));
    let roots = sandboxes_root();
    restore_env("HOME", old_home);
    assert_ne!(rc_bad, 0, "a traversal name refuses");
    assert!(
        !roots.exists(),
        "a refused create writes nothing, not even the folders root"
    );

    let old_home2 = set_home(temp.path());
    let rc_first = run(&args(&["create", "demo"]));
    let root = root_for("demo");
    let rc_dup = run(&args(&["create", "demo"]));
    restore_env("HOME", old_home2);
    assert_eq!(rc_first, 0, "the first create on a fresh name succeeds");
    assert_ne!(rc_dup, 0, "a second create on the same name refuses");
    assert!(
        root.join("sandbox.toml").is_file(),
        "the refusal leaves the stored root readable"
    );
}

// The env world is the whole isolation contract: the fno and harness
// roots move under the sandbox, the identity keys and the measured
// ANTHROPIC_* family drop out, and the real-home tool carries survive.
#[test]
fn env_table_sets_roots_unsets_identity_and_carries_tools() {
    let _env = env_lock();
    let temp = tempfile::tempdir().unwrap();
    let old_home = set_home(temp.path());
    fake_real_home(temp.path());
    let rc = run(&args(&["create", "demo"]));
    std::env::set_var("ANTHROPIC_AUTH_TOKEN", "leak");
    std::env::set_var("CLAUDE_CODE_SESSION_ID", "live-session");
    let manifest = read_manifest(&root_for("demo"));
    let table = manifest.as_ref().map(env_table);
    let keychain = root_for("demo").join("home/Library/Keychains");
    let codex_cfg = root_for("demo").join("home/.codex/config.toml");
    restore_env("ANTHROPIC_AUTH_TOKEN", None);
    restore_env("CLAUDE_CODE_SESSION_ID", None);
    restore_env("HOME", old_home);

    assert_eq!(rc, 0, "create succeeds before the table is read");
    let manifest = manifest.expect("a stored manifest");
    let (sets, unsets) = table.expect("an env table");
    let root = manifest.root.clone();
    let set = |key: &str| {
        sets.iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    assert_eq!(set("FNO_CONFIG"), root.join("fno/config.toml"));
    assert_eq!(set("FNO_MUX_DIR"), root.join("fno/mux"));
    assert_eq!(set("FNO_AGENT_HOME"), root.join("agents"));
    assert_eq!(set("FNO_CLAIMS_ROOT"), root.join("claims"));
    assert_eq!(set("FNO_SPACES_DIR"), root.join("fno/spaces"));
    assert_eq!(set("CLAUDE_CONFIG_DIR"), root.join("home/.claude"));
    assert_eq!(set("CODEX_HOME"), root.join("home/.codex"));
    assert_eq!(set("HOME"), root.join("home"));
    assert_eq!(set("FNO_SANDBOX"), "demo");
    assert_eq!(
        set("GIT_CONFIG_GLOBAL"),
        manifest.real_home.join(".gitconfig")
    );
    assert_eq!(set("GH_CONFIG_DIR"), manifest.real_home.join(".config/gh"));
    assert_eq!(set("CARGO_HOME"), manifest.real_home.join(".cargo"));
    assert_eq!(set("RUSTUP_HOME"), manifest.real_home.join(".rustup"));
    for key in [
        "ANTHROPIC_AUTH_TOKEN",
        "CLAUDE_SECURESTORAGE_CONFIG_DIR",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_DIR_OVERRIDE",
        "CLAUDE_CODE_SESSION_ID",
        "CODEX_THREAD_ID",
    ] {
        assert!(
            unsets.iter().any(|k| k == key),
            "{key} must be unset inside the sandbox"
        );
    }
    assert!(
        keychain.is_symlink(),
        "the keychain link is what makes the login reachable under a foreign HOME"
    );
    let pin = std::fs::read_to_string(codex_cfg).unwrap();
    assert!(
        pin.contains("cli_auth_credentials_store = \"file\""),
        "codex pins its credential store to the file inside CODEX_HOME"
    );
}

// Reset is the wipe-between-runs primitive: the fno world refreshes,
// the harness homes (and the logins in them) stay byte-identical.
#[test]
fn reset_keeps_harness_homes_and_refreshes_fno_state() {
    let _env = env_lock();
    let temp = tempfile::tempdir().unwrap();
    let old_home = set_home(temp.path());
    fake_real_home(temp.path());
    let rc_create = run(&args(&["create", "demo"]));
    let root = root_for("demo");
    let claude_marker = root.join("home/.claude/marker.txt");
    let codex_marker = root.join("home/.codex/marker.txt");
    std::fs::write(&claude_marker, "claude-login").unwrap();
    std::fs::write(&codex_marker, "codex-login").unwrap();
    let junk = root.join("fno/junk.txt");
    std::fs::write(&junk, "stale").unwrap();
    let rc_reset = run(&args(&["reset", "demo"]));
    let claude_after = std::fs::read_to_string(&claude_marker);
    let codex_after = std::fs::read_to_string(&codex_marker);
    let cfg_after = std::fs::read_to_string(root.join("fno/config.toml"));
    restore_env("HOME", old_home);

    assert_eq!(rc_create, 0);
    assert_eq!(rc_reset, 0, "reset on a quiet sandbox succeeds");
    assert_eq!(claude_after.as_deref().ok(), Some("claude-login"));
    assert_eq!(codex_after.as_deref().ok(), Some("codex-login"));
    assert!(!junk.exists(), "reset wipes the old fno world");
    let cfg = cfg_after.expect("reset recreates a fresh config");
    assert!(cfg.contains("schema_version = 1"), "{cfg}");
    assert!(cfg.contains("state_dir"), "{cfg}");
}

// A process the sandbox env launched with a bare argv still counts as live:
// the guard reads the environment, not only the command line.
#[test]
fn live_guard_finds_a_process_that_carries_the_root_only_in_env() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("sandbox-root-env-only");
    // macOS hides the env of a SIP-protected /bin binary, so run a copy.
    let sleeper = temp.path().join("sleeper");
    std::fs::copy("/bin/sleep", &sleeper).unwrap();
    let mut child = Command::new(&sleeper)
        .arg("30")
        .env("FNO_MUX_DIR", root.join("fno/mux"))
        .spawn()
        .unwrap();
    let found = processes_with_root(&root).contains(&child.id());
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(found, "env-only sandbox process missed by the live guard");
}

// The recipe is a flag on create: an unknown recipe refuses before any
// folder exists, and the first-fleet steps spawn only through
// `fno agent spawn` and mail the worker from the lead.
#[test]
fn recipe_flag_refuses_unknown_and_spawns_through_the_launcher() {
    let _env = env_lock();
    let temp = tempfile::tempdir().unwrap();
    let old_home = set_home(temp.path());
    fake_real_home(temp.path());
    let rc = run(&args(&["create", "demo", "--recipe", "nope"]));
    let created = sandboxes_root().exists();
    restore_env("HOME", old_home);
    assert_ne!(rc, 0, "an unknown recipe refuses");
    assert!(!created, "a refused recipe writes nothing");

    let steps: Vec<String> = first_fleet_steps().iter().map(|s| s.join(" ")).collect();
    let spawns = steps
        .iter()
        .filter(|s| s.starts_with("fno agent spawn "))
        .count();
    assert_eq!(spawns, 2, "one lead and one worker spawn");
    assert!(steps
        .iter()
        .any(|s| s.starts_with("fno agent mail send worker ") && s.contains("--from-name lead")));
}
