use super::*;

#[test]
fn decide_routes_by_registration_then_mail_health() {
    let rows = vec![
        json!({"name": "vellum", "fno_id": "s-vellum", "harness_session_id": "s-vellum"}),
        json!({"name": "candor", "fno_id": "s-candor", "aliases": ["cor"]}),
    ];
    // A registry name denies when mail is healthy.
    assert!(matches!(decide("vellum", &rows, None), Decision::Deny));
    // An alias denies too.
    assert!(matches!(decide("cor", &rows, None), Decision::Deny));
    // A session id denies.
    assert!(matches!(decide("s-candor", &rows, None), Decision::Deny));
    // A teammate name, `main`, or an in-process agent id allows.
    assert!(matches!(
        decide("main", &rows, None),
        Decision::AllowNotRegistered
    ));
    assert!(matches!(
        decide("researcher", &rows, None),
        Decision::AllowNotRegistered
    ));
    assert!(matches!(
        decide("", &rows, None),
        Decision::AllowNotRegistered
    ));
    // A registry row with mail failing is the journalled outage fallback.
    assert!(matches!(
        decide("vellum", &rows, Some("registry unreadable".into())),
        Decision::AllowFallback(_)
    ));
}
