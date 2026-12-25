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
        !publish_close(&m.graph),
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
fn a_stale_write_is_refused_and_an_unreachable_one_waits() {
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
    let refusal = flush(&b.graph).unwrap_err();
    assert!(
        refusal.starts_with(REFUSED) && refusal.contains("nodes row changed"),
        "{refusal}"
    );
    assert_eq!(title(&b, "x-1").as_deref(), Some("from a"));
    assert_eq!(
        (found(&b, "a"), found(&b, "b")),
        (1, 0),
        "the take-back moves the index with the row"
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
#[test]
fn two_writers_minting_one_decision_seq_both_land() {
    fn decide(m: &Machine, id: &str) {
        let event = json!({"type": "operator_decision", "source": "test",
                               "data": {"decision_id": id, "decision": id}});
        let connection = crate::backlog::open(&m.graph).unwrap();
        crate::backlog::decisions::record(&connection, &event).unwrap();
    }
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

/// The silent take-back sequence: a landed add, a peer's change on the
/// primary, a local update while the primary is unreachable, then a
/// flush the primary refuses. The take-back must keep the refused
/// statements for retry or inspection, and the notice must name what it
/// reverted.
#[test]
fn a_refused_flush_keeps_the_statements_and_the_notice_names_the_revert() {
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

    // The primary is back. Its refusal takes the row back to the peer's.
    on(&primary, &a);
    let refusal = flush(&a.graph).unwrap_err();
    route_to_primary(None);
    assert!(refusal.starts_with(REFUSED), "{refusal}");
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
        (None, "blocked"),
        "the update was taken back, so the writer must be told"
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
        flush(&b.graph).unwrap_err();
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
        !publish_close(&m.graph),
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
