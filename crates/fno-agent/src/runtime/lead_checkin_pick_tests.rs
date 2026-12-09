use super::*;

fn bp(target_ready: &[&str]) -> Value {
    json!({"starts": [], "target_ready": target_ready, "plan_ready": [], "skips": []})
}

fn at<'a>(data: &'a Map<String, Value>, key: &str) -> &'a Value {
    data.get(key).unwrap_or(&Value::Null)
}

/// A seat entry offers its scope's seat command, before any start line:
/// seating precedes building in the pick order.
fn a_seat_entry_offers_the_seat_command_first() {
    let bp = json!({
        "seat_leads": [{"scope": "x-eSeat", "children": ["x-seat1"]}],
        "starts": ["x-1"],
        "target_ready": [],
        "plan_ready": [],
        "skips": [],
    });
    let mut data = Map::new();
    annotate(&mut data, Some(&bp), None, None, None);
    assert_eq!(
        *at(&data, "pick_offered"),
        "fno agent spawn --as thread --promote x-eSeat \"/fno:lead\""
    );
    assert_eq!(*at(&data, "pick_node"), "x-eSeat");
}

/// One collected test for the pick: the test-audit scope of this path
/// admits no new declaration. The seat entry and the drained beat's offer
/// run at the end under their own names.
#[test]
fn an_offer_is_reactive_until_taken_or_answered() {
    let mut data = Map::new();
    annotate(&mut data, Some(&bp(&["x-aaaa"])), None, None, None);
    assert_eq!(
        *at(&data, "pick_offered"),
        "fno agent spawn \"/fno:target x-aaaa\""
    );
    assert!(!data.contains_key("reactive"));

    let prior = json!({"pick_offered": "c", "pick_node": "x-aaaa"});
    let mut open = Map::new();
    annotate(&mut open, Some(&bp(&["x-aaaa"])), Some(&prior), None, None);
    assert_eq!(*at(&open, "reactive"), true);
    assert!(lines(&open).concat().contains("went untaken"));

    let mut gone = Map::new();
    annotate(&mut gone, Some(&bp(&["x-bbbb"])), Some(&prior), None, None);
    assert_eq!(*at(&gone, "reactive"), false);
    let mut answered = Map::new();
    annotate(
        &mut answered,
        Some(&bp(&["x-aaaa"])),
        Some(&prior),
        Some("planned it"),
        None,
    );
    assert_eq!(*at(&answered, "reactive"), false);
    assert_eq!(*at(&answered, "pick"), "planned it");
    a_seat_entry_offers_the_seat_command_first();
    an_adjacent_offer_is_never_the_pick_and_a_declined_pick_stays_answered();
    a_failed_blueprint_reading_names_the_failure_instead_of_dropping_the_line();
}

/// A failed blueprint reading renders its failure instead of dropping
/// the pick line silently: the beat measured nothing, so the line names
/// why and offers nothing, and a beat with no blueprint reading at all
/// still claims no keys (measured 2026-11-28).
fn a_failed_blueprint_reading_names_the_failure_instead_of_dropping_the_line() {
    let mut failed = Map::new();
    annotate(
        &mut failed,
        None,
        None,
        None,
        Some("unplanned queue over_budget: boom"),
    );
    assert_eq!(
        lines(&failed),
        vec!["pick: blueprint reader failed (unplanned queue over_budget: boom)".to_string()]
    );
    assert!(at(&failed, "pick_offered").is_null());
    assert!(at(&failed, "pick_node").is_null());
    let mut unmeasured = Map::new();
    annotate(&mut unmeasured, None, None, None, None);
    assert!(lines(&unmeasured).is_empty());
    assert!(!unmeasured.contains_key("pick_offered"));
}

/// An adjacent offer sits outside the scope, so it is never the pick: the
/// pick stays null and reads the skip. A declined pick (answered with
/// `--pick` while still startable) stays answered on every later beat.
fn an_adjacent_offer_is_never_the_pick_and_a_declined_pick_stays_answered() {
    let reading = json!({
        "starts": [],
        "offers": [{"id": "x-out", "command": "/target"}],
        "target_ready": [],
        "plan_ready": [],
        "skips": [],
    });
    let mut data = Map::new();
    annotate(&mut data, Some(&reading), None, None, None);
    assert!(at(&data, "pick_offered").is_null());
    assert!(at(&data, "pick_node").is_null());

    let prior = json!({"pick_offered": "c", "pick_node": "x-aaaa"});
    let mut declined = Map::new();
    annotate(
        &mut declined,
        Some(&bp(&["x-aaaa", "x-bbbb"])),
        Some(&prior),
        Some("declined: out of scope"),
        None,
    );
    assert_eq!(*at(&declined, "pick_answered"), json!(["x-aaaa"]));
    assert_eq!(*at(&declined, "pick_node"), "x-bbbb");
    let next = Value::Object(declined);
    let mut later = Map::new();
    annotate(&mut later, Some(&bp(&["x-aaaa"])), Some(&next), None, None);
    assert!(at(&later, "pick_offered").is_null());
    assert_eq!(*at(&later, "pick_answered"), json!(["x-aaaa"]));
    // The node leaves the offers (started), then returns: it offers again.
    let gone = Value::Object(later);
    let mut left = Map::new();
    annotate(&mut left, Some(&bp(&[])), Some(&gone), None, None);
    assert_eq!(*at(&left, "pick_answered"), json!([]));
    let mut back = Map::new();
    annotate(
        &mut back,
        Some(&bp(&["x-aaaa"])),
        Some(&Value::Object(left)),
        None,
        None,
    );
    assert_eq!(*at(&back, "pick_node"), "x-aaaa");

    let mut none = Map::new();
    annotate(&mut none, Some(&bp(&[])), None, None, None);
    assert!(at(&none, "pick_offered").is_null());
    assert_eq!(
        lines(&none),
        vec!["pick: none offered (nothing startable in scope)".to_string()]
    );
}
