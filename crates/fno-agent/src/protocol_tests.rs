use super::*;
use serde_json::json;

#[tokio::test]
async fn frame_too_large_is_rejected_not_allocated() {
    // Hand-write a length prefix exceeding the cap; the reader must reject
    // it without trying to allocate gigabytes.
    let (mut a, mut b) = tokio::io::duplex(64);
    let writer = tokio::spawn(async move {
        let bogus_len = (MAX_FRAME_BYTES + 1).to_le_bytes();
        a.write_all(&bogus_len).await.unwrap();
        a.flush().await.unwrap();
        // keep `a` alive so the reader sees the prefix
        a
    });
    let err = read_frame(&mut b).await.unwrap_err();
    assert!(matches!(err, ProtocolError::FrameTooLarge(_)));
    let _a = writer.await.unwrap();
}

#[test]
fn response_wire_shape_is_flat() {
    // The sum-type refactor must not change the bytes on the wire: a success
    // serializes to {id, result}, an error to {id, error}, nothing else.
    let ok = Response::ok(7, json!({"status": "live"}));
    assert_eq!(
        serde_json::to_value(&ok).unwrap(),
        json!({"id": 7, "result": {"status": "live"}})
    );
    let err = Response::err(8, ErrorCode::AgentNotFound, "no such agent");
    assert_eq!(
        serde_json::to_value(&err).unwrap(),
        json!({"id": 8, "error": {"code": "agent_not_found", "message": "no such agent"}})
    );
}

#[test]
fn response_rejects_both_or_neither_payload() {
    // The exactly-one invariant is now enforced at deserialize time, so a
    // malformed frame from a buggy/hostile peer is a parse error, not a
    // half-populated Response.
    let both = json!({"id": 1, "result": {}, "error": {"code": "internal", "message": "x"}});
    assert!(serde_json::from_value::<Response>(both).is_err());
    // Truly absent result AND error (not merely null) is the rejected case.
    let neither = json!({"id": 1});
    assert!(serde_json::from_value::<Response>(neither).is_err());
}
