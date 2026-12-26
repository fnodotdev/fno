//! The check of a replica against the primary, on two machines.

use super::super::check::{compare, repair, Report, Verdict};
use super::*;

/// Run `sql` on `m` and lose its outbox, the way a refused insert once did:
/// the row stays here and nothing sends it.
fn stray(m: &Machine, sql: &str) {
    let connection = crate::backlog::open(&m.graph).unwrap();
    connection.execute_batch(sql).unwrap();
    connection
        .execute("DELETE FROM backlog_outbox", [])
        .unwrap();
}

/// Run `sql` on `m`, send it, and read it back.
fn shared(m: &Machine, sql: &str) {
    let connection = crate::backlog::open(&m.graph).unwrap();
    connection.execute_batch(sql).unwrap();
    drop(connection);
    flush(&m.graph).unwrap();
    sync(&m.graph).unwrap();
}

fn note(node: &str, seq: i64, body: &str) -> String {
    format!(
        "INSERT INTO comments (node_id, seq, created_at, body, kind)
         VALUES ('{node}', {seq}, '2026-10-2{seq}T00:00:00Z', '{body}', 'progress');"
    )
}

fn check(primary: &test_primary::Primary, m: &Machine, drops: &[&str]) -> Report {
    let drops = drops.iter().map(|d| d.to_string()).collect();
    compare(&primary.remote, &m.graph, &drops).unwrap()
}

fn verdicts(report: &Report) -> Vec<(&str, Verdict)> {
    let rows = report.found.iter();
    rows.map(|f| (f.name.as_str(), f.verdict)).collect()
}

