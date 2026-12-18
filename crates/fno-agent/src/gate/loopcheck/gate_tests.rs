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

#[test]
fn fidelity_memo_reuses_a_decision_until_the_journal_moves() {
    let key = |len| FidelityKey {
        plan_path: "memo-test-plan.md".into(),
        cwd: PathBuf::from("/memo-test"),
        since_days: 180,
        journal: Some((len, None)),
    };
    let now = std::time::Instant::now();
    let mut computes = 0;
    for len in [1, 1, 2] {
        memoized_fidelity(key(len), now, || {
            computes += 1;
            json!({"refused": false})
        });
    }
    assert_eq!(computes, 2);
}
