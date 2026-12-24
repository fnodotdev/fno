use super::*;

fn home_with_receipt(receipt: serde_json::Value) -> (tempfile::TempDir, AgentsHome) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("agents");
    let dir_path = root.join("reap-receipts");
    std::fs::create_dir_all(&dir_path).unwrap();
    let sid = receipt["harness_session_id"].as_str().unwrap().to_string();
    std::fs::write(
        dir_path.join(format!("claude-{sid}.json")),
        serde_json::to_vec(&receipt).unwrap(),
    )
    .unwrap();
    (dir, AgentsHome::at(&root))
}

fn receipt_value(sid: &str, resume: &str) -> serde_json::Value {
    serde_json::json!({
        "row_name": "w1",
        "short_id": "w1-id",
        "harness": "claude",
        "harness_session_id": sid,
        "cwd": std::env::temp_dir().to_string_lossy(),
        "created_at": "2026-09-01T00:00:00Z",
        "reaped_at": "2026-09-22T00:00:00Z",
        "resume": resume
    })
}

const SID: &str = "11111111-2222-3333-4444-555555555555";

#[test]
fn ac2_hp_zai_door_hint_prints_the_receipt_line_and_the_note() {
    // AC2-HP: the route-door receipt prints its own line and names the
    // session-id change a copied command causes.
    let mut receipt = receipt_value(
        SID,
        "fno agent session resume 11111111-2222-3333-4444-555555555555",
    );
    receipt["resume_argv"] = serde_json::json!(["fno", "agent", "session", "resume", SID]);
    let (_dir, home) = home_with_receipt(receipt);
    let hint = resume_hint(&home, SID).unwrap();
    assert!(
        hint.contains(&format!("  resume: fno agent session resume {SID}\n")),
        "{hint}"
    );
    assert!(hint.contains("the session id changes"), "{hint}");
}

#[test]
fn ac2_edge_bare_receipt_prints_no_note() {
    // AC2-EDGE: a v1-shaped receipt (no resume_argv) prints the same
    // string it always printed, with no new-session note.
    let (_dir, home) = home_with_receipt(receipt_value(SID, &format!("claude --resume {SID}")));
    let hint = resume_hint(&home, SID).unwrap();
    assert!(
        hint.contains(&format!("  resume: claude --resume {SID}\n")),
        "{hint}"
    );
    assert!(!hint.contains("the session id changes"), "{hint}");
}
