use super::*;
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// The rows load in batches, and one writer keeps retitling the first and the
/// last row together. A read that let a write in between two batches would
/// serve two titles that never stood in the store at once.
#[test]
fn a_write_between_two_batches_never_tears_the_read() {
    const ROWS: usize = 1900;
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    let seed: Vec<Value> = (0..ROWS)
        .map(|n| {
            json!({"id": format!("x-{n:04}"), "slug": format!("s-{n:04}"), "title": "0",
                   "type": "feature", "status": "ready", "priority": "p2"})
        })
        .collect();
    crate::graph_store::seed_rows(&graph, &seed).unwrap();
    let ends = ["x-0000".to_string(), format!("x-{:04}", ROWS - 1)];
    let read =
        BoardRows::of(&json!({"op": "rows", "board_claimed": [], "fields": ["id", "title"]}))
            .expect("both lists make a board read");

    let landed = AtomicU64::new(0);
    let stop = AtomicBool::new(false);
    let mut overlapped = 0;
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let db = rusqlite::Connection::open(crate::backlog::database_path(&graph)).unwrap();
            db.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
            while !stop.load(Ordering::SeqCst) {
                let next = landed.load(Ordering::SeqCst) + 1;
                db.execute(
                    "UPDATE nodes SET title = ?1 WHERE id IN (?2, ?3)",
                    rusqlite::params![next.to_string(), ends[0], ends[1]],
                )
                .unwrap();
                landed.store(next, Ordering::SeqCst);
            }
        });
        // Nothing asserts before `stop` is set, or the scope would never join.
        let served: Vec<(Option<usize>, Value)> = (0..12)
            .map(|_| {
                let before = landed.load(Ordering::SeqCst);
                let mut out = Vec::new();
                let count = read.write_result(&graph, 0, &mut out);
                overlapped += u32::from(landed.load(Ordering::SeqCst) > before);
                (count.ok(), serde_json::from_slice(&out).unwrap_or_default())
            })
            .collect();
        stop.store(true, Ordering::SeqCst);
        for (count, reply) in served {
            assert_eq!(count, Some(ROWS));
            let title = |row: usize| reply.pointer(&format!("/rows/{row}/title"));
            assert!(title(0).is_some_and(Value::is_string));
            assert_eq!(title(0), title(ROWS - 1), "one read saw two store states");
        }
    });
    assert!(overlapped > 0, "no write landed while a read ran");
}
