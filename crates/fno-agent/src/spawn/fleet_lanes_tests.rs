use super::*;

#[test]
fn the_census_splits_the_roster_into_leads_and_workers() {
    let team = json!({"summary": {"total": 2}, "conflicts": [{"scope": "alpha"}]});
    let probe = json!({"warnings": ["stale stamp"], "share": {"share": 3}});
    let census = census_of(None, Some(5), &team, &probe, 7);
    assert_eq!(census["leads"], 2);
    assert_eq!(census["workers"], 3);
    assert_eq!(census["lead_conflicts"], 1);
    assert_eq!(census["gate_notes"], json!(["stale stamp"]));
    assert_eq!(census["share"], json!({"share": 3}));

    let unread = census_of(
        None,
        Some(5),
        &json!({"summary": {"total": null}}),
        &json!({}),
        7,
    );
    assert!(unread["leads"].is_null() && unread["workers"].is_null());
    assert!(unread["lead_conflicts"].is_null());
    assert_eq!(unread["gate_notes"], json!([]));
}

#[test]
fn the_no_swap_memory_value_reports_used_not_the_free_percentage() {
    // Live read: 15.10M used pages of 4096 B on a 128 GiB machine, where
    // memory_pressure said 93 percent free.
    let used_gb = 15_103_393.0 * 4096.0 / 1e9;
    let value = used_to_memory_value(used_gb, 137.438_953_472);
    assert_eq!(value["free_fraction"], json!(0.55));
    assert_eq!(value["available_gb"], json!(75.6));
}
