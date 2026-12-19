use super::*;

#[test]
fn where_line_pins_the_printed_format() {
    assert_eq!(
        where_line("fno", Path::new("/Users/x/.fno/logs/debug.log")),
        "fno: debug log: /Users/x/.fno/logs/debug.log"
    );
    assert_eq!(
        where_line("fno-agent", Path::new("/tmp/debug.log")),
        "fno-agent: debug log: /tmp/debug.log"
    );
}

#[test]
fn debug_key_reads_only_a_real_bool_and_reads_a_failure_as_off() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "debug = true\n").unwrap();
    assert!(bool_at(&path));
    std::fs::write(&path, "debug = false\n").unwrap();
    assert!(!bool_at(&path));
    std::fs::write(&path, "debug = \"yes\"\n").unwrap();
    assert!(!bool_at(&path), "a non-bool value reads as off");
    std::fs::write(&path, "not toml at all [[[ ").unwrap();
    assert!(!bool_at(&path), "a parse failure reads as off");
    assert!(!bool_at(&dir.path().join("missing.toml")));
}

#[test]
fn note_appends_under_the_lock_and_rotates_at_the_cap() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("logs/debug.log");
    note_always(&path, "fno", "start one");
    note_always(&path, "fno", "start two");
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(text.lines().count(), 2, "one line per note");
    for line in text.lines() {
        let (stamp, rest) = line.split_once(' ').unwrap();
        assert!(chrono::DateTime::parse_from_rfc3339(stamp).is_ok());
        assert!(rest.starts_with("fno "));
    }
    let big = "x".repeat(CAP as usize);
    std::fs::write(&path, &big).unwrap();
    note_always(&path, "fno", "after rotation");
    assert!(dir.path().join("logs/debug.log.1").exists());
    let fresh = std::fs::read_to_string(&path).unwrap();
    assert!(fresh.contains("after rotation"));
    assert!(!fresh.contains(&big), "the full generation moved to .1");
    note_always(&dir.path().join("no/dir/debug.log"), "fno", "unwritable");
}
