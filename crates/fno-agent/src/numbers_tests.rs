use super::*;
use serde_json::json;

fn conn() -> (tempfile::TempDir, std::path::PathBuf, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.db");
    let conn = open_write_at(&graph).unwrap();
    (dir, graph, conn)
}

#[test]
fn a_second_mint_keeps_the_number_and_a_copy_reads_the_same_row() {
    let (_dir, _graph, conn) = conn();
    mint_local(&conn, "d-aaaaaaaa", "local", "h").unwrap();
    mint_local(&conn, "d-bbbbbbbb", "local", "h").unwrap();
    mint_local(&conn, "d-aaaaaaaa", "local", "h").unwrap();
    mint_local(&conn, "q-0000abcd", "local", "h").unwrap();
    mint_local(&conn, "r-0000abcd", "local", "h").unwrap();
    assert_eq!(label_in(&conn, "d-aaaaaaaa", "local").unwrap(), "D1");
    assert_eq!(label_in(&conn, "d-bbbbbbbb", "local").unwrap(), "D2");
    assert_eq!(label_in(&conn, "q-0000abcd@imac", "local").unwrap(), "D3");
    assert_eq!(label_in(&conn, "r-0000abcd", "local"), None);
    assert_eq!(canonical("provider-cap:zai@imac"), "provider-cap:zai@imac");
    // The display form is the number alone: the hex never reaches a
    // reader while a number exists.
    assert_eq!(display_in(&conn, "q-0000abcd", "local"), "D3");
    assert_eq!(display_in(&conn, "q-ffffffff", "local"), "q-ffffffff");
}

#[test]
fn a_node_ref_resolves_the_exact_hash_first_then_the_number() {
    let dir = tempfile::tempdir().unwrap();
    let conn = crate::backlog::open(&dir.path().join("graph.json")).unwrap();
    conn.execute(DDL, []).unwrap();
    let node = crate::backlog::model::Node::from_json(&json!({
        "id": "x-5555", "slug": "n-5555", "title": "N", "type": "feature",
        "status": "ready", "priority": "p2", "domain": "code",
        "created_at": "2026-09-11T00:00:00+00:00",
    }))
    .unwrap();
    crate::backlog::nodes::save(&conn, &node).unwrap();
    conn.execute(
            "INSERT INTO fno_numbers (kind, num, key, store, host, created_at) VALUES ('n:x', 5555, 'x-9999', 'local', 'h', 0)",
            [],
        ).unwrap();
    conn.execute(
            "INSERT INTO fno_numbers (kind, num, key, store, host, created_at) VALUES ('n:x', 6666, 'x-aaaa', 'local', 'h', 0)",
            [],
        ).unwrap();
    // The exact tier wins: a legacy all-digit hash stays itself even
    // when it reads as another node's number.
    assert_eq!(
        resolve_node_ref_in(Some(&conn), "x-5555", "local").as_deref(),
        Some("x-5555")
    );
    // The number tier names the node the row carries.
    assert_eq!(
        resolve_node_ref_in(Some(&conn), "x-6666", "local").as_deref(),
        Some("x-aaaa")
    );
    // Nothing holds x-7777: the caller keeps the raw token.
    assert_eq!(resolve_node_ref_in(Some(&conn), "x-7777", "local"), None);
}

