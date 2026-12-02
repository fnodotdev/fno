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
