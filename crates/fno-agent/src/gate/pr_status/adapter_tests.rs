use super::*;

#[test]
fn pr_number_rejects_ambiguous_selectors() {
    let args: Vec<String> = ["pr", "view", "7"].iter().map(|s| s.to_string()).collect();
    assert_eq!(pr_number(&args, None).unwrap_or(0), 7);
    let ambiguous: Vec<String> = ["pr", "view", "7", "8"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert!(pr_number(&ambiguous, None).is_err());
    let flagged: Vec<String> = ["pr", "view", "--json", "reviews", "7"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(pr_number(&flagged, None).unwrap_or(0), 7);
}

#[test]
fn execute_refuses_without_a_real_gh() {
    // With FNO_REAL_GH unset and no gh on PATH (the test PATH has none),
    // execute answers the 127 the Python leg answered.
    let saved = std::env::var_os("PATH");
    let saved_state = std::env::var_os("FNO_STATE_DIR");
    let empty_state = tempfile::tempdir().unwrap();
    // The resolver also reads `gh.pre-fno` under the state root's proxy dir.
    std::env::set_var("FNO_STATE_DIR", empty_state.path());
    std::env::set_var("PATH", "/nonexistent-gh-path");
    std::env::remove_var("FNO_REAL_GH");
    let out = execute(
        "discretionary",
        &["api".to_string(), "graphql".to_string()],
        None,
        None,
    );
    if saved.is_some() {
        std::env::set_var("PATH", saved.unwrap());
    }
    match saved_state {
        Some(v) => std::env::set_var("FNO_STATE_DIR", v),
        None => std::env::remove_var("FNO_STATE_DIR"),
    }
    assert_eq!(out.returncode, 127);
    assert!(out.stderr.contains("gh not found"));
}
