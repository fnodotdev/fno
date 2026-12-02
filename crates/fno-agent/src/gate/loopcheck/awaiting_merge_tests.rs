use super::*;

/// AC1-EDGE: a PR-unique failing check (its own breakage) blocks the terminal.
#[test]
fn subset_rule_pr_unique_red_blocks() {
    let pr = vec![
        "cargo test + schema parity".to_string(),
        "fmt gate".to_string(), // the session's own breakage
    ];
    let main = vec!["cargo test + schema parity".to_string()];
    assert!(!is_pre_existing_main_red(&pr, &main));
}

#[test]
fn subset_rule_empty_pr_failing_never_eligible() {
    // Empty PR-failing is the DonePRGreen path, not this one.
    assert!(!is_pre_existing_main_red(&[], &["x".to_string()]));
    // Non-empty PR vs green main (empty) -> hold.
    assert!(!is_pre_existing_main_red(&["x".to_string()], &[]));
}
