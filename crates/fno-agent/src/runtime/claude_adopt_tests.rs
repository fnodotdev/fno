use super::*;

#[test]
fn an_opencode_spawn_counts_against_its_models_vendor() {
    let spawn = |args: serde_json::Value| {
        gate_route_provider(&serde_json::json!({"provider": "opencode", "harness_args": args}))
    };
    assert_eq!(
        spawn(serde_json::json!([
            "--model",
            "zai-coding-plan/glm-5.3-flash"
        ]))
        .as_deref(),
        Some("zai")
    );
    assert_eq!(
        spawn(serde_json::json!(["-m", "openai/gpt-6"])).as_deref(),
        Some("openai")
    );
    // No model named: the spawn names no vendor, so the gate skips the
    // provider axis. An ambient stamp is the spawning session's own route,
    // not this worker's - it never counts an unnamed opencode spawn.
    assert_eq!(spawn(serde_json::json!([])), None);
    assert_eq!(opencode_model_vendor("glm-5.3"), None);
}
use crate::claude_roster::RosterWorker;
use crate::state::{Lineage, HOST_MODE_ATTACHED};
use crate::AgentStatus;

fn worker() -> RosterWorker {
    RosterWorker {
        job_id: String::new(),
        session_id: "a1b2c3d4-1111-2222-3333-444455556666".into(),
        pid: Some(5001),
        repl_pid: None,
        proc_start: Some(99887766),
        pty_sock: Some("/tmp/cc-daemon-501/deadbeef/spare/a1b2c3d4.pty.sock".into()),
        pty_auth: Some("cccc3333dddd4444".into()),
        cli_version: Some("2.1.195".into()),
        cwd: "/Users/x/code/proj".into(),
        worktree_path: None,
    }
}

/// The mint the retired adopt chain produced, reduced to what the upsert
/// merge tests need: one claude attached row keyed by the session uuid.
fn fixture_entry(now: &str) -> RegistryEntry {
    let w = worker();
    RegistryEntry {
        name: adopted_name(&w.short_id()),
        harness: Some("claude".into()),
        host_mode: Some(HOST_MODE_ATTACHED.into()),
        status: AgentStatus::Live,
        last_message_at: Some(now.to_string()),
        created_at: now.to_string(),
        cwd: w.cwd.clone(),
        pid: w.pid,
        pid_start_time: w.proc_start,
        short_id: w.short_id().to_string(),
        claude_session_uuid: Some(w.session_id.clone()),
        ..RegistryEntry::new(
            Some(w.session_id.clone()),
            Lineage::captured((None, None, None)),
        )
    }
}

