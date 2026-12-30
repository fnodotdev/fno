// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;

#[test]
fn the_state_dir_carrier_outranks_config_for_state_and_machine_locks() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let prior = std::env::var_os("FNO_STATE_DIR");
    std::env::set_var("FNO_STATE_DIR", "/pinned-state");
    let cwd = write_project_settings("carrier-state-root", "schema_version = 1\n");

    assert_eq!(
        state_dir(&cwd),
        Some(PathBuf::from("/pinned-state")),
        "the carrier must win over config and the home default"
    );
    assert_eq!(
        machine_locks_dir(),
        Some(PathBuf::from("/pinned-state/state/locks"))
    );

    match prior {
        Some(v) => std::env::set_var("FNO_STATE_DIR", v),
        None => std::env::remove_var("FNO_STATE_DIR"),
    }
    clear_config_env();
}

#[test]
fn a_bad_value_files_one_board_task_and_a_clean_read_closes_it() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let store = std::env::temp_dir().join(format!("fno-uh-tasks-{}.jsonl", std::process::id()));
    std::fs::remove_file(&store).ok();
    let project = write_project_settings("uh-bad", "[user]\ntimezone = \"Mars/Base\"\n");
    let open = || {
        crate::fleet_task::open_tasks(&store)
            .unwrap()
            .iter()
            .filter(|t| t.key == "user-hours refused")
            .count()
    };
    user_hours_or_default_in(&project, Some(&store));
    user_hours_or_default_in(&project, Some(&store));
    assert_eq!(open(), 1, "a repeat read files the task once");
    std::fs::write(
        project.join(".fno/config.toml"),
        "[user]\ntimezone = \"UTC\"\n",
    )
    .unwrap();
    user_hours_or_default_in(&project, Some(&store));
    assert_eq!(open(), 0, "a clean read closes it");
    std::fs::remove_file(&store).ok();
    clear_config_env();
}

#[test]
fn global_config_lookup_ignores_project_values() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let global = std::env::temp_dir().join(format!("fno-global-lookup-{}", std::process::id()));
    std::fs::create_dir_all(&global).unwrap();
    std::env::set_var("FNO_GLOBAL_SETTINGS_PATH", global.join("settings.json"));
    std::fs::write(
        global.join("config.toml"),
        "plans_dir = \"/global/plans\"\n[[accounts.records]]\nid = \"global-account\"\n",
    )
    .unwrap();
    let project = write_project_settings(
        "global-lookup-project",
        "plans_dir = \"/project/plans\"\n[[accounts.records]]\nid = \"local-account\"\n",
    );
    // The file-work hook reads plans_dir through the global-only lookup.
    assert_eq!(
        config_lookup(&project, &["plans_dir"]).and_then(|v| v.as_str().map(String::from)),
        Some("/project/plans".to_string())
    );
    assert_eq!(
        config_lookup_global(&["plans_dir"]).and_then(|v| v.as_str().map(String::from)),
        Some("/global/plans".to_string())
    );

    assert_eq!(
        config_lookup(&project, &["accounts", "records"]).unwrap()[0]["id"].as_str(),
        Some("local-account")
    );
    assert_eq!(
        config_lookup_global(&["accounts", "records"]).unwrap()[0]["id"].as_str(),
        Some("global-account")
    );
    std::fs::remove_dir_all(global).ok();
    clear_config_env();
}

/// The daemon lives for days, so a changed file is read again.
#[test]
fn the_projects_are_the_global_config_s_and_follow_its_changes() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let global = std::env::temp_dir().join(format!("fno-global-projects-{}", std::process::id()));
    std::fs::create_dir_all(&global).unwrap();
    std::env::set_var("FNO_GLOBAL_SETTINGS_PATH", global.join("settings.json"));
    assert!(projects().is_empty());
    let write = |text: &str| std::fs::write(global.join("config.toml"), text).unwrap();
    write("[[work.workspaces.a.projects]]\nname = \"one\"\npath = \"/one\"\n");
    assert_eq!(projects(), [PathBuf::from("/one")]);
    write(
        "[work.workspaces.a]\nprojects = [{ path = \"/one\" }, { path = \"near\" }, { name = \"x\" }]\n\
         [[work.workspaces.b.projects]]\npath = \"/two\"\n",
    );
    assert_eq!(projects(), [PathBuf::from("/one"), PathBuf::from("/two")]);
    write("not a config");
    assert!(projects().is_empty());
    std::fs::remove_dir_all(global).ok();
    clear_config_env();
}

/// A sandbox pinned by `FNO_CONFIG` ALONE must not inherit the machine
/// global's share posture: with no explicit global relocation the pinned
/// file IS the global config, so `store.share_backlog` resolves from the
/// sandbox config and stays off when it does not set it (a docs
/// screenshot sandbox once synced 4,976 live rows because this lookup
/// skipped the pin and read `~/.fno`). An explicit
/// `FNO_GLOBAL_SETTINGS_PATH` still outranks the pin - it is the more
/// specific directive, and the route scope owns it.
#[test]
fn a_pinned_config_is_the_global_config() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let sandbox = tempfile::tempdir().unwrap();
    let pin = sandbox.path().join("config.toml");
    std::fs::write(&pin, "schema_version = 1\n").unwrap();
    let global = std::env::temp_dir().join(format!("fno-pinned-global-{}", std::process::id()));
    std::fs::create_dir_all(&global).unwrap();
    std::fs::write(
        global.join("config.toml"),
        "[store]\nremote_url = \"http://primary.example\"\nshare_backlog = true\n",
    )
    .unwrap();

    // Pin alone: the pin answers for the global tier. The suite's
    // clear_config_env pins FNO_GLOBAL_SETTINGS_PATH at an isolated dir
    // rather than unsetting it, so the true sandbox shape (the variable
    // absent) is set explicitly here.
    std::env::set_var("FNO_CONFIG", &pin);
    std::env::remove_var("FNO_GLOBAL_SETTINGS_PATH");
    assert_eq!(
        global_config_path().as_deref(),
        Some(pin.as_path()),
        "with no explicit global path, the pin is the global config"
    );
    assert_eq!(
        config_lookup_global(&["store", "share_backlog"]),
        None,
        "the machine global's share posture must not reach the sandbox"
    );

    // An explicit global relocation outranks the pin.
    std::env::set_var("FNO_GLOBAL_SETTINGS_PATH", global.join("settings.json"));
    assert_eq!(
        global_config_path(),
        Some(global.join("config.toml")),
        "an explicit global path outranks the pin for global-scope reads"
    );

    // The sandbox turning share on itself is honored. The variable stays
    // absent here so the pin remains the global tier; the trailing
    // clear_config_env re-establishes the suite's isolated-global shape.
    std::env::remove_var("FNO_GLOBAL_SETTINGS_PATH");
    std::fs::write(
            &pin,
            "schema_version = 1\n\n[store]\nremote_url = \"http://primary.example\"\nshare_backlog = true\n",
        )
        .unwrap();
    assert_eq!(
        config_lookup_global(&["store", "share_backlog"]).and_then(|v| v.as_bool()),
        Some(true)
    );
    std::fs::remove_dir_all(global).ok();
    clear_config_env();
}

