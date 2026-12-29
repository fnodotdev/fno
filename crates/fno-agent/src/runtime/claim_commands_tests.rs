use super::*;
use crate::pid::Pid;

struct ClaimsRootRestore(Option<std::ffi::OsString>);

impl Drop for ClaimsRootRestore {
    fn drop(&mut self) {
        match self.0.take() {
            Some(value) => std::env::set_var("FNO_CLAIMS_ROOT", value),
            None => std::env::remove_var("FNO_CLAIMS_ROOT"),
        }
    }
}

fn with_claims_root<T>(root: &Path, f: impl FnOnce() -> T) -> T {
    let _env_lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let restore = ClaimsRootRestore(std::env::var_os("FNO_CLAIMS_ROOT"));
    std::env::set_var("FNO_CLAIMS_ROOT", root);
    let result = f();
    drop(restore);
    result
}

#[test]
fn native_claim_doors_answer_over_the_claim_table() {
    // Both doors ride the same harness: acquire over the claims root,
    // run the command, and prove the answer came from the table.
    let rows: Vec<(
        &str,
        &str,
        Option<u32>,
        Box<dyn Fn(&str, &str, &std::path::Path)>,
    )> = vec![
        (
            "node:native-status-test",
            "target-session:test-session",
            Some(std::process::id()),
            Box::new(|key: &str, _holder: &str, _temp: &std::path::Path| {
                assert_eq!(
                    run_claim(&["status".into(), key.into(), "--json".into()]),
                    0
                );
            }),
        ),
        (
            "node:stopped-lockfile-test",
            "target-session:stopped-session",
            Some(dead_pid()),
            Box::new(|key: &str, holder: &str, temp: &std::path::Path| {
                let claims_dir = crate::claims::claims_dir_for(Some(temp)).unwrap();
                let path = crate::claims::claim_path(key, Some(temp)).unwrap();
                assert!(crate::claim_store::read_at_path(&path).unwrap().is_some());
                let holder_session = holder.rsplit(':').next().unwrap();
                assert_eq!(
                    run_claim(&[
                        "release-stopped".into(),
                        "--name".into(),
                        "worker".into(),
                        "--session".into(),
                        holder_session.into(),
                        "--claims-dir".into(),
                        claims_dir.display().to_string(),
                    ]),
                    0
                );
                assert!(
                    crate::claim_store::read_at_path(&path).unwrap().is_none(),
                    "the stopped session's claim is released"
                );
            }),
        ),
    ];
    for (key, holder, pid, run) in rows {
        let temp = tempfile::TempDir::new().unwrap();
        with_claims_root(temp.path(), || {
            assert!(matches!(
                crate::claims::acquire(
                    key,
                    holder,
                    crate::claims::AcquireOpts {
                        pid,
                        ..Default::default()
                    }
                ),
                crate::claims::AcquireOutcome::Acquired(_)
            ));
            run(key, holder, temp.path());
        });
    }
}

fn dead_pid() -> u32 {
    let mut candidate = 999_999u32;
    while Pid::new(candidate).is_some_and(|p| p.probe()) {
        candidate += 1;
    }
    candidate
}

#[test]
fn claim_session_absent_requires_a_readable_registry() {
    assert!(matches!(
        session_liveness_from_observations(false, None, Some("unreachable")),
        crate::claims::SessionLiveness::Unresolved
    ));
}

// ---- the handover witness subject ---------------------------

fn own_pid_start() -> u64 {
    // Registry units: daemon::process_start_time's native value, the same
    // pair pid_is_ours compares. The claims epoch-ms twin would never
    // compare equal here.
    crate::daemon::process_start_time(std::process::id())
        .expect("this test process has a start time")
}

/// Pin FNO_AGENT_HOME to a temp registry for `f`. test_env_lock
/// serializes the process-global env against every other env-touching
/// test in the crate (the paths.rs from_env_honors_override idiom).
fn with_registry(entries: serde_json::Value, f: impl FnOnce()) {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let td = tempfile::TempDir::new().unwrap();
    std::fs::write(
        td.path().join("registry.json"),
        serde_json::json!({"schema_version": 1, "entries": entries}).to_string(),
    )
    .unwrap();
    std::env::set_var("FNO_AGENT_HOME", td.path());
    crate::paths::pin_test_claims_root(td.path());
    f();
    std::env::remove_var("FNO_AGENT_HOME");
}

