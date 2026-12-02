use super::*;

#[test]
fn the_domain_guard_refuses_paths_and_traversal() {
    assert!(safe_domain("code").is_ok());
    assert!(safe_domain("a/b").is_err());
    assert!(safe_domain("..").is_err());
    assert!(safe_domain("").is_err());
}