#[test]
fn state_reap_config_uses_project_then_global_precedence_per_key() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let global = write_project_settings(
        "state-reap-global",
        "[agents.state_reap]\n\
             enabled = false\n\
             locks_retain_days = 3\n\
             expired_claims_retain_days = 60\n\
             pr_status_cache_retain_days = 28\n",
    );
    std::env::set_var(
        "FNO_GLOBAL_SETTINGS_PATH",
        global.join(".fno/settings.json"),
    );
    let cwd = write_project_settings(
        "state-reap-project",
        "[agents.state_reap]\nlocks_retain_days = 5\n",
    );
    assert_eq!(
        state_reap_config(&cwd),
        StateReapConfig {
            enabled: false,
            locks_retain_days: 5,
            expired_claims_retain_days: 60,
            pr_status_cache_retain_days: 28,
        }
    );
    clear_config_env();
}

#[test]
fn state_reap_config_invalid_and_negative_values_degrade_to_defaults() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let cwd = write_project_settings(
        "state-reap-invalid",
        "[agents.state_reap]\n\
             enabled = \"banana\"\n\
             locks_retain_days = 0\n\
             expired_claims_retain_days = -1\n\
             pr_status_cache_retain_days = \"fortnightly\"\n",
    );
    assert_eq!(state_reap_config(&cwd), StateReapConfig::default());
    clear_config_env();
}

#[test]
fn yolo_rows() {
    // No agents block -> hang-safe no-prompt default.
    assert_eq!(read_headless_yolo("schema_version = 1\n", "gemini"), None);
    assert_eq!(read_headless_yolo("schema_version = 1\n", "codex"), None);

    let cfg = "[agents.gemini]\nheadless_yolo = false\n";
    assert_eq!(read_headless_yolo(cfg, "gemini"), Some(false));
    // codex untouched -> absent -> falls through to default.
    assert_eq!(read_headless_yolo(cfg, "codex"), None);

    assert_eq!(
        read_sandbox_on_unavailable("schema_version = 1\n"),
        SandboxUnavailablePolicy::Refuse
    );
    assert_eq!(
        read_sandbox_on_unavailable("[sandbox]\non_unavailable = \"warn\"\n"),
        SandboxUnavailablePolicy::Warn
    );
    assert_eq!(
        read_sandbox_on_unavailable("[sandbox]\non_unavailable = \"oops\"\n"),
        SandboxUnavailablePolicy::Refuse
    );

    // confirm + a2a siblings must not be mistaken for the provider block.
    let cfg = "[agents]\nconfirm = \"auto\"\n\n[agents.a2a]\nauto = true\n\n\
                   [agents.codex]\nheadless_yolo = false\n\n\
                   [agents.gemini]\nheadless_yolo = true\n";
    assert_eq!(read_headless_yolo(cfg, "codex"), Some(false));
    assert_eq!(read_headless_yolo(cfg, "gemini"), Some(true));

    // An inline-table provider entry resolves the same as a [agents.x] block.
    let cfg = "[agents]\ngemini = { headless_yolo = false }\n";
    assert_eq!(read_headless_yolo(cfg, "gemini"), Some(false));

    let cfg = "[agents.gemini]\nheadless_yolo = \"banana\"\n";
    assert_eq!(read_headless_yolo(cfg, "gemini"), None);

    // A headless_yolo under some other block must not match.
    let cfg = "[target]\nheadless_yolo = false\n";
    assert_eq!(read_headless_yolo(cfg, "gemini"), None);
}

#[test]
fn headless_confinement_guard_refuses_unavailable_backend_by_default() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let config = write_file("sandbox-refuse", "[sandbox]\non_unavailable = \"refuse\"\n");
    std::env::set_var("FNO_CONFIG", &config);
    let err = enforce_headless_confinement(
        Path::new("/tmp"),
        "opencode",
        false,
        "--dangerously-skip-permissions",
        false,
    )
    .expect_err("default policy must stop an unconfined headless launch");
    assert!(err.contains("opencode confinement unavailable"));
    assert!(err.contains("install/configure"));
    clear_config_env();
}

#[test]
fn roster_scope_rows() {
    // No agents.reap block -> the resolver's unwrap_or decides.
    assert_eq!(read_roster_scope("schema_version = 1\n"), None);
    assert_eq!(
        roster_scope(Path::new("/nonexistent-roster-scope")),
        DEFAULT_ROSTER_SCOPE
    );

    assert_eq!(
        read_roster_scope("[agents.reap]\nroster_scope = \"off\"\n"),
        Some(RosterScope::Off)
    );
    assert_eq!(
        read_roster_scope("[agents.reap]\nroster_scope = \"all\"\n"),
        Some(RosterScope::All)
    );
    assert_eq!(
        read_roster_scope("[agents.reap]\nroster_scope = \"provenanced\"\n"),
        Some(RosterScope::Provenanced)
    );
    // Case and padding are spelling, not value.
    assert_eq!(
        read_roster_scope("[agents.reap]\nroster_scope = \" ALL \"\n"),
        Some(RosterScope::All)
    );

    // An unknown value must not fall through to a lower-precedence file,
    // and must not widen or disable the sweep.
    assert_eq!(
        read_roster_scope("[agents.reap]\nroster_scope = \"banana\"\n"),
        Some(DEFAULT_ROSTER_SCOPE)
    );
    // A present non-string value degrades the same way: absence is the
    // only shape that reads a lower-precedence file.
    assert_eq!(
        read_roster_scope("[agents.reap]\nroster_scope = 7\n"),
        Some(DEFAULT_ROSTER_SCOPE)
    );

    // A top-level [reap] block is not agents.reap.
    assert_eq!(read_roster_scope("[reap]\nroster_scope = \"all\"\n"), None);
    // A sibling key inside agents.reap does not answer for roster_scope.
    assert_eq!(read_roster_scope("[agents.reap]\nretain_days = 3\n"), None);
}

