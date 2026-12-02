use super::*;

#[test]
fn the_wrapper_unset_carries_the_terminal_host_keys() {
    let (unset, _) = mesh_env_pairs("w", "claude", None, &[], &[]);
    for key in crate::claims::TERMINAL_HOST_ENV_KEYS {
        assert!(
            unset.windows(2).any(|w| w[0] == "-u" && w[1] == key),
            "-u {key} must ride every pane wrapper, got {unset:?}"
        );
    }
}

#[test]
fn a_clear_marker_rides_the_unset_list_not_a_pair() {
    let overlay = vec![("CLAUDE_CONFIG_DIR".to_string(), String::new())];
    let (unset, pairs) = mesh_env_pairs("w", "claude", None, &[], &overlay);
    assert!(
        unset.windows(2).any(|w| w == ["-u", "CLAUDE_CONFIG_DIR"]),
        "the clear marker must unset, got {unset:?}"
    );
    assert!(
        !pairs.iter().any(|p| p.starts_with("CLAUDE_CONFIG_DIR=")),
        "an empty value must never become KEY=, got {pairs:?}"
    );
    // The admit arm: a valued overlay pair still rides as an assignment.
    let overlay = vec![("CLAUDE_CONFIG_DIR".to_string(), "/tmp/own".to_string())];
    let (unset, pairs) = mesh_env_pairs("w", "claude", None, &[], &overlay);
    assert!(
        !unset.windows(2).any(|w| w == ["-u", "CLAUDE_CONFIG_DIR"]),
        "a valued pair must not unset, got {unset:?}"
    );
    assert!(pairs.contains(&"CLAUDE_CONFIG_DIR=/tmp/own".to_string()));
}
