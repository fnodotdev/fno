use super::*;
use crate::write_exec_stub as write_exec;

#[test]
fn extract_help_distress_attrs_and_shapes() {
    // The documented shape: both attributes.
    let d = extract_help_distress(
        r#"stuck <help reason="missing dependency" evidence="plan 4.2">detail</help>"#,
    )
    .expect("documented shape must parse");
    assert_eq!(d.reason, "missing dependency");
    assert_eq!(d.evidence.as_deref(), Some("plan 4.2"));
    // Reason-less and evidence-less tags still parse (schema permits):
    // an empty attribute VALUE parses, and a missing attribute parses
    // when another attribute is present. A bare attribute-less tag is
    // prose naming the protocol, not a distress: the block always
    // carries at least one attribute, and leniency here mailed the lead
    // an unclassified help for a worker that merely quoted the tag.
    let empty = extract_help_distress(r#"<help reason="">"#).expect("empty reason parses");
    assert_eq!(empty.reason, "");
    assert_eq!(extract_help_distress("<help>"), None);
    let reason_only = extract_help_distress(r#"<help reason="x">"#).expect("reason-only parses");
    assert_eq!(reason_only.reason, "x");
    // The measured specimen: the tag inside inline code is prose.
    assert_eq!(
        extract_help_distress("Not `<help>`-worthy: this is the wait class with a live watcher"),
        None
    );
    // A classed tag inside a fenced block is a quotation, not a distress.
    assert_eq!(
        extract_help_distress("```yaml\n<help class=\"wait\" reason=\"ci\">\n```"),
        None
    );
    // A double-backtick span blanks as one span: the run of two is one
    // delimiter, not two toggles cancelling out.
    assert_eq!(
        extract_help_distress("see ``<help reason=\"example\">`` here"),
        None
    );
    // Typographic and single quotes delimit values like ASCII double quotes.
    for tag in [
            "<help class=\u{201c}wait\u{201d} reason=\u{201c}quota\u{201d} evidence=\u{201c}rate limit\u{201d}>",
            "<help class=\u{201c}wait\u{201c} reason=\u{201c}quota\u{201c} evidence=\u{201c}rate limit\u{201c}>",
            "<help class='wait' reason='quota' evidence='rate limit'>",
            "<help class=\u{2018}wait\u{2019} reason=\u{2018}quota\u{2019} evidence=\u{2018}rate limit\u{2019}>",
        ] {
            let d = extract_help_distress(tag).expect("quoted tag parses");
            assert_eq!(d.class, HelpClass::Wait, "{tag}");
            assert_eq!(d.reason, "quota", "{tag}");
            assert_eq!(d.evidence.as_deref(), Some("rate limit"), "{tag}");
        }
    // Prose quotes inside an ASCII-quoted value do not end it.
    let inner = extract_help_distress("<help reason=\"the \u{201c}x\u{201d} gate\">").unwrap();
    assert_eq!(inner.reason, "the \u{201c}x\u{201d} gate");
    // A longer tag name sharing the prefix must NOT match.
    assert_eq!(extract_help_distress("use <helper> here"), None);
    // Absence stays absence.
    assert_eq!(extract_help_distress("no distress at all"), None);
}

#[test]
fn emit_help_distress_blocked_appends_envelope_and_dedups() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("events.jsonl");
    let global = tmp.path().join("global.jsonl");
    let d = HelpDistress {
        reason: "missing dependency".to_string(),
        evidence: Some("plan 4.2".to_string()),
        kind: DistressKind::Help,
        class: HelpClass::Stuck,
    };
    assert!(append_blocked_event(
        &project,
        &global,
        tmp.path(),
        "run-a",
        Some("x-aaaa"),
        Some("codex"),
        &d,
        "turn-1",
        None,
    )
    .row()
    .is_some());
    let rows: Vec<serde_json::Value> = crate::events::committed_journal_text(&project)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 1, "exactly one row on first distress");
    let row = &rows[0];
    assert_eq!(row["type"], "blocked");
    assert_eq!(row["source"], "target");
    assert_eq!(row["run"], "run-a");
    assert_eq!(row["node"], "x-aaaa");
    assert_eq!(row["harness"], "codex");
    assert_eq!(row["data"]["reason"], "missing dependency");
    assert_eq!(row["data"]["evidence"], "plan 4.2");
    assert_eq!(row["data"]["class"], "stuck");
    assert_eq!(row["data"]["turn"], "turn-1");
    assert_eq!(row["data"]["rung"], 0);
    assert_eq!(
        crate::events::committed_journal_text(&global).trim(),
        serde_json::to_string(&row).unwrap(),
        "the global mirror carries the identical row"
    );
    assert!(append_blocked_event(
        &project,
        &global,
        tmp.path(),
        "run-a",
        Some("x-aaaa"),
        Some("codex"),
        &d,
        "turn-1",
        None,
    )
    .row()
    .is_none());
    assert_eq!(
        crate::events::committed_journal_text(&project)
            .lines()
            .count(),
        1,
        "same turn re-fire writes nothing"
    );
    assert!(append_blocked_event(
        &project,
        &global,
        tmp.path(),
        "run-a",
        Some("x-aaaa"),
        Some("codex"),
        &d,
        "turn-2",
        None,
    )
    .row()
    .is_some());
    assert_eq!(
        crate::events::committed_journal_text(&project)
            .lines()
            .count(),
        2,
        "new turn same class climbs"
    );
    let row2: serde_json::Value = serde_json::from_str(
        crate::events::committed_journal_text(&project)
            .lines()
            .last()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(row2["data"]["rung"], 1);
    let d2 = HelpDistress {
        reason: "second wall".to_string(),
        evidence: None,
        kind: DistressKind::Help,
        class: HelpClass::Unclassified,
    };
    assert!(append_blocked_event(
        &project,
        &global,
        tmp.path(),
        "run-a",
        None,
        None,
        &d2,
        "turn-1",
        None,
    )
    .row()
    .is_some());
    let rows: Vec<serde_json::Value> = crate::events::committed_journal_text(&project)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 3);
    assert!(
        rows[2].get("harness").is_none(),
        "no harness known must omit the key"
    );
    assert_eq!(rows[2]["data"]["class"], "unclassified");
}

