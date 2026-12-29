use super::*;

fn temp_home() -> (tempfile::TempDir, AgentsHome) {
    let dir = tempfile::TempDir::new().unwrap();
    crate::paths::pin_test_claims_root(dir.path().join("claims-root").as_path());
    let home = AgentsHome::at(dir.path());
    std::fs::create_dir_all(home.root()).unwrap();
    (dir, home)
}

const SID: &str = "3228ccad-c078-4f2e-9a51-6d1f0a2b3c4d";

fn row_json(name: &str, sid: &str) -> String {
    serde_json::json!({
        "name": name, "cwd": "/repo", "status": "live", "harness": "claude",
        "harness_session_id": sid, "short_id": "3228ccad", "created_at": "t0",
        "node": "x-1", "model": "m-1", "route_settings_path": "/r/s.json",
        "spawned_by_session": "lead-1", "pid": 4242,
        "mux": { "session": "s", "pane_id": 7 },
        "role_level": 1, "role_scope": "x-epic", "role_grantor": "g",
        "git_grant": "push", "granted_writable_roots": ["/r"], "stray_key": 1
    })
    .to_string()
}

#[test]
fn a_carried_row_lands_whole_and_without_the_source_process() {
    let (_dir, home) = temp_home();
    assert_eq!(
        write_carried_row(&home, SID, &row_json("w1", SID)).unwrap(),
        "w1"
    );
    assert!(row_is_stored(&home, SID));
    let reg = crate::state::load_registry(&home.registry_json()).unwrap();
    let row = reg.entries.first().unwrap();
    assert_eq!(row.node.as_deref(), Some("x-1"));
    assert_eq!(row.model.as_deref(), Some("m-1"));
    assert_eq!(row.route_settings_path.as_deref(), Some("/r/s.json"));
    assert_eq!(row.spawned_by_session.as_deref(), Some("lead-1"));
    assert!(row.pid.is_none() && row.mux.is_none());
    assert!(row.role_level.is_none() && row.role_scope.is_none() && row.role_grantor.is_none());
    assert!(row.git_grant.is_none() && row.granted_writable_roots.is_empty());
    assert!(row.extra.is_empty());

    crate::state::update_registry(&home.registry_json(), |reg| {
        if let Some(row) = reg.entries.first_mut() {
            row.role_scope = Some("x-local".into());
        }
    })
    .unwrap();
    write_carried_row(&home, SID, &row_json("w1", SID)).unwrap();
    let reg = crate::state::load_registry(&home.registry_json()).unwrap();
    let row = reg.entries.first().unwrap();
    assert_eq!(row.role_scope.as_deref(), Some("x-local"));

    assert_eq!(
        write_carried_row(&home, SID, &row_json("w1", SID).replace("claude", "codex")),
        Err(CarryError::NotClaude("codex".into()))
    );
}

#[test]
fn a_taken_name_or_another_session_refuses() {
    let (_dir, home) = temp_home();
    write_carried_row(&home, SID, &row_json("w1", SID)).unwrap();
    assert_eq!(
        write_carried_row(&home, "other", &row_json("w1", "other")),
        Err(CarryError::NameTaken {
            name: "w1".into(),
            session: SID.into()
        })
    );
    assert_eq!(
        write_carried_row(&home, "other", &row_json("w2", SID)),
        Err(CarryError::OtherSession(SID.into()))
    );
    assert!(!row_is_stored(&home, "other"));
}