#[test]
fn resolve_reads_every_number_form_and_never_a_hash_as_a_number() {
    let (_dir, _graph, conn) = conn();
    mint_local(&conn, "d-cafe0001", "local", "h").unwrap();
    mint_local(&conn, "q-0000abcd", "local", "h").unwrap();
    for typed in ["D1", "d1", "d-1", " D-1 "] {
        assert_eq!(
            resolve_in(Some(&conn), 'd', typed, "local").unwrap(),
            "d-cafe0001"
        );
    }
    // One record: the question mints in the D sequence, and every door
    // accepts both letters. The Q letter still reads the old q rows.
    assert_eq!(
        resolve_in(Some(&conn), 'q', "D2", "local").unwrap(),
        "q-0000abcd"
    );
    // Eight digits is a hash, by length.
    assert_eq!(
        resolve_in(Some(&conn), 'd', "d-12345678", "local").unwrap(),
        "d-12345678"
    );
    assert_eq!(
        resolve_in(Some(&conn), 'q', "Q-0000ABCD", "local").unwrap(),
        "q-0000abcd"
    );
    assert_eq!(resolve_in(Some(&conn), 'd', "D142", "local"), None);
    assert_eq!(resolve_in(None, 'd', "D1", "local"), None);

    // Another store's number prints qualified and still names the id:
    // a typed number resolves on any machine that holds the row.
    assert_eq!(label_in(&conn, "d-cafe0001", "linux1").unwrap(), "D1@local");
    assert_eq!(
        resolve_in(Some(&conn), 'd', "D1", "linux1").unwrap(),
        "d-cafe0001"
    );
    assert_eq!(
        resolve_in(Some(&conn), 'd', "D1@local", "linux1").unwrap(),
        "d-cafe0001"
    );
    mint_local(&conn, "d-cafe0001", "linux1", "h").unwrap();
    assert_eq!(label_in(&conn, "d-cafe0001", "linux1").unwrap(), "D1");
    mint_local(&conn, "d-beef0002", "linux1", "h").unwrap();
    assert_eq!(
        resolve_in(Some(&conn), 'd', "D2", "linux1").unwrap(),
        "d-beef0002"
    );
    // A question numbered on another machine reads the same way: a
    // machine with no row of its own falls back to the newest foreign
    // row, while a store that minted its own keeps it.
    conn.execute(
        "INSERT INTO fno_numbers (kind, num, key, store, host, created_at) \
             VALUES ('q', 1, 'q-beef0003', 'other', 'h', 9999999999)",
        [],
    )
    .unwrap();
    assert_eq!(
        resolve_in(Some(&conn), 'q', "Q1", "other").unwrap(),
        "q-beef0003"
    );
    assert_eq!(
        resolve_in(Some(&conn), 'q', "Q1", "linux1").unwrap(),
        "q-beef0003"
    );
    // A qualified number resolves strictly in the store it names, even
    // when another store holds the same number with a different key.
    conn.execute(
        "INSERT INTO fno_numbers (kind, num, key, store, host, created_at) \
             VALUES ('d', 1, 'd-beef0004', 'other2', 'h', 9999999998)",
        [],
    )
    .unwrap();
    assert_eq!(
        resolve_in(Some(&conn), 'd', "D1@other2", "local").unwrap(),
        "d-beef0004"
    );
}

#[test]
fn a_sweep_numbers_oldest_first_and_folds_a_copy_onto_its_original() {
    let (_dir, graph, conn) = conn();
    let decisions = vec![
        json!({"decision_id": "d-00000002", "ts": "2026-02-01"}),
        json!({"decision_id": "d-00000001", "ts": "2026-01-01"}),
        json!({"retraction_id": "r-00000001", "ts": "2026-03-01"}),
    ];
    let mut asked = serde_json::Map::new();
    asked.insert("q-00000001".into(), json!({"ts": "2026-01-02"}));
    asked.insert("q-00000001@imac".into(), json!({"ts": "2026-01-03"}));
    let keys = wanted(&decisions, &asked, &["note-a".to_string()]);
    assert_eq!(sweep(&graph, None, keys.clone(), "h").unwrap(), 4 - 1 + 1);
    assert_eq!(sweep(&graph, None, keys, "h").unwrap(), 0);
    assert_eq!(label_in(&conn, "d-00000001", "local").unwrap(), "D1");
    assert_eq!(label_in(&conn, "q-00000001", "local").unwrap(), "D2");
    assert_eq!(label_in(&conn, "d-00000002", "local").unwrap(), "D3");
    assert_eq!(label_in(&conn, "note-a", "local").unwrap(), "D4");
}

