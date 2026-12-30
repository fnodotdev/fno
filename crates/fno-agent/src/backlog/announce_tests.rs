use super::*;
use std::sync::{Arc, Barrier, Mutex};

/// One temp root per test; env-mutating tests share the process, so the
/// mutex keeps FNO_* pins from racing.
static ENV_LOCK: std::sync::LazyLock<&'static Mutex<()>> =
    std::sync::LazyLock::new(crate::claims::test_env_lock);

struct Fixture {
    root: PathBuf,
    paths: AnnouncePaths,
}

fn fixture(tag: &str) -> Fixture {
    let root = std::env::temp_dir().join(format!(
        "fno-announce-{tag}-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
    ));
    std::fs::create_dir_all(root.join("bus")).unwrap();
    std::fs::create_dir_all(root.join("agents")).unwrap();
    std::fs::create_dir_all(root.join("home")).unwrap();
    Fixture {
        paths: AnnouncePaths {
            bus_live: root.join("bus").join("messages.jsonl"),
            registry: root.join("agents").join("registry.json"),
            chats_dir: root.join("chats"),
            state_root: root.clone(),
        },
        root,
    }
}

fn write_registry(paths: &AnnouncePaths, rows: &[Value]) {
    crate::registry_store::seed_raw(
        &paths.registry,
        serde_json::to_string(&json!({ "schema_version": 1, "agents": rows })).unwrap(),
    );
}

#[test]
fn a_test_build_is_fenced_from_the_live_mail_store() {
    // The live-store fence: a test whose paths resolve outside the temp dir
    // refuses loudly instead of leaking fixture rows into the
    // operator's Messages tab. A repo-relative path is never under
    // $TMPDIR, so it stands in for the real ~/.fno store without
    // reading the operator's home.
    let outside = std::env::current_dir()
        .expect("cargo test runs with a cwd")
        .join(".fno")
        .join("bus")
        .join("messages.jsonl");
    let err =
        fence_test_store(&outside).expect_err("the live store must refuse under a test build");
    assert!(err.contains("fenced under test"), "{err}");
    let fixture = fixture("fence-ok");
    fence_test_store(&fixture.paths.chats_dir).expect("a temp fixture passes the fence");
    std::fs::remove_dir_all(&fixture.root).ok();
}

fn agent_row(name: &str, session: &str, extra: Value) -> Value {
    let mut row = json!({
        "name": name, "harness": "claude", "status": "live",
        "harness_session_id": session,
        "short_id": session.chars().take(8).collect::<String>(),
        "cwd": format!("/tmp/{name}"),
        "log_path": format!("/tmp/{name}.log"),
    });
    let obj = row.as_object_mut().unwrap();
    for (k, v) in extra.as_object().unwrap() {
        obj.insert(k.clone(), v.clone());
    }
    row
}

fn send_for_test(
    paths: &AnnouncePaths,
    args: &[String],
    body: &str,
    registry: &[Value],
) -> (i32, String) {
    write_registry(paths, registry);
    let parsed = match parse_send_args(args) {
        Ok(p) => p,
        Err(why) => return (2, why),
    };
    match send_announcement(&parsed, body.trim(), paths, Some(&HashMap::new())) {
        Ok(receipt) => (0, receipt.id),
        Err((code, message)) => (code, message),
    }
}

fn send_via(
    paths: &AnnouncePaths,
    flags: &[&str],
    body: &str,
    registry: &[Value],
) -> (i32, String) {
    let args: Vec<String> = flags.iter().map(|s| s.to_string()).collect();
    send_for_test(paths, &args, body, registry)
}

