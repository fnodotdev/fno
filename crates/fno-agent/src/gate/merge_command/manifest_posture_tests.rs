use super::manifest_posture;

/// The session whose run stamped the manifest with `--no-merge`. The run
/// has ended, and `harness_session_id` is the line it left behind.
const STAMPING_SESSION: &str = "aaaa1111-2222-3333-4444-555566667777";
const ANOTHER_SESSION: &str = "bbbb2222-3333-4444-5555-666677778888";

#[test]
fn a_manifest_hands_its_posture_only_to_the_callers_it_binds() {
    // A `flag-no-merge` stamp: (manifest session, caller sessions) and
    // the posture handed to that caller.
    let rows: [(Option<&str>, &[&str], (Option<bool>, &str)); 4] = [
        // Another session's `--no-merge` is that session's brief.
        (Some(STAMPING_SESSION), &[ANOTHER_SESSION], (None, "")),
        // A person at a terminal carries no session id.
        (Some(STAMPING_SESSION), &[], (None, "")),
        // The session that wrote the stamp keeps its own refusal.
        (
            Some(STAMPING_SESSION),
            &[STAMPING_SESSION],
            (Some(false), "flag-no-merge"),
        ),
        // An unattributed refusal binds every caller.
        (None, &[ANOTHER_SESSION], (Some(false), "flag-no-merge")),
    ];
    for (manifest_session, callers, (approved, source)) in rows {
        let callers: Vec<String> = callers.iter().map(|s| s.to_string()).collect();
        assert_eq!(
            manifest_posture("false", "flag-no-merge", manifest_session, &callers),
            (approved, source.to_string()),
            "stamp from {manifest_session:?}, caller {callers:?}"
        );
    }

    // A permit reaches the owner for every caller.
    assert_eq!(
        manifest_posture(
            "true",
            "config",
            Some(STAMPING_SESSION),
            &[ANOTHER_SESSION.to_string()]
        ),
        (Some(true), "config".to_string())
    );
    // No manifest, or one that predates the field: live config decides.
    assert_eq!(
        manifest_posture("", "", None, &[ANOTHER_SESSION.to_string()]),
        (None, String::new())
    );
}