/// The `agents newest-assistant-text --transcript <path>` contract this
/// crate cannot itself parse (that reader lives in Python, `peek.py`):
/// read the record's `payload.content[0].text`, the same field the real
/// reader returns for a codex rollout line.
// The `agents newest-assistant-text` reader stub this file once needed
// is gone with the native turn read: fixtures parse in-process.

#[test]
fn run_distress_scan_reads_the_checked_in_codex_fixture() {
    // Holds the env lock: the scan's blocked push reads the process-global
    // FNO_LOOPCHECK_FNO_BIN stub, and an unlocked push leaks into the
    // wait-class test's log.
    let _env_guard = fno_bin_env_test_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // AC10-HP / AC11-EDGE through the actual command entry point
    // (run_distress_scan), against the real rollout line checked in at
    // tests/fixtures/rollout-codex-help.jsonl, parsed natively (no
    // reader stub). The tag-free rerun is the positive control for the
    // dedup: it must add no second row.
    let tmp = tempfile::tempdir().unwrap();
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/rollout-codex-help.jsonl");
    let project = tmp.path().join("events.jsonl");
    let global = tmp.path().join("global.jsonl");
    let args = |path: &std::path::Path, run: &str| -> Vec<String> {
        [
            "distress-scan",
            "--transcript",
            path.to_str().unwrap(),
            "--run",
            run,
            "--harness",
            "codex",
            "--cwd",
            tmp.path().to_str().unwrap(),
            "--events",
            project.to_str().unwrap(),
            "--global-events",
            global.to_str().unwrap(),
        ]
        .iter()
        .map(|s| s.to_string())
        .collect()
    };
    let code = run_distress_scan(&args(&fixture, "fixture-run"));
    // The tag-free copy of the same line: same run, new turn key would
    // differ, so write it under its own run to prove the parse misses.
    let text = std::fs::read_to_string(&fixture).unwrap();
    let mut rec: serde_json::Value = serde_json::from_str(text.trim()).unwrap();
    rec["payload"]["content"][0]["text"] = serde_json::json!("all clear, nothing stuck here");
    let no_help_fixture = tmp.path().join("no-help.jsonl");
    std::fs::write(&no_help_fixture, serde_json::to_string(&rec).unwrap()).unwrap();
    let code2 = run_distress_scan(&args(&no_help_fixture, "fixture-run-2"));
    assert_eq!(code, 0);
    assert_eq!(code2, 0);
    let rows: Vec<serde_json::Value> = crate::events::committed_journal_text(&project)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(
        rows.len(),
        1,
        "the tag-free rerun must add no second row: {rows:?}"
    );
    assert_eq!(rows[0]["harness"], "codex");
    assert_eq!(rows[0]["data"]["class"], "unclassified");
    assert_eq!(
        rows[0]["data"]["turn"], "01a077be-60f6-7432-bdc2-0018b8f20840",
        "the codex turn_id is the dedup key"
    );
    assert!(
        rows[0]["data"]["evidence"]
            .as_str()
            .unwrap()
            .contains("Operation not permitted"),
        "got: {:?}",
        rows[0]["data"]["evidence"]
    );
}