fn send_flags(scope: &'static str) -> Vec<&'static str> {
    vec![
        "--scope",
        scope,
        "--from",
        "op",
        "--sender-kind",
        "operator",
    ]
}

#[test]
fn unpromoted_agent_sender_is_refused_and_the_bus_is_unchanged() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let f = fixture("authority");
    let rows = vec![agent_row(
        "worker",
        "dddd4444-4444-4444-4444-444444444444",
        json!({}),
    )];
    let mut flags = send_flags("all");
    flags[3] = "worker";
    flags[5] = "agent";
    let (code, why) = send_via(&f.paths, &flags, "mutiny", &rows);
    assert_eq!(code, 2, "{why}");
    assert!(why.contains("worker"));
    assert!(read_bus_segments(&f.paths.bus_live).is_empty());
    std::fs::remove_dir_all(&f.root).ok();
}

#[test]
fn rate_limit_refuses_the_seventh_announcement_in_the_rolling_hour() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let f = fixture("rate");
    let rows = vec![agent_row(
        "red",
        "ffff6666-6666-6666-6666-666666666666",
        json!({}),
    )];
    for i in 0..HOURLY_LIMIT {
        let (code, _) = send_via(&f.paths, &send_flags("all"), &format!("notice {i}"), &rows);
        assert_eq!(code, 0, "send {i} refused early");
    }
    let (code, why) = send_via(&f.paths, &send_flags("all"), "one too many", &rows);
    assert_eq!(code, 2, "{why}");
    assert!(why.contains("rate limit"));
    std::fs::remove_dir_all(&f.root).ok();
}

#[test]
fn python_parses_the_rust_line_key_for_key() {
    // The fixture (crates/fno-agent/tests/fixtures/announce_line.jsonl)
    // is generated by hand in the same key order the writer emits; this
    // test regenerates the shape and pins the order the Python
    // from_json_line round-trip depends on.
    let f = fixture("keyorder");
    let rows = vec![agent_row(
        "red",
        "bbbb8888-8888-8888-8888-888888888888",
        json!({}),
    )];
    send_via(&f.paths, &send_flags("all"), "order check", &rows);
    let line = std::fs::read_to_string(&f.paths.bus_live).unwrap();
    let obj: Value = serde_json::from_str(line.trim()).unwrap();
    let keys: Vec<&str> = obj
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let expected: &[&str] = &[
        "v",
        "id",
        "ts",
        "thread",
        "from",
        "to",
        "kind",
        "to_kind",
        "word_count",
        "meta",
        "body",
    ];
    assert_eq!(keys, expected, "key order must match to_json_line");
    std::fs::remove_dir_all(&f.root).ok();
}

#[test]
fn leads_scope_resolves_to_only_the_role_level_row() {
    // x-97ab: a prompt-parked announce must reach the lead, never a plain
    // worker with no part in the prompt.
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let f = fixture("leads-scope");
    let rows = vec![
        agent_row(
            "lead",
            "11112222-3333-4444-5555-666677778888",
            json!({"role_level": "lead"}),
        ),
        agent_row("worker", "99990000-1111-2222-3333-444455556666", json!({})),
    ];
    let (code, id) = send_via(&f.paths, &send_flags("leads"), "waiting on x", &rows);
    assert_eq!(code, 0, "{id}");
    let bus = read_bus_segments(&f.paths.bus_live);
    let audience = bus
        .first()
        .expect("one announce row")
        .get("meta")
        .and_then(|m| m.get("audience"))
        .and_then(Value::as_array)
        .unwrap();
    assert_eq!(audience.len(), 1, "only the lead row: {audience:?}");
    std::fs::remove_dir_all(&f.root).ok();
}

