use super::*;
use crate::events::EventEmitter;
use std::cell::RefCell;

/// A temp agents home plus its global journal path, the fixture the
/// evidence reader and the receipt emitter share. The session's claims
/// root moves into the temp dir for the test's life. Two live sessions
/// are staged: a codex thread whose registry harness_session_id
/// (`thread-a`) DIVERGES from the watch's manifest session_id
/// (`codex-sess`) - the eligibility lookup must answer through the
/// thread-id identity - and an opencode worker keyed by its own session
/// id, the shape a real target session presents on either harness.
fn staged() -> (AgentsHome, std::path::PathBuf, tempfile::TempDir) {
    let td = tempfile::TempDir::new().unwrap();
    let claims_root = td.path().join("claims-root");
    std::fs::create_dir_all(&claims_root).unwrap();
    std::env::set_var("FNO_CLAIMS_ROOT", &claims_root);
    let home = AgentsHome::at(td.path().join("agents"));
    let _ = home.ensure_root();
    // A codex or opencode pid outlives its session, so a node claim reads
    // live only through the session witness: the env registry's fresh
    // served liveness.
    std::env::set_var(crate::paths::HOME_ENV, home.root());
    let served_at = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let mut codex_entry = crate::state::RegistryEntry::default();
    codex_entry.name = "codex-worker".into();
    codex_entry.harness_session_id = Some("thread-a".into());
    codex_entry.status = crate::AgentStatus::Live;
    codex_entry.liveness = Some("alive".into());
    codex_entry.liveness_measured_at = Some(served_at.clone());
    let mut oc_entry = crate::state::RegistryEntry::default();
    oc_entry.name = "oc-worker".into();
    oc_entry.harness_session_id = Some("oc-sess-a".into());
    oc_entry.status = crate::AgentStatus::Live;
    oc_entry.liveness = Some("alive".into());
    oc_entry.liveness_measured_at = Some(served_at.clone());
    let mut claude_entry = oc_entry.clone();
    claude_entry.name = "claude-worker".into();
    claude_entry.harness_session_id = Some("claude-sess-a".into());
    let mut registry = crate::state::Registry::default();
    registry.entries.push(claude_entry);
    registry.entries.push(codex_entry);
    registry.entries.push(oc_entry);
    crate::registry_store::seed_raw(
        &home.registry_json(),
        serde_json::to_vec(&registry).unwrap(),
    );
    let acquired = crate::claims::acquire(
        "node:x-codexwt",
        "target-session:thread-a",
        crate::claims::AcquireOpts {
            pid: Some(std::process::id()),
            identity: Some(("thread-a".into(), "codex".into())),
            root: None,
            events_dir: Some(td.path().join("claim-events")),
            ..Default::default()
        },
    );
    assert!(matches!(
        acquired,
        crate::claims::AcquireOutcome::Acquired(_)
    ));
    let acquired = crate::claims::acquire(
        "node:x-ocwt",
        "target-session:oc-sess-a",
        crate::claims::AcquireOpts {
            pid: Some(std::process::id()),
            identity: Some(("oc-sess-a".into(), "opencode".into())),
            root: None,
            events_dir: Some(td.path().join("claim-events")),
            ..Default::default()
        },
    );
    assert!(matches!(
        acquired,
        crate::claims::AcquireOutcome::Acquired(_)
    ));
    let acquired = crate::claims::acquire(
        "node:x-clwt",
        "target-session:claude-sess-a",
        crate::claims::AcquireOpts {
            pid: Some(std::process::id()),
            identity: Some(("claude-sess-a".into(), "claude".into())),
            root: None,
            events_dir: Some(td.path().join("claim-events")),
            ..Default::default()
        },
    );
    assert!(matches!(
        acquired,
        crate::claims::AcquireOutcome::Acquired(_)
    ));
    let events = crate::daemon::global_events_path(&home);
    (home, events, td)
}

fn stage_row(events: &std::path::Path, row: serde_json::Value) {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(events)
        .unwrap();
    writeln!(f, "{row}").unwrap();
}

