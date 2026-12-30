use super::*;
use serde_json::{json, Value};
use std::path::Path;
use tempfile::TempDir;

fn request(tmp: &TempDir, qid: &str, answer: Option<&str>) -> ClearRequest {
    let repo_root = tmp.path().join("repo");
    std::fs::create_dir_all(&repo_root).unwrap();
    ClearRequest {
        ids: vec![qid.to_string()],
        answer: answer.map(str::to_string),
        cap: 2000,
        provenance: json!({"decided_by": "test-agent", "authority_source": "operator"}),
        closed_by: Some("test-agent".to_string()),
        closed_via_succession: None,
        ground: None,
        caller: Some(ClearCaller::default()),
        home: Some(crate::paths::AgentsHome::at(tmp.path().join("fno/agents"))),
        proven: true,
        journal_path: tmp.path().join("project/events.jsonl"),
        index_path: tmp.path().join("fno/questions.jsonl"),
        decisions_path: tmp.path().join("fno/decisions.jsonl"),
        graph: tmp.path().join("graph.json"),
        repo_root,
    }
}

fn ask(qid: &str, question: &str, subject: Option<&str>, node: Option<&str>) -> Value {
    let mut data = json!({"question_id": qid, "question": question, "asker": "test-agent"});
    if let Some(subject) = subject {
        data["subject"] = json!(subject);
    }
    if let Some(node) = node {
        data["node"] = json!(node);
    }
    json!({
        "ts": "2026-09-23T00:00:00Z",
        "type": "operator_question",
        "source": "test",
        "data": data,
    })
}

fn ask_from(qid: &str, asker: &str, question: &str) -> Value {
    json!({
        "ts": "2026-09-23T00:00:00Z",
        "type": "operator_question",
        "source": "test",
        "data": {"question_id": qid, "question": question, "asker": asker},
    })
}

fn ask_with_session(qid: &str, asker: &str, session_id: &str) -> Value {
    let mut ask = ask_from(qid, asker, "which lane?");
    ask.get_mut("data")
        .and_then(Value::as_object_mut)
        .expect("ask_from builds a data object")
        .insert("session_id".to_string(), json!(session_id));
    ask
}

fn decision(qid: &str, decision_id: &str, answer: &str) -> Value {
    json!({
        "ts": "2026-09-23T00:01:00Z",
        "type": "operator_decision",
        "source": "target",
        "data": {
            "decision_id": decision_id,
            "decision": answer,
            "subject": format!("question:{qid}"),
            "question_id": qid,
            "question": "which lane?",
            "asked_by": "test-agent",
            "asked_at": "2026-09-23T00:00:00Z",
            "decided_by": "test-agent",
            "authority_source": "operator",
        },
    })
}

/// Record one decision in the graph store under an explicit authority:
/// the reconciliation lane reads the row the way live_decision does.
fn recorded_decision(
    req: &ClearRequest,
    qid: &str,
    decision_id: &str,
    answer: &str,
    authority: &str,
) {
    let mut event = decision(qid, decision_id, answer);
    event["data"]["authority_source"] = json!(authority);
    crate::backlog::api::decision_record(&crate::backlog::api::Store::new(&req.graph), event)
        .unwrap();
}

fn seed_question(req: &ClearRequest, event: &Value) {
    crate::event_store::append_envelope(&req.index_path, &event.to_string(), None).unwrap();
}

fn rows(path: &Path, kinds: &[&str]) -> Vec<Value> {
    crate::event_store::journal_text(path, kinds)
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn graph_decisions(req: &ClearRequest) -> Vec<Value> {
    crate::backlog::api::decisions(&crate::backlog::api::Store::new(&req.graph), None, None)
        .unwrap()
}

#[test]
fn answered_clear_records_one_decision_and_receipts_before_delivery() {
    let tmp = tempfile::tempdir().unwrap();
    let req = request(&tmp, "q-open", Some("ship it"));
    seed_question(&req, &ask("q-open", "which lane?", None, Some("x-1")));

    let result = run_clear(&req);

    assert_eq!(result.exit_code, 0, "{:?}", result.lines);
    // The fixed-id question takes D1, and its answer takes the same number.
    let receipt = result.lines.first().map(String::as_str).unwrap_or_default();
    assert!(receipt.starts_with("outstanding: closed q-open (decision D1 "));
    assert!(result.lines[0].ends_with(" recorded)"));
    assert!(result
        .lines
        .last()
        .unwrap()
        .starts_with("outstanding: closed 1"));
    assert_eq!(result.closed.len(), 1);
    let id = result.closed[0].decision_id.as_deref().unwrap();
    let project = rows(
        &req.journal_path,
        &["operator_decision", "operator_question_closed"],
    );
    let index = rows(&req.index_path, &["operator_question_closed"]);
    assert_eq!(
        project
            .iter()
            .filter(|r| r["type"] == "operator_decision")
            .count(),
        1
    );
    assert_eq!(
        project
            .iter()
            .filter(|r| r["type"] == "operator_question_closed")
            .count(),
        1
    );
    // AC10: the answer row IS the span: parented at the question,
    // traced to the question's node.
    let decision_row = project
        .iter()
        .find(|r| r["type"] == "operator_decision")
        .expect("a decision row landed");
    assert_eq!(decision_row["data"]["trace"]["parent_span_id"], "q-open");
    assert_eq!(decision_row["data"]["trace"]["trace_id"], "x-1");
    // A user-kind decision keeps actor_session absent: decided_by is an
    // attested human name, never a session.
    assert!(decision_row["data"]["trace"]["actor_session"].is_null());
    assert_eq!(decision_row["data"]["trace"]["actor_kind"], "user");
    // The person rides beside decided_by and never replaces it.
    assert_eq!(decision_row["data"]["decided_by"], "test-agent");
    assert!(decision_row["data"]["person"].is_string());
    // A lead authority keeps its session: the same rule populates the
    // field from proven session identity.
    let mut agent_req = request(&tmp, "q-open2", Some("ship it"));
    agent_req
        .provenance
        .as_object_mut()
        .expect("provenance is an object")
        .insert("authority_source".into(), json!("role"));
    // The gate now resolves role as an agent authority, so the teamed
    // check applies: a role answer is a live lead's lane.
    agent_req.caller.as_mut().unwrap().teamed = true;
    seed_question(
        &agent_req,
        &ask("q-open2", "which lane?", None, Some("x-1")),
    );
    let agent_result = run_clear(&agent_req);
    assert_eq!(agent_result.exit_code, 0, "{:?}", agent_result.lines);
    let agent_row = rows(&agent_req.journal_path, &["operator_decision"])
        .into_iter()
        .find(|r| r["data"]["question_id"] == "q-open2")
        .expect("the agent decision landed");
    assert_eq!(agent_row["data"]["trace"]["actor_kind"], "lead");
    assert_eq!(agent_row["data"]["trace"]["actor_session"], "test-agent");
    assert_eq!(index.len(), 1);
    assert_eq!(index[0]["data"]["question_id"], "q-open");
    let decisions = graph_decisions(&req);
    assert_eq!(
        decisions.iter().filter(|r| r["decision_id"] == id).count(),
        1
    );
}

#[test]
fn a_different_answer_refuses_unless_it_overrides_a_coordination_row() {
    let tmp = tempfile::tempdir().unwrap();
    let req = request(&tmp, "q-different", Some("no"));
    seed_question(&req, &ask("q-different", "which lane?", None, None));
    crate::backlog::api::decision_record(
        &crate::backlog::api::Store::new(&req.graph),
        decision("q-different", "d-existing1", "yes"),
    )
    .unwrap();

    let result = run_clear(&req);

    assert_eq!(result.exit_code, 3);
    assert!(result.lines[0].contains("already has decision d-existing1 with a different answer"));
    assert!(result.lines[0].contains("close it with no --answer"));
    assert!(rows(
        &req.journal_path,
        &["operator_decision", "operator_question_closed"]
    )
    .is_empty());
    assert!(rows(&req.index_path, &["operator_question_closed"]).is_empty());

    // The user's own answer overrides a coordination row an agent wrote:
    // the board answer mints and the live read returns it.
    let tmp = tempfile::tempdir().unwrap();
    let req = request(&tmp, "q-coord", Some("no"));
    seed_question(&req, &ask("q-coord", "which lane?", None, None));
    let mut coord = decision("q-coord", "d-coord1", "yes");
    coord["data"]["authority_source"] = json!("agent");
    coord["data"]["decided_by"] = json!("agent-9");
    crate::backlog::api::decision_record(&crate::backlog::api::Store::new(&req.graph), coord)
        .unwrap();

    let result = run_clear(&req);

    assert_eq!(result.exit_code, 0, "{:?}", result.lines);
    let connection = crate::backlog::open(&req.graph).unwrap();
    let live = crate::backlog::decisions::live_answer(&connection, "q-coord")
        .unwrap()
        .unwrap();
    let data: Value = serde_json::from_str(&live.2).unwrap();
    assert_eq!(data["decision"], "no");
    assert_eq!(data["authority_source"], "operator");
}

fn trusted_rulings(home: &Path) -> i64 {
    let store = home.join("trust/trust.db");
    if !store.exists() {
        return 0;
    }
    rusqlite::Connection::open(store)
        .unwrap()
        .query_row("SELECT count(*) FROM rulings", [], |row| row.get(0))
        .unwrap()
}

/// A worker can write the agent row and the answer the daemon replays over it.
#[test]
fn a_replayed_answer_closes_the_question_and_opens_no_gate() {
    let env = crate::law_match::scope_tests::DoorEnv::new();
    let grant = "merge-grant:footnote#2739@a29b38c37b18e737eaf850e8765920498287cabf";
    for proven in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let mut req = request(&tmp, "q-replay", Some("Merge it now"));
        req.proven = proven;
        seed_question(&req, &ask("q-replay", "Merge it?", Some(grant), None));
        recorded_decision(&req, "q-replay", "d-agent0001", "no", "agent");

        let result = run_clear(&req);

        assert_eq!(result.exit_code, 0, "{:?}", result.lines);
        assert_eq!(result.closed.len(), 1);
        let told = result.deliveries.first().expect("the asker is told");
        assert_eq!(told.caveat, (!proven).then_some(Caveat::Unproven));
        let decisions = graph_decisions(&req);
        let user_grant = decisions.iter().any(|row| {
            crate::decision_index::is_user_ruling(row)
                && row.pointer("/subject").and_then(Value::as_str) == Some(grant)
        });
        assert_eq!(user_grant, proven, "{decisions:?}");
        let unproven = decisions.iter().any(crate::decision_index::is_unproven);
        assert_eq!(unproven, !proven, "{decisions:?}");
        assert_eq!(trusted_rulings(env.0.path()), i64::from(proven));
    }
}

