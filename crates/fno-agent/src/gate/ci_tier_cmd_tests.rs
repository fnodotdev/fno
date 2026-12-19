use super::*;

#[test]
fn show_reads_the_pass_row_into_the_answer() {
    let row = json!({"ts": "2026-11-08T12:00:00Z", "data": {
            "slots": 5, "gates": 1,
            "active": [4504, 4499],
            "ranked": [{"pr": 4504, "branch": "a"}, {"pr": 4499, "branch": "b"}],
            "cancelled": [], "rerun": []}});
    let now = crate::ci_cadence::ts_ms(&row).unwrap();
    let payload = show_payload(true, Some(&row), "fnodotdev/fno", now);
    assert_eq!(payload.get("enabled"), Some(&json!(true)));
    assert_eq!(payload.get("slug"), Some(&json!("fnodotdev/fno")));
    let last_pass = payload.get("last_pass").unwrap();
    assert_eq!(last_pass.get("slots"), Some(&json!(5)));
    assert_eq!(last_pass.get("active"), Some(&json!([4504, 4499])));
    assert_eq!(last_pass.get("age_ms"), Some(&json!(0)));
    assert_eq!(last_pass.get("live"), Some(&json!(true)));
    assert_eq!(payload.get("note"), None);
}

#[test]
fn promote_refuses_an_off_tier_and_p0_and_bumps_one_step() {
    let refusal = promote_plan(false, "x-aaaa", Some("p2")).unwrap_err();
    assert!(refusal.contains("ci_tier.enabled"), "{refusal}");
    let refusal = promote_plan(true, "x-aaaa", Some("p0")).unwrap_err();
    assert!(
        refusal.contains("p0") && refusal.contains("x-aaaa"),
        "{refusal}"
    );
    // An absent priority reads as the defaulted p2.
    assert_eq!(
        promote_plan(true, "x-aaaa", None).unwrap(),
        ("p2".into(), "p1".into())
    );
    assert_eq!(
        promote_plan(true, "x-aaaa", Some("p3")).unwrap(),
        ("p3".into(), "p2".into())
    );
}
