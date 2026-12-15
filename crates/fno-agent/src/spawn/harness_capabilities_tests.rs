use super::*;
use std::path::Path;

#[test]
fn the_answer_maps_to_the_harness_response_key() {
    let contract = crate::harness_capabilities::HarnessContract::packaged().unwrap();
    let key = |action: &str| -> String {
        contract
            .permission_response_keys("claude", action, "permission_prompt")
            .expect("supported action")
            .remove(0)
    };
    assert_eq!(key("allow_once"), "1");
    assert_eq!(key("allow_always"), "2");
    assert_eq!(key("deny"), "3");
}

/// The lead-spawn pin's final tier reads off the packaged rows: claude and
/// codex name their frontier model, and a row without the key leaves lead
/// spawns on that harness lane-default. Every named model must be a member
/// of its own roster (the load validation refuses drift, this proves the
/// shipped rows pass it).
#[test]
fn lead_model_reads_off_the_packaged_rows() {
    let contract = HarnessContract::packaged().unwrap();
    assert_eq!(
        contract
            .capabilities("claude")
            .unwrap()
            .lead_model
            .as_deref(),
        Some("opus")
    );
    assert_eq!(
        contract
            .capabilities("codex")
            .unwrap()
            .lead_model
            .as_deref(),
        Some("gpt-6-astra")
    );
    assert_eq!(contract.capabilities("footnote").unwrap().lead_model, None);
}

