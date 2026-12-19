use super::*;

/// A staged tombstone beside a fake registry, with its dir: the dir must
/// outlive the lookup, so it is returned.
fn staged(rows: Value) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let agents = dir.path().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(agents.join(FILENAME), serde_json::to_string(&rows).unwrap()).unwrap();
    (dir, agents.join("registry.json"))
}

#[test]
fn lookup_matches_short_and_full_id_inside_the_window() {
    let (_dir, reg) = staged(json!([
        {"harness": "codex", "session_id": "0198abcd-0000-0000-0000-000000000001",
         "short": "f4e3d2c1", "name": "t-worker", "cwd": "/repo/one",
         "removed_at": now_epoch_secs()}
    ]));
    let found = lookup_removed_beside(&reg, "f4e3d2c1").expect("short match");
    assert_eq!(
        found.session_id, "0198abcd-0000-0000-0000-000000000001",
        "the short match answers the full session id"
    );
    let found =
        lookup_removed_beside(&reg, "0198abcd-0000-0000-0000-000000000001").expect("full id match");
    assert_eq!(found.cwd, "/repo/one");
    assert!(lookup_removed_beside(&reg, "nosuch").is_none());
}

#[test]
fn expired_rows_and_missing_files_answer_none() {
    let (_dir, reg) = staged(json!([
        {"harness": "codex", "session_id": "0198ffff-0000-0000-0000-000000000002",
         "short": "aaaa1111", "name": "t", "cwd": "/repo", "removed_at": 1}
    ]));
    assert!(
        lookup_removed_beside(&reg, "aaaa1111").is_none(),
        "an expired record never resolves"
    );
    let missing = std::env::temp_dir()
        .join("nonexistent-rm-tombstones")
        .join("registry.json");
    assert!(lookup_removed_beside(&missing, "aaaa1111").is_none());
}
