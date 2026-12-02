use super::*;

/// The fail-closed default a golden cannot show: a status the resolver
/// does not know blocks, because the allowlist is the enumerated half.
#[test]
fn unknown_status_blocks_autonomy() {
    assert!(blocks_autonomy("needs-human-eyes"));
    assert!(blocks_autonomy("retired-lane"));
    assert!(!blocks_autonomy("satisfiable"));
    assert!(!blocks_autonomy("unverifiable"));
    assert!(blocks_autonomy("unavailable"));
    assert!(blocks_autonomy("needs-operator"));
}