#[test]
fn synthesized_entry_name_prefers_node_then_title_then_short_form() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let uuid = "a1b2c3d4-1111-2222-3333-444455556666";
    let long = "x".repeat(80);
    seed_transcript(
        "entry-name",
        uuid,
        &[format!(r#"{{"type":"summary","summary":"{long}"}}"#)],
    );
    // The node's agents.naming.worker name beats the title.
    assert_eq!(
        synthesized_entry_name(uuid, "a1b2c3d4", Some("t-books-index".into())),
        "t-books-index"
    );
    // No node: the transcript title, capped at 48 chars.
    let named = synthesized_entry_name(uuid, "a1b2c3d4", None);
    assert_eq!(named.chars().count(), 48, "the title is capped");
    std::env::remove_var(crate::claude_drive::PROJECTS_DIR_ENV);
    // Neither: the derivable t- form (the bridge's manual form).
    assert_eq!(synthesized_entry_name(uuid, "a1b2c3d4", None), "t-a1b2c3d4");
}

/// Write a minimal transcript for `uuid` under a fresh temp projects dir
/// and point `FNO_CLAUDE_PROJECTS_DIR` at it. The transcript lives one
/// project dir down, the shape `find_transcript` scans. Returns the dir.
fn seed_transcript(dir_tag: &str, uuid: &str, lines: &[String]) -> std::path::PathBuf {
    let base = std::env::temp_dir().join(format!(
        "fno-adopt-{dir_tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let proj = base.join("-Users-u-code-proj");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join(format!("{uuid}.jsonl")), lines.join("\n") + "\n").unwrap();
    std::env::set_var(crate::claude_drive::PROJECTS_DIR_ENV, &base);
    base
}

fn transcript_line(model: &str) -> String {
    format!(
        r#"{{"type":"assistant","message":{{"role":"assistant","model":"{model}"}},"timestamp":"2026-08-31T00:00:00Z"}}"#
    )
}

#[test]
fn transcript_model_takes_the_most_recent_value_when_a_session_switched() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // A session can be switched mid-run; the LAST stated model is the one
    // answering what the worker is running now.
    let uuid = "a1b2c3d4-1111-2222-3333-444455556666";
    let base = seed_transcript(
        "model-switch",
        uuid,
        &[
            transcript_line("glm-5.3"),
            transcript_line("glm-5.3-flash[1m]"),
        ],
    );
    assert_eq!(transcript_model(uuid).as_deref(), Some("glm-5.3-flash[1m]"));
    std::env::remove_var(crate::claude_drive::PROJECTS_DIR_ENV);
    std::fs::remove_dir_all(&base).ok();
}

#[test]
fn transcript_model_skips_a_synthetic_tail_turn() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // AC2-HP: a synthetic tail turn is not the running model; the last
    // real model answers.
    let uuid = "a1b2c3d4-1111-2222-3333-444455557777";
    let base = seed_transcript(
        "model-synthetic-tail",
        uuid,
        &[
            transcript_line("glm-5.3-flash[1m]"),
            transcript_line(crate::resume_pin::SYNTHETIC_MODEL),
        ],
    );
    assert_eq!(transcript_model(uuid).as_deref(), Some("glm-5.3-flash[1m]"));
    std::env::remove_var(crate::claude_drive::PROJECTS_DIR_ENV);
    std::fs::remove_dir_all(&base).ok();
}

fn seed_route_settings(dir_tag: &str, files: &[&str]) -> std::path::PathBuf {
    let base = std::env::temp_dir().join(format!(
        "fno-adopt-{dir_tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&base).unwrap();
    for (i, provider) in files.iter().enumerate() {
        std::fs::write(
                base.join(format!("{i:04}.json")),
                format!(
                    r#"{{"env":{{"ANTHROPIC_MODEL":"glm-5.3-flash[1m]","ANTHROPIC_BASE_URL":"https://api.example.test","FNO_ROUTE_PROVIDER":"{provider}"}}}}"#
                ),
            )
            .unwrap();
    }
    std::env::set_var("FNO_ROUTE_SETTINGS_DIR", &base);
    base
}

#[test]
fn provider_matches_the_recorded_route_files() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // The observed model SELECTS the recorded routes; the provider comes
    // from the file's FNO_ROUTE_PROVIDER stamp - a lookup, never the
    // barred derive-from-model-string inference.
    let base = seed_route_settings("route-one", &["zai"]);
    assert_eq!(
        provider_from_route_settings(Some("glm-5.3-flash[1m]")).as_deref(),
        Some("zai")
    );
    std::env::remove_var("FNO_ROUTE_SETTINGS_DIR");
    std::fs::remove_dir_all(&base).ok();
}

#[test]
fn provider_records_none_when_routes_disagree() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // Two recorded providers for the same model is genuine ambiguity:
    // guessing here is how the wrong bill gets paid.
    let base = seed_route_settings("route-ambig", &["zai", "anthropic"]);
    assert_eq!(
        provider_from_route_settings(Some("glm-5.3-flash[1m]")),
        None
    );
    std::env::remove_var("FNO_ROUTE_SETTINGS_DIR");
    std::fs::remove_dir_all(&base).ok();
}

#[test]
fn gate_resolves_a_routed_spawns_vendor_before_any_settings_file() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // First spawn of a model: nothing is recorded yet, so the file lookup
    // has nothing to match. The spawn's own --route names the vendor.
    let base = seed_route_settings("gate-route-first", &[]);
    std::env::remove_var("FNO_ROUTE_PROVIDER");
    let params = serde_json::json!({"route": "ZAI/glm-5.3-flash[1m]"});
    assert_eq!(gate_route_provider(&params).as_deref(), Some("zai"));
    std::env::remove_var("FNO_ROUTE_SETTINGS_DIR");
    std::fs::remove_dir_all(&base).ok();
}

