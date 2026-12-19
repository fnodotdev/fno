use super::*;

/// A shell script standing in for `fno`, executable, printing its
/// argument on stdout.
fn write_fno_stub(dir: &Path, stdout: &str) -> std::path::PathBuf {
    crate::write_exec_stub(dir, "fno", &format!("#!/bin/sh\nprintf '%s' '{stdout}'\n"))
}

#[test]
fn a_wedged_escalation_is_killed_at_its_bound() {
    // The escalation child must die at its bound like every other fire
    // read: a wedged `fno agent hq escalate` used to hold the terminal
    // open with no ceiling at all. The injected bound is an instruction
    // the margin-funded floor never overrides.
    let dir = tempfile::tempdir().unwrap();
    let fno = crate::write_exec_stub(
        dir.path(),
        "fno",
        "#!/bin/sh\nif [ \"$3\" = escalate ]; then sleep 30; fi\n",
    );
    crate::loopcheck::stopgate_stamp_fire(
        250,
        std::time::Instant::now() + std::time::Duration::from_secs(30),
        0,
    );
    let out = escalate_stalled(
        fno.to_str().unwrap(),
        dir.path(),
        &["undispatched:x-aaaa".to_string()],
        "NoProgress",
        "x-bbbb",
    );
    assert!(out.contains("escalation FAILED"), "{out}");
}

#[test]
fn refuses_an_unsafe_scope_and_names_the_manifest_it_tried() {
    let _root = crate::paths::DeclaredRoot::declare("leadscope");
    let err = LeadQueue::from_manifest_full(
        Path::new("."),
        "../escape",
        "fno".to_string(),
        false,
        None,
        false,
    )
    .err()
    .expect("escape scope must refuse");
    assert!(err.to_string().contains("unsafe lead scope"));
}

fn write_registry(dir: &Path, status: &str, scope: Option<&str>) -> PathBuf {
    let row = serde_json::json!({
        "name": "leading-lead",
        "cwd": "/tmp",
        "status": status,
        "created_at": "2026-08-23T00:00:00Z",
        "role_level": scope.map(|_| 2),
        "role_scope": scope,
        "role_grantor": scope.map(|_| "human"),
    });
    let path = dir.join("registry.json");
    crate::registry_store::seed_raw(
        &path,
        serde_json::json!({"schema_version": 11, "agents": [row]}).to_string(),
    );
    path
}

