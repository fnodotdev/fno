use super::*;
use crate::loopcheck::TerminationReason;

#[test]
fn allow_output_serializes_correctly() {
    let json = allow_output(
        "allow",
        Some(TerminationReason::DonePRGreen),
        "done",
        3,
        Some("fp".into()),
    );
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["decision"], "allow");
    // Verify variant names serialize byte-identically to the spec strings.
    assert_eq!(v["termination_reason"], "DonePRGreen");
    assert_eq!(v["fires"], 3);
    assert_eq!(v["fingerprint"], "fp");
    // An allow carries no continuation: only a block names its re-drive.
    assert!(v.get("continuation").is_none());
}
