use super::*;

/// The whole start path with the profile in force: the start asks for it, the
/// turn sends no policy that would replace it, and a repo whose git does not
/// answer starts nothing. A thread that has the profile no longer takes no turn.
#[tokio::test(flavor = "current_thread")]
async fn a_bounded_thread_runs_under_the_profile_or_does_not_start() {
    let _guard = crate::path_test_guard();
    let daemon = crate::codex_fake_daemon::FakeDaemon::start(crate::codex_fake_daemon::Behavior {
        loses_profile: true,
        ..crate::codex_fake_daemon::Behavior::quick()
    });
    let repo = tempfile::tempdir().unwrap();
    let made = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(repo.path())
        .status();
    assert!(made.is_ok_and(|status| status.success()));
    // Stands in for codex: the repo's own config closes the temp folder, and
    // codex reads that config only in a repo it trusts.
    let bin = tempfile::tempdir().unwrap();
    let answer = r#"#!/bin/sh
case "$*" in *trust_level*) ;; *) echo open tmpdir ;; esac
echo asked
"#;
    crate::write_exec_stub(bin.path(), "codex", answer);
    let path = crate::path_with(bin.path());
    let _path = crate::claims::EnvVarGuard::set("PATH", path.to_str().unwrap());
    let temp = tempfile::tempdir().unwrap();
    let _temp = crate::claims::EnvVarGuard::set("TMPDIR", temp.path().to_str().unwrap());
    crate::codex_profile::IN_FORCE.set(true);
    let bounded = CodexPosture::bounded();
    let mut thread = CodexThread::start(repo.path(), None, &bounded, None)
        .await
        .expect("thread starts");
    let seed = thread.first_message("go".to_string());
    assert!(seed.starts_with("go\n\n") && seed.contains("$TMPDIR"));
    assert_eq!(thread.first_message(String::new()), "");
    thread.drive_turn("go").await.expect("turn");
    let refused_turn = thread.drive_turn("on").await;
    assert!(matches!(refused_turn, Err(ThreadDriverError::NoProfile(_))));
    assert_eq!(thread.turn_policy_source(), "profile", "the row keeps it");
    // The same through the actor, which drives a real worker.
    let other = CodexThread::start(repo.path(), None, &bounded, None).await;
    let actor = other
        .expect("another thread")
        .into_actor(Arc::new(|_| {}), Arc::new(|_| {}));
    let turn = actor.submit("go".to_string()).await.expect("a turn");
    turn.await.expect("an answer").expect("a completed turn");
    let turn = actor.submit("on".to_string()).await.expect("a command");
    let why = turn.await.expect("an answer").expect_err("no turn");
    assert!(
        why.contains("`fno mail ask` opens the thread again"),
        "{why}"
    );
    crate::write_exec_stub(bin.path(), "codex", crate::codex_sockets::LEAKY_CODEX);
    let leaky = CodexThread::start(repo.path(), None, &bounded, None).await;
    let leaky = leaky
        .err()
        .expect("no thread with open sockets")
        .to_string();
    // A Linux machine where codex runs nothing under the profile, and one where
    // it runs nothing at all.
    let no_profile = "#!/bin/sh\ncase \"$*\" in *\" -P \"*) exit 1 ;; esac\necho asked\n";
    let no_command = "#!/bin/sh\necho bwrap: no >&2; exit 1\n";
    for (codex, reason) in [
        (no_profile, "with fno's sandbox profile"),
        (no_command, "codex says `bwrap: no`"),
    ] {
        crate::write_exec_stub(bin.path(), "codex", codex);
        crate::codex_hidden::MOUNTS.set(true);
        let without = profile_for(repo.path(), Default::default(), Vec::new());
        let why = crate::codex_blocked::why_no_profile(repo.path()).unwrap_or_default();
        crate::codex_hidden::MOUNTS.set(false);
        assert!(why.contains(reason), "{why}");
        assert!(without.is_ok_and(|profile| profile.is_none()), "{codex}");
    }
    crate::write_exec_stub(bin.path(), "codex", answer);
    std::fs::write(repo.path().join(".git/HEAD"), "broken").unwrap();
    let refused = CodexThread::start(repo.path(), None, &bounded, None).await;
    let line = |cwd: &Path| {
        let reader = crate::codex_blocked::Reader::Thread;
        crate::codex_profile::older_setting_note(cwd, reader).unwrap_or_default()
    };
    let (unanswered, no_repo) = (line(repo.path()), line(&std::env::temp_dir()));
    let typed = crate::codex_profile::Typed::default();
    let relative = profile_for(repo.path(), typed, vec!["../shared".into()]);
    crate::codex_profile::IN_FORCE.set(false);

    let start = daemon.first_params("thread/start").expect("a thread/start");
    let name = start.get("permissions").and_then(Value::as_str).unwrap();
    let profile = start.pointer(&format!("/config/permissions/{name}"));
    let entry = |key: &str| profile.and_then(|profile| profile.pointer(key));
    let shared = temp.path().canonicalize().unwrap();
    let files = entry("/filesystem").and_then(Value::as_object).unwrap();
    assert!(!files.contains_key(shared.to_str().unwrap()), "{start}");
    assert!(entry("/network/unix_sockets").is_some(), "{start}");
    let switch = start.pointer("/config/features.network_proxy.enabled");
    assert_eq!(switch, Some(&json!(true)));
    assert!(leaky.contains("left local sockets open"), "{leaky}");
    assert_eq!(entry("/network/enabled"), Some(&json!(true)));
    assert!(start.get("sandbox").is_none(), "{start}");
    let turn = daemon.first_params("turn/start").expect("a turn/start");
    assert!(turn.get("sandboxPolicy").is_none(), "{turn}");
    assert!(turn.get("permissions").is_none(), "{turn}");
    let frames = daemon.received();
    let turns = frames
        .iter()
        .filter(|f| f.pointer("/method") == Some(&json!("turn/start")));
    let kinds: Vec<_> = turns
        .map(|turn| turn.pointer("/params/sandboxPolicy/type"))
        .collect();
    assert_eq!(kinds, [None, None], "no turn carries the older policy");
    assert!(refused.is_err());
    assert!(unanswered.contains("git gave no answer"), "{unanswered}");
    assert!(no_repo.contains("is not in a git repo"), "{no_repo}");
    let relative = relative.expect_err("a thread takes a full path");
    assert!(relative.to_string().contains("--add-dir ../shared"));
}

