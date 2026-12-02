use super::*;
use serde_json::json;

#[test]
fn a_multi_scope_team_of_epics_compiles_as_the_union() {
    // The Python twin (lead/scope.py) rules a rung-2 SET of epics: the
    // board sees the nodes under EVERY member, not just the first. This
    // twin refused any multi-scope that was not all projects, so a set
    // team never resolved its board.
    let entries = vec![
        json!({"id": "e-1", "type": "epic", "status": "ready", "priority": "p1"}),
        json!({"id": "e-1a", "parent": "e-1", "status": "ready", "priority": "p1"}),
        json!({"id": "e-2", "type": "epic", "status": "ready", "priority": "p1"}),
        json!({"id": "e-2a", "parent": "e-2", "status": "ready", "priority": "p1"}),
        json!({"id": "x-outs", "status": "ready", "priority": "p1"}),
    ];
    let projects = Ok(HashMap::new());
    let ids = compile_scope_ids("e-2,e-1", &entries, &projects).unwrap();
    for expected in ["e-1", "e-1a", "e-2", "e-2a"] {
        assert!(ids.contains(expected), "missing {expected}: {ids:?}");
    }
    assert!(!ids.contains("x-outs"));
}

#[test]
fn a_mixed_project_and_epic_multi_scope_is_refused() {
    let entries = vec![json!({"id": "e-1", "type": "epic", "status": "ready", "priority": "p1"})];
    let mut map = HashMap::new();
    map.insert("alpha".to_string(), "alpha".to_string());
    let err = compile_scope_ids("alpha,e-1", &entries, &Ok(map)).unwrap_err();
    assert!(err.contains("never both at once"), "{err}");
}

#[test]
fn an_unreadable_project_map_is_named_in_a_refusal_not_hidden() {
    let entries = vec![json!({"id": "x-epic", "type": "epic", "status": "ready"})];
    let map_error = crate::org_board::scope::map_from_work(None).unwrap_err();
    for teaches in ["work.workspaces", "~/.fno/config.toml", "projects", "path"] {
        assert!(map_error.contains(teaches), "{teaches}: {map_error}");
    }
    let projects = Err(map_error.clone());
    let missing = compile_scope_ids("fno", &entries, &projects).unwrap_err();
    assert!(
        missing.contains("neither a configured project nor a backlog node")
            && missing.contains(&map_error),
        "{missing}"
    );
    let empty = compile_scope_ids("fno", &[], &projects).unwrap_err();
    assert!(
        empty.contains("returned 0 nodes") && empty.contains("unknown, not absent"),
        "{empty}"
    );
}
