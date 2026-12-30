use super::*;

use crate::attention::project;

#[test]
fn an_answer_mints_the_operator_law_row_once() {
    let lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = std::env::temp_dir().join(format!(
        "arm-law-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let repo = tmp.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let home = crate::paths::AgentsHome::at(tmp.join("fno/agents"));
    let (saved_home, saved_fno) = (
        std::env::var("FNO_AGENT_HOME").ok(),
        std::env::var("FNO_HOME").ok(),
    );
    std::env::set_var("FNO_AGENT_HOME", tmp.join("fno/agents"));
    std::env::set_var("FNO_HOME", &tmp);
    let index = crate::provider_cap::questions_path(&home);
    let row = serde_json::json!({"ts": "2026-11-06T10:00:00Z", "type": "operator_question", "source": "test",
            "data": {"question_id": "q-law", "question": "PR 81 paint approval: merge as painted?",
            "cwd": repo.display().to_string(), "node": "x-law",
            "options": [{"n": 1, "text": "Merge as painted"}, {"n": 2, "text": "Hold for changes"}]}});
    crate::event_store::append_envelope(&index, &row.to_string(), None).unwrap();
    let answer = crate::attention_file::FileAnswer::Option(1);
    let (receipt, superseded) = append_answer_row_stamped(
        &home,
        "q-law",
        "mux",
        &answer,
        None,
        "mux_board",
        "arm",
        "mux-board",
        None,
        Lane::Proven,
    )
    .unwrap();
    assert!(receipt.contains("option 1"), "{receipt}");
    assert!(!superseded);
    // The in-append mint is silent on failure, so the direct call names
    // any mint error this fixture can hit.
    mint_answer_law_row(&home, "q-law", &answer, None, "mux-board", None, true)
        .expect("direct mint failed");
    let decisions_path = crate::decision_index::default_state_path("decisions.jsonl");
    // The mirror commits through the store twin, so read the same layer
    // the door's own tests read, never the raw bytes.
    let decisions = crate::event_store::journal_text(&decisions_path, &["operator_decision"]);
    let rows: Vec<Value> = decisions
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let law = rows
        .iter()
        .find(|r| r["data"]["authority_source"] == "operator")
        .unwrap_or_else(|| panic!("no operator law row in {decisions_path:?}: {rows:?}"));
    assert_eq!(law["data"]["question_id"], "q-law");
    assert_eq!(law["data"]["subject"], "x-law");
    assert_eq!(law["data"]["decision"], "Merge as painted");
    assert_eq!(law["data"]["trace"]["parent_span_id"], "q-law");
    let (_, again_won) = append_answer_row_stamped(
        &home,
        "q-law",
        "mux",
        &answer,
        None,
        "mux_board",
        "arm",
        "mux-board",
        None,
        Lane::Proven,
    )
    .unwrap();
    assert!(again_won, "a second append reads superseded");
    let after = crate::event_store::journal_text(&decisions_path, &["operator_decision"]);
    let law_count = after
        .lines()
        .filter(|l| l.contains("operator_decision"))
        .count();
    let before_count = decisions
        .lines()
        .filter(|l| l.contains("operator_decision"))
        .count();
    assert_eq!(
        law_count, before_count,
        "no second law row on a superseded append"
    );
    // Notes ride beside the option pick: the ruling text renders both.
    let row2 = serde_json::json!({"ts": "2026-11-06T10:05:00Z", "type": "operator_question", "source": "test",
            "data": {"question_id": "q-law-notes", "question": "PR 81 paint approval: merge as painted?",
            "cwd": repo.display().to_string(), "node": "x-law",
            "options": [{"n": 1, "text": "Merge as painted"}, {"n": 2, "text": "Hold for changes"}]}});
    crate::event_store::append_envelope(&index, &row2.to_string(), None).unwrap();
    let notes_answer = crate::attention_file::FileAnswer::Option(2);
    let (_, notes_won) = append_answer_row_stamped(
        &home,
        "q-law-notes",
        "mux",
        &notes_answer,
        Some("keep the paint"),
        "mux_board",
        "arm",
        "mux-board",
        None,
        Lane::Proven,
    )
    .unwrap();
    assert!(!notes_won);
    let with_notes = crate::event_store::journal_text(&decisions_path, &["operator_decision"]);
    let notes_law = with_notes
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|r| r.pointer("/data/question_id").and_then(Value::as_str) == Some("q-law-notes"))
        .unwrap_or_else(|| panic!("no notes law row: {with_notes}"));
    assert_eq!(
        notes_law.pointer("/data/decision").and_then(Value::as_str),
        Some("Hold for changes - notes: keep the paint")
    );
    match saved_home {
        Some(v) => std::env::set_var("FNO_AGENT_HOME", v),
        None => std::env::remove_var("FNO_AGENT_HOME"),
    }
    match saved_fno {
        Some(v) => std::env::set_var("FNO_HOME", v),
        None => std::env::remove_var("FNO_HOME"),
    }
    drop(lock);
    std::fs::remove_dir_all(&tmp).ok();
}

/// The two steps the daemon takes over a page a worker can edit: record the
/// tick, then replay it through the clear door.
#[test]
fn a_replayed_page_edit_closes_the_question_as_unproven() {
    let env = crate::law_match::scope_tests::DoorEnv::new();
    let root = crate::paths::DeclaredRoot::declare_held("arm-page-");
    let home = crate::paths::AgentsHome::from_env();
    let repo = root.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let index = crate::provider_cap::questions_path(&home);
    let data = serde_json::json!({"question_id": "q-page", "question": "Merge it?",
        "asker": "w1", "cwd": repo.display().to_string(),
        "subject": "merge-grant:footnote#2739@a29b38c37b18e737eaf850e8765920498287cabf",
        "options": [{"n": 1, "text": "Merge it now"}, {"n": 2, "text": "Hold"}]});
    let row = serde_json::json!({"ts": "2026-12-23T10:00:00Z", "type": "operator_question",
        "source": "test", "data": data.clone()});
    crate::event_store::append_envelope(&index, &row.to_string(), None).unwrap();
    let item = crate::attention::question_item(&data, "").unwrap();
    RealIo::new(&repo)
        .record(&item, "questions", &FileAnswer::Option(1))
        .unwrap();
    let graph = crate::graph_get::default_graph_path();

    let result = crate::question_clear::run_clear(&crate::question_clear::ClearRequest {
        ids: vec!["q-page".into()],
        answer: Some("Merge it now".into()),
        cap: crate::question_intake::QUESTION_CAP,
        provenance: serde_json::json!({"decided_by": "operator", "authority_source": "operator"}),
        closed_by: None,
        closed_via_succession: None,
        ground: None,
        caller: Some(crate::question_clear::ClearCaller::default()),
        home: Some(home),
        proven: false,
        journal_path: crate::paths::events_path(&repo),
        index_path: index,
        decisions_path: crate::decision_index::default_state_path("decisions.jsonl"),
        graph: graph.clone(),
        repo_root: repo,
    });

    assert_eq!(result.closed.len(), 1, "{:?}", result.lines);
    let told = result.deliveries.first().expect("the asker is told");
    assert_eq!(
        told.caveat,
        Some(crate::question_clear::Caveat::Unproven),
        "{:?}",
        result.lines
    );
    let store = crate::backlog::api::Store::new(&graph);
    let decisions = crate::backlog::api::decisions(&store, None, None).unwrap();
    assert_eq!(decisions.len(), 1, "{decisions:?}");
    let row = decisions.first().unwrap();
    assert!(crate::decision_index::is_unproven(row), "{row}");
    assert_ne!(
        row.pointer("/decided_by").and_then(Value::as_str),
        Some("operator")
    );
    assert_eq!(
        row.pointer("/subject").and_then(Value::as_str),
        Some("question:q-page"),
        "no grant"
    );
    assert!(!env.0.path().join("trust/trust.db").exists());
}

#[test]
fn an_applied_peer_answer_records_no_law_row() {
    // The bus's apply lane receives an answer another machine gave: that
    // machine minted the ruling, and the decisions share delivers it. The
    // receiving seam writes the answer row only.
    let lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = std::env::temp_dir().join(format!(
        "arm-peer-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let repo = tmp.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let home = crate::paths::AgentsHome::at(tmp.join("fno/agents"));
    let (saved_home, saved_fno) = (
        std::env::var("FNO_AGENT_HOME").ok(),
        std::env::var("FNO_HOME").ok(),
    );
    std::env::set_var("FNO_AGENT_HOME", tmp.join("fno/agents"));
    std::env::set_var("FNO_HOME", &tmp);
    let index = crate::provider_cap::questions_path(&home);
    let row = serde_json::json!({"ts": "2026-11-08T01:27:20Z", "type": "operator_question", "source": "test",
            "data": {"question_id": "q-peer", "question": "PR 81 paint approval: merge as painted?",
            "cwd": repo.display().to_string(), "node": "x-peer",
            "options": [{"n": 1, "text": "Merge as painted"}, {"n": 2, "text": "Hold for changes"}]}});
    crate::event_store::append_envelope(&index, &row.to_string(), None).unwrap();
    let (_, superseded) = append_answer_row_stamped(
        &home,
        "q-peer",
        "peer:hostb",
        &crate::attention_file::FileAnswer::Option(1),
        None,
        "sink",
        "question_bus",
        "m-B",
        None,
        Lane::Elsewhere,
    )
    .unwrap();
    assert!(!superseded);
    let answers = crate::event_store::journal_text(&index, &["attention_answer"]);
    assert!(answers.contains("\"item_id\":\"q-peer\""), "{answers}");
    let decisions_path = crate::decision_index::default_state_path("decisions.jsonl");
    let decisions = crate::event_store::journal_text(&decisions_path, &["operator_decision"]);
    assert!(
        !decisions.contains("operator_decision"),
        "a received answer must not mint a ruling: {decisions}"
    );
    match saved_home {
        Some(v) => std::env::set_var("FNO_AGENT_HOME", v),
        None => std::env::remove_var("FNO_AGENT_HOME"),
    }
    match saved_fno {
        Some(v) => std::env::set_var("FNO_HOME", v),
        None => std::env::remove_var("FNO_HOME"),
    }
    drop(lock);
    std::fs::remove_dir_all(&tmp).ok();
}
/// One not-ready question with a live asker: every context field but
/// `unknowns` is present, so `missing` names exactly one field.
fn not_ready_items() -> Vec<AttentionItem> {
    let row = r#"{"ts":"2026-09-18T12:00:00Z","type":"operator_question","source":"test","data":{"question_id":"q-nr","question":"Which?","ask":"pick","session_id":"s1","cwd":"/repo/fno","node":"x-aaaa","asker":"worker-1","options":[{"n":1,"text":"A","next":"x"},{"n":2,"text":"B","next":"y"}],"context":{"blocked_because":"two repairs are Python edits","options_rationale":"the readings leads acted on","recommendation":{"option":1,"why":"narrowest"},"reversible":"costly","cost_if_wrong":"allowance drops","meanwhile":"stops"}}}"#;
    project(row, &[], "", 0)
}

fn bounce_dir(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "attention-bounce-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

#[test]
fn ac3_err_a_spent_budget_defers_the_eligible_item() {
    // AC3-ERR: past the beat deadline the bounce sends nothing and
    // reports the eligible item as deferred.
    let items = not_ready_items();
    let dir = bounce_dir("budget");
    std::fs::create_dir_all(&dir).unwrap();
    let spent = std::time::Instant::now() - std::time::Duration::from_secs(1);
    let deferred = bounce_not_ready_with(&items, &dir, spent, &|_a, _b| {
        panic!("a spent budget must not send");
    });
    assert_eq!(deferred, 1);
    assert!(!dir.join("bounced.json").exists(), "nothing was sent");
}

#[test]
fn the_bounce_names_the_amend_door_that_works() {
    // The old body said "re-ask ... or clear it", and both doors
    // refused the asker. The mail must name doors that open.
    let items = not_ready_items();
    let dir = bounce_dir("amend-door");
    std::fs::create_dir_all(&dir).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let bodies: std::cell::RefCell<Vec<String>> = std::cell::RefCell::new(Vec::new());
    let send = |_a: &str, body: &str| {
        bodies.borrow_mut().push(body.to_string());
        true
    };
    let deferred = bounce_not_ready_with(&items, &dir, deadline, &send);
    let mut bodies = bodies.into_inner();
    assert_eq!(deferred, 0);
    assert_eq!(bodies.len(), 1);
    let body = bodies.pop().expect("one bounce body");
    let args = bounce_args("worker-1", &body);
    let automatic = args.windows(2).any(|w| w == ["--origin", "scheduler"]);
    assert!(automatic, "a pause must hold it: {args:?}");
    assert!(
        body.contains("amends the open question in place"),
        "the mail names the amend door: {}",
        body
    );
    assert!(
        body.contains("fno inbox outstanding clear"),
        "the mail names the withdrawal form: {}",
        body
    );
}

/// In-memory IO for the tick body tests.
struct MemIo {
    files: std::collections::BTreeMap<PathBuf, String>,
    broken_routing: bool,
    arm: Option<String>,
}

impl Default for MemIo {
    fn default() -> Self {
        MemIo {
            files: std::collections::BTreeMap::new(),
            broken_routing: false,
            arm: None,
        }
    }
}

impl MemIo {
    fn path_of(&self, needle: &str) -> Option<PathBuf> {
        self.files
            .keys()
            .find(|p| p.to_string_lossy().contains(needle))
            .cloned()
    }
}

impl SinkIo for MemIo {
    fn read(&mut self, path: &Path) -> std::io::Result<String> {
        self.files
            .get(path)
            .cloned()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "absent"))
    }
    fn write_atomic(&mut self, path: &Path, content: &str) -> std::io::Result<()> {
        self.files.insert(path.to_path_buf(), content.to_string());
        Ok(())
    }
    fn create_new(&mut self, path: &Path, content: &str) -> std::io::Result<bool> {
        if self.files.contains_key(path) {
            return Ok(false);
        }
        self.files.insert(path.to_path_buf(), content.to_string());
        Ok(true)
    }
    fn rename(&mut self, from: &Path, to: &Path) -> std::io::Result<()> {
        let content = self
            .files
            .remove(from)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "absent"))?;
        self.files.insert(to.to_path_buf(), content);
        Ok(())
    }

    fn remove(&mut self, path: &Path) -> std::io::Result<()> {
        self.files.remove(path);
        Ok(())
    }

    fn arm_id(&mut self) -> Option<String> {
        self.arm.clone()
    }
    fn list_md(&mut self, dir: &Path) -> Vec<PathBuf> {
        self.files
            .keys()
            .filter(|p| {
                p.parent() == Some(dir) && p.extension().and_then(|e| e.to_str()) == Some("md")
            })
            .cloned()
            .collect()
    }
    fn path_exists(&mut self, path: &Path) -> bool {
        self.files.contains_key(path)
    }
    fn route(&mut self, _item: &AttentionItem) -> Result<Routing, String> {
        if self.broken_routing {
            Err("attention_route: graph unreadable (test)".to_string())
        } else {
            Ok(Routing::default())
        }
    }
    fn record(
        &mut self,
        _item: &AttentionItem,
        _sink: &str,
        _answer: &FileAnswer,
    ) -> Result<String, String> {
        Ok("Recorded: option 1 (file)".to_string())
    }
    fn clear(&mut self, _id: &str, _answer_text: &str) -> Result<String, String> {
        Ok(String::new())
    }
    fn notify(&mut self, _title: &str, _body: &str) {}
}

