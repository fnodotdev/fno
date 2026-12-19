use super::*;
use serde_json::json;
use std::fs;

/// One fixture plugin root: hooks.json with the six guard groups under
/// the claude matchers verbatim, one wait-class probe that must never
/// run, stub guard scripts whose deny reason names the script and the
/// harness env, and the tsv block rows. Returns (root, tsv path).
fn fixture_root(tag: &str, fail_for_write_gate: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("fx-pretool-{tag}-{}", std::process::id()));
    let hooks = root.join("hooks");
    fs::create_dir_all(&hooks).unwrap();
    let script = |name: &str, body: &str| {
        let path = hooks.join(name);
        fs::write(&path, body).unwrap();
    };
    let deny_stub = |name: &str| {
        script(
                name,
                &format!(
                    "#!/usr/bin/env bash\necho \"{{\\\"decision\\\":\\\"block\\\",\\\"reason\\\":\\\"stub-guard:{name}:harness=$FNO_HOOK_HARNESS:cwd=$PWD\\\"}}\"\n"
                ),
            );
    };
    deny_stub("write-gate.sh");
    deny_stub("worktree-write-protect.sh");
    deny_stub("join-partition-write-guard.sh");
    deny_stub("plan-location-guard.sh");
    deny_stub("lead-delegation-guard.sh");
    deny_stub("rules-dispatch.sh");
    script(
            "session-state.sh",
            "#!/usr/bin/env bash\necho '{\"decision\":\"block\",\"reason\":\"stub-guard:session-state.sh:RAN\"}'\n",
        );
    let doc = json!({
        "hooks": {"PreToolUse": [
            {"matcher": "Edit|Write|Bash", "hooks": [{"type": "command",
                "command": "PYTHONDONTWRITEBYTECODE=1 FNO_HOOK_CONTEXT=1 bash \"${CLAUDE_PLUGIN_ROOT}/hooks/write-gate.sh\""}]},
            {"matcher": "Edit|Write", "hooks": [{"type": "command",
                "command": "PYTHONDONTWRITEBYTECODE=1 FNO_HOOK_CONTEXT=1 bash \"${CLAUDE_PLUGIN_ROOT}/hooks/worktree-write-protect.sh\""}]},
            {"matcher": "Edit|Write", "hooks": [{"type": "command",
                "command": "PYTHONDONTWRITEBYTECODE=1 FNO_HOOK_CONTEXT=1 bash \"${CLAUDE_PLUGIN_ROOT}/hooks/join-partition-write-guard.sh\""}]},
            {"matcher": "Write", "hooks": [{"type": "command",
                "command": "PYTHONDONTWRITEBYTECODE=1 FNO_HOOK_CONTEXT=1 bash \"${CLAUDE_PLUGIN_ROOT}/hooks/plan-location-guard.sh\""}]},
            {"matcher": "Edit|Write|NotebookEdit|Bash", "hooks": [{"type": "command",
                "command": "PYTHONDONTWRITEBYTECODE=1 FNO_HOOK_CONTEXT=1 bash \"${CLAUDE_PLUGIN_ROOT}/hooks/lead-delegation-guard.sh\""}]},
            {"matcher": "Edit|Write|Bash|Skill", "hooks": [{"type": "command",
                "command": "PYTHONDONTWRITEBYTECODE=1 FNO_HOOK_CONTEXT=1 bash \"${CLAUDE_PLUGIN_ROOT}/hooks/rules-dispatch.sh\" pre-tool", "timeout": 4}]},
            {"matcher": "", "hooks": [{"type": "command",
                "command": "PYTHONDONTWRITEBYTECODE=1 FNO_HOOK_CONTEXT=1 bash \"${CLAUDE_PLUGIN_ROOT}/hooks/session-state.sh\" claude PreToolUse"}]},
        ]}
    });
    fs::write(
        hooks.join("hooks.json"),
        serde_json::to_string_pretty(&doc).unwrap(),
    )
    .unwrap();
    let mut tsv = String::from(
        "# harness\tevent\tscript\tclass\tfail\nclaude\tPreToolUse\twrite-gate.sh\tblock\t",
    );
    tsv.push_str(fail_for_write_gate);
    tsv.push_str("\n");
    for name in [
        "worktree-write-protect.sh",
        "join-partition-write-guard.sh",
        "plan-location-guard.sh",
        "lead-delegation-guard.sh",
        "rules-dispatch.sh",
    ] {
        tsv.push_str(&format!("claude\tPreToolUse\t{name}\tblock\topen\n"));
    }
    // The wait-class probe: same matcher-empty group the real list has,
    // never a guard this host runs.
    tsv.push_str("claude\tPreToolUse\tsession-state.sh\twait\t-\n");
    fs::write(hooks.join("hook-classes.tsv"), tsv).unwrap();
    root
}

