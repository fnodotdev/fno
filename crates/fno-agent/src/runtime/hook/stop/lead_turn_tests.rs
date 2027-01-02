use super::*;
use serde_json::json;

fn prompt(ts: &str, text: &str) -> String {
    json!({"type": "user", "timestamp": ts, "isMeta": true,
            "message": {"role": "user", "content": text}})
    .to_string()
}

fn reply(text: &str) -> String {
    json!({"type": "assistant", "message": {"role": "assistant", "stop_reason": "end_turn",
            "content": [{"type": "text", "text": text}]}})
    .to_string()
}

/// A reply the harness wrote as two rows: its thinking, then its text.
fn split_reply(id: &str, text: &str) -> String {
    let row = |block: serde_json::Value| {
        json!({"type": "assistant", "message": {"id": id, "role": "assistant",
                "stop_reason": "end_turn", "content": [block]}})
        .to_string()
    };
    [
        row(json!({"type": "thinking", "thinking": "weigh it"})),
        row(json!({"type": "text", "text": text})),
    ]
    .join("\n")
}

fn bash(command: &str) -> String {
    json!({"type": "assistant", "message": {"role": "assistant", "stop_reason": "tool_use",
            "content": [{"type": "tool_use", "name": "Bash", "input": {"command": command}}]}})
    .to_string()
}

const ASK: &str = "PR 1990 still waits for your approval.";
/// Asks that name a release or a question number and no PR, node or worker.
const OTHER_WORK: [&str; 4] = [
    "The v0.0.17 rc still waits for your approval.",
    "The 0.0.26 release waits for your approval.",
    "0.0.26rc1 waits for your approval.",
    "D3622 waits on you.",
];
/// A sentence about asks that names no work.
const NO_WORK: &str = "The hook stops a line that is waiting on you without its number.";
const OPEN: Fake = Fake {
    board: Ok(None),
    settled: Vec::new(),
};

