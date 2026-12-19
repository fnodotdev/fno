use super::*;

/// Every guard renders one tag, a way out and an override, and only an
/// attended Claude session that is no fno worker gets `ask`.
#[test]
fn every_guard_renders_tag_way_out_and_override_and_only_attended_claude_asks() {
    for g in Guard::ALL {
        let (way_out, override_hint) = g.contract();
        assert!(!way_out.trim().is_empty(), "{}: empty way out", g.tag());
        assert!(
            !override_hint.trim().is_empty(),
            "{}: empty override",
            g.tag()
        );
        let text = Refusal::new(g, format!("[fno {}] why it stopped", g.tag())).render();
        let head = format!("[fno {}] why it stopped\nWay out: ", g.tag());
        assert!(text.starts_with(&head), "{}: {text}", g.tag());
        assert!(text.contains("\nOverride: "), "{}: {text}", g.tag());
    }

    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |k: &str| {
            pairs
                .iter()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| (*v).to_string())
        }
    };
    const ATT: (&str, &str) = ("CLAUDE_CODE_SESSION_ATTENDED", "1");
    assert!(asks_with(env(&[("CLAUDECODE", "1"), ATT])));
    assert!(asks_with(env(&[("CLAUDE_PLUGIN_ROOT", "/p"), ATT])));
    assert!(
        !asks_with(env(&[("CLAUDECODE", "1")])),
        "attendance unknown"
    );
    assert!(!asks_with(env(&[
        ("CLAUDECODE", "1"),
        ("CLAUDE_CODE_SESSION_ATTENDED", "0")
    ])));
    assert!(!asks_with(env(&[
        ("CLAUDECODE", "1"),
        ATT,
        ("FNO_AGENT_SELF", "w1")
    ])));
    assert!(!asks_with(env(&[
        ("CLAUDECODE", "1"),
        ATT,
        ("CODEX_THREAD_ID", "t")
    ])));
    assert!(!asks_with(env(&[
        ("CLAUDE_PLUGIN_ROOT", "/p"),
        ATT,
        ("FNO_HOOK_HARNESS", "pi")
    ])));
    assert!(!asks_with(env(&[ATT])));
    let ask = answer("r", true);
    assert_eq!(
        ask.pointer("/hookSpecificOutput/permissionDecision"),
        Some(&json!("ask"))
    );
    assert!(ask.pointer("/decision").is_none());
    let deny = answer("r", false);
    assert_eq!(
        deny.pointer("/hookSpecificOutput/permissionDecision"),
        Some(&json!("deny"))
    );
    assert_eq!(deny.pointer("/decision"), Some(&json!("block")));
}
