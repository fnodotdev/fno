use super::*;

fn row(name: &str, agent: &str, path: &Path) -> RegistryEntry {
    let mut row = RegistryEntry::default();
    row.name = name.to_string();
    row.harness = Some(agent.to_string());
    row.harness_session_id = Some(format!("sid-{name}"));
    row.transcript_path = Some(path.to_string_lossy().to_string());
    row
}

fn stores(dir: &Path) -> Stores {
    Stores {
        projects_root: dir.join("no-projects"),
        account_projects_roots: Vec::new(),
        codex_sessions_dir: Some(dir.join("no-codex")),
        opencode_db: dir.join("no-opencode.db"),
    }
}

fn tmp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("truth-reader-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn footnote_records_render_the_view_and_skip_ignorable_types() {
    let dir = tmp("footnote-view");
    let path = dir.join("rec.jsonl");
    let lines = [
        r#"{"v":1,"seq":0,"type":"user_input","ts":"2026-11-26T03:00:00.000Z","data":{"text":"ls","origin":"operator"}}"#,
        r#"{"v":1,"seq":1,"type":"tool_call","data":{"name":"Bash","input":{"command":"ls"}}}"#,
        r#"{"v":1,"seq":2,"type":"effect_decision","data":{"effect_class":"read","verdict":"allow","source":"mode"}}"#,
        r#"{"v":1,"seq":3,"type":"tool_result","data":{"disposition":"none","is_error":false}}"#,
        r#"{"v":1,"seq":4,"type":"heartbeat","ignorable":true,"data":{"state":"working"}}"#,
        r#"{"v":1,"seq":5,"type":"model_response","data":{"content":[{"type":"text","text":"two files"},{"type":"tool_use","name":"Bash"}]}}"#,
        r#"{"v":1,"seq":6,"type":"usage","data":{"input_tokens":10,"output_tokens":4,"cost_usd":null}}"#,
        r#"{"v":1,"seq":7,"type":"terminal","data":{"state":"done","reason":"end_turn"}}"#,
    ];
    std::fs::write(&path, lines.join("\n")).unwrap();
    let parse = record_parser("footnote").expect("footnote has a reader");
    let got = tail_records(&path, 20, parse).unwrap();
    let shown: Vec<(&str, &str)> = got
        .iter()
        .map(|r| (r.role.as_str(), r.text.as_str()))
        .collect();
    assert_eq!(
        shown,
        [
            ("user", "ls"),
            ("tool", "Bash {\"command\":\"ls\"}"),
            ("tool", "  effect read: allow (mode)"),
            ("tool", "  result none"),
            ("assistant", "two files"),
            ("tool", "  usage in=10 out=4 cost=unpriced"),
            ("status", "terminal: done end_turn"),
        ]
    );
}

const NOW: f64 = 1_791_460_800.0; // 2026-10-08T12:00:00Z

/// The promise signal blanks code spans first, exactly as the loop
/// runtime's promise match does: a quoted promise is prose, a real one
/// still signals. The watching signal reads the raw copy, code spans
/// included, because the loop runtime honors a backticked tag and truth
/// must classify the same final message the same way.
#[test]
fn a_quoted_promise_or_watching_tag_does_not_signal_but_a_real_one_does() {
    let quoted = "the gate reads `<promise>MISSION COMPLETE</promise>` from external truth";
    assert_ne!(Signal::of(quoted), Signal::Promise);
    assert_eq!(
        Signal::of("<promise>MISSION COMPLETE: shipped</promise>"),
        Signal::Promise
    );
    assert_eq!(
        Signal::of("<watching reason=\"ci\" pr=\"4081\">"),
        Signal::Watching
    );
    assert_eq!(
        Signal::of("`<watching reason=\"ci\" pr=\"4081\" timeout=\"15m\">`"),
        Signal::Watching
    );
}