/// A gate finds a ruling by its subject, and the asker typed the node.
#[test]
fn a_lane_that_may_not_grant_lands_no_answer_at_a_gate_subject() {
    let _env = crate::law_match::scope_tests::DoorEnv::new();
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "q-node", Some("yes"));
    let phone = json!({"authority_source": "operator", "attested_by": "device:phone"});
    let chat = json!({"authority_source": "chat_attested", "quote": "yes"});
    let board = json!({"authority_source": "operator"});
    for node in [
        "merge-grant:footnote#2739@a29b38c37b18e737eaf850e8765920498287cabf",
        "Merge-Freeze:acme/app@pin",
        "PR-HOLD:acme/app#7",
        "pr-draft:acme/app#7",
        "role-grant:lead",
        "review-coverage-waiver",
        "outside-contributions",
        "x-ab12",
        "t-7",
    ] {
        let question = ask("q-node", "Proceed?", None, Some(node));
        for (claims, may_grant) in [(&phone, false), (&chat, false), (&board, true)] {
            req.provenance = claims.clone();
            let row = make_decision(&req, "q-node", &question, "yes").unwrap();
            let lands = if may_grant || matches!(node, "x-ab12" | "t-7") {
                node
            } else {
                "question:q-node"
            };
            assert_eq!(row.pointer("/data/subject"), Some(&json!(lands)), "{row}");
        }
    }
    // A refused review record is the user's to allow, on the board or in chat.
    let refused = "review-refused:github.com/o/r#b";
    let question = ask("q-node", "Allow the record?", Some(refused), Some("x-ab12"));
    let role = json!({"authority_source": "role"});
    for (claims, lands) in [
        (&board, refused),
        (&chat, refused),
        (&phone, "x-ab12"),
        (&role, "x-ab12"),
    ] {
        req.provenance = claims.clone();
        let row = make_decision(&req, "q-node", &question, "Allow the record").unwrap();
        assert_eq!(row.pointer("/data/subject"), Some(&json!(lands)), "{row}");
    }
}

/// The board records its ruling, then the daemon replays the same answer.
#[test]
fn a_replay_of_a_proven_grant_closes_it_and_keeps_the_proof() {
    let _env = crate::law_match::scope_tests::DoorEnv::new();
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "q-board", Some("Merge it now"));
    let grant = "merge-grant:footnote#2739@a29b38c37b18e737eaf850e8765920498287cabf";
    let question = ask("q-board", "Merge it?", Some(grant), None);
    seed_question(&req, &question);
    let ruling = make_decision(&req, "q-board", &question, "Merge it now").unwrap();
    record_decision_row(&req, ruling).unwrap();
    req.proven = false;

    let result = run_clear(&req);

    assert_eq!(result.exit_code, 0, "{:?}", result.lines);
    assert_eq!(result.closed.len(), 1);
    assert!(result.deliveries.iter().all(|told| told.caveat.is_none()));
    let granted = format!("operator merge grant recorded at {grant}");
    assert!(
        result.lines.iter().any(|line| line.contains(&granted)),
        "{:?}",
        result.lines
    );
    assert_eq!(graph_decisions(&req).len(), 1, "one answer, one ruling");
}

/// A request that says nothing about proof has none.
#[test]
fn a_request_with_no_proof_field_is_unproven() {
    let request: ClearRequest = serde_json::from_value(json!({
        "ids": ["q-1"], "journal_path": "", "index_path": "", "decisions_path": "",
        "graph": "", "repo_root": "",
        "provenance": {"authority_source": "operator", "decided_by": "operator"},
    }))
    .unwrap();
    let demoted = provable(&request);
    assert_eq!(
        demoted.provenance,
        json!({"authority_source": "unproven", "decided_by": "unattributed-caller"})
    );
}

#[test]
fn an_agent_answer_that_differs_from_the_recorded_user_answer_still_refuses() {
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "q-userans3", Some("no, hold it"));
    req.provenance = json!({"decided_by": "bot-closer", "authority_source": "agent"});
    seed_question(&req, &ask_from("q-userans3", "bot-asker", "which lane?"));
    recorded_decision(&req, "q-userans3", "d-user0003", "ship it", "operator");

    let result = run_clear(&req);

    assert_eq!(result.exit_code, 3, "{:?}", result.lines);
    assert!(
        result.lines[0].contains("already has decision d-user0003 with a different answer"),
        "{:?}",
        result.lines
    );
}

#[test]
fn a_clear_in_the_share_window_refuses_while_the_applied_answer_stands() {
    // The bus's apply lane mints no ruling, so in the beat before the
    // decisions share delivers the answerer's row, the applied answer
    // row is the only user-lane record. The door refuses rather than
    // mint a second ruling.
    let tmp = tempfile::tempdir().unwrap();
    let req = request(&tmp, "q-window", Some("yes"));
    seed_question(&req, &ask("q-window", "which lane?", None, None));
    let applied = serde_json::json!({"ts": "2026-11-08T01:39:10Z", "type": "attention_answer",
            "source": "daemon", "data": {"item_id": "q-window", "sink": "peer:hostb", "option": null,
            "words": "yes", "done": false, "answered_at": "2026-11-08T01:39:10Z",
            "authority": "sink", "attested_by": "m-B", "mapped_by": "question_bus",
            "superseded": false}});
    crate::event_store::append_envelope(&req.index_path, &applied.to_string(), None).unwrap();

    let result = run_clear(&req);

    assert_eq!(result.exit_code, 3, "{:?}", result.lines);
    assert!(
        result
            .lines
            .first()
            .is_some_and(|line| line.contains("the first answer stands")),
        "{:?}",
        result.lines
    );
    assert!(rows(&req.journal_path, &["operator_decision"]).is_empty());
    assert!(rows(&req.index_path, &["operator_question_closed"]).is_empty());
}

