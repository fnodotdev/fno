use super::*;
use serde_json::json;

#[test]
fn grouped_matches_the_captured_python_bytes() {
    let entry = json!({
        "id": "x-aaaa1111", "slug": "alpha-node", "title": "Alpha node",
        "type": "feature", "project": "fno", "status": "blocked",
        "priority": "p1", "created_at": "2026-09-01T00:00:00+00:00",
        "touched_at": "2026-09-02T00:00:00+00:00",
        "details": "the alpha details",
        "blocked_reason": "blocked-by:x-bbbb2222",
        "parent": "x-cccc3333", "blocked_by": ["x-bbbb2222"],
        "source_kind": "organic", "plan_path": "plans/alpha.md",
    });
    let expected = "Identity\nid: x-aaaa1111\nslug: alpha-node\ntitle: Alpha node\ntype: feature\nproject: fno\n\nLifecycle\nstatus: blocked\npriority: p1\n\nTimestamps\ncreated_at: 2026-09-01T00:00:00+00:00\ntouched_at: 2026-09-02T00:00:00+00:00\n\nReasons\ndetails: the alpha details\nblocked_reason: blocked-by:x-bbbb2222\n\nHierarchy\nparent: x-cccc3333\nblocked_by: [\"x-bbbb2222\"]\n\nProvenance\nsource_kind: organic\n\nDelivery\nplan_path: plans/alpha.md";
    assert_eq!(render_grouped(&entry), expected);
}
