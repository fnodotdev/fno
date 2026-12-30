use super::from_host;
use std::path::Path;

#[test]
fn other_host_selects_sibling_agent_for_child_commands() {
    let dir = tempfile::tempdir().unwrap();
    let host = dir.path().join("other-host");
    let agent = dir.path().join("fno-agent");
    std::fs::write(&host, b"").unwrap();
    assert_eq!(from_host(&host), Path::new("fno-agent"));
    std::fs::write(&agent, b"").unwrap();
    assert_eq!(from_host(&host), agent);
    assert_eq!(from_host(&agent), agent);
    // Linux names a replaced program this way, and the new file has the name.
    let replaced = dir.path().join("fno-agent (deleted)");
    assert_eq!(from_host(&replaced), agent);
}

#[test]
fn a_test_program_names_no_installed_program() {
    let dir = tempfile::tempdir().unwrap();
    let deps = dir.path().join("deps");
    assert_eq!(
        from_host(&deps.join("fno_agent-0123")),
        deps.join("fno-agent")
    );
}