#[test]
fn an_answered_merge_grant_question_becomes_the_operator_grant_at_that_head() {
    let sha = "a29b38c37b18e737eaf850e8765920498287cabf";
    let subject = format!("merge-grant:footnote#2739@{sha}");
    let other = "1111111111111111111111111111111111111111";
    let ask_grant = |req: &ClearRequest, qid: &str| {
        seed_question(
            req,
            &ask(qid, "Merge PR 2739?", Some(&subject), Some("x-0000")),
        );
    };
    // The operator answers yes on the board: the gate reads the grant at
    // that head and nothing at any other head.
    let tmp = tempfile::tempdir().unwrap();
    let req = request(&tmp, "q-grant", Some("Merge it now."));
    ask_grant(&req, "q-grant");
    let result = run_clear(&req);
    assert_eq!(result.exit_code, 0, "{:?}", result.lines);
    let decisions = graph_decisions(&req);
    let at = |rows: &[Value], head: &str| {
        let want = format!("merge-grant:footnote#2739@{head}");
        let rows: Vec<Value> = rows
            .iter()
            .filter(|r| r["subject"] == want.as_str())
            .cloned()
            .collect();
        crate::merge_grant::head_grant_status(
            serde_json::to_vec(&json!({ "decisions": rows }))
                .ok()
                .as_deref(),
        )
    };
    assert_eq!(at(&decisions, sha), crate::merge_grant::HeadGrant::Granted);
    assert_eq!(at(&decisions, other), crate::merge_grant::HeadGrant::Absent);

    // A hold answer records operator law at the subject that grants
    // nothing: the gate reads a conflict, never a grant.
    let tmp = tempfile::tempdir().unwrap();
    let req = request(&tmp, "q-hold", Some("Hold it."));
    ask_grant(&req, "q-hold");
    let result = run_clear(&req);
    assert_eq!(result.exit_code, 0, "{:?}", result.lines);
    let rows: Vec<Value> = graph_decisions(&req)
        .into_iter()
        .filter(|r| r["subject"] == subject.as_str())
        .collect();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["authority_source"], "operator");
    assert_eq!(rows[0]["decision"], "Hold it.");
    let payload = serde_json::to_vec(&json!({ "decisions": rows })).unwrap();
    assert_eq!(
        crate::merge_grant::head_grant_status(Some(&payload)),
        crate::merge_grant::HeadGrant::Conflict
    );

    // An agent session's clear is refused outright: the gate refuses the
    // answer before any row lands, so no grant row at the subject and no
    // coordination row at the node either.
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "q-agent", Some("Merge it now."));
    req.provenance = json!({"decided_by": "agent-1", "authority_source": "agent"});
    req.caller.as_mut().unwrap().ancestry_handle = Some("agent-1".to_string());
    ask_grant(&req, "q-agent");
    let result = run_clear(&req);
    assert_eq!(result.exit_code, 3, "{:?}", result.lines);
    let decisions = graph_decisions(&req);
    assert!(
        decisions.iter().all(|r| r["subject"] != subject.as_str()),
        "no row may land at the merge-grant subject from an agent clear"
    );
    assert!(
        decisions.iter().all(|r| r["subject"] != "x-0000"),
        "no row may land at the node from an agent clear"
    );
    let board_sha = "a29b38c37b18e737eaf850e8765920498287cabf";
    let board_subject = format!("merge-grant:footnote#2911@{board_sha}");
    let ask_board = |req: &ClearRequest, qid: &str| {
        seed_question(
            req,
            &json!({
                "ts": "2026-10-01T20:00:00Z",
                "type": "operator_question",
                "source": "test",
                "data": {
                    "question_id": qid,
                    "question": "May PR 2911 merge?",
                    "asker": "test-agent",
                    "node": "x-0000",
                    "subject": board_subject,
                    "options": [
                        {"n": 1, "text": "Grant the merge at this head."},
                        {"n": 2, "text": "No, keep it held."},
                    ],
                    "context": {"recommendation": {"option": 1, "why": "every gate is met"}},
                },
            }),
        );
    };
    // The board words lane delivers the echoed option line with the
    // operator's notes attached: the exact answer shape that once read
    // as a conflict at the gate (q-7845e717).
    let tmp = tempfile::tempdir().unwrap();
    let req = request(
        &tmp,
        "q-echo",
        Some("1. Grant the merge at this head. - notes: worried"),
    );
    ask_board(&req, "q-echo");
    let result = run_clear(&req);
    assert_eq!(result.exit_code, 0, "{:?}", result.lines);
    assert!(
        result
            .lines
            .iter()
            .any(|l| l.contains("operator merge grant recorded")),
        "{:?}",
        result.lines
    );
    let rows: Vec<Value> = graph_decisions(&req)
        .into_iter()
        .filter(|r| r["subject"] == board_subject.as_str())
        .collect();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0]["decision"],
        crate::merge_grant::MERGE_GRANT_DECISION
    );
    let payload = serde_json::to_vec(&json!({ "decisions": rows })).unwrap();
    assert_eq!(
        crate::merge_grant::head_grant_status(Some(&payload)),
        crate::merge_grant::HeadGrant::Granted
    );

    // The non-recommended option echoes too, and grants nothing: the raw
    // words land at the subject and the gate reads a conflict.
    let tmp = tempfile::tempdir().unwrap();
    let req = request(&tmp, "q-hold2", Some("2. No, keep it held."));
    ask_board(&req, "q-hold2");
    let result = run_clear(&req);
    assert_eq!(result.exit_code, 0, "{:?}", result.lines);
    let rows: Vec<Value> = graph_decisions(&req)
        .into_iter()
        .filter(|r| r["subject"] == board_subject.as_str())
        .collect();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["decision"], "2. No, keep it held.");
    let payload = serde_json::to_vec(&json!({ "decisions": rows })).unwrap();
    assert_eq!(
        crate::merge_grant::head_grant_status(Some(&payload)),
        crate::merge_grant::HeadGrant::Conflict
    );
}