/// Roster and teaching metadata cannot drift apart: every native command
/// carries a meta row (the render command promises one line per command) and
/// every meta key names a roster command (a stale meta row would render a
/// command the harness does not declare).
#[test]
fn contract_rows() {
    let contract = HarnessContract::packaged().unwrap();
    for (name, caps) in &contract.harness {
        for command in &caps.native_verbs {
            assert!(
                caps.native_verb_meta.contains_key(command),
                "{name}: roster command {command} has no native_verb_meta row"
            );
        }
        for command in caps.native_verb_meta.keys() {
            assert!(
                caps.native_verbs.iter().any(|v| v == command),
                "{name}: native_verb_meta row {command} is not in the roster"
            );
        }
    }
    // The mail guard's dangerous classes exist in the packaged table,
    // so the refusal path is not dead code.
    let claude = contract.capabilities("claude").unwrap();
    assert_eq!(
        claude.native_verb_meta["/clear"].risk,
        CommandRisk::ContextDestroying
    );
    assert!(claude.native_verb_meta["/clear"].risk.is_guarded());
    assert!(!claude.native_verb_meta["/compact"].risk.is_guarded());

    let mut contract = HarnessContract::packaged().unwrap();
    assert_eq!(
        contract.harness.keys().cloned().collect::<Vec<_>>(),
        [
            "agy",
            "claude",
            "codex",
            "cursor-agent",
            "footnote",
            "gemini",
            "grok",
            "muse",
            "omp",
            "opencode",
            "pi",
            "zcode"
        ]
    );
    for (name, caps) in &contract.harness {
        // Pane vocabulary invariants hold only where a pane lane exists.
        // zcode is the first pane-less row (ready_marker unsupported, no
        // permission prompts and no send-keys on an unbuilt lane), so its
        // pane-shaped tables read empty on purpose.
        let pane_lane = caps.ready_marker != "unsupported";
        if pane_lane {
            assert_eq!(caps.permission_response.len(), 3, "{name}");
            assert!(!caps.submit_keys.is_empty(), "{name}");
        }
        let session_forms = caps
            .resume_strategy
            .forms
            .keys()
            .filter(|lane| *lane != SERVE_ATTACH_LANE)
            .count();
        assert_eq!(session_forms, 5, "{name}");
        assert!(!caps.model_switch_strategy.kind.is_empty(), "{name}");
        assert!(
            LOOP_PARTICIPATION.contains(&caps.loop_participation.as_str()),
            "{name}"
        );
        assert!(!caps.stop_strategy.is_empty(), "{name}");
        assert!(!caps.remove_strategy.is_empty(), "{name}");
    }
    assert_eq!(
        contract
            .capabilities("claude")
            .unwrap()
            .model_switch_strategy
            .kind,
        "direct"
    );
    assert_eq!(
        contract
            .capabilities("codex")
            .unwrap()
            .model_switch_strategy
            .kind,
        "menu_walk"
    );
    let compact = contract
        .capabilities("codex")
        .unwrap()
        .provider_action("compact")
        .expect("Codex compact must have a declared provider action recipe");
    assert_eq!(compact.transport, "app-server");
    assert_eq!(compact.method, "thread/compact/start");
    assert_eq!(compact.proof, "context-compaction");

    let codex = contract.harness.get_mut("codex").unwrap();
    codex.provider_actions.get_mut("compact").unwrap().transport = "pane".into();
    assert!(validate_row("codex", codex).is_err());

    // The serve-attach lane is optional and keeps its own shape: a form
    // that cannot address the serve and the session refuses.
    let opencode = contract.harness.get_mut("opencode").unwrap();
    assert!(validate_row("opencode", opencode).is_ok());
    let serve = opencode
        .resume_strategy
        .forms
        .get_mut(SERVE_ATTACH_LANE)
        .unwrap();
    serve.tokens_v2.retain(|t| t != "{session_id}");
    assert!(validate_row("opencode", opencode).is_err());

    // Hook jobs: every bundled row declares every job; a supported job's
    // via paths exist under the repo root; the gate refuses a `missing`
    // on a wired row, naming the harness, the job and the word missing;
    // an empty via on a supported job and an empty reason on a missing
    // job refuse naming the field.
    let contract = HarnessContract::packaged().unwrap();
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    for (name, caps) in &contract.harness {
        assert_eq!(caps.hooks.len(), HOOK_JOBS.len(), "{name}");
        for (job, decl) in &caps.hooks {
            match decl.state.as_str() {
                "supported" => {
                    assert!(!decl.via.is_empty(), "{name}.{job}: empty via");
                    for path in &decl.via {
                        assert!(
                            repo_root.join(path).exists(),
                            "{name}.{job}: via path {path:?} does not exist under the repo root"
                        );
                    }
                }
                "impossible" | "missing" => {
                    assert!(!decl.reason.is_empty(), "{name}.{job}: empty reason");
                }
                other => panic!("{name}.{job}: unknown state {other:?}"),
            }
        }
    }
    let wired = contract.capabilities("claude").unwrap().clone();
    let mut probe = wired.clone();
    probe.hooks.insert(
        "lead_guard".into(),
        HookJob {
            state: "missing".into(),
            via: vec![],
            reason: "probe: a wired row cannot go back to missing".into(),
            wiring: None,
        },
    );
    let err = validate_row("claude", &probe).expect_err("missing on a wired row refuses");
    assert!(err.0.contains("claude"), "{err:?}");
    assert!(err.0.contains("lead_guard"), "{err:?}");
    assert!(err.0.contains("missing"), "{err:?}");
    let mut probe = wired.clone();
    probe.hooks.get_mut("lead_guard").unwrap().via.clear();
    let err = validate_row("claude", &probe).expect_err("empty via on a supported job refuses");
    assert!(err.0.contains("via"), "{err:?}");
    let mut probe = wired.clone();
    probe.hooks.remove("lead_reinject");
    assert!(
        validate_row("claude", &probe).is_err(),
        "an undeclared job refuses"
    );
    // The session_state job obeys the same gate: an undeclared entry on a
    // wired row refuses naming the job (AC16's shape).
    let mut probe = wired.clone();
    probe.hooks.remove("session_state");
    let err = validate_row("claude", &probe).expect_err("an undeclared session_state refuses");
    assert!(err.0.contains("session_state"), "{err:?}");
    let unwired = contract.capabilities("gemini").unwrap().clone();
    assert!(
        validate_row("gemini", &unwired).is_ok(),
        "a row with no supported job and every job missing with a reason loads"
    );
}

