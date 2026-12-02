use super::*;
use serde_json::json;

#[test]
fn a_worker_is_jailed_to_its_band_and_the_holder_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().canonicalize().unwrap();
    let policies = cwd.join(".fno/join-partition");
    std::fs::create_dir_all(cwd.join("src")).unwrap();
    std::fs::create_dir_all(&policies).unwrap();
    std::fs::write(
        policies.join("w-low.json"),
        json!({"band": "low", "deny_edit": ["src/"]}).to_string(),
    )
    .unwrap();
    std::fs::write(
        policies.join("w-high.json"),
        json!({"band": "high", "allow_write": ["src/a.rs"]}).to_string(),
    )
    .unwrap();
    let payload =
        |input: Value| json!({"cwd": cwd, "session_id": "s1", "tool_input": input}).to_string();
    std::env::set_var("FNO_WORKER_NAME", "w-low");
    let refused = judge(&payload(json!({"file_path": "src/a.rs"}))).unwrap();
    assert!(
        refused.contains("'src/a.rs' belongs to band 'high', not your band 'low'"),
        "{refused}"
    );
    let patch = json!({"command": "*** Begin Patch\n*** Add File: src/new.rs\n"});
    assert!(judge(&payload(patch)).unwrap().contains("band 'another'"));
    assert_eq!(judge(&payload(json!({"file_path": "docs/x.md"}))), None);
    std::env::set_var("FNO_WORKER_NAME", "holder");
    assert_eq!(judge(&payload(json!({"file_path": "src/a.rs"}))), None);
    std::env::remove_var("FNO_WORKER_NAME");
    assert_eq!(judge("not json"), None);
}