#[test]
fn only_the_user_or_the_asking_team_closes_a_question_asked_of_the_user() {
    // (a) An agent answers the user's question: refused, nothing written.
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "q-gate", Some("C: set 400 here"));
    req.provenance = json!({"decided_by": "01a0cbdd", "authority_source": "agent"});
    seed_question(&req, &ask_from("q-gate", "49a80492", "which lane?"));
    let result = run_clear(&req);
    assert_eq!(result.exit_code, 3, "{:?}", result.lines);
    assert!(
        result.lines[0].contains("question board"),
        "{:?}",
        result.lines
    );
    assert!(result.lines[0].contains("--answer"), "{:?}", result.lines);
    assert!(rows(
        &req.journal_path,
        &["operator_decision", "operator_question_closed"]
    )
    .is_empty());
    assert!(rows(&req.decisions_path, &["operator_decision"]).is_empty());
    assert!(rows(&req.index_path, &["operator_question_closed"]).is_empty());
    assert!(graph_decisions(&req).is_empty());

    // (b) The same agent withdraws (no --answer): refused, still open.
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "q-gate-w", None);
    req.provenance = json!({"decided_by": "01a0cbdd", "authority_source": "agent"});
    seed_question(&req, &ask_from("q-gate-w", "49a80492", "which lane?"));
    let result = run_clear(&req);
    assert_eq!(result.exit_code, 3, "{:?}", result.lines);
    assert!(
        result.lines[0].contains("was asked by 49a80492"),
        "{:?}",
        result.lines
    );
    assert!(
        result.lines[0].contains("Only the asker withdraws"),
        "{:?}",
        result.lines
    );
    let (asked, closed) = crate::question_intake::question_rows(&req.index_path);
    assert!(asked.contains_key("q-gate-w"));
    assert!(!closed.contains("q-gate-w"));

    // (c) An agent withdraws its own ask: allowed, closed, no decision.
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "q-own", None);
    req.caller.as_mut().unwrap().ancestry_handle = Some("01a0cbdd".to_string());
    seed_question(&req, &ask_from("q-own", "01a0cbdd", "which lane?"));
    let result = run_clear(&req);
    assert_eq!(result.exit_code, 0, "{:?}", result.lines);
    assert!(result.lines[0].contains("(withdrawn by asker: moot)"));
    assert!(rows(&req.journal_path, &["operator_decision"]).is_empty());
    assert_eq!(
        rows(&req.journal_path, &["operator_question_closed"]).len(),
        1
    );

    // (c2) The same ask stores the asker's full session id, and the
    // production closer carries only the eight-character handle: the
    // asker still withdraws.
    let full_session = "01a0cbdd-baed-4482-9135-37ba1cb0f0d2";
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "q-own-handle", None);
    let ask = ask_with_session("q-own-handle", "01a0cbdd", full_session);
    req.closed_by = Some("01a0cbdd".to_string());
    req.caller.as_mut().unwrap().ancestry_handle = Some("01a0cbdd".to_string());
    seed_question(&req, &ask);
    let result = run_clear(&req);
    assert_eq!(result.exit_code, 0, "{:?}", result.lines);
    assert!(result.lines[0].contains("(withdrawn by asker: moot)"));

    // (c3) A closer carrying the full session id withdraws too.
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "q-own-session", None);
    let ask = ask_with_session("q-own-session", "01a0cbdd", full_session);
    req.closed_by = Some(full_session.to_string());
    req.caller.as_mut().unwrap().ancestry_handle = Some("01a0cbdd".to_string());
    seed_question(&req, &ask);
    let result = run_clear(&req);
    assert_eq!(result.exit_code, 0, "{:?}", result.lines);
    assert!(result.lines[0].contains("(withdrawn by asker: moot)"));

    // (c4) Another session's id still cannot withdraw the ask.
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "q-own-other", None);
    let ask = ask_with_session("q-own-other", "01a0cbdd", full_session);
    req.closed_by = Some("99990000-0000-4000-8000-000000000009".to_string());
    req.caller.as_mut().unwrap().ancestry_handle = Some("01a0cbdd".to_string());
    seed_question(&req, &ask);
    let result = run_clear(&req);
    assert_eq!(result.exit_code, 3, "{:?}", result.lines);
    assert!(
        result.lines[0].contains("Only the asker withdraws"),
        "{:?}",
        result.lines
    );

    // (d) A teamed session answers its own ask with --authority role.
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "q-team", Some("C: do as asked"));
    req.provenance = json!({"decided_by": "01a0cbdd", "authority_source": "role"});
    req.caller.as_mut().unwrap().teamed = true;
    seed_question(&req, &ask_from("q-team", "01a0cbdd", "which lane?"));
    let result = run_clear(&req);
    assert_eq!(result.exit_code, 0, "{:?}", result.lines);
    let decisions = graph_decisions(&req);
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0]["authority_source"], "role");
    assert!(
        result.deliveries.is_empty(),
        "a self-answer mails nobody: {:?}",
        result.lines
    );
    assert!(
        result
            .lines
            .iter()
            .any(|l| l.contains("answered by its own asker 01a0cbdd")),
        "{:?}",
        result.lines
    );

    // (e) The same answer without a live team: refused.
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "q-unpromoted", Some("C: do as asked"));
    req.provenance = json!({"decided_by": "01a0cbdd", "authority_source": "role"});
    seed_question(&req, &ask_from("q-unpromoted", "01a0cbdd", "which lane?"));
    let result = run_clear(&req);
    assert_eq!(result.exit_code, 3, "{:?}", result.lines);
    assert!(
        result.lines[0].contains("question board"),
        "{:?}",
        result.lines
    );

    // (f) A teamed team answering another session's ask: refused.
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "q-other", Some("C: do as asked"));
    req.provenance = json!({"decided_by": "01a0cbdd", "authority_source": "role"});
    req.caller.as_mut().unwrap().teamed = true;
    seed_question(&req, &ask_from("q-other", "49a80492", "which lane?"));
    let result = run_clear(&req);
    assert_eq!(result.exit_code, 3, "{:?}", result.lines);
    assert!(
        result.lines[0].contains("asks the user"),
        "{:?}",
        result.lines
    );

    // (g) The forged transport: empty provenance, but the ancestry prover
    // names the agent, so the gate still refuses.
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "q-forge", Some("C: do it"));
    req.provenance = json!({});
    req.caller.as_mut().unwrap().ancestry_handle = Some("01a0cbdd".to_string());
    seed_question(&req, &ask_from("q-forge", "49a80492", "which lane?"));
    let result = run_clear(&req);
    assert_eq!(result.exit_code, 3, "{:?}", result.lines);
    assert!(
        result.lines[0].contains("asks the user"),
        "{:?}",
        result.lines
    );

    // (h) holds_team reads the holder session's canonical handle.
    let team = crate::territory::Team {
        scope: "scope".to_string(),
        level: 1,
        holder: "lead".to_string(),
        holder_session: Some("01a0cbdd-baed-4482-9135-37ba1cb0f0d2".to_string()),
    };
    assert!(holds_team(&[team.clone()], "01a0cbdd"));
    assert!(!holds_team(&[team], "49a80492"));

    // (i) The rung holder answers its worker's ask; (j) a denied class
    // refuses it and names the climb.
    for (qid, class, code) in [("q-held", "public-surface", 0), ("q-deny", "taste", 3)] {
        let tmp = tempfile::tempdir().unwrap();
        let mut req = request(&tmp, qid, Some("C: do as asked"));
        req.provenance = json!({"decided_by": "01a0cbdd", "authority_source": "role"});
        req.closed_by = Some("01a0cbdd-baed-4482-9135-37ba1cb0f0d2".to_string());
        let mut ask = ask_from(qid, "49a80492", "which lane?");
        ask["data"]["class"] = json!(class);
        ask["data"]["rung"] =
            json!({"level": "lead", "holder_session": "01a0cbdd-baed-4482-9135-37ba1cb0f0d2"});
        seed_question(&req, &ask);
        let result = run_clear(&req);
        assert_eq!(result.exit_code, code, "{class}: {:?}", result.lines);
        if code == 3 {
            assert!(
                result.lines[0].contains("fno inbox outstanding climb"),
                "{:?}",
                result.lines
            );
        }
    }
}

#[test]
fn a_successor_closes_a_rung_question_and_names_the_predecessor() {
    // the rung names the predecessor term (the session id and
    // name it held at ask time); the rung scope's CURRENT holder is the
    // closer, and the registry's predecessor_session_ids records the
    // succession. The close lands, and the close event names the
    // predecessor as provenance.
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "q-succ", Some("C: do as asked"));
    req.provenance = json!({"decided_by": "01a0cbdd", "authority_source": "role"});
    req.closed_by = Some("00000000-0000-4000-8000-000000000002".to_string());
    let mut ask = ask_from("q-succ", "49a80492", "which lane?");
    let data = ask
        .pointer_mut("/data")
        .and_then(Value::as_object_mut)
        .expect("ask carries data");
    data.insert(
        "rung".into(),
        json!({
            "level": "lead",
            "holder_session": "00000000-0000-4000-8000-000000000001",
            "holder_name": "rowan",
            "scope": "epic-x",
        }),
    );
    seed_question(&req, &ask);
    let row = json!({
        "name": "lenore",
        "cwd": "/tmp",
        "status": "busy",
        "created_at": "2026-11-21T00:00:00Z",
        "role_level": 2,
        "role_scope": "epic-x",
        "role_grantor": "human",
        "harness_session_id": "00000000-0000-4000-8000-000000000002",
        "predecessor_session_ids": ["00000000-0000-4000-8000-000000000001"],
    });
    let home = req.home.as_ref().unwrap();
    std::fs::create_dir_all(
        home.registry_json()
            .parent()
            .expect("registry path has a parent"),
    )
    .unwrap();
    crate::registry_store::seed_raw(
        &home.registry_json(),
        serde_json::json!({"schema_version": 11, "agents": [row]}).to_string(),
    );
    let result = run_clear(&req);
    assert_eq!(result.exit_code, 0, "{:?}", result.lines);
    let closes = rows(&req.journal_path, &["operator_question_closed"]);
    assert_eq!(closes.len(), 1);
    let close = closes.first().expect("one close row");
    assert_eq!(
        close.pointer("/data/closed_via_succession/predecessor_name"),
        Some(&json!("rowan"))
    );
    assert_eq!(
        close.pointer("/data/closed_via_succession/predecessor_session"),
        Some(&json!("00000000-0000-4000-8000-000000000001"))
    );
}

