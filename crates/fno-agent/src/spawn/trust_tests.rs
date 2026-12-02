use super::*;

fn read_map(file: &Path) -> serde_json::Map<String, serde_json::Value> {
    let s = std::fs::read_to_string(file).unwrap();
    match serde_json::from_str(&s).unwrap() {
        serde_json::Value::Object(m) => m,
        other => panic!("not a JSON object: {other:?}"),
    }
}

// AC3-UI: cwd under an ancestor TRUST_PARENT entry -> no write.
#[test]
fn under_trust_parent_ancestor_is_noop() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("trustedFolders.json");
    let parent = dir.path().join("workspaces");
    let cwd = parent.join("proj").join("wt");
    let pkey = parent.to_string_lossy().into_owned();
    std::fs::write(&file, format!("{{\n  {pkey:?}: \"TRUST_PARENT\"\n}}")).unwrap();
    let before = std::fs::read_to_string(&file).unwrap();
    ensure_trusted_at(&file, &cwd);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
}

// AC2-ERR: corrupt / non-object file -> left untouched, function returns.
#[test]
fn corrupt_file_left_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("trustedFolders.json");
    let corrupt = "this is not json {{{";
    std::fs::write(&file, corrupt).unwrap();
    ensure_trusted_at(&file, &dir.path().join("work"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), corrupt);
}

// Invariants: existing unrelated entries preserved after an insert.
#[test]
fn existing_entries_preserved_on_insert() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("trustedFolders.json");
    std::fs::write(&file, "{\n  \"/some/other/dir\": \"TRUST_FOLDER\"\n}").unwrap();
    let cwd = dir.path().join("work");
    ensure_trusted_at(&file, &cwd);
    let map = read_map(&file);
    assert_eq!(map.len(), 2);
    assert_eq!(
        map.get("/some/other/dir").and_then(|v| v.as_str()),
        Some("TRUST_FOLDER")
    );
    assert_eq!(
        map.get(cwd.to_string_lossy().as_ref())
            .and_then(|v| v.as_str()),
        Some("TRUST_FOLDER")
    );
}
