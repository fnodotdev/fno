use super::*;

const ID: &str = "sess_60de086c-9278-4b56-addb-39445b2e6636";

#[test]
fn the_captured_stream_binds_identity_and_reply() {
    // Real event shapes from the 2026-09-29 capture, condensed: identity
    // on every line, the reply on the final result line.
    let out = format!(
        "{{\"type\":\"turn.started\",\"sessionId\":\"{ID}\",\"seq\":2}}\n\
             {{\"type\":\"model.streaming\",\"sessionId\":\"{ID}\",\"seq\":9}}\n\
             {{\"type\":\"result\",\"sessionId\":\"{ID}\",\"response\":\"PONG\",\"usage\":{{}}}}\n"
    );
    let turn = parse_turn_output(true, Some(0), &out, "").expect("the captured stream parses");
    assert_eq!(turn.session_id.as_deref(), Some(ID));
    assert_eq!(turn.reply.as_deref(), Some("PONG"));
}

#[test]
fn unusable_streams_refuse_and_name_the_cause() {
    // No parseable identity anywhere.
    let err = parse_turn_output(true, Some(0), "no json here\n", "")
        .expect_err("no sessionId is a refusal");
    assert!(err.contains("no sessionId"), "{err}");
    // An off-shape id never binds.
    let out = "{\"type\":\"result\",\"sessionId\":\"short\",\"response\":\"PONG\"}\n";
    let err = parse_turn_output(true, Some(0), out, "").expect_err("off-shape id refuses");
    assert!(err.contains("no sessionId"), "{err}");
    // A failed turn names its exit and stderr.
    let err = parse_turn_output(false, Some(1), "", "Select a model before continuing")
        .expect_err("a failed turn refuses");
    assert!(err.contains("exit_code=1"), "{err}");
    assert!(err.contains("Select a model"), "{err}");
}
