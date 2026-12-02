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
    a_drained_beats_offer_is_the_pick();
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

/// A drained beat's offer is the pick: the pick names the offered node
/// with the command that starts it. With no offer the pick stays null.
fn a_drained_beats_offer_is_the_pick() {
    let reading = json!({
        "starts": [],
        "offers": [{"id": "x-out", "command": "/target"}],
        "target_ready": [],
        "plan_ready": [],
        "skips": [],
    });
    let mut data = Map::new();
    annotate(&mut data, Some(&reading), None, None, None);
    assert_eq!(
        *at(&data, "pick_offered"),
        "fno agent spawn \"/fno:target x-out\""
    );
    assert_eq!(*at(&data, "pick_node"), "x-out");

    // A blueprint offer keeps the `start` word the pick line prints.
    let mut plan = Map::new();
    let reading = json!({"offers": [{"id": "x-plan", "command": "/blueprint"}]});
    annotate(&mut plan, Some(&reading), None, None, None);
    assert_eq!(
        *at(&plan, "pick_offered"),
        "start /fno:blueprint subagent x-plan"
    );

    let mut none = Map::new();
    annotate(&mut none, Some(&bp(&[])), None, None, None);
    assert!(at(&none, "pick_offered").is_null());
    assert_eq!(
        lines(&none),
        vec!["pick: none offered (nothing startable in scope)".to_string()]
    );
}
