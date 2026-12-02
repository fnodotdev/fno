use super::*;
use serde_json::json;

fn row(id: &str, title: &str, extra: Value) -> Value {
    let mut v = json!({"id": id, "title": title, "domain": "code"});
    if let (Some(a), Some(b)) = (v.as_object_mut(), extra.as_object()) {
        for (k, val) in b {
            a.insert(k.clone(), val.clone());
        }
    }
    v
}

#[test]
fn dedup_excludes_the_epic_bonus_and_the_own_lineage() {
    let child = row(
        "ab-child",
        "Fix deployment pipeline flake",
        json!({"parent": "x-epic"}),
    );
    let parent = row(
        "x-epic",
        "Deployment pipeline flake",
        json!({"type": "epic"}),
    );
    let other = row("x-dedp0001", "Fix deployment pipeline flake", json!({}));
    let entries = vec![child.clone(), parent, other];
    let scored = similar_nodes(&child, &entries, 3, None);
    assert_eq!(scored.len(), 1, "{scored:?}");
    assert_eq!(scored[0].0, "x-dedp0001");
}
