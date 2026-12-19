use super::*;

#[test]
fn expand_tilde_expands_only_the_home_prefix() {
    std::env::set_var("HOME", "/Users/test");
    assert_eq!(
        expand_tilde("~/code/x"),
        PathBuf::from("/Users/test/code/x")
    );
    assert_eq!(expand_tilde("/abs/x"), PathBuf::from("/abs/x"));
    assert_eq!(expand_tilde("a~b"), PathBuf::from("a~b"));
}

#[test]
fn shape_refuses_malformed_sinks_and_bad_intervals() {
    // The refusal posture the front leaf's twin models: a malformed sink
    // entry or a present-but-sub-one interval skips the whole project,
    // so a config typo runs no fanout instead of a 1-second tick loop.
    let ok = json!({"status_sinks": [{"enabled": true}]});
    assert!(shape_ok(&ok));
    assert!(shape_ok(&json!({"status_sinks": []})));
    assert!(shape_ok(&json!({"status_fanout": {"interval_secs": 3}})));
    // A non-object sink entry refuses the project.
    assert!(!shape_ok(&json!({"status_sinks": ["sink"]})));
    // A non-boolean `enabled` refuses the project.
    assert!(!shape_ok(&json!({"status_sinks": [{"enabled": "yes"}]})));
    // A present interval below one refuses the project.
    assert!(!shape_ok(&json!({"status_fanout": {"interval_secs": 0}})));
    // A non-object status_fanout reads as absent, the twin's posture.
    assert!(shape_ok(&json!({"status_fanout": "soon"})));
}

#[test]
fn collect_reads_multi_workspace_then_flat() {
    let work: serde_json::Map<String, Value> = serde_json::from_value(json!({
        "workspaces": {"main": {"projects": [
            {"name": "a", "path": "/a"}, {"name": "bad"}, {"path": "/no-name"}
        ]}},
        "projects": {"flat-proj": {"path": "/flat"}}
    }))
    .unwrap();
    let mut out = Vec::new();
    collect_work_block(&work, &mut out);
    assert_eq!(
        out.len(),
        2,
        "multi-workspace entries only from the list shape"
    );
    assert_eq!(out[0].0, "a");
    let flat: serde_json::Map<String, Value> = serde_json::from_value(json!({
        "projects": {"flat-proj": {"path": "/flat"}}
    }))
    .unwrap();
    let mut flat_out = Vec::new();
    collect_work_block(&flat, &mut flat_out);
    assert_eq!(flat_out.len(), 1);
    assert_eq!(flat_out[0].0, "flat-proj");
}
