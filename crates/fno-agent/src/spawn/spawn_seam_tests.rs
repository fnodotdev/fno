use super::*;

fn argv(tokens: &[&str]) -> Vec<String> {
    tokens.iter().map(|t| t.to_string()).collect()
}

fn resume_row(harness: &str, model: Option<&str>) -> crate::state::RegistryEntry {
    let mut row = crate::state::RegistryEntry::default();
    row.name = "t-resumed".to_string();
    row.harness = Some(harness.to_string());
    row.model = model.map(str::to_string);
    row.cwd = "/wt/t-resumed".to_string();
    row.harness_session_id = Some("11111111-2222-3333-4444-555555555555".to_string());
    row
}

#[test]
fn resume_pin_injects_the_row_harness_and_model_axes_left_free() {
    let row = resume_row("claude", Some("never-a-declared-model"));
    let mut args = argv(&[
        "spawn",
        "--name",
        "t-resumed",
        "--resume=11111111-2222-3333-4444-555555555555",
        "--cwd",
        "/wt/t-resumed",
        "hello",
    ]);
    let refusal = resume_route_pin(&mut args, &[row]);
    assert!(refusal.is_none(), "the pin admits: {refusal:?}");
    let joined = args.join(" ");
    assert!(
        joined.contains("--harness claude"),
        "the row harness pins: {joined}"
    );
    assert!(
        joined.contains("-m never-a-declared-model"),
        "the row model pins when no lane serves it: {joined}"
    );
}

#[test]
fn resume_pin_leaves_a_no_row_resume_untouched() {
    let mut args = argv(&[
        "spawn",
        "--name",
        "t-unknown",
        "--resume=99999999-2999-3333-4444-555555555555",
        "hello",
    ]);
    let refusal = resume_route_pin(&mut args, &[]);
    assert!(refusal.is_none(), "no row admits unchanged: {refusal:?}");
    assert!(
        !args.contains(&"--harness".to_string()),
        "no row, no pin: {:?}",
        args
    );
}

#[test]
fn a_resume_harness_contradiction_refuses_with_the_corrected_command() {
    let row = resume_row("claude", None);
    let mut args = argv(&[
        "spawn",
        "--name",
        "t-resumed",
        "--resume=11111111-2222-3333-4444-555555555555",
        "-H",
        "codex",
        "hello",
    ]);
    let err = resume_route_pin(&mut args, &[row])
        .expect("a harness contradiction refuses with the corrected command");
    assert!(
        err.contains("--resume=11111111-2222-3333-4444-555555555555"),
        "the corrected command carries the glued spelling: {err}"
    );
    assert!(
        err.contains("-H claude") && err.contains("--substrate thread"),
        "the corrected command carries the row harness and thread lane: {err}"
    );
}

#[test]
fn a_name_another_spawn_reserved_refuses_and_names_its_holder() {
    let tmp = tempfile::tempdir().unwrap();
    let rival = |pid: u32| crate::claims::AcquireOpts {
        pid: Some(pid),
        root: Some(tmp.path().to_path_buf()),
        ..Default::default()
    };
    // A live rival client holds the name: the race refuses and names it.
    let _ = crate::claims::acquire(
        "spawn-name:t-second-pass",
        "spawn-cli:1",
        rival(std::process::id()),
    );
    assert_eq!(
        reserve_name("t-Second-Pass", Some(tmp.path())),
        Err("spawn-cli:1".to_string())
    );
    // A rival client that exited frees the name with no release.
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let dead = child.id();
    child.wait().unwrap();
    let _ = crate::claims::acquire("spawn-name:t-gone", "spawn-cli:2", rival(dead));
    assert_eq!(reserve_name("t-gone", Some(tmp.path())), Ok(()));
    // The node's window claim outlives that client: its worker name
    // stays taken, so a sibling spawn mints the next suffix.
    let window = crate::claims::AcquireOpts {
        pid_unavailable: true,
        ttl_ms: Some(900_000),
        root: Some(tmp.path().to_path_buf()),
        ..Default::default()
    };
    let _ = crate::claims::acquire("node:x-win", "spawn-handover:t-gone", window);
    assert!(handover_worker_names(Some(tmp.path())).contains("t-gone"));
}

