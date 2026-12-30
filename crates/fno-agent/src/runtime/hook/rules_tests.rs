use super::*;

#[test]
fn a_warn_renders_context_and_a_block_renders_the_deny() {
    let rule = |action: &str| {
        crate::rules::parse_file(&format!(
                "[[rule]]\nid = \"local-build-freeze\"\naction = \"{action}\"\nwhy = \"local cargo builds are frozen\"\n[rule.when]\nevents = [\"pre-tool\"]\ntools = [\"Bash\"]\ncommands = [\"cargo build*\"]\n"
            ))
            .unwrap()
            .rule
    };
    let ev = Event {
        kind: "pre-tool".into(),
        tool: Some("Bash".into()),
        command: Some("cargo build -p fno".into()),
        ..Event::default()
    };
    let today = chrono::NaiveDate::from_ymd_opt(2026, 10, 28).unwrap();
    let warn = crate::rules::decide(&rule("warn"), &ev, today);
    let Rendered::Context(out) = render(&ev, &warn, &[], "PreToolUse") else {
        panic!("a warn renders context");
    };
    let text = out["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(text.contains("local-build-freeze"), "{text}");
    let block = crate::rules::decide(&rule("block"), &ev, today);
    let Rendered::Block(reason) = render(&ev, &block, &[], "PreToolUse") else {
        panic!("an uncapped block denies");
    };
    assert!(reason.contains("local-build-freeze"), "{reason}");
    assert!(matches!(
        render(
            &ev,
            &crate::rules::decide(&[], &ev, today),
            &[],
            "PreToolUse"
        ),
        Rendered::Allow
    ));
    let unread = render(
        &ev,
        &crate::rules::decide(&[], &ev, today),
        &["the rule set (x)".into()],
        "",
    );
    assert!(
        matches!(unread, Rendered::Context(_)),
        "an unread source is said, never silent"
    );
}

#[test]
fn a_payload_with_nothing_to_decide_has_no_event() {
    let cwd = Path::new("/");
    assert!(event_of("pre-tool", &json!({"tool_input": {}}), cwd).is_none());
    assert!(event_of("prompt", &json!({}), cwd).is_none());
    let ev = event_of("prompt", &json!({"prompt": "/fno:blueprint x-aaaa"}), cwd).unwrap();
    assert_eq!(ev.skill.as_deref(), Some("fno:blueprint"));
    assert_eq!(ev.node.as_deref(), Some("x-aaaa"));
}

/// Words reach a context once: one session or subagent, one project, until a
/// compaction or a clear. An edit, or any doubt about the reader, prints.
#[test]
fn an_inform_prints_once_per_context_and_again_when_its_words_change() {
    let root = tempfile::tempdir().unwrap();
    let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
    let ask = |payload: Value, project: &str, words: (&str, &str), late: bool| {
        let when = "[rule.when]\nevents = [\"prompt\", \"pre-tool\"]";
        let rules = crate::rules::parse_file(&format!(
            "[[rule]]\nid = \"told\"\naction = \"inform\"\ntext = \"{}\"\ninstead = \"{}\"\n{when}\n\
             [[rule]]\nid = \"loud\"\naction = \"warn\"\ntext = \"w\"\n{when}\n",
            words.0, words.1
        ))
        .unwrap()
        .rule;
        let hook = Payload::parse(&payload.to_string());
        let kind = hook.tool_name.as_ref().map_or("prompt", |_| "pre-tool");
        let mut ev = event_of(kind, &payload, root.path()).unwrap();
        ev.project = Some(project.into());
        let mut ruling = crate::rules_source::Ruling {
            decision: crate::rules::decide(&rules, &ev, today),
            unread: vec!["unread".into()],
        };
        if let Some(reader) = hook.reader() {
            drop_seen(root.path(), &mut ruling, &reader, &ev, || late);
        }
        let mut said: Vec<String> = ruling.decision.fires.into_iter().map(|f| f.rule).collect();
        said.extend(ruling.unread);
        said.join(" ")
    };
    const ALL: &str = "loud told unread";
    const REPEAT: &str = "loud unread";
    let a = ("a", "x");
    let parent = json!({"session_id": "s1", "prompt": "go"});
    let tool = json!({"session_id": "s1", "tool_name": "Bash"});
    let mail = json!({"session_id": "s1", "prompt": "`@lead · fmail-1`\ngo"});
    let child = json!({"session_id": "s1", "prompt": "go", "agent_id": "a"});

    assert_eq!(ask(parent.clone(), "p", a, true), ALL);
    assert_eq!(ask(parent.clone(), "p", a, false), ALL, "late is unmarked");
    assert_eq!(ask(parent.clone(), "p", a, false), REPEAT);
    assert_eq!(ask(mail, "p", a, false), REPEAT, "a mail wake");
    assert_eq!(ask(child.clone(), "p", a, false), ALL, "a subagent");
    assert_eq!(ask(parent.clone(), "p", ("b", "x"), false), ALL, "text");
    assert_eq!(ask(parent.clone(), "p", ("b", "y"), false), ALL, "instead");
    assert_eq!(ask(tool.clone(), "p", a, false), ALL, "the edit undone");
    assert_eq!(ask(tool.clone(), "p", a, false), "loud", "unread per call");
    assert_eq!(
        ask(parent.clone(), "p", a, false),
        REPEAT,
        "tool, then prompt"
    );
    assert_eq!(ask(parent.clone(), "q", a, false), ALL, "a project switch");

    for unsure in [
        json!({"prompt": "go"}),
        json!({"session_id": "s1", "prompt": "go", "transcript_path": "/c/s1/subagents/agent-1.jsonl"}),
        json!({"session_id": "s1", "prompt": "go", "transcript_path": "/c/rollout-1-z.jsonl"}),
    ] {
        assert_eq!(ask(unsure.clone(), "q", a, false), ALL);
        assert_eq!(ask(unsure.clone(), "q", a, false), ALL, "{unsure}");
    }

    for (event, source, emptied) in [
        ("SessionStart", "resume", false),
        ("SessionStart", "compact", true),
        ("SessionStart", "clear", true),
        ("PostCompact", "", true),
    ] {
        let start = Payload::parse(&json!({"source": source}).to_string());
        assert_eq!(start.context_emptied(event), emptied, "{event} {source}");
    }
    let forget = |of: &Value| forget_seen(root.path(), &Payload::parse(&of.to_string()));
    forget(&child);
    assert_eq!(
        ask(parent.clone(), "q", a, false),
        REPEAT,
        "the child's own"
    );
    forget(&parent);
    assert_eq!(ask(parent, "q", a, false), ALL);
    assert_eq!(
        ask(tool, "q", a, false),
        "loud",
        "only the rules are cleared"
    );

    let set = |v: &str| {
        std::fs::create_dir_all(root.path().join(".fno")).unwrap();
        let text = format!("[context]\nrepeat_rules = {v}\n");
        std::fs::write(root.path().join(".fno/config.toml"), text).unwrap();
        (
            once_only(root.path(), "prompt"),
            once_only(root.path(), "pre-tool"),
        )
    };
    assert_eq!(set("true"), (false, true));
    assert_eq!(set("false"), (true, true));
}

#[test]
fn a_typed_skill_names_its_harness_and_reads_as_fno() {
    let none = |_: &str| None;
    assert_eq!(caller_harness(Some("ses_abc123"), none), "opencode");
    let pi = |key: &str| (key == "FNO_HOOK_HARNESS").then(|| "pi".to_string());
    assert_eq!(caller_harness(Some("ses_abc123"), pi), "pi");
    assert_eq!(caller_harness(None, none), "claude");

    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("skills/target");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("SKILL.md"), "").unwrap();
    let read = |typed: &str| footnote_skill(typed, Some(root.path()));
    assert_eq!(read("skill:target"), "fno:target");
    assert_eq!(read("skill:mine"), "skill:mine", "a person's own skill");
    assert_eq!(read("fno:target"), "fno:target");
}
