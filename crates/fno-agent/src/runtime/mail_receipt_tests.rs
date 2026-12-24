use super::*;

#[test]
fn not_landed_claude_arm_names_the_pane_doors_and_attaches() {
    let text = not_landed(
        "fmail-1",
        None,
        "t-worker",
        Some("claude"),
        Some("c9e49739"),
    );
    assert!(text.contains("fully interactive"));
    assert!(text.contains("fno mux pane ls"));
    assert!(text.contains("fno mux pane read <pane>"));
    assert!(text.contains("fno mux pane send <pane> --raw --submit"));
    assert!(text.contains("fno agent session attach t-worker"));
    assert!(text.contains("fno agent session peek t-worker --grep fmail-1"));
    // The failed-live-leg arm is the anti-held-line: FAILED with the
    // reason, the withdraw command, and the resend door, never a
    // verify-later hint over a failure.
    let failed = failed_live_leg("fmail-2", "t-worker", Some("no-pane-ref"));
    assert!(failed.contains("FAILED on the live leg (no-pane-ref)"));
    assert!(failed.contains("fno mail admin withdraw fmail-2"));
    assert!(failed.contains("fno mail send t-worker '<body>'"));
    assert!(failed.contains("fno agent session peek t-worker"));
    assert!(failed.contains("fno agent session attach t-worker"));
    assert!(failed_live_leg("fmail-3", "t-worker", None).contains("no reason recorded"));
    // The deferred ladders order withdraw before re-send: resume only
    // wakes, the send rung comes last, and a claimed copy stops the
    // reader before the re-send.
    let live = warn_deferred("t-worker", "live", Some("not-confirmed"), None);
    let plain = warn_deferred("t-worker", "plain", None, Some("head"));
    for ladder in [live, plain] {
        let w = ladder.find("mail admin withdraw").expect("withdraw rung");
        let s = ladder.find("mail send").expect("send rung");
        assert!(w < s, "withdraw must print before the re-send");
        assert!(!ladder.contains("resumes it (other harnesses), then re-send"));
        assert!(ladder.contains("retract the queued copy FIRST"));
        assert!(ladder.contains("already claimed"));
        assert!(ladder.contains("fno agent session peek"));
        assert!(ladder.contains("fno agent session resume"));
        assert!(ladder.contains("fno agent session attach"));
    }
}

#[test]
fn debounce_claims_then_debounces_then_refreshes_a_stale_marker() {
    let dir = std::env::temp_dir().join(format!("fno-dbg-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(escalate_debounce(&dir, "p1", 300), "claim");
    assert_eq!(escalate_debounce(&dir, "p1", 300), "debounced");
    // A stale marker refreshes so the next window runs from now.
    let marker = dir.join("p1");
    let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(10_000);
    let file = std::fs::File::options().write(true).open(&marker).unwrap();
    file.set_times(std::fs::FileTimes::new().set_modified(old))
        .unwrap();
    drop(file);
    assert_eq!(escalate_debounce(&dir, "p1", 300), "claim");
    assert_eq!(escalate_debounce(&dir, "p1", 300), "debounced");
    // A different pair never shares the window.
    assert_eq!(escalate_debounce(&dir, "p2", 300), "claim");
    let _ = std::fs::remove_dir_all(&dir);
}
