use super::*;

fn ok_read(payload: Value) -> SourceRead {
    SourceRead::ok(payload)
}

/// A sequential read that outlasts its sequential deadline abandons with
/// the same spent wording a concurrent kill carries, and a read inside
/// it lands. The 3s budget funds exactly 1s of sequential wall: its 2s
/// source deadline caps the concurrent floor at a half-split.
#[test]
fn a_sequential_read_abandons_at_the_sequential_deadline_and_a_fast_one_lands() {
    let budget = Budget::new(3_000);
    let started = std::time::Instant::now();
    let slow = run_sequential_read(&budget, || {
        std::thread::sleep(std::time::Duration::from_millis(2_000));
        "slow"
    });
    assert!(
        started.elapsed() < std::time::Duration::from_millis(1_900),
        "{:?}",
        started.elapsed()
    );
    match slow {
        Err(read) => {
            assert!(read.over_budget, "{read:?}");
            assert_eq!(
                read.error.as_deref(),
                Some("not-read: board budget exhausted before any source")
            );
        }
        Ok(v) => panic!("a slow sequential read landed: {v:?}"),
    }
    let fast = {
        // A fresh budget funds its own sequential phase: the 3s budget
        // above spent its 1s of sequential wall on the slow read, and a
        // second read on it must read spent, never land.
        let budget = Budget::new(45_000);
        run_sequential_read(&budget, || "fast")
    };
    assert_eq!(fast.ok(), Some("fast"));
}

/// The sweep wait spends at most the cap: a wide board budget still caps
/// at 10s, a narrow one keeps its remaining wall, and a spent budget
/// spends. This pins the blocked_child answer bar against fleet load.
#[test]
fn the_sweep_wait_is_capped_and_a_spent_budget_still_spends() {
    let now = std::time::Instant::now();
    let wide = sweep_wait_bound(now + std::time::Duration::from_secs(45));
    assert_eq!(wide, SWEEP_WAIT_CAP);
    let narrow = sweep_wait_bound(now + std::time::Duration::from_secs(3));
    assert!(narrow > std::time::Duration::ZERO);
    assert!(narrow <= std::time::Duration::from_secs(3));
    assert_eq!(sweep_wait_bound(now), std::time::Duration::ZERO);
}

#[test]
fn held_partition_moves_the_row_and_names_the_question() {
    //  acceptance: a ready node an open question blocks is absent
    // from ready and present under held with the question id.
    let ready = ok_read(json!([
        {"id": "x-free", "priority": "p1", "title": "free"},
        {"id": "x-hold", "priority": "p1", "title": "held one"}
    ]));
    let held: std::collections::BTreeMap<String, String> =
        [("x-hold".to_string(), "q-1".to_string())]
            .into_iter()
            .collect();
    let (ready, held_rows) = partition_held(ready, &held);
    let ids: Vec<String> = ready
        .rows()
        .iter()
        .filter_map(|r| r.get("id").and_then(Value::as_str))
        .map(str::to_string)
        .collect();
    assert_eq!(ids, vec!["x-free".to_string()]);
    assert_eq!(held_rows.len(), 1);
    assert_eq!(held_rows[0]["id"], json!("x-hold"));
    assert_eq!(held_rows[0]["question_id"], json!("q-1"));
}

#[test]
fn held_partition_never_reads_an_unreadable_ready_as_held_free() {
    // A failed ready read must stay a failed read: the split never
    // manufactures an ok-empty feed out of an error.
    let ready = SourceRead::err("ready: reader panicked");
    let held: std::collections::BTreeMap<String, String> =
        [("x-hold".to_string(), "q-1".to_string())]
            .into_iter()
            .collect();
    let (ready, held_rows) = partition_held(ready, &held);
    assert!(!ready.is_ok());
    assert!(held_rows.is_empty());
}

fn inputs_with(ready: Value, claims: Value, claimed_nodes: Value) -> BoardInputs {
    BoardInputs {
        tasks: SourceRead::ok(json!([])),
        repo_root: String::new(),
        ready: ok_read(ready),
        claims: ok_read(claims),
        worked: ok_read(Value::Array(Vec::new())),
        claimed_nodes: ok_read(claimed_nodes),
        drivers: ok_read(Value::Array(Vec::new())),
        holder_activity: HashMap::new(),
        holder_activity_error: None,
        holder_activity_starved: false,
        prs: ok_read(Value::Array(Vec::new())),
        pr_nodes: ok_read(Value::Array(Vec::new())),
        pr_gates: ok_read(Value::Array(Vec::new())),
        outstanding: ok_read(json!({})),
        needs: ok_read(Value::Array(Vec::new())),
        blocked_child: ok_read(Value::Array(Vec::new())),
        lane: ok_read(Value::Array(Vec::new())),
        undispatched: ok_read(Value::Array(Vec::new())),
        stranded: ok_read(Value::Array(Vec::new())),
        entries: None,
        held: Default::default(),
        warnings: Vec::new(),
        autonomous_merge: false,
        scope_ids: None,
        role_scope: None,
        foreign_owned: ok_read(Value::Array(Vec::new())),
    }
}

