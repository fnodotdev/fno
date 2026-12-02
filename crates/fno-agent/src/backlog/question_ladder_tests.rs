use super::*;

#[test]
fn a_climb_adds_one_via_hop_and_lands_on_the_next_rung_or_the_board() {
    let row = json!({"ts": "t0", "data": {"question_id": "q-1",
            "rung": {"level": "lead", "holder_session": "s-l", "holder_name": "tomas"}}});
    let up = climbed(
        &row,
        Some(json!({"level": "higher", "holder_session": "s-h"})),
        "read PR 12",
        "t1",
    );
    assert_eq!(up["ts"], json!("t1"));
    assert_eq!(up["data"]["rung"]["holder_session"], json!("s-h"));
    assert_eq!(up["data"]["via"][0]["holder_name"], json!("tomas"));
    assert_eq!(up["data"]["via"][0]["evidence"], json!("read PR 12"));
    let top = climbed(&up, None, "no owner named", "t2");
    assert_eq!(top["data"]["rung"], json!({"level": "user"}));
    assert_eq!(top["data"]["via"].as_array().map(Vec::len), Some(2));
    assert!(on_board(&top["data"], "t2", 0));
}

#[test]
fn the_notification_leg_matches_the_board_visibility_level() {
    assert!(rung_is_user(None), "no rung reads user-rung");
    assert!(rung_is_user(Some(&json!({"level": "user"}))));
    assert!(!rung_is_user(Some(&json!({"level": "lead"}))));
    assert!(!rung_is_user(Some(&json!({"level": "higher"}))));
    assert!(
        rung_is_user(Some(&json!({}))),
        "a rung with no level reads user-rung, matching on_board"
    );
}
