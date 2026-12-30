use super::*;
use crate::law_match::scope_tests::DoorEnv;

#[test]
fn attended_decide_with_no_stated_authority_records_law() {
    let lane = |by, auth, origin| attended_provenance(by, auth, origin).authority_source;
    assert_eq!(lane(None, None, None).as_deref(), Some("operator"));
    assert_eq!(
        lane(None, None, Some("operator")).as_deref(),
        Some("operator")
    );
    assert_eq!(lane(None, Some("role"), None).as_deref(), Some("role"));
    assert_eq!(lane(Some("robin"), None, None), None);
    assert_eq!(lane(None, None, Some("scheduler")), None);
    let p = attended_provenance(None, None, None);
    let row = json!({
        "subject": "fb-b44f",
        "decided_by": p.decided_by,
        "authority_source": p.authority_source,
        "ts": now_iso(),
    });
    assert!(crate::decision_index::is_law(&row), "{row}");
}

// -------------------------------------------------------------------
// The decide door: injected-identity unit tests (the parity goldens
// pin the identity-independent CLI answers; these pin the lanes).
// -------------------------------------------------------------------

/// A parsed decide argv.
fn decide_argv(parts: &[&str]) -> DecideDoor {
    let mut argv: Vec<String> = parts.iter().map(|s| s.to_string()).collect();
    if !argv.iter().any(|a| a == "--audience") {
        argv.extend(["--audience".to_string(), "internal".to_string()]);
    }
    parse_decide_door(&argv).expect("parses")
}

/// Save one node into the env's graph so a subject can resolve.
fn save_node(graph: &std::path::Path, id: &str, slug: &str) {
    let mut connection = crate::backlog::open(graph).expect("opens");
    let node = crate::backlog::model::Node::from_json(&serde_json::json!({
        "id": id,
        "slug": slug,
        "title": "Node",
        "type": "feature",
        "status": "ready",
        "priority": "p2",
    }))
    .expect("node json");
    crate::backlog::nodes::save(&mut connection, &node).expect("saves");
}

#[test]
fn decide_agent_supersede_of_a_law_row_refuses_and_records_nothing() {
    let env = DoorEnv::new();
    crate::paths::pin_test_claims_root(env.0.path());
    // Seed an operator law row through the same stores the door writes.
    let envelope = serde_json::json!({
        "ts": now_iso(),
        "type": "operator_decision",
        "source": "target",
        "data": {
            "decision_id": "d-0aa0aa0a",
            "decision": "The operator owns durable policy.",
            "subject": "file-budget",
            "authority_source": "operator",
            "graduation": {"kind": "guidance"},
        },
    });
    let line = envelope.to_string();
    crate::event_store::append_envelope(&decisions_jsonl_path(), &line, None).expect("index");
    crate::backlog::api::decision_record(
        &crate::backlog::api::Store::new(&crate::graph_get::default_graph_path()),
        envelope,
    )
    .expect("db");
    let before = all_decision_rows().expect("reads").0.len();
    let code = decide_door_write(
        decide_argv(&["x-n1", "Override", "--supersedes", "d-0aa0aa0a"]),
        DecideIdentity::Forced(Some("cl-test1")),
    );
    assert_eq!(code, 3);
    let after = all_decision_rows().expect("reads").0.len();
    assert_eq!(after, before, "nothing recorded on a refused write");
}

#[test]
fn decide_bad_authority_and_graduation_refuse_before_any_write() {
    let env = DoorEnv::new();
    crate::paths::pin_test_claims_root(env.0.path());
    assert_eq!(
        decide_door_write(
            decide_argv(&["x-n1", "do it", "--authority", "lead"]),
            DecideIdentity::Forced(None),
        ),
        2
    );
    assert_eq!(
        decide_door_write(
            decide_argv(&["x-n1", "do it", "--graduation", "banana"]),
            DecideIdentity::Forced(None),
        ),
        2
    );
    assert!(all_decision_rows().is_err(), "no store was ever created");
}

#[test]
fn decide_agent_ruling_on_a_review_refused_subject_refuses_and_records_nothing() {
    let env = DoorEnv::new();
    crate::paths::pin_test_claims_root(env.0.path());
    // Only the user's lane lifts a refused review record, so an agent row
    // here would be a ruling no merge gate reads. The door refuses before
    // any write and points at the ask route.
    assert_eq!(
        decide_door_write(
            decide_argv(&[
                "review-refused:acme/fno#feature-b",
                "allow",
                "--authority",
                "agent",
            ]),
            DecideIdentity::Forced(Some("cl-test1")),
        ),
        3
    );
    assert!(all_decision_rows().is_err(), "no store was ever created");
}

