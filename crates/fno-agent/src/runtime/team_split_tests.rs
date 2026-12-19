use super::*;
use crate::AgentStatus;

fn row(name: &str, scope: Option<&str>, status: AgentStatus) -> RegistryEntry {
    RegistryEntry {
        name: name.to_string(),
        role_scope: scope.map(str::to_string),
        status,
        ..Default::default()
    }
}

#[test]
fn two_live_rows_on_one_scope_are_one_double_rule() {
    let rows = [
        row("lead-b", Some("shared"), AgentStatus::Busy),
        row("lead-a", Some("shared"), AgentStatus::Live),
    ];
    let out = read_team_splits(&rows);
    assert!(out.stale.is_empty());
    assert_eq!(out.double_ruled.len(), 1);
    assert_eq!(out.double_ruled[0].scope, "shared");
    assert_eq!(out.double_ruled[0].holders, vec!["lead-a", "lead-b"]);
}

fn claude_row(name: &str, sid: &str) -> RegistryEntry {
    RegistryEntry {
        name: name.to_string(),
        role_scope: Some("fno".to_string()),
        status: AgentStatus::Exited,
        harness: Some("claude".to_string()),
        harness_session_id: Some(sid.to_string()),
        ..Default::default()
    }
}

#[test]
fn dead_call_is_unread_without_a_transcript_or_id() {
    let dir = std::env::temp_dir().join(format!("cs-dc-c-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let row = claude_row("lead-c", "11111111-2222-4333-8444-555555555555");
    let no_id = claude_row("lead-nosid", "");
    let matches = |r: &DeadCallReading, want: &str| {
        assert!(
            matches!(r, DeadCallReading::Unread(m) if m == want),
            "got {r:?}"
        );
    };
    matches(
        &dead_call_in(&dir, &row, None),
        "no transcript for session 11111111-2222-4333-8444-555555555555",
    );
    matches(
        &dead_call_in(&dir, &no_id, None),
        "row carries no session id",
    );
    std::fs::remove_dir_all(&dir).ok();
}
