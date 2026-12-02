use super::*;

#[test]
fn guard_returns_base_unchanged() {
    std::env::set_var("FNO_NUDGE_DISABLED", "1");
    let out = append_inbox_nudge("continue working", Path::new("/tmp"), "sess-1");
    assert_eq!(out, "continue working");
}