fn witness_rec(holder: &str, session: &str) -> crate::claims::ClaimRecord {
    crate::claims::ClaimRecord {
        schema_version: 1,
        key: "node:x-t".into(),
        holder: holder.into(),
        acquired_at: crate::claims::now_ms(),
        pid: None,
        host: "test-host".into(),
        pid_unavailable: false,
        expires_at: None,
        reason: None,
        harness: Some("claude".into()),
        session_id: Some(session.into()),
        pid_provenance: Some("ambient".into()),
        machine_id: None,
        metadata: serde_json::Map::new(),
    }
}

#[test]
fn handover_witness_never_answers_from_the_minter_session() {
    // The minter (a long-lived lead) is PROVABLY live: its session's
    // registry row names this very test process. The handover names a
    // worker with no row. The witness must answer Unresolved anyway -
    // answering from the minter kept every claim a dead worker left
    // behind reading live for the rest of the lead's lead.
    let me = std::process::id();
    with_registry(
        serde_json::json!([{
            "name": "lead-row",
            "status": "live",
            "cwd": "/w",
            "created_at": "2026-09-07T00:00:00Z",
            "harness_session_id": "s-lead",
            "pid": me,
            "pid_start_time": own_pid_start(),
        }]),
        || {
            let (witness, _drain) = default_session_witness();
            let handover = witness_rec("spawn-handover:ghost", "s-lead");
            assert!(matches!(
                witness(&handover),
                crate::claims::SessionLiveness::Unresolved
            ));
            // Control: the SAME session answers Live for a non-handover
            // record, so the Unresolved above is the subject switch, not
            // a dead fixture.
            let plain = witness_rec("plain-holder", "s-lead");
            assert!(matches!(
                witness(&plain),
                crate::claims::SessionLiveness::Live(_)
            ));
        },
    );
}

#[test]
fn handover_witness_reads_the_recorded_beneficiary_not_the_reused_name() {
    // A reused worker name poisons the by_name join: the successor's LIVE
    // row answers for a dead window's claim, and the node read held until
    // the TTL expired (seen live 2026-11-06: a respawned birch
    // refused its node because its predecessor's window claimed the
    // successor's liveness). A record whose session_id names a session
    // OTHER than its recorded dispatcher carries the beneficiary's
    // identity - the session id is the key, the name a label (laws
    // d-e952ed19, d-0a0d988c) - so the witness reads that session, never
    // the name join.
    with_registry(
        serde_json::json!([{
            "name": "birch",
            "status": "live",
            "cwd": "/w",
            "created_at": "2026-11-06T00:00:00Z",
            "harness_session_id": "s-new",
            "pid": std::process::id(),
            "pid_start_time": own_pid_start(),
        }]),
        || {
            let (witness, _drain) = default_session_witness();
            let mut rec = witness_rec("spawn-handover:birch", "s-old");
            rec.metadata
                .insert("dispatched_by_session".into(), serde_json::json!("s-lead"));
            let answer = witness(&rec);
            assert!(
                !matches!(answer, crate::claims::SessionLiveness::Live(_)),
                "the successor's row must not answer for the predecessor's window: {answer:?}"
            );
            // Control: a record whose session_id IS the dispatcher (the
            // ambient-mint window shape, no beneficiary recorded yet)
            // keeps the by_name join, so the still-pending window of a
            // name whose current holder is live reads live exactly as
            // before.
            let window = witness_rec("spawn-handover:birch", "s-lead");
            assert!(matches!(
                witness(&window),
                crate::claims::SessionLiveness::Live(_)
            ));
        },
    );
}