#[test]
fn gate_env_stamp_wins_over_the_route_param() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let base = seed_route_settings("gate-route-stamp", &[]);
    std::env::set_var("FNO_ROUTE_PROVIDER", "anthropic");
    let params = serde_json::json!({"route": "zai/glm-5.3-flash[1m]"});
    assert_eq!(gate_route_provider(&params).as_deref(), Some("anthropic"));
    std::env::remove_var("FNO_ROUTE_PROVIDER");
    std::env::remove_var("FNO_ROUTE_SETTINGS_DIR");
    std::fs::remove_dir_all(&base).ok();
}

#[test]
fn gate_resolves_a_declared_lane_names_vendor() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // A declared lane's route names the vendor half, so a lane-name
    // first spawn resolves its lane the same way a pair-form one does.
    let base = seed_route_settings("gate-route-lanename", &[]);
    let cfg = base.join("config.toml");
    std::fs::write(
        &cfg,
        "[[routing.models]]\nname = \"my-lane\"\nroute = \"zai/glm-5.3-flash\"\n",
    )
    .unwrap();
    std::env::set_var("FNO_CONFIG", &cfg);
    std::env::remove_var("FNO_ROUTE_PROVIDER");
    let params = serde_json::json!({"route": "my-lane"});
    assert_eq!(gate_route_provider(&params).as_deref(), Some("zai"));
    std::env::remove_var("FNO_CONFIG");
    std::env::remove_var("FNO_ROUTE_SETTINGS_DIR");
    std::fs::remove_dir_all(&base).ok();
}

