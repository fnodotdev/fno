use super::*;
use std::cell::RefCell;
use std::collections::HashMap;

#[test]
fn ac2_hp_resume_argv_names_fno_worker_wake() {
    let argv = resume_argv("sid-123", "continue: node x-node");
    assert_eq!(
        argv,
        vec![
            "fno",
            "agents",
            "session",
            "resume",
            "sid-123",
            "--message",
            "continue: node x-node",
            "--from-name",
            "fno/worker-wake",
        ]
    );
}

struct Fixture {
    _dir: tempfile::TempDir,
    home: AgentsHome,
    path: std::path::PathBuf,
    row: RegistryEntry,
    nodes: Vec<Value>,
    claims: HashMap<String, Result<Option<String>, String>>,
    now: i64,
    life: Life,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = AgentsHome::at(dir.path().join("agents"));
        home.ensure_root().unwrap();
        let path = dir.path().join("rollout.jsonl");
        std::fs::create_dir_all(dir.path().join(".fno")).unwrap();
        std::fs::write(dir.path().join(".fno/config.toml"), "[recovery]\nenabled = true\nidle_threshold_seconds = 900\n[autonomy]\nenabled = true\n").unwrap();
        let row = RegistryEntry {
            name: "worker".into(),
            cwd: dir.path().to_string_lossy().into(),
            harness: Some("codex".into()),
            harness_session_id: Some("thread-a".into()),
            origin: Some("spawn".into()),
            node: Some("node-a".into()),
            spawned_by_session: Some("lead-a".into()),
            status: crate::AgentStatus::Live,
            ..Default::default()
        };
        Self {
            _dir: dir,
            home,
            path,
            row,
            nodes: vec![json!({"id": "node-a", "status": "in_progress"})],
            claims: HashMap::from([("thread-a".into(), Ok(Some("node-a".into())))]),
            now: epoch("2026-10-06T10:15:00Z").unwrap(),
            life: Life::Resting,
        }
    }

    fn write(&self, payloads: &[Value]) {
        let text = payloads.iter().map(|payload| {
                json!({"timestamp": "2026-10-06T10:00:00Z", "type": "event_msg", "payload": payload}).to_string()
            }).collect::<Vec<_>>().join("\n");
        std::fs::write(&self.path, text).unwrap();
    }

    fn pass(
        &self,
        deliver: &dyn Fn(&str, Drive, &str) -> Result<(), String>,
        notify: &dyn Fn(&str, &str) -> bool,
    ) -> u64 {
        let mut alias = self.row.clone();
        alias.name.push_str("-alias");
        let rows = [self.row.clone(), alias];
        run_pass_with(
            &self.home,
            Pass {
                rows: &rows,
                nodes: &self.nodes,
                now: self.now,
                dry_run: false,
                liveness: &|_| self.life,
            },
            &|_| Some(self.path.clone()),
            &|node, sid| match self.claims.get(sid) {
                Some(Ok(Some(owned))) if owned == node => Claim::Own,
                Some(Ok(Some(_))) => Claim::Held,
                Some(Err(_)) => Claim::Unreadable,
                _ => Claim::Free,
            },
            &|_, _| self.nodes[0]["pr_status"].clone(),
            deliver,
            notify,
        )
        .unwrap()
    }
}

