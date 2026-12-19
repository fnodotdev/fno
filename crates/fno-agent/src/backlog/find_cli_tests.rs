use super::*;
use serde_json::json;

#[test]
fn the_search_orders_non_done_first_and_matches_every_token() {
    let pool = vec![
        json!({"id": "x-1", "title": "beta done node", "status": "done"}),
        json!({"id": "x-2", "title": "alpha live node", "status": "ready"}),
    ];
    let hits = search_entries(&pool, "node");
    assert_eq!(hits[0]["id"], json!("x-2"));
    assert_eq!(hits.len(), 2);
    assert!(!search_entries(&pool, "alpha live").is_empty());
    let no = search_entries(&pool, "");
    assert!(no.is_empty());
}

#[test]
fn the_ab_prefix_tier_matches_partial_hex_never_full_or_malformed() {
    let pool = vec![json!({"id": "ab-bbbbbbbb", "title": "Beta"})];
    assert_eq!(ab_prefix_hits(&pool, "ab-bbbb").len(), 1);
    assert!(ab_prefix_hits(&pool, "ab-bbbbbbbb").is_empty());
    assert!(ab_prefix_hits(&pool, "ab-nothex").is_empty());
}

#[test]
fn prior_work_tokens_dedup_cap_and_the_or_merge_dedups() {
    let tokens = prior_work_tokens("Before building or filing, an agent searches prior work");
    assert_eq!(
        tokens,
        vec!["before", "building", "filing", "agent", "searches", "prior"]
    );
    let capped = prior_work_tokens("alpha bravo charlie delta foxtrot golf hotel india");
    assert_eq!(capped.len(), PRIOR_WORK_TOKEN_CAP);
    assert_eq!(capped[0], "alpha");
    assert_eq!(capped[5], "hotel");
    let pool = vec![
        json!({"id": "x-1", "title": "boarding the plane", "status": "ready"}),
        json!({"id": "x-2", "title": "the search plan", "status": "done"}),
        json!({"id": "x-3", "title": "plane search landing", "status": "done"}),
    ];
    let mut merged = search_entries(&pool, "boarding");
    or_merge(
        &mut merged,
        &pool,
        &["plane".to_string(), "search".to_string()],
    );
    let ids: Vec<&str> = merged.iter().map(|e| e["id"].as_str().unwrap()).collect();
    assert_eq!(ids, vec!["x-1", "x-3", "x-2"]);
}
