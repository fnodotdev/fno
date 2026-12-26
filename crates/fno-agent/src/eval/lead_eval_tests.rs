use super::*;
use std::io::Write;

fn transcript_row(ts: &str, text: &str) -> Value {
    json!({
        "type":"user", "timestamp":ts,
        "message":{"role":"user","content":[{"type":"text","text":text}]}
    })
}

#[test]
fn windows_split_at_boundaries_with_buckets_wakes_and_until() {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    let rows = vec![
            json!({"type":"assistant","timestamp":"2026-01-01T00:00:00Z","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"fno backlog get x"}}]}}),
            json!({"type":"user","timestamp":"2026-01-01T00:00:01Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","is_error":true,"content":"Usage: fno backlog get"}]}}),
            json!({"type":"assistant","timestamp":"2026-01-01T00:00:02Z","message":{"role":"assistant","content":[{"type":"tool_result","tool_use_id":"t1","content":"style-exception: missing condition"}]}}),
            json!({"subtype":"compact_boundary","timestamp":"not-a-timestamp"}),
            json!({"subtype":"compact_boundary","timestamp":"2026-01-01T01:00:00Z"}),
            json!({"type":"assistant","timestamp":"2026-01-01T01:00:01Z","isCompactSummary":true,"message":{"role":"assistant","content":"compaction summary"}}),
            transcript_row("2026-01-01T01:10:00Z", "typed request"),
            json!({"type":"assistant","timestamp":"2026-01-01T01:15:00Z","message":{"role":"assistant","content":"Base directory for this skill: /tmp/skill"}}),
            json!({"type":"user","timestamp":"2026-01-01T01:20:00Z","isMeta":true,"message":{"role":"user","content":[{"type":"text","text":"lead check-in: inspect this territory"}]}}),
            transcript_row(
                "2026-01-01T01:25:00Z",
                "<task-notification><task-id>t</task-id><subagent_tokens>10</subagent_tokens></task-notification>",
            ),
            json!({"subtype":"compact_boundary","timestamp":"2026-01-01T02:00:00Z"}),
            json!({"type":"assistant","timestamp":"2026-01-01T02:31:00Z","message":{"role":"assistant","content":[{"type":"tool_use","id":"late","name":"Read","input":{"file_path":"late.rs"}}]}}),
        ];
    for row in rows {
        writeln!(file, "{row}").unwrap();
    }
    let fold = fold_transcript(
        "test-session",
        "claude",
        file.path(),
        None,
        Some("2026-01-01T02:30:00Z".into()),
        3,
        &BusIndex::empty(),
        &mut crate::operator_witness::SubmitIndex::empty(),
    )
    .unwrap();
    assert_eq!(fold.harness, "claude");
    assert_eq!(fold.windows.len(), 3);
    assert_eq!(fold.windows[0].tool_calls, 1);
    assert_eq!(fold.windows[0].activity.tool_errors.get("other"), Some(&1));
    assert_eq!(fold.windows[0].buckets.get("usage_error"), Some(&1));
    assert_eq!(fold.windows[0].buckets.get("style_lint"), Some(&1));
    assert_eq!(fold.windows[1].wakes.get("unknown"), Some(&1));
    assert_eq!(fold.windows[1].wakes.get("harness_loop_wakeup"), Some(&1));
    assert_eq!(
        fold.windows[1].wakes.get("relay_task_notification"),
        Some(&1)
    );
    let wakes = fold.windows[1].json()["wakes"].clone();
    assert_eq!(wakes["typed"], 1);
    assert_eq!(wakes["machine"], 2);
    assert_eq!(fold.windows[2].tool_calls, 0);
    assert!(fold
        .entries
        .iter()
        .any(|entry| entry.text.contains("Base directory for this skill")));
    let parsed = parse_args(&[
        "--session".to_string(),
        "s".to_string(),
        "--windows".to_string(),
        "--json".to_string(),
    ])
    .unwrap();
    assert_eq!(parsed.session.as_deref(), Some("s"));
    assert!(parsed.json);
}