#[test]
fn a_rung_close_refuses_without_a_recorded_predecessor() {
    // The negative arm: the closer holds the rung scope's current role
    // but the registry records no predecessor term. Succession is a
    // recorded fact, never an inference from a shared name or role, so
    // the clear refuses.
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "q-nosucc", Some("C: do as asked"));
    req.provenance = json!({"decided_by": "01a0cbdd", "authority_source": "role"});
    req.closed_by = Some("00000000-0000-4000-8000-000000000002".to_string());
    let mut ask = ask_from("q-nosucc", "49a80492", "which lane?");
    let data = ask
        .pointer_mut("/data")
        .and_then(Value::as_object_mut)
        .expect("ask carries data");
    data.insert(
        "rung".into(),
        json!({
            "level": "lead",
            "holder_session": "00000000-0000-4000-8000-000000000001",
            "holder_name": "rowan",
            "scope": "epic-x",
        }),
    );
    seed_question(&req, &ask);
    let row = json!({
        "name": "lenore",
        "cwd": "/tmp",
        "status": "busy",
        "created_at": "2026-11-21T00:00:00Z",
        "role_level": 2,
        "role_scope": "epic-x",
        "role_grantor": "human",
        "harness_session_id": "00000000-0000-4000-8000-000000000002",
        "predecessor_session_ids": [],
    });
    let home = req.home.as_ref().unwrap();
    std::fs::create_dir_all(
        home.registry_json()
            .parent()
            .expect("registry path has a parent"),
    )
    .unwrap();
    crate::registry_store::seed_raw(
        &home.registry_json(),
        serde_json::json!({"schema_version": 11, "agents": [row]}).to_string(),
    );
    let result = run_clear(&req);
    assert_eq!(result.exit_code, 3, "{:?}", result.lines);
    assert!(
        result
            .lines
            .first()
            .is_some_and(|line| line.contains("refused")),
        "{:?}",
        result.lines
    );
    let closes = rows(&req.journal_path, &["operator_question_closed"]);
    assert!(closes.is_empty(), "nothing closed: {:?}", closes);
}

#[test]
fn a_recorded_answer_close_folds_a_peer_copy_to_its_origin() {
    let tmp = tempfile::tempdir().unwrap();
    let journal = tmp.path().join("events.jsonl");
    let index = tmp.path().join("questions.jsonl");
    let ask = json!({
        "ts": "2026-11-07T12:00:00Z",
        "type": "operator_question",
        "source": "daemon",
        "data": {
            "question_id": "q-deadbeef@otherbox",
            "question": "which lane?",
            "origin_question_id": "q-deadbeef",
            "origin_machine": "otherbox",
        },
    });
    crate::event_store::append_envelope(&index, &ask.to_string(), None).unwrap();
    // The bare original names the copy this machine holds, and the
    // close reports the peer instead of claiming unknown.
    let outcome = close_with_recorded_answer(&journal, &index, "q-deadbeef", "ship", None, 400);
    assert!(
        matches!(outcome, Ok(AnsweredClose::Peer(ref host)) if host == "otherbox"),
        "{outcome:?}"
    );
    // The full copy id reads the same way it always has.
    let outcome =
        close_with_recorded_answer(&journal, &index, "q-deadbeef@otherbox", "ship", None, 400);
    assert!(matches!(outcome, Ok(AnsweredClose::Peer(_))), "{outcome:?}");
    // Nothing closed: the origin machine owns the close.
    let closes = crate::event_store::journal_text(&index, &["operator_question_closed"]);
    assert!(closes.is_empty(), "{closes}");
}

#[test]
fn a_negated_or_punctuated_retraction_answer_never_reads_affirmative() {
    assert!(is_affirmative_retraction_answer(
        "Retract it as a junk row."
    ));
    assert!(!is_affirmative_retraction_answer("Retract? No."));
    assert!(!is_affirmative_retraction_answer("Retract nothing."));
    assert!(!is_affirmative_retraction_answer("Do not retract it."));
    assert!(!is_affirmative_retraction_answer("keep it for now"));
    assert!(is_affirmative_retraction_answer("yes"));
    // The fallback path names the action; a bare yes arms nothing there.
    assert!(!retraction_intent_lead("yes"));
    assert!(retraction_intent_lead("Retract it."));
}

#[test]
fn an_answered_retraction_question_retracts_the_law_in_the_same_step() {
    // The retraction writer resolves the machine default store, so the
    // test pins FNO_HOME/FNO_REPO_ROOT the way the law door tests do.
    let env = crate::law_match::scope_tests::DoorEnv::new();
    let graph = env.0.path().join("graph.json");
    // The live law: an operator row after the lane cutover, seeded
    // where all_decision_rows reads.
    let law = decision("q-law", "d-2ffae9ba", "y");
    crate::backlog::api::decision_record(&crate::backlog::api::Store::new(&graph), law).unwrap();

    // (a) The stamped ask: an affirmative board answer retracts.
    let subject = "law-retract:d-2ffae9ba";
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "q-retract", Some("Retract it as a junk row."));
    req.graph = graph.clone();
    seed_question(
        &req,
        &ask(
            "q-retract",
            "Retract the junk law d-2ffae9ba?",
            Some(subject),
            Some("x-aaaa"),
        ),
    );
    let result = run_clear(&req);
    assert_eq!(result.exit_code, 0, "{:?}", result.lines);
    assert!(
        result
            .lines
            .iter()
            .any(|l| l.contains("operator retraction recorded for d-2ffae9ba")),
        "{:?}",
        result.lines
    );
    let (rows, _) = crate::law_match::all_decision_rows().unwrap();
    let retired = crate::decision_index::retirement_map(&rows);
    assert!(
        retired.contains_key("d-2ffae9ba"),
        "reads retracted: {retired:?}"
    );
    let retraction = rows
        .iter()
        .find(|r| r.get("_event_type").and_then(Value::as_str) == Some("decision_retracted"))
        .expect("a retraction row landed");
    assert_eq!(retraction["authority_source"], "operator");
    assert_eq!(retraction["retracted_by"], "operator");
    assert_eq!(retraction["attested_by"], "question-board");
    let decisions = graph_decisions(&req);
    let row = decisions
        .iter()
        .find(|r| r["subject"] == subject)
        .expect("decision at the retraction subject");
    assert_eq!(row["authority_source"], "operator");
    assert_eq!(row["decision"], "Retract it as a junk row.");

    // (b) A hold answer records law at the subject and retracts nothing.
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "q-hold", Some("Keep it."));
    req.graph = graph.clone();
    seed_question(
        &req,
        &ask(
            "q-hold",
            "Retract the junk law d-2ffae9ba?",
            Some(subject),
            Some("x-aaaa"),
        ),
    );
    let result = run_clear(&req);
    assert_eq!(result.exit_code, 0, "{:?}", result.lines);
    assert!(
        result.lines.iter().any(|l| l.contains("retracts nothing")),
        "{:?}",
        result.lines
    );
    let (rows, _) = crate::law_match::all_decision_rows().unwrap();
    assert_eq!(
        rows.iter()
            .filter(|r| r.get("_event_type").and_then(Value::as_str) == Some("decision_retracted"))
            .count(),
        1,
        "the hold retracts nothing"
    );

    // (c) An agent clear is refused outright; no retraction lands.
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "q-agent", Some("Retract it."));
    req.graph = graph.clone();
    req.provenance = json!({"decided_by": "agent-1", "authority_source": "agent"});
    req.caller.as_mut().unwrap().ancestry_handle = Some("agent-1".to_string());
    seed_question(
        &req,
        &ask(
            "q-agent",
            "Retract the junk law d-2ffae9ba?",
            Some(subject),
            Some("x-aaaa"),
        ),
    );
    let result = run_clear(&req);
    assert_eq!(result.exit_code, 3, "{:?}", result.lines);
    let (rows, _) = crate::law_match::all_decision_rows().unwrap();
    assert_eq!(
        rows.iter()
            .filter(|r| r.get("_event_type").and_then(Value::as_str) == Some("decision_retracted"))
            .count(),
        1,
        "an agent answer never retracts"
    );

    // (d) The fallback: a subject-less ask citing the law in its text.
    let law2 = decision("q-law2", "d-e6084242", "the second junk law");
    crate::backlog::api::decision_record(&crate::backlog::api::Store::new(&graph), law2).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "q-fallback", Some("Retract it."));
    req.graph = graph.clone();
    seed_question(
        &req,
        &ask(
            "q-fallback",
            "Should we retract the junk law d-e6084242?",
            None,
            Some("x-aaaa"),
        ),
    );
    let result = run_clear(&req);
    assert_eq!(result.exit_code, 0, "{:?}", result.lines);
    assert!(
        result
            .lines
            .iter()
            .any(|l| l.contains("operator retraction recorded for d-e6084242")),
        "{:?}",
        result.lines
    );
}

