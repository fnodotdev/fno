use super::*;
use std::io::Write;

fn journal(rows: &[Value]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.jsonl");
    let mut fh = std::fs::File::create(&path).unwrap();
    for row in rows {
        writeln!(fh, "{row}").unwrap();
    }
    (dir, path)
}

fn checkin(ts: &str, data: Value) -> Value {
    json!({"ts": ts, "type": "lead_checkin", "source": "loop", "data": data})
}

#[test]
fn unreadable_store_errors_and_names_it() {
    // AC4-ERR: a blocked store is an error, never an empty history.
    let dir = tempfile::tempdir().unwrap();
    let live = dir.path().join("events.jsonl");
    std::fs::create_dir(dir.path().join("events.db")).unwrap();
    let err = scan(std::slice::from_ref(&live), "x-aaaa").unwrap_err();
    assert!(err.contains("events.db"), "err: {err}");

    for (index, append) in [
        ("ingest_cursor", false),
        ("events_type_ts", true),
        ("events_scope_type_ts", false),
    ] {
        let (_dir, live) = journal(&[checkin(
            "2026-09-10T12:00:00Z",
            json!({"scope": "x-aaaa", "change": "beat"}),
        )]);
        let receipt = crate::event_store::import_all(&live).unwrap();
        let conn = Connection::open(&receipt.store).unwrap();
        let page: usize = conn
            .query_row(
                "SELECT rootpage FROM sqlite_master WHERE name = ?1",
                [index],
                |row| row.get(0),
            )
            .unwrap();
        let page_size: usize = conn
            .query_row("PRAGMA page_size", [], |row| row.get(0))
            .unwrap();
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .unwrap();
        drop(conn);
        let mut bytes = std::fs::read(&receipt.store).unwrap();
        bytes[(page - 1) * page_size] = 0xff;
        std::fs::write(&receipt.store, bytes).unwrap();
        if append {
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&live)
                .unwrap();
            writeln!(
                file,
                "{}",
                checkin(
                    "2026-09-10T12:01:00Z",
                    json!({"scope": "x-aaaa", "change": "next beat"}),
                )
            )
            .unwrap();
        }
        let error = scan(std::slice::from_ref(&live), "x-aaaa").unwrap_err();
        assert!(
            error.contains("database disk image is malformed"),
            "{error}"
        );
        assert!(
            error.contains(&receipt.store.display().to_string()),
            "{error}"
        );
    }
}

#[test]
fn scan_readings_skips_a_malformed_line_and_counts_it() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("events.jsonl");
    let good = json!({
        "ts": "2026-09-10T12:00:01Z", "type": LEAD_LOOP_CHECK, "source": "hook",
        "data": {"session_id": "team-1", "actionable": 0}
    });
    // The torn-write shape: after `"source":"daemon",` the parser meets
    // `{` where a key belongs, the error class the read used to die on.
    let torn = r#"{"ts":"2026-10-01T00:44:44Z","type":"pane_closed","source":"daemon",{"bad":1}"#;
    std::fs::write(&journal, format!("{good}\n{torn}\n")).unwrap();
    let (r, scanned, _dupes, skipped, journals) =
        scan_readings(&[journal], "team-1", "", "fno", "2026-09-10T12:00:00Z").unwrap();
    assert_eq!(r.fires, 1, "{r:?}");
    assert_eq!(scanned, 1, "only the good line counts as scanned");
    assert_eq!(skipped, 1);
    assert_eq!(journals[0].2, 1);
}

#[test]
fn partial_lifetime_reads_unmeasured_never_within() {
    // The team predates the epoch: an under-ceiling fire count is a
    // lower bound, so the iterations bound reads unmeasured, never
    // within. A lower bound over the ceiling is still exceeded.
    let mut r = VerdictReadings {
        max_iterations: 40,
        respawn_ceiling: 4,
        compaction_ceiling: Some(3),
        ..Default::default()
    };
    r.lifetime_partial = true;
    r.fires = 2;
    let (v, bounds) = verdict(&r);
    assert_ne!(v, Verdict::Degraded);
    let iterations = bounds.iter().find(|b| b.name == "iterations").unwrap();
    assert_eq!(iterations.state, BoundState::Unmeasured);
    r.fires = 87;
    let (v, bounds) = verdict(&r);
    assert_eq!(v, Verdict::Degraded);
    let iterations = bounds.iter().find(|b| b.name == "iterations").unwrap();
    assert_eq!(iterations.state, BoundState::Exceeded);
}
