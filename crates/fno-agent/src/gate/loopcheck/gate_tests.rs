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
fn held_rows_read_once_per_store_stamp_and_never_hold_a_failed_read() {
    static SLOT: std::sync::Mutex<Option<Held>> = std::sync::Mutex::new(None);
    let path = Path::new("/held-rows-test");
    let stamp = |n: u64| vec![Some((std::time::UNIX_EPOCH, n))];
    let mut reads = 0;
    for n in [1, 1, 2] {
        held_rows(&SLOT, path, stamp(n), || {
            reads += 1;
            Some(vec![json!({"n": n})])
        });
    }
    assert_eq!(reads, 2);
    let failed = held_rows(&SLOT, path, stamp(3), || None);
    assert!(failed.is_empty());
    let again = held_rows(&SLOT, path, stamp(3), || Some(vec![json!(1)]));
    assert_eq!(again.len(), 1);
}
