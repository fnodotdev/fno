// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;

/// The index maps every `.jsonl` under any project dir, by stem, and
/// skips everything else.
#[test]
fn transcript_index_maps_sessions_across_project_dirs() {
    let base = std::env::temp_dir().join(format!("fno-fold-idx-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let p1 = base.join("proj-one");
    let p2 = base.join("proj-two");
    std::fs::create_dir_all(&p1).unwrap();
    std::fs::create_dir_all(&p2).unwrap();
    std::fs::write(p1.join("11111111-1111-4111-8111-111111111111.jsonl"), "{}").unwrap();
    std::fs::write(p2.join("22222222-2222-4222-8222-222222222222.jsonl"), "{}").unwrap();
    std::fs::write(p2.join("notes.txt"), "not a transcript").unwrap();

    let index = build_transcript_index(&base);
    assert!(index.contains_key("11111111-1111-4111-8111-111111111111"));
    assert!(index.contains_key("22222222-2222-4222-8222-222222222222"));
    assert_eq!(index.len(), 2);
    let _ = std::fs::remove_dir_all(&base);
}

const SESSION: &str = "11111111-1111-4111-8111-111111111111";

/// An `assistant` line with one `tool_use` block. `input` is the block's
/// `input` as JSON.
fn call_line(ts: &str, id: &str, tool: &str, input: &str) -> String {
    json!({
        "type": "assistant",
        "sessionId": SESSION,
        "timestamp": ts,
        "message": {"content": [
            {"type": "tool_use", "id": id, "name": tool, "input": input.parse::<Value>().unwrap()}
        ]},
    })
    .to_string()
}

/// A `user` line with one `tool_result` block. `tool_result` is the line's
/// `toolUseResult` as JSON.
fn result_line(ts: &str, id: &str, tool_result: &str, is_error: bool) -> String {
    json!({
        "type": "user",
        "sessionId": SESSION,
        "timestamp": ts,
        "toolUseResult": tool_result.parse::<Value>().unwrap(),
        "message": {"content": [
            {"type": "tool_result", "tool_use_id": id, "content": "done", "is_error": is_error}
        ]},
    })
    .to_string()
}

/// An `attachment` line whose payload is a `goal_status` record.
fn goal_line(ts: &str, record: Value) -> String {
    json!({
        "type": "attachment",
        "sessionId": SESSION,
        "timestamp": ts,
        "attachment": record,
    })
    .to_string()
}

/// A `user` line whose content is the given string.
fn user_line(ts: &str, content: &str) -> String {
    json!({
        "type": "user",
        "sessionId": SESSION,
        "timestamp": ts,
        "message": {"content": content},
    })
    .to_string()
}

fn fold(lines: &[String]) -> Vec<Invocation> {
    invocations_from_transcript(&lines.iter().map(String::as_str).collect::<Vec<_>>())
}

/// A Skill call and its result are one row. A copy of the call adds no
/// row, on a request blob line or on a line with no type. A call on a
/// subagent's sidechain line adds no row, prose that names Skill adds no
/// row, and a malformed line is skipped. The skill read is the kind=skill
/// slice.
#[test]
#[allow(clippy::indexing_slicing)] // order-pinning asserts on the folded rows
fn skill_fixture_folds_one_row_per_call() {
    let lines = [
            call_line("2026-11-24T04:12:48.545Z", "call_a", "Skill", r#"{"skill":"fno:blueprint","args":"x-aaaa"}"#),
            call_line("2026-11-24T04:13:00.000Z", "call_b", "Skill", r#"{"skill":"fno:review"}"#),
            r#"{"message":{"content":[{"type":"tool_use","id":"call_a","name":"Skill","input":{"skill":"fno:blueprint"}}]}}"#.to_string(),
            r#"{"type":"api-request-blob","message":{"role":"assistant","content":[{"type":"tool_use","id":"call_a","name":"Skill","input":{"skill":"fno:blueprint"}}]}}"#.to_string(),
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"the Skill tool gates delivery"}]}}"#.to_string(),
            "not json at all but says Skill".to_string(),
            r#"{"type":"assistant","isSidechain":true,"sessionId":"11111111-1111-4111-8111-111111111111","timestamp":"2026-11-24T04:12:49.000Z","message":{"content":[{"type":"tool_use","id":"call_side","name":"Skill","input":{"skill":"fno:think"}}]}}"#.to_string(),
            result_line("2026-11-24T04:12:52.568Z", "call_a", r#"{"success":true,"commandName":"fno:blueprint"}"#, false),
            result_line("2026-11-24T04:13:01.000Z", "call_b", r#"{"success":false,"commandName":"fno:review"}"#, true),
        ];
    let rows = fold(&lines);
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0],
        Invocation {
            kind: InvocationKind::Skill,
            name: "fno:blueprint".to_string(),
            session: SESSION.to_string(),
            node: Some("x-aaaa".to_string()),
            start: Some("2026-11-24T04:12:48.545Z".to_string()),
            end: Some("2026-11-24T04:12:52.568Z".to_string()),
            outcome: Some(Outcome::Ok),
            goal: None,
        }
    );
    assert_eq!(rows[1].name, "fno:review");
    assert_eq!(rows[1].node, None);
    assert_eq!(rows[1].outcome, Some(Outcome::Error));
    assert_eq!(
        skills_from_transcript(&lines.iter().map(String::as_str).collect::<Vec<_>>()),
        ["fno:blueprint", "fno:review"]
    );
}

