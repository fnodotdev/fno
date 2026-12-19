use super::*;

fn closed_host(ts: &str) -> Value {
    json!({"id": "x-host", "status": "done", "completed_at": ts, "progress_notes": [
        {"kind": "progress", "ts": ts, "text": "not a finding"},
        {"kind": "wave", "ts": ts, "title": "alpha beta", "text": "alpha beta"},
    ]})
}

const NEW: &str = "2026-11-02T00:00:00+00:00";
const OLD: &str = "2026-09-17T20:56:08Z";

#[test]
fn a_disposal_refuses_a_missing_target_and_writes_nothing() {
    let before = vec![closed_host(NEW)];
    let mut rows = before.clone();
    let error = dispose(&mut rows, "x-host", NEW, &Taken::Refiled("x-gone".into()));
    assert!(error.unwrap_err().contains("x-gone"));
    let error = dispose(&mut rows, "x-host", OLD, &Taken::Absorbed(7));
    assert!(error.unwrap_err().contains(OLD));
    let error = dispose(&mut rows, "x-host", NEW, &Taken::Refiled("x-host".into()));
    assert!(error.unwrap_err().contains("own note"));
    assert_eq!(rows, before);
}

/// The real store: extras must survive `comments::save`, and a closed or
/// migrated row must accept a stamp, since it adds no note.
#[test]
fn a_disposal_round_trips_through_the_store_and_leaves_the_note_readable() {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    let other = json!({"id": "x-other", "status": "ready", "title": "other"});
    let mut host = closed_host(NEW);
    host["title"] = json!("host");
    crate::graph_store::seed_rows(&graph, &[host, other]).unwrap();

    dispose_at(&graph, "x-host", NEW, &Taken::Refiled("x-other".into())).unwrap();

    let rows = crate::graph_store::read_rows(&graph).unwrap();
    assert!(read_set(&rows, true).0.is_empty());
    let host = rows.iter().find(|r| text(r, "id") == "x-host").unwrap();
    let note = wave_rows(host).next().unwrap();
    assert_eq!(note["title"], "alpha beta");
    assert_eq!(note["disposition"]["kind"], "refiled");
    assert_eq!(note["disposition"]["node"], "x-other");

    let refused = dispose_at(&graph, "x-host", NEW, &Taken::Refiled("x-gone".into()));
    assert!(refused.unwrap_err().contains("x-gone"));
    let again = crate::graph_store::read_rows(&graph).unwrap();
    let host = again.iter().find(|r| text(r, "id") == "x-host").unwrap();
    assert_eq!(
        wave_rows(host).next().unwrap()["disposition"]["node"],
        "x-other"
    );
}
