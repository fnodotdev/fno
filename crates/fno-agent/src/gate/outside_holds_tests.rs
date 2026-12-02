use super::*;

#[test]
fn hold_matching_covers_matrix_names_and_refuses_a_real_check_beside_the_hold() {
    assert!(is_outside_hold("fno-sh-fresh"));
    assert!(is_outside_hold("channel (fno-sh-fresh)"));
    assert!(is_outside_hold("fno-sh-fresh-macos"));
    assert!(!is_outside_hold("cargo-test"));
    assert!(!is_outside_hold("fno-sh-served"));
    let held = vec!["channel (fno-sh-fresh)".to_string()];
    assert!(all_outside_holds(&held));
    assert!(!all_outside_holds(&[]));
    let mixed = vec![
        "channel (fno-sh-fresh)".to_string(),
        "cargo-test".to_string(),
    ];
    assert!(!all_outside_holds(&mixed));
}
