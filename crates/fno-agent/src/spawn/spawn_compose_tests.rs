use super::*;

/// The node read follows the config chain's state_dir, not the
/// env-and-HOME default: a spawn under the documented FNO_CONFIG
/// sandbox (docs/path-config.md) must see the rows that sandbox's
/// write doors created, and must NOT fall through to the caller's
/// real graph.
#[test]
fn graph_row_for_reads_the_configured_store() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        format!("schema_version = 1\nstate_dir = \"{}\"\n", state.display()),
    )
    .unwrap();
    let entries = vec![serde_json::json!({
        "id": "x-cccc", "slug": "x-cccc", "title": "the loop node",
        "type": "feature", "status": "ready", "priority": "p2",
        "project": "proj", "domain": "code",
        "created_at": "2026-11-29T00:00:00Z",
    })];
    crate::graph_store::seed_rows(&state.join("graph.json"), &entries).unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(home.join(".fno")).unwrap();
    let _config_pin = crate::claims::EnvVarGuard::set("FNO_CONFIG", &config.to_string_lossy());
    let _state_clear = crate::claims::EnvVarGuard::unset("FNO_STATE_DIR");
    let _home_pin = crate::claims::EnvVarGuard::set("HOME", &home.to_string_lossy());
    let row = graph_row_for("x-cccc");
    assert!(row.is_some(), "the configured store's row must read");
    // The withhold arm: with no config pin the read leaves the sandbox
    // for the (empty) pinned home, never the caller's real graph.
    drop(_config_pin);
    assert!(graph_row_for("x-cccc").is_none());
}

/// A pick's model rides behind the fence: it opens a fence when none
/// exists, joins a lane bundle, yields to a typed `--model`, and refuses
/// to join an `--argv` payload with a named line instead of dropping.
#[test]
fn a_pick_model_rides_the_harness_argv() {
    fn argv(t: &[&str]) -> Vec<String> {
        t.iter().map(|s| s.to_string()).collect()
    }
    fn pin(a: &[String], mut bundle: Vec<String>) -> (Vec<String>, Vec<String>) {
        let mut stderr = Vec::new();
        fence_model(a, &mut bundle, "claude-haiku-5-5".into(), &mut stderr);
        (bundle, stderr)
    }
    let seed = argv(&["spawn", "--name", "w", "/fno:target x-1"]);
    assert_eq!(
        pin(&seed, vec![]).0,
        argv(&["--", "--model", "claude-haiku-5-5"])
    );
    let lane = argv(&["--", "--verbose"]);
    assert_eq!(
        pin(&seed, lane).0,
        argv(&["--", "--verbose", "--model", "claude-haiku-5-5"])
    );
    let typed = argv(&["spawn", "go", "--", "-m", "sonnet"]);
    assert!(pin(&typed, vec![]).0.is_empty(), "the typed model wins");
    let fenced = argv(&["spawn", "go", "--", "--verbose"]);
    assert_eq!(
        pin(&fenced, vec![]).0,
        argv(&["--model", "claude-haiku-5-5"])
    );
    let (bundle, stderr) = pin(&argv(&["spawn", "--argv", "claude"]), vec![]);
    assert!(bundle.is_empty());
    assert!(stderr[0].contains("model skipped"), "{stderr:?}");
}

type Saved = Vec<(&'static str, Option<std::ffi::OsString>)>;

/// The per-process fake world the CLAIMS root pins to, for the whole
/// run. The claims pin is SET-FOREVER and the dir is never deleted:
/// restoring it reopens live-$HOME claims reads (28 CI failures), and
/// a deleted dir starves later readers of a readable-empty world (6).
/// The STATE pins are NOT set-forever: a persisting empty state world
/// shadows the tests that pin their own (5 CI failures), so those
/// snapshot-restore like the config path.
fn fake_root() -> &'static std::path::Path {
    static ROOT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    let root = ROOT.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("fno-fake-world-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        dir
    });
    root.as_path()
}

