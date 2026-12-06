use super::*;

#[test]
fn env_action_matrix() {
    // Flag arms.
    assert_eq!(
        posture_action("/target --no-merge x-1", None),
        (EnvAction::Arm, None)
    );
    // Bare token: ambiguous, neither arms nor clears (round 11).
    assert_eq!(
        posture_action("/target no-merge x-1", Some("1")),
        (EnvAction::Hold, None)
    );
    // Family, no token: clears loudly when a carrier was inherited.
    let (action, note) = posture_action("/target x-1", Some("1"));
    assert_eq!(action, EnvAction::Clear);
    assert!(note.unwrap().contains("inherited TARGET_NO_MERGE cleared"));
    // ... and silently when none was.
    assert_eq!(
        posture_action("/target x-1", None),
        (EnvAction::Clear, None)
    );
    // Prose clears NOTHING, even over an inherited carrier.
    assert_eq!(
        posture_action("fix the bug", Some("1")),
        (EnvAction::Hold, None)
    );
}

#[test]
fn prose_after_a_double_dash_arms_nothing() {
    // The respawn prompt shape that stamped flag-no-merge by accident: the
    // lead ruling after `--` mentions the flag and the bare token.
    let prompt = "/fno:target x-73ab -- lead ruling: no local cargo test; do not pass --no-merge, say no-merge";
    assert!(!message_carries_no_merge(prompt));
    assert_eq!(posture_action(prompt, None), (EnvAction::Clear, None));
    assert_eq!(normalize_legacy_no_merge(prompt), prompt);
    // A flag before the separator still arms.
    assert!(message_carries_no_merge(
        "/fno:target x-1 --no-merge -- notes"
    ));
    assert!(message_carries_no_merge(
        "/fno:target --no-merge x-1 -- notes"
    ));
}