#[test]
fn a_same_subject_and_scope_resend_withdraws_the_standing_row() {
    // x-97ab: the withdrawal a prompt's exit sends is just a same-subject,
    // same-scope resend; the stale entry must stop standing once it lands.
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let f = fixture("withdraw");
    let rows = vec![agent_row(
        "lead",
        "11112222-3333-4444-5555-666677778888",
        json!({"role_level": "lead"}),
    )];
    write_registry(&f.paths, &rows);
    let flags: Vec<String> = vec![
        "--scope".into(),
        "leads".into(),
        "--subject".into(),
        "waiting on approval: worker".into(),
        "--from".into(),
        "fno/prompt-parked".into(),
        "--sender-kind".into(),
        "operator".into(),
    ];
    let parsed = parse_send_args(&flags).unwrap();
    let entry = send_announcement(
        &parsed,
        "WAITING ON APPROVAL: worker",
        &f.paths,
        Some(&HashMap::new()),
    )
    .expect("entry send");
    let withdraw = send_announcement(
        &parsed,
        "worker answered the prompt; the notice above is withdrawn.",
        &f.paths,
        Some(&HashMap::new()),
    )
    .expect("withdraw send");
    assert_eq!(
        withdraw.superseded,
        vec![entry.id.clone()],
        "the resend must supersede the entry by subject+scope"
    );
    let bus = read_bus_segments(&f.paths.bus_live);
    let now = chrono::Utc::now();
    let (standing, _) = standing_announcements(&bus, now);
    assert_eq!(
        standing.len(),
        1,
        "only the withdrawal stands: {standing:?}"
    );
    assert_eq!(
        row_str(*standing.first().expect("one standing row"), "id"),
        Some(withdraw.id.as_str())
    );
    std::fs::remove_dir_all(&f.root).ok();
}