/// A typed command is one row, from its line to the last activity before
/// the operator's next turn. A result, a notification, a mail and a
/// compaction summary stay inside the turn, and a summary that quotes both
/// tags opens no command. A row with no node of its own takes the node of
/// the newest typed command.
#[test]
#[allow(clippy::indexing_slicing)] // order-pinning asserts on the folded rows
fn command_fixture_spans_the_turn() {
    let rows = fold(&[
            user_line(
                "2026-11-24T04:51:25.957Z",
                r#"<command-message>fno:target</command-message>\n<command-name>/fno:target</command-name>\n<command-args>x-aaaa</command-args>"#,
            ),
            call_line(
                "2026-11-24T04:51:36.409Z",
                "call_none",
                "Bash",
                r#"{"command":"ls"}"#,
            ),
            result_line(
                "2026-11-24T04:51:49.919Z",
                "call_none",
                r#""a string""#,
                false,
            ),
            user_line(
                "2026-11-24T05:20:23.760Z",
                r#"<task-notification>\n<tool-use-id>call_none</tool-use-id>\n<status>completed</status>\n</task-notification>"#,
            ),
            user_line(
                "2026-11-24T05:30:00.000Z",
                r#"<fno_mail from="lead" to="worker" id="m1">how is it going</fno_mail>"#,
            ),
            user_line(
                "2026-11-24T05:40:00.000Z",
                "This session is being continued from a previous conversation. The user ran <command-name>/fno:target</command-name><command-args>x-bbbb</command-args>.",
            ),
            user_line("2026-11-24T06:00:00.000Z", "how is it going"),
            user_line(
                "2026-11-24T06:10:00.000Z",
                "<local-command-stdout>compacted</local-command-stdout>",
            ),
            user_line(
                "2026-11-24T07:00:00.000Z",
                r#"<command-message>fno:fix</command-message>\n<command-name>/fno:fix</command-name>\n<command-args>x-bbbb</command-args>"#,
            ),
            call_line("2026-11-24T07:00:05.000Z", "call_s", "Skill", r#"{"skill":"fno:tdd"}"#),
        ]);
    assert_eq!(rows.len(), 3);
    let command = &rows[0];
    assert_eq!(command.kind, InvocationKind::Command);
    assert_eq!(command.name, "fno:target");
    assert_eq!(command.node.as_deref(), Some("x-aaaa"));
    assert_eq!(command.start.as_deref(), Some("2026-11-24T04:51:25.957Z"));
    assert_eq!(command.end.as_deref(), Some("2026-11-24T05:40:00.000Z"));
    assert_eq!(command.outcome, None);
    // A row with no node of its own takes the node of the newest typed
    // command, not of the first one.
    assert_eq!(rows[1].name, "fno:fix");
    assert_eq!(rows[2].kind, InvocationKind::Skill);
    assert_eq!(rows[2].node.as_deref(), Some("x-bbbb"));
}

/// An Agent call whose result is a launch reads `launched` with no end. A
/// call with a plain result reads `ok` with the result's timestamp, also
/// when the line's `toolUseResult` is a bare string.
#[test]
#[allow(clippy::indexing_slicing)] // order-pinning asserts on the folded rows
fn agent_fixture_reads_the_launch() {
    let rows = fold(&[
            call_line(
                "2026-11-23T15:57:09.570Z",
                "call_bg",
                "Agent",
                r#"{"description":"Measure x-bbbb premises","prompt":"Read the worktree","subagent_type":"Explore"}"#,
            ),
            call_line(
                "2026-11-23T15:57:20.000Z",
                "call_sync",
                "Task",
                r#"{"description":"noop","prompt":"noop","subagent_type":"general-purpose"}"#,
            ),
            result_line(
                "2026-11-23T15:57:11.612Z",
                "call_bg",
                r#"{"isAsync":true,"status":"async_launched"}"#,
                false,
            ),
            call_line(
                "2026-11-23T15:57:40.000Z",
                "call_bg2",
                "Agent",
                r#"{"description":"Index the vault","prompt":"Read only","subagent_type":"Explore"}"#,
            ),
            call_line(
                "2026-11-23T15:57:41.000Z",
                "call_bash",
                "Bash",
                r#"{"command":"ls"}"#,
            ),
            r#"{"type":"user","sessionId":"11111111-1111-4111-8111-111111111111","timestamp":"2026-11-23T15:57:42.000Z","toolUseResult":{"isAsync":true,"status":"async_launched"},"message":{"content":[{"type":"tool_result","tool_use_id":"call_bash","content":"ok","is_error":false},{"type":"tool_result","tool_use_id":"call_bg2","content":"launched","is_error":false}]}}"#.to_string(),
            result_line("2026-11-23T15:58:00.000Z", "call_sync", r#""plain""#, false),
        ]);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].kind, InvocationKind::Agent);
    assert_eq!(rows[0].name, "Explore");
    assert_eq!(rows[0].node.as_deref(), Some("x-bbbb"));
    assert_eq!(rows[0].end, None);
    assert_eq!(rows[0].outcome, Some(Outcome::Launched));
    assert_eq!(rows[1].name, "general-purpose");
    assert_eq!(rows[1].end.as_deref(), Some("2026-11-23T15:58:00.000Z"));
    assert_eq!(rows[1].outcome, Some(Outcome::Ok));
    // Two results share the last line. Its launch word names the one
    // result that closes a waiting row.
    assert_eq!(rows[2].name, "Explore");
    assert_eq!(rows[2].outcome, Some(Outcome::Launched));
    assert_eq!(rows[2].end, None);
}

