fn no_agents() -> crate::claude_roster::ClaudeAgentsSnapshot {
    crate::claude_roster::ClaudeAgentsSnapshot::unknown("test: no snapshot staged")
}

/// The roster-seam stub every retire-arm test passes: the arm wiring is
/// under test, never the sweep body, and no unit test shells out to the
/// live claude roster.
fn noop_roster_sweep(
    _home: &AgentsHome,
    _cwd: &Path,
    _grace_secs: i64,
    _scope: crate::agents_config::RosterScope,
) -> crate::roster_reap::RosterReapSummary {
    crate::roster_reap::RosterReapSummary::default()
}

/// Same stub for the team seam: the arm wiring is under test, never
/// the dead-team sweep body.
fn noop_team_sweep(_home: &AgentsHome, _cwd: &Path) -> crate::team_reap::TeamReap {
    crate::team_reap::TeamReap::default()
}

use super::*;

// --- the retirement sweep arm ---

fn retirement_sweep_tmp_home(tag: &str) -> (std::path::PathBuf, AgentsHome) {
    let dir = std::env::temp_dir().join(format!(
        "fno-retire-arm-{}-{}-{tag}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let home = AgentsHome::at(&dir);
    home.ensure_root().unwrap();
    crate::paths::pin_test_claims_root(&dir.join("claims-root"));
    // The retire arm reads the boot-revival receipt before it may sweep;
    // a fixture with no receipt holds every pass. Stamp one finished so
    // these tests exercise the arm itself.
    crate::boot_revival::write_receipt(
        &home.root().join("boot-revival.json"),
        crate::boot_revival::boot_time().unwrap_or(0),
        &[],
        true,
    );
    (dir, home)
}

fn count_retire_rows(path: &std::path::Path) -> usize {
    // Committed rows, not journal bytes: the store cutover stopped journal
    // appends, so emitted ticks live only in the store beside the journal.
    let _ = crate::event_store::import_all(path);
    crate::event_store::query_events(
        path,
        &crate::event_store::EventQuery {
            types: vec!["control_plane_tick".to_string()],
            ..Default::default()
        },
    )
    .unwrap_or_default()
    .iter()
    .filter(|r| {
        serde_json::from_str::<serde_json::Value>(&r.line)
            .ok()
            .and_then(|row| {
                row.get("data")
                    .and_then(|d| d.get("arm"))
                    .and_then(serde_json::Value::as_str)
                    .map(|arm| arm == "retire")
            })
            .unwrap_or(false)
    })
    .count()
}

fn wait_for_retire_row(path: &std::path::Path) -> usize {
    wait_for_retire_row_within(path, 5)
}

/// Polls the committed journal for one event kind, a 10s bound.
fn wait_for_event(path: &std::path::Path, kind: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let found = crate::events::committed_journal_text(path)
            .lines()
            .any(|l| l.contains(&format!("\"type\":\"{kind}\"")));
        if found {
            return true;
        }
        assert!(
            Instant::now() < deadline,
            "{kind} never landed in {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The longer bound for registries whose rows the age seam must probe
/// through a real subprocess: an adopted claude row in a sandbox has no
/// transcript store, so the probe runs out its whole timeout before the
/// sweep classifies and the tick lands.
fn wait_for_retire_row_within(path: &std::path::Path, secs: u64) -> usize {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        let n = count_retire_rows(path);
        if n >= 1 {
            return n;
        }
        assert!(
            Instant::now() < deadline,
            "retire tick row never landed in {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn retirement_sweep_guard_admits_one_run_per_window() {
    let (dir, home) = retirement_sweep_tmp_home("one-run");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    rt.block_on(async {
        let in_flight = Arc::new(AtomicBool::new(false));
        let cell: Arc<RetireIntervalCell> = Arc::new(Mutex::new(None));
        // Backdate the stamp: a fresh stamp means the guard correctly
        // waits out the window, so the test starts due like the daemon
        // is one interval after boot.
        let mut last = Instant::now() - Duration::from_secs(301);
        let grace_cwd = dir.clone();
        // The interval is passed straight through (no resolution), so
        // this test is independent of machine config.
        crate::gc::maybe_retirement_sweep(
            &mut last,
            &in_flight,
            &cell,
            home.clone(),
            grace_cwd.clone(),
            home.events_jsonl(),
            Duration::from_secs(300),
            crate::boot_revival::hold_reason,
            || crate::reap_render::MuxSweep::Skipped,
            noop_roster_sweep,
            noop_team_sweep,
        );
        // A second tick inside the window is refused by the elapsed
        // check: no second run can start until the window closes.
        crate::gc::maybe_retirement_sweep(
            &mut last,
            &in_flight,
            &cell,
            home.clone(),
            grace_cwd,
            home.events_jsonl(),
            Duration::from_secs(300),
            crate::boot_revival::hold_reason,
            || crate::reap_render::MuxSweep::Skipped,
            noop_roster_sweep,
            noop_team_sweep,
        );
        let rows = wait_for_retire_row(&home.events_jsonl());
        assert_eq!(rows, 1, "two ticks in one window must yield one sweep");
        // Give a still-running first sweep a moment, then confirm no
        // second row appeared behind it.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            count_retire_rows(&home.events_jsonl()),
            1,
            "no second run may land inside one guard window"
        );
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// The synthetic boot the injected hold gate pins, 60s old at eval
/// time, whatever the runner host's own uptime.
const HOLD_GATE_BOOT: u64 = 1_790_338_000;

/// The gate the revival-gate test passes: the same hold read on a
/// pinned boot and now, so the hold legs run even on a runner host up
/// past the ceiling.
fn injected_hold_gate(home: &AgentsHome) -> Option<String> {
    crate::boot_revival::hold_reason_at(home, HOLD_GATE_BOOT, HOLD_GATE_BOOT + 60)
}

/// The gate: while this boot's revival pass has not finished, the retire
/// arm emits the hold event and runs nothing; once the receipt reads
/// done, the next pass runs its sweeps.
#[test]
fn the_retire_arm_holds_its_sweeps_until_this_boots_revival_finished() {
    let (dir, home) = retirement_sweep_tmp_home("revival-gate");
    // This test owns the gate's own legs: clear the helper's finished
    // receipt so the first pass reads the no-receipt hold.
    std::fs::remove_file(home.root().join("boot-revival.json")).ok();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    rt.block_on(async {
        let in_flight = Arc::new(AtomicBool::new(false));
        let cell: Arc<RetireIntervalCell> = Arc::new(Mutex::new(None));
        let mut last = Instant::now() - Duration::from_secs(301);
        // No receipt: the pass holds, names the reason, runs no sweep.
        crate::gc::maybe_retirement_sweep(
            &mut last,
            &in_flight,
            &cell,
            home.clone(),
            dir.clone(),
            home.events_jsonl(),
            Duration::from_secs(300),
            injected_hold_gate,
            || crate::reap_render::MuxSweep::Skipped,
            noop_roster_sweep,
            noop_team_sweep,
        );
        let held = wait_for_event(&home.events_jsonl(), "retire_held_for_boot_revival");
        assert!(held, "the held pass must name itself");
        assert_eq!(
            count_retire_rows(&home.events_jsonl()),
            0,
            "a held pass lands no retire tick"
        );
        // The first pass stamped the guard window, and its body may
        // still hold the in-flight gate while the listing read fails
        // over. Wait for the drop and backdate, or the proceed pass is
        // refused before its body ever runs.
        let free = Instant::now() + Duration::from_secs(30);
        while in_flight.load(std::sync::atomic::Ordering::SeqCst) {
            assert!(
                Instant::now() < free,
                "the held pass never released the in-flight gate"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        // The body's return only proves the pass planned and spawned;
        // its batch thread stamps the unfinished receipt on its way out.
        // Await that thread too, then write the done receipt: a stamp
        // that lands after this write would hold the next tick forever.
        let batch_free = Instant::now() + Duration::from_secs(10);
        while crate::boot_revival::batch_running_for_tests() {
            assert!(
                Instant::now() < batch_free,
                "the held pass's batch thread never finished"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        // The pass done: the next tick runs the sweeps.
        crate::boot_revival::write_receipt(
            &home.root().join("boot-revival.json"),
            HOLD_GATE_BOOT,
            &[],
            true,
        );
        last = Instant::now() - Duration::from_secs(301);
        crate::gc::maybe_retirement_sweep(
            &mut last,
            &in_flight,
            &cell,
            home.clone(),
            dir.clone(),
            home.events_jsonl(),
            Duration::from_secs(300),
            injected_hold_gate,
            || crate::reap_render::MuxSweep::Skipped,
            noop_roster_sweep,
            noop_team_sweep,
        );
        // The proceed leg runs the real probes; on a runner with no
        // claude they run out their whole timeout before the tick lands.
        wait_for_retire_row_within(&home.events_jsonl(), 30);
        assert_eq!(count_retire_rows(&home.events_jsonl()), 1);
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// One retirement pass against a temp home, through the real spawn
/// path, returning the tick row it landed. The tab and roster sweeps
/// arrive as seams, so no test reaches the shared mux or the live
/// claude roster.
fn run_retire_pass_and_read_tick(
    dir: &std::path::Path,
    home: &AgentsHome,
    tab_sweep: impl FnOnce() -> crate::reap_render::MuxSweep + Send + 'static,
    roster_sweep: fn(
        &AgentsHome,
        &std::path::Path,
        i64,
        crate::agents_config::RosterScope,
    ) -> crate::roster_reap::RosterReapSummary,
) -> serde_json::Value {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    rt.block_on(async {
        let in_flight = Arc::new(AtomicBool::new(false));
        let cell: Arc<RetireIntervalCell> = Arc::new(Mutex::new(None));
        let mut last = Instant::now() - Duration::from_secs(301);
        crate::gc::maybe_retirement_sweep(
            &mut last,
            &in_flight,
            &cell,
            home.clone(),
            dir.to_path_buf(),
            home.events_jsonl(),
            Duration::from_secs(300),
            crate::boot_revival::hold_reason,
            tab_sweep,
            roster_sweep,
            noop_team_sweep,
        );
        // The production seams probe staged rows through real
        // subprocesses; in a sandbox without a transcript store those
        // probes run out their whole timeout before the tick lands.
        wait_for_retire_row_within(&home.events_jsonl(), 30);
        crate::events::committed_journal_text(&home.events_jsonl())
            .lines()
            .filter(|l| {
                l.contains("\"type\":\"control_plane_tick\"") && l.contains("\"arm\":\"retire\"")
            })
            .last()
            .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
            .expect("row read back")
    })
}

#[test]
fn retire_tick_names_the_tabs_the_sweep_closed() {
    // AC5-HP: the tab sweep rides the retire pass and the tick's detail
    // carries its receipt; the default argv carries no used-shells flag.
    let (dir, home) = retirement_sweep_tmp_home("mux-ran");
    let row = run_retire_pass_and_read_tick(
        &dir,
        &home,
        || crate::reap_render::MuxSweep::Ran {
            receipt: crate::reap_render::PruneReceipt {
                closed: 2,
                would_close: 0,
                close_named: vec!["target-x-1-a".to_string(), "target-x-1-b".to_string()],
                sessions_unreachable: Vec::new(),
                notice: None,
            },
        },
        noop_roster_sweep,
    );
    assert_eq!(row["data"]["acted"], 0);
    assert_eq!(row["data"]["skip_reason"], "no_rows");
    assert!(
        row["data"]["detail"]
            .as_str()
            .unwrap()
            .contains("mux=ran closed=2"),
        "the tick must name the tab sweep's receipt: {:?}",
        row["data"]["detail"]
    );
    assert_eq!(
        mux_prune_args(false, false),
        vec!["mux", "workspace", "prune", "--tabs-only", "--json"]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mux_tab_sweep_never_answers_a_finished_prune_from_cache() {
    // The 2026-10-02 overlap guard: the sweep rides the single-flight
    // latch with flight ttl ZERO. A finished prune's record must never
    // answer a later call (that would report a sweep that did not run),
    // so two back-to-back calls with a counting stub spawn twice and
    // both parse. Takes the crate-wide env lock (FNO_BIN mutation).
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let (dir, _home) = retirement_sweep_tmp_home("mux-no-cache");
    let count = dir.join("invocations");
    let receipt = dir.join("receipt.json");
    std::fs::write(
            &receipt,
            r#"{"tabs_closed": 1, "tabs_would_close": 0, "tabs_close_named": ["p1"], "sessions_unreachable": []}"#,
        )
        .unwrap();
    let stub = crate::write_exec_stub(
        &dir,
        "fno-stub.sh",
        &format!(
            "#!/bin/sh\necho x >> {}\ncat {}\n",
            count.display(),
            receipt.display()
        ),
    );
    let prior = std::env::var_os("FNO_BIN");
    std::env::set_var("FNO_BIN", &stub);
    let cwd = dir.clone();
    let first = crate::gc::mux_tab_sweep(None, &cwd, false, false);
    let second = crate::gc::mux_tab_sweep(None, &cwd, false, false);
    match prior {
        Some(v) => std::env::set_var("FNO_BIN", v),
        None => std::env::remove_var("FNO_BIN"),
    }
    let spawns = std::fs::read_to_string(&count).unwrap().lines().count();
    assert_eq!(
        spawns, 2,
        "flight ttl ZERO must never answer a finished prune from cache"
    );
    match (&first, &second) {
        (
            crate::reap_render::MuxSweep::Ran { receipt: r1 },
            crate::reap_render::MuxSweep::Ran { receipt: r2 },
        ) => {
            assert_eq!(r1.closed, 1);
            assert_eq!(r2.closed, 1);
        }
        other => panic!("both sweeps must parse as Ran: {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn manual_reap_command_argv_includes_used_shells() {
    // AC5-CLI: the manual command opts in to closing a human's spent
    // shells; the daemon default never does.
    assert_eq!(
        mux_prune_args(false, true),
        vec![
            "mux",
            "workspace",
            "prune",
            "--tabs-only",
            "--include-used-shells",
            "--json"
        ]
    );
    assert_eq!(
        mux_prune_args(true, true),
        vec![
            "mux",
            "workspace",
            "prune",
            "--tabs-only",
            "--include-used-shells",
            "--json",
            "--dry-run"
        ]
    );
}

/// AC5-HP: a tick whose sweep held rows writes ONE
/// `retire_holds` journal row naming each held id, beside the tick row.
#[test]
fn a_tick_with_held_rows_writes_one_retire_holds_event() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let dir = tempfile::tempdir().unwrap();
    // The agents home sits UNDER dir so the production graph read
    // (home.root().parent()/graph.json) answers dir/graph.json.
    let home = AgentsHome::at(dir.path().join("agents"));
    home.ensure_root().unwrap();
    crate::paths::pin_test_claims_root(dir.path());
    // The retire arm reads the boot-revival receipt before it may sweep;
    // stamp one finished so this tick exercises the held-rows event.
    crate::boot_revival::write_receipt(
        &home.root().join("boot-revival.json"),
        crate::boot_revival::boot_time().unwrap_or(0),
        &[],
        true,
    );
    crate::graph_store::seed_rows(
        &dir.path().join("graph.json"),
        &[serde_json::json!({
            "id": "x-h1",
            "status": "idea",
            "project": "p",
            "sessions": [{
                "phase": "blueprint",
                "harness": "codex",
                "session_id": "s-h1",
                "started_at": "2026-09-01T00:00:00Z",
            }],
        })],
    )
    .unwrap();
    crate::state::update_registry(&home.registry_json(), |r| {
        let mut e = crate::state::RegistryEntry::default();
        e.name = "bp-x-h1-a".into();
        e.short_id = "bp-x-h1-a".into();
        e.origin = Some("spawn".into());
        e.harness = Some("codex".into());
        e.harness_session_id = Some("s-h1".into());
        // The age probe reads no transcript for this fixture, and the
        // file on disk was just written, so the planner holds as probe
        // unread.
        let transcript = dir.path().join("s-h1.jsonl");
        std::fs::write(&transcript, "{}\n").unwrap();
        e.transcript_path = Some(transcript.to_string_lossy().into_owned());
        e.created_at = (chrono::Utc::now() - chrono::Duration::seconds(1800))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        e.status = crate::AgentStatus::Exited;
        r.entries.push(e);
    })
    .unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    rt.block_on(async {
        let in_flight = Arc::new(AtomicBool::new(false));
        let cell: Arc<RetireIntervalCell> = Arc::new(Mutex::new(None));
        let mut last = Instant::now() - Duration::from_secs(301);
        crate::gc::maybe_retirement_sweep(
            &mut last,
            &in_flight,
            &cell,
            home.clone(),
            dir.path().to_path_buf(),
            home.events_jsonl(),
            Duration::from_secs(300),
            crate::boot_revival::hold_reason,
            || crate::reap_render::MuxSweep::Skipped,
            noop_roster_sweep,
            noop_team_sweep,
        );
        // The production age probe pays a real subprocess on this
        // fixture (two probes, seconds apiece under load), so the tick
        // can land long past the 5 s deadline the empty-home tests use.
        wait_for_line(&home.events_jsonl(), "\"arm\":\"retire\"", 90);
        wait_for_line(&home.events_jsonl(), "\"type\":\"retire_holds\"", 90);
    });
    let holds_row = crate::events::committed_journal_text(&home.events_jsonl())
        .lines()
        .find(|l| l.contains("\"type\":\"retire_holds\""))
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .expect("one retire_holds row for the held planner");
    let holds = holds_row["data"]["holds"].as_array().expect("holds list");
    assert_eq!(holds.len(), 1, "{holds_row}");
    assert_eq!(holds[0]["id"], "bp-x-h1-a");
    assert_eq!(holds[0]["reason"], "probe unread");
    assert_eq!(holds_row["data"]["scheduler"], "daemon");
    let _ = std::fs::remove_dir_all(dir.path());
}

/// Poll for a journal line until `secs` elapse (the retire_holds row is
/// appended right after the tick row; the append is a plain write).
fn wait_for_line(path: &std::path::Path, needle: &str, secs: u64) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        if crate::events::committed_journal_text(path).contains(needle) {
            return;
        }
        if Instant::now() >= deadline {
            panic!("line never landed in {path:?}: {needle}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn state_reap_event_reports_counts() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let root = tempfile::tempdir().unwrap();
    let prior_claims = std::env::var_os("FNO_CLAIMS_ROOT");
    let prior_home = std::env::var_os("HOME");
    let prior_pr_cache = std::env::var_os("FNO_PR_STATUS_CACHE_DIR");
    std::env::set_var("FNO_CLAIMS_ROOT", root.path());
    std::env::set_var("HOME", root.path());
    std::env::set_var(
        "FNO_PR_STATUS_CACHE_DIR",
        root.path().join(".fno/cache/pr-status"),
    );
    let home = AgentsHome::at(root.path().join("agents"));
    home.ensure_root().unwrap();
    let cwd = root.path().join("repo");
    std::fs::create_dir_all(cwd.join(".fno")).unwrap();
    std::fs::write(
        cwd.join(".fno/config.toml"),
        "[agents.state_reap]\n\
             enabled = true\n\
             locks_retain_days = 1\n\
             expired_claims_retain_days = 1\n\
             pr_status_cache_retain_days = 1\n",
    )
    .unwrap();
    let claim = root.path().join(".fno/claims/.expired/old-claim");
    std::fs::create_dir_all(claim.parent().unwrap()).unwrap();
    std::fs::write(&claim, b"claim").unwrap();
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 86_400);
    std::fs::File::options()
        .write(true)
        .open(&claim)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(old))
        .unwrap();

    let emitter = EventEmitter::new(home.events_jsonl(), "test");
    let summary = state_file_sweep(&home, &emitter, &cwd);

    assert_eq!(summary.expired_claims.deleted, 1);
    assert!(!claim.exists());
    let quiet = state_file_sweep(&home, &emitter, &cwd);
    assert_eq!(quiet.totals.scanned, 0);
    let lines: Vec<serde_json::Value> = crate::events::committed_journal_text(&home.events_jsonl())
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "each periodic pass must emit one event");
    let event = &lines[0];
    assert_eq!(event["type"], "state_reap");
    assert_ne!(event["type"], "event_payload_too_large");
    assert_eq!(event["source"], "test");
    let data = &event["data"];
    assert_eq!(
        data["fields"],
        serde_json::json!(["deleted", "would_delete", "kept", "bytes", "oldest_age_s"])
    );
    for family in [
        "expired_claims",
        "plan_locks",
        "agent_locks",
        "pr_status_cache",
    ] {
        assert_eq!(
            data["families"][family].as_array().map(Vec::len),
            Some(5),
            "missing compact {family} tuple: {data}"
        );
    }
    assert_eq!(data["families"]["expired_claims"][0], 1);
    assert_eq!(data["families"]["expired_claims"][1], 0);
    assert_eq!(data["families"]["expired_claims"][2], 0);
    assert_eq!(data["families"]["expired_claims"][3], 5);
    assert!(data["families"]["expired_claims"][4].is_number());
    assert_eq!(data["totals"][0], 1);
    assert_eq!(data["totals"][1], 0);
    assert_eq!(data["totals"][2], 0);
    assert_eq!(data["totals"][3], 5);
    assert!(data["totals"][4].is_number());
    assert!(data["skip_reason"].is_null());
    assert_eq!(lines[1]["type"], "state_reap");
    assert_eq!(
        lines[1]["data"]["totals"],
        serde_json::json!([0, 0, 0, 0, null])
    );
    assert!(lines[1]["data"]["skip_reason"].is_null());

    let mut live = gc_sweep::StateFilesReapSummary::default();
    live.expired_claims.deleted = 6_594;
    live.expired_claims.would_delete = 2_393;
    live.expired_claims.kept = vec![
        gc_sweep::StateReapKept {
            path: String::new(),
            reason: String::new(),
        };
        27
    ];
    live.expired_claims.bytes = 9_880_000;
    live.expired_claims.oldest_age_s = Some(8_631_360);
    live.plan_locks.deleted = 2_393;
    live.agent_locks.deleted = 4_344;
    live.pr_status_cache.deleted = 123;
    live.totals.deleted = 13_454;
    live.totals.would_delete = 2_393;
    live.totals.kept = 27;
    live.totals.bytes = 9_880_000;
    live.totals.oldest_age_s = Some(8_631_360);
    let payload = state_reap_event_payload(&live);
    let payload_len = serde_json::to_vec(&payload).unwrap().len();
    assert!(
        payload_len <= crate::events_limits::max_data_bytes(),
        "live-sized state_reap payload is {payload_len}B: {payload}"
    );
    match prior_claims {
        Some(value) => std::env::set_var("FNO_CLAIMS_ROOT", value),
        None => std::env::remove_var("FNO_CLAIMS_ROOT"),
    }
    match prior_home {
        Some(value) => std::env::set_var("HOME", value),
        None => std::env::remove_var("HOME"),
    }
    match prior_pr_cache {
        Some(value) => std::env::set_var("FNO_PR_STATUS_CACHE_DIR", value),
        None => std::env::remove_var("FNO_PR_STATUS_CACHE_DIR"),
    }
}

// --- the orphan process sweep ---

fn orphan(args: &str, ppid: u32, age_secs: u64) -> ProcRow {
    ProcRow {
        pid: 4242,
        ppid,
        age_secs,
        args: args.to_string(),
    }
}

/// The argv clause matches a TOKEN, not a substring: stdio MCP servers by
/// the `serve --mcp` pair or the codegraph `--liftoff-only` launcher flag
/// paired with a codegraph path token. A flag that merely contains a
/// marker string is not the family, and killing on it would end
/// somebody's foreground command.
#[test]
fn the_argv_clause_matches_its_families_by_token() {
    assert!(!is_reapable_orphan(
        &orphan("/usr/bin/grep --include=serve-notes .", 1, 86_400),
        Duration::from_secs(5400),
        &[]
    ));
    assert!(!is_reapable_orphan(
        &orphan("/usr/bin/vim notes.txt", 1, 86_400),
        Duration::from_secs(5400),
        &[]
    ));
    // An orphaned stdio MCP server (the 2026-10-02 pile-up left 24 of
    // these on init at 5.6 GB) reads as reapable under the same clauses.
    assert!(is_reapable_orphan(
        &orphan("node /x/npm-shim.js serve --mcp", 1, 86_400),
        Duration::from_secs(5400),
        &[]
    ));
    assert!(is_reapable_orphan(
        &orphan(
            "node --liftoff-only /x/lib/dist/bin/codegraph.js init -y",
            1,
            86_400
        ),
        Duration::from_secs(5400),
        &[]
    ));
    // Token-exact: `--mcp-config` and a bare `--mcp` without the `serve`
    // pair name nothing this gate may end, and `--liftoff-only` without a
    // codegraph path is generic V8, somebody else's daemonized node.
    assert!(!names_stdio_mcp_server("claude --mcp-config '{}' -p ok"));
    assert!(!names_stdio_mcp_server("node server.js --mcp"));
    assert!(!names_stdio_mcp_server(
        "node --liftoff-only /x/wasm-test/run.js"
    ));
    // An MCP child of a live spare is MEASURED, never reaped: it may be
    // the server the spare's next adopted session uses.
    let table = vec![
        ProcRow {
            pid: 100,
            ppid: 1,
            age_secs: 86_400,
            args: "claude bg-spare --bg-spare /tmp/cc-daemon-501/ab/spare/s.claim.sock".into(),
        },
        orphan("node /x/npm-shim.js serve --mcp", 100, 3_600),
    ];
    assert!(!is_reapable_orphan(
        &table[1],
        Duration::from_secs(5400),
        &[]
    ));
    assert_eq!(count_mcp_children_of_spares(&table), 1);
}

/// An unreadable registry is not evidence that no worker is live. Reading
/// it that way would turn one bad file into a fleet-wide kill.
#[test]
fn an_unreadable_registry_reaps_nothing_and_says_so() {
    let dir = std::env::temp_dir().join(format!("fno-orphan-skip-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("events.jsonl");
    let _ = std::fs::remove_file(&path);
    let emitter = EventEmitter::new(path.clone(), "daemon");
    // A threshold of zero would reap every orphan on the machine; None must
    // hold it back anyway.
    let reaped = orphan_sweep(&emitter, Duration::from_secs(0), None);
    assert_eq!(reaped, 0);
    // orphan_reap_sweep is ephemeral-class: the store keeps the row in the
    // same journal with retention_class ephemeral; the sibling is never
    // created.
    let rows = crate::event_store::query_events(&path, &crate::event_store::EventQuery::default())
        .unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].retention_class, "ephemeral");
    assert!(
        rows[0].line.contains("\"skipped\":true"),
        "{}",
        rows[0].line
    );
    assert!(
        rows[0].line.contains("\"candidates\":0"),
        "{}",
        rows[0].line
    );
    assert!(!PathBuf::from(format!(
        "{}{}",
        path.display(),
        crate::event_store::EPHEMERAL_SUFFIX
    ))
    .exists());
}

const GRACE: i64 = 900;

/// A spawn-origin skill session whose work is done and whose transcript
/// has been quiet past the one idle hour: the AC3-HP base case.
fn retiring() -> GcRow {
    GcRow {
        origin: Some("spawn".into()),
        teamed: false,
        work: WorkState::AllDone {
            nodes: vec!["N1".into()],
        },
        transcript_age_s: Some(SPAWN_IDLE_RETIRE_SECS + 1),
        report_age_s: None,
        owns_worktree: true,
        worktree_clean: Some(true),
        branch_merged: Some(true),
        planner: false,
        fno_skill: Some(true),
        tail_done: false,
        live_claim: None,
        open_pr: None,
        peer_drives_pr: false,
        eval_finished: false,
        exited_age_s: None,
    }
}

/// A session the user started by hand that ran `/fno:target`.
fn hand_started() -> GcRow {
    GcRow {
        origin: None,
        work: WorkState::Open {
            node: "N1".into(),
            status: "in_progress".into(),
        },
        ..retiring()
    }
}

#[test]
fn removal_is_the_default_and_each_window_is_its_own() {
    // Open work, an operator origin, no node: none of them keeps a row.
    for row in [
        retiring(),
        GcRow {
            origin: Some("operator".into()),
            transcript_age_s: Some(SKILL_IDLE_RETIRE_SECS + 1),
            ..hand_started()
        },
        GcRow {
            work: WorkState::NoProvenance,
            ..retiring()
        },
    ] {
        assert_eq!(gc_decide(&row, GRACE), (GcAction::Retire, None), "{row:?}");
    }
    // Law d-defa43c7: a hand-started skill session waits one idle day.
    let day = SKILL_IDLE_RETIRE_SECS;
    let inside = GcRow {
        transcript_age_s: Some(day),
        ..hand_started()
    };
    assert_eq!(
        gc_decide(&inside, GRACE),
        (GcAction::Keep, Some(KeepReason::Active { age_s: day }))
    );
    // A promise tail waits only the grace; a planner 20 minutes.
    let promised = GcRow {
        tail_done: true,
        transcript_age_s: Some(GRACE + 1),
        ..hand_started()
    };
    assert_eq!(gc_decide(&promised, GRACE), (GcAction::Retire, None));
    let planner = GcRow {
        planner: true,
        transcript_age_s: Some(PLANNING_IDLE_RETIRE_SECS + 1),
        ..retiring()
    };
    assert_eq!(gc_decide(&planner, GRACE), (GcAction::Retire, None));
    // A planning session the user started by hand keeps its day.
    let hand_planner = GcRow {
        origin: None,
        ..planner
    };
    assert_eq!(gc_decide(&hand_planner, GRACE).0, GcAction::Keep);
    // Law d-b01ffede: a done node caps any origin's window at 30 minutes.
    let hand_done = GcRow {
        origin: None,
        transcript_age_s: Some(DONE_NODE_IDLE_RETIRE_SECS + 1),
        ..retiring()
    };
    assert_eq!(gc_decide(&hand_done, GRACE), (GcAction::Retire, None));
    // A row with no transcript ages on the report clock for a day.
    let failed_start = GcRow {
        fno_skill: None,
        transcript_age_s: None,
        report_age_s: Some(day + 1),
        ..hand_started()
    };
    assert_eq!(gc_decide(&failed_start, GRACE), (GcAction::Retire, None));
    let unclocked = GcRow {
        report_age_s: None,
        ..failed_start
    };
    assert_eq!(
        gc_decide(&unclocked, GRACE),
        (GcAction::Keep, Some(KeepReason::NoClock))
    );
}

#[test]
fn a_row_keeps_only_on_a_positive_fact() {
    let old = GcRow {
        transcript_age_s: Some(30 * SKILL_IDLE_RETIRE_SECS),
        ..retiring()
    };
    let claim = "node:N1 (holder s-1)".to_string();
    let keeps = [
        (
            GcRow {
                teamed: true,
                ..old.clone()
            },
            KeepReason::Teamed,
        ),
        (
            GcRow {
                live_claim: Some(claim.clone()),
                ..old.clone()
            },
            KeepReason::LiveClaim { detail: claim },
        ),
        (
            GcRow {
                open_pr: Some(("N1".into(), 1943)),
                ..old.clone()
            },
            KeepReason::OpenPr {
                node: "N1".into(),
                pr: 1943,
            },
        ),
        // Law d-defa43c7: a brainstorm keeps whatever its age.
        (
            GcRow {
                origin: None,
                fno_skill: Some(false),
                ..old.clone()
            },
            KeepReason::Brainstorm,
        ),
    ];
    for (row, reason) in keeps {
        assert_eq!(gc_decide(&row, GRACE), (GcAction::Keep, Some(reason)));
    }
    // A peer that drives the PR lifts K3; a spawn row is never a
    // brainstorm; a finished eval is finished work.
    for row in [
        GcRow {
            open_pr: Some(("N1".into(), 1943)),
            peer_drives_pr: true,
            ..old.clone()
        },
        GcRow {
            fno_skill: Some(false),
            ..old.clone()
        },
        GcRow {
            origin: None,
            fno_skill: Some(false),
            eval_finished: true,
            ..old
        },
    ] {
        assert_eq!(gc_decide(&row, GRACE), (GcAction::Retire, None), "{row:?}");
    }
}

/// An exit-recorded row past the guard retires whatever the transcript
/// says: the brainstorm keep and the idle window protect
/// rows whose death is inferred, and this row's death is a stored probe
/// result. Inside the guard the keeps still hold, and a live claim still
/// outranks the exit reap.
#[test]
fn an_exit_recorded_row_past_the_guard_reaps() {
    let mut row = retiring();
    row.fno_skill = Some(false);
    row.origin = None;
    row.transcript_age_s = Some(SKILL_IDLE_RETIRE_SECS + 1);
    let recorded = GcRow {
        exited_age_s: Some(EXIT_ROW_REAP_SECS + 1),
        ..row.clone()
    };
    assert_eq!(gc_decide(&recorded, GRACE), (GcAction::Retire, None));
    let young = GcRow {
        exited_age_s: Some(EXIT_ROW_REAP_SECS - 1),
        ..row
    };
    assert_eq!(
        gc_decide(&young, GRACE),
        (GcAction::Keep, Some(KeepReason::Brainstorm))
    );
    let claimed = GcRow {
        exited_age_s: Some(EXIT_ROW_REAP_SECS + 1),
        live_claim: Some("node:x-1 (holder t-1)".into()),
        ..recorded
    };
    assert!(matches!(
        gc_decide(&claimed, GRACE),
        (GcAction::Keep, Some(KeepReason::LiveClaim { .. }))
    ));
}

#[test]
fn ac3_hp_work_done_and_quiet_retires_and_prunes() {
    let row = retiring();
    assert_eq!(gc_decide(&row, GRACE), (GcAction::Retire, None));
    assert_eq!(tree_action(&row), TreeAction::Prune);
}

#[test]
fn ac3_edge_claude_row_without_any_session_id_lands_in_stop_refused() {
    // A claude row owns no worker socket, so the old socket probe read
    // "down" instantly and the row dropped while the claude daemon still
    // held the session (the adopt-then-rm recovery, 50 times). Now a
    // claude row the stop cannot REACH - no short id, no session id -
    // answers false and lands in stop_refused: the sweep must not drop a
    // row whose sideline entry it cannot settle.
    let dir = std::env::temp_dir().join(format!(
        "fno-gc-claude-stop-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let home = AgentsHome::at(&dir);
    home.ensure_root().unwrap();
    let entry = crate::state::RegistryEntry {
        name: "target-x-ffff-worker".into(),
        cwd: dir.to_string_lossy().to_string(),
        harness: Some("claude".into()),
        ..Default::default()
    };
    assert!(!gc_sweep::stop_row_process(&home, &entry));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ac3_err_a_kept_tree_never_blocks_a_retired_row() {
    // The tree buckets, on rows that DID retire: a dirty or unmerged or
    // unprobed tree never blocks the row, it only keeps the tree.
    let dirty = GcRow {
        worktree_clean: Some(false),
        ..retiring()
    };
    assert_eq!(gc_decide(&dirty, GRACE), (GcAction::Retire, None));
    assert_eq!(tree_action(&dirty), TreeAction::KeepDirty);

    let unmerged = GcRow {
        branch_merged: Some(false),
        ..retiring()
    };
    assert_eq!(gc_decide(&unmerged, GRACE), (GcAction::Retire, None));
    assert_eq!(tree_action(&unmerged), TreeAction::KeepUnmerged);

    let unprobed = GcRow {
        worktree_clean: None,
        ..retiring()
    };
    assert_eq!(gc_decide(&unprobed, GRACE), (GcAction::Retire, None));
    assert_eq!(tree_action(&unprobed), TreeAction::KeepUnprobed);

    let detached = GcRow {
        branch_merged: None,
        ..retiring()
    };
    assert_eq!(tree_action(&detached), TreeAction::KeepUnmerged);

    // A row owning nothing removable: no tree question at all.
    let bare = GcRow {
        owns_worktree: false,
        ..retiring()
    };
    assert_eq!(tree_action(&bare), TreeAction::None);
}

/// The live registry's shapes on 2026-11-04, run through the whole sweep:
/// kept equals exactly the rows with a positive keep fact. The two open-PR
/// rows are the ones the old idle-hour arm retired with their PRs open.
#[test]
fn a_registry_snapshot_keeps_exactly_the_rows_with_a_keep_fact() {
    use std::collections::{HashMap, HashSet};
    let dir = std::env::temp_dir().join(format!(
        "fno-gc-snapshot-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let home = AgentsHome::at(&dir);
    home.ensure_root().unwrap();
    let line = |role: &str, text: &str| {
        serde_json::json!({"type": "response_item", "payload": {"type": "message",
                "role": role, "content": [{"type": "text", "text": text}]}})
        .to_string()
    };
    const DAY: i64 = 86_400;
    // (name, origin, transcript lines or None for no transcript, age,
    // node, pr, expected verdict)
    let rows: Vec<(
        &str,
        Option<&str>,
        Option<Vec<String>>,
        Option<i64>,
        Option<(&str, &str)>,
        Option<u64>,
        &str,
    )> = vec![
        (
            "t-command-center-is",
            Some("spawn"),
            Some(vec![line("user", "$fno:target node-hq")]),
            Some(2 * DAY),
            Some(("node-hq", "in_review")),
            Some(4420),
            "open pr",
        ),
        (
            "t-decisions-backlog-nodes",
            None,
            Some(vec![line("user", "$fno:target node-numbers")]),
            Some(2 * DAY),
            Some(("node-numbers", "in_review")),
            Some(4434),
            "open pr",
        ),
        (
            "brainstorm",
            None,
            Some(vec![line("user", "what should the reaper keep?")]),
            Some(30 * DAY),
            None,
            None,
            "brainstorm",
        ),
        (
            "skill-idle",
            None,
            Some(vec![line("user", "$fno:fix the red test")]),
            Some(2 * DAY),
            Some(("node-fix", "done")),
            None,
            "retire",
        ),
        (
            "skill-recent",
            None,
            Some(vec![line("user", "$fno:review high")]),
            Some(2 * 3600),
            None,
            None,
            "active",
        ),
        (
            "promised",
            None,
            Some(vec![
                line("user", "$fno:target node-ship"),
                line("assistant", "<promise>MISSION COMPLETE: shipped</promise>"),
            ]),
            Some(GRACE + 60),
            None,
            None,
            "retire",
        ),
        ("failed-start", None, None, None, None, None, "retire"),
    ];
    let created = chrono::DateTime::from_timestamp(crate::daemon::now_epoch_secs() - 3 * DAY, 0)
        .unwrap()
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let mut graph = gc_sweep::GraphRead::default();
    let mut transcripts: HashMap<String, Vec<std::path::PathBuf>> = HashMap::new();
    let mut ages: HashMap<String, Option<i64>> = HashMap::new();
    crate::state::update_registry(&home.registry_json(), |r| {
        for (name, origin, lines, age, node, pr, _) in &rows {
            let sid = format!("sid-{name}");
            let mut e = crate::state::RegistryEntry::default();
            e.name = name.to_string();
            e.short_id = name.to_string();
            e.origin = origin.map(str::to_string);
            e.harness = Some("codex".into());
            e.harness_session_id = Some(sid.clone());
            e.cwd = dir.to_string_lossy().to_string();
            e.created_at = created.clone();
            let mut paths = Vec::new();
            if let Some(lines) = lines {
                let path = dir.join(format!("{name}.jsonl"));
                std::fs::write(&path, lines.join("\n") + "\n").unwrap();
                paths.push(path);
            }
            transcripts.insert(name.to_string(), paths);
            ages.insert(row_handle(&e), *age);
            if let Some((node, status)) = node {
                let key = crate::graph_store::work_state_key(&sid);
                let named = vec![(node.to_string(), status.to_string())];
                graph.work_index.insert(key.clone(), named.clone());
                graph.index.insert(key, named);
                graph.statuses.insert(node.to_string(), status.to_string());
                graph.pr_state.insert(node.to_string(), (None, 0, 0));
                graph.pr_number.insert(node.to_string(), *pr);
                let mut driven = HashSet::new();
                driven.insert(node.to_string());
                graph.do_nodes.insert(sid.to_ascii_lowercase(), driven);
                if let Some(pr) = pr {
                    graph.pr_reads.insert((e.cwd.clone(), *pr), Some(true));
                }
            }
            r.entries.push(e);
        }
    })
    .unwrap();
    let graph = std::cell::RefCell::new(Some(graph));
    let emitter = crate::events::EventEmitter::new(std::path::PathBuf::new(), "daemon");
    let summary = gc_sweep::run(
        &home,
        &emitter,
        GRACE,
        true,
        7,
        &|_h| graph.borrow().clone(),
        &|e| transcripts.get(&e.name).cloned(),
        &|entries| {
            entries
                .iter()
                .map(|e| (row_handle(e), ages.get(&row_handle(e)).copied().flatten()))
                .collect::<HashMap<_, _>>()
        },
        &|_e| true,
        &|_e| crate::daemon::CascadeOutcome::NotApplicable,
        &|_e| crate::daemon::CascadeOutcome::NotApplicable,
        &no_agents,
        &|_e| (None, None),
        &|_e| None,
    );
    let mut verdict: HashMap<String, String> = HashMap::new();
    for (id, _) in summary
        .needs_live_stop
        .iter()
        .chain(&summary.dry_run_unverified)
        .chain(&summary.retired)
    {
        verdict.insert(id.clone(), "retire".into());
    }
    for (id, _) in &summary.kept_open_pr {
        verdict.insert(id.clone(), "open pr".into());
    }
    for (id, _) in &summary.kept_active {
        verdict.insert(id.clone(), "active".into());
    }
    for (id, reason) in &summary.kept_other {
        if reason == KeepReason::Brainstorm.as_str() {
            verdict.insert(id.clone(), "brainstorm".into());
        }
    }
    for (name, .., want) in &rows {
        let e = crate::state::RegistryEntry {
            name: name.to_string(),
            short_id: name.to_string(),
            ..Default::default()
        };
        assert_eq!(
            verdict.get(&row_label(&e)).map(String::as_str),
            Some(*want),
            "{name}: {summary:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