#[test]
fn a_live_team_holder_read_from_the_registry_refuses_the_walk() {
    let _root = crate::paths::DeclaredRoot::declare("leadlive");
    let dir = _root.path().to_path_buf();
    fs::create_dir_all(&dir).unwrap();
    // Env lock + pin: space_dir reads process-global state.
    let leads = crate::paths::space_dir(&dir).join("leads");
    fs::create_dir_all(&leads).unwrap();
    fs::write(leads.join("k.md"), "---\nfno_id: k-1\nscope: epic-x\n---\n").unwrap();
    let registry = write_registry(&dir, "busy", Some("epic-x"));
    // the stub answers the queue's own fno calls; the walk-key mint
    // runs in process.
    let fno_bin = write_fno_stub(&dir, "kl-th-epic-x-w00ff")
        .to_string_lossy()
        .into_owned();

    assert_eq!(
        live_team_holder_in(&registry, "epic-x", &dir).map(|h| h.name),
        Some("leading-lead".to_string())
    );
    // The same registry through the walk: an ordinary walk refuses, and a
    // wake refuses too unless it names the very row transcript truth
    // resolved gone. A cleanly-exited session's row stays non-terminal
    // (the status word is not liveness), so the named wake must pass -
    // and a wake that names nobody (a hand-run one) can never double a
    // live lead.
    let plain = LeadQueue::from_manifest_with_registry(
        &dir,
        "k",
        fno_bin.clone(),
        false,
        None,
        false,
        &registry,
    );
    assert!(plain.is_err(), "an ordinary walk never doubles a live row");
    let unnamed = LeadQueue::from_manifest_with_registry(
        &dir,
        "k",
        fno_bin.clone(),
        true,
        None,
        false,
        &registry,
    );
    assert!(
        unnamed.is_err(),
        "a wake that names nobody never doubles a live row"
    );
    let named = LeadQueue::from_manifest_with_registry(
        &dir,
        "k",
        fno_bin.clone(),
        true,
        Some("leading-lead"),
        false,
        &registry,
    );
    assert!(
        named.is_ok(),
        "wake mode outranks the status word of the row it named"
    );
    let wrong_row = LeadQueue::from_manifest_with_registry(
        &dir,
        "k",
        fno_bin.clone(),
        true,
        Some("someone-else"),
        false,
        &registry,
    );
    assert!(
        wrong_row.is_err(),
        "naming a row other than the live holder never doubles a live one"
    );
    // The session-id targeting law on a row that carries an id: the id
    // names the row, the display name never does. Two sessions that
    // shared one name cannot collide at the wake, because only the ids
    // tell them apart - the live holder's session id is the address in
    // the wake argv, and a row with no id still wakes by name.
    let dir_str = dir.display().to_string();
    let leads2 = crate::paths::space_dir(&dir).join("leads");
    fs::write(
        leads2.join("epic-y.md"),
        "---\nfno_id: y-1\nscope: epic-y\n---\n",
    )
    .unwrap();
    fs::write(
        leads2.join("epic-legacy.md"),
        "---\nfno_id: l-1\nscope: epic-legacy\n---\n",
    )
    .unwrap();
    let wake_rows: Vec<crate::state::RegistryEntry> = serde_json::from_value(serde_json::json!([
        {"name": "wren", "cwd": &dir_str, "status": "exited", "created_at": "2026-08-23T00:00:00Z",
         "role_level": 2, "role_scope": "epic-y", "role_grantor": "human",
         "harness_session_id": "aaaaaaaa-1111-4aaa-8aaa-aaaaaaaaaaaa"},
        {"name": "wren", "cwd": &dir_str, "status": "busy", "created_at": "2026-08-23T00:00:00Z",
         "role_level": 2, "role_scope": "epic-y", "role_grantor": "human",
         "harness_session_id": "cccccccc-3333-4ccc-8ccc-cccccccccccc"},
        {"name": "briar", "cwd": &dir_str, "status": "busy", "created_at": "2026-08-23T00:00:00Z",
         "role_level": 2, "role_scope": "epic-legacy", "role_grantor": "human"}
    ]))
    .unwrap();
    let selection = crate::runtime::lead_wake_triggers::select_targets(&wake_rows);
    assert!(
        selection.drops.is_empty(),
        "a terminal predecessor never conflicts: {:?}",
        selection.drops
    );
    assert_eq!(
        selection.ok.len(),
        2,
        "one live id holder plus the legacy row"
    );
    let target = selection
        .ok
        .iter()
        .find(|t| t.scope == "epic-y")
        .expect("the epic-y target");
    assert_eq!(target.holder, "wren");
    assert_eq!(
        target.holder_session,
        "cccccccc-3333-4ccc-8ccc-cccccccccccc"
    );
    let argv = crate::runtime::lead_wake_triggers::build_walk_argv(
        target,
        "test",
        std::path::Path::new("/usr/bin/true"),
        None,
        None,
        false,
        "test-model",
    );
    let holder_at = argv
        .iter()
        .position(|a| a == "--wake-holder")
        .expect("--wake-holder present");
    assert_eq!(
        argv.get(holder_at + 1).expect("wake holder value present"),
        "cccccccc-3333-4ccc-8ccc-cccccccccccc",
        "the wake address is the session id, never the shared name"
    );
    let legacy = selection
        .ok
        .iter()
        .find(|t| t.scope == "epic-legacy")
        .expect("the legacy target");
    assert_eq!(legacy.holder_session, "", "a no-id row carries no session");
    assert_eq!(
        legacy.handle(),
        "briar",
        "the legacy fallback wakes by name"
    );
    // The registry row WITH an id is named by the id, never the name.
    // The id row replaces the earlier fixture in the same registry.json
    // the walk asserts already read: the read path keys on that name.
    let id_row = serde_json::json!({
        "name": "wren",
        "cwd": "/tmp",
        "status": "busy",
        "created_at": "2026-08-23T00:00:00Z",
        "role_level": 2,
        "role_scope": "epic-z",
        "role_grantor": "human",
        "harness_session_id": "cccccccc-3333-4ccc-8ccc-cccccccccccc",
    });
    let registry_id = dir.join("registry.json");
    crate::registry_store::seed_raw(
        &registry_id,
        serde_json::json!(
            {"schema_version": crate::state::REGISTRY_SCHEMA_VERSION, "agents": [id_row]}
        )
        .to_string(),
    );
    let holder = live_team_holder_in(&registry_id, "epic-z", &dir).expect("live id holder");
    assert_eq!(holder.session, "cccccccc-3333-4ccc-8ccc-cccccccccccc");
    assert!(holder.named_by("cccccccc-3333-4ccc-8ccc-cccccccccccc"));
    assert!(
        !holder.named_by("wren"),
        "the name is a label, never the lookup key"
    );
    fs::remove_dir_all(crate::paths::space_dir(&dir)).ok();
    fs::remove_dir_all(&dir).ok();
}

