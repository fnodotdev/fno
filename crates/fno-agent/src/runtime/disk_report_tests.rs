use super::*;

#[test]
fn report_pins_four_classes_and_finds_a_store_row() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let base = std::env::temp_dir().join(format!("fno-disk-report-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let pins = [
        ("FNO_AGENT_HOME", "home"),
        ("FNO_CACHE_HOME", "cache"),
        ("FNO_DATA_HOME", "data"),
        ("FNO_STATE_HOME", "state"),
    ];
    for (key, leaf) in pins {
        std::fs::create_dir_all(base.join(leaf)).unwrap();
        std::env::set_var(key, base.join(leaf));
    }
    let facts = base.join("cache/gh-facts");
    std::fs::create_dir_all(&facts).unwrap();
    std::fs::write(facts.join("old-row.json"), "12345678\n").unwrap();
    let report = disk_report_with_budget(Duration::from_secs(DISK_WALK_BUDGET_SECS));
    for (key, _) in pins {
        std::env::remove_var(key);
    }
    assert_eq!(report["classes"].as_array().map(Vec::len), Some(4));
    let rows = report["stores"].as_array().unwrap();
    let gh = rows
        .iter()
        .find(|r| r["store"] == "gh-facts")
        .expect("gh-facts row");
    assert!(gh["bytes"].as_u64().unwrap() >= 8, "{gh}");
    assert!(!gh["verdict"].as_str().unwrap().contains("partial"));
    std::fs::remove_dir_all(&base).ok();
}

#[test]
fn an_expired_budget_marks_rows_and_returns_fast() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let base = std::env::temp_dir().join(format!("fno-disk-budget-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let pins = [
        ("FNO_AGENT_HOME", "home"),
        ("FNO_CACHE_HOME", "cache"),
        ("FNO_DATA_HOME", "data"),
        ("FNO_STATE_HOME", "state"),
    ];
    for (key, leaf) in pins {
        std::fs::create_dir_all(base.join(leaf)).unwrap();
        std::env::set_var(key, base.join(leaf));
    }
    // A zero budget expires at construction: the config row's upfront
    // expiry seed marks it no matter how fast the machine runs the
    // empty walks.
    let report = disk_report_with_budget(Duration::ZERO);
    for (key, _) in pins {
        std::env::remove_var(key);
    }
    let rows = report["classes"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    let marked = rows
        .iter()
        .filter(|r| {
            let v = r["verdict"].as_str().unwrap_or("");
            v.contains("partial") || v.contains("skipped")
        })
        .count();
    assert!(marked >= 1, "no row names the budget: {rows:?}");
    let store_rows = report["stores"].as_array().unwrap();
    let strays = store_rows.iter().find(|r| r["store"] == "strays").unwrap();
    assert!(
        strays["verdict"].as_str().unwrap().contains("skipped"),
        "{strays}"
    );
    std::fs::remove_dir_all(&base).ok();
}