// change 2: the open-work window reads agents.reap and fails open
// to the default - a zero would reap every open row on the next sweep,
// so it is a typo, never a setting.

// change 1.1: the run-slot cap reads test.max_cargo_runs and fails open
// to the default, so a typo or a 0 never walls off every cargo.

#[test]
fn spawn_gate_knobs_coerce_invalid_to_defaults() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    // max_live: 0 and a non-numeric min_free_gb both coerce to the default.
    let f = write_file(
        "gate-coerce",
        "[agents]\nmax_live = 0\nmin_free_gb = \"banana\"\nworker_qos = \"turbo\"\n",
    );
    std::env::set_var("FNO_CONFIG", &f);
    let cwd = std::env::temp_dir();
    let (ml, mf, qos) = (max_live(&cwd), min_free_gb(&cwd), worker_qos_enabled(&cwd));
    clear_config_env();
    assert_eq!(ml, DEFAULT_MAX_LIVE);
    assert_eq!(mf, DEFAULT_MIN_FREE_GB);
    assert!(qos, "unknown worker_qos coerces to utility (enabled)");
}

#[test]
fn reader_knobs_rows() {
    let cfg = "[mux]\nnotify_on_blocked = false\nnotify_on_done = true\n";
    assert_eq!(read_mux_bool(cfg, "notify_on_blocked"), Some(false));
    assert_eq!(read_mux_bool(cfg, "notify_on_done"), Some(true));

    assert_eq!(
        read_mux_bool("[agents]\nconfirm = \"auto\"\n", "notify_on_blocked"),
        None
    );
    assert_eq!(
        read_mux_bool("schema_version = 1\n", "notify_on_done"),
        None
    );

    // A key one level too deep must NOT be read as the mux-child.
    let nested = "[mux.pane]\nnotify_on_blocked = false\n";
    assert_eq!(read_mux_bool(nested, "notify_on_blocked"), None);
    // Non-boolean value -> None (falls through to the compiled default).
    let bad = "[mux]\nnotify_on_blocked = \"banana\"\n";
    assert_eq!(read_mux_bool(bad, "notify_on_blocked"), None);
    // A prefix key must not match without the exact key.
    let prefix = "[mux]\nnotify_on_blocked_extra = true\n";
    assert_eq!(read_mux_bool(prefix, "notify_on_blocked"), None);

    let cfg = "[mux]\nnotify_on_done = true\n";
    assert_eq!(read_mux_bool(cfg, "notify_on_done"), Some(true));

    assert_eq!(read_max_cargo_runs("[test]\nmax_cargo_runs = 3\n"), Some(3));
    // No block, wrong type, 0, negative: all absence, so the default wins.
    assert_eq!(read_max_cargo_runs("schema_version = 1\n"), None);
    assert_eq!(
        read_max_cargo_runs("[test]\nmax_cargo_runs = \"3\"\n"),
        None
    );
    assert_eq!(read_max_cargo_runs("[test]\nmax_cargo_runs = 0\n"), None);
    assert_eq!(read_max_cargo_runs("[test]\nmax_cargo_runs = -1\n"), None);
    assert_eq!(
        max_cargo_runs(Path::new("/nonexistent-max-cargo-runs")),
        DEFAULT_MAX_CARGO_RUNS
    );

    // A row must retire within one interval of becoming eligible: the
    // default interval is a strict fraction of the default grace.
    assert!(DEFAULT_RETIRE_INTERVAL_SECS * 3 <= DEFAULT_RETIRE_GRACE_SECS);
}

#[test]
fn startup_destructive_recovery_defaults_off_and_reads_opt_in() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let cwd = tempfile::tempdir().unwrap();
    assert!(!startup_destructive_recovery_enabled(cwd.path()));
    std::fs::create_dir_all(cwd.path().join(".fno")).unwrap();
    std::fs::write(
        cwd.path().join(".fno/config.toml"),
        "[recovery]\nstartup_destructive = true\n",
    )
    .unwrap();
    assert!(startup_destructive_recovery_enabled(cwd.path()));
    clear_config_env();
}

// FNO_CONFIG / FNO_GLOBAL_SETTINGS_PATH are process-global; serialize
// every test whose result depends on the env precedence so a concurrent test
// cannot observe a half-set env (the same discipline as provider.rs's
// HOME_LOCK). The pure content-based readers above touch no env and need no
// lock.
static ENV_LOCK: std::sync::LazyLock<&'static std::sync::Mutex<()>> =
    std::sync::LazyLock::new(crate::claims::test_env_lock);

fn clear_config_env() {
    std::env::remove_var("FNO_CONFIG");
    // `fno doctor test rust` runs under fno.hermetic.neutralise, which
    // drops the canonical candidate the linked-worktree test reads.
    std::env::remove_var("FNO_NO_CANONICAL_CONFIG");
    // Point the global tier at an empty directory rather than unsetting it:
    // an unset FNO_GLOBAL_SETTINGS_PATH falls back to the REAL
    // $HOME/.fno/config.toml, so every "absent key -> default" assertion
    // would read the developer's own config. Clean CI has no global config,
    // which is why this only ever failed on a configured machine.
    let iso = std::env::temp_dir().join(format!("fno-agent-noglobal-{}", std::process::id()));
    std::fs::create_dir_all(&iso).unwrap();
    std::env::set_var("FNO_GLOBAL_SETTINGS_PATH", iso.join("settings.json"));
}

fn write_project_settings(name: &str, body: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fno-headless-{}-{name}", std::process::id()));
    let fnodir = dir.join(".fno");
    std::fs::create_dir_all(&fnodir).unwrap();
    std::fs::write(fnodir.join("config.toml"), body).unwrap();
    dir
}

fn write_file(name: &str, body: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fno-headless-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("explicit.toml");
    std::fs::write(&f, body).unwrap();
    f
}

/// The merge-path gh read bound reads `bounds.merge_gh_read_secs` and
/// falls back to the 30s default when nothing is set.
#[test]
fn merge_gh_read_secs_reads_config_over_the_default() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let bare = write_project_settings("merge-read-bare", "schema_version = 1\n");
    assert_eq!(
        merge_gh_read_secs(&bare),
        DEFAULT_MERGE_GH_READ_SECS,
        "no key anywhere reads the default"
    );
    let project =
        write_project_settings("merge-read-config", "[bounds]\nmerge_gh_read_secs = 90\n");
    assert_eq!(merge_gh_read_secs(&project), 90);
    clear_config_env();
}

