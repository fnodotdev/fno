use super::*;

/// A refused lead escalation must not re-fire every tick: the handoff
/// persists `escalated` before the owner lookup and the send, so the
/// refusal journals once and the ladder waits. The owner resolution
/// refuses here (no team backs the node): one journal row, and the
/// episode stays escalated.
#[test]
fn a_refused_lead_escalation_marks_the_episode_escalated_instead_of_retrying_next_tick() {
    let base = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(base.path().to_path_buf());
    home.ensure_root().unwrap();
    let sid = "f90d1a55-0000-4000-8000-00000000d90a";
    let mut entry = RegistryEntry::default();
    entry.name = "t-quiet-help-flood".into();
    entry.harness = Some("claude".into());
    entry.short_id = "f90d1a55".into();
    entry.harness_session_id = Some(sid.into());
    entry.status = crate::AgentStatus::Exited;
    entry.node = Some("x-quiet-help-flood".into());
    // The recorded worktree is gone, so even a gate regression cannot
    // reach a real subprocess: restore refuses before any spawn, and
    // the handoff refuses at owner resolution.
    entry.cwd = base
        .path()
        .join("worktree-gone")
        .to_string_lossy()
        .into_owned();
    let mut registry = crate::state::Registry::default();
    registry.entries.push(entry);
    crate::registry_store::seed_raw(
        &home.registry_json(),
        serde_json::to_vec(&registry).unwrap(),
    );
    let graph = crate::gc_sweep::graph_path(&home);
    crate::graph_store::locked_mutate(
        &graph,
        crate::graph_store::MutateInput {
            entries: vec![json!({
                "id": "x-quiet-help-flood",
                "status": "in_progress",
                "priority": "p2",
                "created_at": "2026-11-10T19:00:00+00:00",
            })],
            canonical_path: None,
            base_version: crate::graph_store::base_version(&graph).unwrap(),
            plan_rungs: None,
        },
        crate::graph_store::DEFAULT_LOCK_TIMEOUT,
    )
    .unwrap();
    VENDOR_LISTING.with(|slot| {
        *slot.borrow_mut() = Some(crate::claude_roster::ClaudeAgentsSnapshot::known(vec![
            crate::claude_roster::ClaudeAgentRow::new("f90d1a55", Some("failed")),
        ]))
    });
    std::fs::create_dir_all(home.root().join("quiet-recovery")).unwrap();
    let now = chrono::Utc::now().timestamp();
    let seed = json!({
        "activity": now - 4000,
        "read_stage": 3,
        "pending": null,
        "escalated": false,
        "recovered": true,
        "recovery_reason": "worker stayed quiet after read-confirmed nudges",
    });
    std::fs::write(
        home.root()
            .join("quiet-recovery")
            .join(format!("{sid}.json")),
        seed.to_string(),
    )
    .unwrap();
    let result = run(&home);
    VENDOR_LISTING.with(|slot| *slot.borrow_mut() = None);
    result.unwrap();
    let episode = home
        .root()
        .join("quiet-recovery")
        .join(format!("{sid}.json"));
    let events = std::fs::read_to_string(home.events_jsonl()).unwrap_or_default();
    assert!(
        events.contains("quiet_worker_error"),
        "the refused escalation journals: {events}"
    );
    assert!(
        events.contains("no live team owner resolved"),
        "the refusal names the miss: {events}"
    );
    let persisted: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&episode).unwrap()).unwrap();
    assert_eq!(
        persisted["escalated"], true,
        "the escalation survives the refusal, so the next tick waits: {persisted}"
    );
    let error_rows = events
        .lines()
        .filter(|l| l.contains("quiet_worker_error"))
        .count();
    assert_eq!(
        error_rows, 1,
        "one journal row, not a per-tick flood: {events}"
    );
}
