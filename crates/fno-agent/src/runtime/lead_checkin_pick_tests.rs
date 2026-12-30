use super::*;

fn bp(target_ready: &[&str]) -> Value {
    json!({"starts": [], "target_ready": target_ready, "plan_ready": [], "skips": []})
}

fn start(id: &str) -> String {
    format!("fno agent spawn \"/fno:target {id}\"")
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
    annotate(&mut data, Some(&bp), None, None, None, &[]);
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
    annotate(&mut data, Some(&bp(&["x-aaaa"])), None, None, None, &[]);
    assert_eq!(
        *at(&data, "pick_offered"),
        "fno agent spawn \"/fno:target x-aaaa\""
    );
    assert!(!data.contains_key("reactive"));
    let graph = vec![json!({"id": "x-aaaa", "title": "Ship | readable reports"})];
    let rendered = titled_lines(&data, Ok(&graph)).join("\n");
    assert!(rendered.contains("| node | title |"));
    assert!(rendered.contains("| x-aaaa | Ship \\| readable reports |"));
    assert!(titled_lines(&data, Ok(&[]))
        .join("\n")
        .contains("| x-aaaa | - |"));
    assert!(titled_lines(&data, Err("offline"))
        .join("\n")
        .contains("READER FAILED pick titles: offline"));

    let prior = json!({"pick_offered": start("x-aaaa"), "pick_node": "x-aaaa"});
    let mut open = Map::new();
    annotate(
        &mut open,
        Some(&bp(&["x-aaaa"])),
        Some(&prior),
        None,
        None,
        &[],
    );
    assert_eq!(*at(&open, "reactive"), true);
    assert!(lines(&open).concat().contains("went untaken"));

    let mut gone = Map::new();
    annotate(
        &mut gone,
        Some(&bp(&["x-bbbb"])),
        Some(&prior),
        None,
        None,
        &[],
    );
    assert_eq!(*at(&gone, "reactive"), false);
    let mut answered = Map::new();
    annotate(
        &mut answered,
        Some(&bp(&["x-aaaa"])),
        Some(&prior),
        Some("planned it"),
        None,
        &[],
    );
    assert_eq!(*at(&answered, "reactive"), false);
    assert_eq!(*at(&answered, "pick"), "planned it");
    a_seat_entry_offers_the_seat_command_first();
    an_outside_offer_is_the_pick_and_an_answer_ends_after_a_day();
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
        &[],
    );
    assert_eq!(
        lines(&failed),
        vec!["pick: blueprint reader failed (unplanned queue over_budget: boom)".to_string()]
    );
    assert!(at(&failed, "pick_offered").is_null());
    assert!(at(&failed, "pick_node").is_null());
    let mut unmeasured = Map::new();
    annotate(&mut unmeasured, None, None, None, None, &[]);
    assert!(lines(&unmeasured).is_empty());
    assert!(!unmeasured.contains_key("pick_offered"));
}