#[test]
fn compaction_lifecycle_parser_reads_thread_and_item_identity() {
    let started = serde_json::json!({
        "method": "item/started",
        "params": {
            "threadId": "thread-a",
            "turnId": "turn-a",
            "item": { "id": "compact-1", "type": "contextCompaction" }
        }
    });
    assert!(matches!(
        parse_compaction_lifecycle(&started, "thread-a"),
        Some(CompactionLifecycle::Started(turn_id, item_id))
            if turn_id == "turn-a" && item_id == "compact-1"
    ));
    let completed = serde_json::json!({
        "method": "item/completed",
        "params": {
            "threadId": "thread-a",
            "turnId": "turn-a",
            "completedAtMs": 1_790_000_000_000_i64,
            "item": { "id": "compact-1", "type": "contextCompaction" }
        }
    });
    let Some(CompactionLifecycle::Completed(turn_id, item_id, receipt)) =
        parse_compaction_lifecycle(&completed, "thread-a")
    else {
        panic!("item/completed proves lifecycle completion without item.status");
    };
    assert_eq!(
        (turn_id.as_str(), item_id.as_str()),
        ("turn-a", "compact-1")
    );
    assert_eq!(receipt["threadId"], "thread-a");
    assert_eq!(receipt["turnId"], "turn-a");
    assert_eq!(receipt["itemId"], "compact-1");
    assert_eq!(receipt["status"], "completed");
    assert_eq!(receipt["completedAtMs"], 1_790_000_000_000_u64);
    crate::context_window::verify_compaction_receipt(&receipt, "thread-a").unwrap();
    assert!(parse_compaction_lifecycle(&completed, "thread-b").is_none());
    let completed_without_start = serde_json::json!({
        "method": "item/completed",
        "params": {
            "threadId": "thread-a",
            "turnId": "turn-a",
            "completedAtMs": 1_790_000_000_000_i64,
            "item": { "id": "compact-2", "type": "contextCompaction" }
        }
    });
    assert!(matches!(
        parse_compaction_lifecycle(&completed_without_start, "thread-a"),
        Some(CompactionLifecycle::Completed(turn_id, item_id, _))
            if turn_id == "turn-a" && item_id == "compact-2"
    ));
}

#[test]
fn control_resume_does_not_override_existing_thread_policy() {
    let value: Value = serde_json::from_str(&thread_resume_control_request_json(
        7,
        "thread-full-id",
        Path::new("/worktrees/feature"),
        None,
    ))
    .unwrap();
    assert_eq!(value["method"], "thread/resume");
    assert_eq!(value["params"]["threadId"], "thread-full-id");
    assert_eq!(value["params"]["cwd"], "/worktrees/feature");
    assert!(value["params"].get("sandbox").is_none());
    assert!(value["params"].get("approvalPolicy").is_none());
    assert!(value["params"].get("model").is_none());
    assert!(value["params"].get("config").is_none());
}