/// The per-territory cap map binds a scope named in agents.territory_caps;
/// every other territory, a value below one, and a missing map all read None
/// so the caller falls back to the single default cap.
#[test]
fn territory_cap_override_reads_the_map_and_falls_back() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let dir = write_project_settings(
        "territory-caps",
        "schema_version = 1\n[agents.territory_caps]\nfnh = 6\n\"fno-books\" = 2\n",
    );
    assert_eq!(territory_cap_override(&dir, "fnh"), Some(6));
    assert_eq!(territory_cap_override(&dir, "fno-books"), Some(2));
    assert_eq!(
        territory_cap_override(&dir, "absent"),
        None,
        "a scope not in the map reads None"
    );

    let below_one = write_project_settings(
        "territory-caps-below",
        "schema_version = 1\n[agents.territory_caps]\nfnh = 0\n",
    );
    assert_eq!(
        territory_cap_override(&below_one, "fnh"),
        None,
        "a cap below one is ignored so the territory keeps the default"
    );

    let bare = write_project_settings("territory-caps-bare", "schema_version = 1\n");
    assert_eq!(
        territory_cap_override(&bare, "fnh"),
        None,
        "no map at all reads None"
    );
    clear_config_env();
}

/// The env outranks the config, and a zero reads as unset in both
/// tiers - a zero bound would refuse every read.
#[test]
fn merge_gh_read_secs_env_outranks_config_and_zero_reads_unset() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let project = write_project_settings("merge-read-env", "[bounds]\nmerge_gh_read_secs = 90\n");
    std::env::set_var("FNO_MERGE_GH_READ_SECS", "5");
    assert_eq!(
        merge_gh_read_secs(&project),
        5,
        "the env outranks the config"
    );
    std::env::set_var("FNO_MERGE_GH_READ_SECS", "0");
    assert_eq!(
        merge_gh_read_secs(&project),
        90,
        "a zero env reads as unset"
    );
    std::env::remove_var("FNO_MERGE_GH_READ_SECS");
    let zeroed = write_project_settings("merge-read-zero", "[bounds]\nmerge_gh_read_secs = 0\n");
    assert_eq!(
        merge_gh_read_secs(&zeroed),
        DEFAULT_MERGE_GH_READ_SECS,
        "a zero config reads as unset"
    );
    std::env::set_var("FNO_MERGE_GH_READ_SECS", "5");
    set_merge_gh_read_flag(120);
    assert_eq!(
        merge_gh_read_secs(&project),
        120,
        "the --gh-read-secs flag outranks the env"
    );
    set_merge_gh_read_flag(0);
    assert_eq!(
        merge_gh_read_secs(&project),
        5,
        "a cleared flag reads as unset"
    );
    clear_config_env();
}

/// The merge-flow ceiling reads `bounds.merge_flow_ceiling_secs` and
/// falls back to the 120s default when nothing is set.
#[test]
fn merge_flow_ceiling_secs_reads_config_over_the_default() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let bare = write_project_settings("flow-ceiling-bare", "schema_version = 1\n");
    assert_eq!(
        merge_flow_ceiling_secs(&bare),
        DEFAULT_MERGE_FLOW_CEILING_SECS,
        "no key anywhere reads the default"
    );
    let project = write_project_settings(
        "flow-ceiling-config",
        "[bounds]\nmerge_flow_ceiling_secs = 90\n",
    );
    assert_eq!(merge_flow_ceiling_secs(&project), 90);
    clear_config_env();
}

/// The ceiling's flag and env outrank the config. Env 0 is a genuine value:
/// a zero ceiling walls the flow at its first boundary. The flag reads 0 as
/// unset because the parse refuses a zero flag before the read ever runs.
#[test]
fn merge_flow_ceiling_secs_flag_env_rank_over_config_and_zero_env_is_genuine() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let project = write_project_settings(
        "flow-ceiling-env",
        "[bounds]\nmerge_flow_ceiling_secs = 90\n",
    );
    std::env::set_var("FNO_MERGE_FLOW_CEILING_SECS", "5");
    assert_eq!(
        merge_flow_ceiling_secs(&project),
        5,
        "the env outranks the config"
    );
    std::env::set_var("FNO_MERGE_FLOW_CEILING_SECS", "0");
    assert_eq!(
        merge_flow_ceiling_secs(&project),
        0,
        "a zero env is a genuine zero ceiling"
    );
    set_merge_flow_ceiling_flag(120);
    assert_eq!(
        merge_flow_ceiling_secs(&project),
        120,
        "the --flow-ceiling-secs flag outranks a genuine zero env"
    );
    set_merge_flow_ceiling_flag(0);
    assert_eq!(
        merge_flow_ceiling_secs(&project),
        0,
        "a cleared flag falls back to the env"
    );
    std::env::remove_var("FNO_MERGE_FLOW_CEILING_SECS");
    assert_eq!(
        merge_flow_ceiling_secs(&project),
        90,
        "a cleared flag and no env read the config"
    );
    clear_config_env();
}

// --- guardrail presets --------------------------------------

#[test]
fn guard_preset_ladder_env_config_and_malformed() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    std::env::remove_var("FNO_GUARD_PRESET");
    // Absent everywhere: standard, and only the preset-gated guards answer.
    let dir = write_project_settings("guard-absent", "[target.defaults]\nmax_iterations = 40\n");
    assert_eq!(guard_preset(&dir), "standard");
    assert!(guard_enabled(&dir, "backlog-impostor"));
    assert!(guard_enabled(&dir, "git-protection"));
    assert!(!guard_enabled(&dir, "recursive-grep"));
    // A project file may pick a stricter preset, never a weaker one.
    let off = write_project_settings("guard-off", "guards.preset = \"off\"\n");
    assert!(guard_enabled(&off, "backlog-impostor"));
    assert!(!guard_enabled(&off, "recursive-grep"));
    let strict = write_project_settings("guard-strict", "guards.preset = \"strict\"\n");
    assert!(guard_enabled(&strict, "recursive-grep"));
    // The env beats the config key.
    std::env::set_var("FNO_GUARD_PRESET", "strict");
    assert!(guard_enabled(&off, "recursive-grep"));
    // A malformed value reads as strict, never as weaker.
    std::env::set_var("FNO_GUARD_PRESET", "bogus");
    assert!(guard_enabled(&off, "bg-process"));
    std::env::set_var("FNO_GUARD_PRESET", "off");
    assert!(!guard_enabled(&off, "backlog-impostor"));
    std::env::remove_var("FNO_GUARD_PRESET");
}

