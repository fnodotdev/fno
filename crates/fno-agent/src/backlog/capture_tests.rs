use super::*;

#[test]
fn add_mints_once_then_dedups_on_title_and_where() {
    let dir = tempfile::tempdir().expect("tempdir");
    let inbox = dir.path().join("inbox.md");
    let first = add_item(
        &inbox,
        "Ship the thing",
        "PR #12",
        "because",
        Some("cli/"),
        "p1",
    )
    .expect("first add");
    assert_eq!(first.get("deduped"), Some(&Value::Bool(false)));
    let minted = first
        .get("id")
        .and_then(Value::as_str)
        .expect("minted id")
        .to_string();
    assert_eq!(minted.len(), 9);
    let second = add_item(
        &inbox,
        "SHIP  THE   thing",
        "PR #13",
        "duplicate attempt",
        Some("cli/"),
        "p2",
    )
    .expect("second add");
    assert_eq!(second.get("deduped"), Some(&Value::Bool(true)));
    assert_eq!(
        second.get("id").and_then(Value::as_str),
        Some(minted.as_str())
    );
    let text = std::fs::read_to_string(&inbox).expect("read inbox");
    assert!(text.contains(&minted), "the minted id landed on a line");
    assert!(!text.contains("duplicate attempt"), "dedup must not append");
}

#[test]
fn dismiss_strikes_preserves_and_archives() {
    let dir = tempfile::tempdir().expect("tempdir");
    let inbox = dir.path().join("inbox.md");
    let item = add_item(&inbox, "Temp item", "src", "why", None, "p2").expect("add");
    let fu_id = item
        .get("id")
        .and_then(Value::as_str)
        .expect("id")
        .to_string();
    let again = dismiss_item(&inbox, &fu_id, "not worth it").expect("dismiss");
    assert_eq!(
        again.get("status"),
        Some(&Value::String("dismissed".into()))
    );
    let text = std::fs::read_to_string(&inbox).expect("read");
    assert!(
        text.contains("(dismissed: not worth it)"),
        "the reason is preserved on the line"
    );
    let twice = dismiss_item(&inbox, &fu_id, "other").expect("second dismiss");
    assert_eq!(
        twice.get("status"),
        Some(&Value::String("already_dismissed".into()))
    );
    let result = archive_struck(&inbox).expect("archive");
    assert_eq!(result.get("archived"), Some(&Value::from(1)));
    let kept = std::fs::read_to_string(&inbox).expect("kept");
    assert!(!kept.contains(&fu_id));
    let archive =
        std::fs::read_to_string(dir.path().join("inbox-archive.md")).expect("archive file");
    assert!(archive.contains(&fu_id));
}

#[test]
fn the_shortcode_reads_a_sequential_id_only_under_its_arm() {
    let line = "- [ ] t-15 - rust node-id readers accept prefix-digits";
    // Hex mode: the digit tail stays prose.
    let hex: Regex = Regex::new(&managed_shortcode_pattern_for(None)).unwrap();
    assert!(managed_shortcode_match_with(line, &hex).is_none());
    // Sequential mode: the token binds as a node item.
    let seq: Regex = Regex::new(&managed_shortcode_pattern_for(Some("t"))).unwrap();
    let got = managed_shortcode_match_with(line, &seq).expect("t-15 reads in seq mode");
    assert_eq!(got.1, "t-15");
    // Shape refusals ride the same arm: another prefix's token and a
    // leading zero stay prose in sequential mode too.
    let other = managed_shortcode_match_with("- [ ] u-9 - other prefix stays prose", &seq);
    assert!(other.is_none());
    let zero = managed_shortcode_match_with("- [ ] t-07 - a zero lead stays prose", &seq);
    assert!(zero.is_none());
}

#[test]
fn the_node_link_reads_a_sequential_id_only_under_its_arm() {
    let seq: Regex = Regex::new(&node_link_pattern_for(Some("t"))).expect("compiles");
    let hex: Regex = Regex::new(&node_link_pattern_for(None)).expect("compiles");
    let line = "promoted -> t-15 rust node-id readers";
    assert_eq!(
        seq.captures(line).map(|m| m[1].to_string()),
        Some("t-15".to_string())
    );
    assert!(hex.captures(line).is_none());
    // A hex id beside it still reads, and wins by leftmost-first.
    let mixed = "promoted -> x-ffff t-15";
    assert_eq!(
        seq.captures(mixed).map(|m| m[1].to_string()),
        Some("x-ffff".to_string())
    );
}
