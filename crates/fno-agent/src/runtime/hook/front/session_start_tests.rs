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

    let text = preamble("BODY\n\n", None);
    assert!(text.starts_with("<EXTREMELY_IMPORTANT>\nYou are in a footnote-enabled project."));
    assert!(text.ends_with("\n\nBODY\n</EXTREMELY_IMPORTANT>"));

    let text = preamble("BODY", Some("EXTRA\n"));
    assert!(text.ends_with("\n\nBODY\n\nEXTRA\n</EXTREMELY_IMPORTANT>"));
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
fn tracked_addition_fires_only_chosen_or_governed_ac2_hp_err() {
    use crate::backlog::tracking::Choice;
    let guide = "# g\n\npre\n\n## Tracked work\n\nSave the node.\n\n## Other\n\nignored\n";
    // AC2-HP: a managed project (chosen On) gets the tracked section.
    let on = tracked_addition(&Choice::On, false, guide).expect("on");
    assert!(on.starts_with("## Tracked work"), "{on}");
    assert!(on.contains("Save the node."), "{on}");
    assert!(!on.contains("ignored"), "{on}");
    // AC2-HP: a session that just ran Target anywhere is governed, even
    // where chosen reads Off, and gets the same section.
    let governed = tracked_addition(&Choice::Off, true, guide).expect("governed");
    assert!(governed.starts_with("## Tracked work"), "{governed}");
    // AC2-ERR: an ordinary session in an unmanaged, ungoverned project gets
    // nothing - no filing order, no relay contract, no facts rule.
    assert_eq!(tracked_addition(&Choice::Off, false, guide), None);
}

#[test]
fn tracked_addition_names_an_unreadable_config_without_settling_on_or_off() {
    use crate::backlog::tracking::Choice;
    let guide = "# g\n\npre\n\n## Tracked work\n\nSave the node.\n\n## Other\n\nignored\n";
    let path = PathBuf::from("/repo/.fno/config.toml");
    let line = tracked_addition(&Choice::Unreadable(path.clone()), false, guide).expect("line");
    assert!(line.contains(&path.display().to_string()), "{line}");
    assert!(line.contains("Tell the user"), "{line}");
    // An ungoverned session never gets the section on an unreadable config -
    // it is a visible miss, never a guessed On.
    assert!(!line.contains("Save the node."), "{line}");
    // Finding 6 (scarlett's review of PR 1747): governed wins. A governed
    // session with a broken config gets BOTH the section and the warning,
    // never the warning alone.
    let line = tracked_addition(&Choice::Unreadable(path), true, guide).expect("line");
    assert!(line.contains("Tell the user"), "{line}");
    assert!(line.contains("Save the node."), "{line}");
}

#[test]
fn preamble_and_tracked_wrap_frame_the_tracked_section() {
    let combined = preamble("BODY", Some("## Tracked work\n\nSave it."));
    assert!(combined.contains("BODY\n\n## Tracked work"), "{combined}");
    assert!(
        combined.ends_with("Save it.\n</EXTREMELY_IMPORTANT>"),
        "{combined}"
    );

    let alone = tracked_wrap("## Tracked work\n\nSave it.\n");
    assert_eq!(
        alone,
        "<EXTREMELY_IMPORTANT>\n## Tracked work\n\nSave it.\n</EXTREMELY_IMPORTANT>"
    );
}

#[test]
fn skill_and_guide_agree_to_save_nothing_unless_asked_or_tracked_ac2_edge() {
    let skill = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/using-fno/SKILL.md"),
    )
    .expect("SKILL.md");
    assert!(
        !skill.contains("File the node, never ask first"),
        "the stub must not order filing unconditionally"
    );
    assert!(skill.contains("save nothing"), "{skill}");

    let guide = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/using-fno/GUIDE.md"),
    )
    .expect("GUIDE.md");
    assert!(guide.contains("## Tracked work"), "{guide}");
    assert!(
        guide.contains("File the node, never ask first"),
        "the filing rule moved to Tracked work, not deleted"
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

fn context_groups() -> serde_json::Map<String, serde_json::Value> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let file: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(root.join("../../hooks/context-hooks.json"))
            .expect("context-hooks.json"),
    )
    .expect("context-hooks.json parses");
    file.get("groups")
        .and_then(serde_json::Value::as_object)
        .cloned()
        .expect("groups object")
}

