use super::*;

fn meter(raw: &str) -> Value {
    correction_meter_text(raw).expect("meter reads")
}

fn counts(value: &Value, idx: usize) -> (u64, u64, u64, u64, u64) {
    let row = &value["recent"][idx];
    (
        row["self_caught"].as_u64().unwrap(),
        row["operator_caught"].as_u64().unwrap(),
        row["peer_caught"].as_u64().unwrap(),
        row["interrupts"].as_u64().unwrap(),
        row["rejects"].as_u64().unwrap(),
    )
}

// One transcript through the whole meter. Window 1: an unprompted
// retraction reads self; a typed correction plus its acknowledged
// retraction reads operator once. Window 2: the structural interrupt
// and reject counts, a corrective bare-wrong turn whose retraction
// credits the operator without a second count, a meta row ending the
// prompt so the next unacknowledged retraction reads self, a peer
// acknowledgement after mail, uuid and message-id dedup, and the
// "went wrong" guard. Window 3 exists so the reading carries the last
// two windows only, newest last.
#[test]
fn window_counts() {
    let raw = concat!(
        r#"{"uuid":"w1","type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"I was wrong about the port."}]}}"#,
        "\n",
        r#"{"uuid":"w2","type":"user","message":{"content":"that's not true"}}"#,
        "\n",
        r#"{"uuid":"w3","type":"assistant","message":{"id":"m2","content":[{"type":"text","text":"You're right, I was wrong."}]}}"#,
        "\n",
        r#"{"subtype":"compact_boundary","timestamp":"2026-10-10T00:00:00Z"}"#,
        "\n",
        r#"{"uuid":"e1","type":"user","message":{"content":"[Request interrupted by user for tool use]"}}"#,
        "\n",
        r#"{"uuid":"e2","type":"user","isMeta":true,"message":{"content":[{"type":"tool_result","is_error":true,"content":"The user doesn't want to proceed with this command"}]}}"#,
        "\n",
        r#"{"uuid":"g1","type":"user","message":{"content":"that port number was wrong"}}"#,
        "\n",
        r#"{"uuid":"g2","type":"assistant","message":{"id":"m3","content":[{"type":"text","text":"my mistake, the port is 8080"}]}}"#,
        "\n",
        r#"{"uuid":"g3","type":"user","isMeta":true,"message":{"content":"Stop hook feedback: beat blocked"}}"#,
        "\n",
        r#"{"uuid":"g4","type":"assistant","message":{"id":"m4","content":[{"type":"text","text":"I was wrong to stage that"}]}}"#,
        "\n",
        r#"{"uuid":"p1","type":"user","message":{"content":"<fno_mail from=\"w1\">recheck the gate</fno_mail>"}}"#,
        "\n",
        r#"{"uuid":"p2","type":"assistant","message":{"id":"m5","content":[{"type":"text","text":"L1 is right and I was wrong."}]}}"#,
        "\n",
        r#"{"uuid":"d1","type":"assistant","message":{"id":"m9","content":[{"type":"text","text":"scratch that"}]}}"#,
        "\n",
        r#"{"uuid":"d1","type":"assistant","message":{"id":"m10","content":[{"type":"text","text":"scratch that"}]}}"#,
        "\n",
        r#"{"uuid":"q1","type":"user","message":{"content":"what went wrong with the build?"}}"#,
        "\n",
        r#"{"uuid":"q2","type":"assistant","message":{"id":"m11","content":[{"type":"text","text":"I misread the config key"}]}}"#,
        "\n",
        r#"{"uuid":"z1","type":"assistant","message":{"id":"m11","content":[{"type":"text","text":"I was wrong again."}]}}"#,
        "\n",
        r#"{"subtype":"compact_boundary","timestamp":"2026-10-10T00:01:00Z"}"#,
        "\n",
        r#"{"uuid":"f1","type":"assistant","message":{"id":"m12","content":[{"type":"text","text":"I stand corrected on the cache dir"}]}}"#,
        "\n",
    );
    let value = meter(raw);
    assert_eq!(value["windows_total"], json!(3));
    let recent = value["recent"].as_array().expect("recent array");
    assert_eq!(recent.len(), 2);
    assert_eq!(counts(&value, 0), (3, 1, 1, 1, 1));
    assert_eq!(counts(&value, 1), (1, 0, 0, 0, 0));
    assert_eq!(recent[0]["window"], json!(2));
    assert_eq!(recent[1]["window"], json!(3));

    // The acceptance pair verbatim: an unprompted retraction in window
    // 1, and the acknowledged correction pair in window 2.
    let ac1 = meter(concat!(
        r#"{"uuid":"a1","type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"I was wrong about the port."}]}}"#,
        "\n",
        r#"{"subtype":"compact_boundary","timestamp":"2026-10-10T00:00:00Z"}"#,
        "\n",
        r#"{"uuid":"a2","type":"user","message":{"content":"that's not true"}}"#,
        "\n",
        r#"{"uuid":"a3","type":"assistant","message":{"id":"m2","content":[{"type":"text","text":"You're right, I was wrong."}]}}"#,
        "\n",
    ));
    assert_eq!(counts(&ac1, 0), (1, 0, 0, 0, 0));
    assert_eq!(counts(&ac1, 1), (0, 1, 0, 0, 0));
}
