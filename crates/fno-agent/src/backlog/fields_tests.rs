use super::*;

#[test]
fn canonical_write_drains_model_tier_and_attributes_change() {
    let mut obj = Map::new();
    obj.insert("difficulty".into(), json!("medium"));
    obj.insert("model_tier".into(), json!("team"));
    write_canonical_difficulty(&mut obj, Some("high"), "update", "<TS>", "change");
    assert_eq!(obj["difficulty"], json!("high"));
    assert!(obj.get("model_tier").is_none());
    let history = obj["difficulty_history"].as_array().unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0]["source"], json!("update"));

    // A same-band revision is a history no-op in "change" mode.
    let before = obj["difficulty_history"].clone();
    write_canonical_difficulty(&mut obj, Some("high"), "update", "<TS>", "change");
    assert_eq!(obj["difficulty_history"], before);
}

#[test]
fn the_command_gate_refuses_a_not_bare_token() {
    let (refusal, _) = dispatch_command_gate("target now");
    assert!(refusal
        .expect("refusal")
        .contains("not one bare command word"));
}

#[test]
fn a_namespaced_tag_is_one_tag_and_a_space_still_refuses() {
    assert_eq!(normalize_tag("Release:0.4.8").unwrap(), "release:0.4.8");
    for bad in ["bad tag", ":lead", "trail.", "a_b"] {
        assert!(normalize_tag(bad).is_err(), "{bad} must refuse");
    }
}
