use super::*;

#[test]
fn plan_key_scopes_by_last_two_segments() {
    assert_eq!(
        gate_plan_key("/a/plans/p.md", Some("widget")),
        Some("widget::plans/p.md".to_string())
    );
    assert_eq!(
        gate_plan_key("/a/plans/p.md#group-g2", Some("widget")),
        Some("widget::plans/p.md".to_string())
    );
    assert_eq!(gate_plan_key("p.md", None), Some("::p.md".to_string()));
    assert_eq!(gate_plan_key("", Some("w")), None);
}
