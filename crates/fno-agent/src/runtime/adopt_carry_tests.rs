use super::*;

fn teamed_entry(session: &str) -> RegistryEntry {
    let mut e = RegistryEntry::default();
    e.name = "lead".into();
    e.harness = Some("codex".into());
    e.harness_session_id = Some(session.into());
    e.role_level = Some(2);
    e.role_scope = Some("x-a,x-b".into());
    e.role_grantor = Some("vellum".into());
    e
}

/// An upsert over a teamed row keeps the team: the merge preserves the
/// same class of fact it already preserves for pid, status and node.
#[test]
fn upsert_synthesized_row_carries_team_forward() {
    let dir = tempfile::TempDir::new().unwrap();
    let reg = dir.path().join("registry.json");
    let teamed = teamed_entry("thread-team");
    crate::client_commands::upsert_synthesized_row(&reg, teamed).unwrap();

    let mut replacement = RegistryEntry::default();
    replacement.name = "lead".into();
    replacement.harness = Some("codex".into());
    replacement.harness_session_id = Some("thread-team".into());
    replacement.created_at = "t2".into();
    crate::client_commands::upsert_synthesized_row(&reg, replacement).unwrap();

    let loaded = crate::state::load_registry(&reg).unwrap();
    let row = loaded
        .entries
        .iter()
        .find(|r| r.harness_session_id.as_deref() == Some("thread-team"))
        .expect("row survives");
    assert_eq!(row.role_level, Some(2));
    assert_eq!(row.role_scope.as_deref(), Some("x-a,x-b"));
    assert_eq!(row.role_grantor.as_deref(), Some("vellum"));
}

/// An upsert over a first-turn-bound row keeps the basis beside the node
/// it explains: a refresh must never downgrade the bind to claimed work.
#[test]
fn upsert_synthesized_row_carries_the_node_basis_forward() {
    let dir = tempfile::TempDir::new().unwrap();
    let reg = dir.path().join("registry.json");
    let mut bound = RegistryEntry::default();
    bound.name = "bound".into();
    bound.harness = Some("claude".into());
    bound.harness_session_id = Some("claude-basis".into());
    bound.node = Some("x-bbbb".into());
    bound.node_basis = Some("first-turn".into());
    crate::client_commands::upsert_synthesized_row(&reg, bound).unwrap();

    let mut replacement = RegistryEntry::default();
    replacement.name = "bound".into();
    replacement.harness = Some("claude".into());
    replacement.harness_session_id = Some("claude-basis".into());
    replacement.created_at = "t2".into();
    crate::client_commands::upsert_synthesized_row(&reg, replacement).unwrap();

    let loaded = crate::state::load_registry(&reg).unwrap();
    let row = loaded
        .entries
        .iter()
        .find(|r| r.harness_session_id.as_deref() == Some("claude-basis"))
        .expect("row survives");
    assert_eq!(row.node.as_deref(), Some("x-bbbb"));
    assert_eq!(row.node_basis.as_deref(), Some("first-turn"));
}