#[test]
fn extract_result_blocked_line_grammar_and_json_forms() {
    // AC3-HP shape: the plain line grammar with a REASON: line.
    let d = extract_result_blocked("RESULT: BLOCKED\nREASON: missing dependency")
        .expect("line grammar parses");
    assert_eq!(d.kind, DistressKind::ResultBlocked);
    assert_eq!(d.reason, "missing dependency");
    assert_eq!(d.evidence, None);
    // A longer token sharing the prefix is prose, not a return.
    assert_eq!(extract_result_blocked("RESULT: BLOCKEDX"), None);
    // An indented REASON line still supplies the reason.
    let di = extract_result_blocked("RESULT: BLOCKED\n  REASON: dep missing")
        .expect("indented REASON parses");
    assert_eq!(di.reason, "dep missing");
    // The preferred JSON object, fenced. The fence opens its own line,
    // the contract shape: prose glued to the opener is not a fence.
    let fenced = concat!(
        "work so far committed.\n",
        "```json\n",
        r#"{"result": "BLOCKED", "task": "2.1", "summary": "dep missing"}"#,
        "\n```\n"
    );
    let dj = extract_result_blocked(fenced).expect("fenced JSON parses");
    assert_eq!(dj.kind, DistressKind::ResultBlocked);
    assert_eq!(dj.reason, "dep missing");
    // ...and in a <result> wrapper.
    let wrapped = concat!(
        "<result>\n",
        r#"{"result": "BLOCKED", "task": "2.1", "summary": "no claim held"}"#,
        "\n</result>\n"
    );
    let dw = extract_result_blocked(wrapped).expect("wrapped JSON parses");
    assert_eq!(dw.kind, DistressKind::ResultBlocked);
    assert_eq!(dw.reason, "no claim held");
    // A JSON object that is NOT a BLOCKED return is not a distress.
    let success = concat!(
        "```json\n",
        r#"{"result": "SUCCESS", "task": "2.1", "summary": "fine"}"#,
        "\n```\n"
    );
    assert_eq!(extract_result_blocked(success), None);
    // Absence stays absence.
    assert_eq!(
        extract_result_blocked("all clear, nothing stuck here"),
        None
    );
}

