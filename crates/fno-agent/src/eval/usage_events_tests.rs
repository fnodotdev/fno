use super::*;
use serde_json::json;

fn row_line(kind: &str, event_id: &str, data: Value) -> crate::event_store::EventRow {
    let line = json!({
        "ts": "2026-11-02T11:00:00.5Z",
        "type": kind,
        "source": "test",
        "data": data,
    })
    .to_string();
    crate::event_store::EventRow {
        seq: 0,
        event_id: event_id.to_string(),
        ts_ms: 0,
        r#type: kind.to_string(),
        source: "test".to_string(),
        scope: None,
        retention_class: "durable".to_string(),
        reject_reason: None,
        line,
        history_only: false,
        recovery_batch: None,
    }
}

fn test_journals(dir: &Path, home: &crate::paths::AgentsHome) -> Journals {
    Journals {
        agents: home.events_jsonl(),
        global: dir.join("global").join("events.jsonl"),
        spaces: vec![dir.join("space").join("events.jsonl")],
    }
}

/// The golden map: each kind reads from its own journal and ships as
/// `fno_<kind>` with only allowlisted fields. A guard allow stays home,
/// a re-minted merge request ships once, and a nested run's facts ship
/// beside the top level ones.
#[test]
fn each_kind_ships_from_its_home_with_only_allowlisted_fields() {
    let dir = tempfile::tempdir().unwrap();
    let home = crate::paths::AgentsHome::at(dir.path());
    let journals = test_journals(dir.path(), &home);
    let space = journals.spaces.first().cloned().unwrap();
    for path in [&journals.global, &space] {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    }
    let at = |path: &PathBuf, source: &str| {
        crate::runtime::events::EventEmitter::new(path.clone(), source.to_string())
    };
    let secret = "secret free text /Users/x";
    let rows: [(&PathBuf, &str, &str, Value); 10] = [
        (
            &journals.agents,
            "cli",
            "cli_command",
            json!({"command": "backlog get", "exit": 0, "duration_ms": 41, "argv": secret}),
        ),
        (
            &journals.agents,
            "agents",
            "merge_cleanup_requested",
            json!({"request_id": "merge-cleanup-ab12", "repo": secret, "pr": 7,
                       "branch": secret, "worktree": null, "node_ids": ["x-aaaa"]}),
        ),
        (
            &journals.agents,
            "agents",
            "merge_cleanup_requested",
            json!({"request_id": "merge-cleanup-ab12", "repo": secret, "pr": 7,
                       "branch": secret, "worktree": "w-second-pass", "node_ids": ["x-aaaa"]}),
        ),
        (
            &journals.global,
            "target",
            "run_recorded",
            json!({"run": {"status": "started", "graph_node_id": "x-aaaa",
                               "model": "sonnet", "title": secret}}),
        ),
        (
            &journals.global,
            "target",
            "review_attestation",
            json!({"reviewer": "code-review", "head_sha": "abc123", "verdict": "pass",
                       "session_id": "s-1", "level": "low", "findings_blocking": 0,
                       "branch": secret}),
        ),
        (
            &space,
            "hook",
            "guard_decision",
            json!({"guard": "git-protection", "decision": "allow", "tool": "Bash"}),
        ),
        (
            &space,
            "hook",
            "guard_decision",
            json!({"guard": "git-protection", "decision": "block", "tool": "Bash"}),
        ),
        (
            &space,
            "hook",
            "skill_invoked",
            json!({"skill": "fno:target", "harness": "claude", "via": "tool"}),
        ),
        (
            &space,
            "target",
            "pr_opened",
            json!({"pr": 141, "node": "x-aaaa", "title": secret}),
        ),
        (
            &space,
            "backlog",
            "node_done",
            json!({"node_id": "x-aaaa", "via": "reconcile", "pr_number": 141}),
        ),
    ];
    for (path, source, kind, data) in rows {
        at(path, source).emit(kind, &data).unwrap();
    }
    // A space-home kind in the agents journal is not read: one home each.
    at(&journals.agents, "hook")
        .emit(
            "guard_decision",
            &json!({"guard": "x", "decision": "block", "tool": "Bash"}),
        )
        .unwrap();

    let rows = read_rows(&journals, otlp_export::now_ms());
    let state = ExportState::default();
    let batch = select(rows, &state, "mac1");
    let text = serde_json::to_string(&batch.iter().map(|b| &b.2).collect::<Vec<_>>()).unwrap();
    assert!(!text.contains("secret"), "free text leaked: {text}");
    #[derive(serde::Deserialize)]
    struct Shipped {
        event: String,
        properties: Map<String, Value>,
    }
    let shipped: Vec<Shipped> = batch
        .iter()
        .map(|b| serde_json::from_value(b.2.clone()).unwrap())
        .collect();
    let named = |event: &str| -> Vec<&Map<String, Value>> {
        shipped
            .iter()
            .filter(|s| s.event == event)
            .map(|s| &s.properties)
            .collect()
    };
    let first = |rows: &[&Map<String, Value>], key: &str| -> Value {
        rows.first()
            .and_then(|m| m.get(key))
            .cloned()
            .unwrap_or(Value::Null)
    };
    let cli = named("fno_cli_command");
    assert_eq!(cli.len(), 1);
    assert_eq!(first(&cli, "command"), "backlog get");
    assert_eq!(first(&cli, "duration_ms"), 41);
    let merges = named("fno_merge_cleanup_requested");
    assert_eq!(merges.len(), 1, "a re-mint ships once");
    assert_eq!(first(&merges, "node_ids"), json!(["x-aaaa"]));
    assert_eq!(first(&merges, "pr"), 7);
    let runs = named("fno_run_recorded");
    assert_eq!(first(&runs, "status"), "started");
    assert_eq!(first(&runs, "graph_node_id"), "x-aaaa");
    assert_eq!(first(&named("fno_review_attestation"), "verdict"), "pass");
    let guards = named("fno_guard_decision");
    assert_eq!(guards.len(), 1, "allow stays home, one home read");
    assert_eq!(first(&guards, "decision"), "block");
    assert_eq!(first(&named("fno_skill_invoked"), "skill"), "fno:target");
    assert_eq!(first(&named("fno_pr_opened"), "pr"), 141);
    assert_eq!(first(&named("fno_node_done"), "via"), "reconcile");
    let allowed: Vec<&str> = STRING_FIELDS
        .iter()
        .chain(INT_FIELDS)
        .chain(BOOL_FIELDS)
        .chain(ID_LIST_FIELDS)
        .chain(&["machine", "$process_person_profile"])
        .copied()
        .collect();
    for (_, _, doc) in &batch {
        for key in doc["properties"].as_object().unwrap().keys() {
            assert!(allowed.contains(&key.as_str()), "unlisted field {key}");
        }
    }
}

/// A command line keeps its words but never carries a path: any slash
/// drops the whole value, and the charset gate refuses shell syntax.
#[test]
fn command_ships_words_never_a_path() {
    let mk = |cmd: &str| {
        let row = row_line(
            "graph_lock_held",
            "b".repeat(32).as_str(),
            json!({"command": cmd, "hold_ms": 4210}),
        );
        event(&row, "mac1").unwrap().1
    };
    let doc = mk("fno do pr merge 12");
    assert_eq!(doc["properties"]["command"], "fno do pr merge 12");
    assert_eq!(doc["properties"]["hold_ms"], 4210);
    for rejected in [
        "/usr/bin/fno status",
        "cat /tmp/secret.txt",
        "fno do pr merge 12 && rm -rf /",
    ] {
        let doc = mk(rejected);
        assert!(
            !doc["properties"]
                .as_object()
                .unwrap()
                .contains_key("command"),
            "a path-bearing or non-identifier command shipped: {rejected}"
        );
    }
    let long = format!("fno {}", "x".repeat(130));
    let doc = mk(&long);
    assert!(
        !doc["properties"]
            .as_object()
            .unwrap()
            .contains_key("command"),
        "over 120 drops"
    );
}