/// The lane assignment, pinned per harness: lane A where the attach form
/// declares a kind, lane B where only the resume form does. The resolver
/// itself reads the contract; this table is the measured answer it must
/// keep producing.
#[test]
fn derive_rows() {
    let contract = HarnessContract::packaged().unwrap();
    let lane = |h: &str| contract.thread_lane(h).unwrap();
    assert_eq!(lane("claude"), "attach");
    assert_eq!(lane("codex"), "attach");
    // opencode ships no `opencode attach <id>` subcommand
    // (interactive_attach reads unsupported), but dispatch_opencode_serve
    // is a real, working thread destination reached through the
    // daemon-kept lane - the row's own features.attach claim already
    // says so.
    assert_eq!(lane("opencode"), "attach");
    assert_eq!(lane("agy"), "keeper");
    assert_eq!(lane("gemini"), "keeper");
    assert_eq!(lane("pi"), "keeper");

    let contract = HarnessContract::packaged().unwrap();
    assert!(
        contract.attach_needs_server("codex").unwrap(),
        "codex declares an app-server pre_exec"
    );
    assert!(
        !contract.attach_needs_server("claude").unwrap(),
        "claude's detached client is the session; no pre_exec declared"
    );
    assert!(
        contract.attach_needs_server("no-such-harness").is_err(),
        "an unknown harness must error, never answer false"
    );

    let contract = HarnessContract::packaged().unwrap();
    let value = |h: &str| contract.capabilities(h).unwrap().loop_participation.clone();
    assert_eq!(value("claude"), "native");
    assert_eq!(value("codex"), "native");
    assert_eq!(value("agy"), "native");
    assert_eq!(value("gemini"), "none");
    assert_eq!(value("opencode"), "extension");
    assert_eq!(value("pi"), "extension");
    let distinct: BTreeSet<String> = contract
        .harness
        .values()
        .map(|caps| caps.loop_participation.clone())
        .collect();
    assert!(
        distinct.len() > 1,
        "one value across every row is an inherited declaration, not a measurement"
    );
    // Both shipped extensions name an artifact; a native harness names
    // none, which is what keeps the extension lanes honest about what
    // actually closes a loop there.
    assert!(!contract
        .capabilities("opencode")
        .unwrap()
        .loop_extension
        .is_empty());
    assert!(!contract
        .capabilities("pi")
        .unwrap()
        .loop_extension
        .is_empty());
    assert!(contract
        .capabilities("claude")
        .unwrap()
        .loop_extension
        .is_empty());

    let text = CAPABILITY_TOML.replacen(
        "loop_participation = \"native\"",
        "loop_participation = \"sometimes\"",
        1,
    );
    let err = HarnessContract::parse(&text).unwrap_err().to_string();
    assert!(err.contains("loop_participation"), "{err}");
    assert!(err.contains("claude"), "{err}");

    let text = CAPABILITY_TOML.replacen(
        "loop_participation = \"native\"\nloop_extension = \"\"",
        "loop_participation = \"native\"\nloop_extension = \"some/plugin.js\"",
        1,
    );
    let err = HarnessContract::parse(&text).unwrap_err().to_string();
    assert!(err.contains("loop_extension"), "{err}");
}

/// The attach-split answer, pinned per attach-lane harness: the attach
/// form's `pre_exec` is the encoding of "a process outside this spawn
/// owns the session's life", and this is the measured split.

/// The measured answer, pinned per harness. `stop_hook` read "native" on
/// every row for a year because nothing here would have noticed if it
/// stopped being true. A uniform table passes this test only if every row
/// is uniform on purpose.

/// The claude launch template parses and obeys its own contract: the
/// packaged row is green, and a malformed variant (unknown hole, an
/// optional hole with no flag before it, an embedded hole) refuses at
/// parse time naming `launch` - the packaged table is a parsed contract,
/// not prose.
#[test]
fn launch_template_rows() {
    let contract = HarnessContract::packaged().unwrap();
    let launch = contract
        .capabilities("claude")
        .unwrap()
        .launch
        .as_ref()
        .expect("claude declares its native bg line");
    assert_eq!(launch.argv.first().map(String::as_str), Some("claude"));
    assert_eq!(
        launch.optional,
        ["settings", "model", "effort", "permission_mode"]
    );

    for (needle, replacement, detail) in [
            (
                "argv = [\"claude\", \"--bg\", \"--settings\", \"{settings}\", \"--model\", \"{model}\", \"--effort\", \"{effort}\", \"--permission-mode\", \"{permission_mode}\", \"--name\", \"{name}\", \"{payload}\"]",
                "argv = [\"claude\", \"--bg\", \"--x\", \"{bogus}\", \"{name}\", \"{payload}\"]",
                "bogus",
            ),
            (
                "argv = [\"claude\", \"--bg\", \"--settings\", \"{settings}\", \"--model\", \"{model}\", \"--effort\", \"{effort}\", \"--permission-mode\", \"{permission_mode}\", \"--name\", \"{name}\", \"{payload}\"]",
                "argv = [\"claude\", \"{settings}\", \"{name}\", \"{payload}\"]",
                "must follow its own flag",
            ),
            (
                "argv = [\"claude\", \"--bg\", \"--settings\", \"{settings}\", \"--model\", \"{model}\", \"--effort\", \"{effort}\", \"--permission-mode\", \"{permission_mode}\", \"--name\", \"{name}\", \"{payload}\"]",
                "argv = [\"claude --bg --model={model} {name} {payload}\"]",
                "whole token",
            ),
            (
                "optional = [\"settings\", \"model\", \"effort\", \"permission_mode\"]",
                "optional = [\"settings\", \"model\", \"effort\", \"permission_mode\", \"bogus\"]",
                "names no hole",
            ),
        ] {
            let bad = CAPABILITY_TOML.replacen(needle, replacement, 1);
            let error = HarnessContract::parse(&bad).unwrap_err().to_string();
            assert!(error.contains("launch"), "{detail}: {error}");
            assert!(error.contains(detail), "{detail}: {error}");
        }
}
