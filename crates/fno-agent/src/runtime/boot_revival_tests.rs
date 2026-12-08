use super::*;
use crate::claude_roster::ClaudeAgentRow;
use crate::AgentStatus;

const BOOT: u64 = 1_790_338_000;

fn row(name: &str, sid: &str, status: AgentStatus) -> RegistryEntry {
    RegistryEntry {
        name: name.into(),
        harness: Some("claude".into()),
        harness_session_id: Some(sid.into()),
        status,
        ..Default::default()
    }
}

#[test]
fn the_boot_pass_revives_stopped_and_failed_workers_leads_first() {
    let mut lead = row("quill", "99473043-aaaa", AgentStatus::Live);
    lead.role_level = Some(1);
    let failed = row("kestrel", "11112222-bbbb", AgentStatus::Orphaned);
    // Exited by this boot's own daemon: it was live when the machine
    // went down.
    let mut exited_now = row("folio", "33334444-cccc", AgentStatus::Exited);
    exited_now.exited_at = Some("2026-09-26T02:00:00Z".into());
    // Exited long before the boot: a deliberate stop stays stopped.
    let mut stopped_before = row("old", "55556666-dddd", AgentStatus::Exited);
    stopped_before.exited_at = Some("2026-01-01T00:00:00Z".into());
    let mut done_node = row("shipped", "77778888-eeee", AgentStatus::Live);
    done_node.node = Some("x-done".into());
    let running = row("candor", "9999aaaa-ffff", AgentStatus::Live);
    let unlisted = row("warden", "49a80492-0000", AgentStatus::Live);
    let listing = ClaudeAgentsSnapshot::known(vec![
        ClaudeAgentRow::new("99473043", Some("stopped")),
        ClaudeAgentRow::new("11112222", Some("failed")),
        ClaudeAgentRow::new("33334444", Some("stopped")),
        ClaudeAgentRow::new("55556666", Some("stopped")),
        ClaudeAgentRow::new("77778888", Some("stopped")),
        ClaudeAgentRow::new("9999aaaa", Some("working")),
    ]);
    let closed = HashSet::from(["x-done".to_string()]);
    let boot = crate::state::rfc3339_like_to_secs("2026-09-26T01:00:00Z").unwrap();
    let (leads, workers, _keepers, skipped) = plan(
        &[
            lead,
            failed,
            exited_now,
            stopped_before,
            done_node,
            running,
            unlisted,
        ],
        &listing,
        &closed,
        &HashSet::new(),
        boot,
    );
    assert_eq!(leads, vec!["quill"]);
    assert_eq!(workers, vec!["kestrel", "folio"]);
    let names: Vec<_> = skipped.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, vec!["shipped", "candor", "warden"], "{skipped:?}");
    assert!(skipped.iter().all(|r| r.outcome == "skipped"));
    assert!(skipped[0].reason.contains("x-done"), "{skipped:?}");
    assert!(skipped[1].reason.contains("working"), "{skipped:?}");
}

#[test]
fn a_deliberately_stopped_worker_on_a_merged_node_stays_down() {
    let mut standing_stop = row("kestrel", "11112222-bbbb", AgentStatus::Exited);
    standing_stop.node = Some("x-merged".into());
    crate::state::record_stop(&mut standing_stop, "lead", None);
    // Exited inside this boot's window, so the candidate filter lets the
    // row through and the stop is this boot's news.
    standing_stop.exited_at = Some("2026-09-26T01:01:00Z".into());
    let mut stale_stop = row("quill", "9999aaaa-aaaa", AgentStatus::Live);
    stale_stop.node = Some("x-merged".into());
    crate::state::record_stop(&mut stale_stop, "lead", None);
    let mut reboot_death = row("folio", "33334444-cccc", AgentStatus::Live);
    reboot_death.node = Some("x-merged".into());
    let listing = ClaudeAgentsSnapshot::known(vec![
        ClaudeAgentRow::new("11112222", Some("stopped")),
        ClaudeAgentRow::new("9999aaaa", Some("stopped")),
        ClaudeAgentRow::new("33334444", Some("stopped")),
    ]);
    let merged = HashSet::from(["x-merged".to_string()]);
    let (leads, workers, _keepers, skipped) = plan(
        &[standing_stop, stale_stop, reboot_death],
        &listing,
        &HashSet::new(),
        &merged,
        BOOT,
    );
    assert!(
        leads.is_empty(),
        "a standing-stop worker is not a lead; nothing revives here"
    );
    assert_eq!(
        workers,
        vec!["quill", "folio"],
        "a resumed-after stop and a bare reboot death both come back"
    );
    let names: Vec<_> = skipped.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, vec!["kestrel"], "{skipped:?}");
    assert!(
        skipped[0].reason.contains("merged") && skipped[0].reason.contains("never revived"),
        "{skipped:?}"
    );
}