#[test]
fn lead_turn_rows() {
    // A waiting-on-you ask needs a live read in its own turn.
    // Beat 150 read the run; beat 189 (a meta-flagged wake) read nothing.
    let old_read = [
        prompt("2026-11-19T18:00:00Z", "beat"),
        bash("gh run view 123 --json status"),
        reply("Run green."),
    ]
    .join("\n");
    let blind = [
        old_read.clone(),
        prompt("2026-11-19T19:45:00Z", "beat"),
        bash("ls"),
    ];
    let turn = parse_turn(&blind.join("\n"), ASK).expect("claude turn");
    assert_eq!(turn.started_at.as_deref(), Some("2026-11-19T19:45:00Z"));
    assert_eq!(turn.commands, vec!["ls".to_string()]);
    assert!(unread_ask(NO_WORK, &turn, &OPEN).is_none());
    for ask in OTHER_WORK {
        assert!(unread_ask(ask, &turn, &OPEN).is_some(), "{ask}");
    }
    let reason = unread_ask(ASK, &turn, &OPEN).expect("an unread ask blocks");
    assert!(reason.contains("waits for your approval"), "{reason}");
    assert!(
        reason.contains("re-raised only when its state changes"),
        "{reason}"
    );

    // The harness already wrote the message: the boundary is the reply before it.
    let written = [
        old_read,
        prompt("2026-11-19T19:45:00Z", "beat"),
        bash("gh pr view 9"),
        reply(ASK),
    ];
    let turn = parse_turn(&written.join("\n"), ASK).expect("claude turn");
    assert_eq!(turn.started_at.as_deref(), Some("2026-11-19T19:45:00Z"));
    assert!(
        unread_ask(ASK, &turn, &OPEN).is_none(),
        "a same-turn live read clears it"
    );

    // A report with no waiting ask, or a codex rollout, never blocks.
    let codex = json!({"type": "response_item",
            "payload": {"type": "message", "role": "assistant", "content": ASK}});
    assert!(parse_turn(&codex.to_string(), ASK).is_none());
    let turn = parse_turn(
        &[prompt("2026-11-19T19:45:00Z", "b"), bash("ls")].join("\n"),
        "x",
    )
    .expect("claude turn");
    assert!(unread_ask("Merged PR 371; CI green on 372.", &turn, &OPEN).is_none());
    assert!(unread_ask(
        "You already ruled on the rc: your approval landed.",
        &turn,
        &OPEN
    )
    .is_none());

    // A user-request node filed this turn leaves dispatched or parked.
    let dir = tempfile::tempdir().expect("tempdir");
    let graph = dir.path().join("graph.db");
    let db = rusqlite::Connection::open(&graph).expect("open");
    db.execute_batch(
            "CREATE TABLE nodes (id TEXT PRIMARY KEY, title TEXT, status TEXT, created_at TEXT, archived_at TEXT);
             CREATE TABLE node_provenance (node_id TEXT PRIMARY KEY, source_kind TEXT, request_origin TEXT, source_session_id TEXT);
             CREATE TABLE claims (key TEXT PRIMARY KEY);
             CREATE TABLE relations (node_id TEXT, related_node_id TEXT, type TEXT);
             INSERT INTO nodes VALUES
               ('x-bare', 'bare idea', 'idea', '2026-11-19T19:47:57.167132+00:00', NULL),
               ('x-spawned', 'spawned', 'idea', '2026-11-19T19:48:00Z', NULL),
               ('x-parked', 'parked', 'deferred', '2026-11-19T19:48:01Z', NULL),
               ('x-blocked', 'blocked', 'idea', '2026-11-19T19:48:02Z', NULL),
               ('x-older', 'older turn', 'idea', '2026-11-19T18:00:00Z', NULL),
               ('x-organic', 'organic', 'idea', '2026-11-19T19:48:03Z', NULL);
             INSERT INTO node_provenance VALUES
               ('x-bare', 'operator_request', 'operator_request', 'lead-1'),
               ('x-spawned', 'operator_request', 'operator_request', 'lead-1'),
               ('x-parked', 'operator_request', 'operator_request', 'lead-1'),
               ('x-blocked', 'operator_request', 'operator_request', 'lead-1'),
               ('x-older', 'operator_request', 'operator_request', 'lead-1'),
               ('x-organic', 'organic', 'organic', 'lead-1');
             INSERT INTO claims VALUES ('node:x-spawned');
             INSERT INTO relations VALUES ('x-other', 'x-blocked', 'blocks');",
        )
        .expect("seed");
    drop(db);
    // A zero lookback reads the turn alone; x-older sits before it.
    let since = "2026-11-19T19:45:00.000Z";
    let nodes = undispatched_operator_nodes(&graph, &["lead-1"], since, "+0 hours");
    assert_eq!(nodes, vec![("x-bare".to_string(), "bare idea".to_string())]);
    let reason = undispatched_reason(&nodes, Some(2));
    assert!(
        reason.contains("fno agent spawn \"/fno:target x-bare\""),
        "{reason}"
    );
    assert!(reason.contains("fno backlog defer x-bare"), "{reason}");
    // A level 1 lead's org is epic leads: it routes, never dispatches.
    let routed = undispatched_reason(&nodes, Some(1));
    assert!(routed.contains("fno mail send <epic-lead>"), "{routed}");
    assert!(routed.contains("--promote <epic>"), "{routed}");
    assert!(!routed.contains("/fno:target"), "{routed}");
    assert_eq!(undispatched_reason(&nodes, None), reason);
    assert!(undispatched_operator_nodes(&graph, &["other"], since, "+0 hours").is_empty());
}