#[test]
fn an_answer_shares_its_question_number_and_never_mints_its_own() {
    let (_dir, graph, conn) = conn();
    crate::backlog::decisions::ensure_table(&conn).unwrap();
    let mut asked = serde_json::Map::new();
    asked.insert("q-0000abcd".into(), json!({"ts": "2026-01-02"}));
    let decisions = vec![json!({"decision_id": "d-99990001", "ts": "2026-01-01"})];
    let keys = wanted(&decisions, &asked, &[]);
    assert_eq!(sweep(&graph, None, keys.clone(), "h").unwrap(), 2);
    assert_eq!(label_in(&conn, "d-99990001", "local").unwrap(), "D1");
    assert_eq!(label_in(&conn, "q-0000abcd", "local").unwrap(), "D2");
    // The answer decision (trace names the question) adds no second
    // number: the beat folds it onto the question, and the label read
    // follows the link.
    let answer = json!({
        "ts": "2026-01-03T00:00:00.000Z",
        "type": crate::backlog::decisions::DECISION_EVENT,
        "data": {
            "decision_id": "d-88880001",
            "trace": {"parent_span_id": "q-0000abcd"},
        },
    });
    crate::backlog::decisions::insert_event(&conn, &answer).unwrap();
    let links = answer_links(&conn);
    let answer_key = "d-88880001";
    assert_eq!(
        links.get(answer_key).map(String::as_str),
        Some("q-0000abcd")
    );
    let decisions = vec![
        json!({"decision_id": "d-99990001", "ts": "2026-01-01"}),
        json!({"decision_id": "d-88880001", "ts": "2026-01-03"}),
    ];
    let keys = fold_answers(wanted(&decisions, &asked, &[]), &links, &asked_ids(&asked));
    assert_eq!(sweep(&graph, None, keys, "h").unwrap(), 0);
    // The label read follows the link: the answer prints D2, and a D
    // token resolves to the question id.
    assert_eq!(label_in(&conn, "d-88880001", "local").unwrap(), "D2");
    assert_eq!(
        resolve_in(Some(&conn), 'd', "D2", "local").unwrap(),
        "q-0000abcd"
    );
}

#[test]
fn a_go_node_resolves_its_display_number() {
    let (_dir, graph, conn) = conn();
    // The node mint's CTE reads the nodes table for taken numbers.
    conn.execute_batch("CREATE TABLE nodes AS SELECT 'go-9zzz' AS id")
        .unwrap();
    let keys: Vec<String> = ["go-1a2b", "go-3c4d"]
        .iter()
        .map(|id| format!("n:{id}"))
        .collect();
    assert_eq!(sweep(&graph, None, keys, "h").unwrap(), 2);
    assert_eq!(label_in(&conn, "go-1a2b", "local").unwrap(), "go-1");
    assert_eq!(
        resolve_node_in(Some(&conn), "go-1", "local").as_deref(),
        Some("go-1a2b")
    );
}

#[test]
fn nodes_count_per_prefix_and_skip_numbers_that_are_hashes() {
    let (_dir, graph, conn) = conn();
    // `x-2` is a real hash, so the second `x` node takes 3.
    conn.execute_batch("CREATE TABLE nodes AS SELECT 'x-2' AS id")
        .unwrap();
    let keys: Vec<String> = ["x-aaaa", "x-bbbb", "fb-cccc"]
        .iter()
        .map(|id| format!("n:{id}"))
        .collect();
    assert_eq!(sweep(&graph, None, keys.clone(), "h").unwrap(), 3);
    assert_eq!(sweep(&graph, None, keys, "h").unwrap(), 0);
    assert_eq!(label_in(&conn, "x-aaaa", "local").unwrap(), "x-1");
    assert_eq!(label_in(&conn, "x-bbbb", "local").unwrap(), "x-3");
    assert_eq!(label_in(&conn, "fb-cccc", "local").unwrap(), "fb-1");
    let found = |text| resolve_node_in(Some(&conn), text, "local");
    assert_eq!(found("x-3").as_deref(), Some("x-bbbb"));
    assert_eq!(found("fb-1").as_deref(), Some("fb-cccc"));
    assert_eq!(found("x-2"), None);
    assert_eq!(found("x-aaaa"), None);
}

