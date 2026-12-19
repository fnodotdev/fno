use super::*;
use serde_json::json;

#[test]
fn a_minimal_envelope_has_the_pinned_shape() {
    let env = build_channel_notification("hello", None, None).unwrap();
    assert_eq!(
        env,
        json!({
            "jsonrpc": "2.0",
            "method": MCP_CHANNEL_METHOD,
            "params": {"content": "hello", "meta": {}},
        })
    );
    assert_eq!(ENVELOPE_VERSION, "1");
}

#[test]
fn a_non_identifier_meta_key_is_refused_at_build() {
    let mut meta = Map::new();
    meta.insert("chat-id".to_string(), Value::String("v".to_string()));
    let err = build_channel_notification("x", Some(&meta), None).unwrap_err();
    assert!(err.starts_with("meta keys must match"), "{err}");
    assert!(err.contains("'chat-id'"), "{err}");
}

#[test]
fn a_method_drift_is_reported_with_the_python_reason_shape() {
    let mut env = build_channel_notification("hi", None, None).unwrap();
    env["method"] = json!("notifications/some_other/channel");
    let reason = validate_envelope(&env).unwrap_err();
    assert_eq!(reason, "method_mismatch:'notifications/some_other/channel'");
}

#[test]
fn a_missing_content_is_reported_as_content_missing() {
    let env = json!({
        "jsonrpc": "2.0",
        "method": MCP_CHANNEL_METHOD,
        "params": {"meta": {}},
    });
    assert_eq!(validate_envelope(&env).unwrap_err(), "content_missing");
}

#[test]
fn a_method_rename_surfaces_in_the_drift_diff() {
    let a = build_channel_notification("x", None, None).unwrap();
    let mut b = a.clone();
    b["method"] = json!("notifications/new/channel");
    let diff = envelope_drift_diff(&a, &b);
    assert_eq!(diff["method_expected"], json!(MCP_CHANNEL_METHOD));
    assert_eq!(diff["method_received"], json!("notifications/new/channel"));
}

#[test]
fn a_request_id_merges_over_an_existing_meta_value() {
    let mut meta = Map::new();
    meta.insert("from_name".to_string(), Value::String("alpha".to_string()));
    meta.insert(
        "request_id".to_string(),
        Value::String("old-shouldnt-survive".to_string()),
    );
    let env =
        build_channel_notification("hi", Some(&meta), Some("a1b2c3d4e5f6789012345678901234ab"))
            .unwrap();
    assert_eq!(env["params"]["meta"]["from_name"], json!("alpha"));
    assert_eq!(
        env["params"]["meta"]["request_id"],
        json!("a1b2c3d4e5f6789012345678901234ab")
    );
}

#[test]
fn an_empty_request_id_fails_loud_at_the_producer() {
    let err = build_channel_notification("hi", None, Some("")).unwrap_err();
    assert!(err.contains("request_id"), "{err}");
}

#[test]
fn a_non_dict_envelope_names_the_python_type() {
    assert_eq!(
        validate_envelope(&json!([1, 2])).unwrap_err(),
        "envelope_not_dict:list"
    );
    assert_eq!(
        validate_envelope(&Value::Null).unwrap_err(),
        "envelope_not_dict:NoneType"
    );
    assert_eq!(
        validate_envelope(&json!("s")).unwrap_err(),
        "envelope_not_dict:str"
    );
    assert_eq!(
        validate_envelope(&json!(1.5)).unwrap_err(),
        "envelope_not_dict:float"
    );
}
