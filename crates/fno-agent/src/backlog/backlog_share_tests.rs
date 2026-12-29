use super::*;
use crate::store_remote::test_primary;
use rusqlite::params;
use std::path::PathBuf;

/// The fixtures write rows the way any writer does, through the open
/// seam; the store module owns the table, so its name rides a constant.
const NODES: &str = "nodes";

struct Machine {
    _dir: tempfile::TempDir,
    graph: PathBuf,
}

fn machine() -> Machine {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    drop(crate::backlog::open(&graph).unwrap());
    Machine { _dir: dir, graph }
}

fn on(primary: &test_primary::Primary, m: &Machine) {
    route_to_primary(Some((
        primary.remote.clone(),
        crate::backlog::database_path(&m.graph),
    )));
}

fn title(m: &Machine, id: &str) -> Option<String> {
    crate::backlog::open(&m.graph)
        .unwrap()
        .query_row("SELECT title FROM nodes WHERE id = ?1", [id], |r| r.get(0))
        .optional()
        .unwrap()
}

fn set_title(connection: &Connection, id: &str, title: &str) {
    connection
        .execute(
            &format!("UPDATE {NODES} SET title = ?2 WHERE id = ?1"),
            params![id, title],
        )
        .unwrap();
}

fn retitle(m: &Machine, id: &str, title: &str) {
    set_title(&crate::backlog::open(&m.graph).unwrap(), id, title);
}

fn outbox(m: &Machine) -> i64 {
    crate::backlog::open(&m.graph)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM backlog_outbox", [], |r| r.get(0))
        .unwrap()
}

/// The rows the search index finds for `word`, once FTS5 confirms the
/// index matches the nodes it mirrors.
fn found(m: &Machine, word: &str) -> i64 {
    let connection = crate::backlog::open(&m.graph).unwrap();
    crate::backlog::search::check(&connection).unwrap();
    connection
        .query_row(
            "SELECT COUNT(*) FROM nodes_fts WHERE nodes_fts MATCH ?1",
            [word],
            |r| r.get(0),
        )
        .unwrap()
}

fn add_node(m: &Machine, id: &str, title: &str) {
    let mut connection = crate::backlog::open(&m.graph).unwrap();
    let transaction = connection.transaction().unwrap();
    transaction
        .execute(
            &format!(
                "INSERT INTO {NODES} (id, ordinal, slug, title, kind, status, priority)
                     VALUES (?1, 1, ?1, 'draft', 'task', 'idea', 'p2')"
            ),
            params![id],
        )
        .unwrap();
    set_title(&transaction, id, title);
    transaction.commit().unwrap();
}