#[test]
fn ended_rollout_wakes_once_and_tells_its_lead_after_a_retry() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut f = Fixture::new();
    f.claims.clear();
    f.nodes[0]["sessions"] = json!([{"phase":"execute", "harness":"codex", "session_id":"thread-a", "started_at":"2026-10-06T09:00:00Z"}]);
    f.row.node = None;
    f.write(&[
        json!({"type": "task_started"}),
        json!({"type": "task_complete"}),
    ]);
    let mut raw = std::fs::read_to_string(&f.path).unwrap();
    raw = format!(
        "{}\n{raw}",
        json!({"type":"session_meta", "payload":{"text":"é".repeat(TAIL_BYTES as usize)}})
    );
    raw.push_str("\n{\"type\":\"token_usage_record\"}");
    std::fs::write(&f.path, raw).unwrap();
    let sent = RefCell::new(Vec::new());
    let told = RefCell::new(Vec::new());
    let deliver = |sid: &str, drive: Drive, text: &str| {
        sent.borrow_mut()
            .push((sid.to_string(), text.to_string(), drive));
        Ok(())
    };
    let notify = |sid: &str, text: &str| {
        told.borrow_mut().push((sid.to_string(), text.to_string()));
        true
    };
    assert_eq!(
        run_pass_with(
            &f.home,
            Pass {
                rows: std::slice::from_ref(&f.row),
                nodes: &f.nodes,
                now: f.now,
                dry_run: true,
                liveness: &|_| Life::Resting,
            },
            &|_| Some(f.path.clone()),
            &|_, _| Claim::Free,
            &|_, _| panic!("no PR expected"),
            &|_, _, _| panic!("dry run delivered"),
            &|_, _| panic!("dry run mailed")
        )
        .unwrap(),
        1
    );
    assert_eq!(f.pass(&|_, _, _| Err("unavailable".into()), &notify), 0);
    assert_eq!(f.pass(&deliver, &notify), 1);
    assert_eq!(f.pass(&deliver, &notify), 0);
    assert_eq!(sent.borrow().len(), 1);
    assert_eq!(sent.borrow()[0].0, "thread-a");
    assert!(sent.borrow()[0].1.contains("node-a"));
    assert_eq!(told.borrow().len(), 1);
    assert_eq!(told.borrow()[0].0, "lead-a");
    let receipts = crate::event_store::journal_text(&f.home.events_jsonl(), &[EVENT]);
    let receipt: Value = serde_json::from_str(receipts.lines().next().unwrap()).unwrap();
    assert_eq!(receipt["data"]["via"], "codex_turn_start");
    assert_eq!(receipt["data"]["last_activity_ms"], f.now - 900_000);
    f.life = Life::Dead;
    f.row.status = crate::AgentStatus::Exited;
    assert_eq!(f.pass(&deliver, &notify), 1);
    assert_eq!(sent.borrow().last().unwrap().2, Drive::Resume);
    assert_eq!(f.pass(&deliver, &notify), 0);
    let mut red = Fixture::new();
    red.write(&[json!({"type":"task_complete"})]);
    red.nodes[0]["status"] = json!("in_review");
    red.nodes[0]["pr_number"] = json!(42);
    red.nodes[0]["pr_status"] = json!({"pr_state":"OPEN", "verdict":"red", "settled":true});
    assert_eq!(red.pass(&deliver, &notify), 1);
    let mut dead = Fixture::new();
    dead.life = Life::Dead;
    dead.row.status = crate::AgentStatus::Exited;
    dead.write(&[json!({"type":"task_started"})]);
    assert_eq!(dead.pass(&deliver, &notify), 1);
    assert_eq!(sent.borrow().last().unwrap().2, Drive::Resume);
    assert_eq!(dead.pass(&deliver, &notify), 0);
    dead.row.pid = Some(4242);
    dead.row.pid_start_time = Some(2);
    assert_eq!(dead.pass(&deliver, &notify), 1);
    assert_eq!(dead.pass(&deliver, &notify), 0);
}

#[test]
fn unparented_worker_wakes_without_a_lead_notice() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // No row edge and no node edge: the worker still recovers (one
    // delivery) and no notice is mailed anywhere - the filer is not a
    // lead (measured 2026-10-30).
    let mut f = Fixture::new();
    f.row.spawned_by_session = None;
    f.write(&[json!({"type": "task_complete"})]);
    let sent = RefCell::new(Vec::new());
    let told = RefCell::new(Vec::new());
    assert_eq!(
        f.pass(
            &|sid, drive, text| {
                sent.borrow_mut().push((
                    sid.to_string(),
                    drive.lane().to_string(),
                    text.to_string(),
                ));
                Ok(())
            },
            &|sid, text| {
                told.borrow_mut().push((sid.to_string(), text.to_string()));
                true
            }
        ),
        1
    );
    assert_eq!(sent.borrow().len(), 1);
    assert_eq!(sent.borrow()[0].0, "thread-a");
    assert!(told.borrow().is_empty());
    // The node-level spawn edge is the one fallback: a node that records
    // its own spawner gets the notice even when the row edge is missing.
    let mut g = Fixture::new();
    g.row.spawned_by_session = None;
    g.nodes[0]["spawned_by_session"] = json!("node-lead");
    g.write(&[json!({"type": "task_complete"})]);
    assert_eq!(
        g.pass(&|_, _, _| Ok(()), &|sid, _| {
            told.borrow_mut().push((sid.to_string(), String::new()));
            true
        }),
        1
    );
    assert_eq!(told.borrow().last().unwrap().0, "node-lead");
}