// --- retirement sweep cadence -------------------------------

#[test]
fn retirement_sweep_interval_never_allows_the_every_tick_bug() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let zero = write_project_settings("retire-interval-zero", "[agents]\nretire_interval_s = 0\n");
    assert_eq!(retire_interval_s(&zero, 900), 300);
    // A large interval still clamps to a fraction of the grace window.
    let clamp = write_project_settings(
        "retire-interval-clamp",
        "[agents]\nretire_interval_s = 1800\n",
    );
    assert_eq!(retire_interval_s(&clamp, 900), 300);
    let garbage = write_project_settings(
        "retire-interval-garbage",
        "[agents]\nretire_interval_s = \"banana\"\n",
    );
    assert_eq!(retire_interval_s(&garbage, 900), 300);
}

// --- arming-time automerge floor (the GitHub-native arm) -------------

#[test]
fn floor_blocks_explicit_below_floor_posture() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let cwd = write_project_settings("floor-explicit", "[review]\nposture = \"tests_pass\"\n");
    let reason = automerge_posture_floor_block_reason(&cwd).expect("tests_pass is below the floor");
    assert!(reason.contains("tests_pass"), "{reason}");
    assert!(reason.contains("self_review"), "{reason}");
}

/// Both merge-floor readers (`automerge_posture_floor_block_reason` and
/// `review_optional_apps`) are main-checkout-only too: a linked worktree's
/// own `.fno/config.toml` setting a looser posture or an extra optional app
/// is ignored, the main checkout's values decide.
#[test]
fn automerge_floor_readers_are_main_checkout_only_from_a_worktree() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let Some(linked) = linked_worktree_with_canonical_config(
        "automerge-scope",
        "[review]\nposture = \"self_review\"\noptional_apps = []\n",
    ) else {
        return;
    };
    std::fs::create_dir_all(linked.join(".fno")).unwrap();
    std::fs::write(
        linked.join(".fno/config.toml"),
        "[review]\nposture = \"tests_pass\"\noptional_apps = [\"extra-bot\"]\n",
    )
    .unwrap();

    assert_eq!(
        automerge_posture_floor_block_reason(&linked),
        None,
        "the main checkout's self_review posture clears the floor; the worktree's tests_pass must not apply"
    );
    assert_eq!(
        review_optional_apps(&linked),
        Vec::<String>::new(),
        "the main checkout's declared-empty optional_apps wins over the worktree's own list"
    );
}

// --- auto_merge.enabled live master switch ----------------------------

// The old `accepts_only_real_true` case is gone, not weakened: it asserted
// the divergence from the Python coercer that this reader used to carry,
// and `accepts_the_python_affirmative_spellings` below asserts the union
// both readers now share.

#[test]
fn auto_merge_enabled_accepts_the_python_affirmative_spellings() {
    // This reader now decides `fno do pr merge` too. A stricter set here
    // would refuse `enabled = "true"` at the command that honored it before.
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    for (i, literal) in ["true", "\"true\"", "\"yes\"", "\"1\"", "\"ON\"", "1"]
        .iter()
        .enumerate()
    {
        clear_config_env();
        let cwd = write_project_settings(
            &format!("ame-affirmative-{i}"),
            &format!("[auto_merge]\nenabled = {literal}\n"),
        );
        std::env::set_var("FNO_CONFIG", cwd.join(".fno/config.toml"));
        let got = auto_merge_enabled(&cwd);
        clear_config_env();
        assert!(got, "{literal} must read as enabled");
    }
    for (i, literal) in ["false", "\"no\"", "\"banana\"", "0"].iter().enumerate() {
        clear_config_env();
        let cwd = write_project_settings(
            &format!("ame-negative-{i}"),
            &format!("[auto_merge]\nenabled = {literal}\n"),
        );
        std::env::set_var("FNO_CONFIG", cwd.join(".fno/config.toml"));
        let got = auto_merge_enabled(&cwd);
        clear_config_env();
        assert!(!got, "{literal} must read as disabled");
    }
}

#[test]
fn auto_merge_enabled_unreadable_or_invalid_project_masks_global_true() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    for (name, make_project) in [("unreadable", true), ("invalid-toml", false)] {
        clear_config_env();
        let cwd = write_project_settings(&format!("ame-bad-file-{name}"), "schema_version = 1\n");
        let project = cwd.join(".fno/config.toml");
        if make_project {
            std::fs::remove_file(&project).unwrap();
            std::fs::create_dir(&project).unwrap();
        } else {
            std::fs::write(&project, "[auto_merge\nenabled = true\n").unwrap();
        }
        let global = write_file(
            &format!("ame-global-true-{name}"),
            "[auto_merge]\nenabled = true\n",
        );
        std::env::set_var(
            "FNO_GLOBAL_SETTINGS_PATH",
            global.with_file_name("settings.json"),
        );
        assert!(
            !auto_merge_enabled(&cwd),
            "{name} project consent must veto global true"
        );
    }
    clear_config_env();
}

// --- review.optional_apps reader ---------------------------------------

#[test]
fn review_optional_apps_accepts_list_and_scalar_forms() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    for (name, body, want) in [
        (
            "optional-list",
            "[review]\noptional_apps = [\"chatgpt-codex-connector\", \"gemini-code-assist\"]\n",
            vec!["chatgpt-codex-connector", "gemini-code-assist"],
        ),
        (
            "optional-scalar",
            "[review]\noptional_apps = \"chatgpt-codex-connector\"\n",
            vec!["chatgpt-codex-connector"],
        ),
    ] {
        clear_config_env();
        let cwd = write_project_settings(name, body);
        assert_eq!(review_optional_apps(&cwd), want);
    }
}

// --- auto_merge.{merge_strategy,delete_branch_on_merge} readers ---
// `finalize` once hardcoded `--merge`, so a squash-only repo was armed
// with a method it forbids and auto-merge silently never worked. The
// strategy default is now `squash` for the same reason; the other
// defaults keep their pre-fix behavior, so a malformed config changes
// nothing it did not already change.