#[test]
fn a_worker_stopped_by_a_stop_command_is_never_revived() {
    let mut stopped = row("kestrel", "11112222-bbbb", AgentStatus::Exited);
    crate::state::record_stop(&mut stopped, "stop-command", Some("claude".into()));
    stopped.exited_at = Some("2026-09-26T01:01:00Z".into());
    let mut resumed = row("quill", "9999aaaa-aaaa", AgentStatus::Live);
    crate::state::record_stop(&mut resumed, "stop-command", None);
    let listing = ClaudeAgentsSnapshot::known(vec![
        ClaudeAgentRow::new("11112222", Some("stopped")),
        ClaudeAgentRow::new("9999aaaa", Some("stopped")),
    ]);
    let (leads, workers, _keepers, skipped) = plan(
        &[stopped, resumed],
        &listing,
        &HashSet::new(),
        &HashSet::new(),
        BOOT,
    );
    assert!(leads.is_empty());
    assert_eq!(
        workers,
        vec!["quill"],
        "a row that resumed past its stop comes back"
    );
    let names: Vec<_> = skipped.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, vec!["kestrel"], "{skipped:?}");
    assert!(
        skipped
            .first()
            .is_some_and(|r| r.reason.contains("stopped on purpose")),
        "{skipped:?}"
    );
}

#[test]
fn the_done_check_reads_node_status() {
    let in_progress_merged =
        json!({"id": "x-a", "status": "in_progress", "merge_status": "merged"});
    let done = json!({"id": "x-b", "status": "done"});
    let superseded = json!({"id": "x-c", "superseded_by": "x-d"});
    assert!(!closed_row(&in_progress_merged));
    assert!(closed_row(&done));
    assert!(closed_row(&superseded));
}

#[test]
fn a_failed_row_names_its_spawner_and_the_respawn() {
    let mut spawner = row("lead-quill", "aaaa1111-lead", AgentStatus::Live);
    spawner.role_level = Some(1);
    let mut dead_lead = row("lead-old", "aaaa1111-lead", AgentStatus::Exited);
    dead_lead.exited_at = Some("2026-01-01T00:00:00Z".into());
    let mut worker = row("kestrel", "22223333-worker", AgentStatus::Orphaned);
    worker.spawned_by_session = Some("aaaa1111-lead".into());
    worker.node = Some("x-1".into());
    worker.harness_session_id = Some("22223333-worker".into());
    worker.route_provider_id = Some("zai".into());
    worker.model_name = Some("glm-5.3-flash[1m]".into());
    let entries = vec![spawner, dead_lead, worker.clone()];
    // The live spawner row wins over the finished one for the same sid.
    assert_eq!(
        spawned_lead_name(&entries, &worker).unwrap(),
        "lead-quill".to_string()
    );
    let mut worker_no_lead = worker.clone();
    worker_no_lead.spawned_by_session = Some("ffff0000-gone".into());
    assert!(spawned_lead_name(&entries, &worker_no_lead).is_none());
    let home = AgentsHome::at(tempfile::tempdir().unwrap().keep());
    let body = failure_body(
        &home,
        &worker,
        "boot revival",
        "launch account zai rides an api-key lane",
    );
    assert!(body.contains("kestrel"), "{body}");
    assert!(body.contains("x-1"), "{body}");
    assert!(body.contains("reason: launch account zai"), "{body}");
    // The respawn line names the row's session id - the resume door's
    // routing key - not the row's display name.
    assert!(
        body.contains("fno agent session resume 22223333-worker"),
        "{body}"
    );
    assert!(body.contains("claim release node:x-1 --force"), "{body}");
}

