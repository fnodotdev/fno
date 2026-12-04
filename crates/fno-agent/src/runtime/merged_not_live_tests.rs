use super::*;

/// The grace rule: a newly stale key only opens, it waits one publish
/// cycle without probing CI, and past the cycle only a published build
/// installs. An unpublished or unknown build keeps waiting and never
/// compiles.
#[test]
fn a_stale_build_installs_only_after_a_publish_cycle_and_only_if_published() {
    let never = || -> bool { panic!("the probe ran before the grace passed") };
    assert_eq!(decide(None, never), Step::Open);
    assert_eq!(decide(Some(PUBLISH_CYCLE_S - 1), never), Step::Wait);
    assert_eq!(decide(Some(PUBLISH_CYCLE_S), || true), Step::Install);
    assert_eq!(decide(Some(PUBLISH_CYCLE_S), || false), Step::Wait);
}