/// Until the warm pass rebuilds a session, truth answers `warming`, and
/// the decoded probe is neither live nor dead. After the rebuild the same
/// handle answers its real state.
#[test]
fn an_unrebuilt_session_answers_warming_until_its_cursor_exists() {
    let dir = tmp("warming");
    let path = dir.join("t.jsonl");
    std::fs::write(
            &path,
            r#"{"type":"assistant","timestamp":"2026-10-08T11:59:00Z","message":{"role":"assistant","model":"claude-opus-5-5","content":"reading"}}"#.to_string() + "\n",
        )
        .unwrap();
    let rows = vec![row("w1", "claude", &path)];
    let stores = stores(&dir);
    let mut cursors = TruthCursors::new();
    let early = resolve_payload_with(
        Some(&rows),
        "w1",
        NOW,
        &stores,
        &mut cursors,
        ReadMode::WarmOnly,
    );
    assert_eq!(early["state"], "warming");
    assert_eq!(early["reachability"], "unknown");
    assert!(warm_row(&rows[0], &stores, &mut cursors));
    let warm = resolve_payload_with(
        Some(&rows),
        "w1",
        NOW,
        &stores,
        &mut cursors,
        ReadMode::WarmOnly,
    );
    assert_eq!(warm["state"], "working");
    assert_eq!(warm["reachability"], "reachable");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A stamped transcript that is not on disk falls through to the store
/// scan, so the session still answers an age.
#[test]
fn a_missing_stamped_transcript_falls_back_to_the_store() {
    let dir = tmp("stamp-gone");
    let sid = "abcd1234-0000-0000-0000-000000000000";
    let mut gone = row("g1", "claude", &dir.join("launch-cwd").join("gone.jsonl"));
    gone.harness_session_id = Some(sid.to_string());
    let stores = stores(&dir);
    let project = stores.projects_root.join("-worktree");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(
            project.join(format!("{sid}.jsonl")),
            r#"{"type":"assistant","timestamp":"2026-10-08T11:59:00Z","message":{"role":"assistant","model":"claude-opus-5-5","content":"reading"}}"#.to_string() + "\n",
        )
        .unwrap();
    let mut cursors = TruthCursors::new();
    let rows = vec![gone];
    let payload = resolve_payload(Some(&rows), "g1", NOW, &stores, &mut cursors);
    assert!(payload["last_activity_age_s"].is_number(), "{payload}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A worker born after the store was listed has no stamped transcript until
/// its first status push; the next beat's relist must still read it working.
#[test]
fn a_new_worker_with_no_stamp_reads_working_once_its_transcript_appears() {
    let dir = tmp("new-worker");
    let sid = "feed1234-0000-0000-0000-000000000000";
    let mut fresh = row("n1", "claude", &dir.join("unused.jsonl"));
    fresh.harness_session_id = Some(sid.to_string());
    fresh.transcript_path = None;
    let stores = stores(&dir);
    let project = stores.projects_root.join("-repo");
    std::fs::create_dir_all(&project).unwrap();
    let rows = vec![fresh];
    let mut cursors = TruthCursors::new();
    let before = resolve_payload(Some(&rows), "n1", NOW, &stores, &mut cursors);
    assert_eq!(
        before.get("state").and_then(Value::as_str),
        Some("unknown"),
        "{before}"
    );

    std::fs::write(
        project.join(format!("{sid}.jsonl")),
        r#"{"type":"assistant","timestamp":"2026-10-08T11:59:30Z","message":{"role":"assistant","model":"claude-opus-5-5","content":"reading"}}"#.to_string() + "\n",
    )
    .unwrap();
    cursors.expire_beat_for_test();
    let after = resolve_payload(Some(&rows), "n1", NOW, &stores, &mut cursors);
    assert_eq!(
        after.get("state").and_then(Value::as_str),
        Some("working"),
        "{after}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn compact_case(agent: &str, before: &str, boundary: &str, after: &str) -> Value {
    let dir = tmp(&format!("compact-{agent}"));
    let path = dir.join("t.jsonl");
    // A long pre-compact history the rebuild must not read.
    let mut body = String::new();
    while body.len() < 40 * 1024 {
        body.push_str(before);
        body.push('\n');
    }
    body.push_str(boundary);
    body.push('\n');
    body.push_str(after);
    body.push('\n');
    std::fs::write(&path, &body).unwrap();
    let rows = vec![row("c1", agent, &path)];
    let stores = stores(&dir);
    let mut cursors = TruthCursors::new();
    let payload = resolve_payload(Some(&rows), "c1", NOW, &stores, &mut cursors);
    assert!(
        cursors.last_bytes_read() < 4 * 1024,
        "{agent}: the rebuild stopped at the boundary ({} bytes)",
        cursors.last_bytes_read()
    );
    let _ = std::fs::remove_dir_all(&dir);
    payload
}

/// claude: `{"type":"system","subtype":"compact_boundary"}`. Truth comes
/// from the turns after it, never from the stale history before it.
#[test]
fn a_claude_rebuild_stops_at_the_compact_boundary() {
    let payload = compact_case(
        "claude",
        r#"{"type":"assistant","timestamp":"2026-10-08T09:00:00Z","message":{"role":"assistant","model":"claude-opus-5-5","content":"<promise>OLD</promise>"}}"#,
        r#"{"parentUuid":null,"isSidechain":false,"type":"system","subtype":"compact_boundary","content":"Conversation compacted","timestamp":"2026-10-08T11:58:00Z"}"#,
        r#"{"type":"assistant","timestamp":"2026-10-08T11:59:00Z","message":{"role":"assistant","model":"claude-opus-5-5","content":"Continuing the port."}}"#,
    );
    assert_eq!(payload["state"], "working", "{payload}");
    assert_eq!(payload["observed_model"]["model"], "claude-opus-5-5");
}

#[test]
fn ambient_stores_include_the_evals_sandbox_when_it_exists() {
    let state = tmp("sandbox-roots");
    let sandbox = state.join("evals").join("claude-config").join("projects");
    // SAFETY: single-key env write, restored below; the crate's other
    // env-scoped tests hold the same contract.
    let previous = std::env::var_os("FNO_STATE_DIR");
    unsafe { std::env::set_var("FNO_STATE_DIR", &state) };
    let absent = Stores::ambient().claude_roots();
    std::fs::create_dir_all(&sandbox).unwrap();
    let present = Stores::ambient().claude_roots();
    match previous {
        Some(v) => unsafe { std::env::set_var("FNO_STATE_DIR", v) },
        None => unsafe { std::env::remove_var("FNO_STATE_DIR") },
    }
    assert!(!absent.contains(&sandbox));
    assert!(present.contains(&sandbox));
    std::fs::remove_dir_all(&state).ok();
}