#[test]
fn mint_now_labels_a_new_node_and_a_second_call_is_a_noop() {
    let (_dir, graph, conn) = conn();
    conn.execute_batch("CREATE TABLE nodes AS SELECT 'x-2' AS id")
        .unwrap();
    // `x-2` is a real hash, so the first minted node skips it, exactly
    // like the beat's NODE_INSERT.
    assert_eq!(
        mint_now_at(&graph, "n:x-aaaa", None, "h").as_deref(),
        Some("x-1")
    );
    // The second call mints nothing and reads the same label back.
    assert_eq!(
        mint_now_at(&graph, "n:x-aaaa", None, "h").as_deref(),
        Some("x-1")
    );
    assert_eq!(label_in(&conn, "x-aaaa", "local").unwrap(), "x-1");
}

#[test]
fn a_mail_hash_takes_a_number_and_the_number_names_the_hash_back() {
    let (_dir, graph, conn) = conn();
    let (first, second) = ("fmail-0badc0de1234", "fmail-0123456789ab");
    mint_now_at(&graph, first, None, "h");
    mint_now_at(&graph, second, None, "h");
    mint_now_at(&graph, first, None, "h");
    assert_eq!(mail_number_in(&conn, first, "local"), Some(1));
    assert_eq!(mail_number_in(&conn, second, "local"), Some(2));
    assert_eq!(mail_hash_in(&conn, 2, "local").as_deref(), Some(second));
    assert_eq!(mail_hash_in(&conn, 3, "local"), None);
    // A mail row never reads as a decision label.
    assert!(labels_in(&conn, "local").is_empty());
}

#[test]
fn mint_now_reads_none_when_the_store_cannot_open() {
    let dir = tempfile::tempdir().unwrap();
    // The open creates a missing dir, so only a file in the way refuses it.
    let blocker = dir.path().join("a-file");
    std::fs::write(&blocker, "").unwrap();
    let graph = blocker.join("graph.db");
    assert!(open_write_at(&graph).is_err());
    assert_eq!(mint_now_at(&graph, "n:x-aaaa", None, "h"), None);
}

#[test]
fn annotate_replaces_the_hash_with_the_number() {
    let held = HashMap::from([("q-0000abcd".to_string(), "Q3".to_string())]);
    assert_eq!(
        annotate_with("see q-0000abcd and q-ffffffff", &held),
        "see Q3 and q-ffffffff"
    );
    // Old text that already carries the composite form stays as it is.
    assert_eq!(annotate_with("Q3 (q-0000abcd)", &held), "Q3 (q-0000abcd)");
}

#[test]
fn a_node_number_in_a_path_branch_or_backticked_command_is_left_alone() {
    let held = HashMap::from([("x-aaaa".to_string(), "x-12".to_string())]);
    assert_eq!(
        annotate_with("take x-aaaa, then x-aaaa.", &held),
        "take x-12 (x-aaaa), then x-12 (x-aaaa)."
    );
    for kept in [
        "worktrees/footnote/x-aaaa/crates",
        "feature/x-aaaa-numbers",
        "run `fno backlog get x-aaaa --json`",
        "run ``fno backlog get `x-aaaa` --json``",
    ] {
        assert_eq!(annotate_with(kept, &held), kept);
    }
}

#[test]
fn a_node_number_in_an_unquoted_fno_command_is_left_alone() {
    let held = HashMap::from([("x-aaaa".to_string(), "x-12".to_string())]);
    let command = "run fno backlog get x-aaaa --json";
    assert_eq!(annotate_with(command, &held), command);
}

