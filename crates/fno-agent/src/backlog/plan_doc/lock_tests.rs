use super::*;

fn tmp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fno-plan-doc-lock-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn nested_acquire_from_same_process_times_out() {
    // flock is per-fd: a second fd on the same lockfile cannot get LOCK_EX.
    let dir = tmp_dir("nested");
    let plan = dir.join("plan.md");
    fs::write(&plan, "x").unwrap();
    let _outer = PlanDocLock::acquire(&plan, Duration::from_secs(2)).unwrap();
    let nested = match PlanDocLock::acquire(&plan, Duration::from_millis(100)) {
        Err(e) => e,
        Ok(_) => panic!("nested acquire should have timed out"),
    };
    assert!(nested.contains("busy"));
}