/// How many rows `sql` counts on the primary.
fn on_primary(primary: &test_primary::Primary, sql: &str) -> i64 {
    let held = primary.db.lock().unwrap();
    held.query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn a_row_one_machine_holds_is_found_and_sent_to_the_other() {
    let (primary, a, b) = pair();
    on(&primary, &a);
    shared(&a, &note("x-1", 0, "both"));
    stray(&a, &note("x-1", 1, "lost"));
    stray(
        &a,
        "INSERT INTO relations (node_id, related_node_id, type, listed_on, seq)
         VALUES ('x-1', 'x-2', 'blocks', 'x-2', 0);",
    );
    let found = check(&primary, &a, &[]);
    let expected = [
        ("comments/x-1/1", Verdict::Send),
        ("relations/x-1/x-2/blocks", Verdict::Send),
    ];
    assert_eq!(verdicts(&found), expected);
    // The check alone wrote nothing on either side.
    assert_eq!(outbox(&a), 0);
    assert_eq!(on_primary(&primary, "SELECT COUNT(*) FROM comments"), 1);

    let done = repair(&primary.remote, &a.graph, &found).unwrap();
    assert_eq!(done, (2, 0));
    // The same answer a second time finds each row queued.
    let again = repair(&primary.remote, &a.graph, &found).unwrap();
    assert_eq!(again, (0, 0));
    // A row that waits in the queue is on its way, not lost.
    let waiting = check(&primary, &a, &[]);
    assert_eq!((waiting.found.len(), waiting.moving), (0, 2));

    flush(&a.graph).unwrap();
    // A row that landed since the compare is not sent twice.
    let late = repair(&primary.remote, &a.graph, &found).unwrap();
    assert_eq!(late, (0, 0));
    beat(&primary, &b);
    let row = stored(&b, "x-1").unwrap();
    let text = row.pointer("/progress_notes/1/text").cloned();
    assert_eq!(text, Some(json!("lost")));
    for m in [&a, &b] {
        beat(&primary, m);
        let left = check(&primary, m, &[]);
        assert_eq!((left.found.len(), left.moving), (0, 0));
    }
    route_to_primary(None);
}

#[test]
fn a_second_copy_goes_only_when_the_primary_says_as_much() {
    let (primary, a, _b) = pair();
    on(&primary, &a);
    let session = |node: &str, seq: i64, ended: &str| {
        format!(
            "INSERT OR IGNORE INTO harnesses (id) VALUES ('claude');
             INSERT OR IGNORE INTO agent_sessions (id, harness_id) VALUES ('s-1', 'claude');
             INSERT INTO sessions (node_id, seq, phase, harness, session_id, started_at, ended_at)
             VALUES ('{node}', {seq}, 'execute', 'claude', 's-1', '2026-10-22T00:00:00Z', {ended});"
        )
    };
    let end = "'2026-10-23T00:00:00Z'";
    shared(&a, &session("x-1", 0, end));
    shared(&a, &session("x-2", 0, "NULL"));
    stray(&a, &session("x-1", 1, "NULL"));
    // This copy holds an end that the primary lacks.
    stray(&a, &session("x-2", 1, end));
    let found = check(&primary, &a, &[]);
    let expected = [
        ("sessions/x-1/1", Verdict::Drop),
        ("sessions/x-2/1", Verdict::Named),
    ];
    assert_eq!(verdicts(&found), expected);
    assert_eq!(repair(&primary.remote, &a.graph, &found).unwrap(), (0, 1));
    assert_eq!(outbox(&a), 0, "a local copy goes here only");
    let left = check(&primary, &a, &[]);
    assert_eq!(verdicts(&left), [("sessions/x-2/1", Verdict::Named)]);
    route_to_primary(None);
}

#[test]
fn a_value_goes_only_where_the_primary_holds_none_and_is_not_newer() {
    let (primary, a, _b) = pair();
    on(&primary, &a);
    shared(
        &a,
        "DELETE FROM node_dispatch;
         INSERT INTO node_dispatch (node_id, brief) VALUES ('x-1', 'same'), ('x-2', 'same');",
    );
    stray(&a, "UPDATE node_dispatch SET verb = 'go';");
    // A peer touched x-2 later and left the field empty.
    let later = "UPDATE node_dispatch SET updated_at = '2099-01-01T00:00:00.000Z'
                 WHERE node_id = 'x-2'";
    primary.db.lock().unwrap().execute(later, []).unwrap();
    let found = check(&primary, &a, &[]);
    let expected = [
        ("node_dispatch/x-1", Verdict::Send),
        ("node_dispatch/x-2", Verdict::Named),
    ];
    assert_eq!(verdicts(&found), expected);
    assert_eq!(repair(&primary.remote, &a.graph, &found).unwrap(), (1, 0));
    flush(&a.graph).unwrap();
    let filled = "SELECT COUNT(*) FROM node_dispatch WHERE verb = 'go'";
    assert_eq!(on_primary(&primary, filled), 1);
    route_to_primary(None);
}

#[test]
fn a_row_that_needs_a_ruling_stays_until_drop_names_it() {
    let (primary, a, _b) = pair();
    on(&primary, &a);
    // x-2 is not superseded, so the link contradicts it.
    stray(
        &a,
        "INSERT INTO relations (node_id, related_node_id, type, listed_on, seq)
         VALUES ('x-1', 'x-2', 'supersedes', 'x-1', 0);",
    );
    decide(&a, "d-probe");
    stray(
        &a,
        "PRAGMA foreign_keys=OFF;
         INSERT INTO node_decisions (node_id, event_id, seq) VALUES ('x-1', 'd-none', 0);",
    );
    let link = "relations/x-1/x-2/supersedes";
    let found = check(&primary, &a, &[]);
    let verdict = |report: &Report, name: &str| {
        let row = report.found.iter().find(|f| f.name.starts_with(name));
        row.map(|f| f.verdict)
    };
    assert_eq!(verdict(&found, link), Some(Verdict::Named));
    assert_eq!(verdict(&found, "decisions/"), Some(Verdict::Send));
    let orphan = verdict(&found, "node_decisions/x-1/d-none");
    assert_eq!(orphan, Some(Verdict::Named));

    // A name that no lost row has refuses before anything is written.
    let wrong = ["comments/x-1/9".to_string()].into_iter().collect();
    let refused = compare(&primary.remote, &a.graph, &wrong).err().unwrap();
    assert!(refused.to_string().contains("comments/x-1/9"), "{refused}");

    let ruled = check(&primary, &a, &[link]);
    assert_eq!(verdict(&ruled, link), Some(Verdict::Drop));
    assert_eq!(repair(&primary.remote, &a.graph, &ruled).unwrap(), (1, 1));
    assert_eq!(verdict(&check(&primary, &a, &[]), link), None);
    route_to_primary(None);
}

#[test]
fn a_word_that_no_action_knows_starts_nothing() {
    let run = |words: &[&str]| {
        let words: Vec<String> = words.iter().map(|w| w.to_string()).collect();
        super::super::run(&words)
    };
    assert_eq!(run(&["sync", "--help"]), 0);
    assert_eq!(run(&["sync", "--now"]), 2);
    assert_eq!(run(&["seed", "x"]), 2);
}