#[test]
fn a_footer_ask_said_twice_is_filed_not_typed_again() {
    // Two earlier beats carried the ask. The third carries it again, with a
    // live read, so only the repeat check can hold it.
    let said = |ts: &str| {
        [
            prompt(ts, "beat"),
            bash("gh pr view 9"),
            reply("Merged PR 371. PR 1990 still waits for your approval."),
        ]
        .join("\n")
    };
    let history = [said("2026-11-19T18:00:00Z"), said("2026-11-19T19:00:00Z")].join("\n");
    let next = [
        history.clone(),
        prompt("2026-11-19T20:00:00Z", "beat"),
        bash("gh pr view 9"),
    ];

    let turn = parse_turn(&next.join("\n"), ASK).expect("claude turn");
    assert!(
        unread_ask(ASK, &turn, &OPEN).is_none(),
        "the live read clears the unread check"
    );
    let reason = repeated_ask(ASK, &turn, &OPEN).expect("a third statement blocks");
    assert!(reason.contains("waits for your approval"), "{reason}");
    assert!(
        reason.contains("fno inbox outstanding ask --question-file"),
        "{reason}"
    );

    // Said once before: the second statement still passes.
    let once = [
        said("2026-11-19T18:00:00Z"),
        prompt("2026-11-19T19:00:00Z", "beat"),
    ];
    let turn = parse_turn(&once.join("\n"), ASK).expect("claude turn");
    assert!(repeated_ask(ASK, &turn, &OPEN).is_none());

    // A turn that files the ask on the board passes, as does a new ask.
    let filed = [
        history.clone(),
        prompt("2026-11-19T20:00:00Z", "beat"),
        bash("fno inbox outstanding ask --question-file q.md --node x-1"),
    ];
    let turn = parse_turn(&filed.join("\n"), ASK).expect("claude turn");
    assert!(repeated_ask(ASK, &turn, &OPEN).is_none());
    let turn = parse_turn(&next.join("\n"), ASK).expect("claude turn");
    assert!(repeated_ask("PR 1994 needs your decision on the tag name.", &turn, &OPEN).is_none());
    let said_twice = |ask: &str| {
        let turn = Turn {
            prior_replies: vec![ask.to_string(); 2],
            ..Turn::default()
        };
        repeated_ask(ask, &turn, &OPEN).is_some()
    };
    assert!(!said_twice(NO_WORK));
    for ask in OTHER_WORK {
        assert!(said_twice(ask), "{ask}");
    }
}

#[test]
fn a_reply_written_as_two_rows_keeps_the_reads_of_its_turn() {
    let blind = [
        prompt("2026-11-19T18:00:00Z", "beat"),
        bash("gh pr view 9"),
        split_reply("msg_1", "Merged PR 371."),
        prompt("2026-11-19T19:00:00Z", "beat"),
        bash("ls"),
        split_reply("msg_2", ASK),
    ];
    let turn = parse_turn(&blind.join("\n"), ASK).expect("claude turn");
    assert_eq!(turn.started_at.as_deref(), Some("2026-11-19T19:00:00Z"));
    assert_eq!(turn.commands, vec!["ls".to_string()]);
    assert_eq!(turn.prior_replies, vec!["Merged PR 371.".to_string()]);
    assert!(
        unread_ask(ASK, &turn, &OPEN).is_some(),
        "a read in the turn before does not clear it"
    );

    let read = blind.join("\n").replace("\"ls\"", "\"gh pr view 9\"");
    let turn = parse_turn(&read, ASK).expect("claude turn");
    assert!(
        unread_ask(ASK, &turn, &OPEN).is_none(),
        "a same-turn live read clears it"
    );
}

/// A board with one question, the graph's settled work and one live worker.
struct Fake {
    board: Result<Option<&'static str>, &'static str>,
    settled: Vec<Subject>,
}

impl Facts for Fake {
    fn workers(&self) -> Vec<Subject> {
        vec![Subject::Worker {
            name: "t-clippy".into(),
            session: Some("s-clippy".into()),
        }]
    }
    fn node(&self, word: &str) -> Option<String> {
        (word == "x-19ab").then(|| word.to_string())
    }
    fn settled(&self, subject: &Subject) -> bool {
        self.settled.contains(subject)
    }
    fn board(&self) -> Result<Board, BoardUnread> {
        let lag = self.board.map_err(|e| BoardUnread(e.into()))?;
        Ok(Board {
            questions: vec![Question {
                id: "D4598".into(),
                question: "May I push the fix?".into(),
                node: Some("x-19ab".into()),
                session_id: Some("s-clippy".into()),
                host: Some("studio64".into()),
                prs: vec![1990],
                ..Default::default()
            }],
            lag: lag.map(str::to_string),
        })
    }
}