#[test]
fn an_undeclared_loopcheck_fno_bin_is_refused_under_a_unit_test() {
    // AC2/AC4 for the loopcheck seam: a declared stub passes through
    // unchanged; unset under cfg!(test) the resolver answers a path that
    // cannot exec and whose text names the remedy.
    let _env_guard = fno_bin_env_test_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let var = "FNO_LOOPCHECK_FNO_BIN";
    let prior = std::env::var(var).ok();
    std::env::remove_var(var);
    let resolved = loopcheck_fno_bin();
    assert_eq!(resolved, crate::scrape::fno_bin().to_string_lossy());
    let tmp = tempfile::tempdir().unwrap();
    let stub = write_exec(tmp.path(), "fno", "#!/bin/sh\nexit 0\n");
    std::env::set_var(var, stub.to_str().unwrap());
    let declared = loopcheck_fno_bin();
    match prior {
        Some(v) => std::env::set_var(var, v),
        None => std::env::remove_var(var),
    }
    assert_ne!(resolved, "fno");
    assert!(!Path::new(&resolved).exists());
    assert!(resolved.contains("FNO_BIN"));
    assert_eq!(declared, stub.to_str().unwrap());
}

#[test]
fn wait_class_help_skips_the_parent_push_and_question_still_pushes() {
    // A wait-class help appends its row at rung 0 and rung 3 with no
    // parent push; a question-class help routes off-session and pushes.
    let _env_guard = fno_bin_env_test_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let var = "FNO_LOOPCHECK_FNO_BIN";
    let prior = std::env::var(var).ok();
    let tmp = tempfile::tempdir().unwrap();
    let log = tmp.path().join("calls.log");
    let body = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> {}\nexit 1\n",
        log.to_string_lossy()
    );
    let stub = write_exec(tmp.path(), "fno", &body);
    std::env::set_var(var, stub.to_str().unwrap());
    let project = tmp.path().join("events.jsonl");
    let global = tmp.path().join("global.jsonl");
    let emit = |class: HelpClass, turn: &str| {
        let d = HelpDistress {
            // The waits climb on a fresh reason each turn; the question
            // keeps the bare one the push assertion reads.
            reason: match class {
                HelpClass::Wait => format!("stop-gate read failed at {turn}"),
                _ => "stop-gate read failed".to_string(),
            },
            evidence: None,
            kind: DistressKind::Help,
            class,
        };
        emit_help_distress_blocked(
            &project,
            &global,
            tmp.path(),
            "run-w",
            None,
            None,
            &d,
            turn,
            None,
        )
    };
    assert_eq!(emit(HelpClass::Wait, "turn-0"), Some(0));
    for (i, turn) in ["turn-1", "turn-2", "turn-3"].iter().enumerate() {
        assert_eq!(emit(HelpClass::Wait, *turn), Some(i as u64 + 1));
    }
    let after_waits = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(
        !after_waits.contains("push-parent"),
        "wait-class helps must not push to the parent: {after_waits}"
    );
    assert_eq!(emit(HelpClass::Question, "turn-q"), Some(0));
    match prior {
        Some(v) => std::env::set_var(var, v),
        None => std::env::remove_var(var),
    }
    let calls = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(
        calls.contains(
            "doctor event push-parent --type blocked --run run-w --reason stop-gate read failed"
        ),
        "a question-class help must still push: {calls}"
    );
    let rows = crate::events::committed_journal_text(&project)
        .lines()
        .filter(|l| l.contains("\"type\":\"blocked\""))
        .count();
    assert_eq!(rows, 5, "every help keeps its events.jsonl row");
}

#[test]
fn the_failed_read_directive_parses_to_the_wait_route() {
    // The stop gate's gh-error block reason carries a literal wait-class
    // tag, so a worker that echoes it into its own stop message lands on
    // the timer route instead of Unclassified -> lead mail.
    let msg = format!(
        "gh read 'pr_info_rest' failed; retrying next fire.{}",
        crate::loopcheck::failed_read_wait_directive("pr_info_rest", "timeout")
    );
    let distress = extract_help_distress(&msg).expect("the directive carries a parseable help tag");
    assert_eq!(distress.class, HelpClass::Wait);
    assert!(msg.contains("pr_info_rest"), "got: {msg}");
}

