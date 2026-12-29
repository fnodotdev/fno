use super::*;

fn line_with_output(output: &str) -> String {
    json!({
        "timestamp": "2026-10-06T05:29:59Z",
        "type": "response_item",
        "payload": {"type": "function_call_output", "output": output},
    })
    .to_string()
}

#[test]
fn sandbox_denial_markers_classes_and_offsets_follow_their_contracts() {
    // Marker table: (output, want rule, want path). Only tool-output
    // payload shapes count; a message payload quoting the marker is
    // prose, the false-positive shape the hand analysis counted.
    for (output, want_rule, want_path) in [
            (
                "error: cannot write /Users/me/repo/.git/index.lock: Operation not permitted (os error 1)",
                "operation_not_permitted",
                "/Users/me/repo/.git/index.lock",
            ),
            ("ps failed to run: Operation not permitted (os error 1)", "operation_not_permitted", ""),
        ] {
            let line = line_with_output(output);
            let markers = output_denial_markers(&line);
            assert_eq!(markers.len(), 1, "output {output:?}");
            assert_eq!(markers[0].0, want_rule);
            assert_eq!(markers[0].1, want_path);
        }
    let prose = json!({
        "timestamp": "2026-10-06T05:29:59Z",
        "type": "response_item",
        "payload": {"type": "message", "content": "Operation not permitted is a real errno"},
    })
    .to_string();
    assert!(output_denial_markers(&prose).is_empty());
    // Class buckets: (rule, path -> class), matching the hand
    // analysis's buckets.
    for (rule, path, want) in [
        (
            "operation_not_permitted",
            "/repo/.git/FETCH_HEAD",
            "git_write",
        ),
        (
            "operation_not_permitted",
            "/space/worktrees/w1/claim-a1b2.lock",
            "claim_lock",
        ),
        (
            "operation_not_permitted",
            "/Users/me/.codex/agents/w.toml",
            "home_config",
        ),
        ("operation_not_permitted", "", "daemon_io"),
        ("operation_not_permitted", "/srv/data.csv", "other"),
    ] {
        assert_eq!(denial_class(rule, path), want, "path {path:?}");
    }
    let readonly = line_with_output(
        "sqlite error: attempt to write a readonly database at /Users/me/.fno/graph.db",
    );
    let markers = output_denial_markers(&readonly);
    assert_eq!(markers[0].0, "readonly_database");
    assert_eq!(denial_class(markers[0].0, &markers[0].1), "readonly_db");
    // Offset contract: the pass advances only over complete lines, so
    // a partial tail is re-read by the next pass and advances nothing.
    let dir = tempfile::tempdir().unwrap();
    let path = dir
        .path()
        .join("rollout-2026-10-06T00-00-00-0f0e1d2c-3b4a-4958-8675-3092f4c1b2a3.jsonl");
    std::fs::write(
        &path,
        format!(
            "{}\n{{\"partial",
            line_with_output("ps failed to run: Operation not permitted (os error 1)")
        ),
    )
    .unwrap();
    let (buckets, scanned) = scan_transcript(&path, 0);
    assert_eq!(buckets.len(), 1);
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(scanned as usize, text.rfind('\n').unwrap() + 1);
    let (again, rescanned) = scan_transcript(&path, scanned);
    assert!(again.is_empty());
    assert_eq!(rescanned, 0);
}

/// With `user.learn_from_conversations` off, the pass opens only the
/// transcripts of sessions fno has a part in.
#[test]
fn the_pass_skips_a_session_that_never_joined_fno() {
    use crate::claims::{test_env_lock, EnvVarGuard};
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let _codex = EnvVarGuard::set("CODEX_HOME", &dir.path().display().to_string());
    let sessions = dir.path().join("sessions");
    let home = AgentsHome::at(dir.path().join("agents"));
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::create_dir_all(home.root()).unwrap();
    let joined = "0f0e1d2c-3b4a-4958-8675-3092f4c1b2a3";
    let own = "1f0e1d2c-3b4a-4958-8675-3092f4c1b2a3";
    for sid in [joined, own] {
        std::fs::write(
            sessions.join(format!("rollout-2026-10-06T00-00-00-{sid}.jsonl")),
            line_with_output("ps failed to run: Operation not permitted (os error 1)") + "\n",
        )
        .unwrap();
    }
    crate::join_marker::write_marker(home.root(), "codex", joined, "spawn").unwrap();
    let emitter = EventEmitter::new(home.events_jsonl(), "daemon");

    assert_eq!(sandbox_ingest(&home, &emitter, 1_000_000), 1);
    let state = std::fs::read_to_string(home.root().join("sandbox-ingest-state.json")).unwrap();
    assert!(state.contains(joined), "{state}");
    assert!(!state.contains(own), "{state}");
}
