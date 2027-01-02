use super::*;
use serde_json::json;

const SESSION: &str = "ses_kd63be01";

/// One engine test's world: a temp agents home (its registry roles the
/// test session when asked), a temp journal, and the canonical handle.
struct Rig {
    _dir: tempfile::TempDir,
    home: crate::paths::AgentsHome,
    journal: PathBuf,
    cwd: PathBuf,
    session: String,
}

impl Rig {
    fn new(promoted: bool) -> Self {
        let dir = tempfile::TempDir::new().unwrap();
        let home_dir = dir.path().join("agents-home");
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(&home_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        std::env::set_var("FNO_AGENT_HOME", &home_dir);
        let session = crate::identity::canonical_handle(SESSION);
        if promoted {
            let registry = json!({
                "schema_version": crate::state::REGISTRY_SCHEMA_VERSION,
                "agents": [{
                    "name": "lead-rig",
                    "status": "live",
                    "role_scope": "e-63be",
                    "role_level": 2,
                    "created_at": "2026-10-05T00:00:00Z",
                    "cwd": home_dir.display().to_string(),
                    "harness_session_id": session,
                }],
            });
            std::fs::write(
                home_dir.join("registry.json"),
                serde_json::to_string(&registry).unwrap(),
            )
            .unwrap();
        }
        Rig {
            _dir: dir,
            home: crate::paths::AgentsHome::from_env(),
            // The idle-pick predicates read default_journals(cwd), whose
            // agents-home entry resolves here: one file serves the engine
            // read and the predicate read.
            journal: home_dir.join("events.jsonl"),
            cwd,
            session,
        }
    }

    fn payload(&self, last: &str) -> String {
        json!({
            "session_id": SESSION,
            "last_assistant_message": last,
            "transcript_path": "",
            "cwd": self.cwd.display().to_string(),
        })
        .to_string()
    }

    fn seed(&self, envelope: Value) {
        crate::event_store::append_envelope(&self.journal, &envelope.to_string(), None).unwrap();
    }

    /// A route span this session wrote, as mail-record and the intake
    /// write them.
    fn route_span(&self, span_id: &str, route: &str, class: Option<&str>) {
        let mut data = json!({
            "span_kind": "route",
            "route": route,
            "trace": {
                "trace_id": "x-node1",
                "span_id": span_id,
                "actor_session": self.session,
                "actor_kind": "worker",
                "comms": "mail",
            },
        });
        if let Some(cls) = class {
            data["class"] = json!(cls);
        }
        self.seed(json!({
            "ts": crate::events::now_rfc3339(),
            "type": "decision_span",
            "source": "test",
            "data": data,
        }));
    }

    /// An operator_question this session asked, optional escalate route
    /// parent carrying `class`.
    fn question(&self, span_id: &str, parent: Option<(&str, &str)>) {
        let mut data = json!({
            "question_id": span_id,
            "question": "which lane?",
            "asker": self.session,
            "why_user": "the operator asked for the pick",
            "context": {
                "reversible": "yes",
                "recommendation": {"option": 1, "why": "it reverses cleanly"},
            },
            "trace": {
                "trace_id": "x-node1",
                "span_id": span_id,
                "actor_session": self.session,
                "actor_kind": "worker",
                "comms": "question",
            },
        });
        if let Some((route_id, class)) = parent {
            self.route_span(route_id, "escalate", Some(class));
            data["trace"]["parent_span_id"] = json!(route_id);
        }
        self.seed(json!({
            "ts": crate::events::now_rfc3339(),
            "type": "operator_question",
            "source": "test",
            "data": data,
        }));
    }

    /// The `operator_submit` row the mux writes when it witnesses the
    /// user's Enter in the session pane. `session` is the payload's
    /// session id string; the store matches it through the canonical
    /// handle, so the seed canonicalizes the same way.
    fn operator_submit(&self, session: &str, submit_ms: i64) {
        self.seed(json!({
            "ts": crate::events::now_rfc3339(),
            "type": "operator_submit",
            "source": "daemon",
            "data": {
                "mux_session": "main", "pane": 7, "via": "pane",
                "submit_ms": submit_ms,
                "resolution": "ok",
                "harness_session": crate::identity::canonical_handle(session),
            }
        }));
    }

    fn spans(&self) -> Vec<Value> {
        crate::event_store::query_events(
            &self.journal,
            &crate::event_store::EventQuery::of_types(&["decision_span"]),
        )
        .unwrap()
        .iter()
        .map(|r| serde_json::from_str::<Value>(&r.line).unwrap())
        .collect()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        std::env::remove_var("FNO_AGENT_HOME");
    }
}

/// The shadow judge's request row: the turn's prompt pick split by tag,
/// fnod's state on this machine, and the reply tail only when fnod
/// listens. The Stop answer does not change.
fn judge_request_leg() {
    let rig = Rig::new(false);
    std::fs::create_dir_all(rig.cwd.join(".fno")).unwrap();
    let fire = |law: &str, event: &str, session: &str| {
        json!({"ts": crate::events::now_rfc3339(), "type": "decision_span", "source": "test",
                "data": {"span_kind": "rule", "rule": format!("law-{law}"), "law": law, "event": event,
                    "trace": {"trace_id": "none", "span_id": crate::decision_trace::new_span_id(),
                        "actor_session": session}}})
    };
    rig.seed(fire("d-behav001", "prompt", SESSION));
    rig.seed(fire("d-behav001", "skill", SESSION));
    rig.seed(fire("d-state001", "prompt", SESSION));
    // Another session's pick, and a pre-tool fire, are not this turn's.
    rig.seed(fire("d-theirs1", "prompt", "ses_other111"));
    rig.seed(fire("d-pretool1", "pre-tool", SESSION));
    let file = rig.cwd.join("judge-tags.toml");
    std::fs::write(
        &file,
        "d-behav001 = \"behavioural\"\nd-state001 = \"state\"\n",
    )
    .unwrap();
    let tags = format!("[fnod.judge]\ntags_file = \"{}\"\n", file.display());

    // fnod listens: the row keeps the tail and the behavioural law once.
    let (url, _listener) = crate::fnod::tests::serve_once("{}", std::time::Duration::ZERO);
    std::fs::write(
        rig.cwd.join(".fno/config.toml"),
        format!("[fnod]\nurl = \"{url}\"\n{tags}"),
    )
    .unwrap();
    let fires = eval_stop_in(
        &rig.cwd,
        &rig.journal,
        &rig.home,
        &rig.payload("wave 1 merged clean"),
    );
    assert!(fires.is_empty(), "the judge changes no Stop answer");
    let [row] = <[JudgeRow; 1]>::try_from(judge_rows(&rig.journal)).unwrap();
    assert_eq!(
        (row.phase.as_str(), row.fnod.as_deref()),
        ("request", Some("up"))
    );
    assert_eq!(row.rules, vec!["d-behav001"]);
    assert_eq!((row.judge_state, row.judge_dropped), (1, 0));
    assert_eq!(row.excerpt.as_deref(), Some("wave 1 merged clean"));
    assert!(row
        .matched_event
        .starts_with(&format!("stop:{}:", rig.session)));

    // fnod is absent: the row says down and keeps no tail.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    std::fs::write(
        rig.cwd.join(".fno/config.toml"),
        format!("[fnod]\nurl = \"{url}\"\n{tags}"),
    )
    .unwrap();
    eval_stop_in(
        &rig.cwd,
        &rig.journal,
        &rig.home,
        &rig.payload("Still working."),
    );
    let rows = judge_rows(&rig.journal);
    let [_, row] = <[JudgeRow; 2]>::try_from(rows).unwrap();
    assert_eq!(row.fnod.as_deref(), Some("down"));
    assert!(row.excerpt.is_none(), "{row:?}");
    assert_eq!(row.rules, vec!["d-behav001"]);