#[test]
fn failed_rows_this_boot_reads_this_boot_only() {
    let dir = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(dir.path());
    std::fs::create_dir_all(home.root()).unwrap();
    let receipt = dir.path().join(RECEIPT_FILE);
    let this_boot = boot_time().unwrap();
    let rows = serde_json::json!([
        {"name": "kestrel", "outcome": "failed", "reason": "zai lane cannot ride a re-entry plan"},
        {"name": "folio", "outcome": "revived", "reason": "claude respawn 33334444"}
    ]);
    std::fs::write(
        &receipt,
        serde_json::json!({"boot": this_boot, "rows": rows}).to_string(),
    )
    .unwrap();
    let failed = failed_rows_this_boot(&home).unwrap();
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0].name, "kestrel");
    assert!(failed[0].reason.contains("zai lane"));
    // A previous boot's receipt is not this boot's news.
    std::fs::write(
        &receipt,
        serde_json::json!({"boot": this_boot - 86_400, "rows": rows}).to_string(),
    )
    .unwrap();
    assert!(failed_rows_this_boot(&home).unwrap().is_empty());
    // A corrupted receipt reads unmeasured, never a silent zero.
    std::fs::write(&receipt, "{not json").unwrap();
    assert!(failed_rows_this_boot(&home).is_none());
    // No receipt at all is a clean none.
    std::fs::remove_file(&receipt).unwrap();
    assert!(failed_rows_this_boot(&home).unwrap().is_empty());
}