#[test]
fn a_lost_copy_of_an_open_question_is_a_false_close_and_goes() {
    let dir = tempfile::tempdir().unwrap();
    let mut io = MemIo::default();
    let done = dir.path().join("done");
    let lost = |id: &str| {
        close_page(
            &render_page(&ready_item(id, "question"), &Routing::default()),
            "closed",
            "",
            "2026-10-22T05:00:00Z",
            LOST_BY,
            "Recorded: lost",
        )
    };
    io.files.insert(done.join("q-open-26.md"), lost("q-open"));
    io.files.insert(done.join("q-gone.md"), lost("q-gone"));
    // A copy from another machine keeps its bare id open too.
    let mut copy = ready_item("q-0000beef@mac2", "question");
    copy.host = Some("mac2".to_string());
    io.files
        .insert(done.join("q-0000beef-3.md"), lost("q-0000beef"));
    let items = [ready_item("q-open", "question"), copy];
    let closes = HashMap::new();
    let mut state = HashMap::new();
    tick_pages(
        &items,
        &closes,
        &HashSet::new(),
        dir.path(),
        &mut state,
        1000,
        DEFAULT_SETTLE_SECS,
        &mut io,
    );
    assert!(!io.files.contains_key(&done.join("q-open-26.md")));
    assert!(!io.files.contains_key(&done.join("q-0000beef-3.md")));
    assert!(
        io.files.contains_key(&done.join("q-gone.md")),
        "a closed id keeps its copy"
    );
    let index = io.files.get(&dir.path().join("questions.md")).unwrap();
    assert!(!index.contains("q-open-26"), "{index}");
}