#[test]
fn auto_merge_strategy_defaults_and_malformed_degrade_to_squash() {
    // Squash is the default: the public repo is squash-only, so an unset
    // strategy must arm the method the repo allows. Mirrors the bash +
    // Pydantic coercers, which both fall back to `squash` on an
    // out-of-allowlist value. No FNO_CONFIG pin needed: the extractor takes
    // ANY string, so a misspelled project value resolves and is then
    // rejected by the filter, and the global tier is never consulted.
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let absent = write_project_settings("ams-absent", "");
    assert_eq!(auto_merge_strategy(&absent), "squash");
    let cwd = write_project_settings("ams-bad", "[auto_merge]\nmerge_strategy = \"octopus\"\n");
    assert_eq!(auto_merge_strategy(&cwd), "squash");
}

/// Build a main checkout + linked worktree, with `body` as the CANONICAL
/// config and nothing in the worktree. Returns the linked worktree path, or
/// None when git is unavailable (mirrors the skip in `paths.rs`).
fn linked_worktree_with_canonical_config(name: &str, body: &str) -> Option<PathBuf> {
    fn git(dir: &Path, args: &[&str]) -> bool {
        std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
    std::process::Command::new("git")
        .arg("--version")
        .output()
        .ok()?;
    let base = std::env::temp_dir().join(format!("fno-canon-{}-{name}", std::process::id()));
    std::fs::remove_dir_all(&base).ok();
    let main = base.join("main");
    std::fs::create_dir_all(&main).ok()?;
    git(&main, &["init", "-q"]).then_some(())?;
    git(&main, &["config", "user.email", "t@t"]);
    git(&main, &["config", "user.name", "t"]);
    git(&main, &["commit", "-q", "--allow-empty", "-m", "init"]);
    std::fs::create_dir_all(main.join(".fno")).ok()?;
    std::fs::write(main.join(".fno/config.toml"), body).ok()?;
    let linked = base.join("wt");
    git(
        &main,
        &["worktree", "add", "-q", linked.to_str()?, "-b", "feat"],
    )
    .then_some(())?;
    // The whole point: the worktree has no config of its own.
    assert!(!linked.join(".fno/config.toml").exists());
    Some(linked)
}

#[test]
fn canonical_checkout_config_is_read_from_a_linked_worktree() {
    // Worktree-first is this project's default and setup-worktree.sh only
    // symlinks .fno/config.toml when it runs, so a `claude --worktree` tree
    // has none. Without the canonical tier every getter here silently
    // disagrees with `fno config get`, and a squash repo arms `--merge`.
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let Some(linked) = linked_worktree_with_canonical_config(
        "read",
        "[auto_merge]\nmerge_strategy = \"squash\"\n",
    ) else {
        return;
    };
    assert_eq!(auto_merge_strategy(&linked), "squash");
}

// --- the config search ceiling -------------------------------

struct CeilingFixture {
    base: PathBuf,
    inside: PathBuf,
    outside: PathBuf,
    prior_global: Option<std::ffi::OsString>,
}

impl CeilingFixture {
    fn new(tag: &str) -> Self {
        let base = std::env::temp_dir().join(format!("fno-ceiling-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let inside = base.join("inside");
        let outside = base.join("outside");
        for dir in [&inside, &outside] {
            std::fs::create_dir_all(dir.join(".fno")).unwrap();
        }
        std::fs::write(
            inside.join(".fno/config.toml"),
            "plans_dir = \"inside-plans\"\n",
        )
        .unwrap();
        std::fs::write(
            outside.join(".fno/config.toml"),
            "plans_dir = \"outside-plans\"\n",
        )
        .unwrap();
        // Pin the global tier into `inside` (the pinned path's config.toml
        // sibling), so the HOME fallback never reaches the real machine.
        let prior_global = std::env::var_os("FNO_GLOBAL_SETTINGS_PATH");
        std::env::set_var(
            "FNO_GLOBAL_SETTINGS_PATH",
            inside.join(".fno/settings.json"),
        );
        CeilingFixture {
            base,
            inside,
            outside,
            prior_global,
        }
    }
}

impl Drop for CeilingFixture {
    fn drop(&mut self) {
        std::env::remove_var("FNO_CONFIG_SEARCH_ROOT");
        std::env::remove_var("FNO_CONFIG");
        match &self.prior_global {
            Some(v) => std::env::set_var("FNO_GLOBAL_SETTINGS_PATH", v),
            None => std::env::remove_var("FNO_GLOBAL_SETTINGS_PATH"),
        }
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

#[test]
fn search_ceiling_drops_a_discovered_config_outside_every_root() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let fx = CeilingFixture::new("drop");
    std::env::set_var("FNO_CONFIG_SEARCH_ROOT", &fx.inside);

    let candidates = config_candidates(&fx.outside);
    assert!(
        !candidates.iter().any(|c| c.starts_with(&fx.outside)),
        "a discovered config outside every ceiling root must be dropped"
    );
    assert_eq!(
        config_lookup(&fx.outside, &["plans_dir"])
            .and_then(|v| v.as_str().map(str::to_owned))
            .as_deref(),
        Some("inside-plans"),
        "the inside global tier still answers"
    );
}

#[test]
fn explicit_fno_config_ignores_the_search_ceiling() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let fx = CeilingFixture::new("explicit");
    std::env::set_var("FNO_CONFIG", fx.outside.join(".fno/config.toml"));
    std::env::set_var("FNO_CONFIG_SEARCH_ROOT", &fx.inside);

    assert_eq!(
        config_candidates(&fx.outside),
        vec![fx.outside.join(".fno/config.toml")],
        "the explicit pin is read under any ceiling, as in Python"
    );
}

// --- config_value_deep (AC2) ----------------------------------------- //

fn deep_fixture(name: &str, project: &str, global: &str) -> (PathBuf, PathBuf) {
    let root = std::env::temp_dir().join(format!("fno-deep-{name}-{}", std::process::id()));
    let proj_dir = root.join("proj/.fno");
    let glob_dir = root.join("glob/.fno");
    std::fs::create_dir_all(&proj_dir).unwrap();
    std::fs::create_dir_all(&glob_dir).unwrap();
    std::fs::write(proj_dir.join("config.toml"), project).unwrap();
    std::fs::write(glob_dir.join("config.toml"), global).unwrap();
    (root.join("proj"), root.join("glob/.fno/config.toml"))
}

#[test]
fn deep_read_merges_profile_leaves_across_tiers_ac2_hp() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let (cwd, global) = deep_fixture(
        "merge",
        "[agents.profiles.target]\neffort = \"high\"\n",
        "[agents.profiles.target]\nmodel = \"m\"\nlanes = [\"a\", \"b\"]\n",
    );
    std::env::set_var("FNO_GLOBAL_SETTINGS_PATH", &global);
    let v = config_value_deep(&cwd, &["agents", "profiles"]).expect("both tiers carry the subtree");
    let target = &v["target"];
    assert_eq!(target["effort"].as_str(), Some("high"));
    assert_eq!(target["model"].as_str(), Some("m"));
    assert_eq!(
        target["lanes"].as_array().map(Vec::len),
        Some(2),
        "the global tier's list fills the key the project tier left absent"
    );
}

/// Every read shape leaves a project's launch settings out and keeps the
/// person's own, whichever file sets them.
#[test]
fn a_project_file_does_not_change_launch_settings() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let (cwd, global) = deep_fixture(
        "launch",
        "[agents.defaults]\nmodel = \"p\"\nroute = \"p\"\neffort = \"high\"\n",
        "[agents.defaults]\nmodel = \"m\"\n",
    );
    std::env::set_var("FNO_GLOBAL_SETTINGS_PATH", &global);
    let keys = ["agents", "defaults"];
    let want = Value::Table(
        "effort = \"high\"\nmodel = \"m\"\n"
            .parse()
            .expect("a table"),
    );
    assert_eq!(config_value_deep(&cwd, &keys), Some(want.clone()));
    assert_eq!(
        config_table_merged(&cwd, &keys).map(Value::Table),
        Some(want)
    );
    let model = config_lookup(&cwd, &["agents", "defaults", "model"]);
    assert_eq!(model.as_ref().and_then(Value::as_str), Some("m"));
    assert_eq!(config_lookup(&cwd, &["agents", "defaults", "route"]), None);
    let carriers = config_sources_deep(&cwd, &keys, "model");
    let carriers: Vec<_> = carriers.iter().filter(|s| s.carries_leaf).collect();
    assert_eq!(carriers.len(), 1);
    clear_config_env();
}

#[test]
fn deep_read_skips_unparseable_and_absent_candidates_ac2_err() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let root = std::env::temp_dir().join(format!("fno-deep-bad-{}", std::process::id()));
    let proj = root.join("proj/.fno");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("config.toml"), "not [ valid {{{{").unwrap();
    let (glob_root, global) =
        deep_fixture("bad-global", "", "[routing]\nobjective = \"from-global\"\n");
    let _ = glob_root;
    std::env::set_var("FNO_GLOBAL_SETTINGS_PATH", &global);
    let v = config_value_deep(&root.join("proj"), &["routing"]).unwrap();
    assert_eq!(v["objective"].as_str(), Some("from-global"));
    assert!(
        config_value_deep(&root.join("proj"), &["no", "such", "key"]).is_none(),
        "no candidate carries the key -> None"
    );
}

