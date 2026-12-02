use super::*;

fn row(harness: &str, substrate: Option<&str>, mux: Option<crate::state::MuxRef>) -> RegistryEntry {
    RegistryEntry {
        name: "w".into(),
        harness: Some(harness.into()),
        substrate: substrate.map(str::to_string),
        mux,
        ..Default::default()
    }
}

#[test]
fn stop_precedes_removal_names_only_the_claude_background_thread() {
    // AC1-HP: the claude background thread is the one yes.
    assert!(stop_precedes_removal(&row("claude", Some("thread"), None)));
    assert!(!stop_precedes_removal(&row("codex", Some("thread"), None)));
    assert!(!stop_precedes_removal(&row(
        "codex",
        Some("pane"),
        Some(crate::state::MuxRef {
            session: "main".into(),
            pane_id: 1,
        })
    )));
    assert!(!stop_precedes_removal(&row("claude", Some("pane"), None)));
    assert!(!stop_precedes_removal(&row(
        "claude",
        Some("headless"),
        None
    )));
    // A cloud row lives on claude.ai; the local roster has nothing to stop.
    assert!(!stop_precedes_removal(&row("claude", Some("cloud"), None)));
}

#[test]
fn mux_member_unreadable_store_is_failed_and_a_missing_one_is_not_a_failure() {
    // AC1-EDGE: an unread store is not a measured absence. The missing
    // store half is `read_mux_members`'s own contract; here the read
    // fails and the row holds.
    let e = row("claude", None, None);
    let outcome = mux_member_outcome_for_row(
        &e,
        Err("squads.json unreadable: permission denied".into()),
        &|_| Ok(1),
    );
    assert!(matches!(outcome, CascadeOutcome::Failed(_)));
}

/// A counting claude_rm seam with the row's id.
fn x1530_cascade(
    e: &RegistryEntry,
    snapshot: crate::claude_roster::ClaudeAgentsSnapshot,
) -> (CascadeOutcome, usize) {
    let calls = std::cell::Cell::new(0usize);
    let outcome = cascade_harness_session_result_with(
        e,
        Some(&snapshot),
        &|| crate::claude_roster::ClaudeAgentsSnapshot::known(Vec::new()),
        &|short_id| {
            calls.set(calls.get() + 1);
            let _ = short_id;
            Ok(())
        },
    );
    (outcome, calls.get())
}

/// AC8-ERR: an unreadable roster snapshot proves nothing, and for a
/// pane row that still means no claude rm: the pane leg is skipped on
/// every snapshot answer.
#[test]
fn x1530_ac8_claude_pane_row_on_unreadable_roster_still_skips_claude_rm() {
    let mut e = row("claude", Some("pane"), None);
    e.harness_session_id = Some("aaaaaaaa-1111-2222-3333-444444444444".into());
    let (outcome, calls) = x1530_cascade(
        &e,
        crate::claude_roster::ClaudeAgentsSnapshot::unknown("roster unreadable: boom"),
    );
    assert!(matches!(outcome, CascadeOutcome::NotApplicable));
    assert_eq!(calls, 0);

    for harness in ["footnote", "muse", "gemini"] {
        let mut identified = row(harness, Some("pane"), None);
        identified.harness_session_id = Some("identified-custom-session".into());
        identified.pid = Some(std::process::id());
        for substrate in ["pane", "thread"] {
            identified.substrate = Some(substrate.into());
            let (outcome, calls) = x1530_cascade(
                &identified,
                crate::claude_roster::ClaudeAgentsSnapshot::known(Vec::new()),
            );
            assert!(
                matches!(outcome, CascadeOutcome::NotApplicable),
                "identified custom sessions have no separate native surface: {harness}/{substrate}"
            );
            assert_eq!(calls, 0);
        }
    }
    for harness in ["claude", "codex", "footnote"] {
        for substrate in [None, Some("pane")] {
            let mut physical = row(
                harness,
                substrate,
                Some(crate::state::MuxRef {
                    session: "main".into(),
                    pane_id: 76,
                }),
            );
            physical.pid = Some(std::process::id());
            let (outcome, calls) = x1530_cascade(
                &physical,
                crate::claude_roster::ClaudeAgentsSnapshot::known(Vec::new()),
            );
            assert!(
                matches!(outcome, CascadeOutcome::NotApplicable),
                "physical pane stop belongs to the process reader: {harness}/{substrate:?}"
            );
            assert_eq!(calls, 0);
            physical.messaging_socket_path = Some("/tmp/unidentified-worker.sock".into());
            let (outcome, calls) = x1530_cascade(
                &physical,
                crate::claude_roster::ClaudeAgentsSnapshot::known(Vec::new()),
            );
            assert!(
                matches!(outcome, CascadeOutcome::Failed(_)),
                "a live unidentified messaging surface is never waived: {harness}"
            );
            assert_eq!(calls, 0);
        }
    }

    for harness in ["claude", "codex", "footnote", ""] {
        let mut unidentified = row(harness, Some("thread"), None);
        unidentified.pid = Some(std::process::id());
        let (outcome, calls) = x1530_cascade(
            &unidentified,
            crate::claude_roster::ClaudeAgentsSnapshot::known(Vec::new()),
        );
        assert!(
            matches!(outcome, CascadeOutcome::Failed(_)),
            "a live unidentified process is not an absent surface: {harness}"
        );
        assert_eq!(calls, 0);
        for pid in [None, Some(0x7fff_fff0)] {
            unidentified.pid = pid;
            let (outcome, calls) = x1530_cascade(
                &unidentified,
                crate::claude_roster::ClaudeAgentsSnapshot::known(Vec::new()),
            );
            assert!(
                outcome.satisfies_applied(),
                "an absent process must not hold a terminal row: {harness}"
            );
            assert_eq!(calls, 0);
        }
    }
    let mut unidentified = row("claude", Some("thread"), None);
    unidentified.pid = None;
    unidentified.messaging_socket_path = Some("/tmp/unidentified-worker.sock".into());
    let (outcome, calls) = x1530_cascade(
        &unidentified,
        crate::claude_roster::ClaudeAgentsSnapshot::known(Vec::new()),
    );
    assert!(
        matches!(outcome, CascadeOutcome::Failed(_)),
        "a recorded messaging socket is still a native surface"
    );
    assert_eq!(calls, 0);
}
