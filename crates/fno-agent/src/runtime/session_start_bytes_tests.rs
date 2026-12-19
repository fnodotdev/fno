use super::*;

#[test]
fn sums_the_user_claude_md_and_its_import() {
    let home = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(home.path().join(".claude")).unwrap();
    std::fs::write(home.path().join(".claude/CLAUDE.md"), "abc\n@RTK.md\n").unwrap();
    std::fs::write(home.path().join(".claude/RTK.md"), "wxyz").unwrap();
    assert_eq!(user_claude_md_bytes(home.path()), 16); // 12 (CLAUDE.md) + 4 (RTK.md)
}

#[test]
fn sums_every_md_file_in_the_user_rules_dir() {
    let home = tempfile::tempdir().expect("tempdir");
    let rules = home.path().join(".claude/rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("fno-decisions.md"), "abcde").unwrap();
    std::fs::write(rules.join("other.md"), "xyz").unwrap();
    std::fs::write(rules.join("note.txt"), "ignored").unwrap();
    assert_eq!(rules_dir_bytes(home.path()), 8);
    assert_eq!(rules_dir_bytes(&home.path().join("none")), 0);
}

#[test]
fn missing_gate_bytes_is_a_usage_error() {
    assert_eq!(run_session_start_bytes(&[]), 2);
}