fn ready_item(id: &str, kind: &str) -> AttentionItem {
    let mut item = not_ready_items().remove(0);
    item.id = id.to_string();
    item.kind = kind.to_string();
    item.ready = true;
    item.missing.clear();
    item
}

#[test]
fn ac4_hp_two_questions_deliver_two_pages_and_an_index() {
    let dir = tempfile::tempdir().unwrap();
    let mut io = MemIo::default();
    let items = vec![
        ready_item("q-a1", "question"),
        ready_item("q-b2", "question"),
    ];
    let mut state = HashMap::new();
    let t = tick_pages(
        &items,
        &HashMap::new(),
        &HashSet::new(),
        dir.path(),
        &mut state,
        1000,
        120,
        &mut io,
    );
    assert_eq!(t.delivered, 2, "AC4-HP");
    assert_eq!(t.acted(), 2);
    assert!(io.path_of("q-a1").is_some());
    assert!(io.path_of("q-b2").is_some());
    // The second beat writes nothing new (AC4-EDGE).
    let before: std::collections::BTreeMap<_, _> = io.files.clone();
    let t2 = tick_pages(
        &items,
        &HashMap::new(),
        &HashSet::new(),
        dir.path(),
        &mut state,
        1030,
        120,
        &mut io,
    );
    assert_eq!(t2.delivered, 0, "AC4-EDGE: no second page");
    assert_eq!(before, io.files, "byte-identical across beats");
}