    // fnod is not named: the row says off and keeps no tail.
    std::fs::write(rig.cwd.join(".fno/config.toml"), &tags).unwrap();
    eval_stop_in(
        &rig.cwd,
        &rig.journal,
        &rig.home,
        &rig.payload("Still working."),
    );
    let [_, _, row] = <[JudgeRow; 3]>::try_from(judge_rows(&rig.journal)).unwrap();
    assert_eq!(row.fnod.as_deref(), Some("off"));
    assert!(row.excerpt.is_none(), "{row:?}");
}

fn stop_stamp_binds_the_question_to_the_asking_session_leg() {
    // The caller holds test_env_lock: the lock is a plain std Mutex, so
    // a second acquire here deadlocks the test process (the 30m CI cap
    // hung on exactly this). It runs only from r1_blocks, which locks.
    let rig = Rig::new(false);
    // One question this session asked; one another session asked; one
    // stamped by nobody. The turn's summary names all three.
    rig.question("q-aaaabbbb", None);
    rig.seed(json!({
        "ts": crate::events::now_rfc3339(),
        "type": "operator_question",
        "source": "test",
        "data": json!({
            "question_id": "q-ccccdddd",
            "question": "another worker's ask",
            "asker": "zzzz9999",
        }),
    }));
    rig.seed(json!({
        "ts": crate::events::now_rfc3339(),
        "type": "operator_question",
        "source": "test",
        "data": json!({
            "question_id": "q-00001111",
            "question": "an unattributed ask",
        }),
    }));
    let text = "q-aaaabbbb q-ccccdddd q-00001111 all stay open";
    // No filter: the relay posture keeps every asker.
    let any = open_questions_named(text, &rig.home, &rig.journal, &rig.cwd, None);
    assert_eq!(any.len(), 3, "{any:?}");
    // The stamp path: only the questions THIS session asked bind.
    let mine = open_questions_named(
        text,
        &rig.home,
        &rig.journal,
        &rig.cwd,
        Some("ses_kd63be01"),
    );
    assert_eq!(mine, vec!["q-aaaabbbb".to_string()], "{mine:?}");
    // The other session's full id binds its own row through the same
    // canonical-handle comparison.
    let theirs = open_questions_named(
        text,
        &rig.home,
        &rig.journal,
        &rig.cwd,
        Some("zzzz9999-full-uuid"),
    );
    assert_eq!(theirs, vec!["q-ccccdddd".to_string()], "{theirs:?}");
}

