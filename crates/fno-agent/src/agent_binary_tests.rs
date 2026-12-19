use super::from_host;
use std::path::Path;

#[test]
fn fno_host_selects_sibling_agent_for_child_commands() {
    let dir = tempfile::tempdir().unwrap();
    let host = dir.path().join("fno");
    let agent = dir.path().join("fno-agent");
    std::fs::write(&host, b"").unwrap();
    assert_eq!(from_host(&host), Path::new("fno-agent"));
    std::fs::write(&agent, b"").unwrap();
    assert_eq!(from_host(&host), agent);
    assert_eq!(from_host(&agent), agent);
}