#[test]
fn upsert_refresh_preserves_birth_provenance() {
    // A re-adopt is an observed-field merge.
    // The door's structured provenance, the spawn id, the birth parent
    // edge, and the requested axes all belong to the row's BIRTH, so a
    // whole-row replace that dropped them is the defect this test pins.
    // The one field that DOES refresh is the new adopter's voucher.
    let _root = crate::paths::DeclaredRoot::declare("upsert_birth_provenance");
    let dir = std::env::temp_dir().join(format!(
        "fno-adopt-birth-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let reg = dir.join("registry.json");
    // Birth: a door-shaped spawn row.
    let provenance = crate::spawn_contract::SpawnProvenance {
        origin: crate::spawn_contract::SpawnOrigin::Session {
            parent: crate::spawn_contract::SessionRef {
                harness: "claude".into(),
                session_id: "0f0e7865-86b8-4a9e-8d99-6bd94b0ea9c9".into(),
                cwd: "/repo".into(),
            },
            invocation: None,
        },
        owner: crate::spawn_contract::SpawnOwner::Session(crate::spawn_contract::SessionRef {
            harness: "claude".into(),
            session_id: "0f0e7865-86b8-4a9e-8d99-6bd94b0ea9c9".into(),
            cwd: "/repo".into(),
        }),
    };
    let mut born = crate::state::RegistryEntry::new_spawn("sp-abc123", &provenance);
    born.name = "adopted-ab12cd34".into();
    born.claude_session_uuid = Some("a1b2c3d4-1111-2222-3333-444455556666".into());
    born.harness = Some("claude".into());
    born.cwd = "/work".into();
    born.requested_model = Some("glm-5.3-flash[1m]".into());
    upsert_adopted_row(&reg, born).unwrap();
    // Re-adopt mints a fresh adopted row for the same session uuid.
    upsert_adopted_row(&reg, fixture_entry("2026-06-27T18:00:00Z")).unwrap();
    let loaded = crate::state::load_registry(&reg).unwrap();
    assert_eq!(loaded.entries.len(), 1, "same uuid, one row");
    let row = &loaded.entries[0];
    assert_eq!(
        row.spawn_id.as_deref(),
        Some("sp-abc123"),
        "spawn id survives"
    );
    assert!(
        row.spawn_provenance.is_some(),
        "structured provenance survives"
    );
    assert_eq!(
        row.spawned_by_session.as_deref(),
        Some("0f0e7865-86b8-4a9e-8d99-6bd94b0ea9c9"),
        "birth parent edge survives"
    );
    assert_eq!(
        row.requested_model.as_deref(),
        Some("glm-5.3-flash[1m]"),
        "requested axes survive"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn an_adopted_bg_worker_takes_its_claimed_launcher_and_a_born_edge_wins() {
    let _root = crate::paths::DeclaredRoot::declare("adopt_claimed_launcher");
    let dir = tempfile::TempDir::new().unwrap();
    let reg = dir.path().join("registry.json");
    let cwd = dir.path().to_string_lossy().into_owned();
    crate::launch_record::record_command(
        dir.path(),
        "claude --bg -n w1 hi",
        &cwd,
        Some("lead-1"),
        Some("claude"),
        1_000_000,
    )
    .unwrap();
    let child = crate::launch_record::Child {
        harness: "claude".into(),
        session_id: worker().session_id,
        cwd,
        name: Some("w1".into()),
        started_at_ms: 1_002_000,
        job_short: None,
    };
    crate::launch_record::claim(dir.path(), &child).unwrap();
    upsert_adopted_row(&reg, fixture_entry("2026-10-09T20:00:00Z")).unwrap();
    let row = &crate::state::load_registry(&reg).unwrap().entries[0];
    assert_eq!(row.spawned_by_session.as_deref(), Some("lead-1"));
    assert_eq!(row.spawned_by_harness.as_deref(), Some("claude"));

    let mut born = fixture_entry("2026-10-09T21:00:00Z");
    born.spawned_by_session = Some("born-parent".into());
    // A second root holding the same claimed record, so the claim is
    // there to tempt the fill on a row born with its own edge.
    let other = dir.path().join("other");
    std::fs::create_dir_all(other.join("launches").join("claimed")).unwrap();
    std::fs::copy(
        dir.path()
            .join("launches")
            .join("claimed")
            .join(format!("{}.json", worker().session_id)),
        other
            .join("launches")
            .join("claimed")
            .join(format!("{}.json", worker().session_id)),
    )
    .unwrap();
    let reg2 = other.join("registry.json");
    upsert_adopted_row(&reg2, born).unwrap();
    let row = &crate::state::load_registry(&reg2).unwrap().entries[0];
    assert_eq!(row.spawned_by_session.as_deref(), Some("born-parent"));
}

#[test]
fn acquire_pty_claim_anchors_to_holder_pid_and_maps_outcomes() {
    // The native acquire records the given holder pid immediately (no
    // transient fno subprocess, no stale window, codex P1) and maps the
    // native outcome onto ClaimOutcome.
    let td = std::env::temp_dir().join(format!(
        "fno-adopt-claim-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&td).unwrap();
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::env::set_var("FNO_CLAIMS_ROOT", &td);
    // Fresh acquire pinned to a live pid (our own, so it classifies live).
    let me = std::process::id();
    assert_eq!(
        acquire_pty_claim("uuid-1", "pty:a1b2c3d4", me),
        ClaimOutcome::Acquired
    );
    let (_, rec) = crate::claims::status("session:uuid-1", None);
    assert_eq!(rec.unwrap().pid, Some(me as i32));
    // A different holder against the live claim -> HeldByOther.
    assert_eq!(
        acquire_pty_claim("uuid-1", "pty:other", me),
        ClaimOutcome::HeldByOther("pty:a1b2c3d4".into())
    );
    std::env::remove_var("FNO_CLAIMS_ROOT");
    std::fs::remove_dir_all(&td).ok();
}

#[test]
fn launch_edge_turns_an_operator_guess_into_the_launchers_child() {
    let dir = tempfile::TempDir::new().unwrap();
    let sid = "a1b2c3d4-1111-2222-3333-444455556666";
    let claimed = dir.path().join("launches").join("claimed");
    std::fs::create_dir_all(&claimed).unwrap();
    std::fs::write(
            claimed.join(format!("{sid}.json")),
            r#"{"harness":"claude","cwd":"/w","launcher_session":"lead-1","launcher_harness":"claude","launcher_cwd":"/l","launched_at_ms":1}"#,
        )
        .unwrap();
    let mut row = fixture_entry("now");
    row.origin = Some("operator".into());
    apply_launch_edge(dir.path(), sid, &mut row);
    assert_eq!(row.origin.as_deref(), Some("spawn"));
    assert_eq!(row.spawned_by_session.as_deref(), Some("lead-1"));

    let mut bare = fixture_entry("now");
    bare.origin = Some("operator".into());
    apply_launch_edge(dir.path(), "no-such-session", &mut bare);
    assert_eq!(bare.origin.as_deref(), Some("operator"));
}

#[test]
fn an_upsert_over_a_seeded_row_keeps_the_seed_and_substrate() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("registry.json");
    let mut born = fixture_entry("2026-12-02T20:00:00Z");
    born.spawn_payload = Some("/fno:target x-4f5b - load verify-footnotes".into());
    born.substrate = Some("thread".into());
    crate::state::update_registry(&path, |reg| reg.entries.push(born)).unwrap();
    // The refresh mint observed nothing about the seed; the upsert must not
    // erase what the birth recorded (the erasure held parked workers
    // as attended).
    let fresh = fixture_entry("2026-12-02T20:30:00Z");
    upsert_adopted_row(&path, fresh).unwrap();
    let reg = crate::state::load_registry(&path).unwrap();
    let row = reg
        .entries
        .first()
        .expect("the born row survives the upsert");
    assert_eq!(
        row.spawn_payload.as_deref(),
        Some("/fno:target x-4f5b - load verify-footnotes"),
        "a refresh must not erase the recorded seed"
    );
    assert_eq!(row.substrate.as_deref(), Some("thread"));
}

#[test]
fn a_refresh_wins_the_seed_when_the_birth_recorded_none() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("registry.json");
    let born = fixture_entry("2026-12-02T20:00:00Z");
    crate::state::update_registry(&path, |reg| reg.entries.push(born)).unwrap();
    let mut fresh = fixture_entry("2026-12-02T20:30:00Z");
    fresh.spawn_payload = Some("stale".into());
    upsert_adopted_row(&path, fresh).unwrap();
    let reg = crate::state::load_registry(&path).unwrap();
    assert_eq!(
        reg.entries.first().and_then(|r| r.spawn_payload.as_deref()),
        Some("stale"),
        "the carry preserves only a birth-recorded seed; a seedless birth keeps the refresh's own value"
    );
}

#[test]
fn a_kept_job_follows_only_an_unclaimed_session() {
    let mut rows = vec![RegistryEntry {
        name: "arlo".into(),
        short_id: "436aaa74".into(),
        harness: Some("claude".into()),
        harness_session_id: Some("old".into()),
        ..Default::default()
    }];
    assert_eq!(
        follow_job_session(&mut rows, "436aaa74", "new", Some("/new.jsonl")),
        Some(0)
    );
    assert_eq!(rows.first().unwrap().short_id, "436aaa74");
    assert_eq!(rows.first().unwrap().predecessor_session_ids, vec!["old"]);
    rows.push(RegistryEntry {
        harness: Some("claude".into()),
        harness_session_id: Some("taken".into()),
        ..Default::default()
    });
    let before = serde_json::to_value(&rows).unwrap();
    assert_eq!(
        follow_job_session(&mut rows, "436aaa74", "taken", None),
        None
    );
    assert_eq!(serde_json::to_value(&rows).unwrap(), before);
}
