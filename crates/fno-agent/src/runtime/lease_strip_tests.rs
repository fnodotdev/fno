use super::*;

/// A host spawned from a shell carrying a leaked lease must exec without
/// any of the three keys, keeping every other variable untouched.
#[test]
fn strip_owner_lease_removes_the_whole_inherited_lease() {
    let mut cmd = std::process::Command::new("sh");
    cmd.env("FNO_OWNER_PID", "24222");
    cmd.env("FNO_OWNER_BIRTH", "12345");
    cmd.env("FNO_OWNER_SESSION", "stale-shell");
    cmd.env("PATH", "/bin");
    strip_owner_lease(&mut cmd);
    // get_envs keeps a removed key as (key, None) in the explicit delta;
    // the child-exec contract is that no lease key carries a value.
    for key in OWNER_LEASE_KEYS {
        assert!(
            !cmd.get_envs().any(|(k, v)| k == key && v.is_some()),
            "{key} must not reach the child"
        );
    }
    assert_eq!(
        cmd.get_envs()
            .find(|(k, _)| *k == std::ffi::OsStr::new("PATH"))
            .and_then(|(_, v)| v.map(|v| v.to_string_lossy().into_owned())),
        Some("/bin".to_string())
    );
}