#[test]
fn the_receipts_done_marker_decides_the_pass_and_the_gate() {
    let dir = tempfile::tempdir().unwrap();
    let receipt = dir.path().join(RECEIPT_FILE);
    assert!(!receipt_done_for_boot(&receipt, BOOT));
    write_receipt(&receipt, BOOT, &[], false);
    assert!(
        !receipt_done_for_boot(&receipt, BOOT),
        "stamped but unfinished holds"
    );
    write_receipt(&receipt, BOOT, &[], true);
    assert!(receipt_done_for_boot(&receipt, BOOT));
    // A clock step nudges kern.boottime; it is still the same boot.
    write_receipt(&receipt, BOOT + 3, &[], true);
    assert!(receipt_done_for_boot(&receipt, BOOT + 3));
    assert!(!receipt_done_for_boot(&receipt, BOOT + 86_400));
}
/// The retire arm's hold table: no receipt holds, an earlier boot's
/// receipt holds, this boot unfinished holds, this boot finished runs,
/// and a receipt beyond the hold ceiling does not bind.
#[test]
fn the_retire_arm_holds_until_this_boots_pass_finishes_then_runs() {
    let dir = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(dir.path());
    std::fs::create_dir_all(home.root()).unwrap();
    let receipt = dir.path().join(RECEIPT_FILE);
    // Boot and now are both injected: a runner whose host has been up
    // past the ceiling must still exercise the hold, not bypass it.
    let now = BOOT + 60;
    assert!(
        hold_reason_at(&home, BOOT, now).is_some(),
        "no receipt must hold"
    );
    write_receipt(&receipt, BOOT - 86_400, &[], true);
    assert!(
        hold_reason_at(&home, BOOT, now).is_some(),
        "an earlier boot's receipt must hold"
    );
    write_receipt(&receipt, BOOT, &[], false);
    assert!(
        hold_reason_at(&home, BOOT, now).is_some(),
        "unfinished must hold"
    );
    write_receipt(&receipt, BOOT, &[], true);
    assert!(
        hold_reason_at(&home, BOOT, now).is_none(),
        "finished must run"
    );
    // The ceiling is a pure bound on the boot's age: a receipt older
    // than the window reads as an earlier boot, so the wall-clock
    // ceiling is what ends the hold.
    let young = boot_age_past_ceiling_at(BOOT, BOOT + 60);
    assert!(!young, "a fresh boot is inside the ceiling");
    let old = boot_age_past_ceiling_at(BOOT - 1, BOOT + REVIVAL_HOLD_CEILING_SECS);
    assert!(old, "past the ceiling the hold does not bind");
}
/// The re-seat: a revived holder gets its vacated manifest restored and
/// its row re-stamped; a live rival on the territory refuses the stamp
/// and the manifest stays set aside.
#[test]
fn a_reseat_restores_the_vacated_manifest_and_restamps_the_row() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let saved = std::env::var_os("FNO_SPACES_DIR");
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("repo");
    std::fs::create_dir_all(&cwd).unwrap();
    std::env::set_var("FNO_SPACES_DIR", dir.path().join("spaces"));
    let leads = crate::paths::space_dir(&cwd).join("leads");
    std::fs::create_dir_all(&leads).unwrap();
    let sid = "11111111-2222-4333-8444-555555555555";
    let manifest = "---\nscope: zed\nharness: claude\n".to_string()
        + "harness_session_id: "
        + sid
        + "\ncreated_at: 2026-11-05T00:00:00Z\nrole_scope: zed\nrole_level: 2\n"
        + "role_grantor: operator\n---\n";
    std::fs::write(leads.join("zed.md.vacated"), manifest.clone()).unwrap();
    let agents = dir.path().join("agents");
    let home = AgentsHome::at(&agents);
    std::fs::create_dir_all(home.root()).unwrap();
    let registry = home.registry_json();
    crate::registry_store::seed_raw(
        &registry,
        serde_json::json!({
            "schema_version": crate::state::REGISTRY_SCHEMA_VERSION,
            "agents": [{
                "name": "l2",
                "cwd": cwd,
                "status": "exited",
                "harness": "claude",
                "harness_session_id": sid,
            }],
        })
        .to_string(),
    );
    reseat_vacated_roles(&home, &["l2".to_string()]);
    let live = leads.join("zed.md");
    assert!(live.exists(), "the manifest is restored");
    assert!(!leads.join("zed.md.vacated").exists());
    let row = crate::state::load_registry(&registry).unwrap().entries[0].clone();
    assert_eq!(row.role_scope.as_deref(), Some("zed"));
    assert_eq!(row.role_level, Some(2));
    assert_eq!(row.role_grantor.as_deref(), Some("operator"));
    // A live rival on the territory refuses the stamp: the manifest
    // stays set aside and the row keeps no role.
    // The re-vacate renames the restored manifest aside; the fixture
    // replays that before the rival leg.
    std::fs::remove_file(&live).unwrap();
    std::fs::write(leads.join("zed.md.vacated"), manifest).unwrap();
    crate::registry_store::seed_raw(
        &registry,
        serde_json::json!({
            "schema_version": crate::state::REGISTRY_SCHEMA_VERSION,
            "agents": [
                {"name": "l2", "cwd": cwd, "status": "exited",
                 "harness": "claude", "harness_session_id": sid},
                {"name": "rival", "cwd": cwd, "status": "live",
                 "harness": "claude",
                 "harness_session_id": "22222222-3333-4444-8555-666666666666",
                 "role_scope": "zed", "role_level": 2},
            ],
        })
        .to_string(),
    );
    reseat_vacated_roles(&home, &["l2".to_string()]);
    assert!(!live.exists(), "a rival keeps the manifest set aside");
    let rows = crate::state::load_registry(&registry).unwrap().entries;
    let l2 = rows.iter().find(|r| r.name == "l2").unwrap();
    assert!(l2.role_scope.is_none(), "{:?}", l2.role_scope);
    std::fs::remove_dir_all(dir.path()).ok();
    match saved {
        Some(v) => std::env::set_var("FNO_SPACES_DIR", v),
        None => std::env::remove_var("FNO_SPACES_DIR"),
    }
}