#[test]
fn prose_after_a_command_sentence_still_gets_a_node_number() {
    let held = HashMap::from([("x-aaaa".to_string(), "x-12".to_string())]);
    for sentence_end in [". ", "? ", "! ", ";"] {
        let input = format!("run fno backlog get x-aaaa --json{sentence_end}Then copy x-aaaa.");
        let expected =
            format!("run fno backlog get x-aaaa --json{sentence_end}Then copy x-12 (x-aaaa).");
        assert_eq!(annotate_with(&input, &held), expected);
    }
}

#[test]
fn a_missing_table_reads_as_no_number() {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.db");
    Connection::open(&graph)
        .unwrap()
        .execute_batch("CREATE TABLE t (a)")
        .unwrap();
    let conn = open_read_at(&graph).unwrap();
    assert_eq!(label_in(&conn, "q-1", "local"), None);
    assert!(labels_in(&conn, "local").is_empty());
}

#[test]
fn the_projection_stamps_the_served_store_and_leaves_the_unnumbered_alone() {
    let (_dir, graph, conn) = conn();
    // The mint consults the nodes table to skip numbers that name a real
    // node, the same fixture shape the count test uses.
    conn.execute_batch("CREATE TABLE nodes AS SELECT 'x-2' AS id")
        .unwrap();
    let store = current_store();
    mint_local(&conn, "n:x-aaaa", &store, "h").unwrap();
    drop(conn);
    let held = labels_at(&graph);
    assert_eq!(held.get("x-aaaa").map(String::as_str), Some("x-1"));
    let mut rows = vec![json!({"id": "x-aaaa"}), json!({"id": "x-bbbb"})];
    attach_numbers(&mut rows, &held);
    assert_eq!(rows.first().unwrap()["_number"], json!("x-1"));
    assert!(rows.get(1).unwrap().get("_number").is_none());
    // A store file with no numbers table reads as no numbers.
    let bare = tempfile::tempdir().unwrap();
    let bare_graph = bare.path().join("graph.json");
    assert!(labels_at(&bare_graph).is_empty());
}

#[test]
fn the_node_pool_keeps_the_id_of_a_node_removed_from_the_store() {
    let (_dir, graph, conn) = conn();
    conn.execute_batch("CREATE TABLE nodes AS SELECT 'x-2' AS id")
        .unwrap();
    assert_eq!(
        sweep(&graph, None, vec!["n:x-aaaa".into()], "peer").unwrap(),
        1
    );
    conn.execute_batch("DELETE FROM nodes").unwrap();
    let pool = numbered_node_pool_in(&conn);
    assert!(
        pool.contains("x-aaaa"),
        "the removed node's id left the pool"
    );
    assert!(pool.contains("x-1"), "the node's number left the pool");
}

#[test]
fn a_sequential_reserve_counts_up_skips_a_held_id_and_reads_as_its_own_number() {
    let (_dir, graph, conn) = conn();
    // A hex-era node already numbered t-1, and a node whose id is t-3.
    conn.execute_batch("CREATE TABLE nodes AS SELECT 't-3' AS id")
        .unwrap();
    mint_local(&conn, "n:t-aaaa", LOCAL_STORE, "h").unwrap();
    drop(conn);
    assert_eq!(reserve_node_id_at(&graph, "t-", None, "h").unwrap(), "t-2");
    assert_eq!(reserve_node_id_at(&graph, "t", None, "h").unwrap(), "t-4");
    let conn = open_read_at(&graph).unwrap();
    // Number and id are one value: the board and every door read t-4.
    assert_eq!(label_in(&conn, "t-4", LOCAL_STORE).as_deref(), Some("t-4"));
    assert_eq!(
        resolve_node_in(Some(&conn), "t-2", LOCAL_STORE).as_deref(),
        Some("t-2")
    );
}
