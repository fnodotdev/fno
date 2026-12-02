use super::*;

#[test]
fn the_reading_names_what_no_keep_row_carries_unknown_first() {
    let names = ["db", "config.toml.bak-1", "bus", "stray.out", "agents"]
        .map(String::from)
        .to_vec();
    let rep = report_of(names);
    assert_eq!(
        rep.entries,
        vec!["stray.out".to_string(), "bus".to_string()]
    );
    assert_eq!(rep.count, 2);
}

#[test]
fn a_failed_root_read_is_a_refusal_not_a_zero() {
    let file = std::env::temp_dir().join(format!("fno-drift-file-{}", std::process::id()));
    let _ = std::fs::remove_file(&file);
    std::fs::write(&file, b"x").unwrap();
    // A root under a regular FILE is unreadable: read_dir refuses, so the
    // reading is a refusal, never a silent zero.
    let report = drift_report(&file.join("root"));
    let _ = std::fs::remove_file(&file);
    assert!(report.is_err());
}
