use super::*;
use std::collections::HashMap;

#[test]
fn using_fno_carriers_pick_the_harness_and_the_answer_shape() {
    let payload = Payload::parse(r#"{"source":"compact","session_id":"s1"}"#);
    let with = |pairs: &[(&str, &str)]| {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k: &str| map.get(k).cloned()
    };
    // opencode's runner sets CLAUDE_PLUGIN_ROOT; FNO_HOOK_HARNESS still wins.
    let env = with(&[
        ("CLAUDE_PLUGIN_ROOT", "/p"),
        ("FNO_HOOK_HARNESS", "opencode"),
    ]);
    assert_eq!(
        harness_session(&env, &payload),
        Some(("opencode".into(), "s1".into()))
    );
    let env = with(&[
        ("CLAUDE_PLUGIN_ROOT", "/p"),
        ("CLAUDE_CODE_SESSION_ID", "c9"),
    ]);
    assert_eq!(
        harness_session(&env, &payload),
        Some(("claude".into(), "c9".into()))
    );
    // A codex subagent thread (thread id differs) reads the payload id.
    let env = with(&[
        ("FNO_PLATFORM", "codex"),
        ("CODEX_THREAD_ID", "t"),
        ("CODEX_SESSION_ID", "u"),
    ]);
    assert_eq!(
        harness_session(&env, &payload),
        Some(("codex".into(), "s1".into()))
    );
    let agy = Payload::parse(r#"{"conversationId":"a1"}"#);
    let env = with(&[("FNO_HOOK_HARNESS", "agy")]);
    assert_eq!(
        harness_session(&env, &agy),
        Some(("agy".into(), "a1".into()))
    );
    assert_eq!(harness_session(&with(&[]), &payload), None);
    assert_eq!(harness_session(&env, &Payload::default()), None);

    let args = join_report_args("pi", "s1", Some("/t.jsonl"), "skill:x", true);
    assert_eq!(
            args.join(" "),
            "report --kind join --harness pi --session-id s1 --preamble-due --mark --transcript /t.jsonl --trigger skill:x --compacted"
        );

    let text = preamble("BODY\n\n");
    assert!(text.starts_with("<EXTREMELY_IMPORTANT>\nYou are in a footnote-enabled project."));
    assert!(text.ends_with("\n\nBODY\n</EXTREMELY_IMPORTANT>"));
    assert_eq!(
        render("agy", "PreInvocation", "C", false, false).to_string(),
        r#"{"injectSteps":[{"ephemeralMessage":"C"}]}"#
    );
    assert_eq!(
        render("claude", "S", "C", true, true).to_string(),
        r#"{"additional_context":"C"}"#
    );
    assert_eq!(
        render("claude", "S", "C", false, true).to_string(),
        r#"{"additionalContext":"C"}"#
    );
    assert_eq!(
        render("claude", "UserPromptSubmit", "C", false, false)["hookSpecificOutput"]
            ["hookEventName"],
        "UserPromptSubmit"
    );
}

#[test]
fn plugin_root_pointer_primes_a_stage_or_checkout_never_a_worktree() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let ptr = home.join("install/plugin-root");
    let plugin = |name: &str, git: Option<bool>| {
        let root = tmp.path().join(name);
        std::fs::create_dir_all(root.join(".claude-plugin")).unwrap();
        std::fs::write(root.join(".claude-plugin/plugin.json"), "{}").unwrap();
        match git {
            Some(true) => std::fs::create_dir_all(root.join(".git")).unwrap(),
            Some(false) => std::fs::write(root.join(".git"), "gitdir: /x\n").unwrap(),
            None => {}
        }
        root
    };
    let codex_home = tmp.path().join("codex");
    let prime = |root: &Path| prime_plugin_root_pointer(root, &home, &codex_home);
    let stage = plugin("stage", None);
    std::fs::create_dir_all(home.join("install")).unwrap();
    std::fs::write(&ptr, "/stale/copy\n").unwrap();
    prime(&stage);
    let want = format!("{}\n", stage.display());
    assert_eq!(std::fs::read_to_string(&ptr).unwrap(), want);

    prime(&plugin("wt", Some(false)));
    assert_eq!(std::fs::read_to_string(&ptr).unwrap(), want);
    prime(&tmp.path().join("bare"));
    assert_eq!(std::fs::read_to_string(&ptr).unwrap(), want);

    let canon = plugin("canon", Some(true));
    prime(&canon);
    assert_eq!(
        std::fs::read_to_string(&ptr).unwrap(),
        format!("{}\n", canon.display())
    );

    let bundle = plugin("codex/plugins/cache/fno/fno/0.3.0", None);
    std::fs::write(&ptr, &want).unwrap();
    prime(&bundle);
    assert_eq!(std::fs::read_to_string(&ptr).unwrap(), want);
    // With no other live copy it is the only root an env-less reader has.
    std::fs::write(&ptr, "/stale/copy\n").unwrap();
    prime(&bundle);
    assert_eq!(
        std::fs::read_to_string(&ptr).unwrap(),
        format!("{}\n", bundle.display())
    );
}

#[test]
fn bootstrap_reason_names_a_foreign_manager_or_lost_dns_and_is_silent_when_healthy() {
    let dns_ok = "DNS configuration\n\nresolver #1\n  nameserver[0] : 1.1.1.1\n";
    let foreign = bootstrap_reason("Background\n", dns_ok).unwrap();
    assert!(
        foreign.contains("launchctl managername reads Background"),
        "{foreign}"
    );
    let lost = bootstrap_reason("Aqua\n", "No DNS configuration available\n").unwrap();
    assert!(lost.contains("lost its GUI bootstrap"), "{lost}");
    assert_eq!(bootstrap_reason("Aqua\n", dns_ok), None);
    assert_eq!(bootstrap_reason("", dns_ok), None);
}
