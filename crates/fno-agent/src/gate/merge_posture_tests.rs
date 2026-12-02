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