#[test]
fn an_ask_that_names_work_carries_its_open_question_number() {
    let quiet = Turn::default();
    let synced = Fake {
        board: Ok(None),
        settled: vec![Subject::Pr(1994), Subject::Node("x-19ab".into())],
    };
    let open = Fake {
        board: Ok(None),
        settled: Vec::new(),
    };
    let blocked = |message: &str, facts: &Fake| match unnumbered_ask(message, &quiet, facts) {
        Verdict::Block(reason) => reason,
        other => panic!("{message}: {other:?}"),
    };

    // An open question: the refusal names it, by PR, node or worker, in the
    // ask, in the sentence before it, or in the list under it.
    for message in [
        "PR 1990 waits for your approval.",
        "#1990 is green. It needs your go.",
        "x-19ab needs you.",
        "t-clippy is waiting on you.",
        "Waiting on you:\n\n- PR 1990, the clippy fix",
        // An unclear word on the merge leaves the PR open.
        "I have not merged PR 1990: it needs your go",
        "I haven't merged PR 1990. It needs your go.",
        "PR 1990 is not merged yet, so it needs your go",
        "PR 1990 will be merged after your go",
        "PR 1990 merged after your go",
        "I want PR 1990 merged: it needs your go",
    ] {
        let reason = blocked(message, &open);
        assert!(
            reason.contains("D4598 (asked on studio64): \"May I push the fix?\""),
            "{reason}"
        );
    }
    // None open: file it. A number that is not open does not count.
    let reason = blocked("PR 2004 waits for your approval (D4000).", &open);
    assert!(
        reason.contains("no question is open for it. D4000 is not"),
        "{reason}"
    );
    assert!(
        reason.contains("fno inbox outstanding ask --question-file"),
        "{reason}"
    );

    // Each of two joined PRs needs its own number.
    for message in [
        "PR 1990 (D4598) and PR 2004 wait for your approval.",
        "PRs 1990 and 2004 wait for your approval (D4598).",
    ] {
        let reason = blocked(message, &open);
        assert!(
            reason.starts_with("This reply says PR 2004 waits on the user")
                && reason.contains("no question is open for it. File it"),
            "{reason}"
        );
    }
    // Another PR beside other work is context, so one number is enough.
    let context = "PR 1990 waits on you (D4598), x-19ab starts after PR 2040.";
    assert_eq!(unnumbered_ask(context, &quiet, &open), Verdict::Pass);

    for message in [
        "PR 1990 waits for your approval (D4598).",
        "The merge of PR 1990 needs your go. It is D4598.",
        // Settled work waits on nobody, by the graph or by the reply itself.
        "PR 1994 is in. Your call on the next theme.",
        "PR 2004 is merged. Your call on the next theme.",
        "Merged #2005 and closed PR 2006: your approval landed.",
        "x-19ab is finished; your call what comes next.",
        // No PR, node or worker, and an option number.
        "The release waits for your approval.",
        "Your pick: option #2 is mine.",
        "PR 1990 is green.",
    ] {
        assert_eq!(
            unnumbered_ask(message, &quiet, &synced),
            Verdict::Pass,
            "{message}"
        );
    }
    let filed = Turn {
        commands: vec![format!("{FILING_DOOR} --question-file q.md")],
        ..Turn::default()
    };
    let new = "PR 2004 waits for your approval.";
    assert_eq!(unnumbered_ask(new, &filed, &open), Verdict::Pass);

    // An unreadable or unsynced board ends the turn and says why.
    for (board, why) in [
        (Err("disk"), "could not be read (disk)"),
        (Ok(Some("Not synced.")), "Not synced."),
    ] {
        let facts = Fake {
            board,
            settled: Vec::new(),
        };
        match unnumbered_ask(new, &quiet, &facts) {
            Verdict::Unchecked(note) => assert!(note.contains(why), "{note}"),
            other => panic!("{other:?}"),
        }
    }

    // Two repos hold one PR number: the newest row settles it.
    let dir = tempfile::tempdir().expect("tempdir");
    let graph = dir.path().join("graph.db");
    let db = rusqlite::Connection::open(&graph).expect("open");
    db.execute_batch(
        "CREATE TABLE pull_requests (number INTEGER, merge_status TEXT, created_at TEXT);
         CREATE TABLE nodes (id TEXT, status TEXT);
         INSERT INTO pull_requests VALUES
           (1990, 'merged', '2026-09-14T05:02:06.599Z'), (1990, NULL, '2026-12-29T19:41:17.414Z'),
           (1994, NULL, '2026-09-11T23:29:51Z'), (1994, 'merged', '2026-12-29T12:09:53Z');
         INSERT INTO nodes VALUES ('x-1', 'done'), ('x-2', 'ready');",
    )
    .expect("seed");
    drop(db);
    let settled = |subject| settled_in(&graph, &subject);
    assert!(
        !settled(Subject::Pr(1990)),
        "another repo's merged 1990 is older"
    );
    assert!(settled(Subject::Pr(1994)));
    assert!(!settled(Subject::Pr(7)));
    assert!(settled(Subject::Node("x-1".into())));
    assert!(!settled(Subject::Node("x-2".into())));
}
