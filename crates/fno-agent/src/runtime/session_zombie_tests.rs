use super::*;

/// Both arms of the row's detect: an orphaned or harness_error row quiet
/// past the floor with a done or unclaimed node qualifies, and every other
/// reading keeps the row.
#[test]
fn zombie_needs_a_dead_word_a_stale_clock_and_no_open_work() {
    let done = WorkState::AllDone {
        nodes: vec!["x-1".into()],
    };
    let open = WorkState::Open {
        node: "x-1".into(),
        status: "in_progress".into(),
    };
    assert!(is_zombie("orphaned", Some(5_400), 5_400, &done));
    assert!(is_zombie(
        "harness_error",
        Some(9_000),
        5_400,
        &WorkState::NoProvenance
    ));
    assert!(!is_zombie("orphaned", Some(5_399), 5_400, &done), "fresh");
    assert!(!is_zombie("orphaned", None, 5_400, &done), "unmeasured");
    assert!(
        !is_zombie("orphaned", Some(9_000), 5_400, &open),
        "open work"
    );
    assert!(!is_zombie("writing", Some(9_000), 5_400, &done), "alive");
}
