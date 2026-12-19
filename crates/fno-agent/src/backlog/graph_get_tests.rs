use super::*;

#[test]
fn the_default_graph_follows_the_state_dir_and_ignores_fno_home() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prior_state = std::env::var_os("FNO_STATE_DIR");
    let prior_home = std::env::var_os("FNO_HOME");
    std::env::set_var("FNO_STATE_DIR", "/pinned-state");
    std::env::set_var("FNO_HOME", "/pinned-home");

    assert_eq!(default_graph_path(), crate::backlog::settings::graph_path());
    assert!(default_graph_path().starts_with("/pinned-state"));

    match prior_state {
        Some(v) => std::env::set_var("FNO_STATE_DIR", v),
        None => std::env::remove_var("FNO_STATE_DIR"),
    }
    match prior_home {
        Some(v) => std::env::set_var("FNO_HOME", v),
        None => std::env::remove_var("FNO_HOME"),
    }
}

fn write_graph(entries: &[Value]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("graph.json");
    crate::graph_store::seed_rows(&path, entries).expect("seed graph.db");
    dir
}

fn node(id: &str, slug: &str) -> Value {
    serde_json::json!({"id": id, "slug": slug, "status": "ready"})
}

#[test]
fn an_external_backend_refuses_the_default_store_but_not_an_explicit_one() {
    // The shared env lock, not a private one: lead_verdict_inputs' tests
    // read FNO_TRACKER_BACKEND under `claims::test_env_lock`, and two
    // locks would let this flip land mid-read there.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::env::set_var("FNO_TRACKER_BACKEND", "github");
    let refused = run_graph_get(&["x-aaaa".to_string()]);
    let dir = write_graph(&[node("x-aaaa", "fewer-gated")]);
    let graph = dir.path().join("graph.json").display().to_string();
    let overridden = run_graph_get(&["x-aaaa".to_string(), "--graph".to_string(), graph]);
    std::env::remove_var("FNO_TRACKER_BACKEND");
    assert_eq!(refused, 1);
    assert_eq!(overridden, 0);
}