#[test]
fn r1_blocks_unfiled_chat_asks_allows_filed_and_caps() {
    let lock = crate::claims::test_env_lock();
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    let rig = Rig::new(true);
    let ask = "1. merge 2. hold. Your call?";
    let (url, fnod) = crate::fnod::tests::serve_once(
        r#"{"answers":{"is_ask":{"type":"noul","noul":0.12}}}"#,
        std::time::Duration::ZERO,
    );
    std::fs::create_dir_all(rig.cwd.join(".fno")).unwrap();
    std::fs::write(
        rig.cwd.join(".fno/config.toml"),
        format!("[fnod]\nurl = \"{url}\"\ntimeout_ms = 2000\n"),
    )
    .unwrap();

    // AC3: the block names the rule and the ask command, and the journal
    // holds one block span. The span carries the keyword verdict and
    // fnod's score side by side, and fnod's low score changes nothing.
    let fires = eval_stop_in(&rig.cwd, &rig.journal, &rig.home, &rig.payload(ask));
    let block = fires
        .iter()
        .find(|f| f.rule == "chat_ask_unfiled")
        .expect("the chat ask blocks Stop");
    assert!(block.reason.contains("rule chat_ask_unfiled"));
    assert!(block.reason.contains("fno inbox outstanding ask"));
    let spans = rig.spans();
    assert_eq!(spans.len(), 1, "one block span for one fire");
    assert_eq!(spans[0]["data"]["span_kind"], "block");
    assert_eq!(spans[0]["data"]["excerpt"], ask);
    assert_eq!(spans[0]["data"]["rule"], "chat_ask_unfiled");
    assert_eq!(spans[0]["data"]["keyword_ask"], true);
    assert_eq!(spans[0]["data"]["fnod_is_ask"], 0.12);
    fnod.join().unwrap();

    // AC4: the same ask with a question filed this turn allows.
    rig.question("q-rig01", None);
    let fires = eval_stop_in(&rig.cwd, &rig.journal, &rig.home, &rig.payload(ask));
    assert!(
        !fires.iter().any(|f| f.rule == "chat_ask_unfiled"),
        "a filed question clears the rule"
    );

    // A plain status message never fires the row.
    let fires = eval_stop_in(
        &rig.cwd,
        &rig.journal,
        &rig.home,
        &rig.payload("wave 1 merged clean"),
    );
    assert!(fires.is_empty(), "no ask, no fire");
    r1_unpromoted_and_cap_legs();
    nonlead_user_turn_blocks_on_either_or_ask_leg();
    dispatched_worker_without_user_turn_still_passes_leg();
    every_harness_stop_payload_shape_reaches_the_rule_leg();
    r2_and_r3_legs();
    stop_stamp_binds_the_question_to_the_asking_session_leg();
    judge_request_leg();
    idle_pick_legs();
}

