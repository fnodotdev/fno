use super::*;

/// Only a definite "no" clears a read. A failed one holds a takeover but is
/// no evidence for the write guard, and a transcript inside the window is.
#[test]
fn only_a_definite_no_clears_a_read() {
    let session = "0b5e1c1e-0000-4000-8000-000000000001";
    let known = ClaudeAgentsSnapshot::known(Vec::new());
    let failed = ClaudeAgentsSnapshot::unknown("claude is not on PATH");
    let live = |r: &Option<Reading>| matches!(r, Some(Reading::Live(_)));
    for (read, clear, positive) in [
        (claude_listing(session, &known), true, false),
        (claude_listing(session, &failed), false, false),
        (codex_thread(Ok(false)), true, false),
        (codex_thread(Ok(true)), false, true),
        (codex_thread(Err("io-error")), false, false),
        (process(session, "gemini"), false, false),
        (quiet(Some(QUIET_S)), true, false),
        (quiet(Some(QUIET_S - 1.0)), false, true),
        (quiet(None), false, false),
    ] {
        assert_eq!(read.is_none(), clear, "{read:?}");
        assert_eq!(live(&read), positive, "{read:?}");
    }
}

/// The manifest's harness session is the owner; a manifest that names none,
/// or no manifest, has no owner.
#[test]
fn a_manifest_names_its_owner_or_none() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join("target-state.md");
    assert!(manifest_owner(&manifest, "x-1").is_none());
    std::fs::write(&manifest, "harness: codex\nharness_session_id: null\n").unwrap();
    assert!(manifest_owner(&manifest, "x-1").is_none());
    std::fs::write(&manifest, "harness: codex\nharness_session_id: \"s-1\"\n").unwrap();
    let (session, record) = manifest_owner(&manifest, "x-1").expect("owner");
    assert_eq!(session, "s-1");
    assert_eq!(record.holder, "target-session:s-1");
    assert_eq!(record.harness.as_deref(), Some("codex"));
    assert_eq!(record.key, "node:x-1");
}
