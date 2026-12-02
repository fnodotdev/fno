use super::*;
use serde_json::json;

#[test]
fn save_writes_once_per_window_with_safe_names() {
    let dir = tempfile::tempdir().unwrap();
    let transcript = dir.path().join("t.jsonl");
    std::fs::write(
        &transcript,
        format!(
            "{}\n{}\n",
            json!({"message": {"role": "user", "content": "hi"}}),
            json!({"message": {"role": "assistant", "content": "yo"}})
        ),
    )
    .unwrap();
    let input =
        json!({"transcript_path": transcript, "session_id": "../ab-12", "trigger": "auto/x"});
    let out_dir = dir.path().join("saved");
    let saved = save(&input, &out_dir, &dir.path().join("none.json")).unwrap();
    let name = saved.file_name().unwrap().to_string_lossy().to_string();
    assert!(
        name.starts_with("ab12-") && name.ends_with("-autox.md"),
        "{name}"
    );
    let text = std::fs::read_to_string(&saved).unwrap();
    assert!(
        text.starts_with("---\nsessionId: ../ab-12\n")
            && text.contains("## User\nhi\n\n## Assistant\nyo\n"),
        "{text}"
    );
    assert!(
        save(&input, &out_dir, &dir.path().join("none.json")).is_none(),
        "dedup window"
    );
}