#[test]
fn ensure_goal_never_reopens_a_provider_limited_or_completed_goal() {
    let limited = NativeGoal {
        thread_id: "thread-full".into(),
        objective: "$fno:lead x-0000".into(),
        status: GoalStatus::BudgetLimited,
        usage: GoalUsage {
            token_budget: Some(50_000),
            tokens_used: 12_345,
            time_used_seconds: 67,
        },
    };
    assert!(ensure_lead_goal(Some(&limited), "x-0000", "lead:x-0000").is_err());
    let completed = NativeGoal {
        status: GoalStatus::Completed,
        ..limited
    };
    assert!(ensure_lead_goal(Some(&completed), "x-0000", "lead:x-0000").is_err());
}

/// A spawn that spells its posture as `permission_mode` reaches the same
/// frame a `yolo` bool reaches. Asserted THROUGH the frame rather than on
/// the resolver's answer alone: the typed posture is an implementation
/// detail and the wire field is what the app-server reads.
#[test]
fn permission_mode_yolo_reaches_a_full_access_frame() {
    let yolo = resolve_thread_posture(None, Some("yolo"), None).expect("yolo maps");
    let frame: Value = serde_json::from_str(&thread_start_request_with_options(
        1,
        std::path::Path::new("/tmp/w"),
        None,
        &yolo,
        None,
        None,
        None,
    ))
    .unwrap();
    assert_eq!(frame["params"]["sandbox"], "danger-full-access");
    assert_eq!(frame["params"]["approvalPolicy"], "never");

    // The explicit pair form resolves off its halves, not its name.
    let paired =
        resolve_thread_posture(None, Some("danger-full-access:never"), None).expect("pair maps");
    let frame: Value = serde_json::from_str(&thread_start_request_with_options(
        1,
        std::path::Path::new("/tmp/w"),
        None,
        &paired,
        None,
        None,
        None,
    ))
    .unwrap();
    assert_eq!(frame["params"]["sandbox"], "danger-full-access");
    assert_eq!(frame["params"]["approvalPolicy"], "never");
}

/// AC11: the resume request carries the recorded posture, so a daemon
/// restart cannot silently demote a yolo worker to workspace-write. The
/// read-only spelling proves the halves are typed, not a bool.
#[test]
fn thread_resume_carries_the_recorded_sandbox_posture() {
    let full = CodexPosture::full_access();
    let full: Value = serde_json::from_str(&thread_resume_request_with_options(
        1,
        "thread-p",
        std::path::Path::new("/tmp/w"),
        None,
        &full,
        None,
        None,
    ))
    .unwrap();
    assert_eq!(full["params"]["sandbox"], "danger-full-access");
    assert_eq!(full["params"]["approvalPolicy"], "never");
    let read_only = CodexPosture::from_record(Some("read-only:on-request"), None);
    let read_only: Value = serde_json::from_str(&thread_resume_request_with_options(
        1,
        "thread-p",
        std::path::Path::new("/tmp/w"),
        None,
        &read_only,
        None,
        None,
    ))
    .unwrap();
    assert_eq!(read_only["params"]["sandbox"], "read-only");
    assert_eq!(read_only["params"]["approvalPolicy"], "on-request");
}

/// The leak fix: a worker starts WITHOUT a default MCP server only when
/// the codex config defines it. An absent server gets no key, because
/// codex rejects a bare `enabled=false` for it.
#[test]
fn default_mcp_disable_only_for_a_defined_server() {
    let defined = merged_thread_config(None, |name| name == "rea").expect("merged");
    assert_eq!(defined.get("mcp_servers.rea.enabled"), Some(&json!(false)));
    let absent = merged_thread_config(None, |_| false).expect("merged");
    assert!(
        absent
            .keys()
            .all(|key| !key.starts_with("mcp_servers.rea.")),
        "no rea key without a rea entry: {absent:?}"
    );
}

#[test]
fn codex_config_defines_mcp_server_reads_the_table() {
    let with_rea =
        "[mcp_servers.rea]\ncommand = \"npx\"\n[mcp_servers.node_repl]\ncommand = \"node\"\n";
    assert!(config_defines_mcp_server(with_rea, "rea"));
    let without_rea = "[mcp_servers.node_repl]\ncommand = \"node\"\n";
    assert!(!config_defines_mcp_server(without_rea, "rea"));
    assert!(!config_defines_mcp_server("", "rea"));
    assert!(!config_defines_mcp_server("not = [toml", "rea"));
}

