use super::*;
use crate::attention::AttentionItem;
use std::path::PathBuf;

/// Four staged worlds, driven through tick_answers with a fake SinkIo.
struct FakeIo {
    posture: String,
    clears: usize,
}

impl crate::attention_arm::SinkIo for FakeIo {
    fn read(&mut self, _p: &Path) -> std::io::Result<String> {
        Ok(String::new())
    }
    fn write_atomic(&mut self, _p: &Path, _c: &str) -> std::io::Result<()> {
        Ok(())
    }
    fn create_new(&mut self, _p: &Path, _c: &str) -> std::io::Result<bool> {
        Ok(false)
    }
    fn rename(&mut self, _a: &Path, _b: &Path) -> std::io::Result<()> {
        Ok(())
    }
    fn list_md(&mut self, _d: &Path) -> Vec<PathBuf> {
        vec![]
    }
    fn path_exists(&mut self, _p: &Path) -> bool {
        false
    }
    fn route(&mut self, _i: &AttentionItem) -> Result<crate::attention_route::Routing, String> {
        Ok(Default::default())
    }
    fn record(
        &mut self,
        _i: &AttentionItem,
        _s: &str,
        _a: &crate::attention_file::FileAnswer,
    ) -> Result<String, String> {
        Ok(String::new())
    }
    fn clear(&mut self, _id: &str, _answer: &str) -> Result<String, String> {
        self.clears += 1;
        Ok(self.posture.clone())
    }
    fn remove(&mut self, _p: &Path) -> std::io::Result<()> {
        Ok(())
    }
    fn notify(&mut self, _t: &str, _b: &str) {}
}

fn ready_item(id: &str, harness: Option<&str>, sid: Option<&str>) -> AttentionItem {
    let item = AttentionItem {
        host: None,
        recovery_batch: None,
        id: id.into(),
        kind: "question".into(),
        title: "Which?".into(),
        body: None,
        project: String::new(),
        priority: "high".into(),
        created_at: String::new(),
        deadline: None,
        on_silence: None,
        class: None,
        blocks: vec!["x-1".into()],
        subject: None,
        asker: Some(crate::attention::Asker {
            handle: "w1".into(),
            session_id: sid.map(String::from),
            harness: harness.map(String::from),
            rank: None,
            live: None,
            reach: None,
            person: None,
        }),
        node: Some("x-1".into()),
        blocked_because: None,
        options_rationale: None,
        recommendation: None,
        options: vec![],
        unknowns: None,
        reversible: None,
        cost_if_wrong: None,
        meanwhile: None,
        ready: true,
        missing: vec![],
        state: "open".into(),
        settled: false,
        images: vec![],
        ..Default::default()
    };
    item
}

/// Append one answer row to the declared questions.jsonl.
fn record_answer(item_id: &str) {
    crate::attention_arm::append_answer_row(
        &crate::paths::AgentsHome::from_env(),
        item_id,
        "mux",
        &crate::attention_file::FileAnswer::Option(1),
        "sink",
        "needs_door",
        "mux",
    )
    .unwrap();
}

#[test]
fn ac3_hp_delivery_text_renders_option_text_plus_notes() {
    let _root = crate::paths::DeclaredRoot::declare("reply_notes_text_");
    let home = crate::paths::AgentsHome::from_env();
    crate::attention_arm::append_answer_row_stamped(
        &home,
        "q-notes",
        "peer:hostb",
        &crate::attention_file::FileAnswer::Option(2),
        Some("check legal first"),
        "sink",
        "question_bus",
        "m-B",
        None,
        crate::attention_arm::Lane::Elsewhere,
    )
    .unwrap();
    let (rows, delivered) =
        crate::attention_reply::fold_answer_rows(&[ready_item("q-notes", None, None)]).unwrap();
    assert!(delivered.is_empty());
    assert_eq!(
        rows,
        vec![(
            "q-notes".to_string(),
            "peer:hostb".to_string(),
            "option 2 - notes: check legal first".to_string(),
            false
        )]
    );
}

/// The declared root's questions.jsonl, read back.
fn journal() -> String {
    let home = crate::paths::AgentsHome::from_env();
    crate::event_store::journal_text(&crate::provider_cap::questions_path(&home), &[])
}