fn write_registry_with_level(dir: &Path, status: &str, scope: Option<&str>, level: u32) -> PathBuf {
    let row = serde_json::json!({
        "name": "leading-lead",
        "cwd": "/tmp",
        "status": status,
        "created_at": "2026-08-23T00:00:00Z",
        "role_level": scope.map(|_| level),
        "role_scope": scope,
        "role_grantor": scope.map(|_| "human"),
    });
    let path = dir.join("registry.json");
    fs::write(
        &path,
        serde_json::json!({"schema_version": 11, "agents": [row]}).to_string(),
    )
    .unwrap();
    path
}

#[test]
fn an_unreadable_project_map_fails_closed_not_silent() {
    // An Err map swallowed to empty derives the walk scope as rung 2 while
    // the stored row keeps rung 0; the cross-rung exemption then reads a
    // live portfolio as a org and teams a second lead on one member.
    // Unreadable config must downgrade to raw overlap, which blocks.
    let _root = crate::paths::DeclaredRoot::declare("leadnomap");
    let dir = _root.path().to_path_buf();
    fs::create_dir_all(&dir).unwrap();
    let registry = write_registry_with_level(&dir, "busy", Some("alpha,beta"), 0);

    let projects: Result<HashMap<String, String>, String> =
        Err("no work.workspaces in any candidate config.toml".to_string());
    assert_eq!(
        live_team_holder_in_with_projects(&registry, "alpha", &projects).map(|h| h.name),
        Some("leading-lead".to_string())
    );
    // An unrelated scope still recovers: raw overlap answers, not a blanket
    // refusal.
    assert!(
        live_team_holder_in_with_projects(&registry, "gamma", &projects).is_none(),
        "an unrelated scope still recovers"
    );
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_concurrent_over_bill_refuses_instead_of_dispatching() {
    // Two walks raced past the stale ceiling check; the loser sees the
    // locked increment return a count PAST the ceiling and must yield no
    // unit. Simulated by bumping the file between construction and next().
    let _root = crate::paths::DeclaredRoot::declare("leadrace");
    let dir = _root.path().to_path_buf();
    // Env lock + pin: space_dir reads process-global state.
    let leads = crate::paths::space_dir(&dir).join("leads");
    fs::create_dir_all(&leads).unwrap();
    let path = leads.join("k.md");
    fs::write(
        &path,
        "---\nfno_id: k-1\nscope: epic-x\nrespawn_count: 3\nrespawn_ceiling: 4\n---\n",
    )
    .unwrap();
    let fno_bin = write_fno_stub(&dir, "kl-th-epic-x-w00ff")
        .to_string_lossy()
        .into_owned();
    let mut q = LeadQueue::from_manifest_full(&dir, "k", fno_bin, false, None, false).unwrap();
    assert!(!q.at_respawn_ceiling(), "3 of 4 is under the ceiling");
    // The concurrent winner bills the ceiling first...
    assert_eq!(bump_respawn_count(&path).unwrap(), 4);
    // ...so this walk's own bump returns 5, past the ceiling.
    assert!(
        !q.bill_one_respawn().unwrap(),
        "the race loser must not dispatch"
    );
    fs::remove_dir_all(crate::paths::space_dir(&dir)).ok();
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn bumps_the_counter_and_preserves_every_other_line() {
    let _root = crate::paths::DeclaredRoot::declare("leadbump");
    let dir = _root.path().to_path_buf();
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("k.md");
    fs::write(
        &path,
        "---\nfno_id: k-1\nscope: epic-x\nrespawn_count: 2\n---\nbody\n",
    )
    .unwrap();
    assert_eq!(bump_respawn_count(&path).unwrap(), 3);
    let after = fs::read_to_string(&path).unwrap();
    assert_eq!(
        after,
        "---\nfno_id: k-1\nscope: epic-x\nrespawn_count: 3\n---\nbody\n"
    );
    fs::remove_dir_all(&dir).ok();
}