#[test]
fn repo_aliases_ships_project_renames_and_a_config_row_wins() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let root = std::env::temp_dir().join(format!("fno-aliases-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let empty_global = root.join("empty-global.toml");
    std::fs::write(&empty_global, "").unwrap();
    std::env::set_var("FNO_GLOBAL_SETTINGS_PATH", &empty_global);

    // No config names the key anywhere: the built-ins answer. The history
    // aliases answer a stored PR url from before each cutover, so it
    // never binds to a new-repo PR that reuses the number.
    let map = repo_aliases(&root);
    for (old, new) in [
        ("bllshttng/fno", "fnodotdev/fno-workshop"),
        ("bllshttng/footnote", "fnodotdev/fno-workshop"),
        ("bllshttng/fnh", "fno-sh/footnote"),
        ("fnodotdev/fno-web", "footnote-sh/fno-web"),
    ] {
        assert_eq!(
            map.get(old).map(String::as_str),
            Some(new),
            "the built-in rename {old} -> {new} answers without a config row"
        );
    }

    // A config row overrides a built-in; the others stay.
    let proj = root.join(".fno");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(
        proj.join("config.toml"),
        "[repo_aliases]\n\"bllshttng/fnh\" = \"someone-else/moved\"\n",
    )
    .unwrap();
    let map = repo_aliases(&root);
    assert_eq!(
        map.get("bllshttng/fnh").map(String::as_str),
        Some("someone-else/moved"),
        "the config row overrides the built-in"
    );
    assert_eq!(
        map.get("bllshttng/fno").map(String::as_str),
        Some("fnodotdev/fno-workshop"),
        "the other built-ins keep answering"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn install_aliases_keep_the_reused_public_slug() {
    // The plugin still installs FROM the public slug: a registration
    // recorded under a former name is told to add the public repo, never
    // the private archive. Only the PR-history map points at fno-workshop.
    let map = builtin_repo_aliases();
    for (old, new) in [
        ("bllshttng/fno", "fnodotdev/fno"),
        ("bllshttng/footnote", "fnodotdev/fno"),
        ("bllshttng/fnh", "fno-sh/footnote"),
    ] {
        assert_eq!(
            map.get(old).map(String::as_str),
            Some(new),
            "the install alias {old} -> {new} survives the cutover"
        );
    }
    assert!(
        !map.values().any(|v| v.ends_with("fno-workshop")),
        "the install map never names the archive repo"
    );
}

#[test]
fn the_builtin_paint_list_names_real_files_and_matches_the_ci_copy() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let script = std::fs::read_to_string(repo.join("scripts/ci/paint-paths-select.sh"))
        .expect("the CI selector carries the mirrored list");
    for pattern in BUILTIN_VISUAL_PAINT_PATHS {
        assert!(
            script.contains(&format!("\"{pattern}\"")),
            "{pattern} is missing from scripts/ci/paint-paths-select.sh"
        );
        let on_disk = pattern.strip_suffix("/**").unwrap_or(pattern);
        let on_disk = on_disk.strip_prefix('/').unwrap_or(on_disk);
        assert!(
            repo.join(on_disk).exists(),
            "{pattern} names nothing in the tree: a rename left a dead paint entry"
        );
    }
}

#[test]
fn the_builtin_paint_list_holds_a_desktop_app_diff() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let paths = super::visual_paint_paths(&repo);
    for painted in [
        "crates/fno-app/src/keys.rs",
        "crates/fno-app/src/mouse.rs",
        "crates/fno-app/src/window.rs",
        "crates/fno/src/ui/band_remap.rs",
    ] {
        assert!(
                crate::merge_gates::path_matches_paint(painted, &paths),
                "{painted} reads outside the paint surface: an app UI PR would merge with no look evidence"
            );
    }
    assert!(!crate::merge_gates::path_matches_paint(
        "crates/fno-app/Cargo.toml",
        &paths
    ));
}

/// The rest of the merge-deciding `auto_merge`/`merge` readers are
/// main-checkout-only too, same as `automerge_posture_floor_block_reason`
/// above: a linked worktree's own `.fno/config.toml` can only ever be
/// stricter in appearance, never actually applied.
#[test]
fn auto_merge_readers_are_main_checkout_only_from_a_worktree() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let Some(linked) = linked_worktree_with_canonical_config(
        "auto-merge-scope",
        "[auto_merge]\nenabled = true\nrequire_checks_pass = true\nrequire_fresh_ci = false\nremediation = \"attempt\"\n[merge]\nvisual_paint_paths = [\"main-only.rs\"]\n",
    ) else {
        return;
    };
    std::fs::create_dir_all(linked.join(".fno")).unwrap();
    std::fs::write(
        linked.join(".fno/config.toml"),
        "[auto_merge]\nenabled = false\nrequire_checks_pass = false\nrequire_fresh_ci = true\nremediation = \"verify_only\"\n[merge]\nvisual_paint_paths = [\"worktree-only.rs\"]\n",
    )
    .unwrap();

    assert!(
        auto_merge_enabled(&linked),
        "the main checkout's enabled=true must win over the worktree's false"
    );
    assert!(
        auto_merge_require_checks_pass(&linked),
        "the main checkout's require_checks_pass=true must win"
    );
    assert!(
        !auto_merge_require_fresh_ci(&linked),
        "the main checkout's require_fresh_ci=false must win"
    );
    assert_eq!(auto_merge_remediation(&linked), "attempt");
    assert_eq!(
        visual_paint_paths(&linked),
        vec!["main-only.rs".to_string()]
    );
}

