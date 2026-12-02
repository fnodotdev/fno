use super::*;

const NOW: &str = "2026-11-01T00:00:00Z";

#[test]
fn all_contracts_in_one_declaration() {
    a_candidate_from_a_stale_repo_row_carries_the_canonical_slug();
    the_verdict_precedence_holds();
    a_done_node_stays_watched_only_inside_the_grace_window();
}

fn a_candidate_from_a_stale_repo_row_carries_the_canonical_slug() {
    let aliases = BTreeMap::from([(
        "fnodotdev/fno-web".to_string(),
        "footnote-sh/fno-web".to_string(),
    )]);
    let node = json!({
        "id": "x-aaaa",
        "additional_prs": [
            {"number": 273, "url": "https://github.com/fnodotdev/fno-web/pull/273"}
        ],
    });
    let found = discover_open_prs(&[node], NOW, 14, &aliases);
    assert_eq!(found.len(), 1);
    let cand = found.first().expect("one candidate");
    assert_eq!(cand.pr, 273);
    assert_eq!(cand.repo_slug.as_deref(), Some("footnote-sh/fno-web"));
}

fn obs(state: &str) -> Observation {
    Observation {
        state: state.into(),
        ..Default::default()
    }
}

fn the_verdict_precedence_holds() {
    let none = json!({});
    let bots = vec!["bot".to_string()];
    assert_eq!(
        decide(&obs("MERGED"), &none, &[], true, NOW, 14),
        Verdict::Merge
    );
    assert_eq!(
        decide(&obs("MERGED"), &none, &[], false, NOW, 14),
        Verdict::Noop("merge-not-ready")
    );
    assert_eq!(
        decide(
            &obs("MERGED"),
            &json!({"merge_dispatched": true}),
            &[],
            true,
            NOW,
            14
        ),
        Verdict::Noop("merge-already-dispatched")
    );
    assert_eq!(
        decide(&obs("CLOSED"), &none, &bots, true, NOW, 14),
        Verdict::Park("closed")
    );
    let mut old = obs("OPEN");
    old.opened_at = Some("2026-01-01T00:00:00Z".into());
    old.latest_review_ts = Some("2026-10-31T00:00:00Z".into());
    assert_eq!(
        decide(&old, &none, &bots, true, NOW, 14),
        Verdict::Park("max-age")
    );
}

fn a_done_node_stays_watched_only_inside_the_grace_window() {
    let node = |done: &str| json!({"id": "n", "completed_at": done});
    assert!(watchable(&node("2026-10-25T00:00:00Z"), NOW, 14));
    assert!(!watchable(&node("2026-09-01T00:00:00Z"), NOW, 14));
    assert!(watchable(&json!({"id": "n"}), NOW, 14));
    assert!(!watchable(&json!({"superseded_by": "m"}), NOW, 14));
}
