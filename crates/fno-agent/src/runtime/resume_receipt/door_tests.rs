use super::*;
use serde_json::Map;

#[test]
fn parse_pairs_reads_inline_and_spaced_forms() {
    let args: Vec<String> = ["--node", "x-1", "--generation=2"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let pairs = parse_pairs(&args).expect("parses");
    assert_eq!(value_of(&pairs, "--node"), Some("x-1"));
    assert_eq!(value_of(&pairs, "--generation"), Some("2"));
}

#[test]
fn py_parse_error_matches_the_json_decode_error_shape() {
    let err = serde_json::from_str::<Value>("{\"version\": 1, \"broken\": ")
        .expect_err("incomplete JSON");
    let text = model::py_parse_error("{\"version\": 1, \"broken\": ", &err);
    assert_eq!(text, "Expecting value: line 1 column 26 (char 25)");
}

#[test]
fn py_compact_keeps_insertion_order_and_escapes_like_python() {
    let mut m = Map::new();
    m.insert("ok".into(), json!(false));
    m.insert("s".into(), json!("caf\u{e9}"));
    assert_eq!(
        py_compact(&Value::Object(m)),
        "{\"ok\": false, \"s\": \"caf\\u00e9\"}"
    );
}
