use super::*;

const KEY: &str = "c79bce5b-1682-4a8c-97f4-d6254cf18112";

#[test]
fn only_spawned_non_driven_valid_key_sessions_record() {
    assert_eq!(should_record(true, false, Some(KEY)), Some(KEY));
    // The operator's own terminal /target and a loop-run child are never
    // receipt writers: the driver owns its lifecycle, the operator is
    // present.
    assert_eq!(should_record(false, false, Some(KEY)), None);
    assert_eq!(should_record(true, true, Some(KEY)), None);
    // A malformed manifest must never write outside the receipt dir.
    assert_eq!(should_record(true, false, Some("../../etc/passwd")), None);
    assert_eq!(should_record(true, false, Some("a/b")), None);
    assert_eq!(should_record(true, false, Some("")), None);
}

#[test]
fn write_read_remove_roundtrip() {
    let tmp = std::env::temp_dir().join(format!("fno-tr-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = AgentsHome::at(&tmp);

    let p = write_receipt(&home, KEY, "DonePRGreen").unwrap();
    assert!(p.exists());

    let keys = read_keys(&home.terminal_runs_dir());
    assert!(keys.contains(KEY));

    remove_receipt(&home, KEY);
    assert!(read_keys(&home.terminal_runs_dir()).is_empty());
    // Removing again is a no-op (NotFound).
    remove_receipt(&home, KEY);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn missing_dir_reads_as_empty_set() {
    let tmp = std::env::temp_dir().join(format!("fno-tr-missing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    assert!(read_keys(&tmp.join("nope")).is_empty());
}
