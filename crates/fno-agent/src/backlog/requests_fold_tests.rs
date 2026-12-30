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

/// The judged outcome table: a closed node with no return reads solved,
/// a closed node asked again or a stalled one reads forgotten, silence
/// with no node reads lost, and a reply the operator asked again past
/// reads forgotten with the reply and the re-ask as its evidence.
#[test]
fn judged_outcomes_read_the_observed_facts() {
    let mut solved_ask = turn(
        "s1",
        "t1",
        "2026-11-05T00:00:00Z",
        "fix the x-cccc stamp regression",
    );
    solved_ask.reply_excerpt = "fixed in the merge stamp".into();
    let mut forgotten_ask = turn(
        "s2",
        "t2",
        "2026-11-12T00:00:00Z",
        "the x-dddd pane is still blank",
    );
    forgotten_ask.reply_excerpt = "looking into it".into();
    let mut repeat = turn("s2", "t3", "2026-11-18T00:00:00Z", "x-dddd is still blank");
    repeat.reply_excerpt = "on it now".into();
    let lost_ask = turn(
        "s3",
        "t4",
        "2026-11-15T00:00:00Z",
        "the install doc is missing steps",
    );
    let nodes = [
        node(
            "x-cccc",
            "done",
            Some("2026-11-08T00:00:00Z"),
            "2026-11-08T00:00:00Z",
        ),
        node("x-dddd", "ready", None, "2026-11-13T00:00:00Z"),
    ];
    let out = fold(
        &[solved_ask, forgotten_ask, repeat, lost_ask],
        &HashMap::new(),
        &nodes,
        now(),
    );
    // x-dddd: movement 11-13, now 11-21: 8 days idle -> stalled ->
    // forgotten, and the response chain carries both turns.
    let mut by_key: BTreeMap<&str, &RequestRow> =
        out.rows.iter().map(|r| (r.key.as_str(), r)).collect();
    let solved = by_key.remove("node:x-cccc").unwrap();
    assert_eq!((solved.state, solved.outcome), ("done", "solved"));
    assert!(
        solved.outcome_why.contains("closed 2026-11-08"),
        "{}",
        solved.outcome_why
    );
    let forgotten = by_key.remove("node:x-dddd").unwrap();
    assert_eq!(
        (forgotten.state, forgotten.outcome),
        ("stalled", "forgotten")
    );
    // x-dddd is stalled, so its outcome names the node, not a reply;
    // the no_node pairing below pins which reply a repeat forgets.
    let paired = fold(
        &[
            {
                let mut a = turn(
                    "s5",
                    "t5",
                    "2026-11-10T00:00:00Z",
                    "add the quota screen today",
                );
                a.reply_excerpt = "drafted the screen".into();
                a
            },
            {
                let mut b = turn(
                    "s6",
                    "t6",
                    "2026-11-17T00:00:00Z",
                    "add the quota screen tomorrow",
                );
                b.reply_excerpt = "rebuilt it today".into();
                b
            },
        ],
        &HashMap::new(),
        &[],
        now(),
    );
    let row = paired.rows.first().unwrap();
    assert_eq!(row.outcome, "forgotten", "{}", row.outcome_why);
    assert_eq!(row.ask_count, 2, "{}", row.outcome_why);
    assert!(
        row.outcome_why.contains("reply 2026-11-10")
            && row.outcome_why.contains("asked again 2026-11-17"),
        "{}",
        row.outcome_why
    );
    let lost = by_key
        .values()
        .find(|r| r.text.contains("install doc"))
        .unwrap();
    assert_eq!((lost.state, lost.outcome), ("no_node", "lost"));
    assert!(
        lost.outcome_why.contains("no reply"),
        "{}",
        lost.outcome_why
    );
    // t2 (11-12) and t3 (11-18) share node x-dddd -> one row; the
    // response chain carries both turns with their replies.
    assert_eq!(forgotten.responses.len(), 2, "{:?}", forgotten.responses);
    assert_eq!(
        forgotten.responses.first().unwrap().reply,
        "looking into it"
    );
    assert_eq!(
        forgotten.responses.last().unwrap().transcript,
        "t",
        "the transcript path rides each response"
    );
}

#[test]
fn response_names_keep_handles_and_clear_id_fallbacks() {
    assert_eq!(super::display_name("2222bbbb-aaaa", "t-worker"), "t-worker");
    assert_eq!(super::display_name("2222bbbb-aaaa", "lara"), "lara");
    assert_eq!(super::display_name("2222bbbb-aaaa", ""), "");
    assert_eq!(super::display_name("2222bbbb-aaaa", "2222bbbb-aaaa"), "");
    assert_eq!(super::display_name("2222bbbb-aaaa", "2222bbbb"), "");
}

/// The board row carries the shown fields, the newest four replied
/// responses oldest first, and the count of every replied response.
#[test]
fn the_board_row_keeps_the_newest_replied_responses_and_their_count() {
    let text = "please make the requests board load fast again";
    let turns: Vec<AskTurn> = (0..6)
        .map(|i| {
            let mut t = turn(
                &format!("s{i}"),
                &format!("t{i}"),
                &format!("2026-11-1{i}T00:00:00Z"),
                text,
            );
            t.reply_excerpt = if i == 3 {
                "  ".into()
            } else {
                format!("reply {i}")
            };
            t
        })
        .collect();
    let fold = fold(&turns, &HashMap::new(), &[], now());
    let row = fold.rows.first().expect("one merged row");
    let board = row.board();
    assert_eq!(board.replied, 5);
    let shown: Vec<&str> = board.responses.iter().map(|r| r.reply.as_str()).collect();
    assert_eq!(shown, ["reply 1", "reply 2", "reply 4", "reply 5"]);
    assert_eq!((board.text, board.ask_count), (row.text.as_str(), 6));
    let json = serde_json::to_value(&board).expect("serializes");
    assert!(json.get("aliases").is_none() && json.get("rank_score").is_none());
}
