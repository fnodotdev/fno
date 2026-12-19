use super::*;

const UUID: &str = "c79bce5b-1682-4a8c-97f4-d6254cf18112";

#[test]
fn marks_spawned_non_driven_session() {
    assert_eq!(should_mark(true, false, Some(UUID), false), Some(UUID));
}

#[test]
fn open_pr_session_not_marked() {
    // The node's PR is open: a stopped session strands the PR.
    assert_eq!(should_mark(true, false, Some(UUID), true), None);
}

#[test]
fn separator_bearing_uuid_rejected() {
    // A malformed manifest must never write outside the marker dir.
    assert_eq!(
        should_mark(true, false, Some("../../etc/passwd"), false),
        None
    );
    assert_eq!(should_mark(true, false, Some("a/b"), false), None);
}

#[test]
fn roster_present_stops_absent_removes() {
    assert_eq!(
        stop_decision(Some("c79bce5b".to_string())),
        StopAction::Stop("c79bce5b".to_string())
    );
    assert_eq!(stop_decision(None), StopAction::RemoveStale);
}

#[test]
fn write_read_remove_roundtrip() {
    let tmp = std::env::temp_dir().join(format!("fno-ts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = AgentsHome::at(&tmp);

    let p = write_marker(&home, UUID, "DonePRGreen").unwrap();
    assert!(p.exists());

    let markers = read_markers(&home);
    assert_eq!(
        markers,
        vec![Marker {
            uuid: UUID.to_string(),
            reason: "DonePRGreen".to_string(),
        }]
    );

    remove_marker(&home, UUID);
    assert!(read_markers(&home).is_empty());
    let _ = std::fs::remove_dir_all(&tmp);
}