/// A lead re-seated by hand and registered under its old session id gets
/// the role its vacate set aside; `register` reads only live manifests.
#[test]
fn a_register_of_a_vacated_lead_reseats_its_role() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let saved = std::env::var_os("FNO_SPACES_DIR");
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("repo");
    std::fs::create_dir_all(&cwd).unwrap();
    std::env::set_var("FNO_SPACES_DIR", dir.path().join("spaces"));
    let leads = crate::paths::space_dir(&cwd).join("leads");
    std::fs::create_dir_all(&leads).unwrap();
    let sid = "44444444-5555-4666-8777-888888888888";
    let manifest = "---\nscope: fno-web\nharness: claude\n".to_string()
        + "harness_session_id: "
        + sid
        + "\nrole_scope: fno-web\nrole_level: 1\nrole_grantor: operator\n---\n";
    std::fs::write(leads.join("simon.md.vacated"), manifest).unwrap();
    let home = AgentsHome::at(&dir.path().join("agents"));
    std::fs::create_dir_all(home.root()).unwrap();
    let registry = home.registry_json();
    crate::registry_store::seed_raw(
        &registry,
        serde_json::json!({
            "schema_version": crate::state::REGISTRY_SCHEMA_VERSION,
            "agents": [{
                "name": "simon", "cwd": cwd, "status": "idle",
                "harness": "claude", "harness_session_id": sid,
            }],
        })
        .to_string(),
    );

    crate::boot_revival::reseat_registered_row(&home, "simon");

    assert!(leads.join("simon.md").exists(), "the manifest is restored");
    let row = crate::state::load_registry(&registry).unwrap().entries[0].clone();
    assert_eq!(row.role_scope.as_deref(), Some("fno-web"));
    assert_eq!(row.role_level, Some(1));
    std::fs::remove_dir_all(dir.path()).ok();
    match saved {
        Some(v) => std::env::set_var("FNO_SPACES_DIR", v),
        None => std::env::remove_var("FNO_SPACES_DIR"),
    }
}

/// A revival by session id re-seats the role its vacate set aside, the
/// same treatment the boot pass gives a revived holder: the resumed
/// lead's own check-in must find its team live, not wait for a reboot
/// or a fresh grant.
#[test]
fn a_resume_revived_lead_reseats_its_role_and_the_checkin_passes() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let saved = std::env::var_os("FNO_SPACES_DIR");
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("repo");
    std::fs::create_dir_all(&cwd).unwrap();
    std::env::set_var("FNO_SPACES_DIR", dir.path().join("spaces"));
    let space = crate::paths::space_dir(&cwd);
    let leads = space.join("leads");
    std::fs::create_dir_all(&leads).unwrap();
    let sid = "33333333-4444-4555-8666-777777777777";
    let manifest = "---\nscope: fno-web\nharness: claude\n".to_string()
        + "harness_session_id: "
        + sid
        + "\ncreated_at: 2026-11-06T00:00:00Z\nrole_scope: fno-web\nrole_level: 1\n"
        + "role_grantor: operator\n---\n";
    // The vacate's own product: the manifest set aside, the row's team
    // fields cleared. The resume leaves the row liveish but roleless.
    std::fs::write(leads.join("rosa.md.vacated"), manifest).unwrap();
    let agents = dir.path().join("agents");
    let home = AgentsHome::at(&agents);
    std::fs::create_dir_all(home.root()).unwrap();
    let registry = home.registry_json();
    crate::registry_store::seed_raw(
        &registry,
        serde_json::json!({
            "schema_version": crate::state::REGISTRY_SCHEMA_VERSION,
            "agents": [{
                "name": "rosa",
                "cwd": cwd,
                "status": "busy",
                "harness": "claude",
                "harness_session_id": sid,
            }],
        })
        .to_string(),
    );
    let state =
        || crate::lead_state::lead_state(space.as_path(), Some("fno-web"), None, None, &registry);
    assert_eq!(
        state().teamed,
        Some(false),
        "the vacated lead reads unteamed before the re-seat"
    );

    crate::boot_revival::reseat_resumed_row(&home, "rosa");

    let live = leads.join("rosa.md");
    assert!(live.exists(), "the manifest is restored");
    assert!(!leads.join("rosa.md.vacated").exists());
    let row = crate::state::load_registry(&registry).unwrap().entries[0].clone();
    assert_eq!(row.role_scope.as_deref(), Some("fno-web"));
    assert_eq!(row.role_level, Some(1));
    assert_eq!(row.role_grantor.as_deref(), Some("operator"));
    // The check-in passes: the team reads live, held by this session.
    let state = state();
    assert_eq!(state.teamed, Some(true), "{:?}", state.unknown_reason);
    assert_eq!(state.live, Some(true));
    let team = crate::team_names::live_index(&registry)
        .unwrap()
        .remove("fno-web");
    assert_eq!(team.map(|t| t.holder_session), Some(Some(sid.to_string())));
    std::fs::remove_dir_all(dir.path()).ok();
    match saved {
        Some(v) => std::env::set_var("FNO_SPACES_DIR", v),
        None => std::env::remove_var("FNO_SPACES_DIR"),
    }
}

