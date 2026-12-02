use super::*;
use serde_json::json;

fn epic(id: &str) -> Value {
    json!({"id": id, "slug": id, "title": "the full epic", "type": "epic",
               "status": "in_progress", "priority": "p1", "domain": "code"})
}

fn child(id: &str, parent: &str) -> Value {
    json!({"id": id, "slug": id, "title": id, "type": "feature",
               "status": "idea", "priority": "p2", "domain": "code", "parent": parent})
}

fn full_epic_rows() -> Vec<Value> {
    let mut rows = vec![epic("e-1")];
    for i in 1..=15 {
        rows.push(child(&format!("c-{i:02}"), "e-1"));
    }
    rows
}

#[test]
fn a_sixteenth_open_child_is_refused_and_names_the_cap() {
    // AC1-HP, first half: the message names the epic, both counts, the
    // config key and the new-epic command.
    let pre = full_epic_rows();
    let mut post = pre.clone();
    post.push(child("c-16", "e-1"));
    let error = enforce(&pre, &post, Some(15)).unwrap_err();
    assert!(error.contains("epic cap: refusing to add"), "{error}");
    assert!(error.contains("'c-16'"), "{error}");
    assert!(error.contains("'e-1'"), "{error}");
    assert!(error.contains("16 open children"), "{error}");
    assert!(error.contains("the cap is 15"), "{error}");
    assert!(error.contains("backlog.epic_max_open_children"), "{error}");
    assert!(error.contains("--type epic"), "{error}");
}

#[test]
fn configured_cap_reads_only_positive_integers() {
    // AC3-EDGE, last line: missing file, 0, -1 and "15" all read as None.
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    crate::graph_store::seed_rows(&graph, &[]).unwrap();
    assert_eq!(
        configured_cap(&graph),
        None,
        "no config.toml beside the graph"
    );
    for body in [
        "[backlog]\nepic_max_open_children = 0\n",
        "[backlog]\nepic_max_open_children = -1\n",
        "[backlog]\nepic_max_open_children = \"15\"\n",
        "[backlog]\nstaleness_days = 15\n",
    ] {
        std::fs::write(dir.path().join("config.toml"), body).unwrap();
        assert_eq!(configured_cap(&graph), None, "body: {body}");
    }
    std::fs::write(
        dir.path().join("config.toml"),
        "[backlog]\nepic_max_open_children = 15\n",
    )
    .unwrap();
    assert_eq!(configured_cap(&graph), Some(15));
}
