use super::{hop_client_bin, is_daemon_exe};

fn touch(path: &std::path::Path) {
    std::fs::write(path, b"").expect("test sibling writes");
}

#[test]
fn a_daemon_caller_hops_to_its_client_sibling() {
    let dir = tempfile::tempdir().expect("tempdir");
    let daemon = dir.path().join("fno-agent-daemon");
    touch(&daemon);
    // No sibling beside the daemon: the hop has no target.
    assert_eq!(hop_client_bin(&daemon), None);
    let client = dir.path().join("fno-agent");
    touch(&client);
    assert_eq!(hop_client_bin(&daemon), Some(client));
    assert!(is_daemon_exe(&daemon));
}
