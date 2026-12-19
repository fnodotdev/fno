use super::*;

/// The swept python writeahead guard: a refused stage holds the live lane
/// closed and names the skip, so an inject can never confirm into an id
/// with no staged row and the receipt carries why. The durable floor
/// carrying the unstaged message is the demote path the goldens pin.
#[test]
fn the_failed_stage_holds_the_live_lane_closed() {
    let (staged, reason) = stage_or_skip(|| Err("bus lock timeout".to_string()));
    assert!(!staged, "a failed stage must not open the live lane");
    assert_eq!(reason.as_deref(), Some("stage-failed"));
}
