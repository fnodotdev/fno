use super::*;

fn row(journal: &Path, id: &str, by: &str, session: &str, node: &str, ts: i64) {
    let stamp = chrono::DateTime::from_timestamp(ts, 0)
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let envelope = json!({"ts": stamp, "type": "agent_corrected", "source": "daemon",
            "data": {"correction_id": id, "corrected_by": by, "kind": "correct",
                "session_id": session, "rule_version": "v1", "ts_turn": stamp,
                "node": {"value": node, "basis": "registry"}}});
    append_envelope(journal, &envelope.to_string(), Some(id)).unwrap();
}

#[test]
fn ac10_a_merge_holds_a_later_user_word_overrules_and_age_leaves_it_unresolved() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("events.jsonl");
    let now = 1_793_000_000;
    let day = 86_400;
    row(&journal, "merged", "agent", "s1", "node-a", now - 2 * day);
    row(&journal, "over", "agent", "s2", "node-a", now - 2 * day);
    row(
        &journal,
        "over-user",
        "user",
        "s2",
        "node-b",
        now - 2 * day + 60,
    );
    row(&journal, "stale", "agent", "s3", "node-b", now - 15 * day);
    row(&journal, "open", "agent", "s4", "node-b", now - day);
    let mut merges = BTreeMap::new();
    merges.insert(
        "node-a".to_string(),
        NodeMerge {
            merged_at: Some(now - day),
        },
    );
    outcome_pass(&journal, &BusIndex::empty(), &merges, now).unwrap();
    let first = outcome_pass(&journal, &BusIndex::empty(), &merges, now).unwrap();
    assert_eq!(first, 0, "a settled row never settles twice");
    let got: BTreeMap<String, String> = data_rows(&journal, "correction_outcome", 0)
        .iter()
        .map(|r| {
            (
                r["correction_id"].as_str().unwrap().to_string(),
                r["outcome"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(got["merged"], "held");
    assert_eq!(got["over"], "overruled");
    assert_eq!(got["stale"], "unresolved");
    assert!(!got.contains_key("open"), "a young unmerged row stays open");
}
