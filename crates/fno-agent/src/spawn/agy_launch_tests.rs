use super::*;

/// AC6-HP: the lane default stays the bypass, and the note names the
/// flag it carries.
#[test]
fn ac6_default_stays_bypass_with_note() {
    for lane in ["thread", "pane"] {
        let p = keeper_posture("agy", lane).unwrap();
        assert_eq!(
            p.tokens,
            vec!["--dangerously-skip-permissions"],
            "lane {lane}"
        );
        assert_eq!(p.effective, "bypass");
        assert_eq!(p.source, "lane-default");
        assert!(p.note.contains("--dangerously-skip-permissions"));
    }
}

/// AC4-HP companion: the non-agy keeper shapes the Python block produced
/// are preserved. pi's row carries no bypass flag (it ships no permission
/// popups), so the answer is the empty lane default.
#[test]
fn non_agy_rows_keep_their_tokens() {
    let p = keeper_posture("pi", "thread").unwrap();
    assert!(p.tokens.is_empty());
    assert_eq!(p.source, "lane-default");
    assert_eq!(p.effective, "default");
}