#[test]
fn a_second_turn_with_the_same_class_climbs_the_rung() {
    // Two stop fires on the same turn with reworded reasons write one
    // row; a later turn with the same reason writes none; a later turn
    // with a new reason writes rung 1.
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let _agents = crate::claims::EnvVarGuard::set(
        "FNO_AGENT_HOME",
        tmp.path().join("agents").to_str().unwrap(),
    );
    let project = tmp.path().join("events.jsonl");
    let global = tmp.path().join("global.jsonl");
    let mk = |reason: &str| HelpDistress {
        reason: reason.to_string(),
        evidence: None,
        kind: DistressKind::Help,
        class: HelpClass::EnvDenied,
    };
    assert!(append_blocked_event(
        &project,
        &global,
        tmp.path(),
        "run-a",
        None,
        None,
        &mk("wall a"),
        "turn-1",
        None,
    )
    .row()
    .is_some());
    assert!(append_blocked_event(
        &project,
        &global,
        tmp.path(),
        "run-a",
        None,
        None,
        &mk("wall a, reworded"),
        "turn-1",
        None,
    )
    .row()
    .is_none());
    assert!(
        append_blocked_event(
            &project,
            &global,
            tmp.path(),
            "run-a",
            None,
            None,
            &mk("wall a"),
            "turn-2",
            None,
        )
        .row()
        .is_none(),
        "a later turn restating the same reason is one event"
    );
    assert!(append_blocked_event(
        &project,
        &global,
        tmp.path(),
        "run-a",
        None,
        None,
        &mk("wall b"),
        "turn-3",
        None,
    )
    .row()
    .is_some());
    let rows: Vec<serde_json::Value> = crate::events::committed_journal_text(&project)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["data"]["rung"], 1);
    assert!(
        append_blocked_event(
            &project,
            &global,
            tmp.path(),
            "run-a",
            None,
            None,
            &mk("wall a"),
            "turn-4",
            None,
        )
        .row()
        .is_some(),
        "a block that recurs after a different one is a new event"
    );
}

/// One session files a help under two ids: the stop hook's scan uses the
/// harness session id and loop-check's the manifest's run id. The same
/// turn under either id is one event, and the rung counts both.
#[test]
fn a_help_filed_under_either_session_id_is_one_event() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    // A closure cannot tie its returned `&str` to its `&Path` argument.
    fn utf8(path: &Path) -> &str {
        path.to_str().unwrap()
    }
    let _spaces =
        crate::claims::EnvVarGuard::set("FNO_SPACES_DIR", utf8(&tmp.path().join("spaces")));
    let _agents =
        crate::claims::EnvVarGuard::set("FNO_AGENT_HOME", utf8(&tmp.path().join("agents")));
    let project = tmp.path().join("events.jsonl");
    let global = tmp.path().join("global.jsonl");
    let harness_session = "harness-two-ids";
    let emit = |run: &str, turn: &str| {
        let d = HelpDistress {
            // A fresh reason per turn: a restated one is the help
            // condition's quiet repeat, not a climb.
            reason: format!("ci pending at {turn}"),
            evidence: None,
            kind: DistressKind::Help,
            class: HelpClass::Wait,
        };
        emit_help_distress_blocked(
            &project,
            &global,
            tmp.path(),
            run,
            None,
            None,
            &d,
            turn,
            Some(harness_session),
        )
    };
    assert_eq!(
        emit(harness_session, "turn-1"),
        Some(0),
        "the stop hook files the help"
    );
    assert_eq!(
        emit("manifest-run-id", "turn-1"),
        None,
        "loop-check's read of the same turn writes nothing"
    );
    assert_eq!(
        emit(harness_session, "turn-2"),
        Some(1),
        "a new turn climbs the rung"
    );
    assert_eq!(
        emit("manifest-run-id", "turn-3"),
        Some(2),
        "the rung counts rows filed under either id"
    );
    let rows = crate::events::committed_journal_text(&project)
        .lines()
        .filter(|l| l.contains("\"type\":\"blocked\""))
        .count();
    assert_eq!(rows, 3, "one row per turn");
}

