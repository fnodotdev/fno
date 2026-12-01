use super::*;
use serde_json::Value;

#[tokio::test]
async fn a_sweep_stop_journals_agent_stopped_with_the_session() {
    let home = crate::daemon::tests::keeper_sweep::keeper_sweep_home("sweepstop");
    assert_ne!(home.root().parent().unwrap(), std::path::Path::new("/tmp"));
    let mut row = crate::state::RegistryEntry::default();
    row.name = "t-swept".into();
    row.harness = Some("claude".into());
    row.harness_session_id = Some("d55e1111-1111-2222-3333-444444444444".into());
    row.created_at = "2020-01-01T00:00:00Z".into();
    state::update_registry(&home.registry_json(), |registry| registry.entries.push(row)).unwrap();

    record_sweep_stop(&home, "d55e1111-1111-2222-3333-444444444444", "pane-closed").await;

    let evidence =
        crate::watch_expiry::read_evidence(&home, chrono::Utc::now().timestamp_millis()).unwrap();
    let stopped: Vec<_> = evidence
        .iter()
        .filter(|e| e.kind == "agent_stopped")
        .map(|e| {
            (
                e.data.get("name").and_then(Value::as_str),
                e.data.get("session_id").and_then(Value::as_str),
                e.data.get("reason").and_then(Value::as_str),
            )
        })
        .collect();
    assert_eq!(
        stopped,
        vec![(
            Some("t-swept"),
            Some("d55e1111-1111-2222-3333-444444444444"),
            Some("terminal-sweep")
        )],
        "the sweep stop is journaled where the skip arm reads"
    );
    let registry = state::load_registry(&home.registry_json()).unwrap();
    assert_eq!(
        registry.entries[0].stop.as_ref().map(|s| s.by.as_str()),
        Some("terminal-sweep"),
        "the row carries its stop record"
    );
    std::fs::remove_dir_all(home.root().parent().unwrap()).ok();
}