fn watch_row(
    session: &str,
    harness: &str,
    thread: Option<&str>,
    node: &str,
    pr: i64,
    expires_at_ms: i64,
) -> serde_json::Value {
    serde_json::json!({
        "ts": chrono::Utc::now().to_rfc3339(),
        "type": "loop_check_watch_idle",
        "source": "hook",
        "data": {
            "session_id": session,
            "harness": harness,
            "codex_thread_id": thread,
            "cwd": "/repo/wt",
            "node": node,
            "pr": pr,
            "blocker": "ci",
            "expires_at_ms": expires_at_ms
        }
    })
}

/// The wake journal the tests read back: (harness, address, text) per
/// accepted delivery, keyed across passes.
type Journal = RefCell<Vec<(String, String, String)>>;

fn new_journal() -> Journal {
    RefCell::new(Vec::new())
}

/// A ci watch pair + the pass seams: the roster closure that names
/// `thread-a` only when asked, a poll that answers the given verdict,
/// and a deliver closure recording every accepted wake.
fn pass_with(
    home: &AgentsHome,
    events: &std::path::Path,
    settled: bool,
    roster_has_thread: bool,
    deliver_ok: bool,
    journal: &Journal,
) {
    let roster = move || {
        if roster_has_thread {
            Ok(HashSet::from(["thread-a".to_string()]))
        } else {
            Ok(HashSet::new())
        }
    };
    let poll = move |_cwd: &str, _pr: u64| {
        Ok(PollAnswer {
            settled,
            verdict: if settled {
                "green".into()
            } else {
                "pending".into()
            },
        })
    };
    let deliver = move |watch: &SettleWatch, text: &str| {
        let addr = watch
            .codex_thread_id
            .clone()
            .unwrap_or_else(|| watch.watch.session_id.clone());
        if deliver_ok {
            let (via, delivered) = if watch.harness == "codex" {
                ("codex_daemon", true)
            } else {
                ("mail", true)
            };
            journal
                .borrow_mut()
                .push((watch.harness.clone(), addr, text.to_string()));
            Ok((via, delivered))
        } else {
            Err("lane down".into())
        }
    };
    run_pass_with(
        home,
        &roster,
        &poll,
        &deliver,
        &EventEmitter::new(events.to_path_buf(), "daemon"),
    )
    .unwrap();
}

fn woken(journal: &Journal, harness: &str) -> Vec<(String, String)> {
    journal
        .borrow()
        .iter()
        .filter(|(h, _, _)| h == harness)
        .map(|(_, a, t)| (a.clone(), t.clone()))
        .collect()
}

#[test]
fn settled_watch_wakes_once_through_the_owning_lane_then_dedupes() {
    // AC4-HP + the receipt dedupe, both lanes: first pass wakes the
    // codex thread through turn/start AND the opencode worker through
    // its mail lane; the receipts suppress the second pass. AC4-FR: a
    // failed delivery leaves no receipt, so the next pass retries.
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let (home, events, _td) = staged();
    let expires = millis_now() + 600_000;
    stage_row(
        &events,
        watch_row(
            "codex-sess",
            "codex",
            Some("thread-a"),
            "x-codexwt",
            42,
            expires,
        ),
    );
    stage_row(
        &events,
        watch_row("oc-sess-a", "opencode", None, "x-ocwt", 43, expires),
    );
    stage_row(
        &events,
        watch_row("claude-sess-a", "claude", None, "x-clwt", 44, expires),
    );
    let journal = new_journal();
    pass_with(&home, &events, true, true, true, &journal);
    assert!(
        woken(&journal, "claude").is_empty(),
        "a claude session runs its own watcher, so the daemon never polls for it"
    );
    let codex = woken(&journal, "codex");
    assert_eq!(codex.len(), 1, "one codex inject on settle: {codex:?}");
    assert_eq!(codex[0].0, "thread-a");
    assert!(codex[0].1.contains("PR #42"), "{:?}", codex[0].1);
    let oc = woken(&journal, "opencode");
    assert_eq!(oc.len(), 1, "one mail wake on settle: {oc:?}");
    assert_eq!(
        oc[0].0, "oc-sess-a",
        "the mail lane addresses the session id"
    );
    assert!(oc[0].1.contains("PR #43"), "{:?}", oc[0].1);
    // The emitter wrote the receipts to the same journal; the second
    // pass must not wake again.
    pass_with(&home, &events, true, true, true, &journal);
    assert_eq!(
        woken(&journal, "codex").len(),
        1,
        "receipt dedupes the wake"
    );
    assert_eq!(
        woken(&journal, "opencode").len(),
        1,
        "receipt dedupes the wake"
    );
    // AC4-FR: a failed delivery leaves no receipt, so the next pass
    // retries (fresh rows, new watch episodes).
    stage_row(
        &events,
        watch_row(
            "codex-sess",
            "codex",
            Some("thread-a"),
            "x-codexwt",
            42,
            millis_now() + 600_000,
        ),
    );
    let journal2 = new_journal();
    pass_with(&home, &events, true, true, false, &journal2);
    assert_eq!(
        woken(&journal2, "codex").len(),
        0,
        "failed lane stayed silent"
    );
    pass_with(&home, &events, true, true, true, &journal2);
    assert_eq!(woken(&journal2, "codex").len(), 1, "the retry ran");
    pass_with(&home, &events, true, true, true, &journal2);
    assert_eq!(woken(&journal2, "codex").len(), 1, "receipt then dedupes");
}

