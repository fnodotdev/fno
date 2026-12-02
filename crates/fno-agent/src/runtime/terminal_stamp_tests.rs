use super::*;

#[test]
fn stamp_and_read_round_trip_through_a_pinned_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state").join("terminal-app");
    stamp_terminal(&path, "ghostty");
    assert_eq!(read_raw(&path).as_deref(), Some("ghostty"));
}

#[test]
fn an_empty_term_program_never_overwrites_the_stamp() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("terminal-app");
    stamp_terminal(&path, "  ");
    assert_eq!(read_raw(&path), None);
    stamp_terminal(&path, "iTerm.app");
    assert_eq!(read_raw(&path).as_deref(), Some("iTerm.app"));
}