fn hermetic() -> (
    std::sync::MutexGuard<'static, ()>,
    &'static std::path::Path,
    Saved,
) {
    let guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let root = fake_root();
    // Snapshot the config and state pins for restore; only the claims
    // root is set-forever (see fake_root). FNO_TEST_HERMETIC is never
    // touched, so CI's declared ambient ("0") survives the process.
    let saved: Saved = vec![
        ("FNO_CONFIG", std::env::var_os("FNO_CONFIG")),
        ("FNO_STATE_DIR", std::env::var_os("FNO_STATE_DIR")),
        ("FNO_AGENT_HOME", std::env::var_os("FNO_AGENT_HOME")),
    ];
    // The consult arm reads the declared rows, the policy and the lanes
    // from DISK (the gather's own read); pin an empty config or the
    // test process's ambient config answers the walk.
    std::fs::write(root.join("config.toml"), "").unwrap();
    std::env::set_var("FNO_CONFIG", root.join("config.toml"));
    std::env::set_var("FNO_CLAIMS_ROOT", root);
    std::env::set_var("FNO_STATE_DIR", root.join("state"));
    std::env::set_var("FNO_AGENT_HOME", root.join("agents-home"));
    (guard, root, saved)
}

fn clear_hermetic(_root: &std::path::Path, saved: Saved) {
    for (key, value) in saved {
        match value {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
    }
}

/// AC7-ERR: the take-over front door refuses `--take-over` without
/// `--promote` or combined with `--hand-off` (exit 2, the
/// front-door line), and lets the legal shape compose through.
#[test]
fn the_take_over_front_door_refuses_the_illegal_shapes() {
    let (guard, root, saved) = hermetic();
    let make_inputs = |tokens: &[&str]| -> Inputs {
        Inputs {
            argv: std::iter::once("spawn".to_string())
                .chain(tokens.iter().map(|t| t.to_string()))
                .collect(),
            defaults: toml::Value::Table(toml::map::Map::new()),
            profiles: toml::Value::Table(toml::map::Map::new()),
            dispatch_commands: toml::Value::Table(toml::map::Map::new()),
            roster: vec!["target".to_string()],
            node_command: None,
            env_node: None,
            ambient_harness: "claude".to_string(),
            apply_permission_builtin: true,
            scan: serde_json::json!({
                "has_harness": false, "explicit_harness": null,
                "has_model": false, "has_effort": false,
                "explicit_route": false, "role": null,
                "has_permission": false, "seed": null,
                "name": "Maya", "positional_present": false
            }),
            facts: serde_json::json!({"role_resolves": null}),
            node: None,
            node_row: None,
            verbose: false,
        }
    };
    let front_door_line =
        "--take-over moves a sub-team to the new colleague and needs --promote <scope>;";
    let refused = compose(&make_inputs(&["--take-over", "why", "--name", "Maya"]));
    assert_eq!(refused.exit, 2, "{:?}", refused.stderr);
    assert!(
        refused
            .stderr
            .iter()
            .any(|line| line.contains(front_door_line)),
        "{:?}",
        refused.stderr
    );
    let refused = compose(&make_inputs(&[
        "--promote",
        "x-aaaa",
        "--take-over",
        "why",
        "--hand-off",
        "--name",
        "Maya",
    ]));
    assert_eq!(refused.exit, 2, "{:?}", refused.stderr);
    assert!(
        refused
            .stderr
            .iter()
            .any(|line| line.contains(front_door_line)),
        "{:?}",
        refused.stderr
    );
    let ok = compose(&make_inputs(&[
        "--promote",
        "x-aaaa",
        "--take-over",
        "why",
        "--name",
        "Maya",
    ]));
    assert_ne!(ok.exit, 2, "{:?}", ok.stderr);
    assert!(
        !ok.stderr.iter().any(|line| line.contains(front_door_line)),
        "{:?}",
        ok.stderr
    );
    // The flag is carried here: the answer argv drops it and the
    // reason rides the answer to the in-process seam.
    assert!(!ok.argv.iter().any(|t| t == "--take-over"), "{:?}", ok.argv);
    assert_eq!(ok.take_over, "why");
    // With the flag last before the fence, the ask refuses: the answer
    // carries the input argv untouched (the fence and the payload were
    // never eaten) and the door names the missing reason instead of
    // silently degrading to a plain promote.
    let fenced = compose(&make_inputs(&[
        "--promote",
        "x-aaaa",
        "--take-over",
        "--",
        "review the ledger",
    ]));
    assert_eq!(fenced.exit, 2, "{:?}", fenced.stderr);
    assert!(
        fenced.argv.iter().any(|t| t == "--"),
        "fence rewritten: {:?}",
        fenced.argv
    );
    assert!(
        fenced.argv.iter().any(|t| t == "review the ledger"),
        "payload rewritten: {:?}",
        fenced.argv
    );
    assert!(
        fenced
            .stderr
            .iter()
            .any(|line| line.contains("needs a reason")),
        "{:?}",
        fenced.stderr
    );
    // A flag-shaped token after --take-over is never the reason: the ask
    // refuses instead of eating --name and launching nameless.
    let eaten = compose(&make_inputs(&[
        "--promote",
        "x-aaaa",
        "--take-over",
        "--name",
        "Maya",
    ]));
    assert_eq!(eaten.exit, 2, "{:?}", eaten.stderr);
    assert!(
        eaten.argv.iter().any(|t| t == "--name") && eaten.argv.iter().any(|t| t == "Maya"),
        "name eaten: {:?}",
        eaten.argv
    );
    // Held to the end: every compose above reads the process env, which
    // the sibling test rewrites the moment the lock frees.
    drop(guard);
    clear_hermetic(&root, saved);
}

/// A bare spawn from a claude lead picks a codex lane whose row names a
/// codex account. The worker launches on codex, and the account stays off
/// the claude-only --account overlay, which refuses a codex record.
#[test]
fn a_codex_lane_launches_codex_and_keeps_its_account_off_the_overlay() {
    let (guard, root, saved) = hermetic();
    std::fs::write(
        root.join("config.toml"),
        "[agents.profiles.blueprint]\nlanes = [\"codex-sol\"]\n\n\
             [[routing.models]]\nname = \"codex-sol\"\nharness = \"codex\"\n\
             model = \"sol-x\"\naccount = \"codex-main\"\nband = \"high\"\n",
    )
    .unwrap();
    let inputs = Inputs {
        argv: ["spawn", "--name", "w", "/fno:blueprint x-1"]
            .map(str::to_string)
            .to_vec(),
        defaults: toml::Value::Table(toml::map::Map::new()),
        profiles: "blueprint = { lanes = [\"codex-sol\"] }".parse().unwrap(),
        dispatch_commands: toml::Value::Table(toml::map::Map::new()),
        roster: vec!["blueprint".to_string()],
        node_command: None,
        env_node: None,
        ambient_harness: "claude".to_string(),
        apply_permission_builtin: true,
        scan: serde_json::json!({
            "has_harness": false, "explicit_harness": null,
            "has_model": false, "has_effort": false,
            "explicit_route": false, "role": null,
            "has_permission": false, "seed": "/fno:blueprint x-1",
            "name": "w", "positional_present": true
        }),
        facts: serde_json::json!({"role_resolves": null}),
        node: None,
        node_row: None,
        verbose: false,
    };
    let answer = compose(&inputs);
    drop(guard);
    clear_hermetic(&root, saved);
    assert_eq!(answer.exit, 0, "{:?}", answer.stderr);
    let at = answer.argv.iter().position(|t| t == "--harness");
    assert_eq!(
        at.and_then(|i| answer.argv.get(i + 1)).map(String::as_str),
        Some("codex"),
        "{:?} {:?}",
        answer.argv,
        answer.stderr
    );
    assert!(
        !answer.argv.iter().any(|t| t == "--account"),
        "{:?}",
        answer.argv
    );
    assert!(
        answer.argv.iter().any(|t| t == "sol-x"),
        "{:?}",
        answer.argv
    );
}

/// A resumed blueprint spawn with no model typed stands the lane walk down:
/// the session comes back on its own model, so the lane's `sol-x` never
/// reaches argv. The same profile walks to `codex-sol` for a fresh spawn.
#[test]
fn a_resume_with_no_model_skips_the_role_lane_walk() {
    let (guard, root, saved) = hermetic();
    std::fs::write(
        root.join("config.toml"),
        "[agents.profiles.blueprint]\nlanes = [\"codex-sol\"]\n\n\
             [[routing.models]]\nname = \"codex-sol\"\nharness = \"codex\"\n\
             model = \"sol-x\"\naccount = \"codex-main\"\nband = \"high\"\n",
    )
    .unwrap();
    let inputs = Inputs {
        argv: ["spawn", "--name", "w", "/fno:blueprint x-1", "--resume=abc"]
            .map(str::to_string)
            .to_vec(),
        defaults: toml::Value::Table(toml::map::Map::new()),
        profiles: "blueprint = { lanes = [\"codex-sol\"] }".parse().unwrap(),
        dispatch_commands: toml::Value::Table(toml::map::Map::new()),
        roster: vec!["blueprint".to_string()],
        node_command: None,
        env_node: None,
        ambient_harness: "claude".to_string(),
        apply_permission_builtin: true,
        scan: serde_json::json!({
            "has_harness": false, "explicit_harness": null,
            "has_model": false, "has_effort": false,
            "explicit_route": false, "role": null,
            "has_permission": false, "has_resume": true,
            "seed": "/fno:blueprint x-1",
            "name": "w", "positional_present": true
        }),
        facts: serde_json::json!({"role_resolves": null}),
        node: None,
        node_row: None,
        verbose: false,
    };
    let answer = compose(&inputs);
    drop(guard);
    clear_hermetic(&root, saved);
    assert!(
        !answer.argv.iter().any(|t| t == "sol-x"),
        "a resume keeps its own model, not a lane's: {:?} {:?}",
        answer.argv,
        answer.stderr
    );
}

/// A typed --model reaches the scan behind the fence. Whatever vendor the
/// profile's first lane bills, the pin stands and no lane leaks in.
#[test]
fn a_fenced_typed_model_beats_a_routed_lane_of_any_vendor() {
    let (guard, root, saved) = hermetic();
    std::fs::write(
        root.join("config.toml"),
        "[agents.profiles.blueprint]\nlanes = [\"acme-lane\"]\n\n\
             [[routing.models]]\nname = \"acme-lane\"\nharness = \"claude\"\n\
             model = \"acme-1\"\nroute = \"acme/acme-1\"\nband = \"high\"\n",
    )
    .unwrap();
    let argv: Vec<String> = [
        "spawn",
        "--name",
        "w",
        "--harness",
        "claude",
        "/fno:blueprint x-1",
        "--",
        "--model",
        "opus",
    ]
    .map(str::to_string)
    .to_vec();
    let inputs = Inputs {
        scan: crate::spawn_admission::scan_projection(&argv[1..]),
        argv,
        defaults: toml::Value::Table(toml::map::Map::new()),
        profiles: "blueprint = { lanes = [\"acme-lane\"] }".parse().unwrap(),
        dispatch_commands: toml::Value::Table(toml::map::Map::new()),
        roster: vec!["blueprint".to_string()],
        node_command: None,
        env_node: None,
        ambient_harness: "claude".to_string(),
        apply_permission_builtin: true,
        facts: serde_json::json!({"role_resolves": null}),
        node: None,
        node_row: None,
        verbose: true,
    };
    let answer = compose(&inputs);
    drop(guard);
    clear_hermetic(&root, saved);
    assert_eq!(answer.exit, 0, "{:?}", answer.stderr);
    assert!(
        !answer.argv.iter().any(|t| t == "--route"),
        "{:?}",
        answer.argv
    );
    assert!(
        !answer.argv.iter().any(|t| t.contains("acme")),
        "{:?}",
        answer.argv
    );
    assert!(
        !answer.stderr.iter().any(|l| l.contains("acme")),
        "{:?}",
        answer.stderr
    );
    let at = answer.argv.iter().position(|t| t == "--model").unwrap();
    assert_eq!(answer.argv[at + 1], "opus");
}

/// `min_band` binds a typed pin: a route banded below the floor refuses
/// with exit 2, and a model at the floor composes as before.
#[test]
fn a_min_band_floor_refuses_a_typed_pin_below_it() {
    let (guard, root, saved) = hermetic();
    std::fs::write(
        root.join("config.toml"),
        "[agents.profiles.blueprint]\nmin_band = \"high\"\n\n\
             [[routing.models]]\nname = \"zai-flash\"\nharness = \"claude\"\n\
             model = \"glm-5.3-flash[1m]\"\nroute = \"zai/glm-5.3-flash[1m]\"\nband = \"medium\"\n",
    )
    .unwrap();
    let compose_for = |tail: &[&str]| {
        let argv: Vec<String> = ["spawn", "--name", "w", "--harness", "claude"]
            .into_iter()
            .chain(tail.iter().copied())
            .map(str::to_string)
            .collect();
        compose(&Inputs {
            scan: crate::spawn_admission::scan_projection(&argv[1..]),
            argv,
            defaults: toml::Value::Table(toml::map::Map::new()),
            profiles: "blueprint = { min_band = \"high\" }".parse().unwrap(),
            dispatch_commands: toml::Value::Table(toml::map::Map::new()),
            roster: vec!["blueprint".to_string()],
            node_command: None,
            env_node: None,
            ambient_harness: "claude".to_string(),
            apply_permission_builtin: true,
            facts: serde_json::json!({"role_resolves": null}),
            node: None,
            node_row: None,
            verbose: false,
        })
    };
    let below = compose_for(&["--route", "zai/glm-5.3-flash[1m]", "/fno:blueprint x-1"]);
    let at = compose_for(&["/fno:blueprint x-1", "--", "--model", "claude-opus-5-5"]);
    drop(guard);
    clear_hermetic(&root, saved);
    assert_eq!(below.exit, 2, "{:?}", below.stderr);
    assert!(
        below
            .stderr
            .iter()
            .any(|l| l.contains("agents.profiles.blueprint.min_band is high")),
        "{:?}",
        below.stderr
    );
    assert_eq!(at.exit, 0, "{:?}", at.stderr);
}

/// A take-over reason in the environment is a forgery or a stale
/// leak: nothing sets it, so any spawn under one refuses.
#[test]
fn an_inherited_take_over_var_refuses_the_spawn() {
    let (guard, root, saved) = hermetic();
    std::env::set_var("FNO_SPAWN_TAKE_OVER", "forged");
    let inputs = Inputs {
        argv: vec![
            "spawn".to_string(),
            "--name".to_string(),
            "w".to_string(),
            "work".to_string(),
        ],
        defaults: toml::Value::Table(toml::map::Map::new()),
        profiles: toml::Value::Table(toml::map::Map::new()),
        dispatch_commands: toml::Value::Table(toml::map::Map::new()),
        roster: vec!["target".to_string()],
        node_command: None,
        env_node: None,
        ambient_harness: "claude".to_string(),
        apply_permission_builtin: true,
        scan: serde_json::json!({
            "has_harness": false, "explicit_harness": null,
            "has_model": false, "has_effort": false,
            "explicit_route": false, "role": null,
            "has_permission": false, "seed": null,
            "name": "w", "positional_present": true
        }),
        facts: serde_json::json!({"role_resolves": null}),
        node: None,
        node_row: None,
        verbose: false,
    };
    let answer = compose(&inputs);
    std::env::remove_var("FNO_SPAWN_TAKE_OVER");
    drop(guard);
    clear_hermetic(&root, saved);
    assert_eq!(answer.exit, 2, "{:?}", answer.stderr);
    assert!(
        answer
            .stderr
            .iter()
            .any(|line| line.contains("FNO_SPAWN_TAKE_OVER is set")),
        "{:?}",
        answer.stderr
    );
}

/// Routing detail prints under `--verbose` only; a route that did not apply
/// and an unverified bundle always print.
#[test]
fn routing_detail_rides_verbose_and_billing_notes_always_print() {
    let lines = [
        "fno agent spawn: slot skip lane capacity=low",
        "fno agent spawn: route skipped (why); x.route r NOT applied - tail",
        "fno agent spawn: bundle rung applied unverified (confirm)",
    ];
    let run = |verbose: bool| {
        let mut seam = Seam {
            verbose,
            ..Default::default()
        };
        for line in lines {
            seam.axes_message(line.to_string());
        }
        seam.stderr
    };
    assert_eq!(run(false), vec![lines[1].to_string(), lines[2].to_string()]);
    assert_eq!(run(true), lines.map(str::to_string).to_vec());
}
