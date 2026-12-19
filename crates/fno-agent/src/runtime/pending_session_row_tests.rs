use super::*;
use crate::state::Registry;
use std::fs;

fn tmp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("fno-pending-row-{tag}-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn seed_row(path: &Path, name: &str, node: Option<&str>) {
    update_registry(path, |reg: &mut Registry| {
        reg.entries.push(crate::state::RegistryEntry {
            name: name.to_string(),
            harness: Some("claude".into()),
            node: node.map(|n| n.to_string()),
            effort: Some("xhigh".into()),
            // A parked row carries no session id yet; the pid leg is its
            // resolvable handle, exactly as a live spawn mints it.
            pid: Some(4_194_301),
            pid_start_time: Some(1_000),
            ..Default::default()
        });
    })
    .unwrap();
}

fn park_payload(registry: &Path, phase: &str) -> Value {
    json!({
        "action": "park", "name": "w1", "phase": phase, "merge_grant": null,
        "registry": registry.to_string_lossy(),
    })
}

fn open_payload(registry: &Path, graph: &Path, session_id: &str) -> Value {
    json!({
        "action": "open", "name": "w1", "session_id": session_id,
        "registry": registry.to_string_lossy(),
        "graph": graph.to_string_lossy(),
    })
}

#[test]
fn open_appends_one_row_clears_the_park_and_stays_idempotent() {
    let dir = tmp_dir("open");
    let registry = dir.join("registry.json");
    let graph = dir.join("graph.json");
    crate::graph_store::seed_rows(
        &graph,
        &[json!({"id": "x-defr", "title": "t", "status": "in_progress"})],
    )
    .unwrap();
    seed_row(&registry, "w1", Some("x-defr"));
    park(&park_payload(&registry, "execute")).unwrap();

    let answer = open(&open_payload(&registry, &graph, "sid-1")).unwrap();
    assert_eq!(answer["opened"], json!(true));
    assert_eq!(answer["cleared"], json!(true));

    let rows = crate::graph_store::read_rows(&graph).unwrap();
    let sessions = rows[0]["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["session_id"], json!("sid-1"));
    assert_eq!(sessions[0]["phase"], json!("execute"));
    assert_eq!(sessions[0]["effort"], json!("xhigh"));
    // The row carries the PARK instant as its start, not the open instant.
    assert!(sessions[0]["started_at"].is_string());
    let rows = crate::client_commands::load_registry_entries(&registry).unwrap();
    assert!(rows[0].get("pending_session_row").is_none());

    // A second observation adds no twin row.
    let answer = open(&open_payload(&registry, &graph, "sid-1")).unwrap();
    assert_eq!(answer["opened"], json!(false));
    let rows = crate::graph_store::read_rows(&graph).unwrap();
    assert_eq!(rows[0]["sessions"].as_array().unwrap().len(), 1);
    let _ = fs::remove_dir_all(&dir);
}
