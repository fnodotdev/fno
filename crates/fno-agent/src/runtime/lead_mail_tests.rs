use super::*;
use serde_json::json;
use std::path::PathBuf;

/// The chats index resolves from the env, not from the passed dirs, so
/// an unpinned test opens the shared runner chats.db and races its
/// siblings on it. Fields drop in order: the env comes back before the
/// lock is released.
struct Pinned {
    _home: crate::claims::EnvVarGuard,
    _state: crate::claims::EnvVarGuard,
    _lock: std::sync::MutexGuard<'static, ()>,
}

fn pin_home(tmp: &Path) -> Pinned {
    let lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dot_fno = tmp.join(".fno");
    let home = dot_fno.join("agents");
    Pinned {
        _home: crate::claims::EnvVarGuard::set("FNO_AGENT_HOME", &home.to_string_lossy()),
        // The index and the bus the chats import reads both resolve
        // through the state dir, so it is pinned beside the home.
        _state: crate::claims::EnvVarGuard::set("FNO_STATE_DIR", &dot_fno.to_string_lossy()),
        _lock: lock,
    }
}

fn registry_path(tmp: &Path) -> PathBuf {
    tmp.join("registry.json")
}

fn bus_path(tmp: &Path) -> PathBuf {
    tmp.join("db/mail/bus/messages.jsonl")
}

fn chats_dir(tmp: &Path) -> PathBuf {
    tmp.join("db/mail/chats")
}

fn write_registry(tmp: &Path, rows: Value) {
    let doc = json!({
        "schema_version": crate::state::REGISTRY_SCHEMA_VERSION,
        "agents": rows,
    });
    crate::registry_store::seed_raw(&registry_path(tmp), doc.to_string());
}

fn team_row(name: &str, scope: &str, level: u8, status: &str) -> Value {
    json!({
        "name": name, "status": status, "role_scope": scope,
        "role_level": level, "cwd": "/repo", "harness": "claude",
        "harness_session_id": format!("sess-{name}"),
        "log_path": format!("/tmp/{name}.log"),
        "created_at": "2026-09-25T12:00:00Z",
    })
}

fn worker_row(name: &str) -> Value {
    json!({
        "name": name, "status": "live", "cwd": "/repo", "harness": "claude",
        "harness_session_id": format!("sess-{name}"),
        "log_path": format!("/tmp/{name}.log"),
        "created_at": "2026-09-25T12:00:00Z",
    })
}

fn read_bus(tmp: &Path) -> Vec<Value> {
    std::fs::read_to_string(bus_path(tmp))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn project_lead_gets_one_envelope_and_epic_leads_get_none() {
    let tmp = tempfile::TempDir::new().unwrap();
    let _pin = pin_home(tmp.path());
    write_registry(
        tmp.path(),
        json!([
            team_row("lead-a", "fno", 1, "live"),
            team_row("epic-a", "x-aaaa", 2, "live"),
            team_row("epic-b", "x-bbbb", 2, "live"),
            worker_row("worker-1")
        ]),
    );
    let mailed = send_at(
        &registry_path(tmp.path()),
        &bus_path(tmp.path()),
        &chats_dir(tmp.path()),
        SETTLE_SENDER,
        "fno",
        "PR #7 on x-1 settled green at abc123.",
    )
    .unwrap();
    assert_eq!(mailed, ["lead-a"]);
    let rows = read_bus(tmp.path());
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["from"], json!(SETTLE_SENDER));
    assert_eq!(row["to"], json!("lead-a"));
    assert_eq!(row["kind"], json!("send"));
    assert_eq!(row["to_kind"], json!("name"));
    assert_eq!(row["word_count"], json!(8));
    // The durable shape: no delivery field is the pending row the
    // Python reader (is_deliverable) drains.
    assert!(row.get("delivery").is_none());
    assert_eq!(row["body"], json!("PR #7 on x-1 settled green at abc123."));
    for key in ["v", "id", "ts", "thread"] {
        assert!(row.get(key).is_some(), "{key} missing");
    }
    // The chat mirror follows the passed dir, never the env store:
    // a fixture send records beside the fixture bus.
    let chat_dirs = std::fs::read_dir(chats_dir(tmp.path()))
        .expect("chats dir created beside the fixture bus")
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with("chat-"))
        .count();
    assert!(chat_dirs >= 1, "mirror landed in the passed chats dir");
    assert!(
        tmp.path().join(".fno/db/chats.db").exists(),
        "the index lives in the test's own home, not the runner's"
    );
}

#[test]
fn a_split_team_refuses_instead_of_mailing_two_holders() {
    let tmp = tempfile::TempDir::new().unwrap();
    let _pin = pin_home(tmp.path());
    write_registry(
        tmp.path(),
        json!([
            team_row("lead-a", "x-cccc", 2, "live"),
            team_row("lead-b", "x-cccc", 2, "live"),
        ]),
    );
    let err = send_at(
        &registry_path(tmp.path()),
        &bus_path(tmp.path()),
        &chats_dir(tmp.path()),
        SETTLE_SENDER,
        "x-cccc",
        "text",
    )
    .unwrap_err();
    assert!(err.contains("split team"), "{err}");
    assert!(!bus_path(tmp.path()).exists());
}

