use super::*;

// --- AC5-HP: the substrate table ------------------------------------- //

#[test]
fn compat_answers_both_fields() {
    let out = compat(
        &json!({"kind": "compat", "harness": "codex", "effort": "high", "substrate": "thread"}),
    );
    assert_eq!(
        out["effort"]["tokens"],
        json!(["-c", "model_reasoning_effort=high"])
    );
    assert_eq!(out["substrate"]["compatible"], json!(true));
    let refused = compat(&json!({"kind": "compat", "harness": "gemini", "effort": "high"}));
    assert_eq!(
        refused["effort"]["refusal"],
        json!("harness 'gemini' has no reasoning-effort surface; omit --effort")
    );
    let none = compat(&json!({"kind": "compat", "harness": "claude"}));
    assert!(none.get("effort").is_none());
    assert!(none.get("substrate").is_none());
}
