use super::*;

#[test]
fn specimen_table_matches_the_node() {
    let obs = |m: &str| serde_json::json!({"kind": "observed", "model": m});
    // The operator's specimen trio, verbatim.
    assert_eq!(
        model_substitution(Some("glm-5.3[1m]"), Some(&obs("glm-5.3"))),
        "match"
    );
    assert_eq!(
        model_substitution(Some("glm-5.3-flash[1m]"), Some(&obs("glm-5.3-flash"))),
        "match"
    );
    assert_eq!(
        model_substitution(Some("glm-5.3[1m]"), Some(&obs("glm-5.3-flash"))),
        "substituted"
    );
    // Family change reads the same in either direction.
    assert_eq!(
        model_substitution(Some("glm-5.3-flash"), Some(&obs("glm-5.3"))),
        "substituted"
    );
    // Missing / unreadable sides are UNKNOWN, never a match.
    assert_eq!(model_substitution(None, Some(&obs("glm-5.3"))), "unknown");
    assert_eq!(
        model_substitution(
            Some("glm-5.3[1m]"),
            Some(&serde_json::json!({"kind": "no-transcript"}))
        ),
        "unknown"
    );
    assert_eq!(model_substitution(Some("glm-5.3[1m]"), None), "unknown");
    assert_eq!(
        model_substitution(Some(""), Some(&obs("glm-5.3"))),
        "unknown"
    );
    assert_eq!(
        model_substitution(
            Some("glm-5.3[1m]"),
            Some(&serde_json::json!({"kind": "observed", "model": null}))
        ),
        "unknown"
    );
    // A bare observed string (the direct-call shape) still compares.
    assert_eq!(
        model_substitution(Some("glm-5.3[1m]"), Some(&serde_json::json!("glm-5.3"))),
        "match"
    );
    assert_eq!(
        model_substitution(
            Some("glm-5.3[1m]"),
            Some(&serde_json::json!("glm-5.3-flash"))
        ),
        "substituted"
    );
}