#[test]
fn boot_failed_refuses_a_name() {
    let dir = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(dir.path());
    let code = crate::client_commands::run_recover(
        &["--boot-failed".to_string(), "somename".to_string()],
        &home,
    );
    assert_eq!(code, 2);
}

#[test]
fn rerun_refuses_a_receipt_from_an_earlier_boot() {
    let dir = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(dir.path());
    std::fs::create_dir_all(home.root()).unwrap();
    let receipt = dir.path().join(RECEIPT_FILE);
    let old_boot = boot_time().unwrap() - 86_400;
    write_receipt(
        &receipt,
        old_boot,
        &[ReceiptRow::new(
            "folio",
            "failed",
            "claude respawn 33334444 exited 16",
        )],
        true,
    );
    let code = rerun_failed(&home);
    assert_eq!(code, 1, "a previous boot's receipt is not this boot's news");
}

fn keeper_row(name: &str, sid: &str, harness: &str, status: AgentStatus) -> RegistryEntry {
    RegistryEntry {
        name: name.into(),
        harness: Some(harness.into()),
        harness_session_id: Some(sid.into()),
        status,
        ..Default::default()
    }
}

/// A carrying harness's live-at-boot rows land in the keeper list (a
/// post-boot exit stamp, the sweep's write, included) and a lead rides
/// the leads list; a pre-boot exit stays out; the claude plan is
/// unchanged beside them.
#[test]
fn plan_sends_live_keeper_rows_of_a_carrying_harness_to_the_revive_list() {
    let claude_worker = row("kestrel", "11112222-bbbb", AgentStatus::Orphaned);
    let mut agy_post_boot = keeper_row("agy-a", "agy11111-session", "agy", AgentStatus::Exited);
    agy_post_boot.exited_at = Some("2026-09-26T01:01:00Z".into());
    let cursor = keeper_row(
        "cursor-a",
        "cur11111-session",
        "cursor-agent",
        AgentStatus::Live,
    );
    let mut agy_lead = keeper_row("agy-lead", "agy44444-session", "agy", AgentStatus::Live);
    agy_lead.role_level = Some(1);
    let mut agy_pre_boot = keeper_row("agy-old", "agy22222-session", "agy", AgentStatus::Exited);
    agy_pre_boot.exited_at = Some("2026-01-01T00:00:00Z".into());
    let listing =
        ClaudeAgentsSnapshot::known(vec![ClaudeAgentRow::new("11112222", Some("failed"))]);
    let (leads, workers, keepers, skipped) = plan(
        &[claude_worker, agy_post_boot, cursor, agy_lead, agy_pre_boot],
        &listing,
        &HashSet::new(),
        &HashSet::new(),
        BOOT,
    );
    assert!(leads == vec!["agy-lead".to_string()], "{leads:?}");
    assert_eq!(workers, vec!["kestrel"]);
    assert_eq!(keepers, vec!["agy-a", "cursor-a"]);
    assert!(skipped.is_empty(), "{skipped:?}");
}

