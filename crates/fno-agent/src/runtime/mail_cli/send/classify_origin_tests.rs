use super::*;
use crate::claims::EnvVarGuard;

/// An ambient agent identity cannot claim an origin above peer, whatever
/// the flag says.
#[test]
fn an_agent_identity_downgrades_declared_origins_to_peer() {
    // Env is process-wide and cargo runs tests in parallel threads: the
    // sibling here clears the same markers, so both hold the env lock.
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _sid = EnvVarGuard::set("CODEX_SESSION_ID", "session-origin-1");
    assert_eq!(classify_origin(Some("operator")), Ok("peer".to_string()));
    assert_eq!(classify_origin(Some("scheduler")), Ok("peer".to_string()));
    assert_eq!(classify_origin(Some("peer")), Ok("peer".to_string()));
}