#[test]
fn status_reports_are_not_decision_asks() {
    // 2026-10-12: the ASK marker "confirm" substring-matched "confirmed",
    // so a numbered status report blocked Stop as an unfiled ask. The
    // confirm asks that remain are the pointed ones.
    let status = "Checks are green and the merge is confirmed safe.\n1. PR 3376 open\n2. CI green";
    assert!(!decision_ask(status));
    let ask = "Please confirm the pick.\n1. merge now\n2. hold";
    assert!(decision_ask(ask));
    // A bare "reply " cue matched every sentence that mentioned a reply.
    let reply = "The reply from codex landed.\n1. PR 3376 open\n2. CI green";
    assert!(
        !decision_ask(reply),
        "mentioning a reply is not a reply ask"
    );
    assert!(decision_ask("Reply 1 or 2.\n1. merge\n2. hold"));
    let table = "| node | state |\n|---|---|\n| x-1 | ? |\n1. PR open\n2. CI pending";
    assert!(!decision_ask(table));
    let next = "1. merged\n2. reconciled\nNext: nothing from you.";
    assert!(!decision_ask(next));
    let receipt = "You ruled hold, which was your call.\n1. held\n2. noted";
    assert!(!decision_ask(receipt));
    // A numbered status list plus an unrelated "want" sentence in another
    // paragraph is a report: the options must sit under the ask line.
    let split =
        "Prep list:\n1. read the node\n2. cut the worktree\n\nLet me know if the fix grows.";
    assert!(!decision_ask(split));
    let spaced = "Should I merge?\n\n1. merge now\n2. hold";
    assert!(decision_ask(spaced));
    assert!(decision_ask(
        "Options:\n1. merge now\n2. hold\nWhich do you want?"
    ));
    assert!(!decision_ask(
        "Done:\n1. merged\n2. reconciled\nLet me know if it grows."
    ));
    // A lead fire judged false on 2026-10-23 (intel --lens rules): an ask
    // marker inside a numbered step is a step, not an ask over options.
    let approve = "After you approve stable:\n1. Lift the freeze\n\
                       2. I mail the workers. One PR still needs your visual approval.\n\
                       3. I hand off to a fresh lead.";
    assert!(!decision_ask(approve));
    // A closing either-or question carries its options in the ask line
    // itself.
    assert!(decision_ask("Should I merge now or wait for codex?"));
    assert!(decision_ask("Merge now, or wait for the rerun?"));
    // No second alternative, no fire: a report may end in a question.
    assert!(!decision_ask("Should I merge now?"));
    assert!(!decision_ask("Was the flag named beta?"));
}

fn r1_unpromoted_and_cap_legs() {
    // AC5: unpromoted, no manifest, default config - the same ask allows.
    let rig = Rig::new(false);
    let ask = "1. merge 2. hold. Your call?";
    let fires = eval_stop_in(&rig.cwd, &rig.journal, &rig.home, &rig.payload(ask));
    assert!(
        fires.is_empty(),
        "an unpromoted session owes nothing by default"
    );

    // The cap: three blocks per turn key, then allow.
    let rig = Rig::new(true);
    for i in 0..BLOCK_CAP + 2 {
        let fires = eval_stop_in(&rig.cwd, &rig.journal, &rig.home, &rig.payload(ask));
        let blocked = fires.iter().any(|f| f.rule == "chat_ask_unfiled");
        if i < BLOCK_CAP {
            assert!(blocked, "fire {i} blocks");
        } else {
            assert!(!blocked, "fire {i} past the cap allows");
        }
    }
    let spans = rig.spans();
    assert_eq!(
        spans.len(),
        BLOCK_CAP,
        "one block span per fire, none past the cap"
    );
    assert_eq!(
        spans[BLOCK_CAP - 1]["data"]["cap_reached"],
        true,
        "the last fire's span carries cap_reached"
    );
}