/// The read (`status`) and the take (`acquire`) give one answer for one
/// stored record, and a worker parked on a person keeps its claim.
#[test]
fn read_and_take_give_one_answer() {
    use crate::claims::ClaimState::{self, Live, Stale, Suspect};
    const HOUR: i64 = 3_600_000;
    let seed = |case: &str, session: &str, lease_left: i64| {
        let mut rec = witness_rec(&format!("target-session:{session}"), session);
        rec.key = format!("node:x-{case}");
        rec.host = crate::claims::hostname();
        rec.machine_id = Some(crate::claims::machine_id());
        rec.expires_at = Some(crate::claims::now_ms() + lease_left);
        rec.pid_unavailable = true;
        rec.schema_version = 2;
        if case == "elsewhere" {
            rec.host = "other-host".into();
            rec.machine_id = Some("other-machine".into());
        }
        let path = crate::claims::claim_path(&rec.key, None).unwrap();
        crate::claim_store::seed_at_path(&path, &rec);
        (path, rec)
    };
    let check = |case: &str, session: &str, lease_left: i64, want: ClaimState| {
        let (_, rec) = seed(case, session, lease_left);
        assert_eq!(crate::claims::status(&rec.key, None).0, want, "{case} read");
        let take = crate::claims::acquire(
            &rec.key,
            "target-session:next",
            crate::claims::AcquireOpts::default(),
        );
        let held = matches!(take, crate::claims::AcquireOutcome::HeldByOther { .. });
        assert_eq!(held, want != Stale, "{case} take: {take:?}");
    };
    let row = |name: &str, status: &str, session: &str| {
        serde_json::json!({
            "name": name,
            "status": status,
            "harness": "claude",
            "cwd": "/w",
            "created_at": "2026-12-29T00:00:00Z",
            "harness_session_id": session,
        })
    };
    let exited = "9550b352-0000-4000-8000-000000000000";
    let mut live = row("w-live", "live", "s-live");
    live["pid"] = serde_json::json!(std::process::id());
    live["pid_start_time"] = serde_json::json!(own_pid_start());
    let mut parked = row("w-parked", "orphaned", "s-parked");
    parked["liveness"] = serde_json::json!("alive");
    parked["liveness_measured_at"] = serde_json::json!(z_stamp(10));
    with_registry(
        serde_json::json!([live, parked, row("w-exited", "exited", exited)]),
        || {
            check("live", "s-live", HOUR, Live);
            check("parked", "s-parked", -60_000, Live);
            // Control: the probe itself reads this session unreachable.
            let probe = crate::truth_probe::family1_truth_probe(exited).expect("probe answers");
            assert_eq!(probe.reachability.as_deref(), Some("unreachable"));
            check("unreachable", exited, HOUR, Suspect);
            check("norow", "s-norow", HOUR, Suspect);
            check("elsewhere", exited, HOUR, Suspect);
            check(
                "ended",
                "s-ended",
                -crate::claims::UNRESOLVED_GRACE_MS - 60_000,
                Stale,
            );
            // A record that changes under the witness stays held.
            let (path, rec) = seed("changed", "s-before", HOUR);
            let witness = |_: &crate::claims::ClaimRecord| {
                let mut moved = rec.clone();
                moved.session_id = Some("s-after".into());
                crate::claim_store::seed_at_path(&path, &moved);
                crate::claims::SessionLiveness::Absent
            };
            let take = crate::claims::acquire_with_session_witness(
                &rec.key,
                "target-session:next",
                crate::claims::AcquireOpts::default(),
                Some(&witness),
            );
            assert!(
                matches!(take, crate::claims::AcquireOutcome::HeldByOther { .. }),
                "{take:?}"
            );
        },
    );
    with_registry(serde_json::json!("unreadable"), || {
        check("unreadable", "s-unreadable", HOUR, Suspect);
    });
}

// ---- the served-liveness tier ------------------------------------------