/// One guard's claude group, the matcher in step with fixture_root's
/// verbatim list. The pair roots host one group so a row's payload proves
/// its own guard instead of the chain's first denier.
fn guard_group(name: &str) -> Value {
    let matcher = match name {
        "write-gate.sh" => "Edit|Write|Bash",
        "worktree-write-protect.sh" | "join-partition-write-guard.sh" => "Edit|Write",
        "plan-location-guard.sh" => "Write",
        "lead-delegation-guard.sh" => "Edit|Write|NotebookEdit|Bash",
        _ => "Edit|Write|Bash|Skill",
    };
    json!({"matcher": matcher, "hooks": [{"type": "command",
            "command": format!("PYTHONDONTWRITEBYTECODE=1 FNO_HOOK_CONTEXT=1 bash \"${{CLAUDE_PLUGIN_ROOT}}/hooks/{name}\"")}]})
}

/// One guard alone in the chain: its stub deny, its tsv row, its group.
fn pair_root(tag: &str, script: &str, fail: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("fx-pretool-{tag}-{}", std::process::id()));
    let hooks = root.join("hooks");
    fs::create_dir_all(&hooks).unwrap();
    fs::write(
            hooks.join(script),
            format!(
                "#!/usr/bin/env bash\necho \"{{\\\"decision\\\":\\\"block\\\",\\\"reason\\\":\\\"stub-guard:{script}:harness=$FNO_HOOK_HARNESS:cwd=$PWD\\\"}}\"\n"
            ),
        )
        .unwrap();
    let doc = json!({"hooks": {"PreToolUse": [guard_group(script)]}});
    fs::write(
        hooks.join("hooks.json"),
        serde_json::to_string_pretty(&doc).unwrap(),
    )
    .unwrap();
    fs::write(
        hooks.join("hook-classes.tsv"),
        format!(
            "# harness\tevent\tscript\tclass\tfail\nclaude\tPreToolUse\t{script}\tblock\t{fail}\n"
        ),
    )
    .unwrap();
    root
}

/// Drive the host body directly: no stdout capture, the decision comes
/// back as the string.
fn drive(wire: &str, root: &PathBuf, payload: Value) -> String {
    let (_code, out) = host_main(wire, root, &payload.to_string());
    out
}