// A non-lead session the user typed into owes its either-or chat ask to
// the board. The witness is the store the conversation hold arms from;
// the payload is the four-field Stop shape every harness sends.
fn nonlead_user_turn_blocks_on_either_or_ask_leg() {
    let rig = Rig::new(false);
    rig.operator_submit(SESSION, now_ms());
    let fires = eval_stop_in(
        &rig.cwd,
        &rig.journal,
        &rig.home,
        &rig.payload("Should I merge now or wait for codex?"),
    );
    let block = fires
        .iter()
        .find(|f| f.rule == "chat_ask_unfiled")
        .expect("a user-typed non-lead session blocks on the either-or ask");
    assert!(block.reason.contains("rule chat_ask_unfiled"));
}

// The ask shape alone widens nothing: a dispatched worker with no
// witnessed user turn still passes (its queued turn is the dispatch
// prompt, not the operator talking).
fn dispatched_worker_without_user_turn_still_passes_leg() {
    let rig = Rig::new(false);
    let fires = eval_stop_in(
        &rig.cwd,
        &rig.journal,
        &rig.home,
        &rig.payload("Should I merge now or wait for codex?"),
    );
    assert!(
        fires.is_empty(),
        "a worker with no user turn owes no chat ask"
    );
}

// One leg per harness Stop payload shape. All four adapters hand the
// engine the same four fields: claude and codex in-process (stop.rs
// eval_stop), agy and opencode through `hook rules --event stop`, whose
// transport entry ends in this same eval_stop call. Each adapter passes
// its own session-id value grammar; the engine canonicalizes any string,
// so each leg proves the shape reaches the rule, not the id grammar.
fn every_harness_stop_payload_shape_reaches_the_rule_leg() {
    let shapes = [
        ("claude", "claude-stop-payload-session"),
        ("codex", "codex-stop-payload-session"),
        ("agy", "agy-conversation-id"),
        ("opencode", "opencode-session-id"),
    ];
    for (harness, session_id) in shapes {
        let rig = Rig::new(false);
        rig.operator_submit(session_id, now_ms());
        let payload = json!({
            "session_id": session_id,
            "last_assistant_message": "Should I merge now or wait for codex?",
            "transcript_path": "",
            "cwd": rig.cwd.display().to_string(),
        })
        .to_string();
        let fires = eval_stop_in(&rig.cwd, &rig.journal, &rig.home, &payload);
        assert!(
            fires.iter().any(|f| f.rule == "chat_ask_unfiled"),
            "{harness} payload shape blocks on the either-or ask"
        );
    }
}

fn r2_and_r3_legs() {
    let rig = Rig::new(false);
    rig.seed(json!({
        "ts": crate::events::now_rfc3339(),
        "type": "decision_span",
        "source": "test",
        "data": {
            "span_kind": "route",
            "route": "self",
            "recommendation": "merge now",
            "trace": {
                "trace_id": "x-node1",
                "span_id": "s-rig0099",
                "actor_session": rig.session,
                "actor_kind": "worker",
                "comms": "mail",
            },
        },
    }));

    // AC6: the first Stop notifies once, the second does not repeat it.
    let fires = eval_stop_in(&rig.cwd, &rig.journal, &rig.home, &rig.payload("done"));
    let notes: Vec<&Fire> = fires.iter().filter(|f| f.action == "notify").collect();
    assert_eq!(notes.len(), 1, "one notify for one route span");
    let (title, body, pointer) = notes[0].notify.as_ref().unwrap();
    assert!(title.contains("decided_ask_fyi"));
    assert!(body.contains("decided x-node1 itself: merge now"));
    assert!(body.contains("--overturns s-rig0099"));
    assert_eq!(pointer.as_deref(), Some("fno inbox outstanding"));
    let fires = eval_stop_in(&rig.cwd, &rig.journal, &rig.home, &rig.payload("done"));
    assert!(
        !fires.iter().any(|f| f.action == "notify"),
        "the second Stop does not repeat the notify"
    );
    let all_spans = rig.spans();
    let notifies: Vec<&Value> = all_spans
        .iter()
        .filter(|s| s["data"]["span_kind"] == "notify")
        .collect();
    assert_eq!(notifies.len(), 1, "one notify span is the ledger");
    assert_eq!(notifies[0]["data"]["matched_event"], "s-rig0099");
    r3_legs();
}

