use super::*;

/// Present, Unknown, or no precheck: byte-for-byte today's refusal
/// (AC3-HP). The pane-kill advice
/// lives on this branch only.
#[test]
fn present_unknown_or_unread_matches_todays_refusal_byte_for_byte() {
    let expected = "agent w is a pane worker; `stop` reaches no pane and would \
         report a stop it did not perform. Kill the pane: `fno mux pane kill \
         main:10`. The registry row survives that; clear it with `fno agent session rm w`."
        .to_string();
    for pane in [PaneProbe::Present, PaneProbe::Unknown] {
        assert_eq!(
            pane_row_refusal("w", "main", 10, pane, Some(&PanePrecheck::NeedsKill)),
            expected,
            "{pane:?} must ignore the precheck"
        );
        assert_eq!(
            pane_row_refusal("w", "main", 10, pane, None),
            expected,
            "{pane:?} must ignore a missing precheck"
        );
    }
}
