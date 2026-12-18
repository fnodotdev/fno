use super::*;
use serde_json::json;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

const NOW: u64 = 1_788_523_200; // 2026-09-04T12:00 to the second

fn temp_store(name: &str) -> PathBuf {
    // pid + counter: same-process tests must not share a store.
    static SEQ: AtomicU64 = AtomicU64::new(0);
    std::env::temp_dir().join(format!(
        "fno-lead-settle-{}-{}-{name}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ))
}

type Log = Rc<RefCell<Vec<String>>>;

fn mail_log(log: Log) -> impl FnMut(&str, &str) -> bool {
    move |scope: &str, text: &str| {
        log.borrow_mut().push(format!("{scope}: {text}"));
        true
    }
}

/// One open-PR listing row: the GraphQL field names `gh pr list --json`
/// prints.
fn listed_row(number: i64, head: &str, mergeable: &str, state: &str, rollup: Value) -> Value {
    json!({
        "number": number,
        "headRefOid": head,
        "mergeable": mergeable,
        "mergeStateStatus": state,
        "statusCheckRollup": rollup,
    })
}

fn green_rollup() -> Value {
    json!([{"name": "ci", "status": "COMPLETED", "conclusion": "SUCCESS"}])
}

fn red_rollup() -> Value {
    json!([{"name": "ci", "status": "COMPLETED", "conclusion": "FAILURE"}])
}

fn team(scope: &str, nodes: Value) -> Value {
    json!({
        "holder": "sess-1", "level": 1, "scope": scope,
        "status": "manifest-only",
        "scope_nodes": {"status": "ok", "owned_total": 1, "nodes": nodes},
    })
}

fn covered_node(id: &str, pr: i64, owned: Value) -> Value {
    json!({"id": id, "owned": owned, "pr_number": pr, "cwd": "/r"})
}

/// AC1: one green settle mails once; the second pass dedupes.
#[test]
fn a_green_settle_mails_once_and_the_second_pass_is_quiet() {
    a_cheap_lane_settle_mails_the_seat_once_per_head();
    let store = temp_store("ac1");
    let payload = json!({"teams": [team("s1", json!([covered_node("x-1", 7, json!(true))]))]});
    let graph = |_pr: i64| -> Result<Vec<Value>, String> { Ok(vec![]) };
    let rows = vec![listed_row(
        7,
        "abcdef1234567890",
        "MERGEABLE",
        "CLEAN",
        green_rollup(),
    )];
    let mut list = move |_cwd: &Path| -> Result<Vec<Value>, String> { Ok(rows.clone()) };
    let log = Log::new(RefCell::new(Vec::new()));
    let mut mail = mail_log(Rc::clone(&log));
    let out = evaluate(&payload, &store, &graph, &mut list, &mut mail, None, NOW);
    assert_eq!(out.mailed, 1);
    assert_eq!(out.reads, 1, "one listing answers every covered PR");
    assert_eq!(log.borrow().len(), 1);
    assert!(log.borrow()[0].contains("s1: PR #7 on x-1 settled green at abcdef123456"));
    assert!(log.borrow()[0].contains("GitHub reads it clean."));
    let out = evaluate(
        &payload,
        &store,
        &graph,
        &mut list,
        &mut mail,
        None,
        NOW + 300,
    );
    assert_eq!(out.mailed, 0);
    assert_eq!(log.borrow().len(), 1);
}

/// AC6: a failed send stores no token, so the next pass sends again.
#[test]
fn a_failed_send_retries_the_next_pass() {
    let store = temp_store("ac6");
    let payload = json!({"teams": [team("s1", json!([covered_node("x-1", 7, json!(true))]))]});
    let graph = |_pr: i64| -> Result<Vec<Value>, String> { Ok(vec![]) };
    let rows = vec![listed_row(
        7,
        "abcdef1234567890",
        "MERGEABLE",
        "CLEAN",
        green_rollup(),
    )];
    let mut list = move |_cwd: &Path| -> Result<Vec<Value>, String> { Ok(rows.clone()) };
    let log = Log::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&log);
    let mut mail = move |scope: &str, text: &str| -> bool {
        sink.borrow_mut().push(format!("{scope}: {text}"));
        false
    };
    let out = evaluate(&payload, &store, &graph, &mut list, &mut mail, None, NOW);
    assert_eq!(out.mailed, 0);
    let out = evaluate(
        &payload,
        &store,
        &graph,
        &mut list,
        &mut mail,
        None,
        NOW + 300,
    );
    assert_eq!(out.mailed, 0);
    assert_eq!(
        log.borrow().len(),
        2,
        "the send retried instead of deduping"
    );
}

/// A red row mails nothing and stores no settle token.
#[test]
fn a_red_row_mails_nothing() {
    let store = temp_store("red");
    let payload = json!({"teams": [team("s1", json!([covered_node("x-1", 7, json!(true))]))]});
    let graph = |_pr: i64| -> Result<Vec<Value>, String> { Ok(vec![]) };
    let rows = vec![listed_row(
        7,
        "abcdef1234567890",
        "MERGEABLE",
        "CLEAN",
        red_rollup(),
    )];
    let mut list = move |_cwd: &Path| -> Result<Vec<Value>, String> { Ok(rows.clone()) };
    let log = Log::new(RefCell::new(Vec::new()));
    let mut mail = mail_log(Rc::clone(&log));
    let out = evaluate(&payload, &store, &graph, &mut list, &mut mail, None, NOW);
    assert_eq!(out.mailed, 0);
    assert!(log.borrow().is_empty());
    assert!(crate::operator_notice::stored_token(&store, &settle_key("s1", "x-1")).is_none());
}

fn node_row(model: &str) -> Value {
    json!({"id": "x-1", "sessions": [
        {"phase": "execute", "observed_model": {"kind": "observed", "model": model}},
    ]})
}

/// A cheaper-lane PR that settles green mails the lead and the review seat
/// once per head; a frontier-built PR mails only the lead.
fn a_cheap_lane_settle_mails_the_seat_once_per_head() {
    let run = |model: &'static str, name: &str| {
        let store = temp_store(name);
        let payload = json!({"teams": [team("s1", json!([covered_node("x-1", 7, json!(true))]))]});
        let graph = move |_pr: i64| Ok::<Vec<Value>, String>(vec![node_row(model)]);
        let rows = vec![listed_row(
            7,
            "abcdef1234567890",
            "MERGEABLE",
            "CLEAN",
            green_rollup(),
        )];
        let mut list = move |_cwd: &Path| Ok::<Vec<Value>, String>(rows.clone());
        let lead = Log::new(RefCell::new(Vec::new()));
        let mut mail = mail_log(Rc::clone(&lead));
        let seat_log = Log::new(RefCell::new(Vec::new()));
        let mut seat_mail = mail_log(Rc::clone(&seat_log));
        let is_frontier = |m: &str| m.starts_with("claude-opus");
        for now in [NOW, NOW + 300] {
            let seat = Seat {
                is_frontier: &is_frontier,
                name: "review-seat",
                mail: &mut seat_mail,
            };
            evaluate(
                &payload,
                &store,
                &graph,
                &mut list,
                &mut mail,
                Some(seat),
                now,
            );
        }
        let seat_mails = seat_log.borrow().clone();
        let lead_mails = lead.borrow().len();
        (lead_mails, seat_mails)
    };
    let (lead, seat) = run("claude-sonnet-5-5", "seat-sonnet");
    assert_eq!(lead, 1);
    assert_eq!(seat.len(), 1);
    let mail = seat.first().expect("one seat mail");
    assert!(mail.starts_with("review-seat: frontier review owed: PR #7 on x-1 in /r settled"));
    assert!(mail.contains("claude-sonnet-5-5"));
    let (lead, seat) = run("claude-opus-5-5", "seat-opus");
    assert_eq!(lead, 1);
    assert!(seat.is_empty());
}