#[test]
fn ac2_edge_a_delivered_answer_never_reenters_the_ladder() {
    let _root = crate::paths::DeclaredRoot::declare("reply_delivered_skip");
    let items = vec![ready_item("q-done", None, Some("s1"))];
    record_answer("q-history");
    let mut io = FakeIo {
        posture: "outstanding: q-done answered; mail to w1: accepted-new-turn".into(),
        clears: 0,
    };
    let state_dir = tempfile::tempdir().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let runner = &|_argv: &[String]| (0, String::new(), String::new());
    sync_questions();
    let questions = crate::provider_cap::questions_path(&crate::paths::AgentsHome::from_env());
    let path = crate::event_store::store_path(&questions);
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute_batch("CREATE TABLE recovery_history(event_id TEXT PRIMARY KEY, batch TEXT NOT NULL); INSERT INTO recovery_history SELECT event_id, 'copy-batch' FROM events WHERE type='attention_answer';").unwrap();
    drop(db);
    let (historical, _) = tick_answers(
        &items,
        Path::new("."),
        state_dir.path(),
        deadline,
        &mut io,
        runner,
    );
    assert_eq!(historical, 0, "recovered answers start no delivery ladder");
    assert_eq!(io.clears, 0, "historical rows never clear a question");
    record_answer("q-done");
    let (acted1, _d1) = tick_answers(
        &items,
        Path::new("."),
        state_dir.path(),
        deadline,
        &mut io,
        runner,
    );
    assert_eq!(
        acted1,
        2,
        "clear + delivery: {acted1} journal={}",
        journal()
    );
    let (acted2, _d2) = tick_answers(
        &items,
        Path::new("."),
        state_dir.path(),
        deadline,
        &mut io,
        runner,
    );
    assert_eq!(
        acted2,
        0,
        "the delivered answer never re-enters: {}",
        journal()
    );
    assert_eq!(io.clears, 1, "no second clear");
}

#[test]
fn a_clear_that_wrote_nothing_resumes_once_never_lands() {
    // The door's already-closed posture says "nothing written": the clear
    // never calls that landed, and the same beat's ladder resumes the
    // asker - exactly one wake, and no rung=mail row at any point. The
    // resume-then-confirm arc itself is ac2's contract.
    let _root = crate::paths::DeclaredRoot::declare("reply_already_closed_once");
    let items = vec![ready_item("q-once", None, Some("s1"))];
    record_answer("q-once");
    let mut io = FakeIo {
        posture: String::new(),
        clears: 0,
    };
    let state_dir = tempfile::tempdir().unwrap();
    let resumes = std::rc::Rc::new(std::cell::Cell::new(0u32));
    let count = resumes.clone();
    // The resume argv is ["fno", "agent", "session", "resume", <sid>, ...]: the
    // word "resume" sits at index 3.
    let runner = move |argv: &[String]| {
        if argv.get(3).map(String::as_str) == Some("resume") {
            count.set(count.get() + 1);
        }
        (0, String::new(), String::new())
    };
    sync_questions();
    let (acted1, _d) = beat(&items, &mut io, &runner, state_dir.path());
    assert_eq!(io.clears, 1);
    assert_eq!(
        acted1, 1,
        "the clear acted; the resume is pending: {acted1}"
    );
    assert_eq!(resumes.get(), 1, "the empty posture never reads landed");
    assert!(
        !journal().contains("\"rung\":\"mail\""),
        "no landed row may ride an empty posture: {}",
        journal()
    );
    let states = load_states(state_dir.path());
    let state = states.get("q-once").expect("pending state kept");
    assert_eq!(state.outcome, "", "not terminal while nothing delivered");
}

