use super::*;

/// An agent session whose `--from-name` names nobody durable (no registry
/// row, no known system arm, and not the session's own handle under any
/// spelling) falls back to that session's own id: stamping the orphan name
/// verbatim would address a reply nobody, including the session itself,
/// could ever drain back. Its own handle, under any accepted spelling, a
/// genuine registered system arm, and a daemon process with no own session
/// at all are each left exactly as `reply_session_for` always read them.
#[test]
fn unregistered_from_name_falls_back_to_own_session() {
    let own = "11111111-2222-3333-4444-555566667777".to_string();
    assert_eq!(
        reply_session_for_with(Some(own.clone()), Some("fno/scarlett")),
        Some(own.clone()),
        "an orphan name falls back to the session's own id"
    );
    assert_eq!(
        reply_session_for_with(Some(own.clone()), Some("11111111")),
        Some(own.clone()),
        "the session's own short handle is not an orphan"
    );
    assert_eq!(
        reply_session_for_with(Some(own.clone()), None),
        Some(own.clone()),
        "no --from-name at all is not an orphan"
    );
    assert_eq!(
        reply_session_for_with(Some(own), Some("fno/pr-nudge")),
        None,
        "a genuine system arm already has a home of its own"
    );
    assert_eq!(
        reply_session_for_with(None, Some("fno/scarlett")),
        None,
        "no own session means no fallback to stamp"
    );
    assert!(crate::system_sender::is_known_system_arm("fno/pr-nudge"));
    assert!(!crate::system_sender::is_known_system_arm("fno/scarlett"));
    assert!(crate::system_sender::is_system_sender("fno/scarlett"));
}