#[test]
fn every_help_class_routes_within_the_watcher_cap() {
    // Every class routes somewhere, and every wait backoff stays under
    // the 15-minute watcher cap.
    let all = [
        HelpClass::StalePlan,
        HelpClass::MissingPrereq,
        HelpClass::CiRed,
        HelpClass::Stuck,
        HelpClass::Held,
        HelpClass::Wait,
        HelpClass::EnvDenied,
        HelpClass::GateDeadlock,
        HelpClass::GateUnsatisfiable,
        HelpClass::Question,
        HelpClass::Budget,
        HelpClass::Unclassified,
    ];
    for class in all {
        for rung in [0u64, 1, 2, 5] {
            match crate::help_router::route(class, rung) {
                crate::help_router::Route::InSession(text) => assert!(!text.is_empty()),
                crate::help_router::Route::OffSession { text, .. } => {
                    assert!(!text.is_empty())
                }
                crate::help_router::Route::Timer { backoff_secs } => {
                    assert!(backoff_secs <= 900, "watcher cap is 15m");
                }
            }
        }
    }
}

/// The 1541-row shape: two sessions on one node restate one wait reason on every
/// turn. The first files a row; every later restatement, from either
/// session, writes none and re-arms the timer at the longest backoff. A new
/// reason speaks again.
#[test]
fn a_restated_wait_on_one_node_is_one_notice_across_sessions() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let _spaces = crate::claims::EnvVarGuard::set(
        "FNO_SPACES_DIR",
        tmp.path().join("spaces").to_str().unwrap(),
    );
    let _agents = crate::claims::EnvVarGuard::set(
        "FNO_AGENT_HOME",
        tmp.path().join("agents").to_str().unwrap(),
    );
    let project = tmp.path().join("events.jsonl");
    let global = tmp.path().join("global.jsonl");
    let emit = |session: &str, turn: &str, reason: &str| {
        let d = HelpDistress {
            reason: reason.to_string(),
            evidence: None,
            kind: DistressKind::Help,
            class: HelpClass::Wait,
        };
        emit_help_distress_blocked(
            &project,
            &global,
            tmp.path(),
            session,
            Some("x-bbbb"),
            None,
            &d,
            turn,
            Some(session),
        )
    };
    assert_eq!(emit("s1", "t1", "pr_hold is operator-only"), Some(0));
    for turn in ["t2", "t3", "t4"] {
        assert_eq!(emit("s1", turn, "pr_hold is operator-only"), None);
    }
    assert_eq!(
        emit("s2", "u1", "pr_hold is operator-only"),
        None,
        "a second session on the node shares the key"
    );
    assert_eq!(emit("s1", "t5", "hold lifted, CI red"), Some(1));
    let blocked = crate::events::committed_journal_text(&project)
        .lines()
        .filter(|l| l.contains("\"type\":\"blocked\""))
        .count();
    assert_eq!(blocked, 2, "one notice per reason on the key");
    let longest_timers =
        crate::events::committed_journal_text(&crate::paths::events_path(tmp.path()))
            .lines()
            .filter(|l| l.contains("\"type\":\"help_route\"") && l.contains("\"backoff_secs\":900"))
            .count();
    assert_eq!(
        longest_timers, 4,
        "each quiet repeat keeps the session's re-check armed"
    );
    // A climbing class still escalates on a restated reason: rungs 0 and 1
    // block in-session, rung 2 is the first lead step, and only rung 3 is
    // the repeat.
    let settled: Vec<bool> = (0..4)
        .map(|rung| crate::help_router::settled(HelpClass::Stuck, rung))
        .collect();
    assert_eq!(settled, [false, false, false, true]);
    assert!(!crate::help_router::settled(HelpClass::Budget, 1));
}

#[test]
fn reworded_help_on_a_ruled_question_is_a_repeat() {
    let prior = vec!["blocked on q-97549e5a, user-held".to_string()];
    assert!(repeats_ruled_question(
        &prior,
        "still blocked: q-97549e5a open"
    ));
    assert!(!repeats_ruled_question(&prior, "blocked on q-0badf00d"));
    assert!(!repeats_ruled_question(&prior, "blocked, no question id"));
    assert_eq!(question_id("seq-1 then q-ab12"), Some("q-ab12"));
}