/// The lock spans load through save, so threads that race on one cursor
/// keep every insert. Without the lock, the barrier plus the in-closure
/// sleep put every thread's load before any thread's save and the last
/// save wins, which is the lost update this exists to prevent.
#[test]
fn concurrent_cursor_writers_keep_every_insert() {
    let root = std::env::temp_dir().join(format!(
        "fno-announce-cursor-race-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let ids: Vec<String> = (0..4)
        .flat_map(|w| (0..3).map(move |i| format!("w{w}-id{i}")))
        .collect();
    let barrier = Arc::new(Barrier::new(ids.len()));
    let handles: Vec<_> = ids
        .iter()
        .cloned()
        .map(|id| {
            let root = root.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                update_cursor(&root, "rules-seen", "sess", |seen| {
                    std::thread::sleep(Duration::from_millis(2));
                    seen.insert(id);
                    true
                });
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let seen = load_cursor(&root, "rules-seen", "sess");
    assert_eq!(
        seen.len(),
        ids.len(),
        "a concurrent save dropped an id: {seen:?}"
    );
    let dir = cursor_path(&root, "rules-seen", "sess")
        .parent()
        .unwrap()
        .to_path_buf();
    assert!(dir.join(".lock").exists(), "one dir lock per cursor dir");
    assert!(
        !dir.join("sess.json.lock").exists(),
        "no per-session lock file"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// The sweep reaps an aged dir lock; the next writer must not care.
#[test]
fn a_reaped_dir_lock_is_recreated_by_the_next_writer() {
    let root = std::env::temp_dir().join(format!(
        "fno-announce-cursor-relock-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
    ));
    std::fs::create_dir_all(&root).unwrap();
    update_cursor(&root, "rules-seen", "sess", |seen| {
        seen.insert("one".to_string());
        true
    });
    let lock = cursor_path(&root, "rules-seen", "sess")
        .parent()
        .unwrap()
        .join(".lock");
    assert!(lock.exists());
    std::fs::remove_file(&lock).unwrap();
    update_cursor(&root, "rules-seen", "sess", |seen| {
        seen.insert("two".to_string());
        true
    });
    assert!(lock.exists(), "the next writer recreates a reaped dir lock");
    assert_eq!(load_cursor(&root, "rules-seen", "sess").len(), 2);
    let _ = std::fs::remove_dir_all(&root);
}

/// gc_sweep keeps in-window files, so an acquired lock must move its own
/// mtime forward or the reap would delete a lock a live writer holds.
#[test]
fn an_acquired_dir_lock_refreshes_its_mtime() {
    let root = std::env::temp_dir().join(format!(
        "fno-announce-cursor-mtime-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
    ));
    std::fs::create_dir_all(&root).unwrap();
    update_cursor(&root, "rules-seen", "sess", |seen| {
        seen.insert("one".to_string());
        true
    });
    let lock = cursor_path(&root, "rules-seen", "sess")
        .parent()
        .unwrap()
        .join(".lock");
    let old = std::time::SystemTime::now() - Duration::from_secs(3600);
    let f = std::fs::OpenOptions::new().write(true).open(&lock).unwrap();
    f.set_modified(old).unwrap();
    drop(f);
    let before = std::fs::metadata(&lock).unwrap().modified().unwrap();
    std::thread::sleep(Duration::from_millis(20));
    update_cursor(&root, "rules-seen", "sess", |_| false);
    let after = std::fs::metadata(&lock).unwrap().modified().unwrap();
    assert!(
        after > before,
        "the acquired lock's mtime must move forward"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// A hook delivery lands the header inside one JSONL record's string,
/// its line breaks escaped. The 2026-11-19 drill read landed 0 of 22
/// while seven transcripts held the hold this way.
#[test]
fn a_hook_delivered_header_counts_as_landed() {
    let fixture = fixture("hook-landed");
    let path = fixture.root.join("sess.jsonl");
    let context = "Rules.\n\n`@fno/fleet-incident · fmail-b6d579fffe93`\nHeld: tests.";
    let record = json!({"type": "attachment", "attachment": {"content": [context]}});
    std::fs::write(&path, format!("{record}\n")).unwrap();
    assert!(transcript_has_id(&path, "fmail-b6d579fffe93").unwrap());
    assert!(!transcript_has_id(&path, "fmail-000000000000").unwrap());
    std::fs::remove_dir_all(&fixture.root).ok();
}

/// The scan reads kind/id/ts from every row and full-parses announce rows
/// only, so a mail row that shares an announce row's id still wins the
/// first-occurrence dedupe exactly as the single-list retain did, and the
/// prune id set names every row id (mail ids included) the cursor's
/// seen-set can hold.
#[test]
fn bus_scan_dedupes_candidates_across_kinds_and_prunes_by_every_id() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let f = fixture("scan");
    write_registry(&f.paths, &[]);
    let expires = (chrono::Utc::now() + chrono::Duration::hours(1))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let row = |kind: &str, id: &str| {
        serde_json::json!({
            "v": 1, "id": id, "ts": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            "thread": "t", "from": "op", "to": "all", "kind": kind, "to_kind": "session",
            "from_session": "another-session",
            "meta": {"subject": "note", "expires_at": expires, "audience": ["sess-1"]},
            "body": "b"
        })
    };
    // A mail row whose id preempts a later announce row: the announce row is
    // deduped away, so nothing fresh renders for the session.
    std::fs::write(
        &f.paths.bus_live,
        format!(
            "{}\n{}\n",
            row("mail", "shared-id"),
            row("announce", "shared-id")
        ),
    )
    .unwrap();
    let rendered = read_render(&f.paths, "sess-1", Boundary::Loop).expect("read_render succeeds");
    assert!(rendered.is_none(), "the mail row preempts the announce id");
    let scan = read_announce_rows(&f.paths.bus_live, &AnnounceStore::from_env().unwrap())
        .expect("scan succeeds");
    assert!(
        scan.rows.is_empty(),
        "no announce row survives: {:?}",
        scan.rows
    );
    assert!(
        scan.ids.iter().all(|i| i == "shared-id"),
        "the prune set holds the one first-occurrence id: {:?}",
        scan.ids
    );

    // Positive control: a fresh announce with its own id renders once and
    // the cursor marks it seen.
    let mut bus = std::fs::read_to_string(&f.paths.bus_live).unwrap();
    bus.push_str(&format!("{}\n", row("announce", "unique-id")));
    std::fs::write(&f.paths.bus_live, bus).unwrap();
    let rendered = read_render(&f.paths, "sess-1", Boundary::Loop).expect("read_render succeeds");
    assert!(rendered.is_some(), "the unique-id announce renders fresh");
    let again = read_render(&f.paths, "sess-1", Boundary::Loop).expect("second read succeeds");
    assert!(again.is_none(), "the cursor marks the announce seen");
    std::fs::remove_dir_all(&f.root).ok();
}