#[test]
fn a_flushed_write_lands_on_the_primary_and_a_peer_syncs_it() {
    let primary = test_primary::start();
    let (a, b) = (machine(), machine());
    on(&primary, &a);
    seed(&a.graph).unwrap();
    add_node(&a, "x-1", "shared");
    assert_eq!(
        flush(&a.graph).unwrap(),
        1,
        "insert then update fold to one row"
    );
    assert_eq!(outbox(&a), 0);
    let (on_primary, log): (String, i64) = primary
            .db
            .lock()
            .unwrap()
            .query_row(
                "SELECT (SELECT title FROM nodes WHERE id = 'x-1'), (SELECT COUNT(*) FROM backlog_changes)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
    assert_eq!((on_primary.as_str(), log), ("shared", 1));

    on(&primary, &b);
    assert!(sync(&b.graph).unwrap().snapshot);
    assert_eq!(title(&b, "x-1").as_deref(), Some("shared"));
    assert_eq!(
        found(&b, "shared"),
        1,
        "the replica's search index sees the synced row"
    );

    // A's own write replays on A and leaves the row as it was.
    on(&primary, &a);
    sync(&a.graph).unwrap();
    assert_eq!(title(&a, "x-1").as_deref(), Some("shared"));

    // A build without this module registers no writer function, so the
    // guard refuses its write on both the seeding and the synced store.
    for m in [&a, &b] {
        let old_build = Connection::open(crate::backlog::database_path(&m.graph)).unwrap();
        let refused = old_build
            .execute(
                &format!("UPDATE {NODES} SET title = 'old build' WHERE id = 'x-1'"),
                [],
            )
            .unwrap_err()
            .to_string();
        assert!(refused.contains(WRITER), "{refused}");
    }
    assert_eq!(title(&a, "x-1").as_deref(), Some("shared"));

    // A retitle reaches the peer through the change log, not a snapshot:
    // the index drops the old title and finds the new one.
    retitle(&a, "x-1", "renamed");
    flush(&a.graph).unwrap();
    on(&primary, &b);
    assert!(!sync(&b.graph).unwrap().snapshot);
    assert_eq!((found(&b, "renamed"), found(&b, "shared")), (1, 0));

    // Sharing off: the next open drops the guard, so an older build
    // writes again.
    route_to_primary(None);
    drop(crate::backlog::open(&a.graph).unwrap());
    Connection::open(crate::backlog::database_path(&a.graph))
        .unwrap()
        .execute(
            &format!("UPDATE {NODES} SET title = 'old build' WHERE id = 'x-1'"),
            [],
        )
        .unwrap();
}

/// The close claim's contract: a primary that cannot be reached fails
/// the claim and keeps the queued batch, so the daemon lands it when
/// the primary answers again.
#[test]
fn a_close_on_a_primary_that_cannot_be_reached_is_not_claimed() {
    let m = machine();
    route_to_primary(Some((
        test_primary::dead(),
        crate::backlog::database_path(&m.graph),
    )));
    add_node(&m, "x-1", "queued");
    let waiting = outbox(&m);
    assert!(
        !publish_close(&m.graph, "x-1"),
        "the claim must fail closed on a primary that cannot be reached"
    );
    assert_eq!(outbox(&m), waiting, "the queue stays for the daemon");
    route_to_primary(None);
}

/// Cap the primary's replies at twice the widest one-row reply of `sql`
/// over the keys `keys_sql` lists, so one row fits and a full page of
/// six does not.
fn cap_at_two_rows(primary: &test_primary::Primary, sql: &str, keys_sql: &str) {
    let keys: Vec<i64> = {
        let db = primary.db.lock().unwrap();
        let mut statement = db.prepare(keys_sql).unwrap();
        let keys = statement.query_map([], |r| r.get(0)).unwrap();
        keys.map(Result::unwrap).collect()
    };
    let one =
        |key: i64| primary.reply_len(sql, &[SqlValue::Integer(key - 1), SqlValue::Integer(1)]);
    let cap = 2 * keys.iter().map(|&key| one(key)).max().unwrap();
    let page = primary.reply_len(sql, &[SqlValue::Integer(0), SqlValue::Integer(PAGE)]);
    assert!(
        page > cap,
        "a full page ({page} bytes) must exceed the cap ({cap})"
    );
    primary.set_cap(cap);
}

#[test]
fn a_page_over_the_primary_reply_limit_halves_until_it_fits() {
    let primary = test_primary::start();
    let (a, b) = (machine(), machine());
    let long = |word: &str| format!("{word} {}", "x".repeat(1_500));
    on(&primary, &a);
    seed(&a.graph).unwrap();
    for i in 0..6 {
        add_node(&a, &format!("x-{i}"), &long("first"));
        flush(&a.graph).unwrap();
    }
    let columns = shared_columns(&crate::backlog::open(&a.graph).unwrap()).unwrap();
    let nodes = format!(
        "SELECT rowid, {} FROM \"{NODES}\" WHERE rowid > ?1 ORDER BY rowid LIMIT ?2",
        quoted(&columns[NODES])
    );
    cap_at_two_rows(&primary, &nodes, &format!("SELECT rowid FROM {NODES}"));
    on(&primary, &b);
    assert!(sync(&b.graph).unwrap().snapshot);
    assert_eq!(found(&b, "first"), 6, "the snapshot read every row");

    primary.set_cap(usize::MAX);
    on(&primary, &a);
    for i in 0..6 {
        retitle(&a, &format!("x-{i}"), &long("second"));
        flush(&a.graph).unwrap();
    }
    let after = crate::backlog::meta(&crate::backlog::open(&b.graph).unwrap(), CURSOR)
        .unwrap()
        .unwrap();
    cap_at_two_rows(
        &primary,
        "SELECT seq, ops FROM backlog_changes WHERE seq > ?1 ORDER BY seq LIMIT ?2",
        &format!("SELECT seq FROM backlog_changes WHERE seq > {after}"),
    );
    on(&primary, &b);
    let receipt = sync(&b.graph).unwrap();
    assert!(!receipt.snapshot);
    assert_eq!(found(&b, "second"), 6, "the catch-up read every change");
    let top: i64 = primary
        .db
        .lock()
        .unwrap()
        .query_row("SELECT MAX(seq) FROM backlog_changes", [], |r| r.get(0))
        .unwrap();
    assert_eq!(receipt.cursor, top, "the cursor reached the log's end");
    route_to_primary(None);
}

#[test]
fn a_stale_write_keeps_the_peers_value_and_an_unreachable_one_waits() {
    let primary = test_primary::start();
    let (a, b) = (machine(), machine());
    on(&primary, &a);
    seed(&a.graph).unwrap();
    add_node(&a, "x-1", "first");
    flush(&a.graph).unwrap();
    on(&primary, &b);
    sync(&b.graph).unwrap();
    on(&primary, &a);
    retitle(&a, "x-1", "from a");
    flush(&a.graph).unwrap();

    on(&primary, &b);
    retitle(&b, "x-1", "from b");
    flush(&b.graph).unwrap();
    assert_eq!(title(&b, "x-1").as_deref(), Some("from a"));
    assert_eq!(
        (found(&b, "a"), found(&b, "b")),
        (1, 0),
        "the rebase moves the index with the row"
    );
    assert_eq!(outbox(&b), 0);

    // A second seed refuses; an unreachable primary keeps the outbox.
    on(&primary, &a);
    assert!(seed(&a.graph).unwrap_err().contains("already holds"));
    route_to_primary(Some((
        test_primary::dead(),
        crate::backlog::database_path(&a.graph),
    )));
    add_node(&a, "x-2", "waits");
    assert!(flush(&a.graph).unwrap_err().contains("is unreachable"));
    assert!(outbox(&a) > 0);
    route_to_primary(None);
}

/// Two machines record a decision before either syncs, so both mint the
/// same `decisions.seq`. A decision names no node, so the old take-back
/// covered the whole batch: every flush after that reverted the
/// machine's other writes and re-queued the clashing insert forever.
fn decide(m: &Machine, id: &str) {
    let event = json!({"type": "operator_decision", "source": "test",
                       "data": {"decision_id": id, "decision": id}});
    let connection = crate::backlog::open(&m.graph).unwrap();
    crate::backlog::decisions::record(&connection, &event).unwrap();
}

#[test]
fn two_writers_minting_one_decision_seq_both_land() {
    fn seq_of(connection: &Connection, id: &str) -> i64 {
        connection
            .query_row("SELECT seq FROM decisions WHERE event_id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
    }
    let primary = test_primary::start();
    let (a, b) = (machine(), machine());
    on(&primary, &a);
    seed(&a.graph).unwrap();
    add_node(&a, "x-1", "first");
    flush(&a.graph).unwrap();
    on(&primary, &b);
    sync(&b.graph).unwrap();

    on(&primary, &a);
    decide(&a, "d-a");
    flush(&a.graph).unwrap();
    on(&primary, &b);
    decide(&b, "d-b");
    retitle(&b, "x-1", "from b");
    flush(&b.graph).unwrap();

    assert_eq!(outbox(&b), 0);
    let held = primary.db.lock().unwrap();
    let (on_a, on_b) = (seq_of(&*held, "d-a"), seq_of(&*held, "d-b"));
    let retitled: String = held
        .query_row("SELECT title FROM nodes WHERE id = 'x-1'", [], |r| r.get(0))
        .unwrap();
    drop(held);
    assert!(on_b > on_a, "d-b moved past d-a: {on_a} {on_b}");
    assert_eq!(retitled, "from b", "the batch's other write landed");
    let local = crate::backlog::open(&b.graph).unwrap();
    assert_eq!(seq_of(&local, "d-b"), on_b, "the replica row moved with it");
    drop(local);

    // The next local decision mints past the moved key.
    decide(&b, "d-b2");
    flush(&b.graph).unwrap();
    assert_eq!(outbox(&b), 0);
    on(&primary, &a);
    sync(&a.graph).unwrap();
    let synced = crate::backlog::open(&a.graph).unwrap();
    assert_eq!(seq_of(&synced, "d-b"), on_b);
    route_to_primary(None);
}

/// A landed add, a peer's change on the primary, a local update while the
/// primary is unreachable, then a flush the primary refuses. The refused
/// statements stay for inspection, the field the peer left alone lands, and
/// the status the peer moved stays the peer's.
#[test]
fn a_refused_flush_keeps_the_statements_and_lands_what_the_peer_left_alone() {
    let primary = test_primary::start();
    let a = machine();
    on(&primary, &a);
    seed(&a.graph).unwrap();
    add_node(&a, "fb-4908", "shared");
    flush(&a.graph).unwrap();

    // A peer moved the row's status on the primary behind this
    // machine's back. A column the local write also names, so the
    // narrowed guard watches it; a peer move outside the write's
    // columns lands beside it now.
    primary
        .db
        .lock()
        .unwrap()
        .execute(
            &format!("UPDATE {NODES} SET status = 'blocked' WHERE id = 'fb-4908'"),
            [],
        )
        .unwrap();

    // The primary goes unreachable; the write lands in the outbox only.
    route_to_primary(Some((
        test_primary::dead(),
        crate::backlog::database_path(&a.graph),
    )));
    crate::backlog::open(&a.graph)
        .unwrap()
        .execute(
            &format!(
                "UPDATE {NODES} SET plan_path = 'p.md', status = 'ready'
                     WHERE id = 'fb-4908'"
            ),
            [],
        )
        .unwrap();
    assert!(flush(&a.graph).unwrap_err().contains("is unreachable"));
    assert!(outbox(&a) > 0);

    // The primary is back. It refuses the batch, and the rebase lands.
    on(&primary, &a);
    flush(&a.graph).unwrap();
    route_to_primary(None);
    let connection = crate::backlog::open(&a.graph).unwrap();
    let (plan_path, status): (Option<String>, String) = connection
        .query_row(
            &format!("SELECT plan_path, status FROM {NODES} WHERE id = 'fb-4908'"),
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        (plan_path.as_deref(), status.as_str()),
        (Some("p.md"), "blocked"),
    );
    assert_eq!(outbox(&a), 0);

    // The refused statements are kept, exactly as publish sent them.
    let (kept, error, ops): (i64, String, String) = connection
        .query_row(
            "SELECT COUNT(*), COALESCE(MAX(error), ''), COALESCE(MAX(ops), '')
                 FROM backlog_refused",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(kept, 1, "the refused batch is kept");
    assert!(error.starts_with(REFUSED), "{error}");
    let parsed = parse_ops(&ops).unwrap();
    assert!(
        parsed
            .iter()
            .any(|c| c.table == NODES && c.columns.iter().any(|name| name == "plan_path")),
        "{ops}"
    );
    assert!(
        refusal_notice(&parsed, 0, 0, 0).contains("fb-4908"),
        "{ops}"
    );
}

#[test]
fn a_pruned_change_log_keeps_its_newest_row_and_a_lagging_replica_resnapshots() {
    let primary = test_primary::start();
    let (a, b) = (machine(), machine());
    on(&primary, &a);
    seed(&a.graph).unwrap();
    add_node(&a, "x-1", "first");
    flush(&a.graph).unwrap();
    on(&primary, &b);
    sync(&b.graph).unwrap();

    // B sleeps while A writes twice and the log is pruned behind it.
    on(&primary, &a);
    retitle(&a, "x-1", "second");
    flush(&a.graph).unwrap();
    retitle(&a, "x-1", "third");
    flush(&a.graph).unwrap();
    let cutoff = crate::backlog::now_ms() as i64 + 1;
    let live = cutoff + 60_000;
    assert_eq!(
        prune(&primary.remote, cutoff, PAGE).unwrap(),
        0,
        "no replica reported, so nothing goes"
    );
    report_cursor(&primary.remote, "a", 3, live).unwrap();
    report_cursor(&primary.remote, "b", 1, live).unwrap();
    assert_eq!(
        prune(&primary.remote, 0, PAGE).unwrap(),
        0,
        "a young row stays"
    );
    assert_eq!(prune(&primary.remote, cutoff, PAGE).unwrap(), 1);
    assert_eq!(
        prune(&primary.remote, cutoff, PAGE).unwrap(),
        0,
        "rows a live replica has not read stay"
    );
    // B stops reporting: past the cutoff it no longer holds the log.
    report_cursor(&primary.remote, "b", 1, 0).unwrap();
    assert_eq!(
        prune(&primary.remote, cutoff, PAGE).unwrap(),
        1,
        "a dead replica's cursor holds nothing"
    );
    assert_eq!(
        prune(&primary.remote, cutoff, PAGE).unwrap(),
        0,
        "the newest row stays"
    );

    on(&primary, &b);
    let receipt = sync(&b.graph).unwrap();
    assert!(receipt.snapshot, "{receipt:?}");
    assert_eq!(title(&b, "x-1").as_deref(), Some("third"));
    assert!(
        !sync(&b.graph).unwrap().snapshot,
        "level again, the log serves it"
    );

    // A skewed clock can leave a hole behind a surviving row: the
    // replica must not read past it.
    on(&primary, &a);
    retitle(&a, "x-1", "fourth");
    flush(&a.graph).unwrap();
    retitle(&a, "x-1", "fifth");
    flush(&a.graph).unwrap();
    retitle(&a, "x-1", "sixth");
    flush(&a.graph).unwrap();
    primary
        .db
        .lock()
        .unwrap()
        .execute("DELETE FROM backlog_changes WHERE seq = 5", [])
        .unwrap();
    on(&primary, &b);
    assert!(sync(&b.graph).unwrap().snapshot);
    assert_eq!(title(&b, "x-1").as_deref(), Some("sixth"));
    route_to_primary(None);

    let probed = probe(&primary.remote).unwrap();
    assert_eq!(
        (
            probed["change_log"]["first_seq"].as_i64(),
            probed["change_log"]["last_seq"].as_i64()
        ),
        (Some(3), Some(6)),
        "{probed}"
    );
    assert!(probed["write_ms"].is_u64(), "{probed}");
}

#[test]
fn an_update_ships_only_its_moved_columns() {
    // The triggers record full row images; the batch carries the moved
    // columns and the row's key, not 40-odd unchanged values twice.
    let primary = test_primary::start();
    let a = machine();
    on(&primary, &a);
    let rows = vec![serde_json::json!({"id": "x-n", "slug": "x-n",
                               "title": "first", "type": "feature",
                               "status": "idea", "priority": "p2", "domain": "code"})];
    crate::graph_store::seed_rows(&a.graph, &rows).unwrap();
    crate::backlog::entities::upsert_identity(
        &crate::backlog::open(&a.graph).unwrap(),
        "scan-session",
        None,
        None,
        Some("before"),
    )
    .unwrap();
    seed(&a.graph).unwrap();
    crate::graph_store::mutate_rows(
        &a.graph,
        std::time::Duration::from_secs(5),
        None,
        None,
        |working| {
            for row in working.iter_mut() {
                if row.get("id").and_then(Value::as_str) == Some("x-n") {
                    if let Some(obj) = row.as_object_mut() {
                        obj.insert("title".into(), Value::String("renamed".into()));
                    }
                }
            }
            Ok(true)
        },
    )
    .unwrap()
    .expect("the write lands");
    let ops: String = primary
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT ops FROM backlog_changes ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let changes: Vec<Value> = serde_json::from_str(&ops).unwrap();
    let update = changes
        .iter()
        .find(|c| c.get("t").and_then(Value::as_str) == Some("nodes") && c["n"] != json!([]))
        .expect("the batch ships the nodes update");
    let columns: Vec<&str> = update["c"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    assert!(
        columns.contains(&"id") && columns.contains(&"title"),
        "the key and the moved column ride along: {columns:?}"
    );
    assert!(
        !columns.contains(&"priority") && !columns.contains(&"domain"),
        "untouched columns stay home: {columns:?}"
    );
    crate::backlog::entities::upsert_identity(
        &crate::backlog::open(&a.graph).unwrap(),
        "scan-session",
        None,
        None,
        Some("after"),
    )
    .unwrap();
    flush(&a.graph).unwrap();
    let connection = primary.db.lock().unwrap();
    let ops: String = connection
        .query_row(
            "SELECT ops FROM backlog_changes ORDER BY seq DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let changes: Vec<Value> = serde_json::from_str(&ops).unwrap();
    let update = changes
        .iter()
        .find(|change| change["t"] == "agent_sessions")
        .unwrap();
    let (sql, args) = conditional(&Change::from_json(update).unwrap());
    let plan: Vec<String> = connection
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .unwrap()
        .query_map(rusqlite::params_from_iter(&args), |row| row.get(3))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert!(
        !plan.iter().any(|step| step.starts_with("SCAN ")),
        "a session rename must not scan foreign-key children: {plan:?}"
    );
    assert_eq!(
        connection
            .execute(&sql, rusqlite::params_from_iter(&args))
            .unwrap(),
        0,
        "the already-applied pre-image must still refuse"
    );
    route_to_primary(None);
}

#[test]
fn a_narrowed_update_ships_under_an_op_code_a_legacy_replica_refuses() {
    let update = |narrowed| Change {
        op: Op::Update,
        table: "nodes".to_string(),
        columns: vec!["id".to_string(), "title".to_string()],
        old: vec![SqlValue::Text("x-1".into()), SqlValue::Text("a".into())],
        new: vec![SqlValue::Text("x-1".into()), SqlValue::Text("b".into())],
        narrowed,
    };
    let narrowed = update(true).to_json();
    assert!(narrowed.to_string().contains(r#""op":"p""#));
    assert!(
        Op::parse(NARROWED_UPDATE).is_none(),
        "a reader that knows only i/u/d must fail on a narrowed update"
    );
    assert_eq!(Change::from_json(&narrowed).unwrap(), update(true));
    let full = update(false).to_json();
    assert!(full.to_string().contains(r#""op":"u""#));
    assert_eq!(Change::from_json(&full).unwrap(), update(false));
}

#[test]
fn the_stale_row_guard_text_names_the_row_instead_of_the_check() {
    let changes = vec![Change {
        op: Op::Update,
        table: "pull_requests".to_string(),
        columns: vec!["note".to_string()],
        old: vec![],
        new: vec![],
        narrowed: false,
    }];
    let message = refusal_message(
        "remote store http://linux1:18080: SQLite error: CHECK constraint failed: n = 1",
        &changes,
        Some(0),
    );
    assert!(message.contains("pull_requests"), "{message}");
    assert!(!message.contains(CAS_GUARD), "{message}");
}

/// The store refuses an event whose source its schema does not name, and the
/// emitter's caller only prints that. So both refusal events are stored here
/// the way a refused flush sends them.
#[test]
fn a_refusal_is_stored_as_an_event_and_the_last_batches_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let emitter = crate::events::EventEmitter::new(dir.path().join("events.jsonl"), "backlog");
    let refused = refused_flush_data(&[], "batch", "refused");
    emitter.emit("backlog_refused_flush", &refused).unwrap();
    let trimmed = trimmed_data(&[(1, "batch".into())], vec!["1 (batch)".into()]);
    emitter.emit("backlog_refused_trimmed", &trimmed).unwrap();

    let primary = test_primary::start();
    let (a, b) = (machine(), machine());
    on(&primary, &a);
    seed(&a.graph).unwrap();
    add_node(&a, "x-1", "first");
    flush(&a.graph).unwrap();
    on(&primary, &b);
    sync(&b.graph).unwrap();
    for round in 0..2 {
        on(&primary, &a);
        retitle(&a, "x-1", &format!("a {round}"));
        flush(&a.graph).unwrap();
        on(&primary, &b);
        retitle(&b, "x-1", &format!("b {round}"));
        flush(&b.graph).unwrap();
    }
    let kept: i64 = replica(&b.graph)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM backlog_refused", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, 2);
    route_to_primary(None);
}

/// Another writer holds the primary's lock. The batch was not judged, so each
/// change stays queued with its writer and lands when the lock is free.
#[test]
fn a_busy_primary_keeps_every_queued_change() {
    let primary = test_primary::start();
    let m = machine();
    on(&primary, &m);
    seed(&m.graph).unwrap();
    add_node(&m, "x-1", "first");
    flush(&m.graph).unwrap();
    TEST_SESSION.with(|s| *s.borrow_mut() = Some("s-writer".to_string()));
    retitle(&m, "x-1", "changed");
    add_node(&m, "x-2", "second");
    TEST_SESSION.with(|s| *s.borrow_mut() = None);
    let waiting = outbox(&m);

    let file = {
        let db = primary.db.lock().unwrap();
        db.busy_timeout(Duration::ZERO).unwrap();
        db.path().unwrap().to_string()
    };
    let other = Connection::open(file).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let error = flush(&m.graph).unwrap_err();
    assert!(error.contains("database is locked"), "{error}");
    assert!(
        !publish_close(&m.graph, "x-1"),
        "a close that waits is not claimed"
    );
    publish_after_write(&m.graph).unwrap();
    let connection = replica(&m.graph).unwrap();
    assert_eq!(outbox(&m), waiting);
    let sessions = queued(&connection, i64::MAX).unwrap();
    assert!(sessions.iter().all(|q| q.writers() == ["s-writer"]));
    assert_eq!(title(&m, "x-1").as_deref(), Some("changed"));

    // The log tells it once, and only after an hour.
    assert_eq!(busy_notice(&m.graph).unwrap(), None);
    crate::backlog::stamp_meta(&connection, BUSY_SINCE, "0").unwrap();
    let line = busy_notice(&m.graph).unwrap().unwrap();
    assert!(
        line.contains(&format!("{waiting} change(s) wait")),
        "{line}"
    );
    assert_eq!(busy_notice(&m.graph).unwrap(), None);

    other.execute_batch("ROLLBACK").unwrap();
    flush(&m.graph).unwrap();
    assert_eq!(outbox(&m), 0);
    let landed: Vec<String> = {
        let db = primary.db.lock().unwrap();
        let mut statement = db.prepare("SELECT title FROM nodes ORDER BY id").unwrap();
        let rows = statement.query_map([], |r| r.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    };
    assert_eq!(landed, ["changed", "second"]);
    assert_eq!(crate::backlog::meta(&connection, BUSY_SINCE).unwrap(), None);

    // A request that is lost on the way judges no row either.
    let lost = publish(&test_primary::dead(), "o", "b", &[]).err().unwrap();
    assert!(keeps_outbox(&lost.message), "{}", lost.message);
    route_to_primary(None);
}

/// Two machines that both hold node `x-1`, one primary.
fn pair() -> (test_primary::Primary, Machine, Machine) {
    let primary = test_primary::start();
    let (a, b) = (machine(), machine());
    let row = |id: &str| {
        json!({"id": id, "slug": id, "title": "first", "type": "feature", "status": "idea",
               "priority": "p2", "domain": "code", "created_at": "2026-01-01T00:00:00+00:00"})
    };
    crate::graph_store::seed_rows(&a.graph, &[row("x-1"), row("x-2")]).unwrap();
    on(&primary, &a);
    seed(&a.graph).unwrap();
    on(&primary, &b);
    sync(&b.graph).unwrap();
    (primary, a, b)
}

/// One confirmed write of a session, the way `fno backlog note` saves: local
/// only, sent by a later flush.
fn write(primary: &test_primary::Primary, m: &Machine, id: &str, field: &str, value: Value) {
    on(primary, m);
    TEST_SESSION.with(|s| *s.borrow_mut() = Some("s-writer".to_string()));
    let landed = crate::backlog::mutate_single_row(&m.graph, "node_update", |rows| {
        for row in rows.iter_mut() {
            if row.pointer("/id").and_then(Value::as_str) == Some(id) {
                row[field] = value.clone();
            }
        }
        Ok(true)
    });
    TEST_SESSION.with(|s| *s.borrow_mut() = None);
    assert!(landed.unwrap());
}

fn beat(primary: &test_primary::Primary, m: &Machine) {
    on(primary, m);
    flush(&m.graph).unwrap();
    sync(&m.graph).unwrap();
}

fn stored(m: &Machine, id: &str) -> Option<Value> {
    let rows = crate::backlog::read_entries(&m.graph).unwrap();
    rows.into_iter()
        .find(|row| row.pointer("/id").and_then(Value::as_str) == Some(id))
}

fn mails(m: &Machine) -> Vec<(Option<String>, String)> {
    let connection = replica(&m.graph).unwrap();
    let mut statement = connection
        .prepare("SELECT session, body FROM backlog_mail ORDER BY id")
        .unwrap();
    let rows = statement
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    rows.map(Result::unwrap).collect()
}

#[test]
fn a_confirmed_note_and_field_land_on_top_of_a_peers_change() {
    let (primary, a, b) = pair();
    write(&primary, &b, "x-1", "rank", json!(1.0));
    beat(&primary, &b);
    // Three writes wait on A: an older one the peer also made, then newer ones.
    write(&primary, &a, "x-1", "rank", json!(1.0));
    let note = json!([{"text": "confirmed"}]);
    write(&primary, &a, "x-1", "progress_notes", note);
    write(&primary, &a, "x-1", "priority", json!("p1"));
    beat(&primary, &a);
    beat(&primary, &b);
    for m in [&a, &b] {
        let row = stored(m, "x-1").unwrap();
        let read = |at: &str| row.pointer(at).cloned();
        assert_eq!(read("/progress_notes/0/text"), Some(json!("confirmed")));
        assert_eq!(read("/priority"), Some(json!("p1")));
        assert_eq!(read("/rank"), Some(json!(1.0)));
    }
    assert_eq!(outbox(&a), 0);
    assert!(mails(&a).is_empty());
    route_to_primary(None);
}

#[test]
fn a_value_the_peer_moved_first_stays_and_the_writer_gets_one_mail() {
    let (primary, a, b) = pair();
    write(&primary, &b, "x-1", "priority", json!("p0"));
    beat(&primary, &b);
    write(&primary, &a, "x-1", "priority", json!("p3"));
    beat(&primary, &a);
    let kept = stored(&a, "x-1").unwrap();
    assert_eq!(kept.pointer("/priority"), Some(&json!("p0")));
    let mails = mails(&a);
    let [(Some(to), body)] = mails.as_slice() else {
        panic!("one mail for one refusal: {mails:?}");
    };
    assert_eq!(to, "s-writer");
    for part in ["x-1", "`p3`", "`p0`", "fno backlog update x-1 priority="] {
        assert!(body.contains(part), "{part} is missing: {body}");
    }
    route_to_primary(None);
}

#[test]
fn two_holds_bind_together_and_the_mail_names_the_other_machine() {
    let (primary, a, b) = pair();
    let hold = |why: &str| {
        json!({"reason": why, "release_when": format!("{why} ends"), "set_by": why,
               "review_on": "2027-01-01"})
    };
    write(&primary, &b, "x-1", "dispatch_hold", hold("theirs"));
    beat(&primary, &b);
    write(&primary, &a, "x-1", "dispatch_hold", hold("ours"));
    beat(&primary, &a);
    let row = stored(&a, "x-1").unwrap();
    let release = row.pointer("/dispatch_hold/release_when");
    let release = release.and_then(Value::as_str).unwrap_or_default();
    for part in ["ours ends", "theirs ends"] {
        assert!(release.contains(part), "{release}");
    }
    let mails = mails(&a);
    let to: Vec<_> = mails.iter().map(|(to, _)| to.as_deref()).collect();
    assert_eq!(to, [Some("s-writer"), None], "the writer and the lead");
    let named = format!("the hold of machine {}", crate::claims::machine_id());
    assert!(
        mails.iter().all(|(_, body)| body.contains(&named)),
        "{mails:?}"
    );
    route_to_primary(None);
}

#[test]
fn a_node_that_keeps_failing_waits_and_the_rest_goes_on() {
    let (primary, a, _b) = pair();
    let refuse = format!(
        "CREATE TRIGGER refuse BEFORE UPDATE ON {NODES} WHEN NEW.id = 'x-1'
         BEGIN SELECT RAISE(ABORT, 'refused each time'); END;"
    );
    primary.db.lock().unwrap().execute_batch(&refuse).unwrap();
    write(&primary, &a, "x-1", "title", json!("waits"));
    write(&primary, &a, "x-2", "title", json!("lands"));
    assert!(publish_close(&a.graph, "x-2"));
    assert!(!publish_close(&a.graph, "x-1"), "its change still waits");
    let on_primary = |id: &str| -> String {
        let db = primary.db.lock().unwrap();
        let sql = format!("SELECT title FROM {NODES} WHERE id = ?1");
        db.query_row(&sql, [id], |r| r.get(0)).unwrap()
    };
    assert_eq!(
        (on_primary("x-1"), on_primary("x-2")),
        ("first".into(), "lands".into())
    );
    assert!(outbox(&a) > 0);

    let connection = replica(&a.graph).unwrap();
    connection
        .execute("UPDATE backlog_waiting SET next_at = 0, since = 0", [])
        .unwrap();
    flush(&a.graph).unwrap();
    assert_eq!(mails(&a).len(), 1, "an hour of waiting is told once");

    // A batch lands without the waiting node, and its answer is lost. By the
    // next flush that node is due again. The batch must still go as it was,
    // or the primary takes the decision twice.
    decide(&a, "d-1");
    write(&primary, &a, "x-2", "title", json!("lands again"));
    connection
        .execute_batch("CREATE TEMP TABLE kept AS SELECT * FROM main.backlog_outbox")
        .unwrap();
    flush(&a.graph).unwrap();
    connection
        .execute_batch(&format!(
            "INSERT OR IGNORE INTO main.backlog_outbox SELECT * FROM kept;
             INSERT INTO graph_meta (key, value) SELECT '{SENDING}', MAX(id) FROM kept;
             UPDATE backlog_waiting SET next_at = 0;"
        ))
        .unwrap();
    write(&primary, &a, "x-2", "title", json!("the last one"));
    assert!(publish_close(&a.graph, "x-2"));
    assert_eq!(on_primary("x-2"), "the last one", "it goes in one flush");
    let decisions: i64 = {
        let db = primary.db.lock().unwrap();
        let count = "SELECT COUNT(*) FROM decisions";
        db.query_row(count, [], |r| r.get(0)).unwrap()
    };
    assert_eq!(decisions, 1);

    let drop_it = "DROP TRIGGER refuse;";
    primary.db.lock().unwrap().execute_batch(drop_it).unwrap();
    connection
        .execute("UPDATE backlog_waiting SET next_at = 0", [])
        .unwrap();
    flush(&a.graph).unwrap();
    assert_eq!(on_primary("x-1"), "waits");
    assert_eq!(outbox(&a), 0);
    route_to_primary(None);
}

#[test]
fn a_node_the_primary_lacks_is_judged_by_proof() {
    let (primary, a, b) = pair();
    // Deleted by a peer: the change log names it.
    on(&primary, &b);
    crate::backlog::mutate_single_row(&b.graph, "node_delete", |rows| {
        rows.retain(|row| row.pointer("/id").and_then(Value::as_str) != Some("x-1"));
        Ok(true)
    })
    .unwrap();
    beat(&primary, &b);
    write(&primary, &a, "x-1", "title", json!("too late"));
    beat(&primary, &a);
    assert!(stored(&a, "x-1").is_none());
    assert_eq!(mails(&a).len(), 1);

    // An old node the log does not name: nothing proves a delete.
    let gone = format!("DELETE FROM {NODES} WHERE id = 'x-2'");
    primary.db.lock().unwrap().execute(&gone, []).unwrap();
    write(&primary, &a, "x-2", "title", json!("kept here"));
    beat(&primary, &a);
    let kept = stored(&a, "x-2").unwrap();
    assert_eq!(kept.pointer("/title"), Some(&json!("kept here")));
    assert_eq!(mails(&a).len(), 2);

    // A node younger than the whole log never arrived: it is sent whole.
    let (primary, a, b) = pair();
    write(&primary, &a, "x-2", "title", json!("a log row"));
    beat(&primary, &a);
    let old = "UPDATE backlog_changes SET at = 0";
    primary.db.lock().unwrap().execute(old, []).unwrap();
    let mut young = stored(&a, "x-1").unwrap();
    let now = json!(crate::graph_store::now_isoformat());
    let fields = young.as_object_mut().unwrap();
    for (name, value) in [
        ("id", json!("x-3")),
        ("slug", json!("x-3")),
        ("created_at", now),
    ] {
        fields.insert(name.into(), value);
    }
    crate::backlog::mutate_single_row(&a.graph, "node_create", |rows| {
        rows.push(young.clone());
        Ok(true)
    })
    .unwrap();
    replica(&a.graph)
        .unwrap()
        .execute("DELETE FROM backlog_outbox", [])
        .unwrap();
    write(&primary, &a, "x-3", "title", json!("arrives"));
    beat(&primary, &a);
    beat(&primary, &b);
    let arrived = stored(&b, "x-3").unwrap();
    assert_eq!(arrived.pointer("/title"), Some(&json!("arrives")));

    // Any number of newer rows can name a deleted node as their parent. They
    // do not hide the delete.
    let (primary, a, b) = pair();
    on(&primary, &b);
    crate::backlog::mutate_single_row(&b.graph, "node_delete", |rows| {
        rows.retain(|row| row.pointer("/id").and_then(Value::as_str) != Some("x-1"));
        Ok(true)
    })
    .unwrap();
    beat(&primary, &b);
    let text = |value: &str| json!({"type": "text", "value": value});
    let child = [text("x-9"), text("x-1")];
    let ops = json!([{"op": "u", "t": "nodes", "c": ["id", "parent_id"],
                      "o": child.clone(), "n": child}]);
    {
        let db = primary.db.lock().unwrap();
        db.execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 50)
             INSERT INTO backlog_changes (origin, batch, at, ops)
             SELECT 'o', 'child-' || i, 0, ?1 FROM n",
            [ops.to_string()],
        )
        .unwrap();
        db.execute(old, []).unwrap();
    }
    write(&primary, &a, "x-1", "title", json!("too late"));
    flush(&a.graph).unwrap();
    assert!(stored(&a, "x-1").is_none(), "the delete stands");
    let sql = format!("SELECT COUNT(*) FROM {NODES} WHERE id = 'x-1'");
    let back: i64 = {
        let db = primary.db.lock().unwrap();
        db.query_row(&sql, [], |r| r.get(0)).unwrap()
    };
    assert_eq!(back, 0);
    route_to_primary(None);
}

#[test]
fn a_decision_the_primary_holds_does_not_stop_the_queue() {
    let (primary, a, b) = pair();
    // One ruling on `x-1`, with or without a known writer. `device` is the
    // user's answer from a paired one.
    let rule = |m: &Machine, id: &str, text: &str, by: &str, session: Option<&str>| {
        on(&primary, m);
        TEST_SESSION.with(|s| *s.borrow_mut() = session.map(str::to_string));
        let device = (by == "device").then_some("device:phone");
        let by = if device.is_some() { "operator" } else { by };
        let event = json!({"type": "operator_decision", "source": "test",
                           "data": {"decision_id": id, "decision": text, "subject": "x-1",
                                    "authority_source": by, "attested_by": device}});
        let connection = crate::backlog::open(&m.graph).unwrap();
        crate::backlog::decisions::record(&connection, &event).unwrap();
        TEST_SESSION.with(|s| *s.borrow_mut() = None);
    };
    let links = |connection: &Connection| -> String {
        let sql = "SELECT group_concat(link, ';') FROM (SELECT node_id || event_id || seq
                   || created_at AS link FROM node_decisions ORDER BY link)";
        connection.query_row(sql, [], |r| r.get(0)).unwrap()
    };
    let ruling = |connection: &Connection, id: &str| -> String {
        let sql = "SELECT json_extract(data, '$.decision') FROM decisions WHERE event_id = ?1";
        connection.query_row(sql, [id], |r| r.get(0)).unwrap()
    };
    // A rules and sends. B rules on the same number, writes a title, and sends.
    // Then all three stores agree, and B's title is there.
    let clash = |id: &str, first: (&str, &str), second: (&str, &str), session: Option<&str>| {
        rule(&a, id, first.0, first.1, Some("s-first"));
        flush(&a.graph).unwrap();
        rule(&b, id, second.0, second.1, session);
        write(&primary, &b, "x-2", "title", json!(format!("beside {id}")));
        beat(&primary, &b);
        beat(&primary, &a);
        assert_eq!((outbox(&a), outbox(&b)), (0, 0), "{id}");
        let (on_a, on_b) = (replica(&a.graph).unwrap(), replica(&b.graph).unwrap());
        let db = primary.db.lock().unwrap();
        let sql = format!("SELECT title FROM {NODES} WHERE id = 'x-2'");
        let title: String = db.query_row(&sql, [], |r| r.get(0)).unwrap();
        assert_eq!(title, format!("beside {id}"));
        let kept = ruling(&db, id);
        for machine in [&on_a, &on_b] {
            assert_eq!(ruling(machine, id), kept, "{id}");
            assert_eq!(links(machine), links(&db), "{id}");
        }
        kept
    };
    // Each mail on B from the `from`th on: its reader, and that it names the
    // node and the answer that is gone.
    let told = |from: usize| -> Vec<Option<String>> {
        let connection = replica(&b.graph).unwrap();
        let sql = "SELECT session, node, body FROM backlog_mail ORDER BY id";
        let mut statement = connection.prepare(sql).unwrap();
        let rows = statement.query_map([], |r| {
            let (node, body): (String, String) = (r.get(1)?, r.get(2)?);
            assert!(node == "x-1" && body.contains("lost answer"), "{body}");
            r.get(0)
        });
        rows.unwrap().map(Result::unwrap).skip(from).collect()
    };
    let (writer, lead) = (Some("s-writer".to_string()), None::<String>);
    let (agent, user) = ("agent", "operator");

    // The same ruling on both sides is no news.
    let same = ("one answer", agent);
    assert_eq!(clash("D1", same, same, Some("s-writer")), "one answer");
    assert!(told(0).is_empty());
    // The first one stays. The lead hears it even when no writer is known.
    let (kept, lost) = (("first", agent), ("lost answer", agent));
    assert_eq!(clash("D2", kept, lost, Some("s-writer")), "first");
    assert_eq!(told(0), [writer.clone(), lead.clone()]);
    assert_eq!(clash("D3", kept, lost, None), "first");
    assert_eq!(told(2), [lead.clone()]);
    // The user's answer replaces an agent's, and not another one of the user.
    assert_eq!(clash("D4", lost, ("mine", user), None), "mine");
    assert_eq!(told(3), [lead.clone()]);
    let (kept, lost) = (("first", user), ("lost answer", user));
    assert_eq!(clash("D5", kept, lost, Some("s-writer")), "first");
    assert_eq!(told(4), [writer, lead.clone()]);
    // From a paired device it replaces nothing, and the lead must ask the user.
    let (kept, lost) = (("first", agent), ("lost answer", "device"));
    assert_eq!(clash("D6", kept, lost, None), "first");
    assert_eq!(told(6), [lead]);
    let mail = mails(&b).pop().unwrap().1;
    assert!(
        mail.contains("from a paired device") && mail.contains("ask the user"),
        "{mail}"
    );
    // It is the user's own answer all the same, so a later one leaves it.
    assert_eq!(
        clash("D7", ("first", "device"), ("lost answer", user), None),
        "first"
    );
    route_to_primary(None);
}

/// Two machines that each change another child of one parent touch no common
/// row, and each read still shows the children as they are.
#[test]
fn a_change_to_a_child_leaves_its_parents_row_alone() {
    let (primary, a, b) = pair();
    let set = |m: &Machine, id: &str, field: &str, value: &str| {
        on(&primary, m);
        crate::graph_store::mutate_rows(&m.graph, Duration::from_secs(5), None, None, |rows| {
            for row in rows.iter_mut() {
                if row.pointer("/id").and_then(Value::as_str) == Some(id) {
                    row[field] = json!(value);
                }
            }
            Ok(true)
        })
        .unwrap();
    };
    set(&a, "x-2", "parent", "x-1");
    // A row that an older build saved holds a copy of the children.
    shared_sql(
        &a,
        &format!(
            "UPDATE {NODES} SET extras = json_set(extras, '$.children',
                 json('[{{\"id\":\"x-2\",\"title\":\"stale\"}}]')) WHERE id = 'x-1'"
        ),
    );
    beat(&primary, &a);
    beat(&primary, &b);
    let parent = |m: &Machine| -> (i64, String) {
        let sql = format!("SELECT version, updated_at FROM {NODES} WHERE id = 'x-1'");
        let connection = crate::backlog::open(&m.graph).unwrap();
        connection
            .query_row(&sql, [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
    };
    let before = parent(&b);
    set(&b, "x-2", "title", "renamed child");
    assert_eq!(parent(&b), before);
    beat(&primary, &a);
    for m in [&a, &b] {
        on(&primary, m);
        let served = crate::graph_store::read_rows(&m.graph).unwrap();
        for rows in [served, crate::backlog::read_entries(&m.graph).unwrap()] {
            let titles: Vec<_> = rows
                .iter()
                .filter_map(|row| row.pointer("/children/0/title"))
                .collect();
            assert_eq!(titles, [&json!("renamed child")]);
        }
    }
    // The parent's own write drops the old copy.
    set(&a, "x-1", "title", "renamed parent");
    let sql = format!(
        "SELECT COUNT(*) FROM {NODES} WHERE json_extract(extras, '$.children') IS NOT NULL"
    );
    let held = primary.db.lock().unwrap();
    let copies: i64 = held.query_row(&sql, [], |r| r.get(0)).unwrap();
    assert_eq!(copies, 0);
    drop(held);
    route_to_primary(None);
}

/// Each machine closes one of a parent's last two children and does not know
/// of the other close. The sync leaves the parent open. The next write that
/// runs the rollup over the whole graph, such as a note on any node, closes it.
#[test]
fn a_parent_closes_when_two_machines_close_its_last_children() {
    let (primary, a, b) = pair();
    let edit = |m: &Machine, apply: &dyn Fn(&mut Vec<Value>)| {
        on(&primary, m);
        crate::graph_store::mutate_rows(&m.graph, Duration::from_secs(5), None, None, |rows| {
            apply(rows);
            Ok(true)
        })
        .unwrap();
    };
    let put = |rows: &mut Vec<Value>, id: &str, field: &str, value: &str| {
        for row in rows.iter_mut() {
            if row.pointer("/id").and_then(Value::as_str) == Some(id) {
                row[field] = json!(value);
            }
        }
    };
    edit(&a, &|rows| {
        for id in ["x-3", "x-4"] {
            let mut row = rows.first().cloned().unwrap();
            let fields = row.as_object_mut().unwrap();
            for field in ["id", "slug"] {
                fields.insert(field.into(), json!(id));
            }
            rows.push(row);
        }
        put(rows, "x-2", "parent", "x-1");
        put(rows, "x-3", "parent", "x-1");
    });
    beat(&primary, &b);
    beat(&primary, &a);
    for (m, child) in [(&a, "x-2"), (&b, "x-3")] {
        edit(m, &|rows| {
            put(rows, child, "completed_at", "2026-02-01T00:00:00+00:00");
            put(rows, child, "completion_note", "closed");
        });
    }
    let status = |m: &Machine, id: &str| {
        let row = stored(m, id).unwrap();
        row.pointer("/status").cloned().unwrap()
    };
    for m in [&a, &b, &a] {
        beat(&primary, m);
    }
    for m in [&a, &b] {
        assert_eq!(
            (status(m, "x-2"), status(m, "x-3")),
            (json!("done"), json!("done"))
        );
    }
    write(&primary, &b, "x-4", "rank", json!(1.0));
    assert_eq!(status(&b, "x-1"), json!("done"));
    beat(&primary, &b);
    beat(&primary, &a);
    assert_eq!(status(&a, "x-1"), json!("done"));
    route_to_primary(None);
}

fn shared_sql(m: &Machine, sql: &str) {
    let connection = crate::backlog::open(&m.graph).unwrap();
    connection.execute_batch(sql).unwrap();
}

#[path = "backlog_share_check_tests.rs"]
mod check_tests;