/// A goal is one row across its records, in the order a transcript writes
/// them: the set record lands before the command line that names the node.
/// The not-met record adds nothing, and the met record closes the row with
/// its totals. The typed command is a command row of its own.
#[test]
#[allow(clippy::indexing_slicing)] // order-pinning asserts on the folded rows
fn goal_fixture_folds_one_goal_row() {
    let rows = fold(&[
        goal_line(
            "2026-06-29T06:52:59.630Z",
            json!({"type": "goal_status", "met": false, "sentinel": true, "condition": "x-cccc"}),
        ),
        user_line(
            "2026-06-29T06:52:59.630Z",
            r#"<command-name>/goal</command-name>\n<command-message>goal</command-message>\n<command-args>x-cccc</command-args>"#,
        ),
        goal_line(
            "2026-06-29T07:08:34.378Z",
            json!({"type": "goal_status", "met": false, "reason": "PR #85 is open", "condition": "x-cccc"}),
        ),
        goal_line(
            "2026-06-29T07:56:13.785Z",
            json!({
                "type": "goal_status",
                "met": true,
                "iterations": 69,
                "durationMs": 3794155,
                "tokens": 117513,
                "condition": "x-cccc",
            }),
        ),
    ]);
    assert_eq!(rows.len(), 2);
    let goal = &rows[0];
    assert_eq!(goal.kind, InvocationKind::Goal);
    assert_eq!(goal.name, "x-cccc");
    assert_eq!(goal.node.as_deref(), Some("x-cccc"));
    assert_eq!(goal.start.as_deref(), Some("2026-06-29T06:52:59.630Z"));
    assert_eq!(goal.end.as_deref(), Some("2026-06-29T07:56:13.785Z"));
    assert_eq!(goal.outcome, Some(Outcome::Met));
    assert_eq!(
        goal.goal,
        Some(GoalTotals {
            iterations: Some(69),
            duration_ms: Some(3794155),
            tokens: Some(117513),
        })
    );
    assert_eq!(
        (rows[1].kind, rows[1].name.as_str()),
        (InvocationKind::Command, "goal")
    );
}

