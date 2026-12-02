use super::*;
use crate::state::RegistryEntry;

fn registry_entry(name: &str, node: &str, harness: &str, model: &str) -> RegistryEntry {
    RegistryEntry {
        name: name.to_string(),
        node: Some(node.to_string()),
        harness: Some(harness.to_string()),
        model: Some(model.to_string()),
        ..Default::default()
    }
}

/// The seated cell reads the live worker's observed seat: the registry
/// row carries the dispatch default the spawn stamped, which is exactly
/// the value the column must not pass off as what the harness serves
/// (observed 2026-10-24: the lead read `zai/...` for a worker the
/// harness was serving on claude).
#[test]
fn a_live_row_names_the_observed_model_over_the_registry_row() {
    let reg = Registry {
        entries: vec![registry_entry("t-x-1-a", "x-1", "zai", "glm-4.6-route")],
        ..Default::default()
    };
    let org = json!([{"id": "x-1", "worker": "t-x-1-a", "session": "sess-1", "status": "live"}]);
    let graph = json!([{"id": "x-1", "title": "the node", "difficulty": "M"}]);
    let live = json!([{"node": "x-1", "harness": "claude", "model": "glm-5.3-flash"}]);
    let rows = lineup_rows(
        org.as_array().unwrap(),
        &[],
        graph.as_array().unwrap(),
        Some(&reg),
        live.as_array().unwrap(),
        |_, _| None,
    );
    assert_eq!(rows[0]["model"], json!("claude/glm-5.3-flash"), "{rows:?}");
}
