use super::*;

const NOW: &str = "2026-11-21T00:00:00Z";

fn now() -> i64 {
    epoch(NOW).unwrap()
}

fn turn(session: &str, id: &str, ts: &str, text: &str) -> AskTurn {
    AskTurn {
        session_id: session.into(),
        name: session.into(),
        turn_id: id.into(),
        ts: ts.into(),
        typed_text: text.into(),
        reply_excerpt: String::new(),
        state: "answered",
        project: "p".into(),
        transcript: "t".into(),
        after_question: false,
    }
}

fn node(id: &str, status: &str, completed_at: Option<&str>, touched: &str) -> NodeFacts {
    NodeFacts {
        id: id.into(),
        status: Some(status.into()),
        completed_at: completed_at.map(str::to_string),
        touched_at: Some(touched.into()),
        ..Default::default()
    }
}

fn acks(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(t, n)| (t.to_string(), n.to_string()))
        .collect()
}

/// AC2-HP and the rank order: one ask typed in three sessions, acked to
/// one node that has not moved, is one row counted three times and
/// ranked above a younger single ask.
#[test]
fn three_sessions_one_node_fold_to_one_row_ranked_first() {
    let turns = [
        turn(
            "s1",
            "t1",
            "2026-11-10T00:00:00Z",
            "make the board show my repeated asks",
        ),
        turn(
            "s2",
            "t2",
            "2026-11-12T00:00:00Z",
            "please the board needs my repeated asks",
        ),
        turn(
            "s2",
            "t3",
            "2026-11-12T01:00:00Z",
            "and a count beside each repeated ask",
        ),
        turn(
            "s3",
            "t4",
            "2026-11-15T00:00:00Z",
            "where is the repeated asks board",
        ),
        turn(
            "s4",
            "t5",
            "2026-11-19T00:00:00Z",
            "rename the fleet pane title bar",
        ),
    ];
    let links = acks(&[
        ("t1", "x-aaaa"),
        ("t2", "x-aaaa"),
        ("t3", "x-aaaa"),
        ("t4", "x-aaaa"),
    ]);
    let nodes = [node("x-aaaa", "ready", None, "2026-11-10T00:00:00Z")];
    let out = fold(&turns, &links, &nodes, now());
    assert_eq!(out.rows.len(), 2, "{:?}", out.rows);
    let top = out.rows.first().unwrap();
    assert_eq!(top.key, "node:x-aaaa");
    assert_eq!((top.ask_count, top.turn_count), (3, 4));
    assert_eq!(top.state, "stalled");
    assert_eq!(top.node_link, Some("ack"));
    assert_eq!(top.days_unaddressed, 11);
    assert_eq!(top.rank_score, 33);
    assert_eq!(top.aliases, ["t1", "t2", "t3", "t4"]);
    let young = out.rows.get(1).unwrap();
    assert_eq!((young.state, young.key.as_str()), ("no_node", "ask:t5"));
}

/// AC2-EDGE: a done node asked again after it completed reads
/// regression, and its days count from the re-ask.
#[test]
fn a_reask_after_completion_reads_regression() {
    let turns = [
        turn(
            "s1",
            "t1",
            "2026-11-05T00:00:00Z",
            "ship the x-cccc merge stamp fix",
        ),
        turn(
            "s2",
            "t2",
            "2026-11-11T00:00:00Z",
            "x-cccc is still broken on the stamp",
        ),
    ];
    let nodes = [node(
        "x-cccc",
        "done",
        Some("2026-11-10T00:00:00Z"),
        "2026-11-10T00:00:00Z",
    )];
    let out = fold(&turns, &HashMap::new(), &nodes, now());
    assert_eq!(out.rows.len(), 1);
    let row = out.rows.first().unwrap();
    assert_eq!((row.state, row.node_link), ("regression", Some("mention")));
    assert_eq!((row.days_unaddressed, row.rank_score), (10, 20));
}

/// AC2-ERR and AC2-SPLIT: a short typed answer to the agent's question
/// is no request, and one text acked to two nodes stays two rows.
#[test]
fn a_reply_is_skipped_and_two_nodes_never_fuse() {
    let mut yes = turn("s1", "t0", "2026-11-19T00:00:00Z", "yes");
    yes.after_question = true;
    let turns = [
        yes,
        turn(
            "s1",
            "t1",
            "2026-11-19T01:00:00Z",
            "write the user doc for this page",
        ),
        turn(
            "s2",
            "t2",
            "2026-11-19T02:00:00Z",
            "write the user doc for this page",
        ),
    ];
    let links = acks(&[("t1", "x-aaaa"), ("t2", "x-bbbb")]);
    let nodes = [
        node("x-aaaa", "ready", None, "2026-11-20T00:00:00Z"),
        node("x-bbbb", "ready", None, "2026-11-20T00:00:00Z"),
    ];
    let out = fold(&turns, &links, &nodes, now());
    assert_eq!(
        out.skipped,
        Skipped {
            reply: 1,
            cross_node: 1
        }
    );
    let mut keys: Vec<&str> = out.rows.iter().map(|r| r.key.as_str()).collect();
    keys.sort();
    assert_eq!(keys, ["node:x-aaaa", "node:x-bbbb"]);
    assert!(out.rows.iter().all(|r| r.state == "linked"));
}
