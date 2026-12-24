use super::{
    build_report, parse, read_session, text_lines, Dialect, Part, Session, Store, Tally, Window,
};
use serde_json::{json, Value};

const SECRET: &str = "the private words of a mail";
const RULE: &str = "- D1 (inform): stage files by name";

fn window() -> Window {
    Window {
        since: "2026-12-10T00:00:00.000Z".into(),
        until: "2026-12-24T00:00:00.000Z".into(),
    }
}

/// Stamp each record inside the window, one minute apart.
fn transcript(records: Vec<Value>) -> String {
    let stamped = records.into_iter().enumerate().map(|(minute, mut record)| {
        if let Some(fields) = record.as_object_mut() {
            let at = format!("2026-12-20T10:{minute:02}:00.000Z");
            fields.entry("timestamp").or_insert(json!(at));
        }
        format!("{record}\n")
    });
    stamped.collect()
}

fn read(records: Vec<Value>, dialect: Dialect) -> Session {
    read_session(transcript(records).as_bytes(), dialect, &window()).unwrap()
}

fn tally(session: &Session, part: Part) -> (u64, u64) {
    let Tally { first, repeats } = session.parts.get(&part).copied().unwrap_or_default();
    (first, repeats)
}

fn chars(text: &str) -> u64 {
    text.chars().count() as u64
}

fn prompt_hook() -> Value {
    let text = format!(
        "## Rules governing this prompt\n\n{RULE}\n- D2 (warn): never force push\n\n<system-reminder>\n[fno mail] 1 message(s)\nfmail-1 {SECRET}\n</system-reminder>"
    );
    json!({"type": "attachment", "attachment": {
        "type": "hook_additional_context", "hookEvent": "UserPromptSubmit", "content": [text]}})
}

fn claude_call(id: &str, name: &str, input: Value) -> Value {
    json!({"type": "assistant", "message": {"content": [
        {"type": "tool_use", "id": id, "name": name, "input": input}]}})
}

fn claude_result(id: &str, text: &str) -> Value {
    json!({"type": "user", "message": {"content": [
        {"type": "tool_result", "tool_use_id": id, "content": text}]}})
}

fn claude_body(skill: &str) -> Value {
    let text = format!("Base directory for this skill: /h/.fno/install/skills/{skill}\n\nbody");
    json!({"type": "user", "isMeta": true, "message": {"content": [{"type": "text", "text": text}]}})
}

const CLAUDE_REFERENCE: &str = "/h/.fno/install/skills/target/references/init-state.md";

fn claude_session() -> Session {
    let read_reference = || claude_call("t1", "Read", json!({"file_path": CLAUDE_REFERENCE}));
    let probe = "fno doctor plugin-file /h/.fno/install/skills/review/SKILL.md | head -1";
    let edit = json!({"file_path": "skills/target/references/resume.md", "old_string": "a"});
    read(
        vec![
            json!({"type": "attachment", "attachment": {"type": "skill_listing",
                "content": "- fno:target: ship it\n- other: no"}}),
            claude_body("target"),
            claude_body("ship"),
            prompt_hook(),
            prompt_hook(),
            read_reference(),
            claude_result("t1", "reference"),
            read_reference(),
            claude_result("t1", "reference"),
            claude_call("t2", "Bash", json!({"command": probe})),
            claude_result("t2", "PLUGIN_FILE_FRESH"),
            claude_call("t3", "Edit", edit),
            claude_result("t3", "edited"),
            json!({"type": "user", "message": {"content": format!("`@lead` fmail-2 {SECRET}")}}),
            json!({"type": "user", "isCompactSummary": true, "message": {"content": "summary"}}),
            prompt_hook(),
        ],
        Dialect::Claude,
    )
}

fn a_claude_session_counts_each_part_once_per_compaction() {
    let session = claude_session();
    assert_eq!(session.compactions, 1);
    assert_eq!(
        tally(&session, Part::Catalog),
        (chars("- fno:target: ship it"), 0)
    );
    // The repeated call id, the freshness probe and the edit add nothing.
    assert_eq!(tally(&session, Part::References), (chars("reference"), 0));
    let opened: Vec<&str> = session
        .opened
        .iter()
        .map(|(_, file)| file.as_str())
        .collect();
    assert_eq!(opened, ["init-state.md"]);
    // Three prompts: new, repeated, and new again after the compaction.
    let rules = chars(RULE) + chars("- D2 (warn): never force push");
    assert_eq!(tally(&session, Part::Rules), (2 * rules, rules));
    assert_eq!(
        session.prompt_inform,
        Some(Tally {
            first: 2 * chars(RULE),
            repeats: chars(RULE)
        })
    );
    let (first, repeats) = tally(&session, Part::Mail);
    assert!(first > 2 * repeats, "the turn that is a mail counts too");
    assert!(repeats > chars(SECRET));
}