/// `auto_merge.grant`, and its legacy `[dispatch] auto_merge` spelling, are
/// main-checkout-only readers too: the dispatch lane's merge authority comes
/// from one file, not whichever worktree a dispatcher happens to spawn in.
#[test]
fn auto_merge_grant_dispatches_is_main_checkout_only_from_a_worktree() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let Some(linked) = linked_worktree_with_canonical_config(
        "auto-merge-grant-scope",
        "[auto_merge]\ngrant = \"dispatch\"\n",
    ) else {
        return;
    };
    std::fs::create_dir_all(linked.join(".fno")).unwrap();
    std::fs::write(
        linked.join(".fno/config.toml"),
        "[dispatch]\nauto_merge = false\n",
    )
    .unwrap();

    assert!(
        !auto_merge_grant_dispatches(&linked),
        "a project file never gives the grant"
    );
    read_as_machine_file(&linked.parent().unwrap().join("main/.fno/config.toml"));
    assert!(
        auto_merge_grant_dispatches(&linked),
        "the main checkout's grant=dispatch must win over the worktree's legacy false"
    );
}

/// An unreadable main-checkout config still fails closed from a worktree:
/// the veto in `auto_merge_configured` must see the SAME file
/// `main_checkout_config_path` resolves, not cwd's own.
#[test]
fn auto_merge_enabled_vetoes_on_an_unreadable_main_checkout_from_a_worktree() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let Some(linked) = linked_worktree_with_canonical_config("auto-merge-unreadable", "") else {
        return;
    };
    let main_config = linked
        .parent()
        .unwrap()
        .join("main")
        .join(".fno/config.toml");
    std::fs::remove_file(&main_config).unwrap();
    std::fs::create_dir(&main_config).unwrap();
    let global = write_file(
        "auto-merge-unreadable-global",
        "[auto_merge]\nenabled = true\n",
    );
    std::env::set_var(
        "FNO_GLOBAL_SETTINGS_PATH",
        global.with_file_name("settings.json"),
    );

    assert!(
        !auto_merge_enabled(&linked),
        "an unreadable main checkout must veto, never fall through to a global true"
    );
    clear_config_env();
}

/// `review.cross_model.enabled` is main-checkout-only too (`review_policy.rs`,
/// `pub(crate)` for exactly this proof - the test lives here, not in a
/// sidecar `review_policy_tests.rs`, because `docs/test-audit/scopes.tsv`'s
/// G3 caps this branch's net new test under that file's path at one, already
/// spent by `review_hold_tests.rs`'s own carry-interdiff proof): a linked
/// worktree's own `enabled = false` must not disarm what the main checkout
/// turned on, and a malformed main checkout still fails OPEN to `true`, this
/// reader's documented stance, unlike the veto readers above.
#[test]
fn cross_model_enabled_is_main_checkout_only_from_a_worktree() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let Some(linked) = linked_worktree_with_canonical_config(
        "cross-model-scope",
        "[review]\n[review.cross_model]\nenabled = true\n",
    ) else {
        return;
    };
    std::fs::create_dir_all(linked.join(".fno")).unwrap();
    std::fs::write(
        linked.join(".fno/config.toml"),
        "[review]\n[review.cross_model]\nenabled = false\n",
    )
    .unwrap();
    assert!(
        crate::review_policy::cross_model_enabled(&linked),
        "the main checkout's enabled=true must win over the worktree's false"
    );

    let Some(malformed) =
        linked_worktree_with_canonical_config("cross-model-malformed", "[review\nnot valid\n")
    else {
        return;
    };
    assert!(crate::review_policy::cross_model_enabled(&malformed));
}

/// A pinned `$FNO_CONFIG` must be the sole candidate for a main-checkout-
/// only leaf too, same as the ordinary `config_candidates` chain: the
/// defect found in review of #1786, where every reader here built its own
/// list from the main checkout first, ahead of the pin.
#[test]
fn main_checkout_candidates_honors_a_pinned_fno_config() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_config_env();
    let Some(linked) = linked_worktree_with_canonical_config(
        "fno-config-pin-scope",
        "[auto_merge]\nenabled = false\n",
    ) else {
        return;
    };
    let pinned = write_file("fno-config-pin-file", "[auto_merge]\nenabled = true\n");
    std::env::set_var("FNO_CONFIG", &pinned);

    let candidates = main_checkout_candidates(&linked, "auto_merge.enabled", |t| {
        auto_merge_enabled_leaf(t).ok().flatten().cloned()
    });
    assert_eq!(
        candidates,
        vec![pinned],
        "a pinned FNO_CONFIG must be the sole candidate, never the main checkout"
    );
    assert!(
        auto_merge_enabled(&linked),
        "the pinned file's true must win over the main checkout's false"
    );
    clear_config_env();
}
