use super::*;

#[test]
fn the_roster_sums_only_honest_windows_and_names_every_phase() {
    let sessions = vec![
        json!({"phase": "execute", "harness": "claude", "session_id": "s1",
                   "started_at": "2026-01-01T00:00:00+00:00", "ended_at": "2026-01-01T00:02:00+00:00"}),
        json!({"phase": "review", "harness": "codex", "session_id": "s2", "at": "2026-01-01T00:03:00+00:00"}),
        json!({"phase": "ship", "harness": "claude", "session_id": "s3",
                   "started_at": "2026-01-01T00:09:00+00:00", "ended_at": "2026-01-01T00:04:00+00:00"}),
    ];
    let (lines, summary) = lifecycle_roster(&sessions, None);
    assert!(lines.iter().any(|l| l.contains("think     not recorded")));
    assert!(lines.iter().any(|l| l.contains("end only @")));
    assert_eq!(summary["total_duration_seconds"], 120.0);
    assert_eq!(summary["phases_recorded"], 1);
}

#[test]
fn the_walk_keeps_descendants_through_a_cycle() {
    let rows = vec![
        json!({"id": "a", "source_node_id": "c"}),
        json!({"id": "b", "source_node_id": "a"}),
        json!({"id": "c", "source_node_id": "b"}),
    ];
    let walk = spawned_walk(&rows, "a");
    assert!(walk.cycle);
    let ids: Vec<&str> = walk
        .rows
        .iter()
        .map(|(_, r)| text_at(r, "id").unwrap())
        .collect();
    assert_eq!(ids, ["b", "c"]);
}

#[test]
fn work_with_a_dead_owner_is_interrupted_until_the_node_is_terminal() {
    assert_eq!(classify(None, true, false), "interrupted");
    assert_eq!(classify(None, true, true), "stale");
    assert_eq!(classify(Some("suspect"), false, false), "suspect");
    assert_eq!(classify(Some("live"), false, true), "live");
}
