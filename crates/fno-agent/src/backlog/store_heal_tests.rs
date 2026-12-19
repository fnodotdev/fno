use super::*;

fn claude_hit(session_id: &str) -> StoreHit {
    StoreHit {
        harness: "claude",
        session_id: session_id.to_string(),
        cwd: "/work".to_string(),
        transcript: None,
    }
}

#[derive(serde::Deserialize)]
struct NamedRow {
    name: String,
}

#[test]
fn an_adopt_stamps_the_launch_records_spawn_name() {
    let _root = crate::paths::DeclaredRoot::declare("store_heal_spawn_name");
    let dir = tempfile::TempDir::new().unwrap();
    let registry_path = dir.path().join("registry.json");
    let sid = "a1b2c3d4-1111-2222-3333-444455556666";
    let child = crate::launch_record::Child {
        harness: "claude".into(),
        session_id: sid.to_string(),
        cwd: "/work".into(),
        name: Some("t-held-mail-release".into()),
        started_at_ms: 1_002_000,
        job_short: None,
    };
    crate::launch_record::record_command(
        dir.path(),
        "claude --bg -n t-held-mail-release do the work",
        "/work",
        Some("lead-1"),
        Some("claude"),
        1_000_000,
    )
    .unwrap();
    crate::launch_record::claim(dir.path(), &child).unwrap();
    let row = adopt(&claude_hit(sid), &registry_path, "a1b2c3d4", "").unwrap();
    let parsed: NamedRow =
        serde_json::from_value(row).expect("the adopted row parses as a named row");
    assert_eq!(
        parsed.name, "t-held-mail-release",
        "the spawn name beats the bare session handle"
    );
}