#[test]
fn an_explicit_mcp_override_survives_the_default_disable() {
    let mut config = serde_json::Map::new();
    config.insert("mcp_servers.rea.enabled".to_string(), json!(true));
    let merged = merged_thread_config(Some(&config), |_| true).expect("merged");
    assert_eq!(
        merged.get("mcp_servers.rea.enabled"),
        Some(&json!(true)),
        "the spawn's own mcp_servers.rea pair wins"
    );
    let mut other = serde_json::Map::new();
    other.insert("mcp_servers.node_repl.enabled".to_string(), json!(false));
    let merged = merged_thread_config(Some(&other), |_| true).expect("merged");
    assert_eq!(merged.get("mcp_servers.rea.enabled"), Some(&json!(false)));
    assert_eq!(
        merged.get("mcp_servers.node_repl.enabled"),
        Some(&json!(false))
    );
}

/// AC1: a codex that ships hook trust gets `bypass_hook_trust` in the
/// start frame's config map, and a caller-supplied key wins over the
/// lane's posture (`-c bypass_hook_trust=false` stays false).
#[test]
fn thread_start_frame_carries_hook_trust_bypass() {
    let frame: Value = serde_json::from_str(&thread_start_request_with_options(
        1,
        std::path::Path::new("/tmp/w"),
        None,
        &CodexPosture::bounded(),
        None,
        config_with_hook_trust_bypass(None, true).as_ref(),
        None,
    ))
    .unwrap();
    assert_eq!(frame["params"]["config"]["bypass_hook_trust"], true);

    let caller_false: serde_json::Map<String, Value> =
        [("bypass_hook_trust".to_string(), Value::Bool(false))]
            .into_iter()
            .collect();
    let merged = config_with_hook_trust_bypass(Some(&caller_false), true).unwrap();
    assert_eq!(merged["bypass_hook_trust"], Value::Bool(false));
}

/// AC1: the resume and provider-control resume frames carry the same
/// bypass, so a plugin update never demotes an existing worker.
#[test]
fn resume_and_control_frames_carry_hook_trust_bypass() {
    let frame: Value = serde_json::from_str(&thread_resume_request_with_options(
        1,
        "thread-b",
        std::path::Path::new("/tmp/w"),
        None,
        &CodexPosture::bounded(),
        config_with_hook_trust_bypass(None, true).as_ref(),
        None,
    ))
    .unwrap();
    assert_eq!(frame["params"]["config"]["bypass_hook_trust"], true);
    let control: Value = serde_json::from_str(&thread_resume_control_request_json_with(
        2,
        "thread-b",
        std::path::Path::new("/tmp/w"),
        None,
        true,
    ))
    .unwrap();
    assert_eq!(control["params"]["config"]["bypass_hook_trust"], true);
}

/// AC2: an unknown codex version bypasses nothing, so no frame carries
/// the bypass key and a caller's own config rides through untouched. The
/// worker MCP disable still fills the absent names: the config param
/// predates the supported codex floor, so the map is not a skew surface.
#[test]
fn unknown_codex_keeps_hook_trust_frames_byte_identical() {
    let caller_config = {
        let mut map = serde_json::Map::new();
        map.insert("model_reasoning_effort".to_string(), json!("high"));
        map
    };
    let frame: Value = serde_json::from_str(&thread_start_request_with_options(
        1,
        std::path::Path::new("/tmp/w"),
        None,
        &CodexPosture::bounded(),
        None,
        config_with_hook_trust_bypass(None, false).as_ref(),
        None,
    ))
    .unwrap();
    // The bypass key is the protocol-skew surface, not the config map
    // itself: the worker MCP disable fills the absent names on every
    // frame, and the config param predates the supported codex floor.
    assert!(frame["params"]["config"].get("bypass_hook_trust").is_none());
    let resumed: Value = serde_json::from_str(&thread_resume_request_with_options(
        1,
        "thread-b",
        std::path::Path::new("/tmp/w"),
        None,
        &CodexPosture::bounded(),
        config_with_hook_trust_bypass(Some(&caller_config), false).as_ref(),
        None,
    ))
    .unwrap();
    assert_eq!(
        resumed["params"]["config"]["model_reasoning_effort"],
        "high"
    );
    assert!(resumed["params"]["config"]
        .get("bypass_hook_trust")
        .is_none());
    let control =
        thread_resume_control_request_json(2, "thread-b", std::path::Path::new("/tmp/w"), None);
    let expected = json!({
        "id": 2,
        "method": "thread/resume",
        "params": {
            "threadId": "thread-b",
            "excludeTurns": true,
            "cwd": "/tmp/w",
        }
    })
    .to_string();
    assert_eq!(control, expected);
}

