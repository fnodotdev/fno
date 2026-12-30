use super::*;
use serde_json::{json, Map};
use std::path::PathBuf;

fn decide_map(payload: Value) -> Map<String, Value> {
    decide_in(&payload, &[])
        .as_object()
        .cloned()
        .expect("decision is an object")
}

/// The shared shape: node x-1 derives /blueprint, no error, no team.
fn base() -> Value {
    json!({
        "node": "x-1", "row_found": true, "effective_command": "/blueprint",
        "stored_command": "/blueprint", "derive_error": null,
        "family": ["/target", "/blueprint"], "role": false, "resume": false,
    })
}

// --- AC1-HP --------------------------------------------------------- //

#[test]
fn a_build_worker_on_a_node_that_owes_a_plan_is_refused_with_the_architect_step() {
    let mut p = base().clone();
    p["argv"] = json!(["spawn", "w", "/fno:target x-1", "--node", "x-1"]);
    p["seed_index"] = json!(2);
    p["seed_form"] = json!("positional");
    let out = Value::Object(decide_map(p));
    assert_eq!(
        out.pointer("/action").and_then(Value::as_str),
        Some("refuse")
    );
    let msg = out.pointer("/message").and_then(Value::as_str).unwrap();
    assert!(msg.contains("/fno:blueprint subagent x-1"), "{msg}");
    assert!(msg.contains("dispatch_command=/fno:target"), "{msg}");
}

#[test]
fn an_unscoped_target_seed_refuses_even_when_it_matches_the_derived_command() {
    let mut p = base();
    p.as_object_mut().unwrap().extend([
        ("effective_command".into(), json!("/target")),
        ("stored_command".into(), json!("/target")),
        (
            "argv".into(),
            json!(["spawn", "w", "/fno:target x-1", "--node", "x-1"]),
        ),
        ("seed_index".into(), json!(2)),
        ("seed_form".into(), json!("positional")),
    ]);
    // An absolute project id names its own persona directory.
    let personas = tempfile::tempdir().unwrap();
    std::fs::write(personas.path().join("solo-operator.md"), "persona").unwrap();
    let rows = [json!({"id":"x-1", "audience":"customers", "project": personas.path()})];
    let out = decide_in(&p, &rows);
    assert_eq!(out.get("action").and_then(Value::as_str), Some("refuse"));
    let message = out.get("message").and_then(Value::as_str).unwrap();
    assert!(message.contains("done_means=<text>"));
    assert!(message.contains("customer:<persona>"));
}

#[test]
fn a_node_that_derives_target_admits_a_blueprint_payload_with_a_notice() {
    let mut p = base();
    p.as_object_mut().unwrap().extend([
        ("effective_command".to_string(), json!("/target")),
        ("stored_command".to_string(), json!("/target")),
        (
            "argv".to_string(),
            json!(["spawn", "w", "/fno:blueprint x-1", "--node", "x-1"]),
        ),
        ("seed_index".to_string(), json!(2)),
        ("seed_form".to_string(), json!("positional")),
    ]);
    let out = Value::Object(decide_map(p));
    assert_eq!(out.pointer("/action").and_then(Value::as_str), Some("pass"));
    let notice = out.pointer("/notice").and_then(Value::as_str).unwrap();
    assert!(notice.contains("/blueprint"));
}

// --- AC2-EDGE ------------------------------------------------------- //

#[test]
fn unknown_node_refuses() {
    let mut p = base().clone();
    p["row_found"] = json!(false);
    let out = decide_map(p);
    assert_eq!(out["action"], "refuse");
    assert!(out["message"].as_str().unwrap().contains("x-1"));
}

// --- the nodeless derive arm --------------------------------------- //

// --- the explicit headless lane ------------------------------------- //

// --- resolve_node: which node, and who named it ---------------------- //

fn resolved(payload: Value) -> Map<String, Value> {
    resolve_node(&payload)
        .as_object()
        .cloned()
        .expect("answer is an object")
}

