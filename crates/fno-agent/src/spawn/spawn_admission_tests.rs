use super::*;

#[test]
fn empty_prompt_mints_a_harness_and_directory_name_with_collision_retry() {
    let argv = [
        "spawn",
        "--harness",
        "codex",
        "--cwd",
        "/tmp/project",
        "--message=",
    ]
    .into_iter()
    .map(str::to_string)
    .collect::<Vec<_>>();
    let existing = HashSet::from(["codex-project".to_string()]);
    let result = normalize(&argv, Some(&existing), Path::new("/tmp"));
    assert_eq!(result.exit, None, "{:?}", result.stderr);
    let at = result.argv.iter().position(|arg| arg == "--name").unwrap();
    assert_eq!(
        result.argv.get(at + 1).map(String::as_str),
        Some("codex-project-2")
    );
}

/// A resume spawn is marked in the scan, so the slot walk can stand down
/// and leave the model to the resumed session's own pin.
#[test]
fn scan_projection_marks_a_resume_spawn() {
    let argv = |t: &[&str]| t.iter().map(|s| s.to_string()).collect::<Vec<String>>();
    let resumed = scan_projection(&argv(&["spawn", "t-x", "--resume=abc"]));
    assert_eq!(resumed.pointer("/has_resume"), Some(&json!(true)));
    let fresh = scan_projection(&argv(&["spawn", "t-x", "go"]));
    assert_eq!(fresh.pointer("/has_resume"), Some(&json!(false)));
}

/// A nameless `--promote` draws the lead's person name. When the shared
/// name ledger cannot be read, the naming read degrades to this
/// machine's mirror (one offline primary cannot blind the beat) and the
/// draw still lands a real person name: it never falls back to a slug
/// the name check never saw, and the offline notice prints once.
#[test]
fn a_nameless_promote_draws_from_the_mirror_when_the_ledger_cannot_be_read() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("agents-home");
    std::fs::create_dir_all(&home).unwrap();
    crate::registry_store::seed_raw(
        &home.join("registry.json"),
        serde_json::json!({"schema_version": crate::state::REGISTRY_SCHEMA_VERSION, "agents": []})
            .to_string(),
    );
    let prior = std::env::var_os(crate::paths::HOME_ENV);
    std::env::set_var(crate::paths::HOME_ENV, &home);
    let argv: Vec<String> = ["spawn", "--promote", "x-aaaa", "lead it"]
        .iter()
        .map(|s| s.to_string())
        .collect();

    crate::name_ledger::route_to_primary(Some(crate::store_remote::test_primary::dead()));
    let degraded = normalize(&argv, None, tmp.path());
    crate::name_ledger::route_to_primary(None);
    match prior {
        Some(v) => std::env::set_var(crate::paths::HOME_ENV, v),
        None => std::env::remove_var(crate::paths::HOME_ENV),
    }

    assert_eq!(degraded.exit, None, "{:?}", degraded.stderr);
    let at = degraded.argv.iter().position(|t| t == "--name").unwrap();
    let name = degraded
        .argv
        .get(at + 1)
        .map(String::as_str)
        .unwrap_or_default();
    assert!(crate::team_names::valid_person_name(name), "{name}");
}

/// A plan-ready node derives /target, and a /target payload agrees with
/// it, so the spawn passes. The note that rides the derivation
/// ("command=lifecycle(plan ready -> /target)") is display text: feeding
/// it to the decide as the node's command refused every /target payload.
#[test]
fn a_plan_ready_node_passes_a_target_payload() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let plan = dir.path().join("plan.md");
    std::fs::write(
        &plan,
        "---\nstatus: ready\nkind: plan\n---\n\n## Execution Strategy\n\none wave.\n",
    )
    .unwrap();
    let entries = vec![serde_json::json!({
        "id": "x-bbbb", "slug": "x-bbbb", "title": "the drag", "type": "feature",
        "status": "ready", "priority": "p2", "project": "proj", "domain": "code",
        "created_at": "2026-09-07T00:00:00Z",
        "plan_path": plan.display().to_string(),
    })];
    crate::graph_store::seed_rows(&dir.path().join("graph.json"), &entries).unwrap();
    let prior = std::env::var_os("FNO_STATE_DIR");
    std::env::set_var("FNO_STATE_DIR", dir.path());
    let argv: Vec<String> = [
        "spawn",
        "--node",
        "x-bbbb",
        "--message",
        "/fno:target x-bbbb fix the drag",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let outcome = node_seed_rewrite(&argv);
    match prior {
        Some(v) => std::env::set_var("FNO_STATE_DIR", v),
        None => std::env::remove_var("FNO_STATE_DIR"),
    }
    let (rewritten, profile) = outcome.unwrap();
    assert_eq!(rewritten, argv);
    assert_eq!(profile, None);
}