/// A drained beat's first outside offer is the pick. An answer keeps its
/// start off the pick for a day, then the start is offered again; a row of
/// the older shape, with no time, reads expired.
fn an_outside_offer_is_the_pick_and_an_answer_ends_after_a_day() {
    let reading = json!({
        "starts": [],
        "offers": [{"id": "x-out", "command": "/target"}],
        "target_ready": [],
        "plan_ready": [],
        "skips": [],
    });
    let mut data = Map::new();
    annotate(&mut data, Some(&reading), None, None, None, &[]);
    assert_eq!(*at(&data, "pick_offered"), start("x-out"));
    assert_eq!(*at(&data, "pick_node"), "x-out");

    // Eight startable rows, every one answered: the line says so.
    let nodes = ["x-1", "x-2", "x-3", "x-4", "x-5", "x-6", "x-7", "x-8"];
    let old: Vec<Value> = nodes
        .iter()
        .map(|n| json!({"node": n, "command": start(n), "ts": 1_000}))
        .collect();
    let previous = json!({
        "pick_answered": old, "pick_node": "x-1", "pick_offered": start("x-1"),
    });
    let free = |_: &str| false;
    let held = settled(Some(&previous), None, 1_000 + 3_600, free);
    let mut none = Map::new();
    annotate(
        &mut none,
        Some(&bp(&nodes)),
        Some(&previous),
        None,
        None,
        &held,
    );
    assert!(at(&none, "pick_offered").is_null());
    assert_eq!(*at(&none, "reactive"), false);
    assert!(
        lines(&none)
            .concat()
            .contains("answered in the last day: x-1"),
        "{none:?}"
    );

    let many: Vec<Value> = (0..30)
        .map(|i| {
            let id = format!("x-{i}");
            json!({"node": id, "command": start(&format!("x-{i}")), "ts": 1_000})
        })
        .collect();
    let many_previous = json!({"pick_answered": many});
    assert_eq!(settled(Some(&many_previous), None, 4_600, free).len(), 30);

    // A day later the first is offered again, unless this beat answers it.
    let later = 1_000 + ANSWER_HOLD_S;
    assert_eq!(settled(Some(&previous), None, later, free), vec![]);
    let answered = settled(Some(&previous), Some("declined"), later, free);
    let mut next = Map::new();
    annotate(
        &mut next,
        Some(&bp(&nodes)),
        Some(&previous),
        Some("declined"),
        None,
        &answered,
    );
    assert_eq!(*at(&next, "pick_node"), "x-2");
    assert_eq!(
        *at(&next, "pick_answered"),
        json!([{"node": "x-1", "command": start("x-1"), "ts": later}])
    );
    // A node a worker took is forgotten, so a dead worker returns it.
    let spawned = settled(Some(&previous), Some("spawned"), later, |_| true);
    assert_eq!(spawned, vec![]);
    let legacy = json!({"pick_answered": ["x-1"]});
    assert_eq!(settled(Some(&legacy), None, later, free), vec![]);

    let mut empty = Map::new();
    annotate(&mut empty, Some(&bp(&[])), None, None, None, &[]);
    assert_eq!(
        lines(&empty),
        vec!["pick: none offered (nothing startable in scope)".to_string()]
    );
}

#[test]
fn old_unlinked_nodes_warn_before_spawn() {
    let now = chrono::DateTime::parse_from_rfc3339("2026-12-22T00:00:00Z")
        .unwrap()
        .timestamp();
    for (created, pr, expected) in [
        ("2026-11-09T00:00:00Z", json!(null), Some(43)),
        ("2026-11-13T00:00:00Z", json!(null), Some(39)),
        ("2026-12-08T00:00:00Z", json!(null), None),
        ("2026-12-07T00:00:00Z", json!(12), None),
        ("invalid", json!(null), None),
    ] {
        let row = json!({"created_at": created, "pr_number": pr});
        assert_eq!(
            super::premise_warning(&row, now),
            expected.map(|days| format!("filed {days}d ago; verify the premise before spawn"))
        );
    }
    premise_warning_reaches_pick_and_offer_lines();
}

fn premise_warning_reaches_pick_and_offer_lines() {
    let row = json!({"id": "old", "title": "old bug", "created_at": "2020-01-01T00:00:00Z"});
    let data = serde_json::from_value(json!({"pick_node": "old", "pick_line": "pick: start old"}))
        .unwrap();
    assert!(titled_lines(&data, Ok(&[row]))
        .first()
        .is_some_and(|line| line.contains("verify the premise before spawn")));
    let lines = crate::lead_checkin_blueprint::render_lines(&json!({"offers": [{
        "id": "old", "command": "/target", "premise_warning": "filed 43d ago; verify the premise before spawn"
    }]}));
    assert!(lines.iter().any(|line| line.starts_with("  offer:")
        && line.contains("filed 43d ago; verify the premise before spawn")));
}
