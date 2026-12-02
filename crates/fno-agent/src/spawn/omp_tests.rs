use super::*;

const ID: &str = "019a7c3e-1f2a-7b3c-8d4e-5f6a7b8c9d0e";

// The two leading lines omp writes, condensed: the fixed-width title slot,
// then the header.
fn write_session(dir: &Path, id: &str, cwd: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let file = dir.join(format!("2026-11-11T22-00-00-000Z_{id}.jsonl"));
    let body = format!(
            "{{\"type\":\"title_slot\",\"v\":1,\"title\":\"\",\"updatedAt\":\"t\",\"pad\":\"   \"}}\n\
             {{\"type\":\"session\",\"version\":3,\"id\":\"{id}\",\"timestamp\":\"t\",\"cwd\":\"{cwd}\"}}\n"
        );
    std::fs::write(&file, body).unwrap();
    file
}

#[test]
fn the_store_root_follows_omps_own_override() {
    let home = |key: &str| (key == "HOME").then(|| "/h".into());
    assert_eq!(
        sessions_dir_from(home),
        PathBuf::from("/h/.omp/agent/sessions")
    );
    let moved = |key: &str| match key {
        "PI_CODING_AGENT_DIR" => Some("/a".into()),
        "HOME" => Some("/h".into()),
        _ => None,
    };
    assert_eq!(sessions_dir_from(moved), PathBuf::from("/a/sessions"));
}

#[test]
fn a_lookup_reads_the_header_behind_the_title_slot() {
    let root = tempfile::tempdir().unwrap();
    let file = write_session(&root.path().join("-tmp-a-"), ID, "/tmp/a");
    assert_eq!(header_id(&file).as_deref(), Some(ID));
    assert_eq!(lookup_session(root.path(), ID), SessionLookup::One { file });
    assert_eq!(
        lookup_session(root.path(), "019a7c3e-0000-7000-8000-000000000000"),
        SessionLookup::None
    );
    write_session(&root.path().join("-tmp-b-"), ID, "/tmp/b");
    assert!(matches!(
        lookup_session(root.path(), ID),
        SessionLookup::Duplicate { files } if files.len() == 2
    ));
}

#[test]
fn the_resume_argv_fences_the_message_behind_the_id() {
    let argv = OmpProvider.resume_argv(&ResumeContext {
        session_id: ID.to_string(),
        message: "--version".to_string(),
        cwd: PathBuf::from("/tmp/a"),
        from_name: None,
        yolo: false,
    });
    assert_eq!(
        argv,
        [
            "omp",
            "--print",
            "--mode",
            "json",
            "--resume",
            ID,
            "--",
            "--version"
        ]
    );
}

#[test]
fn only_a_stopped_agent_end_is_a_reply() {
    let done = r#"{"type":"agent_end","messages":[{"role":"assistant","content":[{"type":"text","text":"pong"}],"stopReason":"stop"}]}"#;
    assert!(matches!(
        OmpProvider.parse_stream_event(done),
        ParsedEvent::ReplyComplete { text, .. } if text == "pong"
    ));
    let failed = r#"{"type":"agent_end","messages":[{"role":"assistant","content":[],"stopReason":"error"}]}"#;
    assert!(matches!(
        OmpProvider.parse_stream_event(failed),
        ParsedEvent::Unknown { .. }
    ));
}