/// A plan doc hand-stamped `status: draft` reads the design rung, so a
/// `/fno:blueprint` payload on the node admits instead of refusing
/// `plan rung "unreadable"` - the lead's re-plan door through --node.
#[test]
fn a_draft_plan_node_passes_a_blueprint_payload() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let plan = dir.path().join("plan.md");
    std::fs::write(
        &plan,
        "---\nstatus: draft\nkind: plan\n---\n\n## Execution Strategy\n\none wave.\n",
    )
    .unwrap();
    let entries = vec![serde_json::json!({
        "id": "x-eeee", "slug": "x-eeee", "title": "the replan", "type": "feature",
        "status": "ready", "priority": "p2", "project": "proj", "domain": "code",
        "created_at": "2026-09-07T00:00:00Z",
        "plan_path": plan.display().to_string(),
    })];
    crate::graph_store::seed_rows(&dir.path().join("graph.json"), &entries).unwrap();
    let prior = std::env::var_os("FNO_STATE_DIR");
    std::env::set_var("FNO_STATE_DIR", dir.path());
    let argv: Vec<String> = [
        "spawn",
        "--node",
        "x-eeee",
        "--message",
        "/fno:blueprint x-eeee re-plan the stale draft",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let outcome = node_seed_rewrite(&argv);
    match prior {
        Some(v) => std::env::set_var("FNO_STATE_DIR", v),
        None => std::env::remove_var("FNO_STATE_DIR"),
    }
    let (rewritten, profile) = outcome.expect("a draft-plan node admits a blueprint payload");
    assert_eq!(rewritten, argv);
    assert_eq!(profile, None);
}

/// The filing's measured shape: a planless low node derives /target by the
/// lean-dispatch arm, and its /fno:target payload passes. The lean-dispatch
/// note is long prose ("lean dispatch: planless low node plans inline..."),
/// which is exactly what the wrong-element read fed to the decide.
#[test]
fn a_planless_low_node_passes_a_target_payload() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let entries = vec![serde_json::json!({
        "id": "x-cccc", "slug": "x-cccc", "title": "the drag", "type": "feature",
        "status": "idea", "priority": "p2", "project": "proj", "domain": "code",
        "created_at": "2026-09-07T00:00:00Z", "difficulty": "low",
    })];
    crate::graph_store::seed_rows(&dir.path().join("graph.json"), &entries).unwrap();
    let prior = std::env::var_os("FNO_STATE_DIR");
    std::env::set_var("FNO_STATE_DIR", dir.path());
    let argv: Vec<String> = [
        "spawn",
        "--node",
        "x-cccc",
        "--message",
        "/fno:target x-cccc fix the drag",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let outcome = node_seed_rewrite(&argv);
    // The node named only in the prompt: the derived flag must survive the
    // relay, where the far host parses the line again.
    let typed = [
        "spawn",
        "--machine",
        "far-host",
        "/fno:target x-cccc fix the drag",
        // The composed model pin sits behind the fence with the harness argv.
        "--",
        "--agent",
        "fno:architect",
        "--model",
        "m",
    ]
    .map(String::from);
    let derived = node_seed_rewrite(&typed);
    match prior {
        Some(v) => std::env::set_var("FNO_STATE_DIR", v),
        None => std::env::remove_var("FNO_STATE_DIR"),
    }
    let (rewritten, profile) = outcome.unwrap();
    assert_eq!(rewritten, argv);
    assert_eq!(profile, None);
    let (derived, _) = derived.unwrap();
    let front = ["--node", "x-cccc"].map(String::from);
    assert_eq!(derived.get(1..3), Some(&front[..]), "{derived:?}");
    let relayed = crate::spawn_place::relay_args(
        derived.get(1..).unwrap_or_default(),
        "far-host",
        "w",
        crate::spawn_place::THREAD_STRIP,
    );
    let far = crate::spawn_bare::boundary_rewrite(&relayed);
    assert!(
        matches!(far, crate::spawn_bare::Boundary::Keep),
        "{relayed:?}"
    );
}

