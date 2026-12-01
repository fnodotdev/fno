use super::*;

fn rows() -> Value {
    serde_json::json!({"rows": [
        {"key": "node:x-1", "holder": "target-session:abc", "pid": 4242, "state": "live"},
        {"key": "session:uuid", "holder": "pty:short", "pid": 4242, "state": "live"},
        {"key": "node:x-2", "holder": "someone-else", "pid": 999, "state": "live"},
        {"key": "node:x-3", "holder": "no-pid", "state": "live"},
    ]})
}

#[test]
fn a_failed_repin_is_reported_by_key_and_never_hidden() {
    let acquire = |key: &str, _: &str, _: u32| {
        if key == "session:uuid" {
            Err("now held by another".to_string())
        } else {
            Ok(())
        }
    };
    let failures = repin_all(&claims_to_carry(&rows(), 4242), 777, &acquire);
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].0, "session:uuid");
    assert!(failures[0].1.contains("held by"));
}