/// Pins every state root the arm's resolvers touch so the fixture stays
/// hermetic, under the shared env lock the crate's env-pinned tests hold.
struct ArmPinGuard {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl ArmPinGuard {
    fn new(base: &Path) -> Self {
        let keys = [
            "FNO_AGENT_HOME",
            "FNO_SPACES_DIR",
            "FNO_CLAUDE_PROJECTS_DIR",
            "FNO_CONFIG",
            "FNO_STATE_DIR",
        ];
        let saved = keys.iter().map(|k| (*k, std::env::var_os(k))).collect();
        std::env::set_var("FNO_AGENT_HOME", base.join("agents"));
        std::env::set_var("FNO_SPACES_DIR", base.join("spaces"));
        std::env::set_var("FNO_CLAUDE_PROJECTS_DIR", base.join("projects"));
        std::env::set_var("FNO_CONFIG", base.join("config.toml"));
        std::env::set_var("FNO_STATE_DIR", base.join("state"));
        std::fs::create_dir_all(base.join("agents")).unwrap();
        std::fs::write(base.join("config.toml"), "").unwrap();
        Self { saved }
    }
}

impl Drop for ArmPinGuard {
    fn drop(&mut self) {
        for (key, value) in self.saved.drain(..) {
            match value {
                Some(old) => std::env::set_var(key, old),
                None => std::env::remove_var(key),
            }
        }
    }
}

#[test]
fn seeded_ended_lead_writes_part1_through_the_full_read() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let base = tempfile::tempdir().unwrap();
    let _pins = ArmPinGuard::new(base.path());
    let repo = base.path().join("proj");
    std::fs::create_dir_all(&repo).unwrap();
    let home = AgentsHome::from_env();
    crate::state::update_registry(&home.registry_json(), |reg| {
        reg.entries.push(crate::state::RegistryEntry {
            name: "lead-one".into(),
            cwd: repo.display().to_string(),
            // role_scope stays unset, so the live-session filter
            // still excludes the row: the seeded holder is ended.
            harness: Some("claude".into()),
            harness_session_id: Some("99998888-7777-4666-8555-444433332222".into()),
            ..Default::default()
        });
    })
    .unwrap();

    // One ended lead: a check-in 31 minutes old in the repo's space
    // journal, the row shape the writer emits.
    let session = "1234567a-9bcd-4eef-8a12-3456789abcde";
    let journal = crate::paths::space_dir(&repo).join("events.jsonl");
    std::fs::create_dir_all(journal.parent().unwrap()).unwrap();
    let ts = (chrono::Utc::now() - chrono::Duration::minutes(31))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let row = json!({
        "ts": ts,
        "type": "lead_checkin",
        "source": "loop",
        "data": {"scope": "fno", "change": "ended", "holder_session": session},
    });
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&journal)
        .unwrap()
        .write_all(format!("{row}\n").as_bytes())
        .unwrap();

    // A claude transcript whose first row carries the repo cwd.
    let projects = base.path().join("projects").join("proj-dir");
    std::fs::create_dir_all(&projects).unwrap();
    let transcript = projects.join(format!("{session}.jsonl"));
    let transcript_row = json!({
        "type": "user",
        "timestamp": ts,
        "cwd": repo.display().to_string(),
        "message": {"role": "user", "content": [{"type": "text", "text": "lead beat"}]},
    });
    std::fs::write(&transcript, format!("{transcript_row}\n")).unwrap();

    // The arm's own chain: journals, scan, due list, eval root.
    let journals = checkin_journals(&home);
    assert!(
        journals.contains(&journal),
        "rostered space journal missing from {journals:?}"
    );
    let report = crate::lead_history::scan_scopes(&journals, None).unwrap();
    let checkins: Vec<Value> = report["events"]
        .as_array()
        .unwrap()
        .clone()
        .into_iter()
        .filter(|row| {
            row.get("type").and_then(Value::as_str) == Some(crate::lead_history::LEAD_CHECKIN)
        })
        .collect();
    assert_eq!(
        checkins.len(),
        1,
        "the seeded row must scan back through the store"
    );
    let live: BTreeSet<String> = BTreeSet::new();
    let due = due_sessions(
        &fold_checkins(&checkins),
        &live,
        |s| session_has_eval(s).unwrap_or(true),
        chrono::Utc::now(),
    );
    assert_eq!(due, vec![session.to_string()]);
    assert!(!session_has_eval(session).unwrap());

    let cwd = PathBuf::from(crate::provenance::first_cwd_row(&transcript).unwrap());
    let root = default_eval_dir_for(session, first_scope(&checkins), &cwd).unwrap();

    // The write the arm's child performs, in-process: current_exe()
    // under cargo test is the libtest harness, so only the spawn
    // transport stays untested.
    let args: Vec<String> = ["--session", session, "--windows", "--write"]
        .iter()
        .map(|s| s.to_string())
        .chain(std::iter::once(root.display().to_string()))
        .collect();
    assert_eq!(run(&args), 0);
    assert!(
        root.join("part1-metrics.md").exists(),
        "eval part1 must appear"
    );
    assert!(
        session_has_eval(session).unwrap(),
        "the written eval must satisfy the dedup read"
    );
}