#[test]
fn a_refused_admission_reserves_no_name_and_keeps_its_reason() {
    let refused = crate::spawn_admission::Admission {
        argv: Vec::new(),
        stderr: vec!["fno agent spawn: refused".to_string()],
        exit: Some(2),
        stdout: None,
        take_over: None,
        model_basis: None,
        events: Vec::new(),
    };
    assert_eq!(reservable_name(&refused, false), None);
    assert_eq!(refused.stderr, ["fno agent spawn: refused"]);
    let ok = crate::spawn_admission::Admission {
        argv: argv(&["spawn", "--name", "w1"]),
        exit: None,
        ..refused
    };
    assert_eq!(reservable_name(&ok, false), Some("w1".to_string()));
    assert_eq!(reservable_name(&ok, true), None);
}

#[test]
fn a_sealed_spawn_carries_no_grant_and_any_other_keeps_them() {
    let cwd = Path::new(".");
    assert!(granted_dirs(cwd, true).is_empty());
    assert_eq!(granted_dirs(cwd, false), worker_writable_dirs(cwd));
}

/// One env pin that restores the previous value on drop. Scoped here so
/// the seam test does not depend on another module's fixture.
struct EnvPin(&'static str, Option<std::ffi::OsString>);

impl EnvPin {
    fn set(name: &'static str, value: impl AsRef<std::ffi::OsStr>) -> Self {
        let old = std::env::var_os(name);
        std::env::set_var(name, value);
        EnvPin(name, old)
    }
}

impl Drop for EnvPin {
    fn drop(&mut self) {
        match self.1.take() {
            Some(v) => std::env::set_var(self.0, v),
            None => std::env::remove_var(self.0),
        }
    }
}

/// One state root under a temp home, with every root pin a grant reads.
struct GrantRoot {
    base: tempfile::TempDir,
    state: PathBuf,
    _pins: Vec<EnvPin>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

fn grant_root() -> GrantRoot {
    let lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let base = tempfile::tempdir().expect("tempdir");
    let state = base.path().canonicalize().expect("resolves").join(".fno");
    for dir in ["agents/remote", "install"] {
        std::fs::create_dir_all(state.join(dir)).expect("mkdir");
    }
    std::fs::write(state.join("config.toml"), "[review]\nmax_rounds = 3\n").expect("writes");
    let pins = vec![
        EnvPin::set("FNO_STATE_DIR", &state),
        EnvPin::set("FNO_HOME", &state),
        EnvPin::set("FNO_AGENT_HOME", state.join("agents")),
        EnvPin::set("FNO_CLAIMS_ROOT", state.parent().expect("a home")),
        EnvPin::set("FNO_CONFIG", state.join("config.toml")),
        EnvPin::set("FNO_CACHE_HOME", base.path().join("cache")),
    ];
    GrantRoot {
        base,
        state,
        _pins: pins,
        _lock: lock,
    }
}

fn covers(grants: &[String], path: &Path) -> bool {
    grants.iter().any(|grant| path.starts_with(grant))
}

#[test]
fn a_worker_is_granted_named_state_folders_and_nothing_its_gates_trust() {
    let root = grant_root();
    std::fs::create_dir_all(root.state.join("a-new-folder")).expect("mkdir");
    let grants = worker_writable_dirs(root.base.path());
    for name in WORKER_STATE_DIRS {
        assert!(
            covers(&grants, &root.state.join(name)),
            "{name}: {grants:?}"
        );
    }
    for name in WORKER_AGENTS_DIRS {
        let dir = root.state.join("agents").join(name);
        assert!(covers(&grants, &dir), "{name}: {grants:?}");
    }
    for name in PROTECTED_STATE.iter().chain(&["a-new-folder"]) {
        let path = root.state.join(name);
        assert!(!covers(&grants, &path), "{name}: {grants:?}");
    }
    for name in PROTECTED_AGENTS {
        let path = root.state.join("agents").join(name);
        assert!(!covers(&grants, &path), "{name}: {grants:?}");
    }
    let cache = root.base.path().join("cache").canonicalize();
    assert!(covers(&grants, &cache.expect("created")), "{grants:?}");
    let codex = crate::provider::codex_writable_roots_for(root.base.path(), false);
    assert!(
        grants.iter().all(|grant| codex.contains(grant)),
        "{codex:?}"
    );

    // A named folder that resolves into a protected one is no grant.
    std::fs::remove_dir_all(root.state.join("db")).expect("removes");
    std::os::unix::fs::symlink(root.state.join("install"), root.state.join("db")).expect("links");
    let grants = worker_writable_dirs(root.base.path());
    assert!(!covers(&grants, &root.state.join("install")), "{grants:?}");
}

/// Each lane builds its own argv or params from the one list, so each is read
/// where it lands: a path is granted when it stands as a whole token or a
/// quoted value.
#[test]
fn no_lane_grants_the_state_root_the_agents_home_the_trust_folder_or_a_file_codex_cannot_mount() {
    let root = grant_root();
    std::fs::create_dir_all(root.state.join("trust")).expect("mkdir");
    let journal = root.state.join("agents/events.db");
    std::fs::write(&journal, "").expect("writes");
    let _carrier = EnvPin::set(WORKER_ADD_DIRS_ENV, "");
    let cwd = root.base.path();
    export_worker_dirs(cwd);
    let mut thread = serde_json::json!({});
    crate::codex_thread::attach_codex_thread_state_dirs(&mut thread);
    let lanes = [
        (
            "exec",
            crate::codex_ask::build_argv_create(cwd, "go", false, None, None, None, &[]),
        ),
        ("resume", crate::provider::codex_writable_config_args(cwd)),
        (
            "claude add-dir and pane",
            crate::pane_spawn::simple::grant_tokens("claude"),
        ),
        ("thread", vec![thread.to_string()]),
    ];
    for (lane, tokens) in &lanes {
        let grants = |path: &Path| {
            let path = path.to_string_lossy();
            let quoted = format!("\"{path}\"");
            tokens
                .iter()
                .any(|token| *token == path || token.contains(&quoted))
        };
        assert!(grants(&root.state.join("db")), "{lane}: {tokens:?}");
        for closed in ["", "trust", "agents"] {
            let path = match closed {
                "" => root.state.clone(),
                name => root.state.join(name),
            };
            assert!(!grants(&path), "{lane} grants {}", path.display());
        }
        // One file among the writable paths fails every command on Linux.
        if ["exec", "resume"].contains(lane) {
            assert_eq!(grants(&journal), TAKES_FILES, "{lane}: {tokens:?}");
        }
    }
    let recorded = vec![journal.to_string_lossy().into_owned()];
    let kept = narrow_state_roots(recorded.clone());
    assert_eq!(kept == recorded, TAKES_FILES, "{kept:?}");
}

/// The state root and the agents home are read-only here, so each write
/// lands only through a named folder.
#[test]
fn every_worker_write_lands_with_only_the_named_folders_writable() {
    use std::os::unix::fs::PermissionsExt;
    // SAFETY: geteuid has no preconditions. Root ignores the mode bits.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let root = grant_root();
    worker_writable_dirs(root.base.path());
    let mode = |path: &Path, bits| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(bits)).expect("chmod");
    };
    let closed = [root.state.join("agents"), root.state.clone()];
    for dir in &closed {
        mode(dir, 0o555);
    }
    let ruling = |journal: &str| {
        let row = serde_json::json!({
            "ts": "2026-12-23T00:00:00Z", "type": "operator_decision", "source": "target",
            "data": {"decision_id": "d-0aa0aa0a", "decision": "Park: wait"},
        });
        crate::event_store::append_envelope(&root.state.join(journal), &row.to_string(), None)
            .map(drop)
            .map_err(|e| e.to_string())
    };
    let folder = |name: &str| {
        std::fs::write(
            crate::state_layout::place(&root.state, name).join("probe"),
            "x",
        )
        .map_err(|e| e.to_string())
    };
    let claim = crate::claims::acquire(
        "node:x-aaaa",
        "target-session:worker",
        crate::claims::AcquireOpts {
            pid: Some(std::process::id()),
            events_dir: Some(root.state.join("spaces/demo")),
            ..Default::default()
        },
    );
    let writes = [
        (
            "claim",
            match claim {
                crate::claims::AcquireOutcome::Acquired(_) => Ok(()),
                other => Err(format!("{other:?}")),
            },
        ),
        (
            "graph",
            crate::backlog::open(&crate::graph_get::default_graph_path())
                .map(drop)
                .map_err(|e| e.to_string()),
        ),
        ("ruling journal", ruling("events.jsonl")),
        ("ruling index", ruling("decisions.jsonl")),
        ("space journal", ruling("spaces/demo/events.jsonl")),
        ("push stamp", folder("push-stamps")),
        ("review hold", folder("review-invocations")),
        ("request budget", folder("locks")),
        ("retro", folder("retro-pending")),
    ];
    let config = std::fs::OpenOptions::new()
        .append(true)
        .create_new(true)
        .open(root.state.join("settings.yaml"));
    for dir in closed.iter().rev() {
        mode(dir, 0o755);
    }
    for (name, wrote) in writes {
        assert_eq!(wrote, Ok(()), "{name}");
    }
    assert!(config.is_err(), "a new settings file is refused");
}

