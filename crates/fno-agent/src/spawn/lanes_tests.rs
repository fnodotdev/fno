use super::*;

fn sandbox(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fno-lanes-test-{name}-{}-{}",
        std::process::id(),
        crate::claims::now_ms()
    ));
    let base = dir.join(".fno");
    std::fs::create_dir_all(&base).unwrap();
    dir
}

fn root_arg(dir: &Path) -> Option<&Path> {
    Some(dir)
}

#[test]
fn acquire_takes_distinct_slots_until_the_cap_fills() {
    let dir = sandbox("cap");
    let root = root_arg(&dir);
    let first = acquire_lane_slot(2, "lane-a", None, None, None, root)
        .unwrap()
        .unwrap();
    assert_eq!(first.key, "lane-slot:0");
    let second = acquire_lane_slot(2, "lane-b", None, None, None, root)
        .unwrap()
        .unwrap();
    assert_eq!(second.key, "lane-slot:1");
    let third = acquire_lane_slot(2, "lane-c", None, None, None, root).unwrap();
    assert!(third.is_none(), "a full cap answers None, not a third slot");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn empty_lane_id_and_zero_cap_refuse() {
    let dir = sandbox("validate");
    let root = root_arg(&dir);
    let err = acquire_lane_slot(2, "", None, None, None, root).unwrap_err();
    assert_eq!(err, "lane_id must be non-empty");
    let err = acquire_lane_slot(0, "lane-a", None, None, None, root).unwrap_err();
    assert_eq!(err, "max_lanes must be >= 1, got 0");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn released_slot_frees_the_cap() {
    let dir = sandbox("release");
    let root = root_arg(&dir);
    acquire_lane_slot(1, "lane-a", None, None, None, root)
        .unwrap()
        .unwrap();
    assert!(acquire_lane_slot(1, "lane-b", None, None, None, root)
        .unwrap()
        .is_none());
    release_lane_slot("lane-a", root).unwrap();
    let took = acquire_lane_slot(1, "lane-b", None, None, None, root)
        .unwrap()
        .unwrap();
    assert_eq!(took.key, "lane-slot:0");
    release_lane_slot("lane-never-was", root).unwrap(); // silent no-op
    std::fs::remove_dir_all(&dir).ok();
}
