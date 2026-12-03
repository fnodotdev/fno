use super::*;

fn row(main_red: bool, state: ClaimState, holder_matches: bool) -> (MainRedAction, i32) {
    decide(main_red, state, holder_matches)
}

/// The decision table is the reform: one fixer takes a red main, the
/// next backs off, a green main never keeps the caller's claim. Each
/// row pins one cell of that table.
#[test]
fn the_decision_table_answers_take_back_off_and_release() {
    // Red main, free or stale claim: the first fixer takes it.
    assert_eq!(row(true, ClaimState::Free, false), (MainRedAction::Take, 0));
    assert_eq!(
        row(true, ClaimState::Stale, false),
        (MainRedAction::Take, 0)
    );
    // Red main, live foreign holder: back off, exit 1.
    assert_eq!(
        row(true, ClaimState::Live, false),
        (MainRedAction::BackOff, 1)
    );
    assert_eq!(
        row(true, ClaimState::Suspect, false),
        (MainRedAction::BackOff, 1)
    );
    // Red main, own live claim: idempotent re-acquire.
    assert_eq!(row(true, ClaimState::Live, true), (MainRedAction::Take, 0));
    assert_eq!(
        row(true, ClaimState::Suspect, true),
        (MainRedAction::Take, 0)
    );
    // Green main, own claim: release it, exit 2.
    assert_eq!(
        row(false, ClaimState::Live, true),
        (MainRedAction::ReleaseOwn, 2)
    );
    assert_eq!(
        row(false, ClaimState::Suspect, true),
        (MainRedAction::ReleaseOwn, 2)
    );
    // Green main, foreign claim: report, touch nothing.
    assert_eq!(
        row(false, ClaimState::Live, false),
        (MainRedAction::Nothing, 2)
    );
    // Green main, nothing held.
    assert_eq!(
        row(false, ClaimState::Free, false),
        (MainRedAction::Nothing, 2)
    );
    assert_eq!(
        row(false, ClaimState::Stale, true),
        (MainRedAction::Nothing, 2)
    );
    // Corrupted never reaches the table (the shell refuses it first);
    // the exhaustiveness arm answers the repair exit.
    assert_eq!(
        row(true, ClaimState::Corrupted, false),
        (MainRedAction::Nothing, 3)
    );
}
