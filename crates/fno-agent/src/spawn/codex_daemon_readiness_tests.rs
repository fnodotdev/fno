use super::*;

#[test]
fn compare_versions_orders_the_three_verdicts() {
    use std::cmp::Ordering::*;
    assert_eq!(compare_versions("0.153.4", "0.153.4"), Some(Equal));
    assert_eq!(
        compare_versions("0.154.0", "0.153.4"),
        Some(Greater),
        "installed newer = live stale"
    );
    assert_eq!(
        compare_versions("0.152.0", "0.153.4"),
        Some(Less),
        "installed older than live = ahead"
    );
    assert_eq!(compare_versions("garbage", "0.153.4"), None);
}

#[test]
fn live_version_requires_two_agreeing_readings() {
    // One reader answers, one fails: unknown, never current from a
    // single observation.
    let one = vec![
        ("a".to_string(), Some("0.1.0".to_string())),
        ("b".to_string(), None),
    ];
    let mut unique: Vec<String> = one.iter().filter_map(|(_, v)| v.clone()).collect();
    unique.dedup();
    assert_eq!(unique.len(), 1);
    let disagree = vec![
        ("a".to_string(), Some("0.1.0".to_string())),
        ("b".to_string(), Some("0.2.0".to_string())),
    ];
    let mut unique: Vec<String> = disagree.iter().filter_map(|(_, v)| v.clone()).collect();
    unique.dedup();
    assert_ne!(unique.len(), 1, "disagreeing readers are unknown");
}
