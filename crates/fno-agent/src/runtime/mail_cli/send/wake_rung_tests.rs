// contract: "1h-non-claude-never-woken-as-claude"
#[test]
fn a_non_claude_session_is_never_woken_as_claude() {
    let codex = super::ReachableSession {
        session_id: "04b5621d-1111-2222-3333-444455556666".to_string(),
        source: "registry",
        agent: "codex".to_string(),
        cwd: None,
    };
    let lane = Some("wake=unsupported-harness(codex)".to_string());
    assert_eq!(
        super::wake_rung(&codex, "<fno_mail>hi</fno_mail>"),
        (false, None, lane)
    );
}