#[test]
fn no_cached_session_start_group_runs_a_session_bound_producer() {
    // hooks/context-run.sh routes these four groups to the live leg, which
    // never caches; every other group replays through the 24h cache.
    let live = [
        "claude-session-start-live",
        "codex-session-start-live",
        "codex-whoami",
        "codex-post-compact",
    ];
    let groups = context_groups();
    // Admit arm: the live claude group does carry the announcer, so the deny
    // arm below guards real content instead of passing on an empty file.
    let live_claude = groups
        .get("claude-session-start-live")
        .and_then(|g| g.get("producers"))
        .and_then(serde_json::Value::as_array)
        .expect("claude-session-start-live producers");
    assert!(
        live_claude
            .iter()
            .any(|p| p.get("id").and_then(serde_json::Value::as_str) == Some("inject-announce")),
        "claude-session-start-live must run inject-announce"
    );
    // Admit arm: the live codex group carries the four session-bound
    // producers, so the cached codex group shedding them is a real move.
    let live_codex = groups
        .get("codex-session-start-live")
        .and_then(|g| g.get("producers"))
        .and_then(serde_json::Value::as_array)
        .expect("codex-session-start-live producers");
    const SESSION_BOUND: [&str; 4] = [
        "register-session-start",
        "inject-mail-drain-session-start",
        "outstanding-session-start",
        "spawn-seed-provenance-session-start",
    ];
    for id in SESSION_BOUND {
        assert!(
            live_codex
                .iter()
                .any(|p| p.get("id").and_then(serde_json::Value::as_str) == Some(id)),
            "codex-session-start-live must run {id}"
        );
    }
    // Deny arm: a producer the live claude group already runs, the announcer
    // itself, or any audience-filtered producer never runs in a cached
    // group. A cached replay of a lifted hold is the bug this guards.
    let mut leaked: Vec<String> = Vec::new();
    for (name, group) in &groups {
        if live.contains(&name.as_str()) {
            continue;
        }
        let producers = match group.get("producers").and_then(serde_json::Value::as_array) {
            Some(v) => v,
            None => continue,
        };
        for p in producers {
            let id = p
                .get("id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let live_id = live_claude
                .iter()
                .any(|lp| lp.get("id").and_then(serde_json::Value::as_str) == Some(id));
            if id == "inject-announce" || live_id || p.get("audience").is_some() {
                leaked.push(format!("{name}: {id}"));
            }
        }
    }
    assert!(
        leaked.is_empty(),
        "cached groups run session-bound producers: {leaked:?}"
    );
    // The codex wrapper no longer appends announcements either.
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let sh = std::fs::read_to_string(root.join("../../hooks/session-start.sh"))
        .expect("session-start.sh");
    assert!(
        !sh.contains("inject-announce"),
        "session-start.sh still appends announcements"
    );
}

#[test]
fn cached_session_start_scripts_guard_session_bound_bodies() {
    // The cached codex group runs session-start.sh, which names the four
    // session-bound scripts. Each invocation must sit behind the
    // FNO_RUN_GROUP guard at its own if/elif branch line, or a cache hit
    // drains one session's mail into the cache for another session to read.
    // Fails on main: there the wrapper runs the names with no guard at all.
    const SESSION_BOUND: [&str; 4] = [
        "register-session-start.sh",
        "inject-mail-drain-session-start.sh",
        "outstanding-session-start.sh",
        "spawn-seed-provenance-session-start.sh",
    ];
    let live = [
        "claude-session-start-live",
        "codex-session-start-live",
        "codex-whoami",
        "codex-post-compact",
    ];
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let groups = context_groups();
    let mut leaked: Vec<String> = Vec::new();
    let mut wrapper_guarded: HashMap<&str, usize> = HashMap::new();
    for (name, group) in &groups {
        if live.contains(&name.as_str()) {
            continue;
        }
        let producers = match group.get("producers").and_then(serde_json::Value::as_array) {
            Some(v) => v,
            None => continue,
        };
        for p in producers {
            let argv0 = p
                .get("argv")
                .and_then(serde_json::Value::as_array)
                .and_then(|a| a.first())
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let rel = match argv0.strip_prefix("${PLUGIN_ROOT}/") {
                Some(v) => v,
                None => {
                    leaked.push(format!("{name}: {argv0} has no plugin-root argv"));
                    continue;
                }
            };
            let body = match std::fs::read_to_string(repo.join(rel)) {
                Ok(v) => v,
                Err(e) => {
                    leaked.push(format!("{name}: {rel} unreadable: {e}"));
                    continue;
                }
            };
            let is_wrapper = rel == "hooks/session-start.sh";
            for script in SESSION_BOUND {
                let needle = format!("${{SCRIPT_DIR}}/{script}");
                for line in body.lines() {
                    let trimmed = line.trim_start();
                    let branch = trimmed.starts_with("if ") || trimmed.starts_with("elif ");
                    if !branch || !line.contains(&needle) {
                        continue;
                    }
                    if line.contains("skip_session_bound") {
                        if is_wrapper {
                            *wrapper_guarded.entry(script).or_insert(0) += 1;
                        }
                    } else {
                        leaked.push(format!(
                            "{name}: {rel} branches {script} without skip_session_bound"
                        ));
                    }
                }
            }
        }
    }
    assert!(
        leaked.is_empty(),
        "cached producers branch session-bound scripts without skip_session_bound: {leaked:?}"
    );
    // Admit arm: session-start.sh still branches each session-bound script
    // behind its own guard line, so deleting a guard cannot pass silently.
    for script in SESSION_BOUND {
        let hits = wrapper_guarded.get(script).copied().unwrap_or(0);
        assert!(
            hits >= 1,
            "session-start.sh lost the guarded {script} branch"
        );
    }
    // Admit arm: the sections stay in session-start.sh for gemini and the
    // direct codex path. The guard skips them on the cached pass; it does
    // not delete them.
    let sh =
        std::fs::read_to_string(repo.join("hooks/session-start.sh")).expect("session-start.sh");
    for script in SESSION_BOUND {
        assert!(sh.contains(script), "session-start.sh lost {script}");
    }
}

#[test]
fn codex_live_groups_take_the_session_id_from_the_payload() {
    // Case 1: the payload wins over the environment. A codex nested in
    // another codex inherits the parent's id; the child's producers must
    // drain with the payload's own id, and the rule spans every codex- group,
    // post-compact included.
    assert_eq!(
        codex_payload_session_id(
            "codex-session-start-live",
            r#"{"session_id":"01payload","hook_event_name":"SessionStart"}"#,
        ),
        Some("01payload".to_string())
    );
    assert_eq!(
        codex_payload_session_id("codex-post-compact", r#"{"session_id":"02postcompact"}"#,),
        Some("02postcompact".to_string())
    );
    // Case 2: a blank, whitespace-only or absent payload id keeps the
    // environment as it is - run_sync_bounded applies nothing.
    assert_eq!(
        codex_payload_session_id("codex-session-start-live", r#"{"session_id":""}"#),
        None
    );
    assert_eq!(
        codex_payload_session_id("codex-session-start-live", r#"{"session_id":"   "}"#),
        None
    );
    assert_eq!(
        codex_payload_session_id("codex-session-start-live", r#"{"source":"startup"}"#),
        None
    );
    assert_eq!(
        codex_payload_session_id("codex-session-start-live", "not json"),
        None
    );
    // Case 3: claude and pi groups are never touched. A claude payload id
    // must never become a CODEX_THREAD_ID on the child.
    assert_eq!(
        codex_payload_session_id("claude-session-start-live", r#"{"session_id":"03claude"}"#,),
        None
    );
}
