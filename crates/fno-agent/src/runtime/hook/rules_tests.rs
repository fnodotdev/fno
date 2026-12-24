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

/// The seen set belongs to one context: a parent and its subagent share a
/// session id, a compaction or a clear empties the set, a resume keeps it.
#[test]
fn an_inform_prints_once_per_reader_until_its_context_empties() {
    let root = tempfile::tempdir().unwrap();
    let rules = crate::rules::parse_file(
        "[[rule]]\nid = \"told\"\naction = \"inform\"\ntext = \"t\"\n[rule.when]\nevents = [\"prompt\", \"pre-tool\"]\n\
         [[rule]]\nid = \"loud\"\naction = \"warn\"\ntext = \"w\"\n[rule.when]\nevents = [\"prompt\", \"pre-tool\"]\n",
    )
    .unwrap()
    .rule;
    let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
    let ask = |payload: &Payload, kind: &str, late: bool| {
        let ev = Event {
            kind: kind.into(),
            ..Event::default()
        };
        let mut ruling = crate::rules_source::Ruling {
            decision: crate::rules::decide(&rules, &ev, today),
            unread: vec!["x".into()],
        };
        let reader = payload.reader().unwrap();
        drop_seen(root.path(), &mut ruling, &reader, kind, || late);
        let mut said: Vec<String> = ruling.decision.fires.into_iter().map(|f| f.rule).collect();
        said.extend(ruling.unread);
        said.join(" ")
    };
    let parent = Payload::parse(r#"{"session_id":"s"}"#);
    let child = Payload::parse(r#"{"session_id":"s","agent_id":"a"}"#);

    assert_eq!(ask(&parent, "prompt", true), "loud told x");
    assert_eq!(
        ask(&parent, "prompt", false),
        "loud told x",
        "late: unmarked"
    );
    assert_eq!(ask(&parent, "prompt", false), "loud x");
    assert_eq!(ask(&child, "prompt", false), "loud told x");
    assert_eq!(ask(&parent, "pre-tool", false), "loud x");
    assert_eq!(ask(&parent, "pre-tool", false), "loud", "unread, per call");

    for (event, source, emptied) in [
        ("SessionStart", "resume", false),
        ("SessionStart", "compact", true),
        ("SessionStart", "clear", true),
        ("PostCompact", "", true),
    ] {
        let start = Payload {
            source: Some(source.into()),
            ..parent.clone()
        };
        assert_eq!(start.context_emptied(event), emptied, "{event} {source}");
    }
    forget_seen(root.path(), &child);
    assert_eq!(ask(&parent, "prompt", false), "loud x", "the child's own");
    forget_seen(root.path(), &parent);
    assert_eq!(ask(&parent, "prompt", false), "loud told x");
}