/// A head-scoped worker ask on a node, with the asker session id set.
fn ask_scoped(qid: &str, asker: &str, subject: &str, node: &str, ts: &str) -> Value {
    json!({
        "ts": ts,
        "type": "operator_question",
        "source": "test",
        "data": {
            "question_id": qid,
            "question": "approve the look?",
            "asker": asker,
            "session_id": format!("sess-{asker}"),
            "subject": subject,
            "node": node,
        },
    })
}

fn lead_caller(req: &mut ClearRequest, node: &str) {
    let caller = req.caller.as_mut().unwrap();
    caller.teamed = true;
    caller.scope_nodes = Some(BTreeSet::from([node.to_string()]));
    caller.asker_gone = Some(|_| false);
}

#[test]
fn a_scope_lead_rules_a_live_workers_question_unless_the_class_is_user_only() {
    for (qid, class, code) in [("q-live", "public-surface", 0), ("q-taste", "taste", 3)] {
        let tmp = tempfile::tempdir().unwrap();
        let mut req = request(&tmp, qid, Some("ruled: ship it"));
        req.provenance = json!({"decided_by": "01a0cbdd", "authority_source": "role"});
        lead_caller(&mut req, "x-1");
        let mut ask = ask_scoped(
            qid,
            "49a80492",
            "which lane?",
            "x-1",
            "2026-11-26T20:00:00Z",
        );
        ask["data"]["class"] = json!(class);
        seed_question(&req, &ask);
        let result = run_clear(&req);
        assert_eq!(result.exit_code, code, "{class}: {:?}", result.lines);
    }
}

#[test]
fn a_lead_withdraws_a_question_superseded_by_a_newer_ask_in_its_scope() {
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(
        &tmp,
        "q-stale",
        Some("superseded: q-new2 re-asks at head bbb2222"),
    );
    req.provenance = json!({"decided_by": "01a0cbdd", "authority_source": "role"});
    lead_caller(&mut req, "x-1");
    seed_question(
        &req,
        &ask_scoped(
            "q-stale",
            "49a80492",
            "approve the look at aaa1111",
            "x-1",
            "2026-10-29T22:52:22Z",
        ),
    );
    seed_question(
        &req,
        &ask_scoped(
            "q-new2",
            "49a80492",
            "approve the look at bbb2222",
            "x-1",
            "2026-10-29T23:26:00Z",
        ),
    );

    let result = run_clear(&req);

    assert_eq!(result.exit_code, 0, "{:?}", result.lines);
    assert!(
        result
            .lines
            .iter()
            .any(|l| l.contains("withdrawn by lead 01a0cbdd")),
        "{:?}",
        result.lines
    );
    // Closes as coordination: no decision row lands on the user's lane.
    assert!(rows(&req.journal_path, &["operator_decision"]).is_empty());
    assert_eq!(
        rows(&req.journal_path, &["operator_question_closed"]).len(),
        1
    );
}

#[test]
fn a_lead_cannot_withdraw_the_newest_ask_of_a_family_while_the_asker_is_live() {
    // The target is the family's newest ask on the node: the older
    // same-family sibling and the newer different-family sibling prove
    // recency and family are both load-bearing, so only the asker's own
    // withdrawal stays available.
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "q-new2", Some("ship it"));
    req.provenance = json!({"decided_by": "01a0cbdd", "authority_source": "role"});
    lead_caller(&mut req, "x-1");
    seed_question(
        &req,
        &ask_scoped(
            "q-stale",
            "49a80492",
            "approve the look at aaa1111",
            "x-1",
            "2026-10-29T22:52:22Z",
        ),
    );
    seed_question(
        &req,
        &ask_scoped(
            "q-new2",
            "49a80492",
            "approve the look at bbb2222",
            "x-1",
            "2026-10-29T23:26:00Z",
        ),
    );
    seed_question(
        &req,
        &ask_scoped(
            "q-new3",
            "49a80492",
            "other subject at ccc3333",
            "x-1",
            "2026-10-29T23:40:00Z",
        ),
    );

    let result = run_clear(&req);

    assert_eq!(result.exit_code, 3, "{:?}", result.lines);
    assert!(
        result
            .lines
            .iter()
            .any(|l| l.contains("newer ask on the node supersedes it")),
        "{:?}",
        result.lines
    );
    assert!(rows(&req.journal_path, &["operator_question_closed"]).is_empty());
}

#[test]
fn a_lead_withdraws_a_board_copy_a_recorded_decision_answered() {
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(
        &tmp,
        "q-parallel",
        Some("answered by decision d-1; the board copy retires"),
    );
    req.provenance = json!({"decided_by": "01a0cbdd", "authority_source": "role"});
    lead_caller(&mut req, "x-1");
    seed_question(
        &req,
        &ask_scoped(
            "q-parallel",
            "49a80492",
            "crate home for the app shell",
            "x-1",
            "2026-11-12T01:00:00Z",
        ),
    );
    // The lead already ruled the subject: the decision answers q-parallel.
    recorded_decision(
        &req,
        "q-parallel",
        "d-1",
        "crate home is the fno-app crate",
        "role",
    );

    let result = run_clear(&req);

    assert_eq!(result.exit_code, 0, "{:?}", result.lines);
    assert!(
        result
            .lines
            .iter()
            .any(|l| l.contains("withdrawn by lead 01a0cbdd")),
        "{:?}",
        result.lines
    );
    // Closes as coordination: the decision stands, no second decision row.
    assert!(rows(&req.journal_path, &["operator_decision"]).is_empty());
    assert_eq!(
        rows(&req.journal_path, &["operator_question_closed"]).len(),
        1
    );
}

fn yes(_: &str) -> bool {
    true
}

fn no(_: &str) -> bool {
    false
}

