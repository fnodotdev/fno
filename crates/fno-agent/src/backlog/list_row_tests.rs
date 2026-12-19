use super::*;
use serde_json::json;

#[test]
fn model_cell_names_its_basis() {
    let requested = json!({"model": "glm-5.3-flash[1m]", "model_basis": "requested",
            "observed_model": {"kind": "no-transcript"}});
    assert_eq!(model_cell(&requested), "glm-5.3-flash[1m] (requested)");
    let observed = json!({"model": "opus", "model_basis": "requested",
            "observed_model": {"kind": "observed", "model": "glm-5.3-flash"}});
    assert_eq!(model_cell(&observed), "glm-5.3-flash (observed)");
    let substituted = json!({"requested_model": "glm-5.3-flash[1m]",
            "model_substituted": {"requested": "glm", "observed": "claude"},
            "observed_model": {"kind": "observed", "model": "claude-opus-5"}});
    assert_eq!(
        model_cell(&substituted),
        "claude-opus-5 (observed; requested glm-5.3-flash[1m])"
    );
    let request_only = json!({"requested_model": "gpt-5.6-luna", "observed_model": null});
    assert_eq!(model_cell(&request_only), "gpt-5.6-luna (requested)");
    let nothing = json!({"model": null, "requested_model": null,
            "observed_model": {"kind": "no-model-yet"}});
    assert_eq!(model_cell(&nothing), "- (unrequested)");
}

#[test]
fn pr_pair_words_every_absence() {
    let map: HashMap<String, Option<i64>> =
        [("x-1".to_string(), Some(2136)), ("x-2".to_string(), None)].into();
    assert_eq!(pr_pair(Some("x-1"), Some(&map)), (Some(2136), "node"));
    assert_eq!(pr_pair(Some("x-2"), Some(&map)), (None, "no-pr"));
    assert_eq!(pr_pair(Some("x-9"), Some(&map)), (None, "no-pr"));
    assert_eq!(pr_pair(None, Some(&map)), (None, "no-node"));
    assert_eq!(pr_pair(Some("x-1"), None), (None, "graph-unreadable"));
    assert_eq!(pr_cell(&json!({"pr": 2136, "pr_basis": "node"})), "#2136");
    assert_eq!(
        pr_cell(&json!({"pr": null, "pr_basis": "no-node"})),
        "- (no-node)"
    );
    assert_eq!(pr_cell(&json!({"pr": null, "pr_basis": "no-pr"})), "none");
    assert_eq!(
        pr_cell(&json!({"pr": null, "pr_basis": "graph-unreadable"})),
        "? (graph-unreadable)"
    );
}