/// A live pi, grok or gemini row is a skipped receipt row whose reason
/// names the harness's keeper stanza and the missing revival word.
#[test]
#[allow(clippy::indexing_slicing)] // order-pinning asserts on the receipt rows
fn plan_names_the_missing_keeper_revival() {
    let pi = keeper_row("pi-a", "pi11111-session", "pi", AgentStatus::Live);
    let grok = keeper_row("grok-a", "grok1111-session", "grok", AgentStatus::Live);
    let gemini = keeper_row("gem-a", "gem11111-session", "gemini", AgentStatus::Live);
    let listing = ClaudeAgentsSnapshot::known(vec![]);
    let (leads, workers, keepers, skipped) = plan(
        &[pi, grok, gemini],
        &listing,
        &HashSet::new(),
        &HashSet::new(),
        BOOT,
    );
    assert!(leads.is_empty() && workers.is_empty() && keepers.is_empty());
    assert_eq!(skipped.len(), 3, "{skipped:?}");
    for r in &skipped {
        assert!(
            r.reason.contains("does not carry resume_session_id"),
            "{skipped:?}"
        );
    }
    assert!(
        skipped[0].reason.contains("[harness.pi.keeper]"),
        "{skipped:?}"
    );
    assert!(
        skipped[1].reason.contains("[harness.grok.keeper]"),
        "{skipped:?}"
    );
    assert!(
        skipped[2].reason.contains("[harness.gemini.keeper]"),
        "{skipped:?}"
    );
}

/// The unread listing is claude's answer: the claude row waits as a
/// named skip row while the keeper row still plans.
#[test]
#[allow(clippy::indexing_slicing)] // order-pinning asserts on the receipt rows
fn an_unread_listing_skips_only_claude_rows() {
    let claude = row("kestrel", "11112222-bbbb", AgentStatus::Orphaned);
    let agy = keeper_row("agy-a", "agy11111-session", "agy", AgentStatus::Live);
    let listing = ClaudeAgentsSnapshot::unknown("no roster file");
    let (leads, workers, keepers, skipped) = plan(
        &[claude, agy],
        &listing,
        &HashSet::new(),
        &HashSet::new(),
        BOOT,
    );
    assert!(leads.is_empty() && workers.is_empty());
    assert_eq!(keepers, vec!["agy-a"]);
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert!(skipped[0].reason.contains("unread"), "{skipped:?}");
    assert!(skipped[0].reason.contains("interval kick"), "{skipped:?}");
}

/// Keeper rows chunk through the batch without the claude resolve: that
/// resolve exists to feed the supervisor birth guard, and its refusal is
/// never a keeper row's receipt.
#[test]
fn the_batch_chunks_keeper_rows_without_the_claude_resolve() {
    let home = AgentsHome::at(tempfile::tempdir().unwrap().keep());
    let revived: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let resolve_calls: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let rows = revive_batch(
        &home,
        &[],
        &["c1".to_string()],
        &["k1".to_string()],
        |_| crate::claude_supervisor::BirthVerdict::Proceed,
        |_, name| {
            revived.lock().unwrap().push(name.to_string());
            ReceiptRow::new(name, "revived", "x")
        },
        |_, name| {
            resolve_calls.lock().unwrap().push(name.to_string());
            Err("the re-entry resolver is claude-only".to_string())
        },
    );
    let revived = revived.into_inner().unwrap();
    assert_eq!(
        revived,
        vec!["k1", "c1"],
        "the keeper chunk runs first; the resolve-failed claude row never chunks and retries once"
    );
    let resolve_calls = resolve_calls.into_inner().unwrap();
    assert_eq!(resolve_calls, vec!["c1"]);
    assert!(rows.iter().all(|r| r.outcome == "revived"), "{rows:?}");
}