#[test]
#[allow(clippy::indexing_slicing)]
fn a_lead_withdraws_on_a_stated_ground_and_a_refusal_names_the_check() {
    let dup = |id: &str| WithdrawGround::DuplicateOf(id.to_string());
    let expired = |text: &str| WithdrawGround::Expired(text.to_string());
    // (teamed, the top lead, the asker is live)
    let lead = (true, false, false);
    let cases: [(&str, WithdrawGround, (bool, bool, bool), i32, &str); 11] = [
        (
            "q-old",
            dup("q-twin"),
            lead,
            0,
            "lead 01a0cbdd: duplicate of q-twin",
        ),
        ("q-old", dup("q-old"), lead, 3, "the question itself"),
        ("q-old", dup("q-far"), lead, 3, "q-far is on x-2"),
        ("q-old", dup("q-dead"), lead, 3, "closed with no answer"),
        ("q-old", dup("q-none"), lead, 3, "stays open"),
        (
            "q-old",
            expired("runs start"),
            lead,
            0,
            "expired: runs start",
        ),
        ("q-old", expired(" "), lead, 3, "needs --evidence"),
        (
            "q-old",
            expired("x"),
            (true, false, true),
            3,
            "is live and still owns it",
        ),
        (
            "q-old",
            dup("q-twin"),
            (false, false, false),
            3,
            "holds no live team",
        ),
        ("q-bare", expired("x"), lead, 3, "only the top lead"),
        ("q-bare", expired("x"), (true, true, false), 0, "expired: x"),
    ];
    for (qid, ground, (teamed, top, live), code, says) in cases {
        let tmp = tempfile::tempdir().unwrap();
        let mut req = request(&tmp, qid, None);
        req.provenance = json!({});
        req.ground = Some(ground);
        lead_caller(&mut req, "x-1");
        let caller = req.caller.as_mut().unwrap();
        caller.ancestry_handle = Some("01a0cbdd".into());
        (caller.teamed, caller.top, caller.asker_live) =
            (teamed, top, Some(if live { yes } else { no }));
        for (id, node) in [
            ("q-old", "x-1"),
            ("q-twin", "x-1"),
            ("q-far", "x-2"),
            ("q-dead", "x-1"),
        ] {
            let mut row = ask_scoped(id, "49a80492", "license", node, "2026-12-08T00:00:00Z");
            // The deny classes bar an answer, never a withdrawal.
            row["data"]["class"] = json!("irreversible");
            seed_question(&req, &row);
        }
        seed_question(&req, &ask_with_session("q-bare", "49a80492", "sess-bare"));
        seed_question(
            &req,
            &json!({"ts": "2026-12-08T00:01:00Z", "type": "operator_question_closed",
                "source": "target", "data": {"question_id": "q-dead", "reason": "withdrawn"}}),
        );

        let result = run_clear(&req);

        assert_eq!(result.exit_code, code, "{says}: {:?}", result.lines);
        assert!(result.lines[0].contains(says), "{says}: {:?}", result.lines);
        let closes = rows(&req.journal_path, &["operator_question_closed"]);
        assert_eq!(closes.len(), usize::from(code == 0), "{says}");
        assert_eq!(result.deliveries.len(), closes.len(), "{says}");
        if let Some(close) = closes.first() {
            assert_eq!(close["data"]["question_id"], qid);
            assert!(close["data"]["answer"].is_null(), "{close}");
            let twin = says.contains("duplicate").then_some("q-twin");
            assert_eq!(close["data"]["duplicate_of"].as_str(), twin);
            assert!(result.deliveries[0].body.is_some());
        }
        assert!(
            graph_decisions(&req).is_empty(),
            "a withdrawal is no ruling"
        );
    }

    // A rung that names a session with no live team gives it no withdrawal.
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "q-held", None);
    req.provenance = json!({});
    req.ground = Some(expired("x"));
    req.closed_by = Some("s-was-lead".into());
    let caller = req.caller.as_mut().unwrap();
    caller.ancestry_handle = Some("01a0cbdd".into());
    caller.asker_live = Some(no);
    let mut held = ask_from("q-held", "s-w", "which lane?");
    held["data"]["rung"] = json!({"level": "lead", "holder_session": "s-was-lead"});
    seed_question(&req, &held);
    let result = run_clear(&req);
    assert!(
        result.lines[0].contains("holds no live team"),
        "{:?}",
        result.lines
    );
}

/// On a copy, the user's chat answer and a withdrawal travel marked as what
/// they are, an agent's answer never does, and a machine that no longer beats
/// leaves the close to this one.
#[test]
#[allow(clippy::indexing_slicing)]
fn a_copy_sends_the_chat_answer_and_the_withdrawal_and_refuses_an_agents_answer() {
    use crate::question_bus::Relay;
    let chat = json!({"authority_source": "chat_attested", "decided_by": "user",
        "relayed_by": "01a0cbdd", "quote": "yes close"});
    let role = json!({"authority_source": "role", "decided_by": "01a0cbdd"});
    let unquoted = json!({"authority_source": "chat_attested", "decided_by": "user"});
    // (provenance or a withdrawal, the origin beats, its build takes a
    // ruling, exit, relays, closes)
    for (name, provenance, beats, takes, code, relayed, closed) in [
        ("chat", Some(&chat), true, false, 0, 1, 0),
        ("chat, rung holder", Some(&chat), true, true, 0, 1, 0),
        ("chat, origin gone", Some(&chat), false, false, 0, 0, 1),
        ("role, old origin", Some(&role), true, false, 3, 0, 0),
        ("role, no live role", Some(&role), true, true, 3, 0, 0),
        ("role", Some(&role), true, true, 0, 1, 0),
        ("role, origin gone", Some(&role), false, true, 3, 0, 0),
        ("no quote", Some(&unquoted), true, true, 3, 0, 0),
        ("withdrawal", None, true, false, 0, 1, 0),
        ("withdrawal, origin gone", None, false, false, 0, 0, 1),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let mut req = request(&tmp, "q-9@hostb", provenance.map(|_| "yes"));
        req.provenance = provenance.cloned().unwrap_or_else(|| json!({}));
        if provenance.is_none() {
            req.ground = Some(WithdrawGround::Expired("runs start again".into()));
        }
        lead_caller(&mut req, "x-1");
        let caller = req.caller.as_mut().unwrap();
        caller.ancestry_handle = Some("01a0cbdd".into());
        caller.asker_live = Some(no);
        caller.origin_beats = Some(if beats { yes } else { no });
        let mut copy = ask_scoped(
            "q-9@hostb",
            "49a80492",
            "lane",
            "x-1",
            "2026-11-03T00:00:00Z",
        );
        copy["data"]["origin_machine"] = json!("m-other");
        copy["data"]["origin_question_id"] = json!("q-9");
        copy["data"]["host"] = json!("hostb");
        if takes {
            copy["data"]["takes_ruling"] = json!(true);
        }
        if name == "chat, rung holder" {
            copy["data"]["rung"] = json!({"level": "lead", "holder_session": "test-agent"});
        }
        seed_question(&req, &copy);
        if name == "role, no live role" {
            req.caller.as_mut().unwrap().teamed = false;
        }

        let result = run_clear(&req);

        assert_eq!(result.exit_code, code, "{name}: {:?}", result.lines);
        let relays = crate::question_bus::relays(&req.index_path, "q-9@hostb");
        assert_eq!(relays.len(), relayed, "{name}: {relays:?}");
        match (relays.first(), provenance) {
            (
                Some(Relay::Chat {
                    quote, relayed_by, ..
                }),
                Some(_),
            ) => {
                assert_eq!(quote, "yes close");
                assert_eq!(relayed_by.as_deref(), Some("01a0cbdd"));
            }
            (Some(Relay::Withdraw { expired, .. }), None) => assert!(*expired),
            (
                Some(Relay::Withdraw {
                    reason,
                    ruling: Some(_),
                    ..
                }),
                Some(_),
            ) => assert!(reason.starts_with("ruled by 01a0cbdd: yes"), "{reason}"),
            (None, _) => {}
            other => panic!("{name}: {other:?}"),
        }
        // An older daemon publishes every unsuperseded row as the user's own.
        let answers = rows(&req.index_path, &["attention_answer"]);
        assert!(
            answers.iter().all(|row| row["data"]["superseded"] == true),
            "{name}: {answers:?}"
        );
        let closes = rows(&req.index_path, &["operator_question_closed"]);
        assert_eq!(closes.len(), closed, "{name}");
        let ruled = graph_decisions(&req);
        assert_eq!(ruled.len(), usize::from(name == "chat, origin gone"));
        if let Some(ruling) = ruled.first() {
            assert_eq!(ruling["authority_source"], "chat_attested");
        }
        if relayed == 1 {
            let again = run_clear(&req);
            assert_eq!(again.exit_code, 3, "{name}: {:?}", again.lines);
        }
    }
}

/// The one line an agent relays to reach the user names the question,
/// carries the attested authority, and asks for quoted words. Pinned
/// here at the producer; the relay-source sweep that used to re-check
/// it from the loopcheck holds gate was cut under the G3 keep rules.
#[test]
fn clear_answer_line_pins_question_authority_and_quote() {
    let line = chat_answer_line("q-1");
    assert!(
        line.contains("clear q-1") && line.contains("--authority chat_attested --quote"),
        "{line}"
    );
}

