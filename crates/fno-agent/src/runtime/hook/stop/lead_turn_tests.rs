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

const ASK: &str = "The v0.0.17 rc still waits for your approval.";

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
    let reason = unread_ask(ASK, &turn).expect("an unread ask blocks");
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
        unread_ask(ASK, &turn).is_none(),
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
    assert!(unread_ask("Merged PR 371; CI green on 372.", &turn).is_none());
    assert!(unread_ask("You already ruled on the rc: your approval landed.", &turn).is_none());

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
    assert!(
        routed.contains("fno agent mail send <epic-lead>"),
        "{routed}"
    );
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
            reply("Merged PR 371. The v0.0.17 rc still waits for your approval."),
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
        unread_ask(ASK, &turn).is_none(),
        "the live read clears the unread check"
    );
    let reason = repeated_ask(ASK, &turn).expect("a third statement blocks");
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
    assert!(repeated_ask(ASK, &turn).is_none());

    // A turn that files the ask on the board passes, as does a new ask.
    let filed = [
        history.clone(),
        prompt("2026-11-19T20:00:00Z", "beat"),
        bash("fno inbox outstanding ask --question-file q.md --node x-1"),
    ];
    let turn = parse_turn(&filed.join("\n"), ASK).expect("claude turn");
    assert!(repeated_ask(ASK, &turn).is_none());
    let turn = parse_turn(&next.join("\n"), ASK).expect("claude turn");
    assert!(repeated_ask("Release notes need your decision on the tag name.", &turn).is_none());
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
        unread_ask(ASK, &turn).is_some(),
        "a read in the turn before does not clear it"
    );

    let read = blind.join("\n").replace("\"ls\"", "\"gh pr view 9\"");
    let turn = parse_turn(&read, ASK).expect("claude turn");
    assert!(
        unread_ask(ASK, &turn).is_none(),
        "a same-turn live read clears it"
    );
}