#[test]
fn a_routine_notice_is_marked_and_addressed_to_the_holders_session() {
    let tmp = tempfile::TempDir::new().unwrap();
    let _pin = pin_home(tmp.path());
    let mut sessionless = team_row("lead-b", "x-eeee", 2, "live");
    sessionless
        .as_object_mut()
        .unwrap()
        .insert("harness_session_id".into(), json!(""));
    write_registry(
        tmp.path(),
        json!([
            team_row("lead-a", "x-dddd", 2, "live"),
            worker_row("worker-1"),
            sessionless
        ]),
    );
    // A holder with no session id has no address the prompt drain reads.
    assert!(!store_routine_at(
        &registry_path(tmp.path()),
        &bus_path(tmp.path()),
        &chats_dir(tmp.path()),
        "events-push",
        "lead-b",
        "[fno:run_summary] run=r0",
    ));
    let stored = store_routine_at(
        &registry_path(tmp.path()),
        &bus_path(tmp.path()),
        &chats_dir(tmp.path()),
        "events-push",
        "lead-a",
        "[fno:run_summary] run=r1",
    );
    assert!(stored);
    let rows = read_bus(tmp.path());
    // The routine row alone wakes nothing; a plain row beside it does.
    assert!(!crate::lead_wake_triggers::has_wake_mail(
        tmp.path(),
        &rows,
        "sess-lead-a"
    ));
    let mut plain = rows.clone();
    plain.push(json!({"id": "plain-1", "to": "sess-lead-a", "from": "w", "body": "x"}));
    assert!(crate::lead_wake_triggers::has_wake_mail(
        tmp.path(),
        &plain,
        "sess-lead-a"
    ));
    assert_eq!(
        rows.first().and_then(|r| r.pointer("/to")),
        Some(&json!("sess-lead-a"))
    );
    assert_eq!(
        rows.first().and_then(|r| r.pointer("/routine")),
        Some(&json!(true))
    );
    // A receiver that holds no role keeps the live path.
    let stored = store_routine_at(
        &registry_path(tmp.path()),
        &bus_path(tmp.path()),
        &chats_dir(tmp.path()),
        "events-push",
        "worker-1",
        "[fno:run_summary] run=r2",
    );
    assert!(!stored);
    assert_eq!(read_bus(tmp.path()).len(), 1);
}

/// An inform notice is one stored row that wakes nothing and renders at the
/// holder's next prompt. An act notice, and an inform notice to a session that
/// holds no role, take the live wake.
#[test]
fn inform_notice_is_stored_and_wakes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let dot_fno = tmp.path().join(".fno");
    let _pinned = pin_home(tmp.path());
    let home = dot_fno.join("agents");
    std::fs::create_dir_all(&home).unwrap();
    crate::registry_store::seed_raw(
        &home.join("registry.json"),
        json!({
            "schema_version": crate::state::REGISTRY_SCHEMA_VERSION,
            "agents": [team_row("lead-a", "fno", 1, "live")],
        })
        .to_string(),
    );
    let live = std::cell::RefCell::new(0usize);
    let mut runner: crate::burn_watch::Runner = &mut |_argv: &[String], _cwd: &str| {
        *live.borrow_mut() += 1;
        (0, "queued (durable)".to_string(), String::new())
    };

    let stored = notify_session(
        Urgency::Inform,
        "sess-lead-a",
        "fno/notice-router",
        "merged already",
        &mut runner,
    );
    assert_eq!(stored, (false, "durable"));
    assert_eq!(*live.borrow(), 0);
    let bus_dir = crate::mail_paths::bus_log_path(&dot_fno)
        .parent()
        .unwrap()
        .to_path_buf();
    let msgs = crate::mail_notify_self::read_bus(&bus_dir);
    assert_eq!(msgs.len(), 1);
    assert!(!crate::lead_wake_triggers::has_wake_mail(
        &bus_dir,
        &msgs,
        "sess-lead-a"
    ));
    let pending =
        crate::mail_notify_self::pending(&bus_dir, &msgs, "sess-lead-a", tmp.path(), &[], false);
    assert!(pending.lines.join("\n").contains("merged already"));

    notify_session(
        Urgency::Act,
        "sess-lead-a",
        "fno/notice-router",
        "decide this",
        &mut runner,
    );
    notify_session(
        Urgency::Inform,
        "sess-nobody",
        "fno/notice-router",
        "no role here",
        &mut runner,
    );
    assert!(*live.borrow() >= 2);
    assert_eq!(crate::mail_notify_self::read_bus(&bus_dir).len(), 1);
}