#[test]
fn an_endpoint_delivery_row_never_reenters_the_ladder() {
    // The answer endpoint's accepted send writes the terminal row
    // itself: the ladder never clears, resumes or mails on top of it.
    let _root = crate::paths::DeclaredRoot::declare("reply_endpoint_row_skip");
    let items = vec![ready_item("q-row", None, Some("s1"))];
    record_answer("q-row");
    mark_endpoint_delivery(
        "q-row",
        "held",
        "the answer endpoint's own send accepted (typed (pane 3))",
        Some("s1"),
    );
    sync_questions();
    assert_eq!(delivered_outcome("q-row").as_deref(), Some("held"));
    assert_eq!(delivered_outcome("q-absent"), None);
    let mut io = FakeIo {
        posture: String::new(),
        clears: 0,
    };
    let state_dir = tempfile::tempdir().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let resumes = std::rc::Rc::new(std::cell::Cell::new(0u32));
    let count = resumes.clone();
    // The resume argv is ["fno", "agent", "session", "resume", <sid>, ...]: the
    // word "resume" sits at index 2, so the counter actually guards the
    // rung.
    let runner = move |argv: &[String]| {
        if argv.get(3).map(String::as_str) == Some("resume") {
            count.set(count.get() + 1);
        }
        (0, String::new(), String::new())
    };
    let (acted, _detail) = tick_answers(
        &items,
        Path::new("."),
        state_dir.path(),
        deadline,
        &mut io,
        &runner,
    );
    assert_eq!(acted, 0, "the endpoint's row is terminal: {acted}");
    assert_eq!(
        io.clears, 0,
        "the endpoint closed the door; no ladder clear"
    );
    assert_eq!(resumes.get(), 0, "no resume may ride on a delivered answer");
}

#[test]
fn ac2_edge_a_durable_receipt_resumes_and_confirms_by_transcript() {
    let _root = crate::paths::DeclaredRoot::declare("reply_edge_resumes_");
    let base = std::env::temp_dir().join(format!("reply-transcripts-{}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    let sid = "01234567-89ab-cdef-0123-456789abcdef";
    let proj = base.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(
        proj.join(format!("{sid}.jsonl")),
        "{\"text\":\"unrelated turn before the resume\"}\n",
    )
    .unwrap();
    std::env::set_var(crate::claude_drive::PROJECTS_DIR_ENV, &base);
    let items = vec![ready_item("q-edge", Some("claude"), Some(sid))];
    record_answer("q-edge");
    let mut io = FakeIo {
        posture: "outstanding: q-edge answered; mail to w1: queued (durable)".into(),
        clears: 0,
    };
    let resumed = std::sync::atomic::AtomicUsize::new(0);
    let resumed_ref = &resumed;
    let staged = move |argv: &[String]| -> (i32, String, String) {
        if argv.get(3).map(String::as_str) == Some("resume") {
            resumed_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            assert_eq!(
                &argv[argv.len() - 2..],
                &["--from-name".to_string(), "fno/questions".to_string()],
                "{argv:?}"
            );
        }
        (0, String::new(), String::new())
    };
    let _ = &staged;
    let state_dir = tempfile::tempdir().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let (acted1, _d1) = tick_answers(
        &items,
        Path::new("."),
        state_dir.path(),
        deadline,
        &mut io,
        &staged,
    );
    assert_eq!(
        resumed.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "one resume"
    );
    assert_eq!(acted1, 1, "the clear acted; the resume is pending");
    // The second beat: the resumed session lands its turn, appending the
    // answer (with the question id) after the offset the resume saved.
    {
        use std::io::Write as _;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(proj.join(format!("{sid}.jsonl")))
            .unwrap();
        f.write_all(b"{\"text\":\"Answer to your question q-edge: yes\"}\n")
            .unwrap();
    }
    let (acted2, _d2) = tick_answers(
        &items,
        Path::new("."),
        state_dir.path(),
        deadline,
        &mut io,
        &staged,
    );
    assert_eq!(
        resumed.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "no second resume"
    );
    assert_eq!(acted2, 1, "the confirm lands the delivery row");
    let j = journal();
    assert!(j.contains("\"rung\":\"resume\""), "{j}");
    assert!(j.contains("\"outcome\":\"confirmed\""), "{j}");
}

/// Stage one transcript under PROJECTS_DIR_ENV the way ac2 does, and
/// return the staging base so a test can append rows between beats.
fn staged_transcript(tag: &str, sid: &str, pre: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!("reply-{tag}-{}", std::process::id()));
    let proj = base.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join(format!("{sid}.jsonl")), pre).unwrap();
    std::env::set_var(crate::claude_drive::PROJECTS_DIR_ENV, &base);
    base
}

