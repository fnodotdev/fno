use super::{fold_target, pulls_base_ref, FoldTarget};
use serde_json::json;

#[test]
fn the_fold_reads_the_base_branch_from_the_rest_pull_payload() {
    // The shape `gh api repos/<slug>/pulls/<n>` returns: `base.ref`, with
    // no `baseRefName` (measured null on PR 876).
    let rest = json!({"number": 876, "base": {"ref": "main"}, "baseRefName": null});
    assert_eq!(pulls_base_ref(&rest), "main");
    assert_eq!(pulls_base_ref(&serde_json::Value::Null), "");

    // A merge into the default branch records no fold; one into another PR's
    // branch binds to the open PR that heads it.
    assert!(matches!(
        fold_target("main", Some("main"), None),
        FoldTarget::DefaultBranch
    ));
    assert!(matches!(
        fold_target("feature/a", Some("main"), Some(7)),
        FoldTarget::Bind(7)
    ));
    assert!(matches!(
        fold_target("feature/a", Some("main"), None),
        FoldTarget::NoStack
    ));
    assert!(matches!(
        fold_target("", Some("main"), None),
        FoldTarget::UnreadableBase
    ));
}
