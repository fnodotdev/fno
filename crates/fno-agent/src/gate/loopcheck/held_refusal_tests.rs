use super::*;

fn refusal_row(node: &str, exit: i64, reason: &str, ts: &str) -> String {
    format!(
        r#"{{"ts":"{ts}","type":"agent_spawn_refused","source":"daemon","data":{{"argv":["spawn"],"exit_code":{exit},"node":"{node}","reason":"{reason}"}}}}"#
    )
}

fn write_rows(path: &std::path::Path, rows: &[String]) {
    for row in rows {
        crate::event_store::append_envelope(path, row, None).unwrap();
    }
}

#[test]
fn a_refusal_holds_inside_the_window_and_not_past_it() {
    // The window is the whole freshness rule: the SAME refusal is the
    // live blocker inside HOLD_WINDOW_SECS and history past it, and a
    // provider_cap refusal classifies with its axis and age the same way
    // a lead_share one does.
    let dir = tempfile::tempdir().unwrap();
    let now: chrono::DateTime<chrono::Utc> = "2026-10-24T12:00:00Z".parse().unwrap();

    let global = dir.path().join("global-events.jsonl");
    write_rows(
        &global,
        &[refusal_row(
            "x-n",
            crate::spawn_gate::EXIT_LEAD_SHARE as i64,
            "spawn-gate: refused on lead_share (lead_share, exit 80): lead=abc12345, held=5",
            "2026-10-24T11:59:30Z",
        )],
    );
    let journals = vec![global.clone()];
    let fresh = fresh_refusal(&journals, "x-n", now).expect("fresh refusal must read back");
    assert_eq!(fresh.axis, "lead_share");
    assert_eq!(fresh.age_secs, 30);
    assert!(matches!(
        held_gate(&journals, None, "sess-a", "x-n", now),
        HeldRefusalStop::Block { .. }
    ));

    // The same refusal older than the window never holds a run that
    // moved on.
    let stale = dir.path().join("stale-events.jsonl");
    write_rows(
        &stale,
        &[refusal_row(
            "x-n",
            crate::spawn_gate::EXIT_LEAD_SHARE as i64,
            "spawn-gate: refused on lead_share (lead_share, exit 80): lead=abc12345, held=5",
            "2026-10-24T10:00:00Z",
        )],
    );
    let stale_journals = vec![stale.clone()];
    assert!(fresh_refusal(&stale_journals, "x-n", now).is_none());
    assert!(matches!(
        held_gate(&stale_journals, None, "sess-a", "x-n", now),
        HeldRefusalStop::None
    ));

    // A provider_cap refusal inside the window classifies with its axis.
    let cap = dir.path().join("cap-events.jsonl");
    write_rows(
        &cap,
        &[refusal_row(
            "x-n",
            crate::spawn_gate::EXIT_PROVIDER_CAP as i64,
            "spawn-gate: refused on provider_cap (provider_cap, exit 78): cap=2, count=2",
            "2026-10-24T11:59:00Z",
        )],
    );
    let cap_journals = vec![cap.clone()];
    let cap_refusal = fresh_refusal(&cap_journals, "x-n", now).expect("cap refusal must read back");
    assert_eq!(cap_refusal.axis, "provider_cap");
    assert_eq!(cap_refusal.age_secs, 60);
}

#[test]
fn a_refusal_for_another_node_or_axis_holds_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let global = dir.path().join("global-events.jsonl");
    write_rows(
        &global,
        &[
            // Fresh, but names a different node.
            refusal_row(
                "x-other",
                crate::spawn_gate::EXIT_LEAD_SHARE as i64,
                "spawn-gate: refused on lead_share (lead_share, exit 80): held=5",
                "2026-10-24T11:59:50Z",
            ),
            // Fresh, and this node, but an axis the hold does not read
            // (the node was simply occupied).
            refusal_row(
                "x-n",
                92,
                "spawn-gate: refused on node_occupied (node_occupied, exit 92)",
                "2026-10-24T11:59:55Z",
            ),
            // Fresh, and this node, but a plain capacity refusal the
            // session can clear by waiting: never a hold.
            refusal_row(
                "x-n",
                crate::spawn_gate::EXIT_NO_WAIT as i64,
                "spawn-gate: refused on no_wait (no_wait_mutex_held, exit 76)",
                "2026-10-24T11:59:58Z",
            ),
        ],
    );
    let now: chrono::DateTime<chrono::Utc> = "2026-10-24T12:00:00Z".parse().unwrap();
    let journals = vec![global.clone()];
    assert!(fresh_refusal(&journals, "x-n", now).is_none());
    assert!(matches!(
        held_gate(&journals, None, "sess-a", "x-n", now),
        HeldRefusalStop::None
    ));
}
