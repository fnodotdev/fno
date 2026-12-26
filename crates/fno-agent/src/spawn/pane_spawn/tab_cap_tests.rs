use super::is_tab_cap_refusal;

#[test]
fn tab_full_falls_back_only_for_the_tab_scope() {
    assert!(is_tab_cap_refusal(
        "process admission refused: count=4 ceiling=4 scope=tab reason=over-limit"
    ));
    assert!(!is_tab_cap_refusal(
        "process admission refused: count=24 ceiling=23 scope=fleet reason=over-limit"
    ));
    assert!(!is_tab_cap_refusal("no such session"));
}
