use super::*;

/// An option prompt, the bus-only policy, an unconfirmed type and a
/// non-pane lane never reach the raw door; the miss stands (AC9-ERR).
#[test]
fn mail_addr_option_prompt_never_falls_back() {
    for reason in [
        "option-prompt",
        BUS_ONLY_POLICY,
        "not-confirmed",
        "unsafe-text",
        "no-pane-ref",
    ] {
        let (state, receipt) =
            pane_fallback(LaneKind::Pane, DeliveryState::failed(reason), 3, || {
                panic!("{reason} must never reach the raw door")
            });
        assert_eq!(state.reason(), Some(reason));
        assert!(receipt.is_empty(), "{reason}: {receipt}");
    }
    let (state, _) = pane_fallback(
        LaneKind::ClaudeSwitchboard,
        DeliveryState::failed("pane-not-ready"),
        3,
        || panic!("only the pane lane falls back to the raw door"),
    );
    assert_eq!(state.reason(), Some("pane-not-ready"));
    // The live-drain verdict rows: a named never-lands refusal fails the
    // send; a busy recipient (`not-injectable`), an unconfirmed inject
    // or a missing reason holds for the turn boundary.
    assert!(!crate::mail_cli::send::verify::live_drain_holds(Some(
        "no-pane-ref"
    )));
    assert!(!crate::mail_cli::send::verify::live_drain_holds(Some(
        "stage-failed"
    )));
    assert!(!crate::mail_cli::send::verify::live_drain_holds(Some(
        "no-lane"
    )));
    assert!(!crate::mail_cli::send::verify::live_drain_holds(Some(
        "no-recipient"
    )));
    assert!(!crate::mail_cli::send::verify::live_drain_holds(Some(
        "turn-parse-failed"
    )));
    assert!(!crate::mail_cli::send::verify::live_drain_holds(Some(
        "io-error;waited-0s;owner=live-drain"
    )));
    assert!(!crate::mail_cli::send::verify::live_drain_holds(Some(
        "permission-denied"
    )));
    assert!(crate::mail_cli::send::verify::live_drain_holds(None));
    assert!(crate::mail_cli::send::verify::live_drain_holds(Some(
        "not-injectable"
    )));
    assert!(crate::mail_cli::send::verify::live_drain_holds(Some(
        "not-confirmed;waited-3s"
    )));
    assert!(crate::mail_cli::send::verify::live_drain_holds(Some(
        "mux-send-failed-2"
    )));
    // The lead's live test found a real bug on this same lane: the
    // ClaudeSwitchboard lane serves both claude and opencode, but its
    // inject argv named claude outright, so an opencode send queued under
    // the control-socket word instead of reaching opencode's own serve.
    let argv = switchboard_argv(Some("opencode"), "ses-1", false);
    assert_eq!(
        argv.iter()
            .position(|a| a == "--harness")
            .and_then(|i| argv.get(i + 1)),
        Some(&"opencode".to_string()),
        "{argv:?}"
    );
    let bare = switchboard_argv(None, "ses-1", false);
    assert_eq!(
        bare.iter()
            .position(|a| a == "--harness")
            .and_then(|i| bare.get(i + 1)),
        Some(&"claude".to_string()),
        "a bare token with no resolved row still falls back to claude: {bare:?}"
    );
}
