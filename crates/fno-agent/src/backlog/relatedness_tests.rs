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

#[test]
fn a_filing_is_refused_by_a_live_node_or_a_fresh_done_one_but_not_an_old_done_one() {
    let now_s = chrono::DateTime::parse_from_rfc3339("2026-12-09T00:00:00Z")
        .unwrap()
        .timestamp();
    let filing = row(
        "",
        "Dispatch names main commits that may fix a node",
        json!({"details": "print the top three matching commits before a worker starts"}),
    );
    let same = "Dispatch names main commits that may fix a node";
    let live = row("x-live0001", same, json!({}));
    let fresh = row(
        "x-fresh001",
        same,
        json!({"completed_at": "2026-12-01T00:00:00+00:00"}),
    );
    let old = row(
        "x-old00001",
        same,
        json!({"completed_at": "2026-10-01T00:00:00+00:00"}),
    );
    let ids = |pool: &[Value]| -> Vec<String> {
        duplicate_candidates(&filing, pool, 3, now_s)
            .into_iter()
            .map(|c| c.0)
            .collect()
    };
    assert_eq!(ids(&[live.clone()]), ["x-live0001"]);
    assert_eq!(ids(&[fresh]), ["x-fresh001"]);
    assert!(ids(&[old]).is_empty());
    let unrelated = row("x-other001", "Rename the mux pane border colour", json!({}));
    assert!(ids(&[unrelated]).is_empty());
}
