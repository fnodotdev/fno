use super::*;
use serde_json::json;

#[test]
fn checks_digest_rows() {
    // The shape read_checks answers: a flat rows array carrying name and
    // bucket. Same rows, different payload order: the digest is the PR's
    // world, never the listing's row order.
    let green_world = json!([
        {"name":"ci","bucket":"pass","link":""},
        {"name":"fmt","bucket":"fail","link":""}
    ]);
    let same_world = json!([
        {"name":"fmt","bucket":"fail","link":""},
        {"name":"ci","bucket":"pass","link":""}
    ]);
    assert_eq!(checks_digest(&green_world), checks_digest(&same_world));

    // A bucket flip changes the digest: a rerun that reached a verdict
    // reopens the PR to the loop.
    let flipped = json!([
        {"name":"ci","bucket":"fail","link":""},
        {"name":"fmt","bucket":"fail","link":""}
    ]);
    assert_ne!(checks_digest(&green_world), checks_digest(&flipped));

    // An unreadable payload is never evidence of unchanged.
    assert_eq!(checks_digest(&json!("not an array")), None);
    assert_eq!(checks_digest(&json!(null)), None);
}
