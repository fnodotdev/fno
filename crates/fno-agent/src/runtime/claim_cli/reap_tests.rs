use super::*;
use crate::claims::hostname;

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

#[test]
fn reaper_keeps_claims_owned_by_the_current_session() {
    let dir = tempfile::tempdir().unwrap();
    let claims_dir = dir.path().join("claims");
    std::fs::create_dir_all(&claims_dir).unwrap();
    let agents_home = crate::paths::AgentsHome::at(dir.path().join("agents-home"));
    std::fs::create_dir_all(agents_home.root()).unwrap();
    crate::state::update_registry(&agents_home.registry_json(), |registry| {
        registry.entries.push(crate::state::RegistryEntry {
            name: "worker".into(),
            harness: Some("claude".into()),
            harness_session_id: Some("worker-session".into()),
            ..Default::default()
        });
    })
    .unwrap();

    let _env_lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _clear_identity: Vec<_> = crate::claims::AMBIENT_IDENTITY_NAMES
        .iter()
        .map(|name| crate::claims::EnvVarGuard::unset(name))
        .collect();
    let _handover = crate::claims::EnvVarGuard::unset("FNO_NODE_CLAIM_HOLDER");
    let _agents_home =
        crate::claims::EnvVarGuard::set("FNO_AGENT_HOME", agents_home.root().to_str().unwrap());
    let _harness = crate::claims::EnvVarGuard::set("FNO_HARNESS_NAME", "fno");
    let _session = crate::claims::EnvVarGuard::set("FNO_HARNESS_SESSION_ID", "worker-session");

    let spawn_claim = ClaimRecord {
        schema_version: 2,
        key: "node:spawn-self".into(),
        holder: "spawn-handover:worker".into(),
        acquired_at: now_ms(),
        pid: None,
        host: hostname(),
        pid_unavailable: true,
        expires_at: Some(now_ms() + 60_000),
        reason: None,
        harness: None,
        session_id: None,
        pid_provenance: None,
        machine_id: Some(crate::claims::machine_id()),
        metadata: serde_json::Map::new(),
    };
    let session_claim = ClaimRecord {
        key: "node:session-self".into(),
        holder: "target-session:worker-session".into(),
        ..spawn_claim.clone()
    };
    let spawn_path = locator(&claims_dir, &spawn_claim.key);
    let session_path = locator(&claims_dir, &session_claim.key);
    crate::claim_store::seed_at_path(&spawn_path, &spawn_claim);
    crate::claim_store::seed_at_path(&session_path, &session_claim);
    let dead_verdict = |key: &str| {
        serde_json::json!({
            "key": key,
            "state": "dead",
            "basis": "pid-absent",
            "bucket": "dead",
            "provably_dead": true,
        })
    };
    let mut ctx = ProbeCtx::default();
    let mut summary = ReapSummary::new(Vec::new(), true);
    reap_one(
        &spawn_claim,
        &dead_verdict(&spawn_claim.key),
        &claims_dir,
        true,
        now_ms(),
        &mut ctx,
        &mut summary,
    )
    .unwrap();
    reap_one(
        &session_claim,
        &dead_verdict(&session_claim.key),
        &claims_dir,
        true,
        now_ms(),
        &mut ctx,
        &mut summary,
    )
    .unwrap();

    assert!(read_claim_file(&spawn_path).is_ok());
    assert!(read_claim_file(&session_path).is_ok());
    assert_eq!(summary.reaped, 0);
    assert_eq!(summary.kept_live, 2);
}
