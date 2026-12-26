use super::*;

fn home() -> (tempfile::TempDir, AgentsHome) {
    let dir = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(dir.path().to_path_buf());
    (dir, home)
}

#[test]
fn place_read_release_round_trip() {
    let (_dir, home) = home();
    assert!(read_hold(&home).is_none());
    let placed = place_hold(&home, "r2d2 datadump").unwrap();
    assert_eq!(read_hold(&home), Some(placed.clone()));
    assert!(placed.refusal().contains("r2d2 datadump"));
    assert_eq!(release_hold(&home).unwrap(), Some(placed));
    assert!(read_hold(&home).is_none());
    assert_eq!(release_hold(&home).unwrap(), None);
}

#[tokio::test]
async fn a_hold_stops_the_on_demand_start() {
    let (dir, home) = home();
    place_hold(&home, "r2d2 datadump").unwrap();
    let bin = dir.path().join(crate::lane::IMAGE_NAME);
    std::fs::write(&bin, "").unwrap();
    let launch = crate::lane::LaneLaunch::for_image(bin, crate::lane::Lane::Daemon);
    let err = crate::client::ensure_daemon(&home, &launch)
        .await
        .unwrap_err();
    assert!(matches!(err, crate::client::ClientError::DaemonHeld(_)));
    assert!(err.to_string().contains("r2d2 datadump"));
}

#[test]
fn a_malformed_marker_still_holds() {
    let (_dir, home) = home();
    std::fs::write(home.daemon_hold(), "not json").unwrap();
    let hold = read_hold(&home).expect("a garbled marker must hold, never release");
    assert!(hold.reason.contains("does not parse"));
}