/// The filing's second shape: an intake node of high difficulty derives
/// /blueprint. A /fno:blueprint payload admits. A /fno:target payload is
/// refused with the architect step and the table's reason.
#[test]
fn a_high_intake_node_admits_blueprint_and_refuses_a_build_worker() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let entries = vec![serde_json::json!({
        "id": "x-dddd", "slug": "x-dddd", "title": "the big one", "type": "feature",
        "status": "idea", "priority": "p2", "project": "proj", "domain": "code",
        "created_at": "2026-09-07T00:00:00Z", "difficulty": "high",
    })];
    crate::graph_store::seed_rows(&dir.path().join("graph.json"), &entries).unwrap();
    let prior = std::env::var_os("FNO_STATE_DIR");
    std::env::set_var("FNO_STATE_DIR", dir.path());
    let outcomes: Vec<_> = ["/fno:blueprint x-dddd", "/fno:target x-dddd"]
        .iter()
        .map(|seed| {
            let argv: Vec<String> = ["spawn", "--node", "x-dddd", "--message", *seed]
                .iter()
                .map(|s| s.to_string())
                .collect();
            (argv.clone(), node_seed_rewrite(&argv))
        })
        .collect();
    match prior {
        Some(v) => std::env::set_var("FNO_STATE_DIR", v),
        None => std::env::remove_var("FNO_STATE_DIR"),
    }
    let mut outcomes = outcomes.into_iter();
    let (argv, outcome) = outcomes.next().unwrap();
    let (rewritten, profile) = outcome.unwrap_or_else(|text| {
        panic!("a high intake node refused its blueprint payload: {text}");
    });
    assert_eq!(rewritten, argv);
    assert_eq!(profile, None);
    let (_, outcome) = outcomes.next().unwrap();
    let text = outcome.expect_err("a build worker on a node that owes a plan is refused");
    assert!(text.contains("/fno:blueprint subagent x-dddd"), "{text}");
    assert!(text.contains("difficulty=high"), "{text}");
}

/// A prompt that is one resolvable node id reads as the target command
/// for it, so the worker starts and its name comes from the node.
#[test]
fn a_bare_node_id_prompt_becomes_the_target_command_and_names_the_worker() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let saved = std::env::var_os("FNO_STATE_DIR");
    std::env::set_var("FNO_STATE_DIR", tmp.path());
    crate::graph_store::seed_rows(
        &crate::state_layout::graph_anchor(tmp.path()),
        &[serde_json::json!({
            "id": "x-aaaa",
            "slug": "spawn-bare-node-names",
            "title": "t",
            "status": "idea",
            "project": "fno"
        })],
    )
    .unwrap();
    let run = |argv: &[&str]| {
        let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
        normalize(&with_bare_node_seed(&argv, tmp.path()), None, tmp.path()).argv
    };
    let claude = run(&["spawn", "x-aaaa"]);
    let codex = run(&["spawn", "-H", "codex", "x-aaaa"]);
    let unknown = run(&["spawn", "x-0000"]);
    match saved {
        Some(v) => std::env::set_var("FNO_STATE_DIR", v),
        None => std::env::remove_var("FNO_STATE_DIR"),
    }
    assert_eq!(
        claude,
        ["spawn", "--name", "t-spawn-bare-node", "/fno:target x-aaaa"]
    );
    assert_eq!(codex.last().map(String::as_str), Some("$fno:target x-aaaa"));
    assert_eq!(unknown.last().map(String::as_str), Some("x-0000"));
}

/// AC3: muse joins the covered harnesses. A measured missing pack
/// refuses with the install command; ok and None fail open.
#[test]
fn a_muse_command_seed_refuses_when_the_plugin_is_missing() {
    let refusal = cannot_fire_refusal("/target x-1", "muse", Some("missing"));
    assert!(
        refusal
            .as_deref()
            .is_some_and(|r| r.contains("fno config plugin install muse")),
        "{refusal:?}"
    );
    assert_eq!(cannot_fire_refusal("/target x-1", "muse", Some("ok")), None);
    assert_eq!(cannot_fire_refusal("/target x-1", "muse", None), None);
}
