use super::*;

#[test]
fn a_killed_reconcile_leg_names_the_last_phase_it_entered() {
    let stderr =
        "warning: x\nreconcile-phase: graph-read +0s\nreconcile-phase: promise-gate +412s\nnoise\n";
    assert_eq!(last_phase(stderr).as_deref(), Some("promise-gate +412s"));
    assert_eq!(last_phase("no stamps here\n"), None);
    assert!(mechanical_legs(30)
        .iter()
        .any(|(name, args)| *name == "reconcile" && args.contains(&"--trace-phases".to_string())));
}

#[test]
fn the_daily_claim_runs_once_and_a_failed_launch_hands_the_day_back() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().display().to_string();
    let _claims = crate::claims::EnvVarGuard::set("FNO_CLAIMS_ROOT", &root);
    let _events = crate::claims::EnvVarGuard::set(
        "FNO_EVENTS_PATH",
        &dir.path().join("events.jsonl").display().to_string(),
    );
    let _config = crate::claims::EnvVarGuard::set(
        "FNO_CONFIG",
        &dir.path().join("absent.toml").display().to_string(),
    );
    // The brief reads the store for unproven supersessions.
    let _state = crate::claims::EnvVarGuard::set("FNO_STATE_DIR", &root);
    let spawned = std::cell::Cell::new(0);
    let legs = |_: i64| vec![("archive".to_string(), "ok".to_string())];
    let ok = |_: &str, _: &str, _: &str, _: &str| {
        spawned.set(spawned.get() + 1);
        Ok("gr01".to_string())
    };
    let launch_fails = |_: &str, _: &str, _: &str, _: &str| {
        Err(SpawnError::Launch("No such file or directory".into()))
    };
    let run = |day: u32, dry_run: bool| GroomRun {
        cwd: "/tmp",
        model: MODEL_DEFAULT,
        day: NaiveDate::from_ymd_opt(2026, 7, day).unwrap(),
        dry_run,
        age: AGE_DEFAULT,
    };

    let dry = groom_pass(&run(19, true), &legs, &ok);
    assert_eq!(dry["mechanical"]["relatedness"], json!("pending"));
    assert_eq!(
        groom_pass(&run(19, false), &legs, &ok)["status"],
        json!("dispatched")
    );
    assert_eq!(
        groom_pass(&run(19, false), &legs, &ok)["status"],
        json!("already-ran")
    );
    assert_eq!(spawned.get(), 1, "the second run must not spawn");

    let failed = groom_pass(&run(20, false), &legs, &launch_fails);
    assert_eq!(
        (failed["status"].clone(), failed["released"].clone()),
        (json!("failed"), json!(true))
    );
    assert_eq!(
        groom_pass(&run(20, false), &legs, &ok)["status"],
        json!("dispatched")
    );
    assert!(matches!(
        staleness(Utc::now().timestamp() as f64),
        Freshness::Ran(_)
    ));
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let capture = dir.path().join("origin.json");
    crate::write_exec_stub(&bin, "fno", &format!(
            "#!/bin/sh\nprintf '%s' \"$FNO_SPAWN_ORIGIN\" > '{}'\nprintf '%s\\n' '{{\"short_id\":\"groom-test\"}}'\n",
            capture.display()
        ));
    let _bin = crate::claims::EnvVarGuard::set("FNO_BIN", bin.join("fno").to_str().unwrap());
    assert_eq!(
        spawn_worker("daily pass", &root, "sonnet", "2026-07-20").unwrap(),
        "groom-test"
    );
    let origin: Value = serde_json::from_slice(&std::fs::read(capture).unwrap())
        .expect("groom carries explicit daemon provenance");
    assert_eq!(
        origin.pointer("/source/arm").and_then(Value::as_str),
        Some("backlog-groom")
    );
}

#[test]
fn the_reconcile_wall_clock_budgets_fit_inside_the_groom_leg_bound() {
    use super::super::drift_scan::REVERSE_MAP_BUDGET;
    use super::super::reconcile_cli::{AUTO_DISCOVER_BUDGET_S, CLAIM_REAP_BUDGET};
    // The reverse map and the open-binding scan each spend REVERSE_MAP_BUDGET.
    let budgeted =
        2 * REVERSE_MAP_BUDGET.as_secs() + AUTO_DISCOVER_BUDGET_S + CLAIM_REAP_BUDGET.as_secs();
    // A dry run on the iMac took 188 s on 2026-12-09, so budgets plus the
    // unbudgeted gh reads must leave at least this much of the 600 s bound.
    assert!(
        budgeted * 2 < LEG_TIMEOUT_S,
        "{budgeted}s of budgeted reconcile phases leaves too little of the {LEG_TIMEOUT_S}s leg bound"
    );
}
