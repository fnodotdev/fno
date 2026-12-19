use super::*;

// The shape pi 0.99 prints for a model failure, measured 2026-10-16: exit
// 0, empty content, and the cause only in `stopReason` + `errorMessage`.
const ERROR_STREAM: &str = concat!(
    r#"{"type":"agent_start"}"#,
    "\n",
    r#"{"type":"turn_end","message":{"role":"assistant","content":[],"stopReason":"error","errorMessage":"Codex error: model not supported"}}"#,
    "\n",
    r#"{"type":"agent_end","messages":[{"role":"user","content":[{"type":"text","text":"Reply pong"}]},{"role":"assistant","content":[],"stopReason":"error","errorMessage":"Codex error: model not supported"}]}"#,
    "\n",
    r#"{"type":"agent_settled"}"#,
);

#[test]
fn a_model_error_exiting_zero_is_not_a_reply() {
    let err = parse_pi_stream("pi", ERROR_STREAM).unwrap_err();
    assert_eq!(
        err,
        "pi stopped with error: Codex error: model not supported"
    );
    let cut_off = r#"{"type":"turn_end","message":{"role":"assistant","content":[{"type":"text","text":"par"}],"stopReason":"length"}}"#;
    assert_eq!(
        parse_pi_stream("pi", cut_off).unwrap_err(),
        "pi stopped with length: the turn did not end on stop"
    );
}

#[test]
fn the_reply_is_the_last_assistant_text_across_tool_turns() {
    let stream = concat!(
        r#"{"type":"turn_end","message":{"role":"assistant","content":[{"type":"toolCall","name":"read"}],"stopReason":"toolUse"}}"#,
        "\n",
        r#"{"type":"turn_end","message":{"role":"assistant","content":[{"type":"text","text":"po"},{"type":"thinking","thinking":"x"},{"type":"text","text":"ng\n"}],"stopReason":"stop"}}"#,
    );
    assert_eq!(parse_pi_stream("pi", stream).as_deref(), Ok("pong"));
}
