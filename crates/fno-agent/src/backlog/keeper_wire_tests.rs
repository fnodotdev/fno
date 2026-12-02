use super::*;
use serde_json::json;

#[test]
fn every_reply_shape_serializes_to_the_bytes_it_replaced() {
    let cases = [
        (
            KeeperReply::ok(7, json!({"entries": [{"id": "x-a"}], "version": "v1"})),
            json!({"id": 7, "ok": true, "result": {"entries": [{"id": "x-a"}], "version": "v1"}}),
        ),
        (
            KeeperReply::ok(0, Value::Null),
            json!({"id": 0, "ok": true, "result": null}),
        ),
        (
            KeeperReply::err(
                3,
                ErrorKind::Conflict,
                "version conflict: the graph changed".into(),
            ),
            json!({"id": 3, "ok": false,
                       "error": {"kind": "conflict", "message": "version conflict: the graph changed"}}),
        ),
        (
            KeeperReply::err(0, ErrorKind::MalformedFrame, "request is not JSON".into()),
            json!({"id": 0, "ok": false,
                       "error": {"kind": "malformed_frame", "message": "request is not JSON"}}),
        ),
    ];
    for (reply, legacy) in cases {
        let bytes = serde_json::to_vec(&reply).unwrap();
        assert_eq!(bytes, serde_json::to_vec(&legacy).unwrap());
        let back: KeeperReply = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(back, reply);
    }
    let odd: KeeperReply =
        serde_json::from_value(json!({"id": -1, "ok": true, "result": 1, "error": "x"})).unwrap();
    assert_eq!(odd, KeeperReply::ok(0, json!(1)));
}

#[test]
fn an_unknown_error_kind_reads_as_other_not_a_parse_failure() {
    let reply: KeeperReply = serde_json::from_value(
        json!({"id": 1, "ok": false, "error": {"kind": "quota_spent", "message": "m"}}),
    )
    .unwrap();
    assert_eq!(
        reply.outcome,
        Err(KeeperError {
            kind: ErrorKind::Other("quota_spent".into()),
            message: "m".into()
        })
    );
    assert_eq!(
        serde_json::to_value(&reply)
            .unwrap()
            .pointer("/error/kind")
            .and_then(Value::as_str),
        Some("quota_spent")
    );
}

#[test]
fn every_method_word_round_trips_and_an_unknown_one_is_kept() {
    let req: KeeperRequest =
        serde_json::from_value(json!({"id": 4, "method": "commit_rows", "params": {"a": 1}}))
            .unwrap();
    assert_eq!(req.method, KeeperMethod::CommitRows);
    assert!(req.method.is_write());
    assert_eq!(
        serde_json::to_value(&req).unwrap(),
        json!({"id": 4, "method": "commit_rows", "params": {"a": 1}})
    );
    let odd: KeeperRequest = serde_json::from_value(json!({"method": "raed"})).unwrap();
    assert_eq!(
        (odd.id, odd.method.as_str(), odd.params),
        (0, "raed", Value::Null)
    );
    let off: KeeperRequest = serde_json::from_value(json!({"id": "x", "method": 5})).unwrap();
    assert_eq!(
        (off.id, off.method),
        (0, KeeperMethod::Other(String::new()))
    );
}
