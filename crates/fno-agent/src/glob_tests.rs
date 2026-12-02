use super::fnmatch;

#[test]
fn star_crosses_slashes_and_question_marks_one_char() {
    assert!(fnmatch("crates/fno/src/lib.rs", "crates/**/*.rs"));
    assert!(fnmatch("a/b/c", "a/*"));
    assert!(fnmatch("cli/src/fno/backlog/law.py", "cli/src/fno/*.py"));
    assert!(!fnmatch("abc", "a?"));
}

#[test]
fn classes_range_negate_and_read_unterminated_as_literal() {
    assert!(fnmatch("d1", "d[0-9]"));
    assert!(!fnmatch("dx", "d[0-9]"));
    assert!(fnmatch("dx", "d[!0-9]"));
    assert!(fnmatch("a[b", "a[b"));
    assert!(!fnmatch("a[b", "a["));
}
