use super::*;

fn routed(args: &[&str]) -> Result<&'static str, String> {
    let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    match resolve_head(&owned) {
        Ok(r) => Ok(r.legacy),
        Err(e) => Err(e),
    }
}

#[test]
fn grouped_spellings_resolve_through_the_catalog() {
    assert_eq!(routed(&["add", "node", "t"]), Ok("add"));
    assert_eq!(routed(&["get", "node", "x-abc"]), Ok("get"));
    assert_eq!(routed(&["note", "state", "x"]), Ok("note"));
    assert_eq!(routed(&["update", "rank", "x"]), Ok("rank"));
}

#[test]
fn an_unknown_command_keeps_its_name_for_the_tombstone_arm() {
    let owned: Vec<String> = ["frobnicate", "x-abc"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let r = resolve_head(&owned).unwrap();
    assert_eq!(r.legacy, "frobnicate");
    assert_eq!(r.tail, &["x-abc".to_string()]);
}

#[test]
fn tracker_backend_flag_lands_in_env_and_strips_from_argv() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::env::remove_var("FNO_TRACKER_BACKEND");
    let owned: Vec<String> = ["get", "x-abc", "--tracker-backend", "github"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let stripped = apply_tracker_backend_flag(&owned);
    assert_eq!(stripped, vec!["get", "x-abc"]);
    assert_eq!(
        std::env::var("FNO_TRACKER_BACKEND").as_deref(),
        Ok("github")
    );
    // graph lands in the env tier too, so it pins the built-in store
    // over an inherited env value or a config key.
    let owned: Vec<String> = ["--tracker-backend", "graph", "get", "x-abc"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let stripped = apply_tracker_backend_flag(&owned);
    assert_eq!(stripped, vec!["get", "x-abc"]);
    assert_eq!(std::env::var("FNO_TRACKER_BACKEND").as_deref(), Ok("graph"));
    std::env::remove_var("FNO_TRACKER_BACKEND");
}
