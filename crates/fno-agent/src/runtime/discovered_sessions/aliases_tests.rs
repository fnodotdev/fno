use super::*;

#[test]
fn a_failed_write_exposes_no_alias() {
    let dir = tempfile::tempdir().unwrap();
    let map = dir.path().join("names.json");
    // A directory at the target makes the rename fail.
    std::fs::create_dir(&map).unwrap();
    let live = vec![Candidate {
        session_id: "abcdef01-0000".to_string(),
        short_id: "abcdef01".to_string(),
        agent: "claude".to_string(),
        ..Candidate::default()
    }];
    let aliases = resolve_aliases(&live, &map, &dir.path().join("none.json")).unwrap();
    assert!(aliases.is_empty());
}