/// The 20-byte Z stamp `rfc3339_like_to_secs` accepts, generated at test
/// runtime: a hardcoded stamp ages past the 120-second window and the
/// suite turns red on a clock, not on a defect.
fn z_stamp(age_secs: i64) -> String {
    (chrono::Utc::now() - chrono::Duration::seconds(age_secs))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

#[test]
fn served_dead_word_never_reads_absent() {
    // AC1-EDGE: a served `dead` only lowers the witness to the transcript
    // leg - the cached word can predate a resume, and Absent reaps a
    // same-machine claim. No transcript answer is Unresolved, not Absent.
    with_registry(
        serde_json::json!([{
            "name": "w-dead",
            "status": "live",
            "cwd": "/w",
            "created_at": "2026-09-15T00:00:00Z",
            "harness_session_id": "s-worker",
            "liveness": "dead",
            "liveness_measured_at": z_stamp(10),
        }]),
        || {
            let (witness, _drain) = default_session_witness();
            let rec = witness_rec("spawn-handover:w-dead", "s-lead-elsewhere");
            let answer = witness(&rec);
            assert!(matches!(answer, crate::claims::SessionLiveness::Unresolved));
        },
    );
}

/// A reaped child: the pid names no process, so `probe_pid` reads Absent
/// deterministically (a fresh allocation has no recycling risk).
fn dead_child_pid() -> u32 {
    let mut child = std::process::Command::new("/bin/sleep")
        .arg("0")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn sleep child");
    let pid = child.id();
    child.wait().expect("reap sleep child");
    pid
}

#[test]
fn witness_reaps_done_job_with_dead_pid() {
    // A 2026-11-18 specimen: a holder target-session:<8-hex id> read live
    // (basis registry-session-live) while its recorded pid was gone and
    // `claude agents` read the job done. The registry row's pid named a
    // keeper/respawned process, so the row-pid rung healed a finished
    // job forever: reap skipped it and the next spawn was refused
    // already-running. The compound is fno's own pid probe plus the
    // served roster word; either leg alone lies.
    let dead = dead_child_pid();
    let mine = std::process::id();
    let mine_start = own_pid_start();
    let machine = crate::claims::machine_id();
    // Subject session ids are 8+ chars, matching the real claude short
    // id shape: the prefix join's id.len() >= 8 guard (anti-short-prefix
    // theft) skips a 6-char id, which is exactly the bug an early draft
    // of this fixture shipped to CI.
    let done_roster = || {
        std::cell::RefCell::new(Some(crate::claude_roster::ClaudeAgentsSnapshot::known(
            vec![crate::claude_roster::ClaudeAgentRow::new(
                "s-done-2468",
                Some("done"),
            )],
        )))
    };
    let working_roster = || {
        std::cell::RefCell::new(Some(crate::claude_roster::ClaudeAgentsSnapshot::known(
            vec![crate::claude_roster::ClaudeAgentRow::new(
                "s-done-2468",
                Some("working"),
            )],
        )))
    };
    // The respawn shape: the resumed job's working row shares the
    // original session id's prefix, so the join names two rows and only
    // the all-rows rule reads them dead-or-alive correctly.
    let respawned_roster = || {
        std::cell::RefCell::new(Some(crate::claude_roster::ClaudeAgentsSnapshot::known(
            vec![
                crate::claude_roster::ClaudeAgentRow::new("s-done-2468", Some("done")),
                crate::claude_roster::ClaudeAgentRow {
                    session_id: Some("s-done-2468-resumed".to_string()),
                    ..crate::claude_roster::ClaudeAgentRow::new("s-alive-99", Some("working"))
                },
            ],
        )))
    };
    let index = || {
        std::cell::RefCell::new(Some(SessionRegistryIndex {
            known: true,
            by_session: [("s-done-2468".to_string(), (mine, mine_start))]
                .into_iter()
                .collect(),
            by_name: Default::default(),
            by_fno_id: Default::default(),
            served: Default::default(),
            rows: [(
                "s-done-2468".to_string(),
                crate::state::RegistryEntry::default(),
            )]
            .into_iter()
            .collect(),
        }))
    };
    let memo = || std::cell::RefCell::new(std::collections::HashMap::new());
    // AC1-HP: dead recorded pid + terminal roster row => Absent, even
    // though the registry row's pid (this process) is provably ours.
    let mut rec = witness_rec("target-session:s-done-2468", "s-done-2468");
    rec.pid = Some(dead as i32);
    rec.machine_id = Some(machine.clone());
    let answer =
        session_liveness_answer(&rec, &index(), &memo(), None, false, None, &done_roster());
    assert!(
        matches!(answer, crate::claims::SessionLiveness::Absent),
        "a done job with a dead recorded pid must read Absent, got {answer:?}"
    );
    // AC2-HP control: the SAME shape with a working roster row keeps the
    // live heal (a resumed session carries a dead recorded pid by design).
    let answer = session_liveness_answer(
        &rec,
        &index(),
        &memo(),
        None,
        false,
        None,
        &working_roster(),
    );
    assert!(
        matches!(answer, crate::claims::SessionLiveness::Live(_)),
        "a resumed session must keep the live heal, got {answer:?}"
    );
    // The respawn control: a resumed job's working row shares the
    // original session id's prefix with the finished row it continues.
    // Only the all-rows rule reads this alive; an any() would reap a
    // live session off its predecessor.
    let answer = session_liveness_answer(
        &rec,
        &index(),
        &memo(),
        None,
        false,
        None,
        &respawned_roster(),
    );
    assert!(
        matches!(answer, crate::claims::SessionLiveness::Live(_)),
        "a respawned session must keep the live heal, got {answer:?}"
    );
    // AC3-EDGE control: a live recorded pid with a terminal roster row
    // never answers Absent - the compound requires both legs.
    let mut live = witness_rec("target-session:s-done-2468", "s-done-2468");
    live.pid = Some(mine as i32);
    live.machine_id = Some(machine);
    let answer =
        session_liveness_answer(&live, &index(), &memo(), None, false, None, &done_roster());
    assert!(
        !matches!(answer, crate::claims::SessionLiveness::Absent),
        "a live recorded pid must never answer Absent, got {answer:?}"
    );
}

/// The rung fails closed: no rollout, a row still present, or a
/// non-shared harness keep Unresolved.
#[test]
fn the_rollout_rung_fails_closed() {
    let root = std::env::temp_dir().join(format!("fno-rung-b-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("rollout-2026-10-30-thr2.jsonl");
    std::fs::write(&path, "{}").unwrap();
    age_the_file(&path, 4000);
    let index = rung_index(Default::default());
    let answer = session_liveness_answer_uncached("thr2", &index, None, true, Some(&root));
    assert!(
        matches!(answer, crate::claims::SessionLiveness::Absent),
        "{answer:?}"
    );
    // A row still present: the rung stays silent, the row paths own it.
    let with_row = std::cell::RefCell::new(Some(SessionRegistryIndex {
        known: true,
        by_session: Default::default(),
        by_name: Default::default(),
        by_fno_id: Default::default(),
        served: Default::default(),
        rows: [("thr2".to_string(), crate::state::RegistryEntry::default())]
            .into_iter()
            .collect(),
    }));
    let answer = session_liveness_answer_uncached("thr2", &with_row, None, true, Some(&root));
    assert!(
        matches!(answer, crate::claims::SessionLiveness::Unresolved),
        "{answer:?}"
    );
    // A per-session harness never reaches the rung.
    let answer = session_liveness_answer_uncached("thr2", &index, None, false, Some(&root));
    assert!(
        matches!(answer, crate::claims::SessionLiveness::Unresolved),
        "{answer:?}"
    );
    std::fs::remove_dir_all(root).unwrap();
}

fn rung_index(
    rows: std::collections::HashMap<String, crate::state::RegistryEntry>,
) -> std::cell::RefCell<Option<SessionRegistryIndex>> {
    std::cell::RefCell::new(Some(SessionRegistryIndex {
        known: true,
        by_session: Default::default(),
        by_name: Default::default(),
        by_fno_id: Default::default(),
        served: Default::default(),
        rows,
    }))
}

/// Backdate a rollout's mtime past the freshness window.
fn age_the_file(path: &std::path::Path, secs_ago: u64) {
    use std::time::{Duration, SystemTime};
    let past = SystemTime::now()
        .checked_sub(Duration::from_secs(secs_ago))
        .unwrap();
    let f = std::fs::File::options().write(true).open(path).unwrap();
    f.set_times(std::fs::FileTimes::new().set_modified(past))
        .unwrap();
}

/// A minimal 2.x-family store for the opencode rung tests: two session
/// rows, one fresh and one 3 days quiet.
fn opencode_rung_store(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("fno-oc-rung-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("opencode.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
            "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT NOT NULL, time_updated INTEGER NOT NULL);",
        )
        .unwrap();
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    for (id, updated) in [
        ("ses_fresh", now_ms),
        ("ses_stale", now_ms - 3 * 24 * 3600 * 1000),
    ] {
        conn.execute(
                "INSERT INTO session_v2 (id, parent_id, directory, time_updated) VALUES (?1, NULL, '/fixture', ?2)",
                rusqlite::params![id, updated],
            )
            .unwrap();
    }
    db
}

/// The opencode rung reads the session's own record: fresh answers Live,
/// quiet-beside-a-removed-row answers Absent, and a per-session harness
/// never reaches the store.
#[test]
fn opencode_session_rung_answers_from_the_session_record() {
    let _g = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let restore = std::env::var_os("OPENCODE_DB");
    let db = opencode_rung_store("rung");
    std::env::set_var("OPENCODE_DB", &db);
    let index = rung_index(Default::default());
    let fresh = opencode_session_rung("ses_fresh", &index, true);
    assert!(
        matches!(
            &fresh,
            crate::claims::SessionLiveness::Live("opencode-session-fresh-live")
        ),
        "{fresh:?}"
    );
    assert!(matches!(
        opencode_session_rung("ses_stale", &index, true),
        crate::claims::SessionLiveness::Absent
    ));
    // A per-session harness never reaches the store: the gate decides
    // before any read.
    assert!(matches!(
        opencode_session_rung("ses_fresh", &index, false),
        crate::claims::SessionLiveness::Unresolved
    ));
    match restore {
        Some(v) => std::env::set_var("OPENCODE_DB", v),
        None => {
            std::env::remove_var("OPENCODE_DB");
        }
    }
    let _ = std::fs::remove_dir_all(db.parent().unwrap());
}

#[test]
fn idle_shared_host_witness_preserves_only_unexpired_leases() {
    with_claims_root(tempfile::tempdir().unwrap().path(), || {
        let root = tempfile::tempdir().unwrap();
        let now = crate::claims::now_ms();
        let _boot = crate::claims::EnvVarGuard::set("FNO_TEST_BOOT_EPOCH_MS", "1");
        let at = chrono::DateTime::from_timestamp(now / 1000 - 3 * 86400, 0)
            .unwrap()
            .to_rfc3339();
        std::fs::write(root.path().join("rollout-idle-session.jsonl"), format!("{}\n", serde_json::json!({"type":"response_item", "timestamp":at, "payload":{"type":"message"}}))).unwrap();
        let mut rec = witness_rec("target-session:idle-session", "idle-session");
        rec.harness = Some("codex".into());
        rec.pid = Some(std::process::id() as i32);
        rec.host = crate::claims::hostname();
        rec.machine_id = Some(crate::claims::machine_id());
        let index = rung_index(Default::default());
        index.borrow_mut().as_mut().unwrap().served.insert(
            "idle-session".into(),
            (Some("alive".into()), Some(chrono::Utc::now().to_rfc3339())),
        );
        for (name, expiry, expected) in [
            (
                "expired",
                now - 2 * 3600 * 1000,
                crate::claims::ClaimState::Stale,
            ),
            (
                "parked",
                now + 20 * 3600 * 1000,
                crate::claims::ClaimState::Suspect,
            ),
        ] {
            rec.expires_at = Some(expiry);
            let memo = std::cell::RefCell::new(std::collections::HashMap::from([(
                "idle-session".into(),
                crate::claims::SessionLiveness::Live(REGISTRY_SERVED_LIVE),
            )]));
            let roster = std::cell::RefCell::new(None);
            let witness = |rec: &crate::claims::ClaimRecord| {
                session_liveness_answer(rec, &index, &memo, None, true, Some(root.path()), &roster)
            };
            assert!(
                matches!(witness(&rec), crate::claims::SessionLiveness::Unresolved),
                "{name}"
            );
            let (state, _) = crate::claims::classify_with_basis_and_exclusivity(
                &rec,
                Some(now),
                &|_| crate::claims::probe_pid(std::process::id() as i32),
                None,
                Some(&witness),
            );
            assert_eq!(state, expected, "{name}");
            let path = crate::claims::claim_path(&rec.key, None).unwrap();
            crate::claim_store::seed_at_path(&path, &rec);
            let outcome = crate::claims::acquire_with_session_witness(
                &rec.key,
                "peer",
                crate::claims::AcquireOpts {
                    pid: Some(std::process::id()),
                    ..Default::default()
                },
                Some(&witness),
            );
            if name == "parked" {
                assert!(
                    matches!(outcome, crate::claims::AcquireOutcome::HeldByOther { .. }),
                    "{outcome:?}"
                );
            } else {
                assert!(
                    matches!(outcome, crate::claims::AcquireOutcome::Acquired(_)),
                    "{outcome:?}"
                );
            }
        }
    });
}

/// A claim dies with its process only when nothing else runs the session.
#[test]
fn crash_death_refuses_whatever_could_still_be_running() {
    let registry = |live_row: bool| {
        let mine = std::process::id();
        SessionRegistryIndex {
            known: true,
            by_session: live_row
                .then(|| ("s-crash".to_string(), (mine, own_pid_start())))
                .into_iter()
                .collect(),
            by_name: Default::default(),
            by_fno_id: Default::default(),
            served: Default::default(),
            rows: Default::default(),
        }
    };
    let nothing = |_: &str| None;
    let mut rec = witness_rec("target-session:s-crash", "s-crash");
    rec.pid = Some(dead_child_pid() as i32);
    rec.machine_id = Some(crate::claims::machine_id());
    assert!(crash_death(&rec, "s-crash", &registry(false), &nothing));
    assert!(!crash_death(&rec, "s-crash", &registry(true), &nothing));
    let mut unread = registry(false);
    unread.known = false;
    assert!(!crash_death(&rec, "s-crash", &unread, &nothing));
    assert!(!crash_death(&rec, "s-crash", &registry(false), &|_| Some(
        "held".into()
    )));
    // A parked job holds; a finished or unlisted one lets go.
    let listed = |state: &str| {
        let mut job = crate::claude_roster::ClaudeAgentRow::new("436aaa74", Some(state));
        job.session_id = Some("s-crash-parked".into());
        crate::claude_roster::ClaudeAgentsSnapshot::known(vec![job])
    };
    assert!(roster_hold(&listed("blocked"), "s-crash-parked").is_some());
    assert!(roster_hold(&listed("done"), "s-crash-parked").is_none());
    let unread = crate::claude_roster::ClaudeAgentsSnapshot::unknown("timed out");
    assert!(roster_hold(&unread, "s-crash-parked").is_some());
    let mut codex = rec.clone();
    codex.harness = Some("codex".into());
    assert!(!crash_death(&codex, "s-crash", &registry(false), &nothing));
    let mut elsewhere = rec.clone();
    elsewhere.host = "other-host".into();
    elsewhere.machine_id = Some("other-machine".into());
    assert!(!crash_death(
        &elsewhere,
        "s-crash",
        &registry(false),
        &nothing
    ));
    let mut running = rec.clone();
    running.pid = Some(std::process::id() as i32);
    assert!(!crash_death(
        &running,
        "s-crash",
        &registry(false),
        &nothing
    ));
}

/// A dead holder's claim inside its lease is taken only on proof that the
/// session ended: the start path's acquire asks the same witness as `status`.
#[test]
fn acquire_takes_a_dead_holders_claim_only_on_proof() {
    with_registry(serde_json::json!([]), || {
        let _path = crate::path_test_guard();
        let temp = tempfile::TempDir::new().unwrap();
        let bin = temp.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let old_path = std::env::var_os("PATH");
        std::env::set_var("PATH", &bin);
        let take = |holder: &str, pid: u32| {
            let opts = crate::claims::AcquireOpts {
                pid: Some(pid),
                ttl_ms: Some(3_600_000),
                root: Some(temp.path().to_path_buf()),
                events_dir: Some(temp.path().to_path_buf()),
                identity: Some(("5c0f1e2d-dead".into(), "claude".into())),
                ..Default::default()
            };
            crate::claims::acquire("node:x-t", holder, opts)
        };
        let taken = |outcome: crate::claims::AcquireOutcome| {
            matches!(outcome, crate::claims::AcquireOutcome::Acquired(_))
        };
        assert!(taken(take(
            "target-session:5c0f1e2d-dead",
            dead_child_pid()
        )));
        crate::write_exec_stub(&bin, "claude", "#!/bin/sh\nexit 1\n");
        assert!(
            !taken(take("target-session:next", std::process::id())),
            "unread roster"
        );
        crate::write_exec_stub(
            &bin,
            "claude",
            "#!/bin/sh\nprintf '%s' '{\"agents\":[{\"kind\":\"background\",\"short_id\":\"5c0f1e2d\",\"session_id\":\"5c0f1e2d-dead\",\"state\":\"done\"}]}'\n",
        );
        assert!(
            taken(take("target-session:next", std::process::id())),
            "finished job"
        );
        assert!(
            !taken(take("target-session:third", std::process::id())),
            "live holder"
        );
        match old_path {
            Some(value) => std::env::set_var("PATH", value),
            None => std::env::remove_var("PATH"),
        }
    });
}
