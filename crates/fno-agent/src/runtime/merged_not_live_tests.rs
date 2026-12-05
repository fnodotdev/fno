use super::*;

/// The grace rule: a newly stale key only opens, it waits one publish
/// cycle, and past the cycle it installs the newest published build.
#[test]
fn a_stale_build_opens_waits_one_publish_cycle_then_installs() {
    assert_eq!(decide(None), Step::Open);
    assert_eq!(decide(Some(PUBLISH_CYCLE_S - 1)), Step::Wait);
    assert_eq!(decide(Some(PUBLISH_CYCLE_S)), Step::Install);
}

/// The grace anchors on the deployed build, so merges moving the source
/// rev do not restart it.
#[test]
fn the_key_names_the_deployed_rev() {
    assert_eq!(key_for("6f83cac742"), "merged-not-live:6f83cac742");
}