fn r3_legs() {
    // AC7: reversible, recommended, why_user set, class none - one block.
    let rig = Rig::new(false);
    rig.question("q-rig02", None);
    let fires = eval_stop_in(&rig.cwd, &rig.journal, &rig.home, &rig.payload("done"));
    let nudges: Vec<&Fire> = fires
        .iter()
        .filter(|f| f.rule == "why_user_escape")
        .collect();
    assert_eq!(nudges.len(), 1, "the escape blocks once");
    assert!(nudges[0].reason.contains("why_user_escape"));
    assert!(nudges[0].reason.contains("fno inbox decide"));
    let fires = eval_stop_in(&rig.cwd, &rig.journal, &rig.home, &rig.payload("done"));
    assert!(
        !fires.iter().any(|f| f.rule == "why_user_escape"),
        "the next Stop allows"
    );

    // AC8: the same question whose escalate route declared a user-only
    // class allows.
    let rig = Rig::new(false);
    rig.question("q-rig03", Some(("s-rig-route8", "irreversible")));
    let fires = eval_stop_in(&rig.cwd, &rig.journal, &rig.home, &rig.payload("done"));
    assert!(
        !fires.iter().any(|f| f.rule == "why_user_escape"),
        "a user-only class escapes the escape check"
    );
}

