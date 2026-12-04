use super::pulls_base_ref;
use serde_json::json;

#[test]
fn the_fold_reads_the_base_branch_from_the_rest_pull_payload() {
    // The shape `gh api repos/<slug>/pulls/<n>` returns: `base.ref`, with
    // no `baseRefName` (measured null on PR 876).
    let rest = json!({"number": 876, "base": {"ref": "main"}, "baseRefName": null});
    assert_eq!(pulls_base_ref(&rest), "main");
    assert_eq!(pulls_base_ref(&serde_json::Value::Null), "");
}
