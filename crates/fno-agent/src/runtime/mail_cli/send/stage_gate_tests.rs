use super::*;

/// The swept python writeahead guard: a refused stage holds the live lane
/// closed and names the skip, so an inject can never confirm into an id
/// with no staged row and the receipt carries why. The durable floor
/// carrying the unstaged message is the demote path the goldens pin.
#[test]
fn the_failed_stage_holds_the_live_lane_closed() {
    let (staged, reason) = stage_or_skip(|| Err("bus lock timeout".to_string()));
    assert!(!staged, "a failed stage must not open the live lane");
    assert_eq!(reason.as_deref(), Some("stage-failed"));
    hosted_receipt_allows_a_deliberate_second_send();
}

fn hosted_receipt_allows_a_deliberate_second_send() {
    let _guard = crate::path_test_guard();
    let bus = tempfile::tempdir().unwrap();
    let _bus = crate::claims::EnvVarGuard::set("FNO_BUS_DIR", bus.path().to_str().unwrap());
    let sid = "a1b2c3d4-1111-2222-3333-444455556666";
    let staged =
        json!({"id":"fmail-abcdef123456", "from":"lead", "to":sid, "kind":"send", "body":"repeat"});
    let receipt = json!({"id":"fmail-abcdef123456", "from":"lead", "to":sid, "delivery":"hosted"});
    std::fs::write(bus.path().join("messages.jsonl"), format!("{staged}\n")).unwrap();
    assert!(prior_unreached_send(sid, "repeat", "lead", None, None).is_some());
    std::fs::write(
        bus.path().join("messages.jsonl"),
        format!("{staged}\n{receipt}\n"),
    )
    .unwrap();
    assert!(prior_unreached_send(sid, "repeat", "lead", None, None).is_none());
}