#[test]
fn a_thread_that_carries_the_whole_state_root_is_cut_to_the_named_grants() {
    let root = grant_root();
    let state = root.state.to_string_lossy().into_owned();
    let policy = crate::codex_thread::sandbox_policy_with_roots(
        &serde_json::json!({"type": "workspaceWrite", "writableRoots": [state, "/repo/.git"]}),
        &[state.clone()],
    );
    let named = policy.pointer("/writableRoots").cloned().expect("roots");
    let grants: Vec<String> = serde_json::from_value(named).expect("a root list");
    assert!(!grants.contains(&state), "{grants:?}");
    assert!(grants.contains(&"/repo/.git".to_string()), "{grants:?}");
    assert!(covers(&grants, &root.state.join("db")), "{grants:?}");
    assert!(
        !covers(&grants, &root.state.join("config.toml")),
        "{grants:?}"
    );
}

#[test]
fn the_vault_slice_beside_a_vault_plans_dir_is_granted_and_a_covered_parent_is_not() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let base = std::env::temp_dir().join(format!("fno-seam-vault-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let proj = base.join("proj");
    std::fs::create_dir_all(proj.join(".fno")).unwrap();
    let config = base.join("config.toml");

    // Scenario A: a vault plans dir grants the slice beside it.
    let plans = base.join("vault/internal/fno/plans");
    std::fs::create_dir_all(&plans).unwrap();
    std::fs::write(
        &config,
        format!(
            "plans_dir = \"{}\"\n\n[project]\nid = \"fno\"\n",
            plans.display()
        ),
    )
    .unwrap();
    let _cfg = EnvPin::set("FNO_CONFIG", &config);
    let _state = EnvPin::set("FNO_STATE_DIR", &base.join("state"));
    let dirs = worker_writable_dirs(&proj);
    let slice = plans
        .parent()
        .unwrap()
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(
        dirs.contains(&slice),
        "the vault slice rides the grant: {dirs:?}"
    );

    // Scenario B: a plans dir inside the state root adds no parent grant.
    let covered = base.join("state/spaces/fno/plans");
    std::fs::create_dir_all(&covered).unwrap();
    std::fs::write(
        &config,
        format!(
            "plans_dir = \"{}\"\n\n[project]\nid = \"fno\"\n",
            covered.display()
        ),
    )
    .unwrap();
    let dirs = worker_writable_dirs(&proj);
    let covered_str = covered
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let slice_str = covered.parent().unwrap().to_string_lossy().into_owned();
    assert!(
        dirs.contains(&covered_str),
        "the covered plans dir still rides: {dirs:?}"
    );
    assert!(
        !dirs.contains(&slice_str),
        "no parent already under a grant joins: {dirs:?}"
    );

    // Scenario C: a plans dir whose leaf is not `plans` grants no parent.
    let shallow = base.join("shallow/plans-dir");
    std::fs::create_dir_all(&shallow).unwrap();
    std::fs::write(
        &config,
        format!(
            "plans_dir = \"{}\"\n\n[project]\nid = \"fno\"\n",
            shallow.display()
        ),
    )
    .unwrap();
    let dirs = worker_writable_dirs(&proj);
    let shallow_str = shallow
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let shallow_parent = shallow
        .parent()
        .unwrap()
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(
        dirs.contains(&shallow_str),
        "the plans dir itself still rides: {dirs:?}"
    );
    assert!(
        !dirs.contains(&shallow_parent),
        "no parent of a non-plans-leaf dir joins: {dirs:?}"
    );

    // Scenario D: a plans leaf under a slice not named for the project
    // grants no parent.
    let wide = base.join("wide/plans");
    std::fs::create_dir_all(&wide).unwrap();
    std::fs::write(
        &config,
        format!(
            "plans_dir = \"{}\"\n\n[project]\nid = \"fno\"\n",
            wide.display()
        ),
    )
    .unwrap();
    let dirs = worker_writable_dirs(&proj);
    let wide_str = wide.canonicalize().unwrap().to_string_lossy().into_owned();
    let wide_parent = wide
        .parent()
        .unwrap()
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(
        dirs.contains(&wide_str),
        "the plans dir still rides: {dirs:?}"
    );
    assert!(
        !dirs.contains(&wide_parent),
        "no parent outside the project-named slice joins: {dirs:?}"
    );
    std::fs::remove_dir_all(&base).ok();
}

#[test]
fn only_a_bounded_codex_code_spawn_needs_the_grant_and_the_probe() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cwd = dir.path();
    let is_bounded_codex_code_spawn = |args: &[String]| is_bounded_codex_code_spawn(args, cwd);
    let note_reader = |args: &[String]| note_reader(args, cwd);
    let code = |extra: &[&str]| {
        let mut t = vec!["spawn", "w", "-H", "codex"];
        t.extend_from_slice(extra);
        t.extend_from_slice(&["--", "/fno:target x-1"]);
        is_bounded_codex_code_spawn(&argv(&t))
    };
    assert!(code(&[]));
    assert!(!code(&["--yolo"]));
    assert!(!code(&["--promote"]));
    assert!(!code(&["--machine", "mac2"]), "that host checks its own");
    let here = crate::name_ledger::local_bus_host();
    assert!(code(&["--machine", &here]), "a pin to this machine");
    assert!(!code(&["--permission-mode", "danger-full-access:never"]));
    assert!(
        code(&["--permission-mode", "danger-full-access"]),
        "no mode"
    );
    // A mode stands behind the fence by the time the probe runs. Without a
    // prompt in front, the same words are the prompt.
    let mode = ["--permission-mode", "danger-full-access:never"];
    let head = ["spawn", "--name", "w", "-H", "codex", "--node", "x-1"];
    let fenced = |prompt: &[&str], words: &[&str]| {
        is_bounded_codex_code_spawn(&argv(&[&head[..], prompt, &["--"], words].concat()))
    };
    assert!(!fenced(&["hi"], &mode));
    assert!(!fenced(
        &["hi"],
        &["--permission-mode=danger-full-access:never"]
    ));
    assert!(fenced(
        &["hi"],
        &["--permission-mode", "workspace-write:never"]
    ));
    assert!(fenced(&[], &mode), "a prompt sets no access");
    assert!(
        fenced(&["hi"], &[&mode[..], &["--yolo"]].concat()),
        "refused"
    );
    // A headless start gets the checks in each spelling, until config takes
    // its sandbox off.
    let config = cwd.join(".fno/config.toml");
    std::fs::create_dir_all(cwd.join(".fno")).unwrap();
    crate::agents_config::read_as_machine_file(&config);
    for (setting, is_checked) in [("false", true), ("true", false)] {
        std::fs::write(
            &config,
            format!("[agents.codex]\nheadless_yolo = {setting}\n"),
        )
        .unwrap();
        for lane in [
            &["--once"][..],
            &["-o"],
            &["--as", "headless"],
            &["--as=headless"],
        ] {
            assert_eq!(code(lane), is_checked, "{lane:?} {setting}");
            assert!(!code(&[lane, &["--yolo"]].concat()), "{lane:?}");
        }
        assert!(code(&["--as", "thread"]), "the setting is headless only");
    }
    assert!(is_bounded_codex_code_spawn(&argv(&[
        "spawn", "w", "-H", "codex", "--node", "x-1", "--", "hi"
    ])));
    assert!(!is_bounded_codex_code_spawn(&argv(&[
        "spawn", "w", "-H", "codex", "--", "say hi"
    ])));
    assert!(!is_bounded_codex_code_spawn(&argv(&[
        "spawn",
        "w",
        "-H",
        "claude",
        "--",
        "/fno:target x-1"
    ])));
    // The option in the note differs per kind of start, and a headless start
    // prints its own.
    use crate::codex_blocked::Reader;
    for (kind, reader) in [
        ("headless", None),
        ("pane", Some(Reader::Pane)),
        ("thread", Some(Reader::Thread)),
    ] {
        let start = argv(&["spawn", "w", "-H", "codex", "--as", kind, "--", "hi"]);
        assert!(note_reader(&start) == reader, "{kind}");
        let mode = ["--permission-mode", "danger-full-access:never", "hi"];
        let head = ["spawn", "w", "-H", "codex", "--as", kind, "--"];
        let full = argv(&[&head[..], &mode[..]].concat());
        assert!(note_reader(&full).is_none(), "{kind} has no sandbox");
    }
}

