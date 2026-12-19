use super::*;

fn pending() -> PendingSuccession {
    PendingSuccession {
        successor_name: "lead-successor".into(),
        successor_session: Some("sess-new".into()),
        predecessor_name: "lead-old".into(),
        predecessor_session: Some("sess-old".into()),
        ts: "2026-10-04T00:00:00Z".into(),
    }
}

/// Pin a private agents home so the transaction's event rows land where
/// the test reads them. Holds the env lock for the test's whole scope.
fn pin_txn_home() -> (std::sync::MutexGuard<'static, ()>, tempfile::TempDir) {
    let lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let home = tempfile::TempDir::new().unwrap();
    std::fs::create_dir_all(home.path().join("home")).unwrap();
    std::env::set_var("FNO_AGENT_HOME", home.path().join("home"));
    (lock, home)
}

fn registry_seeded(dir: &std::path::Path, session: &str) {
    std::fs::write(
        dir.join("home/registry.json"),
        serde_json::to_string(&json!({
            "schema_version": crate::state::REGISTRY_SCHEMA_VERSION,
            "agents": [{
                "name": session, "status": "live", "role_scope": "x-aaaa",
                "role_level": 2, "cwd": "/repo", "harness": "claude",
                "harness_session_id": session,
                "created_at": "2026-10-04T00:00:00Z",
            }],
        }))
        .unwrap(),
    )
    .unwrap();
}

fn read_events_raw(home: &std::path::Path) -> String {
    let journal = home.join("home/events.jsonl");
    if let Ok(rows) = crate::event_store::query_events(&journal, &Default::default()) {
        return rows
            .iter()
            .map(|r| r.line.clone())
            .collect::<Vec<_>>()
            .join("\n");
    }
    std::fs::read_to_string(&journal).unwrap_or_default()
}

/// AC3-HP: the successor's first beat verifies, releases and files the retro
/// once each under one succession id; the release readback passes when
/// the successor (not the predecessor) holds the scope.
#[test]
fn the_successors_beat_verifies_releases_and_reports_the_retro_once() {
    let (_guard, home) = pin_txn_home();
    registry_seeded(home.path(), "sess-new");
    // The plans chain falls back to the space dir, so the filed branch
    // is the deterministic one: the retro names its eval dir.
    verified("x-aaaa", home.path(), &pending());
    let raw = read_events_raw(home.path());
    assert_eq!(raw.matches("team_succession_verified").count(), 1, "{raw}");
    assert_eq!(raw.matches("team_succession_released").count(), 1, "{raw}");
    assert_eq!(
        raw.matches("team_succession_retro_filed").count(),
        1,
        "{raw}"
    );
    assert!(raw.contains("2026-10-04T00:00:00Z:x-aaaa"), "{raw}");
    // A predecessor with no session id reads unmeasured, never a launch.
    let mut nopred = pending();
    nopred.predecessor_session = None;
    verified("x-aaaa", home.path(), &nopred);
    let raw = read_events_raw(home.path());
    assert_eq!(
        raw.matches("team_succession_retro_unmeasured").count(),
        1,
        "{raw}"
    );
}

/// A hand-off grades its retro: the intel child ends `--write <dir> --read`.
#[test]
fn the_retro_child_argv_ends_with_write_dir_and_read() {
    let args = retro_args("sess-old", Path::new("/e/lead-fno-sess-old"));
    let args: Vec<_> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        args,
        [
            "intel",
            "--windows",
            "--session",
            "sess-old",
            "--write",
            "/e/lead-fno-sess-old",
            "--read"
        ]
    );
}

/// AC3-EDGE: a predecessor row still live over the scope names itself in
/// the unproven row.
#[test]
fn a_predecessor_still_seated_reads_release_unproven() {
    let (_guard, home) = pin_txn_home();
    registry_seeded(home.path(), "sess-old");
    verified("x-aaaa", home.path(), &pending());
    let raw = read_events_raw(home.path());
    assert_eq!(
        raw.matches("team_succession_release_unproven").count(),
        1,
        "{raw}"
    );
    assert!(raw.contains("sess-old"), "{raw}");
}