#[test]
fn an_eagain_fold_stays_retryable_and_the_eval_reads_the_last_lead() {
    let leads = tempfile::tempdir().unwrap();
    let dir = leads.path().join("lead-fno-246866bd");
    let reason = "Resource temporarily unavailable (os error 35)";
    write_fold_failed_index("246866bd-x", Path::new("/t.jsonl"), &dir, reason).unwrap();
    let index = leads.path().join("lead-fno-246866bd.md");
    assert_eq!(index_status(&index).as_deref(), Some(RETRY_STATUS));
    let other = leads.path().join("lead-fno-11111111");
    write_fold_failed_index("11111111-x", Path::new("/t.jsonl"), &other, "bad row").unwrap();
    assert_eq!(
        index_status(&leads.path().join("lead-fno-11111111.md")).as_deref(),
        Some("fold-failed")
    );

    let prior = leads.path().join("lead-fno-0000aaaa");
    std::fs::create_dir_all(prior.join("data")).unwrap();
    let fold = json!({
        "windows": [{"end": "2026-10-01T00:00:00Z"}],
        "totals": {"tool_calls": 40, "errors": 4, "typed": 3},
        "repeated_asks": [{"lead": "status?"}],
    });
    std::fs::write(prior.join("data/fold.json"), fold.to_string()).unwrap();
    let now = json!({
        "windows": [{"start": "2026-10-02T00:00:00Z"}],
        "totals": {"tool_calls": 50, "errors": 1, "typed": 2},
    });
    let table = against_prior(&dir, &now);
    assert!(table.contains("lead-fno-0000aaaa"), "{table}");
    assert!(table.contains("| Tool calls | 40 | 50 |"), "{table}");
    assert!(
        table.contains("| Asks repeated more than twice | 1 | 0 |"),
        "{table}"
    );
}

#[test]
fn the_checkin_fold_keeps_what_the_arm_reads() {
    let kind = crate::lead_history::LEAD_CHECKIN;
    let rows = vec![
        json!({"type": kind, "ts": "2026-12-23T10:00:00Z",
               "data": {"holder_session": "s-a", "scope": "lead-x1,lead-x2"}}),
        json!({"type": kind, "data": {"holder_session": "s-b", "scope": "lead-y"}}),
        json!({"type": kind, "ts": "2026-12-23T10:20:00Z",
               "data": {"holder_session": "s-a", "scope": "lead-z"}}),
        json!({"type": kind, "ts": "2026-12-23T09:00:00Z", "data": {"holder_session": "s-b"}}),
        json!({"type": kind, "data": {"holder_session": "s-c"}}),
        json!({"type": "other", "ts": "2026-12-23T08:00:00Z",
               "data": {"holder_session": "s-d"}}),
    ];
    let fold = fold_checkins(&rows);
    let read = |s: &str| {
        fold.get(s).map(|seen| {
            (
                seen.last_ts.map(|t| t.to_rfc3339()),
                seen.first_scope.clone(),
            )
        })
    };
    // The newest stamp wins; the scope is the first check-in's, stamped or not.
    assert_eq!(
        read("s-a"),
        Some((
            Some("2026-12-23T10:20:00+00:00".into()),
            Some("lead-x1,lead-x2".into())
        ))
    );
    assert_eq!(
        read("s-b"),
        Some((
            Some("2026-12-23T09:00:00+00:00".into()),
            Some("lead-y".into())
        ))
    );
    assert_eq!(read("s-c"), Some((None, None)));
    assert_eq!(read("s-d"), None, "only check-ins fold");
    let now = chrono::DateTime::parse_from_rfc3339("2026-12-23T12:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    // Newest first; a holder with no stamp is never due.
    let due = due_sessions(&fold, &BTreeSet::new(), |_| false, now);
    assert_eq!(due, ["s-a", "s-b"]);
    let live = BTreeSet::from(["s-a".to_string()]);
    assert_eq!(
        due_sessions(&fold, &live, |s| s == "s-b", now),
        Vec::<String>::new()
    );
}
