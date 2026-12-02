use super::*;

#[test]
fn policy_reader_refuses_an_unreadable_config() {
    let _lock = crate::claims::test_env_lock();
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("broken.toml");
    std::fs::write(&cfg, "backlog.id_prefix = [ not toml").unwrap();
    let _guard = crate::claims::EnvVarGuard::set("FNO_CONFIG", cfg.to_str().unwrap());
    assert!(node_id_prefix(Path::new("/")).is_err());
}

#[test]
fn policy_reader_normalizes_and_answers_the_documented_default() {
    let _lock = crate::claims::test_env_lock();
    let dir = tempfile::tempdir().unwrap();
    let keyless = dir.path().join("keyless.toml");
    std::fs::write(&keyless, "other = 1\n").unwrap();
    let _g1 = crate::claims::EnvVarGuard::set("FNO_CONFIG", keyless.to_str().unwrap());
    assert_eq!(
        node_id_prefix(Path::new("/")).as_deref(),
        Ok(crate::backlog::settings::DEFAULT_NODE_ID_PREFIX)
    );
    let dashed = dir.path().join("dashed.toml");
    std::fs::write(&dashed, "backlog.id_prefix = \"t-\"\n").unwrap();
    drop(_g1);
    let _g2 = crate::claims::EnvVarGuard::set("FNO_CONFIG", dashed.to_str().unwrap());
    assert_eq!(node_id_prefix(Path::new("/")).as_deref(), Ok("t"));
}