#[test]
fn the_loop_gate_judges_a_prompt_file_seed_but_never_reads_stdin() {
    let file = std::env::temp_dir().join(format!("fno-gate-seed-{}.txt", std::process::id()));
    std::fs::write(&file, "/fno:target x-1").unwrap();
    let path = file.to_string_lossy().into_owned();
    assert_eq!(
        gate_seed(&argv(&["spawn", "--name", "w", "--prompt-file", &path])).as_deref(),
        Some("/fno:target x-1")
    );
    assert_eq!(
        gate_seed(&argv(&[
            "spawn",
            "--name",
            "w",
            "--prompt-file",
            &path,
            "--",
            "hi"
        ]))
        .as_deref(),
        Some("hi")
    );
    assert_eq!(
        gate_seed(&argv(&["spawn", "--name", "w", "--prompt-file", "-"])),
        None
    );
    std::fs::remove_file(&file).ok();
}

#[test]
fn evals_sandbox_resolves_under_the_state_dir() {
    let state = tempfile::tempdir().expect("tempdir");
    // SAFETY: single-key env write, restored before the test returns; the
    // crate's other env-scoped tests hold the same contract.
    let previous = std::env::var_os("FNO_STATE_DIR");
    unsafe { std::env::set_var("FNO_STATE_DIR", state.path()) };
    assert_eq!(
        evals_claude_config_dir(),
        Some(state.path().join("db/evals/claude-config"))
    );
    match previous {
        Some(v) => unsafe { std::env::set_var("FNO_STATE_DIR", v) },
        None => unsafe { std::env::remove_var("FNO_STATE_DIR") },
    }
}