/// The dispatcher routes a non-claude row whose harness carries no
/// revival to a named refusal, never the claude-only resolver's error.
#[test]
fn the_dispatcher_names_a_missing_keeper_revival_instead_of_the_claude_resolver() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("repo");
    std::fs::create_dir_all(&cwd).unwrap();
    let home = AgentsHome::at(dir.path().join("agents"));
    std::fs::create_dir_all(home.root()).unwrap();
    let registry = home.registry_json();
    crate::registry_store::seed_raw(
        &registry,
        serde_json::json!({
            "schema_version": crate::state::REGISTRY_SCHEMA_VERSION,
            "agents": [
                {"name": "gem-a", "cwd": cwd.display().to_string(), "status": "live",
                 "harness": "gemini", "harness_session_id": "gem11111-session"},
                {"name": "pi-a", "cwd": cwd.display().to_string(), "status": "live",
                 "harness": "pi", "harness_session_id": "pi11111-session"},
            ],
        })
        .to_string(),
    );
    for name in ["gem-a", "pi-a"] {
        let r = revive_unattended(&home, name);
        assert_eq!(r.outcome, "failed", "{r:?}");
        assert!(r.reason.contains("[harness."), "{:?}", r.reason);
        assert!(
            r.reason.contains("does not carry resume_session_id"),
            "{:?}",
            r.reason
        );
    }
    std::fs::remove_dir_all(dir.path()).ok();
}

/// The keeper mirror of the claude standing-stop rule: a row stopped on
/// purpose on a merged node stays down; a stop a resume already passed
/// (live row) and a bare reboot death still come back.
#[test]
#[allow(clippy::indexing_slicing)] // order-pinning asserts on the receipt rows
fn a_deliberately_stopped_keeper_row_on_a_merged_node_stays_down() {
    let mut standing = keeper_row("agy-s", "agy11111-session", "agy", AgentStatus::Exited);
    standing.node = Some("x-merged".into());
    standing.exited_at = Some("2026-09-26T01:01:00Z".into());
    crate::state::record_stop(&mut standing, "lead", None);
    let mut stale = keeper_row("agy-b", "agy22222-session", "agy", AgentStatus::Live);
    stale.node = Some("x-merged".into());
    crate::state::record_stop(&mut stale, "lead", None);
    let mut closed = keeper_row("agy-c", "agy33333-session", "agy", AgentStatus::Live);
    closed.node = Some("x-done".into());
    let closed_set = HashSet::from(["x-done".to_string()]);
    let merged = HashSet::from(["x-merged".to_string()]);
    let listing = ClaudeAgentsSnapshot::known(vec![]);
    let (leads, workers, keepers, skipped) = plan(
        &[standing, stale, closed],
        &listing,
        &closed_set,
        &merged,
        BOOT,
    );
    assert!(leads.is_empty() && workers.is_empty());
    assert_eq!(keepers, vec!["agy-b"]);
    assert_eq!(skipped.len(), 2, "{skipped:?}");
    assert!(skipped[0].reason.contains("never revived"), "{skipped:?}");
    assert!(
        skipped[1].reason.contains("done or superseded"),
        "{skipped:?}"
    );
}

#[test]
fn a_revived_worker_with_no_pr_still_gets_a_wake_line() {
    let pr = (
        "https://github.com/o/r/pull/7".to_string(),
        "green".to_string(),
    );
    let with_pr = wake_body("x-4099", Some(&pr));
    assert!(with_pr.contains("pull/7 CI green"), "{with_pr}");
    assert!(with_pr.contains("Re-arm your watcher"), "{with_pr}");
    let no_pr = wake_body("x-4099", None);
    assert!(no_pr.contains("no PR read from the graph"), "{no_pr}");
    assert!(no_pr.contains("continue the target"), "{no_pr}");
}

#[test]
fn mail_wake_sends_to_a_revived_worker_whose_node_has_no_pr() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dot_fno = tmp.path().join(".fno");
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _home = crate::claims::EnvVarGuard::set(
        "FNO_AGENT_HOME",
        &dot_fno.join("agents").to_string_lossy(),
    );
    let _state = crate::claims::EnvVarGuard::set("FNO_STATE_DIR", &dot_fno.to_string_lossy());
    let mut worker = row("kestrel", "11112222-bbbb", AgentStatus::Live);
    worker.node = Some("x-4099".into());
    mail_wake(&worker).unwrap();
    let bus = std::fs::read_to_string(crate::mail_paths::bus_log_path(&dot_fno)).unwrap();
    assert!(
        bus.contains("kestrel") && bus.contains("no PR read from the graph"),
        "{bus}"
    );
}