#[test]
fn unplanned_queue_is_unreadable_when_worked_source_fails() {
    let mut inputs = inputs_with(
        json!([{"id": "x-live", "priority": "p0", "plan_path": null}]),
        json!([]),
        json!([]),
    );
    inputs.worked = SourceRead::err("roster timeout");

    let board = build_board(&inputs);
    let queue = board["queues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|queue| queue["name"] == "unplanned")
        .unwrap();
    assert_eq!(queue["status"], "unreadable");
    assert!(queue["rows"].as_array().unwrap().is_empty());
    assert_eq!(queue["error"], "roster timeout");
}

#[test]
fn a_budget_kill_and_a_failed_exit_tally_apart_but_both_hold_exit_code_1() {
    let mut inputs = inputs_with(json!([]), json!([]), json!([]));
    // entries: None reads as an unreadable queue of its own; an empty
    // list keeps the fixture's failure count at exactly the two legs.
    inputs.entries = Some(Arc::new(Vec::new()));
    inputs.undispatched = SourceRead::over_budget(
            "fno backlog undispatched --json: killed at its 28.5s slice of the board budget; the source did not fail",
        );
    inputs.prs = SourceRead::err("exit 1: gh pr list failed");
    let board = build_board(&inputs);
    assert_eq!(board["over_budget"], 1);
    assert_eq!(board["unreadable"], 1);
    assert_eq!(board["exit_code"], 1);
    let queues = board["queues"].as_array().unwrap();
    let undispatched = queues.iter().find(|q| q["name"] == "undispatched").unwrap();
    assert_eq!(undispatched["status"], "over_budget");
    let prs = queues.iter().find(|q| q["name"] == "mergeable_pr").unwrap();
    assert_eq!(prs["status"], "unreadable");
    assert_eq!(prs["count"], Value::Null);
}

#[test]
fn unheld_progress_names_a_claim_free_in_progress_row() {
    // x-dddd sat in_progress 25 minutes with a free claim and a dead
    // worker while every queue read clean; the status stamp is never
    // revoked, so this queue is the only one that can carry it.
    let mut inputs = inputs_with(json!([]), json!([]), json!([]));
    inputs.entries = Some(Arc::new(vec![json!({
        "id": "x-dddd",
        "priority": "p1",
        "status": "in_progress",
        "title": "dead handoff",
    })]));
    let board = build_board(&inputs);
    let queues = board.get("queues").and_then(Value::as_array).unwrap();
    let unheld = queues
        .iter()
        .find(|q| q["name"] == "unheld_progress")
        .unwrap();
    let rows = unheld["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{unheld}");
    assert_eq!(rows[0]["id"], "x-dddd");
    assert!(rows[0].get("claim_state").is_none(), "{:?}", rows[0]);
}

#[test]
fn mergeable_pr_is_scoped_by_the_binding_node() {
    // On a scoped board a PR whose node cannot be resolved fails
    // CLOSED - unknown attribution is not every team's work. PR 1494 is
    // attributed outside the team (out_of_scope); PR 99 is bound by no
    // node at all, so it lands in no queue and the warning names the drop.
    let mut inputs = inputs_with(json!([]), json!([]), json!([]));
    inputs.prs = ok_read(json!([
        {"number": 1494, "title": "foreign"},
        {"number": 99, "title": "unbound"},
    ]));
    inputs.pr_nodes = ok_read(json!([
        {"id": "x-out", "priority": "p1", "pr_number": 1494},
    ]));
    inputs.scope_ids = Some(["x-in"].into_iter().map(str::to_string).collect());
    inputs.role_scope = Some("x-team".to_string());
    let board = build_board(&inputs);
    let queues = board.get("queues").and_then(Value::as_array).unwrap();
    let mergeable = queues.iter().find(|q| q["name"] == "mergeable_pr").unwrap();
    let numbers: Vec<i64> = mergeable["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["number"].as_i64())
        .collect();
    assert_eq!(numbers, Vec::<i64>::new(), "{mergeable}");
    let out_of_scope = queues.iter().find(|q| q["name"] == "out_of_scope").unwrap();
    let mut ids: Vec<&str> = out_of_scope["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["id"].as_str())
        .collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids, vec!["x-out"], "{out_of_scope}");
    let warnings = board["warnings"].as_array().unwrap();
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().unwrap_or("").contains("unattributed")
                && w.as_str().unwrap_or("").contains("mergeable_pr")),
        "{warnings:?}"
    );
}

/// Serializes the tests that point process-global HOME at a temp dir:
/// every other test in this binary reads HOME, so a concurrent reader can
/// catch it mid-flip (the same ENV_LOCK shape client_tests uses).
static HOME_LOCK: std::sync::LazyLock<&'static std::sync::Mutex<()>> =
    std::sync::LazyLock::new(crate::claims::test_env_lock);

