use super::*;

/// The reader answers the matching delegated row and drops other types,
/// so the shell caller never has to filter the raw journal itself.
#[test]
fn render_returns_only_the_requested_type() {
    let dir = std::env::temp_dir().join(format!("journal-text-{}-{}", std::process::id(), line!()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let journal = dir.join("events.jsonl");
    let body = concat!(
            "{\"ts\":\"2026-12-01T00:00:00Z\",\"type\":\"delegated\",\"source\":\"target\",\"data\":{\"node_id\":\"demo-node\",\"child_session\":\"aabb1234\"}}\n",
            "{\"ts\":\"2026-12-01T00:00:01Z\",\"type\":\"heartbeat\",\"source\":\"target\",\"data\":{}}\n",
        );
    std::fs::write(&journal, body).expect("journal");

    let out = render(&journal, &["delegated"]);
    let _ = std::fs::remove_dir_all(&dir);

    assert!(out.contains("\"child_session\":\"aabb1234\""), "got: {out}");
    assert!(!out.contains("heartbeat"), "got: {out}");
}

#[test]
fn run_rejects_missing_journal_flag() {
    let args: Vec<String> = vec!["--type".to_string(), "delegated".to_string()];
    assert_eq!(run_journal_text(&args), 2);
}
