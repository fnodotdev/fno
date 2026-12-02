use super::spawn_leadless;
use serde_json::json;

#[test]
fn a_current_row_keyed_leadless_marks_the_render() {
    assert!(spawn_leadless(&json!({"leadless": true})));
    assert!(!spawn_leadless(&json!({"leadless": false})));
}
