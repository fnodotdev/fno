use super::*;

fn tool_use(id: &str, name: &str) -> TranscriptEntry {
    TranscriptEntry::AssistantToolUse {
        id: id.to_string(),
        name: name.to_string(),
        at: None,
    }
}

fn result(id: &str) -> TranscriptEntry {
    TranscriptEntry::ToolResult {
        tool_use_id: id.to_string(),
    }
}

#[test]
fn unanswered_tool_is_unknown_and_names_tool() {
    let outcome = classify_interrupted(&[tool_use("tool-1", "Bash")]);
    assert_eq!(
        outcome,
        InterruptedCallOutcome::Unknown {
            name: "Bash".to_string()
        }
    );
    let paragraph = resume_paragraph(&outcome).expect("unknown has guidance");
    assert!(paragraph.contains("`Bash`"));
    assert!(paragraph.contains("first verify external state or ask the user"));
    assert!(paragraph.contains("Do not retry blindly."));
}

#[test]
fn answered_tools_are_retry_safe() {
    let outcome = classify_interrupted(&[tool_use("tool-1", "Bash"), result("tool-1")]);
    assert_eq!(outcome, InterruptedCallOutcome::NothingInFlight);
    assert_eq!(
        resume_paragraph(&outcome).as_deref(),
        Some("No tool call was left in flight; resuming this unit is retry-safe.")
    );
}

#[test]
fn malformed_transcript_is_not_treated_as_retry_safe() {
    let path = std::env::temp_dir().join(format!(
        "fno-interrupt-malformed-{}-{}.jsonl",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::write(&path, "not-json\n").unwrap();
    assert!(read_transcript(&path).is_err());
    std::fs::remove_file(path).ok();
}

#[test]
fn tail_read_skips_the_head_and_finds_the_open_call() {
    let path =
        std::env::temp_dir().join(format!("fno-interrupt-tail-{}.jsonl", std::process::id()));
    let call = r#"{"message":{"content":[{"type":"tool_use","id":"t9","name":"Bash"}]}}"#;
    let head = "not-json head that a full read would reject\n".repeat(64);
    std::fs::write(&path, format!("{head}{call}\n")).unwrap();
    assert!(read_transcript(&path).is_err());
    let entries = read_transcript_tail(&path, call.len() as u64 + 8).unwrap();
    assert_eq!(
        classify_interrupted(&entries),
        InterruptedCallOutcome::Unknown {
            name: "Bash".to_string()
        }
    );
    std::fs::remove_file(path).ok();
}
