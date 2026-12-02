use super::*;

fn sample() -> ResumeReceipt {
    build_receipt(
        "x-1",
        "sess-1",
        "do",
        2,
        "fno",
        "/tmp/wt",
        "feature/x",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "/fno:ship pr check 12",
        Some("x-1"),
        "2026-10-24T12:00:00Z",
        vec!["1.1".into()],
        vec!["1.2".into()],
        vec![],
        vec![],
        vec![],
        vec![],
        None,
    )
    .unwrap()
}

#[test]
fn build_stamps_a_verifiable_content_sha() {
    let receipt = sample();
    assert_eq!(receipt.identity.candidate_sha, "aaaaaaaaaaaa");
    let mut value = receipt_to_value(&receipt);
    value["content_sha"] = json!(receipt.content_sha);
    assert_eq!(content_sha_of(&value), receipt.content_sha);
}

#[test]
fn parse_round_trips_and_integrity_refuses_tamper() {
    let receipt = sample();
    let mut value = receipt_to_value(&receipt);
    value["content_sha"] = json!(receipt.content_sha);
    let body = pretty_sorted_json(&value, 0);
    let parsed = load_receipt_bytes(&body, "<test>").unwrap();
    assert_eq!(parsed, receipt);

    let mut tampered = value.clone();
    tampered["repo"] = json!("other");
    tampered["content_sha"] = json!(receipt.content_sha);
    let err = load_receipt_bytes(&pretty_sorted_json(&tampered, 0), "<test>").unwrap_err();
    assert!(matches!(err, ReceiptError::Malformed(m) if m.contains("content_sha mismatch")));
}

#[test]
fn write_refuses_an_immutable_identity() {
    let tmp = tempfile::tempdir().unwrap();
    let receipt = sample();
    let first = write_receipt(&receipt, tmp.path()).unwrap();
    assert!(first.exists());
    let second = write_receipt(&receipt, tmp.path()).unwrap_err();
    assert!(matches!(second, ReceiptError::AlreadyExists(_)));
}