#[test]
fn linked_worktree_grant_uses_the_repository_common_dir() {
    let canonical = tempfile::tempdir().unwrap();
    let run = |args: &[&str], cwd: &Path| {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(cwd)
            .status()
            .unwrap();
        assert!(status.success(), "git command failed: {args:?}");
    };
    run(&["init", "--quiet"], canonical.path());
    run(
        &["config", "user.email", "test@example.com"],
        canonical.path(),
    );
    run(&["config", "user.name", "Test"], canonical.path());
    std::fs::write(canonical.path().join("README"), "base\n").unwrap();
    run(&["add", "README"], canonical.path());
    run(&["commit", "--quiet", "-m", "base"], canonical.path());
    let linked = canonical.path().join("linked");
    run(
        &[
            "worktree", "add", "--quiet", "-b", "linked", "linked", "HEAD",
        ],
        canonical.path(),
    );
    assert!(linked.join(".git").is_file());

    let common = crate::provider::git_common_dir(&linked).unwrap();
    let linked_git = linked.join(".git").to_string_lossy().into_owned();
    let roots = granted_roots(&linked, &[]);
    let value: Value = serde_json::from_str(&turn_start_request_json_full(
        7,
        "thread-linked",
        "go",
        None,
        &roots,
        None,
        &CodexPosture::bounded(),
        &[],
    ))
    .unwrap();
    let wired = value["params"]["sandboxPolicy"]["writableRoots"]
        .as_array()
        .unwrap();
    assert!(wired
        .iter()
        .any(|root| root.as_str() == Some(common.as_str())));
    assert!(!wired
        .iter()
        .any(|root| root.as_str() == Some(linked_git.as_str())));
    // codex marks the worktree's own gitdir read-only inside the common
    // root, so the gitdir must be named on its own or `git add` fails.
    assert!(
        wired.iter().any(|root| root
            .as_str()
            .is_some_and(|r| r.ends_with(".git/worktrees/linked"))),
        "the linked worktree's own gitdir rides the grant: {wired:?}"
    );
    assert_eq!(
        crate::provider::git_write_roots(canonical.path()).len(),
        1,
        "a main checkout grants only the common dir"
    );
}

#[test]
fn thread_start_turns_memory_off_unless_the_caller_sets_it() {
    let frame: Value = serde_json::from_str(&thread_start_request_with_options(
        1,
        std::path::Path::new("/tmp/w"),
        None,
        &CodexPosture::bounded(),
        None,
        None,
        None,
    ))
    .unwrap();
    assert_eq!(
        frame.pointer("/params/config/features.memories"),
        Some(&json!(false))
    );
    let caller = serde_json::Map::from_iter([("features.memories".to_string(), json!(true))]);
    let kept = config_with_memories_off(Some(caller)).unwrap();
    assert_eq!(kept.get("features.memories"), Some(&json!(true)));
}

#[test]
fn thread_resume_turns_memory_off_unless_the_caller_sets_it() {
    let frame: Value = serde_json::from_str(&thread_resume_request_with_options(
        1,
        "thread-m",
        std::path::Path::new("/tmp/w"),
        None,
        &CodexPosture::bounded(),
        None,
        None,
    ))
    .unwrap();
    assert_eq!(
        frame.pointer("/params/config/features.memories"),
        Some(&json!(false))
    );
}

/// The server's answer can take away from a request, never add to it.
#[test]
fn a_bounded_request_never_echoes_a_wider_answer() {
    let roots = vec!["/more".to_string()];
    for (mode, answer, want) in [
        (
            "workspace-write:never",
            "dangerFullAccess",
            "workspaceWrite",
        ),
        ("workspace-write:never", "readOnly", "readOnly"),
        ("read-only:never", "workspaceWrite", "readOnly"),
        (
            "danger-full-access:never",
            "workspaceWrite",
            "workspaceWrite",
        ),
    ] {
        let asked = CodexPosture::from_record(Some(mode), None);
        let answer = json!({"type": answer});
        let (policy, _) = turn_policy(Some(&answer), &asked, &roots).unwrap();
        assert_eq!(policy.pointer("/type"), Some(&json!(want)), "{mode}");
        let has_roots = policy.to_string().contains("/more");
        assert_eq!(has_roots, want == "workspaceWrite", "{policy}");
    }
}