/// A failed record and a cleared record each close the open goal row. A
/// terminal record with no open goal is a row of its own, with no start.
#[test]
#[allow(clippy::indexing_slicing)] // order-pinning asserts on the folded rows
fn goal_fixture_reads_each_ending() {
    let rows = fold(&[
        goal_line(
            "2026-11-23T10:00:00.000Z",
            json!({"type": "goal_status", "met": false, "sentinel": true, "condition": "all tests pass"}),
        ),
        goal_line(
            "2026-11-23T10:05:00.000Z",
            json!({"type": "goal_status", "met": false, "failed": true, "iterations": 3, "condition": "all tests pass"}),
        ),
        goal_line(
            "2026-11-23T10:06:00.000Z",
            json!({"type": "goal_status", "met": false, "sentinel": true, "condition": "the PR is merged"}),
        ),
        goal_line(
            "2026-11-23T10:07:00.000Z",
            json!({"type": "goal_status", "met": true, "sentinel": true, "condition": "the PR is merged"}),
        ),
        goal_line(
            "2026-11-23T10:08:00.000Z",
            json!({"type": "goal_status", "met": true, "condition": "a resumed goal"}),
        ),
    ]);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].outcome, Some(Outcome::Failed));
    assert_eq!(rows[0].end.as_deref(), Some("2026-11-23T10:05:00.000Z"));
    assert_eq!(
        rows[0].goal.as_ref().map(|totals| totals.iterations),
        Some(Some(3))
    );
    assert_eq!(rows[1].outcome, Some(Outcome::Cleared));
    assert_eq!(
        rows[1].goal,
        Some(GoalTotals {
            iterations: None,
            duration_ms: None,
            tokens: None
        })
    );
    assert_eq!(rows[2].start, None);
    assert_eq!(rows[2].outcome, Some(Outcome::Met));
}

/// The pick reads the newest commit at or before `until`; an empty
/// history is the "unknown" contract, never a fabricated hash.
#[test]
fn skill_version_pick_reads_newest_commit_at_or_before_until() {
    let history = vec![
        (
            "2026-01-01T00:00:00".parse::<NaiveDateTime>().unwrap(),
            "aaa1111".to_string(),
        ),
        (
            "2026-02-01T00:00:00".parse::<NaiveDateTime>().unwrap(),
            "bbb2222".to_string(),
        ),
    ];
    assert_eq!(
        pick_skill_version(
            &history,
            "2026-01-15T00:00:00".parse::<NaiveDateTime>().unwrap()
        ),
        "aaa1111"
    );
    assert_eq!(
        pick_skill_version(
            &history,
            "2026-03-01T00:00:00".parse::<NaiveDateTime>().unwrap()
        ),
        "bbb2222"
    );
    assert_eq!(
        pick_skill_version(
            &history,
            "2025-06-01T00:00:00".parse::<NaiveDateTime>().unwrap()
        ),
        "unknown"
    );
    assert_eq!(
        pick_skill_version(&[], "2026-03-01T00:00:00".parse::<NaiveDateTime>().unwrap()),
        "unknown"
    );
}

/// The cache answers identically to the uncached read and never leaks
/// one skill's history into another skill's answer.
#[test]
fn cached_skill_version_matches_uncached_per_skill() {
    let repo = std::env::temp_dir().join(format!("fno-fold-git-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(repo.join("skills/blueprint")).unwrap();
    std::fs::create_dir_all(repo.join("skills/review")).unwrap();
    std::fs::write(repo.join("skills/blueprint/SKILL.md"), "b\n").unwrap();
    let run = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap()
    };
    run(&["init", "-q"]);
    run(&["config", "user.email", "t@t"]);
    run(&["config", "user.name", "t"]);
    run(&["add", "skills/blueprint"]);
    run(&["commit", "-q", "-m", "blueprint"]);
    // The second skill lands in its own commit: one seed commit would
    // hand both skills the same latest hash, and the no-leak assertion
    // below could not tell a per-skill answer from a shared one.
    std::fs::write(repo.join("skills/review/SKILL.md"), "r\n").unwrap();
    run(&["add", "skills/review"]);
    run(&["commit", "-q", "-m", "review"]);

    let bp_uncached = default_skill_version("fno:blueprint", None, &repo);
    let bp_cached = cached_skill_version("fno:blueprint", None, &repo);
    let rv_cached = cached_skill_version("fno:review", None, &repo);
    let rv_uncached = default_skill_version("fno:review", None, &repo);
    assert_eq!(
        bp_cached, bp_uncached,
        "cached answer diverged from the uncached read"
    );
    assert_eq!(
        rv_cached, rv_uncached,
        "one skill's cached history leaked into the other"
    );
    assert_ne!(bp_cached, rv_cached, "distinct skills resolved to one hash");
    let _ = std::fs::remove_dir_all(&repo);
}