/// The project `.fno` is read-only here exactly when no worker grant covers
/// it, so a grant that reaches the folder turns the config write admitted
/// and the test red.
#[test]
fn a_worker_that_cannot_write_the_project_folder_still_records_its_park() {
    use std::os::unix::fs::PermissionsExt;
    // SAFETY: geteuid has no preconditions. Root ignores the mode bits.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let env = DoorEnv::new();
    crate::paths::pin_test_claims_root(env.0.path());
    save_node(
        &crate::graph_get::default_graph_path(),
        "x-node1",
        "node-one",
    );
    let project =
        std::path::PathBuf::from(std::env::var_os("FNO_REPO_ROOT").expect("pinned")).join(".fno");
    let config = project.join("config.toml");
    std::fs::write(&config, "[review]\nself_review_required = true\n").expect("writes");
    let worktree = env.0.path().join("worktrees/wt");
    std::fs::create_dir_all(&worktree).expect("mkdir");
    let folder = project.canonicalize().expect("resolves");
    let granted = crate::spawn_seam::worker_writable_dirs(&worktree)
        .iter()
        .any(|root| folder.starts_with(root));
    let mode = |path: &std::path::Path, bits| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(bits)).expect("chmod");
    };
    if !granted {
        mode(&config, 0o444);
        mode(&folder, 0o555);
    }
    let code = decide_door_write(
        decide_argv(&[
            "x-node1",
            "Park: waiting on the lead",
            "--authority",
            "agent",
            "--why",
            "the lead ordered the wait",
        ]),
        DecideIdentity::Forced(Some("cl-test2")),
    );
    let trace = Trace {
        trace_id: "x-node1".to_string(),
        span_id: new_span_id(),
        parent_span_id: None,
        actor_session: None,
        actor_kind: "worker",
        comms: "mail",
        recipient_session: None,
        recipient_kind: None,
    };
    let span = crate::decision_trace::emit_span("notify", &trace, &Map::new());
    let config_write = std::fs::OpenOptions::new().append(true).open(&config);
    let wrote = std::fs::read_dir(&folder).expect("reads").count();
    mode(&folder, 0o755);
    assert_eq!(code, 0);
    assert_eq!(span, Ok(()), "a decision span lands too");
    assert_eq!(
        config_write.map(drop).map_err(|e| e.kind()),
        Err(std::io::ErrorKind::PermissionDenied)
    );
    assert_eq!(
        wrote, 1,
        "the project folder holds its config and nothing new"
    );
    let live = crate::decision_index::default_store_live().expect("reads");
    assert!(crate::codex_watch::quiet::parked_by_newest_ruling(
        &live.rows, "x-node1"
    ));
}