fn a_codex_session_reads_its_own_shapes() {
    let item = |payload: Value| json!({"type": "response_item", "payload": payload});
    let open = |id: &str, file: &str| {
        let call = format!("exec(\"cat /h/.fno/install/skills/target/{file}\")");
        item(json!({"type": "custom_tool_call", "call_id": id, "name": "exec", "input": call}))
    };
    let output = |id: &str| {
        item(json!({"type": "custom_tool_call_output", "call_id": id,
            "output": [{"type": "input_text", "text": "0123456789"}]}))
    };
    let hook = || {
        let text = format!("## Rules governing this prompt\n{RULE}\n");
        item(json!({"type": "message", "role": "developer",
            "content": [{"type": "input_text", "text": text}]}))
    };
    let probe = "exec(\"fno doctor plugin-file /h/plugins/skills/review/SKILL.md | cat\")";
    let session = read(
        vec![
            json!({"type": "session_meta", "payload": {"source": {"subagent": "x"}}}),
            open("c1", "SKILL.md"),
            output("c1"),
            output("c1"),
            open("c2", "references/resume.md"),
            output("c2"),
            item(json!({"type": "function_call", "call_id": "c3", "arguments": probe})),
            item(json!({"type": "function_call_output", "call_id": "c3", "output": "fresh"})),
            item(json!({"type": "message", "role": "user",
                "content": [{"type": "input_text", "text": format!("`@lead` fmail-3 {SECRET}")}]})),
            hook(),
            hook(),
            json!({"type": "compacted", "payload": {"message": "summary"}}),
            hook(),
        ],
        Dialect::Codex,
    );
    assert!(session.subagent);
    assert_eq!(session.compactions, 1);
    assert!(session.skills.iter().eq(["target"]));
    assert_eq!(tally(&session, Part::Entry), (10, 0));
    assert_eq!(tally(&session, Part::References), (10, 0));
    assert_eq!(tally(&session, Part::Rules), (2 * chars(RULE), chars(RULE)));
    assert_eq!(tally(&session, Part::Mail).1, 0);
    assert!(tally(&session, Part::Mail).0 > chars(SECRET));
    assert_eq!(session.prompt_inform, None, "Codex does not name the event");
}

fn records_outside_the_window_are_not_counted_but_are_remembered() {
    let at = |stamp: &str| {
        let mut hook = prompt_hook();
        if let Some(fields) = hook.as_object_mut() {
            fields.insert("timestamp".into(), json!(stamp));
        }
        hook
    };
    let mut loaded = claude_body("lead");
    if let Some(fields) = loaded.as_object_mut() {
        fields.insert("timestamp".into(), json!("2026-12-09T09:00:00.000Z"));
    }
    let records = vec![
        loaded,
        at("2026-12-09T10:00:00.000Z"),
        at("2026-12-20T10:00:00.000Z"),
        at("2026-12-25T10:00:00.000Z"),
    ];
    let session = read(records, Dialect::Claude);
    let (first, repeats) = tally(&session, Part::Rules);
    assert!(
        session.skills.contains("lead"),
        "loaded before, still a lead"
    );
    assert!(session.skill_text.is_empty(), "its text came before");
    assert_eq!(first, 0, "the rule was shown before the window opened");
    assert_eq!(
        repeats,
        chars(RULE) + chars("- D2 (warn): never force push")
    );
}

fn the_report_says_unknown_and_never_prints_a_message() {
    let store = Store {
        sessions: vec![claude_session()],
        unreadable: 0,
    };
    let source = tempfile::tempdir().unwrap();
    let stores = vec![("claude", Some(store)), ("codex", None)];
    let report = build_report(window(), source.path(), stores);
    let text = text_lines(&report).join("\n");
    let json = json!(report).to_string();
    for output in [&text, &json] {
        assert!(!output.contains(SECRET), "{output}");
        assert!(!output.contains("stage files"), "{output}");
    }
    assert!(text.contains("codex: unknown"), "{text}");
    assert!(
        text.contains("no session opened: unknown of unknown"),
        "{text}"
    );
    assert!(
        text.contains("1 reached ship, 0 of them opened no target reference"),
        "{text}"
    );
    // The only target session had a compaction, so its skill text has no median.
    assert!(
        text.contains("0 session(s) that loaded it here with no compaction: median unknown"),
        "{text}"
    );

    let references = source.path().join("skills/target/references");
    std::fs::create_dir_all(&references).unwrap();
    for file in ["init-state.md", "resume.md"] {
        std::fs::write(references.join(file), "").unwrap();
    }
    let store = Store {
        sessions: vec![claude_session()],
        unreadable: 0,
    };
    let report = build_report(window(), source.path(), vec![("claude", Some(store))]);
    assert_eq!(
        report.references_never_opened,
        Some(vec!["target/resume.md".into()])
    );
}

fn a_bad_flag_or_value_is_refused() {
    let args = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
    let ok = parse(&args(&[
        "--delivered",
        "--days",
        "2",
        "--until",
        "2026-12-24T00:00:00Z",
    ]));
    let window = ok.expect("valid flags").window;
    assert_eq!(window.since, "2026-12-22T00:00:00.000Z");
    for bad in [
        &["--days", "0"][..],
        &["--days"],
        &["--until", "soon"],
        &["--context-host", "."],
    ] {
        assert!(parse(&args(bad)).is_none(), "{bad:?}");
    }
}

/// The contracts share one fixture family. Each check names its own.
#[test]
fn delivered_text_is_counted_and_never_printed() {
    a_claude_session_counts_each_part_once_per_compaction();
    a_codex_session_reads_its_own_shapes();
    records_outside_the_window_are_not_counted_but_are_remembered();
    the_report_says_unknown_and_never_prints_a_message();
    a_bad_flag_or_value_is_refused();
}