/// The idle beat row a lead rule reads: two live workers that do not count,
/// a spawn gate with room, a pick offered and untaken, the reactive tag set.
fn idle_beat_row(rig: &Rig, node: &str) {
    let hour_ago = (chrono::Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
    rig.seed(json!({
            "ts": hour_ago,
            "type": "lead_checkin",
            "source": "loop",
            "data": {
                "scope": "e-63be",
                "holder_session": rig.session,
                "change": "beat legs: a seeded idle beat",
                "scope_live_workers": 2,
                "capacity_gate": "accepted",
                "reactive": true,
                "pick_offered": format!("fno agent spawn \"/fno:target {node}\""),
                "pick_node": node,
                "pick": null,
                "pick_line": format!(
                    "pick: fno agent spawn \"/fno:target {node}\" (answer with --pick \"<what you started>\")"
                ),
            },
        }));
}

/// A lead whose beat offered a pick the gate admitted is blocked, live
/// workers or none, and the block reason names the pick command it printed.
fn an_idle_lead_with_an_untaken_pick_is_blocked() {
    let rig = Rig::new(true);
    idle_beat_row(&rig, "x-idle1");
    let fires = eval_stop_in(&rig.cwd, &rig.journal, &rig.home, &rig.payload("done"));
    let blocks: Vec<&Fire> = fires
        .iter()
        .filter(|f| f.rule == "lead_idle_pick_unanswered")
        .collect();
    assert_eq!(blocks.len(), 1, "{fires:?}");
    let block = blocks.first().expect("the idle pick block fires");
    assert!(
        block.reason.contains("x-idle1"),
        "the reason names the pick command: {}",
        block.reason
    );
}

/// The same stop passes when the spawn gate refused the pick's start:
/// the refusal row for the pick's node, newer than the beat, is the
/// evidence that the idleness is the gate's, not the lead's.
fn a_spawn_gate_refusal_lets_the_idle_lead_stop() {
    let rig = Rig::new(true);
    idle_beat_row(&rig, "x-idle2");
    rig.seed(json!({
        "ts": crate::events::now_rfc3339(),
        "type": "agent_spawn_refused",
        "source": "daemon",
        "data": {
            "node": "x-idle2",
            "argv": ["spawn", "/fno:target x-idle2"],
            "exit_code": 6,
            "reason": "share cap: 2 of 2 slots held",
        },
    }));
    let fires = eval_stop_in(&rig.cwd, &rig.journal, &rig.home, &rig.payload("done"));
    assert!(
        !fires.iter().any(|f| f.rule == "lead_idle_pick_unanswered"),
        "a refused pick is not an untaken one: {fires:?}"
    );

    // A seat pick names a scope, not a node: the refused argv carries the
    // promote token, and that is the allow evidence.
    let rig = Rig::new(true);
    idle_beat_row(&rig, "x-eSeat");
    rig.seed(json!({
        "ts": crate::events::now_rfc3339(),
        "type": "agent_spawn_refused",
        "source": "daemon",
        "data": {
            "node": null,
            "argv": ["spawn", "--as", "thread", "--promote", "x-eSeat", "/fno:lead"],
            "exit_code": 6,
            "reason": "share cap: 2 of 2 slots held",
        },
    }));
    let fires = eval_stop_in(&rig.cwd, &rig.journal, &rig.home, &rig.payload("done"));
    assert!(
        !fires.iter().any(|f| f.rule == "lead_idle_pick_unanswered"),
        "a refused seat pick rides the argv token: {fires:?}"
    );
}

/// A beat whose pick was answered, whose gate reading failed (no verdict
/// key), or whose session holds no live team never blocks.
fn an_answered_pick_or_unread_gate_or_untitled_session_never_blocks() {
    let rig = Rig::new(true);
    rig.seed(json!({
        "ts": crate::events::now_rfc3339(),
        "type": "lead_checkin",
        "source": "loop",
        "data": {
            "scope": "e-63be",
            "holder_session": rig.session,
            "change": "beat legs: a seeded idle beat",
            "capacity_gate": "accepted",
            "reactive": true,
            "pick_offered": "fno agent spawn \"/fno:target x-idle3\"",
            "pick_node": "x-idle3",
            "pick": "started the worker",
            "pick_line": "pick: fno agent spawn \"/fno:target x-idle3\"",
        },
    }));
    let fires = eval_stop_in(&rig.cwd, &rig.journal, &rig.home, &rig.payload("done"));
    assert!(
        !fires.iter().any(|f| f.rule == "lead_idle_pick_unanswered"),
        "an answered pick is work started: {fires:?}"
    );

    let rig = Rig::new(true);
    rig.seed(json!({
        "ts": crate::events::now_rfc3339(),
        "type": "lead_checkin",
        "source": "loop",
        "data": {
            "scope": "e-63be",
            "holder_session": rig.session,
            "change": "beat legs: a seeded idle beat",
            "reactive": true,
            "pick_offered": "fno agent spawn \"/fno:target x-idle4\"",
            "pick_node": "x-idle4",
            "pick": null,
        },
    }));
    let fires = eval_stop_in(&rig.cwd, &rig.journal, &rig.home, &rig.payload("done"));
    assert!(
        !fires.iter().any(|f| f.rule == "lead_idle_pick_unanswered"),
        "an unread gate never blocks: {fires:?}"
    );

    let rig = Rig::new(false);
    idle_beat_row(&rig, "x-idle5");
    let fires = eval_stop_in(&rig.cwd, &rig.journal, &rig.home, &rig.payload("done"));
    assert!(
        !fires.iter().any(|f| f.rule == "lead_idle_pick_unanswered"),
        "an untitled session holds no scope to idle: {fires:?}"
    );
}

/// The idle-pick row's legs, run beside the other rule legs from the
/// engine test: block, refusal-evidence, and the never-block arms.
fn idle_pick_legs() {
    an_idle_lead_with_an_untaken_pick_is_blocked();
    a_spawn_gate_refusal_lets_the_idle_lead_stop();
    an_answered_pick_or_unread_gate_or_untitled_session_never_blocks();
}

#[test]
fn an_ask_to_an_away_user_is_blocked_with_the_away_text() {
    let rig = Rig::new(true);
    let until = crate::provider_cap::now_epoch_secs() + 3600;
    std::fs::write(
        rig.home.root().join("user-away.json"),
        json!({"until_epoch": until, "set_epoch": until - 3600}).to_string(),
    )
    .unwrap();
    let ask = "Which do you want?\n1. Ship\n2. Hold";
    let fired: Vec<String> = eval_stop_in(&rig.cwd, &rig.journal, &rig.home, &rig.payload(ask))
        .into_iter()
        .map(|f| f.rule)
        .collect();
    assert!(
        fired.iter().any(|r| r == "chat_ask_while_away"),
        "{fired:?}"
    );
    assert!(!fired.iter().any(|r| r == "chat_ask_unfiled"), "{fired:?}");
}