#[test]
fn decide_coord_lane_stamps_the_node_closure_key() {
    let env = DoorEnv::new();
    crate::paths::pin_test_claims_root(env.0.path());
    save_node(
        &crate::graph_get::default_graph_path(),
        "x-node1",
        "node-one",
    );
    let code = decide_door_write(
        decide_argv(&[
            "x-node1",
            "Ship it",
            "--authority",
            "agent",
            "--why",
            "ship it",
        ]),
        DecideIdentity::Forced(Some("cl-test2")),
    );
    assert_eq!(code, 0);
    let (rows, _) = all_decision_rows().expect("reads");
    let first = rows.last().expect("a row landed");
    assert_eq!(first["expiry_ref"]["kind"], json!("node"));
    assert_eq!(first["expiry_ref"]["node_id"], json!("x-node1"));
    // AC8: answering the ask in place rides a route span; the row's
    // trace parent names that span. --answers-ask carries the ask's
    // scope and why when the ask is recorded; this ask is unrecorded,
    // so the why states its own.
    let code = decide_door_write(
        decide_argv(&[
            "x-node1",
            "Answer the ask in place",
            "--answers-ask",
            "s-1",
            "--class",
            "none",
            "--why",
            "answer the ask",
        ]),
        DecideIdentity::Forced(Some("cl-test2")),
    );
    assert_eq!(code, 0);
    // The route span lands and the row's trace parent names it.
    let journal = project_events_journal();
    let spans = crate::event_store::query_events(
        &journal,
        &crate::event_store::EventQuery::of_types(&["decision_span"]),
    )
    .unwrap_or_default();
    assert_eq!(spans.len(), 1, "one route span");
    let route = serde_json::from_str::<serde_json::Value>(&spans[0].line).unwrap();
    assert_eq!(route["data"]["span_kind"], "route");
    assert_eq!(route["data"]["route"], "self");
    assert_eq!(route["data"]["class"], "none");
    let parent = route["data"]["trace"]["span_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (rows, _) = all_decision_rows().expect("reads");
    let row = rows.last().expect("a row landed");
    assert_eq!(row["trace"]["parent_span_id"], json!(parent));
    // The route rides ahead of the row: ts order folds the parent first.
    assert!(
        route["ts"].as_str().unwrap() <= row["ts"].as_str().unwrap(),
        "route precedes the row in ts order"
    );
}

#[test]
fn decide_correction_span_attrs_carry_the_overturns_join_key() {
    // The operator lane owns corrections and is unreachable under the
    // door's test identities (an agent claiming operator refuses, an
    // unattributed caller refuses), so the test drives the constructor
    // the write path calls.
    let (trace, attrs) = pending_correction_span(
        "x-node5",
        "s-r1",
        Some("cl-test5".to_string()),
        Some("operator"),
    );
    assert_eq!(attrs["overturns"], json!("s-r1"));
    assert_eq!(trace.parent_span_id.as_deref(), Some("s-r1"));
    assert_eq!(trace.actor_kind, "user");
    assert!(trace.span_id.starts_with("s-"));
}

#[test]
fn decide_records_person_beside_the_session() {
    let env = DoorEnv::new();
    crate::paths::pin_test_claims_root(env.0.path());
    save_node(
        &crate::graph_get::default_graph_path(),
        "x-node4",
        "node-four",
    );
    let code = decide_door_write(
        decide_argv(&[
            "x-node4",
            "Ship it",
            "--authority",
            "agent",
            "--why",
            "ship it",
        ]),
        DecideIdentity::Forced(Some("cl-test4")),
    );
    assert_eq!(code, 0);
    let (rows, _) = all_decision_rows().expect("reads");
    let row = rows.last().expect("a row landed");
    // The person rides beside decided_by; it never replaces the caller.
    assert_eq!(row["person"], json!(crate::identity::person()));
    assert_ne!(row["decided_by"], row["person"], "{row}");
    let machine_id = crate::claims::machine_id();
    if !machine_id.is_empty() {
        assert_eq!(row["machine_id"], json!(machine_id));
    }
}

#[test]
fn decide_with_question_id_closes_the_question_it_names() {
    let env = DoorEnv::new();
    crate::paths::pin_test_claims_root(env.0.path());
    save_node(&crate::graph_get::default_graph_path(), "x-nodeq", "node-q");
    let index = crate::provider_cap::questions_path(&crate::paths::AgentsHome::from_env());
    let ask = json!({
        "ts": now_iso(),
        "type": "operator_question",
        "source": "target",
        "data": {
            "question_id": "q-closeaa1",
            "question": "which lane?",
            "asker": "robin",
            "node": "x-nodeq",
        },
    });
    crate::event_store::append_envelope(&index, &ask.to_string(), None).expect("ask");

    let argv = [
        "x-nodeq",
        "Ship it",
        "--authority",
        "agent",
        "--question-id",
        "q-closeaa1",
        "--why",
        "ship it",
    ];
    let code = decide_door_write(decide_argv(&argv), DecideIdentity::Forced(Some("cl-testq")));
    assert_eq!(code, 0);
    let closes = crate::event_store::journal_text(&index, &["operator_question_closed"]);
    assert!(closes.contains("q-closeaa1"), "{closes}");
    // A rerun writes no second close: the first close is the close.
    let code = decide_door_write(decide_argv(&argv), DecideIdentity::Forced(Some("cl-testq")));
    assert_eq!(code, 0);
    let closes = crate::event_store::journal_text(&index, &["operator_question_closed"]);
    assert_eq!(closes.lines().count(), 1, "{closes}");
    // The number the user sees resolves the same close: the door never
    // asks for the hex, and the decision records the hash it names.
    let graph = crate::backlog::database_path(&crate::graph_get::default_graph_path());
    crate::numbers::sweep(&graph, None, vec!["q-closeaa1".to_string()], "h").expect("mint");
    // One record, one number: the question mints a D number now, and the
    // typed token is that number whatever letter a caller reaches for.
    let qnum = crate::numbers::label("q-closeaa1").expect("numbered");
    let argv = [
        "x-nodeq",
        "Ship it",
        "--authority",
        "agent",
        "--question-id",
        qnum.as_str(),
        "--why",
        "ship it",
    ];
    let code = decide_door_write(decide_argv(&argv), DecideIdentity::Forced(Some("cl-testq")));
    assert_eq!(code, 0);
    let (rows, _) = crate::law_match::all_decision_rows().expect("rows");
    let last = rows.last().expect("decision row");
    assert_eq!(
        last.get("question_id").and_then(Value::as_str),
        Some("q-closeaa1")
    );
    // The receipt mints the decision's D number in step with the record,
    // so the printed id is the short one from the first read.
    let did = last
        .get("decision_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    // The first answer holds its question's number. A later ruling on
    // that question is a record of its own, so it takes another.
    let qlabel = crate::numbers::label("q-closeaa1").expect("numbered");
    assert!(
        rows.iter()
            .any(|r| crate::law_match::row_id(r) == qlabel.as_str()),
        "no answer holds {qlabel}"
    );
    assert_ne!(did, qlabel, "a later ruling reused the question's number");
    // Already closed: the numbered rerun adds no second close.
    let closes = crate::event_store::journal_text(&index, &["operator_question_closed"]);
    assert_eq!(closes.lines().count(), 1, "{closes}");
}

#[test]
fn decide_with_question_id_on_a_user_only_class_refuses_and_leaves_it_open() {
    let env = DoorEnv::new();
    crate::paths::pin_test_claims_root(env.0.path());
    save_node(
        &crate::graph_get::default_graph_path(),
        "x-nodeq2",
        "node-q2",
    );
    let index = crate::provider_cap::questions_path(&crate::paths::AgentsHome::from_env());
    // "taste" is in the default deny list (question_ladder::Rules); "none"
    // is in the default allow list. No project config is needed to see
    // both sides of the gate.
    let taste_ask = json!({
        "ts": now_iso(),
        "type": "operator_question",
        "source": "target",
        "data": {
            "question_id": "q-tasteaa1",
            "question": "which shade?",
            "asker": "robin",
            "node": "x-nodeq2",
            "class": "taste",
        },
    });
    crate::event_store::append_envelope(&index, &taste_ask.to_string(), None).expect("ask");
    let none_ask = json!({
        "ts": now_iso(),
        "type": "operator_question",
        "source": "target",
        "data": {
            "question_id": "q-noneaa1",
            "question": "which lane?",
            "asker": "robin",
            "node": "x-nodeq2",
            "class": "none",
        },
    });
    crate::event_store::append_envelope(&index, &none_ask.to_string(), None).expect("ask");

    let taste_argv = [
        "x-nodeq2",
        "Ship it",
        "--authority",
        "agent",
        "--question-id",
        "q-tasteaa1",
        "--why",
        "ship it",
    ];
    let code = decide_door_write(
        decide_argv(&taste_argv),
        DecideIdentity::Forced(Some("cl-classq")),
    );
    assert_eq!(code, 3, "a user-only class refuses before anything records");
    let (rows, _) = all_decision_rows().unwrap_or((Vec::new(), 0));
    assert!(rows.is_empty(), "nothing recorded: {rows:?}");
    let (_, closed) = crate::question_intake::question_rows(&index);
    assert!(
        !closed.contains("q-tasteaa1"),
        "the taste question stays open"
    );

    let none_argv = [
        "x-nodeq2",
        "Ship it",
        "--authority",
        "agent",
        "--question-id",
        "q-noneaa1",
        "--why",
        "ship it",
    ];
    let code = decide_door_write(
        decide_argv(&none_argv),
        DecideIdentity::Forced(Some("cl-classq")),
    );
    assert_eq!(code, 0, "a class none question closes exactly as before");
    let (_, closed) = crate::question_intake::question_rows(&index);
    assert!(
        closed.contains("q-noneaa1"),
        "the class-none question closed"
    );

    // resolve_decider_lanes' state 3: no session identity, no attended
    // terminal, no explicit --authority - authority_source resolves to
    // None. The gate's checked side must hold by default for this caller
    // too: nobody attributed it, so it is never the operator/chat_attested
    // voice either. q-tasteaa1 is still open from the refusal above.
    let unattributed_argv = [
        "x-nodeq2",
        "Ship it",
        "--question-id",
        "q-tasteaa1",
        "--why",
        "ship it",
    ];
    let code = decide_door_write(
        decide_argv(&unattributed_argv),
        DecideIdentity::Forced(None),
    );
    assert_eq!(
        code, 3,
        "an unattributed caller (authority None) is checked too"
    );
    let (_, closed) = crate::question_intake::question_rows(&index);
    assert!(
        !closed.contains("q-tasteaa1"),
        "still open after the unattributed attempt"
    );
}

#[test]
fn decide_on_a_peer_copy_names_the_origin_machine_and_writes_no_close() {
    let env = DoorEnv::new();
    crate::paths::pin_test_claims_root(env.0.path());
    save_node(&crate::graph_get::default_graph_path(), "x-nodep", "node-p");
    let index = crate::provider_cap::questions_path(&crate::paths::AgentsHome::from_env());
    let ask = json!({
        "ts": now_iso(),
        "type": "operator_question",
        "source": "daemon",
        "data": {
            "question_id": "q-feedbe22@otherbox",
            "question": "which lane?",
            "asker": "robin",
            "origin_question_id": "q-feedbe22",
            "origin_machine": "otherbox",
        },
    });
    crate::event_store::append_envelope(&index, &ask.to_string(), None).expect("ask");
    let graph = crate::backlog::database_path(&crate::graph_get::default_graph_path());
    crate::numbers::sweep(&graph, None, vec!["q-feedbe22".to_string()], "h").expect("mint");
    let qnum = crate::numbers::label("q-feedbe22").expect("numbered");

    let argv = [
        "x-nodep",
        "Ship it",
        "--authority",
        "agent",
        "--question-id",
        qnum.as_str(),
        "--why",
        "ship it",
    ];
    let code = decide_door_write(decide_argv(&argv), DecideIdentity::Forced(Some("cl-peerq")));
    assert_eq!(code, 0);
    // The decision records the RESOLVED bare id: the number named the
    // copy's original, never the raw token. The copy itself keeps its
    // answer for the origin machine; the close path reports the peer.
    let (rows, _) = crate::law_match::all_decision_rows().expect("rows");
    let last = rows.last().expect("decision row");
    assert_eq!(
        last.get("question_id").and_then(Value::as_str),
        Some("q-feedbe22")
    );
    let closes = crate::event_store::journal_text(&index, &["operator_question_closed"]);
    assert!(
        !closes.contains("q-feedbe22"),
        "a peer copy closed locally: {closes}"
    );
}

#[test]
fn decide_role_lane_needs_a_live_team() {
    let env = DoorEnv::new();
    crate::paths::pin_test_claims_root(env.0.path());
    let role = || decide_argv(&["x-n1", "Approved: PR 7", "--authority", "role"]);
    // A worker with no team cannot mint the lead's lane.
    assert_eq!(
        decide_door_write(role(), DecideIdentity::Forced(Some("cl-role1"))),
        3
    );
    // Nor can a caller with no identity and no terminal.
    assert_eq!(decide_door_write(role(), DecideIdentity::Forced(None)), 3);
    let (rows, _) = all_decision_rows().unwrap_or((Vec::new(), 0));
    assert!(rows.is_empty(), "nothing recorded");
}

#[test]
fn role_scope_covers_only_the_callers_territory() {
    let team = crate::territory::Team {
        scope: "e-1".to_string(),
        level: 2,
        holder: "lead-a".to_string(),
        holder_session: Some("s-lead".to_string()),
    };
    let entries = vec![
        json!({"id": "e-1", "type": "epic", "project": "alpha", "status": "in_progress"}),
        json!({"id": "e-1a", "slug": "inside", "parent": "e-1", "project": "alpha", "status": "ready"}),
        json!({"id": "e-outs", "project": "beta", "status": "ready"}),
    ];
    let projects = Err("no projects".to_string());
    let mine = [team];
    assert!(role_covers_subject(&mine, "e-1a", &entries, &projects));
    assert!(role_covers_subject(&mine, "inside", &entries, &projects));
    assert!(!role_covers_subject(&mine, "e-outs", &entries, &projects));
    assert!(role_covers_subject(
        &mine,
        "release-cadence",
        &entries,
        &projects
    ));
    assert!(!role_covers_subject(
        &[],
        "release-cadence",
        &entries,
        &projects
    ));
}

/// One open question row in the test home's questions index.
fn seed_ask(index: &std::path::Path, qid: &str, subject: &str, asker: &str) {
    crate::provider_cap::append_questions_row(
        index,
        &serde_json::json!({
            "ts": "2026-11-12T01:00:00Z",
            "type": "operator_question",
            "source": "test",
            "data": {
                "question_id": qid,
                "question": "which home?",
                "asker": asker,
                "session_id": format!("sess-{asker}"),
                "subject": subject,
                "node": "x-node1",
            },
        }),
    )
    .expect("seeds");
}

#[test]
fn a_lead_ruling_never_closes_the_parallel_ask_on_its_subject() {
    let env = DoorEnv::new();
    crate::paths::pin_test_claims_root(env.0.path());
    let _agents = crate::claims::EnvVarGuard::set(
        crate::paths::HOME_ENV,
        env.0.path().join("agents").to_str().unwrap(),
    );
    let index = crate::provider_cap::questions_path(&crate::paths::AgentsHome::from_env());
    seed_ask(&index, "q-1a2b3c4d", "crate-home", "atticus");
    seed_ask(&index, "q-2b3c4d5e", "other-subject", "atticus");

    // The function takes no decision text: a ruling never closes a
    // question by itself, whatever it says (a "Park: ..." ruling once
    // closed a live user question with no answer this way). Closing is
    // only ever explicit, through --question-id.
    announce_parallel_asks("crate-home", "d-1a2b3c4d", Some("role"), None);

    let (asked, closed) = crate::question_intake::question_rows(&index);
    assert!(
        !closed.contains("q-1a2b3c4d"),
        "a ruling never closes a question by itself"
    );
    assert!(asked.contains_key("q-1a2b3c4d"));
    assert!(
        !closed.contains("q-2b3c4d5e"),
        "a different subject is never named either"
    );
}

/// A decide run carrying a full session triple pins the session
/// provenance on the row: the full session id, harness, transcript
/// path, and the turn pointer the row answers (the last real user turn
/// the transcript held when the row landed). The seeded identity drives
/// the capture deterministically; the write fold stamps the row's data
/// map directly, so the pin exercises no door or store machinery. The
/// quote follows the user lanes; the agent row here keeps the pointer
/// without the quote.
#[test]
fn a_seeded_session_records_the_session_provenance() {
    let _env_lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // A claude store the transcript resolver scans, planted in a temp
    // dir so the test never reads the real one.
    let config = tempfile::tempdir().expect("tempdir");
    let projects = config.path().join("projects").join("-repo");
    std::fs::create_dir_all(&projects).expect("mkdir");
    let session = "4d2c3d68-7d5c-4c1e-9a51-2f8e0a9b1c3d";
    std::fs::write(
            projects.join(format!("{session}.jsonl")),
            concat!(
                r#"{"type":"user","uuid":"u-early","timestamp":"2026-11-20T10:00:00.000Z","message":{"role":"user","content":"earlier ask"}}"#,
                "\n",
                r#"{"type":"assistant","uuid":"a-1","timestamp":"2026-11-20T10:00:05.000Z","message":{"role":"assistant","content":[{"type":"text","text":"on it"}]}}"#,
                "\n",
                r#"{"type":"user","uuid":"u-ruling","timestamp":"2026-11-20T10:01:00.000Z","message":{"role":"user","content":"the docs gate reads the #NNN form"}}"#,
                "\n",
            ),
        )
        .expect("writes");
    let _config =
        crate::claims::EnvVarGuard::set("CLAUDE_CONFIG_DIR", config.path().to_str().unwrap());
    let mut data = json!({
        "decision_id": "d-prov0001",
        "subject": "x-provnode",
        "decided_by": "4d2c3d68",
        "authority_source": "agent",
    });
    apply_session_provenance(&mut data, DecideIdentity::Seeded(session, "claude"));
    let sp = data
        .pointer("/session_provenance")
        .expect("the row carries session provenance");
    assert_eq!(sp["session_id"], json!(session));
    assert_eq!(sp["harness"], json!("claude"));
    let stored = sp["transcript"].as_str().expect("transcript path stored");
    assert!(stored.ends_with(&format!("{session}.jsonl")), "{stored}");
    assert_eq!(sp["turn_id"], json!("u-ruling"));
    // The agent lane keeps the pointer and drops the quote: the newest
    // user turn is usually unrelated to an agent's own ruling.
    assert!(
        sp.as_object()
            .is_none_or(|m| !m.contains_key("turn_excerpt")),
        "an agent row quotes no user turn: {sp}"
    );
    assert_eq!(sp["turn_ts"], json!("2026-11-20T10:01:00.000Z"));
}

/// The quote follows the user lanes: an operator row quotes the turn,
/// a role row keeps the pointer without the quote.
#[test]
fn the_session_provenance_quote_follows_the_user_lane() {
    let _env_lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // A claude store the transcript resolver scans, planted in a temp
    // dir so the test never reads the real one.
    let config = tempfile::tempdir().expect("tempdir");
    let projects = config.path().join("projects").join("-repo");
    std::fs::create_dir_all(&projects).expect("mkdir");
    let session = "4d2c3d68-7d5c-4c1e-9a51-2f8e0a9b1c3d";
    std::fs::write(
        projects.join(format!("{session}.jsonl")),
        concat!(
            r#"{"type":"user","uuid":"u-early","timestamp":"2026-11-20T10:00:00.000Z","message":{"role":"user","content":"earlier ask"}}"#,
            "\n",
            r#"{"type":"assistant","uuid":"a-1","timestamp":"2026-11-20T10:00:05.000Z","message":{"role":"assistant","content":[{"type":"text","text":"on it"}]}}"#,
            "\n",
            r#"{"type":"user","uuid":"u-ruling","timestamp":"2026-11-20T10:01:00.000Z","message":{"role":"user","content":"the docs gate reads the #NNN form"}}"#,
            "\n",
        ),
    )
    .expect("writes");
    let _config =
        crate::claims::EnvVarGuard::set("CLAUDE_CONFIG_DIR", config.path().to_str().unwrap());
    let mut operator_data = json!({
        "decision_id": "d-prov0001",
        "subject": "x-provnode",
        "decided_by": "4d2c3d68",
        "authority_source": "operator",
    });
    apply_session_provenance(
        &mut operator_data,
        DecideIdentity::Seeded(session, "claude"),
    );
    let sp = operator_data
        .pointer("/session_provenance")
        .expect("the row carries session provenance");
    assert_eq!(sp["session_id"], json!(session));
    assert_eq!(sp["harness"], json!("claude"));
    let stored = sp["transcript"].as_str().expect("transcript path stored");
    assert!(stored.ends_with(&format!("{session}.jsonl")), "{stored}");
    assert_eq!(sp["turn_id"], json!("u-ruling"));
    assert_eq!(
        sp["turn_excerpt"],
        json!("the docs gate reads the #NNN form")
    );
    assert_eq!(sp["turn_ts"], json!("2026-11-20T10:01:00.000Z"));
    // The role lane keeps the pointer and drops the quote: the newest
    // user turn is usually unrelated to a lead's own ruling.
    let mut role_data = json!({
        "decision_id": "d-prov0002",
        "subject": "x-provnode",
        "decided_by": "4d2c3d68",
        "authority_source": "role",
    });
    apply_session_provenance(&mut role_data, DecideIdentity::Seeded(session, "claude"));
    let sp = role_data
        .pointer("/session_provenance")
        .expect("the row carries session provenance");
    assert_eq!(sp["turn_id"], json!("u-ruling"));
    assert_eq!(sp["turn_ts"], json!("2026-11-20T10:01:00.000Z"));
    assert!(
        sp.as_object()
            .is_none_or(|m| !m.contains_key("turn_excerpt")),
        "a role row quotes no user turn: {sp}"
    );
}

/// An injected identity (the test seam, and any caller with no session)
/// records no session provenance: the row reads with the decided_by
/// prefix exactly as rows before the field always did.
#[test]
fn an_injected_identity_records_no_session_provenance() {
    let env = DoorEnv::new();
    crate::paths::pin_test_claims_root(env.0.path());
    let argv = [
        "x-provold",
        "Record the ruling",
        "--authority",
        "agent",
        "--why",
        "provenance test",
    ];
    let code = decide_door_write(decide_argv(&argv), DecideIdentity::Forced(Some("cl-prov1")));
    assert_eq!(code, 0);
    let (rows, _) = crate::law_match::all_decision_rows().expect("rows");
    let row = rows
        .iter()
        .find(|r| decision_row_str(r, "subject") == "x-provold")
        .expect("the row landed");
    assert!(
        row.pointer("/session_provenance").is_none(),
        "an injected identity pins no session: {row}"
    );
}

// -------------------------------------------------------------------
// The decide door: the pr-hold text gate and the reach stamp
// (subjects, the --reach flag, the receipt line).
// -------------------------------------------------------------------

#[test]
fn the_hold_text_gate_admits_only_the_phrase_and_a_release() {
    // Admit arm: the phrase, with or without a rationale.
    for text in [
        "do not merge this pull request",
        "do not merge this pull request: docs gate first",
        "do not merge this pull request. The docs gate reads the #NNN form.",
    ] {
        assert!(
            hold_text_gate("pr-hold:o/r#8", text).is_none(),
            "the phrase records: {text}"
        );
    }
    // Admit arm: the release forms the effects path acts on.
    for text in [
        "release",
        "release: docs gate green",
        "release with two rounds",
    ] {
        assert!(
            hold_text_gate("pr-hold:o/r#8", text).is_none(),
            "a release records: {text}"
        );
    }
    // Pass-through arm: subjects outside the hold door gate nothing.
    assert!(hold_text_gate("release:fno-version", "anything goes").is_none());
    // Subject and release wording tables, folded from the gate crate:
    // the door admits exactly the subjects the effects path parses and
    // the releases it acts on.
    assert!(crate::pr_admission::is_hold_subject("pr-hold:o/r#8"));
    assert!(crate::pr_admission::is_hold_subject("  pr-hold:o/r#8"));
    assert!(!crate::pr_admission::is_hold_subject("pr-hold"));
    assert!(!crate::pr_admission::is_hold_subject("pr-hold:o/r"));
    assert!(!crate::pr_admission::is_hold_subject(
        "pr-hold:o/r#not-a-number"
    ));
    assert!(!crate::pr_admission::is_hold_subject("pr-hold:#8"));
    assert!(!crate::pr_admission::is_hold_subject("merge-freeze:o/r#8"));
    assert!(crate::pr_admission::is_release_text("release"));
    assert!(crate::pr_admission::is_release_text(" release "));
    assert!(crate::pr_admission::is_release_text(
        "release: the docs gate reads the #NNN form"
    ));
    assert!(crate::pr_admission::is_release_text(
        "release with two clean review rounds"
    ));
    assert!(!crate::pr_admission::is_release_text("released"));
    assert!(!crate::pr_admission::is_release_text(
        "do not merge this pull request"
    ));
    assert!(!crate::pr_admission::is_release_text("keep it held"));
    // Refuse arm: near spellings and prose, each naming the phrase.
    for text in [
        "do not merge this docs pull request",
        "hold",
        "keep it held",
        "released",
    ] {
        let refusal = hold_text_gate("pr-hold:o/r#8", text).expect("a dead hold wording refuses");
        assert!(
            refusal.contains("do not merge this pull request"),
            "the refusal names the phrase: {refusal}"
        );
        assert!(refusal.contains("Nothing was recorded"), "{refusal}");
    }
}

#[test]
fn an_agent_pr_hold_records_the_phrase_and_refuses_prose_or_a_wait_on_a_pr() {
    assert!(text_names_another_pr(
        "do not merge this pull request: waiting on #2"
    ));
    assert!(text_names_another_pr("wait for PR 288"));
    assert!(!text_names_another_pr(
        "do not merge this pull request: user look first"
    ));
    let env = DoorEnv::new();
    crate::paths::pin_test_claims_root(env.0.path());
    let recorded = || all_decision_rows().map(|r| r.0.len()).unwrap_or(0);
    let before = recorded();
    for (text, code, rows) in [
        ("do not merge this docs pull request", 3, 0),
        ("do not merge this pull request: waiting on #2", 3, 0),
        ("do not merge this pull request: user look first", 0, 1),
    ] {
        let got = decide_door_write(
            decide_argv(&[
                "pr-hold:fixture/repo#1",
                text,
                "--authority",
                "agent",
                "--why",
                "hold gate fixture",
            ]),
            DecideIdentity::Forced(Some("cl-hold1")),
        );
        assert_eq!(got, code, "{text}");
        assert_eq!(recorded(), before + rows, "{text}");
    }
}

#[test]
fn the_reach_stamp_pins_door_subjects_and_follows_the_flag_or_the_derivation() {
    // A hold binds by repo and number, whatever the recorder's cwd.
    assert_eq!(
        decide_reach("pr-hold:o/r#8", None, Some("project:fno".to_string())),
        Some("global".to_string())
    );
    // An explicit flag never un-pins a door subject.
    assert_eq!(
        decide_reach("merge-freeze:o/r#8@abc", Some("project:x"), None),
        Some("global".to_string())
    );
    // Fleet subjects bind every project; the stamp makes the reader's
    // default explicit.
    assert_eq!(
        decide_reach("model-tier", None, None),
        Some("global".to_string())
    );
    // Elsewhere the flag wins over derivation, and a project that
    // resolves nowhere stamps nothing.
    assert_eq!(
        decide_reach(
            "release:fno",
            Some("project:fnh"),
            Some("project:fno".to_string())
        ),
        Some("project:fnh".to_string())
    );
    assert_eq!(
        decide_reach("release:fno", None, Some("project:fnh".to_string())),
        Some("project:fnh".to_string())
    );
    assert_eq!(decide_reach("release:fno", None, None), None);
}

#[test]
fn a_reach_flag_stamps_the_row_the_caller_names() {
    // The flag validates at parse: a non-reach refuses before any write.
    let argv: Vec<String> = ["--reach", "banana"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert!(parse_decide_door(&argv).is_err());
    let argv: Vec<String> = ["--reach", "project:fnh"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let door = parse_decide_door(&argv).expect("a reach value parses");
    assert_eq!(door.reach.as_deref(), Some("project:fnh"));
    // The stamped row states its reach in the recorded receipt.
    let env = DoorEnv::new();
    crate::paths::pin_test_claims_root(env.0.path());
    let code = decide_door_write(
        decide_argv(&[
            "reach-topic",
            "The ruling text",
            "--authority",
            "agent",
            "--why",
            "reach fixture",
            "--reach",
            "project:fnh",
        ]),
        DecideIdentity::Forced(Some("cl-reach1")),
    );
    assert_eq!(code, 0);
    let (rows, _) = all_decision_rows().expect("reads");
    let row = rows
        .iter()
        .find(|r| decision_row_str(r, "subject") == "reach-topic")
        .expect("the row landed");
    assert_eq!(crate::decision_index::row_scope(row), "project:fnh");
    // The receipt line, on the recorded row and on both lanes.
    let line = reach_receipt_line(row);
    assert!(line.contains("reach project:fnh"), "{line}");
    assert!(
        line.contains("session rules do not load this row"),
        "{line}"
    );
    let role_row = json!({"authority_source": "role", "reach": "project:fno"});
    let line = reach_receipt_line(&role_row);
    assert!(line.contains("reach project:fno"), "{line}");
    assert!(line.contains("agent lane"), "{line}");
    let operator_row = json!({"authority_source": "operator", "reach": "global"});
    let line = reach_receipt_line(&operator_row);
    assert!(line.contains("reach global"), "{line}");
    assert!(line.contains("session rules load this row"), "{line}");
    assert!(!line.contains("do not load"), "{line}");
    // An unstamped row says so with the cause, and never prints the
    // fallback as a reach decide stamped.
    let unstamped = json!({"authority_source": "role", "subject": "some-topic"});
    let line = reach_receipt_line(&unstamped);
    assert!(
        line.contains("no reach stamped because no project resolved here"),
        "{line}"
    );
    assert!(
        line.contains("readers treat this row as project:fno"),
        "{line}"
    );
}

#[test]
fn a_wide_reach_without_a_user_certificate_refuses() {
    let env = DoorEnv::new();
    crate::paths::pin_test_claims_root(env.0.path());
    let code = decide_door_write(
        decide_argv(&[
            "reach-wide",
            "The ruling text",
            "--authority",
            "agent",
            "--why",
            "wide reach fixture",
            "--reach",
            "global",
        ]),
        DecideIdentity::Forced(Some("cl-reach2")),
    );
    assert_eq!(code, 3);
    let read = all_decision_rows();
    if let Ok((rows, _)) = &read {
        assert!(
            !rows
                .iter()
                .any(|r| decision_row_str(r, "subject") == "reach-wide"),
            "nothing recorded on a refused wide reach"
        );
    }
}

#[test]
fn decide_canonicalizes_a_display_number_subject_to_its_node_id() {
    let env = DoorEnv::new();
    crate::paths::pin_test_claims_root(env.0.path());
    let graph = crate::backlog::database_path(&crate::graph_get::default_graph_path());
    save_node(
        &crate::graph_get::default_graph_path(),
        "x-c6f3",
        "quiet-park-subject",
    );
    // The `n:` marker mints a node display number in "x-15" form; a bare
    // key classifies by hash shape and would mint a decision number.
    crate::numbers::sweep(&graph, None, vec!["n:x-c6f3".to_string()], "h").expect("mint");
    let number = crate::numbers::label("x-c6f3").expect("numbered");
    assert_ne!(
        number, "x-c6f3",
        "the fixture mints a display number, not the id"
    );
    let argv = [
        number.as_str(),
        "Park x-c6f3 under the merge hold.",
        "--authority",
        "agent",
        "--why",
        "the merge hold parks the worker until the hold expires",
    ];
    let code = decide_door_write(
        decide_argv(&argv),
        DecideIdentity::Forced(Some("cl-canonical")),
    );
    assert_eq!(code, 0);
    let (rows, _) = all_decision_rows().expect("reads");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        decision_row_str(rows.first().expect("one row"), "subject"),
        "x-c6f3",
        "the stored subject is the canonical id, not the typed number"
    );
}

#[test]
fn decide_stores_an_unresolvable_display_shaped_subject_verbatim() {
    let env = DoorEnv::new();
    crate::paths::pin_test_claims_root(env.0.path());
    // The token reads as a display number but nothing holds it, so the
    // door has no canonical id to substitute: verbatim, not a refusal.
    let argv = [
        "x-9999999",
        "Note for the topic",
        "--authority",
        "agent",
        "--why",
        "the note records the topic in the decision log",
    ];
    let code = decide_door_write(
        decide_argv(&argv),
        DecideIdentity::Forced(Some("cl-verbatim")),
    );
    assert_eq!(
        code, 0,
        "an unresolvable subject stores verbatim, it never refuses"
    );
    let (rows, _) = all_decision_rows().expect("reads");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        decision_row_str(rows.first().expect("one row"), "subject"),
        "x-9999999",
        "an unresolvable subject stores exactly as typed"
    );
}