fn resolve_payload(seed: &str, flag: Value, env: Value) -> Value {
    json!({
        "argv": ["spawn", "--name", "w", seed],
        "seed_index": 3,
        "seed_form": "positional",
        "flag_node": flag,
        "env_node": env,
    })
}

#[test]
fn flag_wins_over_payload_and_env() {
    let out = resolved(resolve_payload(
        "/fno:target x-2",
        json!("x-1"),
        json!("x-3"),
    ));
    assert_eq!(out["node"], "x-1");
    assert_eq!(out["source"], "flag");
}

#[test]
fn a_quoted_title_never_binds_a_node_shaped_word() {
    // Free text after the command is a title, not a node slot: a
    // node-shaped word inside it stays prose.
    for seed in [
        "/fno:target \"stop treating x-3333 as a node\"",
        "/fno:target fix the x-3333 bug",
        "/fno:target L \"add x-4444 later\"",
    ] {
        let out = resolved(resolve_payload(seed, Value::Null, Value::Null));
        assert_eq!(out["node"], Value::Null, "{seed}");
        assert_eq!(out["source"], Value::Null, "{seed}");
    }
}

// --- node_source: refusals name the payload -------------------------- //

// --- spawn_node_cwd: the node-named spawn's launch dir ---------------- //

/// The guard over pinned rows and a repo resolver modelling two canonical
/// repos: every path under `/repo` (any worktree) maps to `/repo`, every
/// path under `/other` to `/other`, anything else to None. `footnote` is
/// the one mapped project, its live configured root `/repo/footnote`.
fn cwd_guard(payload: Value, caller: &str) -> SpawnNodeCwd {
    let rows = vec![
        json!({"id": "x-1111", "cwd": "/repo/footnote", "project": "footnote"}),
        json!({"id": "x-2222", "cwd": ""}),
        json!({"id": "x-3333", "cwd": "/other/project"}),
    ];
    spawn_node_cwd_in(
        &payload,
        Path::new(caller),
        &rows,
        &repo_of_test,
        &|row: &Value| crate::backlog::settings::node_row_checkout(row).map(PathBuf::from),
    )
}

fn seed_payload(seed: &str, flag_node: Value) -> Value {
    json!({
        "argv": ["spawn", seed],
        "seed_index": 1,
        "seed_form": "positional",
        "flag_node": flag_node,
        "env_node": Value::Null,
    })
}

/// The test repo resolver from the [`cwd_guard`] fixture, standalone for
/// the arm tests: under `/repo` answers `/repo`, under `/other`
/// `/other`, else None.
fn repo_of_test(p: &Path) -> Option<PathBuf> {
    if p.starts_with("/repo") {
        Some(PathBuf::from("/repo"))
    } else {
        p.starts_with("/other").then(|| PathBuf::from("/other"))
    }
}

fn refusal_names_both_paths(msg: String) {
    assert!(msg.contains("/other/project"), "{msg}");
    assert!(msg.contains("another repo (/repo)"), "{msg}");
}

#[test]
fn foreign_repo_caller_is_refused_naming_both() {
    let got = cwd_guard(seed_payload("/fno:target x-3333", Value::Null), "/repo/wt");
    match got {
        SpawnNodeCwd::Foreign(msg) => refusal_names_both_paths(msg),
        other => panic!("expected Foreign, got {other:?}"),
    }
}

