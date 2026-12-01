use super::*;

fn store_dir(base: &Path, group: &str, session: &str) -> PathBuf {
    let dir = base.join(group).join(session);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn one_hit_resolves_the_store_file() {
    let base = std::env::temp_dir().join(format!("grok-store-one-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let file = store_dir(&base, "%2Frepo", "sid-1").join("chat_history.jsonl");
    std::fs::write(&file, "{}\n").unwrap();
    match lookup_session(&base, "sid-1") {
        SessionLookup::One { file: found } => assert_eq!(found, file),
        other => panic!("want One, got {other:?}"),
    }
    std::fs::remove_dir_all(&base).ok();
}

#[test]
fn two_groups_with_one_id_read_duplicate() {
    let base = std::env::temp_dir().join(format!("grok-store-dup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    for group in ["%2Frepo-a", "%2Frepo-b"] {
        let file = store_dir(&base, group, "sid-1").join("chat_history.jsonl");
        std::fs::write(&file, "{}\n").unwrap();
    }
    match lookup_session(&base, "sid-1") {
        SessionLookup::Duplicate { files } => assert_eq!(files.len(), 2),
        other => panic!("want Duplicate, got {other:?}"),
    }
    std::fs::remove_dir_all(&base).ok();
}