#[test]
fn ac4_err_unreadable_graph_delivers_nothing_and_names_the_skip() {
    let dir = tempfile::tempdir().unwrap();
    let mut io = MemIo {
        broken_routing: true,
        ..Default::default()
    };
    let items = vec![ready_item("q-a1", "question")];
    let mut state = HashMap::new();
    let t = tick_pages(
        &items,
        &HashMap::new(),
        &HashSet::new(),
        dir.path(),
        &mut state,
        1000,
        120,
        &mut io,
    );
    assert_eq!(t.delivered, 0, "AC4-ERR");
    assert_eq!(t.skip.as_deref(), Some("routing_unreadable"));
    assert_eq!(io.files.len(), 0);
}

#[test]
fn ac5_hp_ticked_option_settles_records_and_moves_to_done() {
    let dir = tempfile::tempdir().unwrap();
    let mut io = MemIo::default();
    let items = vec![ready_item("q-a1", "question")];
    let mut state = HashMap::new();
    tick_pages(
        &items,
        &HashMap::new(),
        &HashSet::new(),
        dir.path(),
        &mut state,
        1000,
        120,
        &mut io,
    );
    // The user ticks option 2; the hash changes, restarting the window.
    let path = io.path_of("q-a1").unwrap();
    let ticked = io.files[&path].replace("- [ ] 2.", "- [x] 2.");
    io.files.insert(path.clone(), ticked);
    // Younger than the settle window: nothing records (AC5-EDGE).
    let t2 = tick_pages(
        &items,
        &HashMap::new(),
        &HashSet::new(),
        dir.path(),
        &mut state,
        1050,
        120,
        &mut io,
    );
    assert_eq!(t2.recorded, 0, "AC5-EDGE");
    // Past the window: the answer records, the clear runs, the page
    // moves to done/.
    let t3 = tick_pages(
        &items,
        &HashMap::new(),
        &HashSet::new(),
        dir.path(),
        &mut state,
        1300,
        120,
        &mut io,
    );
    assert_eq!(t3.recorded, 1, "AC5-HP");
    assert_eq!(t3.closed, 1);
    assert!(
        io.path_of(&format!("done/q-a1")).is_some(),
        "moved to done/"
    );
    assert!(io.path_of("2026-").is_none(), "the open page moved away");
    let done_path = io.path_of("done/q-a1").unwrap();
    let (front, _) = parse_page(&io.files[&done_path]).unwrap();
    assert_eq!(front.status, "answered");
    assert_eq!(front.recorded_by.as_deref(), Some("file_edit"));
    assert_eq!(front.answer.as_deref(), Some("B"));
    // The index lists it under Done.
    let index_path = dir.path().join("questions.md");
    let index = io.files[&index_path].clone();
    assert!(index.contains("## Done"), "{index}");
    assert!(index.contains("[[q-a1|"), "{index}");
    let _declared = crate::paths::DeclaredRoot::declare("recovery_page_baseline");
    let mut io = MemIo::default();
    let mut items = vec![ready_item("q-history", "question")];
    let mut state = HashMap::new();
    tick_pages(
        &items,
        &HashMap::new(),
        &HashSet::new(),
        dir.path(),
        &mut state,
        1000,
        0,
        &mut io,
    );
    let page = io.path_of("q-history").unwrap();
    let baseline = io.files[&page].replace("- [ ] 2.", "- [x] 2.");
    io.files.insert(page.clone(), baseline.clone());
    let batch = "a".repeat(64);
    items[0].recovery_batch = Some(batch.clone());
    let store = crate::event_store::store_path(&crate::provider_cap::questions_path(
        &crate::paths::AgentsHome::from_env(),
    ));
    let recovery_dir = store
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("backups/state-recovery")
        .join(&batch);
    let snapshot = recovery_dir.join("sidecar-0");
    io.files.insert(snapshot.clone(), baseline.clone());
    io.files.insert(recovery_dir.join("snapshots.json"),json!([{"source":page,"snapshot":snapshot,"sha256":format!("{:x}",Sha256::digest(baseline.as_bytes()))}]).to_string());
    state.clear();
    for now in [1100, 1300] {
        let tick = tick_pages(
            &items,
            &HashMap::new(),
            &HashSet::new(),
            dir.path(),
            &mut state,
            now,
            0,
            &mut io,
        );
        assert_eq!(
            tick.acted(),
            0,
            "a restored page's historical tick records and delivers nothing"
        );
    }
    io.files.insert(
        page.clone(),
        baseline
            .replace("- [x] 2.", "- [ ] 2.")
            .replace("- [ ] 1.", "- [x] 1."),
    );
    tick_pages(
        &items,
        &HashMap::new(),
        &HashSet::new(),
        dir.path(),
        &mut state,
        1400,
        0,
        &mut io,
    );
    let tick = tick_pages(
        &items,
        &HashMap::new(),
        &HashSet::new(),
        dir.path(),
        &mut state,
        1500,
        0,
        &mut io,
    );
    assert_eq!(
        tick.recorded, 1,
        "a genuine new page answer remains actionable"
    );
    let repeated = tick_pages(
        &items,
        &HashMap::new(),
        &HashSet::new(),
        dir.path(),
        &mut state,
        1600,
        0,
        &mut io,
    );
    assert_eq!(repeated.recorded, 0, "the new answer records once");
}

