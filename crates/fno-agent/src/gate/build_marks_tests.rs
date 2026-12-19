use super::*;

#[test]
fn the_session_key_matches_the_reader_side_rule() {
    // The overlay in crates/fno lowercases uuid-family ids and keeps
    // `ses_` ids verbatim (the mail-hold rule); the file stem must be
    // that key, or the row never finds its mark.
    assert_eq!(
        crate::mail_hold::identity_key("6DC89BD0-4993-414A-92F5-52EAE1DCCE6D"),
        "6dc89bd0-4993-414a-92f5-52eae1dcce6d"
    );
    assert_eq!(crate::mail_hold::identity_key("ses_A1B2C3"), "ses_A1B2C3");
}

#[test]
fn write_marks_writes_each_mark_and_prunes_the_stragglers() {
    let dir = std::env::temp_dir().join(format!("fno-build-marks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let marks = vec![
        SessionMark {
            session: "ses_one".to_string(),
            state: "compiling",
            position: None,
        },
        SessionMark {
            session: "ses_two".to_string(),
            state: "waiting",
            position: Some(2),
        },
    ];
    write_marks(&dir, &marks).unwrap();
    let body: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("ses_two.json")).unwrap()).unwrap();
    assert_eq!(body.get("state").and_then(|v| v.as_str()), Some("waiting"));
    assert_eq!(body.get("position").and_then(|v| v.as_i64()), Some(2));
    assert!(body
        .get("at")
        .and_then(|v| v.as_str())
        .is_some_and(|s| s.ends_with('Z')));
    assert_eq!(
        body.get("ttl_ms").and_then(|v| v.as_i64()),
        Some(MARK_TTL_MS)
    );
    // A second pass with no marks prunes every sidecar: an idle fleet
    // leaves the dir empty.
    write_marks(&dir, &[]).unwrap();
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}
