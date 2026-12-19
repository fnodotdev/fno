use super::super::{mint_local, open_write_at};
use super::*;

fn store() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let conn = open_write_at(&dir.path().join("graph.db")).unwrap();
    conn.execute_batch("CREATE TABLE decisions (data TEXT)")
        .unwrap();
    (dir, conn)
}

fn keys(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|k| k.to_string()).collect()
}

#[test]
fn an_answer_maps_to_its_questions_number_and_nothing_is_unmapped() {
    let (_dir, conn) = store();
    // The answer also holds an older row of its own (D5): the link wins.
    for key in [
        "d-00000a01",
        "d-00000a02",
        "d-00000a03",
        "q-00000b01",
        "d-00000c01",
    ] {
        mint_local(&conn, key, "r2d2", "h").unwrap();
    }
    conn.execute(
        "INSERT INTO decisions (data) VALUES (?1)",
        [r#"{"decision_id":"d-00000c01","trace":{"parent_span_id":"q-00000b01"}}"#],
    )
    .unwrap();
    let all = keys(&[
        "d-00000a01",
        "d-00000a02",
        "d-00000a03",
        "q-00000b01",
        "d-00000c01",
    ]);
    let map = plan_map(&conn, &all, "r2d2");
    assert!(!map.refuses(), "{map:?}");
    assert_eq!(map.mapped.get("d-00000c01").map(String::as_str), Some("D4"));
    assert_eq!(map.mapped.get("q-00000b01").map(String::as_str), Some("D4"));
    assert_eq!(map.answers, 1);
}

#[test]
fn a_key_numbered_only_in_another_store_is_refused_with_that_store() {
    let (_dir, conn) = store();
    mint_local(&conn, "d-00000a01", "r2d2", "h").unwrap();
    mint_local(&conn, "d-00000f01", "100.75.150.88", "h").unwrap();
    let map = plan_map(
        &conn,
        &keys(&["d-00000a01", "d-00000f01", "q-0000dead"]),
        "r2d2",
    );
    assert!(map.refuses());
    assert_eq!(
        map.foreign_only,
        [("d-00000f01".to_string(), "100.75.150.88".to_string())]
    );
    assert_eq!(map.unmapped, ["q-0000dead"]);
}