/// Restores the env values a test pinned, whatever way the body ends.
struct EnvRestore(Vec<(&'static str, Option<std::ffi::OsString>)>);
impl EnvRestore {
    fn take(vars: &[&'static str]) -> Self {
        EnvRestore(vars.iter().map(|v| (*v, std::env::var_os(*v))).collect())
    }
}
impl Drop for EnvRestore {
    fn drop(&mut self) {
        for (k, v) in self.0.iter() {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
    }
}

/// Points HOME and the agents home at one temp dir for the body's scope
/// and holds the lock over it. Fields drop in declaration order: the env
/// restores, the temp dir goes, then the lock frees.
struct PinnedHome {
    _restore: EnvRestore,
    _dir: tempfile::TempDir,
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl PinnedHome {
    fn pin() -> Self {
        let guard = HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // Pins die with the body: a later test must never read a dropped
        // TempDir through a leaked env value.
        let restore = EnvRestore::take(&["FNO_AGENT_HOME", "FNO_SPACES_DIR", "HOME"]);
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("HOME", dir.path());
        std::env::set_var("FNO_AGENT_HOME", dir.path().join(".fno").join("agents"));
        crate::paths::pin_test_claims_root(dir.path());
        PinnedHome {
            _restore: restore,
            _dir: dir,
            _guard: guard,
        }
    }
}

#[test]
fn the_board_answers_inside_a_tight_budget_with_every_queue_present() {
    // An isolated HOME + cwd: no graph, no claims, no lane - the degraded
    // machine. The board must still answer with all fourteen queues
    // (plus nothing else), the unreadable actionable ones counted, and
    // exit 1.
    // A declared hermetic root: blocked_child's collection resolves
    // ~/.fno/agents via AgentsHome, which panics under test with no
    // declared root (paths.rs). The pin sets HOME and FNO_AGENT_HOME
    // under one tempdir to declare one.
    let _pin = PinnedHome::pin();
    let payload = read_board(&BoardOpts {
        budget_ms: 20_000,
        ..Default::default()
    });
    let queues = payload.get("queues").and_then(Value::as_array).unwrap();
    assert_eq!(queues.len(), 16, "{payload}");
    assert_eq!(payload["exit_code"], 1, "{payload}");
    assert!(payload["unreadable"].as_i64().unwrap() > 0);
    let names: Vec<&str> = queues
        .iter()
        .filter_map(|q| q.get("name").and_then(Value::as_str))
        .collect();
    assert_eq!(
        names,
        vec![
            "operator_lane",
            "undispatched",
            "unplanned",
            "stalled_holder",
            "unheld_progress",
            "blocked_child",
            "undriven_pr",
            "stranded_tree",
            "mergeable_pr",
            "stale_claim",
            "operator_question",
            "fleet_task",
            "carveout_pending",
            "capture_pending",
            "failed_verdict",
            "unreachable_worker",
        ]
    );
    // The done-probe's contract: every named source carries its verdict.
    let sources = payload.get("sources").and_then(Value::as_object).unwrap();
    assert!(!sources.is_empty());
    for (_name, s) in sources {
        assert!(s.get("ok").is_some() && s.get("truncated").is_some(), "{s}");
    }
}

/// A panicking in-process reader reaches the join as a panic, and the
/// join reads it as a failure: never as the board's own budget kill.
#[test]
fn a_panicking_in_process_reader_reads_panicked_never_a_budget_kill() {
    let read = std::thread::scope(|s| {
        let handle = s.spawn(|| {
            run_in_process_until(
                std::time::Instant::now() + std::time::Duration::from_secs(5),
                "spent",
                || panic!("read failed"),
            )
        });
        join_read(Some(handle), &Budget::new(0), "needs: reader panicked")
    });
    assert!(!read.over_budget, "{read:?}");
    assert_eq!(read.error.as_deref(), Some("needs: reader panicked"));
}

/// One source's record under `sources`, and one queue, as `read_board`
/// writes them.
#[derive(serde::Deserialize)]
struct SourceVerdict {
    error: String,
}

#[derive(serde::Deserialize)]
struct QueueVerdict {
    name: String,
    error: String,
}

#[derive(serde::Deserialize)]
struct BoardVerdict {
    sources: std::collections::HashMap<String, SourceVerdict>,
    queues: Vec<QueueVerdict>,
}

/// A dispatch-only board reads no merge verdict, no question liveness
/// and no needs fold. Each names why it was not read: the first two
/// under `sources`, the needs fold on its own queue.
#[test]
fn a_dispatch_only_board_names_the_sources_it_did_not_read() {
    let _pin = PinnedHome::pin();
    let payload = read_board(&BoardOpts {
        budget_ms: 20_000,
        dispatch_only: true,
        ..Default::default()
    });
    let verdict: BoardVerdict = serde_json::from_value(payload).unwrap();
    let not_read = "this board asked for dispatch queues only";
    for name in ["pr_gate", "outstanding"] {
        let error = verdict
            .sources
            .get(name)
            .map(|s| s.error.as_str())
            .unwrap_or_default();
        assert!(error.contains(not_read), "sources.{name}: {error}");
    }
    let needs = verdict
        .queues
        .iter()
        .find(|q| q.name == "unreachable_worker")
        .unwrap();
    assert!(needs.error.contains(not_read), "{}", needs.error);
}