#[test]
fn a_close_row_takes_its_question_off_the_published_index() {
    let root = tempfile::tempdir().unwrap();
    let questions = root.path().join("vault");
    let attention = crate::state_layout::place(root.path(), "attention");
    std::fs::create_dir_all(&questions).unwrap();
    std::fs::create_dir_all(&attention).unwrap();
    std::fs::write(
        attention.join("items.json"),
        json!({"questions_dir": questions}).to_string(),
    )
    .unwrap();
    let entry = |id: &str| IndexEntry {
        stem: format!("20261101-{id}-t-none"),
        id: id.to_string(),
        title: id.to_string(),
        kind: "question".to_string(),
        blocks: Vec::new(),
        lead: "none".to_string(),
        created: String::new(),
    };
    let index = questions.join("questions.md");
    std::fs::write(
        &index,
        render_index(&[entry("q-aaaaaaaa"), entry("q-bbbbbbbb")], &[]),
    )
    .unwrap();

    crate::provider_cap::append_questions_row(
        &root.path().join("questions.jsonl"),
        &json!({"ts": "2026-11-01T00:00:00Z", "type": "operator_question_closed",
                "source": "test", "data": {"question_id": "q-aaaaaaaa"}}),
    )
    .unwrap();

    let text = std::fs::read_to_string(index).unwrap();
    let (open, done) = text.split_once("## Done").unwrap();
    assert!(open.contains("## Open (1)"), "{text}");
    assert!(!open.contains("q-aaaaaaaa"), "{text}");
    assert!(open.contains("q-bbbbbbbb"), "{text}");
    assert!(done.contains("q-aaaaaaaa"), "{text}");
}
