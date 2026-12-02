use crate::spawn_gate::{run_gate, GateFlags, GateInput, EXIT_RAM_REFUSED};

/// `--force` passes the soft limits and never the RAM floor: a floor no
/// machine can meet still refuses a forced spawn, with the RAM exit code.
#[test]
fn the_force_branch_still_refuses_on_ram() {
    let _g = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _id = crate::spawn_gate_admission::AgentSelfFixture::set();
    let dir = tempfile::tempdir().unwrap();
    let fnodir = dir.path().join(".fno");
    std::fs::create_dir_all(&fnodir).unwrap();
    std::fs::write(
        fnodir.join("config.toml"),
        "[agents]\nmax_live = 999\nmin_free_gb = 1000000\nmax_swap_pct = 0\n",
    )
    .unwrap();
    std::env::set_var("FNO_HOME", dir.path());
    let prior_claims = std::env::var_os("FNO_CLAIMS_ROOT");
    std::env::set_var("FNO_CLAIMS_ROOT", dir.path().join("claims-root"));
    let prior_spawn_gate = std::env::var_os("FNO_SPAWN_GATE");
    std::env::remove_var("FNO_SPAWN_GATE");
    let reg = dir.path().join("registry.json");
    std::fs::write(&reg, r#"{"schema_version":1,"entries":[]}"#).unwrap();
    let got = run_gate(
        dir.path(),
        &reg,
        GateInput {
            name: "w-forced".into(),
            substrate: "bg".into(),
            flags: GateFlags {
                force: true,
                no_wait: true,
                ..Default::default()
            },
            ..Default::default()
        },
    );
    std::env::remove_var("FNO_HOME");
    std::env::remove_var("FNO_CLAIMS_ROOT");
    if let Some(v) = prior_claims {
        std::env::set_var("FNO_CLAIMS_ROOT", v);
    }
    if let Some(v) = prior_spawn_gate {
        std::env::set_var("FNO_SPAWN_GATE", v);
    }
    let refusal = got
        .err()
        .expect("a forced spawn must not pass the RAM floor");
    assert_eq!(refusal.exit_code, EXIT_RAM_REFUSED, "{:?}", refusal.receipt);
}
