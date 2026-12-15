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

#[test]
fn flag_mentioned_in_prose_arms_nothing() {
    // A spawn message where the flag sits inside a sentence.
    let prose =
        "/target Find where target init stamps flag-no-merge without an explicit --no-merge flag";
    assert!(!message_carries_no_merge(prose));
    assert_eq!(posture_action(prose, None), (EnvAction::Clear, None));
    // Flag positions still arm: leading run (with size/mode words) and trailing.
    assert!(message_carries_no_merge("/target L --no-merge x-1"));
    assert!(message_carries_no_merge("/target bg x-1 --no-merge"));
    assert!(message_carries_no_merge("/target add a feature --no-merge"));
    // inject still adds the flag to a prose message that merely mentions it.
    assert!(inject_no_merge(prose).starts_with("/target --no-merge Find"));
}