#[test]
fn staging_copies_the_ambient_auth_files_into_the_sandbox() {
    let state = tempfile::tempdir().expect("tempdir");
    let ambient = tempfile::tempdir().expect("tempdir");
    std::fs::write(ambient.path().join(".credentials.json"), br#"{"auth":1}"#).unwrap();
    std::fs::write(
        ambient.path().join(".claude.json"),
        br#"{"onboarded":true}"#,
    )
    .unwrap();
    std::fs::write(ambient.path().join("settings.json"), br#"{"model":"opus"}"#).unwrap();
    let plugins = ambient.path().join("plugins");
    std::fs::create_dir_all(&plugins).unwrap();
    std::fs::write(ambient.path().join("unrelated.txt"), b"skip").unwrap();
    // SAFETY: same single-key contract as the resolver test above.
    let state_previous = std::env::var_os("FNO_STATE_DIR");
    let config_previous = std::env::var_os("CLAUDE_CONFIG_DIR");
    unsafe {
        std::env::set_var("FNO_STATE_DIR", state.path());
        std::env::set_var("CLAUDE_CONFIG_DIR", ambient.path());
    }
    let staged = stage_evals_claude_config().expect("staged sandbox");
    assert_eq!(staged, state.path().join("db/evals/claude-config"));
    // An abandoned temp from a dead runner sweeps on a later stage; a
    // fresh temp (a live stage) survives.
    let orphan = staged.join(".claude.json.stage-dead");
    std::fs::write(&orphan, b"{}").unwrap();
    {
        let f = std::fs::File::options().write(true).open(&orphan).unwrap();
        f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(7200))
            .unwrap();
    }
    let fresh = staged.join(".credentials.json.stage-live");
    std::fs::write(&fresh, b"{}").unwrap();
    assert!(stage_evals_claude_config().is_some());
    assert!(!orphan.exists());
    assert!(fresh.exists());
    std::fs::remove_file(&fresh).ok();
    let creds = std::fs::read(staged.join(".credentials.json")).unwrap();
    assert_eq!(creds, br#"{"auth":1}"#);
    let onboarding = std::fs::read(staged.join(".claude.json")).unwrap();
    assert_eq!(onboarding, br#"{"onboarded":true}"#);
    assert!(!staged.join("unrelated.txt").exists());
    let link = std::fs::read_link(staged.join("plugins")).expect("plugins symlink");
    assert_eq!(link, plugins);
    assert!(staged.join("settings.json").is_file());
    match state_previous {
        Some(v) => unsafe { std::env::set_var("FNO_STATE_DIR", v) },
        None => unsafe { std::env::remove_var("FNO_STATE_DIR") },
    }
    match config_previous {
        Some(v) => unsafe { std::env::set_var("CLAUDE_CONFIG_DIR", v) },
        None => unsafe { std::env::remove_var("CLAUDE_CONFIG_DIR") },
    }
}

/// The ambient `cleanupPeriodDays: 99999` copied verbatim would disable
/// claude's own project-dir expiry inside the sandbox forever; the staged
/// copy carries the sandbox's own short window instead, and every other
/// key round-trips untouched.
#[test]
fn the_staged_settings_carries_the_sandbox_cleanup_window() {
    let state = tempfile::tempdir().expect("tempdir");
    let ambient = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        ambient.path().join("settings.json"),
        br#"{"model":"opus","cleanupPeriodDays":99999}"#,
    )
    .unwrap();
    // SAFETY: single-key env writes, restored before the test returns; the
    // crate's other env-scoped tests hold the same contract.
    let state_previous = std::env::var_os("FNO_STATE_DIR");
    let config_previous = std::env::var_os("CLAUDE_CONFIG_DIR");
    unsafe {
        std::env::set_var("FNO_STATE_DIR", state.path());
        std::env::set_var("CLAUDE_CONFIG_DIR", ambient.path());
    }
    let staged = stage_evals_claude_config().expect("staged sandbox");
    // Typed read: the staged keys must parse as the real types, not just
    // compare equal as JSON values.
    #[derive(serde::Deserialize)]
    struct StagedSettings {
        model: String,
        #[serde(rename = "cleanupPeriodDays")]
        cleanup_period_days: u32,
    }
    let staged_settings: StagedSettings = serde_json::from_slice(
        &std::fs::read(staged.join("settings.json")).expect("staged settings"),
    )
    .expect("staged settings parse");
    assert_eq!(staged_settings.cleanup_period_days, 30);
    assert_eq!(staged_settings.model, "opus");
    match state_previous {
        Some(v) => unsafe { std::env::set_var("FNO_STATE_DIR", v) },
        None => unsafe { std::env::remove_var("FNO_STATE_DIR") },
    }
    match config_previous {
        Some(v) => unsafe { std::env::set_var("CLAUDE_CONFIG_DIR", v) },
        None => unsafe { std::env::remove_var("CLAUDE_CONFIG_DIR") },
    }
}

/// An ambient settings.json claude itself tolerates as absent must not fail
/// the spawn: the stage keeps the bytes verbatim.
#[test]
fn an_unparseable_ambient_settings_stages_verbatim() {
    let state = tempfile::tempdir().expect("tempdir");
    let ambient = tempfile::tempdir().expect("tempdir");
    std::fs::write(ambient.path().join("settings.json"), b"not json").unwrap();
    // SAFETY: same single-key contract as the resolver test above.
    let state_previous = std::env::var_os("FNO_STATE_DIR");
    let config_previous = std::env::var_os("CLAUDE_CONFIG_DIR");
    unsafe {
        std::env::set_var("FNO_STATE_DIR", state.path());
        std::env::set_var("CLAUDE_CONFIG_DIR", ambient.path());
    }
    let staged = stage_evals_claude_config().expect("staged sandbox");
    let bytes = std::fs::read(staged.join("settings.json")).expect("staged settings");
    assert_eq!(bytes, b"not json");
    match state_previous {
        Some(v) => unsafe { std::env::set_var("FNO_STATE_DIR", v) },
        None => unsafe { std::env::remove_var("FNO_STATE_DIR") },
    }
    match config_previous {
        Some(v) => unsafe { std::env::set_var("CLAUDE_CONFIG_DIR", v) },
        None => unsafe { std::env::remove_var("CLAUDE_CONFIG_DIR") },
    }
}

#[test]
fn only_a_code_worker_on_this_machines_codex_server_needs_its_login() {
    let hosted = |extra: &[&str]| {
        let mut args = argv(&["spawn", "--harness", "codex"]);
        args.extend(argv(extra));
        is_hosted_codex_code_spawn(&args)
    };
    assert!(hosted(&["--node", "x-1"]));
    assert!(hosted(&["--node", "x-1", "--yolo"]), "posture is no login");
    assert!(!hosted(&["what does this do?"]), "a question needs no push");
    assert!(!hosted(&["--node", "x-1", "--substrate", "headless"]));
    assert!(!hosted(&["--node", "x-1", "--as", "headless"]));
    assert!(!hosted(&["--node", "x-1", "-o"]));
    assert!(!hosted(&["--node", "x-1", "--machine", "mac2"]));
    assert!(!hosted(&["--node", "x-1", "--print"]));
}

/// A worker moved to its node's worktree must have one folder in its argv,
/// whatever spelling the caller used, and an untouched prompt.
#[test]
fn a_moved_worker_keeps_one_cwd_and_its_prompt() {
    let args = |line: &str| line.split(' ').map(String::from).collect::<Vec<_>>();
    for typed in ["--cwd /a", "-c /a", "--cwd=/a", ""] {
        let line = format!("spawn --as pane {typed} --name w -- /x --cwd /b");
        let moved = with_cwd(args(&line.replace("  ", " ")), Path::new("/wt"));
        assert_eq!(
            moved,
            args("spawn --cwd /wt --as pane --name w -- /x --cwd /b")
        );
    }
}

/// A pane moves to its node's worktree only inside the node's own repo, and
/// never when the caller asked to stay.
#[test]
fn a_pane_never_moves_for_a_node_of_another_repo() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = |name: &str| {
        let dir = tmp.path().join(name);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let made = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&dir)
            .status();
        assert!(made.is_ok_and(|status| status.success()));
        dir
    };
    let (one, other) = (repo("one"), repo("other"));
    assert!(is_same_repo(&one, &one.join("src")));
    assert!(!is_same_repo(&other, &one));
    assert!(!is_same_repo(tmp.path(), tmp.path()), "no repo at all");

    let args = |line: &str| line.split(' ').map(String::from).collect::<Vec<_>>();
    let pane = |flag: &str| {
        args(&format!(
            "spawn --as pane {flag} -H codex --node x-1 $fno:target x-1"
        ))
    };
    assert!(is_pane_to_home(&pane("--no-merge"), Path::new("/repo")));
    for stays in ["--here", "--in-place", "--machine=m", "--yolo"] {
        assert!(
            !is_pane_to_home(&pane(stays), Path::new("/repo")),
            "{stays}"
        );
    }
    // A node with no row has no repo of its own to move to.
    crate::codex_profile::IN_FORCE.set(true);
    let kept = home_codex_target(pane("--no-merge"), &one, false);
    crate::codex_profile::IN_FORCE.set(false);
    assert_eq!(kept, Ok(pane("--no-merge")));
}
