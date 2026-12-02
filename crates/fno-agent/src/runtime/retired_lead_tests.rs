use super::*;
use crate::AgentStatus;

fn held(name: &str, session: &str, scope: Option<&str>) -> RegistryEntry {
    RegistryEntry {
        name: name.to_string(),
        harness: Some("claude".to_string()),
        harness_session_id: Some(session.to_string()),
        role_scope: scope.map(str::to_string),
        status: AgentStatus::Live,
        ..Default::default()
    }
}

#[test]
fn a_marked_lead_is_left_out_by_name_and_a_successor_keeps_the_scope() {
    let retired = HashMap::from([("s-old".to_string(), "stop".to_string())]);
    let (kept, named) = split_rows(
        vec![
            held("old", "s-old", Some("fno")),
            held("new", "s-new", Some("fno")),
        ],
        &retired,
    );
    assert_eq!(named, vec!["fno: retired lead old (by stop)".to_string()]);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].name, "new");
}

#[test]
fn a_wake_is_refused_only_for_a_marked_session_with_no_live_row() {
    let td = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(td.path());
    crate::registry_store::seed_raw(
        home.registry_json(),
        json!({
            "schema_version": crate::state::REGISTRY_SCHEMA_VERSION,
            "agents": [
                {"name": "gone", "cwd": "/tmp", "created_at": "2026-10-01T00:00:00Z",
                 "status": "exited", "harness": "claude", "harness_session_id": "s-gone"},
                {"name": "live", "cwd": "/tmp", "created_at": "2026-10-01T00:00:00Z",
                 "status": "live", "harness": "claude", "harness_session_id": "s-live"},
            ],
        })
        .to_string(),
    );
    assert!(!refuses_wake_in(&home, "s-gone"), "no marker, no refusal");
    write(&home, "s-gone", "fno", "stop");
    write(&home, "s-live", "fno", "org-done");
    write(&home, "s-no-row", "fno", "stop");
    assert!(refuses_wake_in(&home, "s-gone"));
    assert!(refuses_wake_in(&home, "s-no-row"));
    assert!(
        !refuses_wake_in(&home, "s-live"),
        "a running session keeps its wakes"
    );
}

#[test]
fn write_read_clear_round_trip_and_a_path_id_is_refused() {
    let td = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(td.path());
    write(&home, "s-1", "fno", "stop");
    write(&home, "../escape", "fno", "stop");
    let all = read_all(&home);
    assert_eq!(all.get("s-1").map(String::as_str), Some("stop"));
    assert_eq!(all.len(), 1);
    assert!(!td.path().join("escape.json").exists());
    clear(&home, "s-1");
    assert!(read_all(&home).is_empty());
}
