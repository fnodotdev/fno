use super::{snapshot_refusal, SnapshotThread};

fn thread(id: &str, status: Option<&str>) -> SnapshotThread {
    SnapshotThread {
        id: id.to_string(),
        cwd: "/tmp/x".to_string(),
        status: status.map(str::to_string),
        fno_row: None,
    }
}

#[test]
fn refusal_holds_on_active_systemerror_and_unreadable() {
    let idle = vec![thread("a", Some("idle")), thread("b", Some("notLoaded"))];
    assert_eq!(snapshot_refusal(&idle), None, "idle and notLoaded are safe");

    let active = vec![thread("a", Some("idle")), thread("b", Some("active"))];
    assert!(
        snapshot_refusal(&active)
            .expect("active refuses")
            .contains("b"),
        "the refusal names the holding thread"
    );

    let error = vec![thread("c", Some("systemError"))];
    assert!(snapshot_refusal(&error)
        .expect("systemError refuses")
        .contains("c"));

    let unreadable = vec![thread("d", None)];
    assert!(
        snapshot_refusal(&unreadable).is_some(),
        "unreadable status refuses"
    );
}
