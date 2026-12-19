use super::*;

#[test]
fn a_bare_key_moves_only_onto_a_single_twin() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.json");
    std::fs::write(
        &path,
        json!({
            "7": {"merge_dispatched": true, "retries": 2, "last_seen_state": "OPEN"},
            "a/b#7": {"retries": 1, "last_seen_state": "OPEN"},
            "9": {"last_seen_state": "OPEN"},
            "a/b#8": {}, "c/d#8": {}, "8": {},
            "junk": {}, "a/b#1": 3
        })
        .to_string(),
    )
    .unwrap();
    let mut store = Store::load(path);
    let n = store.normalize_keys(&BTreeMap::new());
    let row = store.get("a/b#7").unwrap();
    assert_eq!(row["merge_dispatched"], json!(true));
    assert_eq!(row["retries"], json!(2));
    assert!(store.get("7").is_none());
    let reason = |key: &str| {
        n.dropped
            .iter()
            .find(|d| d["key"] == json!(key))
            .map(|d| d["reason"].as_str().unwrap().to_string())
    };
    assert_eq!(reason("9").as_deref(), Some("unresolvable-key"));
    assert_eq!(reason("8").as_deref(), Some("ambiguous-key"));
    assert_eq!(reason("junk").as_deref(), Some("invalid-key"));
    assert_eq!(reason("a/b#1").as_deref(), Some("invalid-entry"));
}

#[test]
fn an_aliased_key_moves_onto_its_canonical_twin() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.json");
    std::fs::write(
        &path,
        json!({
            "fnodotdev/fno-web#5": {
                "merge_dispatched": true, "retries": 2, "last_seen_state": "OPEN"
            },
            "footnote-sh/fno-web#5": {"retries": 1, "last_seen_state": "OPEN"},
        })
        .to_string(),
    )
    .unwrap();
    let mut store = Store::load(path);
    let aliases = BTreeMap::from([(
        "fnodotdev/fno-web".to_string(),
        "footnote-sh/fno-web".to_string(),
    )]);
    let n = store.normalize_keys(&aliases);
    let row = store.get("footnote-sh/fno-web#5").unwrap();
    assert_eq!(row["merge_dispatched"], json!(true));
    assert_eq!(row["retries"], json!(2), "the twins' facts merge");
    assert!(store.get("fnodotdev/fno-web#5").is_none());
    assert!(
        n.normalized
            .iter()
            .any(|r| r["from"] == json!("fnodotdev/fno-web#5")),
        "the rename is reported: {:?}",
        n.normalized
    );
}

#[test]
fn persist_merges_a_concurrent_writer_instead_of_clobbering_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.json");
    std::fs::write(&path, json!({"a/b#1": {"parked": null}}).to_string()).unwrap();
    let mut store = Store::load(path.clone());
    store.put("a/b#2", json!({"retries": 1}));
    std::fs::write(
        &path,
        json!({"a/b#1": {"parked": "by-pr-park"}}).to_string(),
    )
    .unwrap();
    store.persist().unwrap();
    let disk: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(disk["a/b#1"]["parked"], json!("by-pr-park"));
    assert_eq!(disk["a/b#2"]["retries"], json!(1));
}

#[test]
fn the_provenance_cache_drops_clean_and_reports_change_once() {
    let dir = tempfile::tempdir().unwrap();
    let rows = vec![
        json!({"class": "CLEAN", "facts": {"branch": "x"}}),
        json!({"class": "STRANDED", "node": "n", "unpushed": 2, "age": "1d",
                   "facts": {"branch": "b", "has_remote": true, "pr_number": 4, "live": false}}),
    ];
    assert!(write_provenance_cache(dir.path(), &rows));
    assert!(!write_provenance_cache(dir.path(), &rows));
    let text = std::fs::read_to_string(dir.path().join(CACHE_RELPATH)).unwrap();
    let stored: Vec<Value> = serde_json::from_str(&text).unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0]["klass"], json!("STRANDED"));
    assert_eq!(stored[0]["pr_number"], json!(4));
}