#[test]
fn active_parked_unowned_terminal_and_unreadable_workers_stay_quiet() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for case in [
        "active",
        "recent",
        "parked",
        "unowned",
        "terminal",
        "role",
        "operator",
        "busy",
        "malformed",
        "disabled",
        "ci_watch",
        "held",
        "unreadable_claim",
        "reassigned",
        "green_pr",
        "pending_pr",
        "terminal_pr",
        "unmeasured_pr",
        "complete",
        "team_cost_budget",
        "unknown_liveness",
        "quota",
        "quota_code_only",
        "promise_alt",
        "aborted",
    ] {
        let mut f = Fixture::new();
        f.write(&[json!({"type": "task_complete"})]);
        match case {
                "active" => f.write(&[json!({"type": "task_complete"}), json!({"type": "task_started"})]),
                "recent" => f.now -= 1,
                "parked" => std::fs::write(&f.path, json!({"timestamp":"2026-10-06T10:00:00Z", "type":"response_item", "payload":{"type":"message", "role":"assistant", "phase":"final_answer", "content":[{"text":"<watching reason=\"ci\">"}]}}).to_string()).unwrap(),
                "unowned" => f.claims.clear(),
                "unknown_liveness" => f.life = Life::Unknown,
                "quota" => f.write(&[json!({"type":"task_complete", "error":{"codex_error_info":"usage_limit_exceeded", "message":"You've hit your usage limit"}})]),
                "quota_code_only" => f.write(&[json!({"type":"task_complete", "error":{"codex_error_info":"usage_limit_exceeded"}})]),
                "promise_alt" => f.write(&[json!({"type":"task_complete", "last_agent_message":"<promise>COMPLETE</promise>"})]),
                "aborted" => f.write(&[json!({"type":"task_complete", "last_agent_message":"<aborted reason=\"operator stop\">"})]),
                "held" => { f.claims.insert("thread-a".into(), Ok(Some("other-node".into()))); }
                "unreadable_claim" => { f.claims.insert("thread-a".into(), Err("corrupt claim".into())); }
                "reassigned" => { f.claims.clear(); f.nodes[0]["sessions"] = json!([{"phase":"execute", "harness":"codex", "session_id":"other-worker", "started_at":"2026-10-06T09:00:00Z"}]); }
                "green_pr" | "pending_pr" | "terminal_pr" | "unmeasured_pr" => {
                    f.nodes[0]["status"] = json!("in_review");
                    f.nodes[0]["pr_number"] = json!(42);
                    f.nodes[0]["pr_status"] = match case {
                        "green_pr" => json!({"pr_state":"OPEN", "verdict":"green", "settled":true, "merge_authority":{"grant":false}}),
                        "pending_pr" => json!({"pr_state":"OPEN", "verdict":"pending", "settled":false}),
                        "terminal_pr" => json!({"pr_state":"MERGED", "verdict":"green", "settled":true}),
                        _ => Value::Null,
                    };
                }
                "complete" => f.write(&[json!({"type":"task_complete", "last_agent_message":"<promise>MISSION COMPLETE: shipped</promise>"})]),
                "team_cost_budget" => {
                    f.row.fno_id = Some("manifest-a".into());
                    crate::events::EventEmitter::new(f.home.events_jsonl(), "hook")
                        .emit("termination", &json!({
                            "session_id":"manifest-a", "reason":"Budget", "axis":"team_cost",
                            "message":"budget exceeded (axis=team_cost)"
                        }))
                        .unwrap();
                }
                "terminal" => f.nodes[0]["status"] = json!("done"),
                "role" => f.row.role_level = Some(2),
                "operator" => f.row.origin = Some("operator".into()),
                "busy" => f.row.status = crate::AgentStatus::Busy,
                "malformed" => std::fs::write(&f.path, "{broken").unwrap(),
                "disabled" => std::fs::write(f._dir.path().join(".fno/config.toml"), "[recovery]\nenabled = false\n").unwrap(),
                "ci_watch" => std::fs::write(crate::daemon::global_events_path(&f.home), json!({
                    "ts":"2026-10-06T10:14:00Z", "type":crate::watch_expiry::WATCH_IDLE, "source":"test",
                    "data":{"session_id":"manifest-a", "codex_thread_id":"thread-a", "harness":"codex", "node":"node-a", "blocker":"ci", "expires_at_ms":f.now + 60_000}
                }).to_string()).unwrap(),
                _ => unreachable!(),
            }
        assert_eq!(
            f.pass(
                &|_, _, _| panic!("unexpected wake: {case}"),
                &|_, _| panic!("unexpected notice: {case}")
            ),
            0,
            "{case}"
        );
    }
}

#[test]
fn team_budget_terminal_parks_until_a_later_transcript_timestamp() {
    let journal = r#"{"ts":"2026-10-06T10:10:00Z","data":{"session_id":"manifest-a","reason":"Budget","axis":"team_cost"}}"#;
    let terminal = epoch("2026-10-06T10:10:00Z").unwrap();
    assert!(team_budget_terminal_after(
        journal,
        "manifest-a",
        terminal - 1
    ));
    assert!(team_budget_terminal_after(journal, "manifest-a", terminal));
    assert!(!team_budget_terminal_after(
        journal,
        "manifest-a",
        terminal + 1
    ));
}

#[test]
fn lead_notice_counts_a_queued_durable_send_as_sent() {
    let demoted = "{\"status\":\"queued (durable)\"}\nverify later: fno agent mail sent";
    assert!(lead_notice_sent(14, demoted));
    assert!(lead_notice_sent(14, "queued, not landed yet\nverify later"));
    assert!(!lead_notice_sent(14, "send failed: no such session"));
}