fn append_transcript(base: &Path, sid: &str, row: &str) {
    use std::io::Write as _;
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(base.join("proj").join(format!("{sid}.jsonl")))
        .unwrap();
    f.write_all(row.as_bytes()).unwrap();
}

/// Backdate one persisted ladder field, the way the 300 s windows are
/// crossed in tests without sleeping.
fn backdate(state_dir: &Path, item_id: &str, edit: impl FnOnce(&mut ReplyState)) {
    let mut states = load_states(state_dir);
    edit(states.get_mut(item_id).expect("state kept"));
    save_states(state_dir, &states);
}

/// One staged beat: the common tick_answers arguments, fresh deadline.
fn beat(
    items: &[AttentionItem],
    io: &mut FakeIo,
    runner: &dyn Fn(&[String]) -> (i32, String, String),
    state_dir: &std::path::Path,
) -> (u64, Vec<String>) {
    tick_answers(
        items,
        Path::new("."),
        state_dir,
        std::time::Instant::now() + std::time::Duration::from_secs(60),
        io,
        runner,
    )
}

fn sync_questions() {
    let questions = crate::provider_cap::questions_path(&crate::paths::AgentsHome::from_env());
    crate::event_store::sync(&questions).unwrap();
}

#[test]
fn a_composer_park_confirms_then_redelivers_then_alerts() {
    // The dropped-board-answer specimens: a weak receipt (parked) read
    // landed while the thread never showed the answer. Confirm, then
    // re-deliver, then alert.
    let _root = crate::paths::DeclaredRoot::declare("reply_weak_arc");
    let sid = "01234567-89ab-cdef-0123-456789abcdef";
    let base = staged_transcript(
        "arc",
        sid,
        "{\"text\":\"the asker's own turn before the clear\"}\n",
    );
    let items = vec![ready_item("q-park", Some("claude"), Some(sid))];
    record_answer("q-park");
    sync_questions();
    let mut io = FakeIo {
        posture: "outstanding: q-park answered; mail to w1: parked (composer)".into(),
        clears: 0,
    };
    let resumed = std::sync::atomic::AtomicUsize::new(0);
    let r = &resumed;
    let runner = move |argv: &[String]| -> (i32, String, String) {
        if argv.get(3).map(String::as_str) == Some("resume") {
            r.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        (0, String::new(), String::new())
    };
    let state_dir = tempfile::tempdir().unwrap();
    let (acted1, _d) = beat(&items, &mut io, &runner, state_dir.path());
    assert_eq!(io.clears, 1);
    assert_eq!(acted1, 1, "the clear acted; nothing delivered yet");
    assert!(
        !journal().contains("\"rung\":\"mail\""),
        "a parked receipt never reads landed: {}",
        journal()
    );
    let states = load_states(state_dir.path());
    let state = states.get("q-park").expect("pending state kept");
    assert_eq!(state.outcome, "", "not terminal while nothing confirmed");
    // The confirm window closes empty: the resume re-delivers once.
    backdate(state_dir.path(), "q-park", |s| {
        s.mailed_at = Some(now_secs().saturating_sub(CONFIRM_WINDOW_S + 5));
    });
    let (acted2, _d) = beat(&items, &mut io, &runner, state_dir.path());
    assert_eq!(
        resumed.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "one resume re-delivery"
    );
    assert_eq!(acted2, 0, "the resume ran; nothing delivered yet");
    assert!(!journal().contains("\"rung\":\"mail\""), "{}", journal());
    // The resume's own window closes with no marker: the alert rung.
    backdate(state_dir.path(), "q-park", |s| {
        s.resumed_at = Some(now_secs().saturating_sub(CONFIRM_WINDOW_S + 5));
    });
    let (acted3, _d) = beat(&items, &mut io, &runner, state_dir.path());
    assert_eq!(
        resumed.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "no second resume"
    );
    assert_eq!(acted3, 1, "the alert rung commits the row");
    let j = journal();
    assert!(
        j.contains("\"rung\":\"team\"") || j.contains("\"rung\":\"none\""),
        "the arc ends on an alert rung: {j}"
    );
    assert!(
        !j.contains("\"outcome\":\"landed\""),
        "the parked answer never reads landed: {j}"
    );
    let _ = base;
}

#[test]
fn a_parked_receipt_confirms_when_the_answer_shows_in_the_transcript() {
    // The mail leg landed inside the window (the marker appears in the
    // asker's transcript after the pre-clear offset): rung mail reads
    // confirmed, and no resume rides on top.
    let _root = crate::paths::DeclaredRoot::declare("reply_weak_confirm");
    let sid = "01234567-89ab-cdef-0123-456789abcdef";
    let base = staged_transcript(
        "confirm",
        sid,
        "{\"text\":\"the asker's own turn before the clear\"}\n",
    );
    let items = vec![ready_item("q-show", Some("claude"), Some(sid))];
    record_answer("q-show");
    sync_questions();
    let mut io = FakeIo {
        posture: "outstanding: q-show answered; mail to w1: parked (composer)".into(),
        clears: 0,
    };
    let resumed = std::sync::atomic::AtomicUsize::new(0);
    let r = &resumed;
    let runner = move |argv: &[String]| -> (i32, String, String) {
        if argv.get(3).map(String::as_str) == Some("resume") {
            r.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        (0, String::new(), String::new())
    };
    let state_dir = tempfile::tempdir().unwrap();
    let (acted1, _d) = beat(&items, &mut io, &runner, state_dir.path());
    assert_eq!(io.clears, 1);
    assert_eq!(acted1, 1);
    assert_eq!(resumed.load(std::sync::atomic::Ordering::SeqCst), 0);
    append_transcript(
        &base,
        sid,
        "{\"text\":\"Answer to your question q-show: yes\"}\n",
    );
    let (acted2, _d) = beat(&items, &mut io, &runner, state_dir.path());
    assert_eq!(
        resumed.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "no resume rides a confirmed mail leg"
    );
    assert_eq!(acted2, 1, "the confirm commits the row");
    let j = journal();
    assert!(j.contains("\"rung\":\"mail\""), "{j}");
    assert!(j.contains("\"outcome\":\"confirmed\""), "{j}");
}

#[test]
fn a_weak_receipt_without_a_session_never_reads_landed() {
    // No session facts: nothing can ever confirm or resume, so the weak
    // receipt goes straight to the alert rung instead of reading landed.
    let _root = crate::paths::DeclaredRoot::declare("reply_weak_nosess");
    let items = vec![ready_item("q-nosess", None, None)];
    record_answer("q-nosess");
    sync_questions();
    let mut io = FakeIo {
        posture: "outstanding: q-nosess answered; mail to w1: injected".into(),
        clears: 0,
    };
    let state_dir = tempfile::tempdir().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let runner = &|_argv: &[String]| (0, String::new(), String::new());
    let (acted1, _d1) = tick_answers(
        &items,
        Path::new("."),
        state_dir.path(),
        deadline,
        &mut io,
        runner,
    );
    assert_eq!(io.clears, 1);
    assert_eq!(acted1, 2, "the clear and the alert rung both acted");
    let j = journal();
    assert!(
        !j.contains("\"rung\":\"mail\""),
        "an unconfirmable answer never reads landed: {j}"
    );
    let states = load_states(state_dir.path());
    let state = states.get("q-nosess").expect("terminal state kept");
    assert_eq!(state.outcome, "failed", "the no-team alert arc: {state:?}");
}

#[test]
fn the_confirm_scan_matches_the_board_label_form() {
    // resume_message carries numbers::display(id); a scan keyed on the
    // raw id alone never confirms on a numbered board.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.jsonl");
    std::fs::write(&path, "{\"text\":\"Answer to your question Q77: yes\"}\n").unwrap();
    assert!(confirm_marker_forms(&path, "q-abcdef", "Q77", 0));
    assert!(!confirm_marker_forms(&path, "q-abcdef", "q-abcdef", 0));
    std::fs::write(&path, "{\"text\":\"raw q-abcdef surfaces too\"}\n").unwrap();
    assert!(confirm_marker_forms(&path, "q-abcdef", "Q77", 0));
}