#[test]
fn roster_gates_codex_watches_only() {
    // Roster exit is definitive - for codex alone: the drop receipt
    // marks delivered=false and names the thread, so the expiry arm
    // never re-wakes it, while the same empty roster never drops (or
    // blocks) an opencode watch, whose lane has no roster and wakes
    // through mail. The receipts are read back through the store, the
    // same path the evidence reader (and so the dedupe) uses.
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let (home, events, _td) = staged();
    let expires = millis_now() + 600_000;
    stage_row(
        &events,
        watch_row(
            "codex-sess",
            "codex",
            Some("thread-a"),
            "x-codexwt",
            42,
            expires,
        ),
    );
    stage_row(
        &events,
        watch_row("oc-sess-a", "opencode", None, "x-ocwt", 43, expires),
    );
    let journal = new_journal();
    pass_with(&home, &events, true, false, true, &journal);
    assert!(
        woken(&journal, "codex").is_empty(),
        "no wake on a dead thread"
    );
    assert_eq!(
        woken(&journal, "opencode").len(),
        1,
        "an empty codex roster never gates another harness"
    );
    let rows = crate::event_store::query_events(
        &events,
        &crate::event_store::EventQuery::of_types(&[watch_expiry::WAKE_EVENT]),
    )
    .unwrap();
    assert_eq!(
        rows.len(),
        2,
        "one drop receipt + one mail receipt: {:?}",
        rows.len()
    );
    let drops: Vec<serde_json::Value> = rows
        .iter()
        .filter_map(|row| {
            let data: serde_json::Value = serde_json::from_str(row.line.as_str()).unwrap();
            (data["data"]["delivered"] == false).then_some(data)
        })
        .collect();
    assert_eq!(drops.len(), 1, "exactly one drop receipt: {drops:?}");
    let data = &drops[0];
    assert_eq!(data["data"]["via"], "codex_daemon");
    assert!(
        data["data"]["reason"]
            .as_str()
            .unwrap()
            .contains("left the loaded roster"),
        "{data}"
    );
}

#[test]
fn a_running_check_spares_the_ci_read_until_it_finishes() {
    let unsettled = Unsettled::default();
    let reads = std::cell::Cell::new(0);
    let poll = |running: Option<bool>, settled: bool| {
        let read = || {
            reads.set(reads.get() + 1);
            Some(crate::pr_status::cache::CiRead {
                head: "abc".to_string(),
                verdict: String::from(if settled { "green" } else { "pending" }),
                settled,
            })
        };
        let running = |head: &str| {
            assert_eq!(head, "abc");
            running
        };
        let answer = poll_ci(&unsettled, "o/r", 42, running, read).unwrap();
        (answer.settled, reads.get())
    };
    assert_eq!(poll(None, false), (false, 1), "the first poll reads CI");
    assert_eq!(poll(Some(true), true), (false, 1), "a check still runs");
    assert_eq!(poll(None, false), (false, 2), "no answer proves nothing");
    assert_eq!(poll(Some(false), true), (true, 3), "the checks finished");
    let old = Instant::now().checked_sub(CI_READ_MAX).unwrap();
    unsettled
        .lock()
        .unwrap()
        .insert(("o/r".to_string(), 42), ("abc".to_string(), old));
    assert_eq!(poll(Some(true), true), (true, 4), "an old answer expires");
}
