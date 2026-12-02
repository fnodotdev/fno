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