/// The 12 (wire, guard) pairs the done-when names, one deny fixture row
/// each: the wire payload selects the guard through its claude matcher
/// and the host relays the deny in the wire's shape. The write-gate row
/// also proves first-deny ordering: a Bash payload matches the
/// write-gate, lead-delegation and rules-dispatch groups, all stub
/// deny, and the answer must be the FIRST group's reason.
#[test]
fn every_guard_pair_gates_on_both_wires() {
    // (wire, script, wire tool name, wire args JSON) - the agy rows carry
    // the measured agy tool names, the pi rows pi's lowercase names; both
    // exercise the translators. One row per line: the done probe counts
    // these pair rows textually, and the skip keeps rustfmt from
    // exploding the tuples it would rather wrap.
    #[rustfmt::skip]
        let rows: [(&str, &str, &str, &str); 12] = [
            ("agy", "write-gate.sh", "run_command", r#"{"CommandLine":"ls"}"#),
            ("agy", "worktree-write-protect.sh", "file_change", r#"{"TargetFile":"a.rs"}"#),
            ("agy", "join-partition-write-guard.sh", "file_change", r#"{"AbsPath":"a.rs"}"#),
            ("agy", "plan-location-guard.sh", "write_blob", r#"{"Path":"a.md"}"#),
            ("agy", "lead-delegation-guard.sh", "edit_notebook", r#"{"TargetFile":"a.ipynb"}"#),
            ("agy", "rules-dispatch.sh", "Skill", r#"{}"#),
            ("pi", "write-gate.sh", "bash", r#"{"command":"ls"}"#),
            ("pi", "worktree-write-protect.sh", "edit", r#"{"path":"a.rs"}"#),
            ("pi", "join-partition-write-guard.sh", "edit", r#"{"path":"a.rs"}"#),
            ("pi", "plan-location-guard.sh", "write", r#"{"path":"a.md"}"#),
            ("pi", "lead-delegation-guard.sh", "NotebookEdit", r#"{"path":"a.ipynb"}"#),
            ("pi", "rules-dispatch.sh", "Skill", r#"{}"#),
        ];
    let full = fixture_root("pairs", "closed");
    let mut singles: std::collections::HashMap<&str, PathBuf> = std::collections::HashMap::new();
    for (wire, script, tool, args) in &rows {
        let args: Value = serde_json::from_str(args).unwrap_or(Value::Null);
        let payload = if *wire == "agy" {
            json!({"toolCall": {"name": tool, "args": args}, "workspacePaths": ["/w"], "conversationId": "s1"})
        } else {
            json!({"toolName": tool, "input": args, "cwd": "/w", "session_id": "s1"})
        };
        let root = if *script == "write-gate.sh" {
            // The full chain: this Bash payload matches three stub
            // groups and first-deny ordering answers with the first.
            full.clone()
        } else {
            singles
                .entry(script)
                .or_insert_with(|| pair_root(&format!("pair-{script}"), script, "closed"))
                .clone()
        };
        let out = drive(wire, &root, payload);
        let expect = format!("stub-guard:{script}:harness={wire}");
        assert!(
            out.contains(&expect),
            "{wire} {script}: expected {expect:?} in {out}"
        );
        if *wire == "agy" {
            assert!(out.contains("\"decision\":\"deny\""), "{wire}: {out}");
        } else {
            assert!(out.contains("\"block\":true"), "{wire}: {out}");
        }
    }
    // The wait-class probe never ran: its group matches every payload.
    let bash = drive(
        "agy",
        &full,
        json!({"toolCall": {"name": "run_command", "args": {"CommandLine": "ls"}}, "workspacePaths": ["/w"]}),
    );
    assert!(
        !bash.contains("session-state.sh:RAN"),
        "wait-class carrier ran on the agy wire: {bash}"
    );
    // The cwd the host hands the guard is the payload's cwd: the stub
    // reasons carry $PWD.
    let edit = drive(
        "pi",
        &full,
        json!({"toolName": "edit", "input": {"path": "a.rs"}, "cwd": full.display().to_string(), "session_id": "s1"}),
    );
    assert!(
        edit.contains(&format!("cwd={}", full.display())),
        "guard cwd is not the payload cwd: {edit}"
    );
    fs::remove_dir_all(&full).ok();
    for r in singles.values() {
        fs::remove_dir_all(r).ok();
    }
}

/// AC2-EDGE: a `closed` guard that cannot answer denies; an `open` one
/// is skipped and named on stderr. The stubs sleep past their one
/// second group timeout, so the host kills them (nonzero, no exit 2).
#[test]
fn a_timed_out_closed_guard_denies_and_an_open_one_is_skipped() {
    let build = |tag: &str, script: &str, fail: &str| {
        let root = std::env::temp_dir().join(format!("fx-pretool-{tag}-{}", std::process::id()));
        let hooks = root.join("hooks");
        fs::create_dir_all(&hooks).unwrap();
        fs::write(hooks.join("guard.sh"), "#!/usr/bin/env bash\nsleep 5\n").unwrap();
        let doc = json!({
            "hooks": {"PreToolUse": [
                {"matcher": "Bash", "hooks": [{"type": "command",
                    "command": format!("PYTHONDONTWRITEBYTECODE=1 FNO_HOOK_CONTEXT=1 bash \"{}\"", hooks.join(script).display()), "timeout": 1}]},
            ]}
        });
        fs::write(
            hooks.join("hooks.json"),
            serde_json::to_string_pretty(&doc).unwrap(),
        )
        .unwrap();
        fs::write(
            hooks.join("hook-classes.tsv"),
            format!("claude\tPreToolUse\t{script}\tblock\t{fail}\n"),
        )
        .unwrap();
        root
    };
    // Fail closed: the killed guard's chain refuses.
    let closed = build("closed", "guard.sh", "closed");
    let out = drive(
        "pi",
        &closed,
        json!({"toolName": "bash", "input": {"command": "ls"}, "cwd": "/w"}),
    );
    assert!(
        out.contains("\"block\":true"),
        "closed timeout must deny: {out}"
    );
    assert!(out.contains("could not answer"), "{out}");
    fs::remove_dir_all(&closed).ok();
    // Fail open: the killed guard is skipped and named on stderr; the
    // chain allows.
    let open = build("open", "guard.sh", "open");
    let out = drive(
        "pi",
        &open,
        json!({"toolName": "bash", "input": {"command": "ls"}, "cwd": "/w"}),
    );
    assert_eq!(out, "{}", "open timeout must allow: {out}");
    fs::remove_dir_all(&open).ok();
}

/// A degenerate read allows in the wire's own allow shape: an
/// unparseable payload (an unreadable payload is not a refusal) and a
/// root with no hooks.json (AC6 shape at the host layer; the shim tail
/// and the pi extension degrade around it).
#[test]
fn a_degenerate_root_or_payload_allows() {
    let root = fixture_root("unparseable", "closed");
    let (_code, out) = host_main("agy", &root, "not json at all");
    assert_eq!(out, "{\"decision\":\"allow\"}");
    let (_code, out) = host_main("pi", &root, "");
    assert_eq!(out, "{}");
    fs::remove_dir_all(&root).ok();
    let dir = std::env::temp_dir().join(format!("fx-pretool-empty-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (_code, out) = host_main("agy", &dir, "{}");
    assert_eq!(out, "{\"decision\":\"allow\"}");
    fs::remove_dir_all(&dir).ok();
}

/// The matcher reads as claude reads it: anchored on the tool name,
/// empty or absent matches everything, an invalid pattern selects
/// nothing.
#[test]
fn matchers_read_claude_semantics() {
    let m = |pat: Value| matcher_matches(Some(&pat), "mcp__github__x");
    assert!(m(json!("mcp__.*")));
    assert!(m(json!("mcp__github__x|mcp__other")));
    assert!(!m(json!("Write")));
    assert!(!m(json!("mcp__other")));
    assert!(matcher_matches(Some(&json!("")), "Anything"));
    assert!(matcher_matches(None, "Anything"));
    assert!(!matcher_matches(
        Some(&json!("(unclosed")),
        "mcp__github__x"
    ));
}

/// The script basename extraction reads the shipped command shapes:
/// quoted claude-root path, with and without trailing arguments.
#[test]
fn script_names_read_the_shipped_command_shapes() {
    assert_eq!(
            script_name("PYTHONDONTWRITEBYTECODE=1 FNO_HOOK_CONTEXT=1 bash \"${CLAUDE_PLUGIN_ROOT}/hooks/write-gate.sh\""),
            Some("write-gate.sh")
        );
    assert_eq!(
            script_name("PYTHONDONTWRITEBYTECODE=1 FNO_HOOK_CONTEXT=1 bash \"${CLAUDE_PLUGIN_ROOT}/hooks/rules-dispatch.sh\" pre-tool"),
            Some("rules-dispatch.sh")
        );
    assert_eq!(
        script_name("bash \"${CLAUDE_PLUGIN_ROOT}/hooks/session-state.sh\" claude PreToolUse"),
        Some("session-state.sh")
    );
    assert_eq!(script_name("echo no script here"), None);
}
