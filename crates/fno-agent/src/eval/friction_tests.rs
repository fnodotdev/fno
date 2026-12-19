use super::*;

const SID: &str = "cccccccc-3333-4333-8333-333333333333";

struct World {
    _dir: tempfile::TempDir,
    events: PathBuf,
    graph: PathBuf,
    friction: PathBuf,
}

fn world(nodes: &[Value]) -> World {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    crate::graph_store::seed_rows_with_slugs(&graph, nodes).unwrap();
    World {
        events: dir.path().join("events.jsonl"),
        friction: dir.path().join("friction"),
        graph,
        _dir: dir,
    }
}

/// A row the store can represent: a row missing a required field is
/// parked in nodes_raw, which the match never reads.
fn node(id: &str, title: &str, status: &str) -> Value {
    json!({
        "id": id, "slug": id, "title": title, "type": "feature",
        "status": status, "priority": "p2", "domain": "code",
        "created_at": "2026-09-11T00:00:00+00:00"
    })
}

fn help<'a>(reason: &'a str) -> FrictionInput<'a> {
    FrictionInput {
        harness_session: Some(SID),
        node: Some("zz-0001"),
        harness: Some("codex"),
        origin: Origin::Help,
        key: reason.to_string(),
        gate: None,
        pr: None,
        head_sha: None,
        stage: None,
        reason,
        evidence: reason,
    }
}

fn rows(w: &World) -> Vec<Value> {
    let _ = crate::event_store::import_all(&w.events);
    crate::event_store::query_events(
        &w.events,
        &crate::event_store::EventQuery {
            types: vec!["friction".into()],
            ..Default::default()
        },
    )
    .unwrap()
    .iter()
    .map(|r| serde_json::from_str(&r.line).unwrap())
    .collect()
}

fn go(w: &World, input: &FrictionInput<'_>, enabled: bool) -> Option<&'static str> {
    let sinks = Sinks {
        project: &w.events,
        global: &w.events,
    };
    record_with(&sinks, input, &w.graph, &w.friction, enabled)
}

#[test]
fn a_match_offers_open_nodes_once_and_never_the_working_node() {
    let w = world(&[
        node("zz-0001", "keeper lock hangs cargo test", "ready"),
        node("zz-0002", "keeper lock hangs cargo test runs", "ready"),
        node("zz-0003", "keeper lock hangs cargo", "done"),
        node("zz-0004", "unrelated lock", "ready"),
    ]);
    let input = help("cargo keeper lock hangs the test run");
    assert_eq!(go(&w, &input, true), Some("offered"));
    let row = &rows(&w)[0];
    assert_eq!(row["data"]["candidates"], json!(["zz-0002"]));
    let offer = std::fs::read_to_string(w.friction.join(format!("{SID}.offer"))).unwrap();
    assert!(
        offer.contains("zz-0002") && offer.contains("--friction"),
        "{offer}"
    );
    // The same fingerprint from a new row source still debounces in the ledger.
    let ledger = Ledger::read(&w.friction, SID);
    assert!(ledger.knows(&fingerprint(Origin::Help, &input.key)));
}

#[test]
fn the_cap_and_the_debounce_refuse_before_any_read() {
    let w = world(&[]);
    let mut ledger = Ledger::default();
    ledger
        .seen
        .push(json!(fingerprint(Origin::Help, "seen before signal")));
    ledger.write(&w.friction, SID).unwrap();
    assert_eq!(go(&w, &help("seen before signal"), true), Some("debounce"));
    for i in 0..MAX_OFFERS {
        ledger.offers.push(json!({"fingerprint": format!("f{i}")}));
    }
    ledger.write(&w.friction, SID).unwrap();
    assert_eq!(go(&w, &help("a fresh signal arrives"), true), Some("cap"));
    assert!(!w.friction.join(format!("{SID}.offer")).exists());
}