/// AC6-HP: a succeeded take-over journals one taken_over row carrying
/// by, reason and predecessors, and mails each predecessor by name.
#[test]
fn a_succeeded_take_over_journals_and_mails_the_old_lead_by_name() {
    let (_guard, home) = pin_txn_home();
    registry_seeded(home.path(), "sess-maya");
    let pending = PendingSuccession {
        successor_name: "maya".into(),
        successor_session: Some("sess-maya".into()),
        predecessor_name: "alder".into(),
        predecessor_session: Some("sess-alder".into()),
        ts: "2026-10-16T12:00:00Z".into(),
    };
    let take_over = json!({
        "by": "vellum",
        "reason": "Alder paused since 10:00 on the intake bug",
        "predecessors": [
            {"name": "alder", "status": "busy", "harness": "codex",
             "harness_session_id": "sess-alder"}
        ],
    });
    taken_over("x-aaaa,x-bbbb", &pending, &take_over);
    let raw = read_events_raw(home.path());
    assert_eq!(
        raw.matches("team_succession_taken_over").count(),
        1,
        "{raw}"
    );
    assert!(raw.contains("vellum"), "{raw}");
    assert!(raw.contains("Alder paused since 10:00"), "{raw}");
    // The mail rides by name (to_kind name), addressed to the old lead.
    let bus = std::fs::read_to_string(home.path().join("db/mail/bus/messages.jsonl")).unwrap();
    let row: serde_json::Value = serde_json::from_str(bus.lines().last().unwrap()).unwrap();
    assert_eq!(row["to"], json!("alder"));
    assert_eq!(row["to_kind"], json!("name"));
    assert_eq!(row["from"], json!("vellum"));
    assert!(
        row["body"]
            .as_str()
            .unwrap()
            .contains("moved your team over x-aaaa,x-bbbb to maya"),
        "{}",
        row["body"]
    );

    // A human take-over mails from the settle lane: the plan's "the user"
    // label is a journal fact, never an addressable sender.
    let human = json!({
        "by": "the user",
        "reason": "Alder paused since 10:00 on the intake bug",
        "predecessors": [
            {"name": "alder", "status": "busy", "harness": "codex",
             "harness_session_id": "sess-alder"}
        ],
    });
    taken_over("x-aaaa,x-bbbb", &pending, &human);
    let bus = std::fs::read_to_string(home.path().join("db/mail/bus/messages.jsonl")).unwrap();
    let rows: Vec<serde_json::Value> = bus
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 2, "{bus}");
    assert_eq!(rows[1]["from"], json!(crate::lead_mail::SETTLE_SENDER));
    assert!(rows[1]["body"].as_str().unwrap().contains("the user moved"));
}

fn manifest_at(root: &Path, session: &str) -> std::path::PathBuf {
    let leads = root.join("leads");
    std::fs::create_dir_all(&leads).unwrap();
    let path = leads.join("fno.md");
    std::fs::write(
        &path,
        format!(
            "---\nfno_id: fno-1\nscope: fno\nharness: claude\nharness_session_id: {session}\n\
                 created_at: 2026-10-20T15:00:00Z\n---\nbody\n"
        ),
    )
    .unwrap();
    path
}

#[test]
fn restamp_moves_the_manifest_to_the_successor_and_restarts_the_term() {
    let dir = tempfile::tempdir().unwrap();
    let path = manifest_at(dir.path(), "sess-old");

    restamp_manifest(dir.path(), "fno", &pending(), "2026-11-26T09:00:00Z");

    let parsed =
        crate::loopcheck::parse_lead_manifest(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(parsed.harness_session_id.as_deref(), Some("sess-new"));
    assert_eq!(parsed.created_at.as_deref(), Some("2026-11-26T09:00:00Z"));
    assert_eq!(
        parsed.fno_id, "fno-1",
        "the identity field survives the rewrite"
    );
}

#[test]
fn restamp_leaves_a_manifest_that_no_longer_names_the_predecessor_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = manifest_at(dir.path(), "sess-other");
    let before = std::fs::read_to_string(&path).unwrap();

    restamp_manifest(dir.path(), "fno", &pending(), "2026-11-26T09:00:00Z");

    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
}