#[test]
fn a_raw_answer_row_closes_as_unproven_and_rejects_other_text() {
    let env = crate::law_match::scope_tests::DoorEnv::new();
    for (options, option, words, expected) in [
        (json!([]), None, "chosen", "chosen"),
        (
            json!([{"n":1,"text":"chosen"}]),
            Some(1),
            "because",
            "chosen - notes: because",
        ),
        (json!(["chosen"]), Some(1), "", "chosen"),
    ] {
        for sink in ["remote", "mux", "telegram"] {
            let tmp = tempfile::tempdir().unwrap();
            let mut req = request(&tmp, "q-raw", Some("different"));
            req.proven = false;
            req.closed_by = None;
            let question = json!({"ts":"2026-12-22T00:00:00Z","type":"operator_question","source":"test","data":{"question_id":"q-raw","question":"which lane?","asker":"asking-worker","options":options}});
            let file_answer = match option {
                Some(n) => crate::attention_file::FileAnswer::Option(n),
                None => crate::attention_file::FileAnswer::Words(words.to_string()),
            };
            let home = req.home.as_ref().unwrap();
            req.index_path = crate::provider_cap::questions_path(home);
            seed_question(&req, &question);
            // The row alone, as a worker that writes the journal leaves it.
            crate::attention_arm::append_answer_row_stamped(
                home,
                "q-raw",
                sink,
                &file_answer,
                Some(words),
                "sink",
                "needs_door",
                sink,
                None,
                crate::attention_arm::Lane::Elsewhere,
            )
            .unwrap();
            assert_eq!(run_clear(&req).exit_code, 3);
            req.answer = Some(expected.into());

            let result = run_clear(&req);

            assert_eq!(result.exit_code, 0, "{:?}", result.lines);
            assert_eq!(result.closed.len(), 1);
            let told = result.deliveries.first().expect("the asker is told");
            assert_eq!(told.asker, "asking-worker");
            assert_eq!(told.caveat, Some(Caveat::Unproven));
            assert_eq!(
                rows(&req.index_path, &["operator_question_closed"]).len(),
                1
            );
            let decisions = graph_decisions(&req);
            assert_eq!(decisions.len(), 1, "{decisions:?}");
            let row = decisions.first().unwrap();
            assert!(crate::decision_index::is_unproven(row), "{row}");
            assert_eq!(row.pointer("/decision"), Some(&json!(expected)));
            assert_eq!(trusted_rulings(env.0.path()), 0);
        }
    }
}

/// Inside a target worktree the close carries the run id, so only the
/// process's own session record proves the asker. A copied id never does.
#[test]
fn only_the_asking_process_withdraws_when_the_close_names_the_run() {
    let asker = "b46339b3-ff15-47de-89b6-5dc7d39b0269";
    let other = "469133f3-4ce2-4195-8275-955adb2ca285";

    // What the process walk reads: the nearest harness's own record.
    let tmp = tempfile::tempdir().unwrap();
    for (pid, session) in [(20, asker), (40, other)] {
        let record = json!({"sessionId": session}).to_string();
        std::fs::write(tmp.path().join(format!("{pid}.json")), record).unwrap();
    }
    let table: BTreeMap<u32, ProcRow> = [
        (20, 1, "claude bg-spare --bg-spare sock"),
        (21, 20, "/bin/zsh -c run"),
        (30, 21, "codex exec"),
        (40, 21, "claude -p hi"),
        (50, 21, "claude -p no-record"),
    ]
    .into_iter()
    .map(|(pid, ppid, command)| {
        let row = ProcRow {
            pid,
            ppid,
            state: 'S',
            elapsed_s: 0,
            cpu_pct: 0.0,
            rss_kb: 0,
            command: command.to_string(),
        };
        (pid, row)
    })
    .collect();
    let dirs = [tmp.path().to_path_buf()];
    for (from, expected) in [(21, Some(asker)), (30, None), (40, Some(other)), (50, None)] {
        let found = process_session(&table, from, &dirs);
        assert_eq!(found.as_deref(), expected, "from pid {from}");
    }

    // What the door does with it. `typed` is an id the caller put in the
    // request; the handle is what a copied env value resolves to.
    for (name, process, typed, allowed) in [
        ("the asker", Some(asker), None, true),
        ("another session", Some(other), None, false),
        ("copied env value", Some(other), Some("b46339b3"), false),
        ("typed decided_by", None, Some(asker), false),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let mut req = request(&tmp, "q-run", None);
        req.closed_by = Some("9463e795-8931-4e24-9316-382c8e125fe7".to_string());
        req.provenance = match typed {
            Some(id) => json!({"decided_by": id, "authority_source": "agent"}),
            None => json!({}),
        };
        let caller = req.caller.as_mut().unwrap();
        caller.ancestry_handle = Some("b46339b3".to_string());
        caller.process_session = process.map(str::to_string);
        seed_question(&req, &ask_with_session("q-run", "b46339b3", asker));
        let result = run_clear(&req);
        let closed = result.exit_code == 0;
        assert_eq!(closed, allowed, "{name}: {:?}", result.lines);
    }

    // Outside a worktree the close carries an env id, which a session can
    // export. Its own process record still names it.
    let tmp = tempfile::tempdir().unwrap();
    let mut req = request(&tmp, "q-run", None);
    req.closed_by = Some(asker.to_string());
    req.provenance = json!({});
    let caller = req.caller.as_mut().unwrap();
    caller.ancestry_handle = Some("b46339b3".to_string());
    caller.process_record = Some(other.to_string());
    seed_question(&req, &ask_with_session("q-run", "b46339b3", asker));
    let result = run_clear(&req);
    assert_ne!(result.exit_code, 0, "an exported id: {:?}", result.lines);
}

/// The lead on a question's rung closes a user-only class only with the
/// user's quoted chat answer, never with a ruling of its own. A copy of
/// another machine's question sends that answer there.
#[test]
fn the_rung_holder_passes_on_a_quoted_chat_answer_and_rules_no_user_only_class() {
    let chat = json!({"authority_source": "chat_attested", "decided_by": "user",
        "quote": "yes, do it"});
    let blank = json!({"authority_source": "chat_attested", "decided_by": "user",
        "quote": "  "});
    let unquoted = json!({"authority_source": "chat_attested", "decided_by": "user"});
    let role = json!({"authority_source": "role", "decided_by": "01a0cbdd"});
    let agent = json!({"authority_source": "agent", "decided_by": "01a0cbdd"});
    for class in [
        "irreversible",
        "money-security",
        "outside-reach",
        "taste",
        "law-change",
    ] {
        // (case, provenance, copy of a peer's question, exit)
        for (name, provenance, peer, code) in [
            ("quoted chat", &chat, false, 0),
            ("blank quote", &blank, false, 3),
            ("no quote", &unquoted, false, 3),
            ("role", &role, false, 3),
            ("agent", &agent, false, 3),
            ("quoted chat, copy", &chat, true, 0),
            ("role, copy", &role, true, 3),
            ("agent, copy", &agent, true, 3),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let mut req = request(&tmp, "q-rung", Some("yes"));
            req.provenance = provenance.clone();
            req.closed_by = Some("sess-lead".into());
            let caller = req.caller.as_mut().unwrap();
            caller.ancestry_handle = Some("01a0cbdd".into());
            caller.origin_beats = Some(yes);
            let ask = json!({
                "ts": "2026-11-03T00:00:00Z",
                "type": "operator_question",
                "source": "test",
                "data": {
                    "question_id": "q-rung",
                    "question": "do it?",
                    "asker": "49a80492",
                    "node": "x-1",
                    "class": class,
                    "rung": {"level": "lead", "holder_session": "sess-lead"},
                    "origin_machine": peer.then_some("m-other"),
                    "origin_question_id": peer.then_some("q-9"),
                    "host": peer.then_some("hostb"),
                },
            });
            seed_question(&req, &ask);

            let result = run_clear(&req);

            let case = format!("{class}, {name}: {:?}", result.lines);
            assert_eq!(result.exit_code, code, "{case}");
            let closes = rows(&req.index_path, &["operator_question_closed"]);
            assert_eq!(closes.len(), usize::from(code == 0 && !peer), "{case}");
            let relays = crate::question_bus::relays(&req.index_path, "q-rung");
            assert_eq!(relays.len(), usize::from(code == 0 && peer), "{case}");
        }
    }
}