/// The two demanded arms: a row whose stored cwd predates the
/// cutover dispatches from the configured root; a row already at it is
/// unchanged.
#[test]
fn stored_cwd_resolves_through_the_work_map() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = std::env::temp_dir().join("fno-node-seed-cwd-test");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let cfg = tmp.join("config.toml");
    std::fs::write(
        &cfg,
        format!(
            "[[work.workspaces.ws.projects]]\nname = \"footnote\"\npath = \"{}\"\n",
            tmp.display()
        ),
    )
    .unwrap();
    let _cfg_pin =
        crate::claims::EnvVarGuard::set("FNO_GLOBAL_SETTINGS_PATH", cfg.to_str().unwrap());
    let _fno_pin = crate::claims::EnvVarGuard::unset("FNO_CONFIG");
    // Retired arm: the row stores the retired checkout; the work map
    // names the live one and wins.
    let retired = json!({"id": "x-4444", "cwd": "/repo/retired", "project": "footnote"});
    let got = spawn_node_cwd_in(
        &seed_payload("/fno:target x-4444", Value::Null),
        Path::new("/repo/wt"),
        &[retired],
        &repo_of_test,
        &|row: &Value| crate::backlog::settings::node_row_checkout(row).map(PathBuf::from),
    );
    assert_eq!(
        got,
        SpawnNodeCwd::Project(tmp.clone()),
        "a retired stored cwd dispatches from the configured root"
    );

    // Matching arm: the row already sits at the configured root.
    let matching = json!({
        "id": "x-4444",
        "cwd": Value::String(tmp.to_string_lossy().into_owned()),
        "project": "footnote",
    });
    let got = spawn_node_cwd_in(
        &seed_payload("/fno:target x-4444", Value::Null),
        Path::new("/repo/wt"),
        &[matching],
        &repo_of_test,
        &|row: &Value| crate::backlog::settings::node_row_checkout(row).map(PathBuf::from),
    );
    assert_eq!(
        got,
        SpawnNodeCwd::Project(tmp.clone()),
        "a matching stored cwd is unchanged"
    );
}

/// No project field, or a project with no live configured root: the
/// stored cwd stays trusted (nothing to resolve against).
#[test]
fn an_unmapped_project_keeps_the_stored_cwd() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _cfg_pin = crate::claims::EnvVarGuard::set(
        "FNO_GLOBAL_SETTINGS_PATH",
        "/nonexistent-fno-unmapped-test",
    );
    let _fno_pin = crate::claims::EnvVarGuard::unset("FNO_CONFIG");
    for row in [
        json!({"id": "x-4444", "cwd": "/repo/legacy"}),
        json!({"id": "x-4444", "cwd": "/repo/legacy", "project": "nowhere"}),
    ]
    .iter()
    {
        let got = spawn_node_cwd_in(
            &seed_payload("/fno:target x-4444", Value::Null),
            Path::new("/repo/wt"),
            std::slice::from_ref(row),
            &repo_of_test,
            &|row: &Value| crate::backlog::settings::node_row_checkout(row).map(PathBuf::from),
        );
        assert_eq!(
            got,
            SpawnNodeCwd::Project(PathBuf::from("/repo/legacy")),
            "{row}"
        );
    }
}

// --- the Rust client's own refusal ------------------------------------ //

#[test]
fn a_payload_command_the_node_does_not_derive_warns_and_proceeds() {
    let row = json!({"id": "x-aaaa", "dispatch_command": "/target", "difficulty": "low"});
    let msg = payload_command_notice("$fno:blueprint x-aaaa", None, false, Some(&row), "high")
        .expect("a /blueprint payload on a /target node names the mismatch");
    assert!(
        msg.contains("x-aaaa derives /target; running /blueprint as named"),
        "{msg}"
    );
    let flagged = payload_command_notice(
        "$fno:blueprint x-aaaa",
        Some("x-aaaa"),
        false,
        Some(&row),
        "high",
    )
    .expect("--node names it too");
    assert!(
        flagged.contains("--node x-aaaa derives /target"),
        "{flagged}"
    );
    let owes_plan = json!({"id": "x-aaaa", "dispatch_command": "/blueprint", "difficulty": "high"});
    assert_eq!(
        payload_command_notice("$fno:target x-aaaa", None, false, Some(&owes_plan), "high"),
        None,
        "a refused build payload is the door's to answer, not a notice"
    );
}

// --- the production params shape ------------------------------------- //
