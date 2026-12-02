use super::*;

/// A refused escalation must not re-fire every tick: `escalate_handoff`
/// persists `escalated` before the owner lookup and the send, so a refused
/// delivery journals once (the caller's error arm) and the next tick's
/// ladder reads Wait instead of Help.
#[test]
fn a_refused_lead_escalation_marks_the_episode_escalated_instead_of_retrying_next_tick() {
    let base = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(base.path().to_path_buf());
    home.ensure_root().unwrap();
    let sid = "f90d1a55-0000-0000-0000-00000000d90a";
    let dir = home.root().join("quiet-recovery");
    std::fs::create_dir_all(&dir).unwrap();
    let state_path = dir.join(format!("{sid}.json"));
    let seed = json!({
        "activity": 0,
        "read_stage": 3,
        "pending": null,
        "escalated": false,
        "recovered": true,
    });
    std::fs::write(&state_path, seed.to_string()).unwrap();
    let mut episode: Episode =
        serde_json::from_slice(&std::fs::read(&state_path).unwrap()).unwrap();
    let mut entry = RegistryEntry::default();
    entry.cwd = base
        .path()
        .join("worktree-gone")
        .to_string_lossy()
        .into_owned();
    let rows = vec![json!({
        "id": "x-quiet-help-flood",
        "status": "in_progress",
    })];
    let registry_json = home.registry_json();
    let mut owners = None;
    let reason = "worker stayed quiet after read-confirmed nudges";
    let error = escalate_handoff(
        &dir,
        &state_path,
        sid,
        &mut episode,
        &entry,
        &rows,
        &registry_json,
        &mut owners,
        "x-quiet-help-flood",
        reason,
    )
    .unwrap_err();
    assert!(
        matches!(error, HandoffError::OwnerMiss(_)),
        "the refusal is the owner resolution, not the send: {error:?}"
    );
    assert!(
        error.to_string().contains("no live team owner resolved"),
        "the refusal names the miss: {error}"
    );
    let persisted: Episode =
        serde_json::from_str(&std::fs::read_to_string(&state_path).unwrap()).unwrap();
    assert!(
        persisted.escalated,
        "the escalation survives the refusal, so the next tick waits"
    );
    let now = chrono::Utc::now().timestamp();
    let mut next = persisted;
    let decision = action(&mut next, &Tail::default(), now, false, true);
    assert!(
        matches!(decision, Action::Wait),
        "the next tick waits instead of re-deciding Help: {decision:?}"
    );
}
