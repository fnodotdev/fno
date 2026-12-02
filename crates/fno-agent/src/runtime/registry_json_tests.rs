use super::*;

// The 20-byte Z stamp `rfc3339_like_to_secs` accepts, generated at test
// runtime: a hardcoded stamp ages past the 120-second window and the
// suite turns red on a clock, not on a defect.
fn z_stamp(age_secs: i64) -> String {
    (chrono::Utc::now() - chrono::Duration::seconds(age_secs))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

fn row(fields: Value) -> Value {
    let mut base = json!({
        "name": "w1", "harness": "codex", "status": "live",
        "role_level": null, "role_scope": null,
        "spawned_by_session": "parent-1", "origin": null,
    });
    let obj = base.as_object_mut().unwrap();
    for (k, v) in fields.as_object().unwrap() {
        obj.insert(k.clone(), v.clone());
    }
    base
}

#[test]
fn fresh_stamps_serve_the_stored_word_and_their_basis() {
    let out = registry_json_logic(&[row(json!({
        "harness_session_id": "s-1",
        "liveness": "dead", "liveness_measured_at": z_stamp(10),
    }))]);
    let a = &out["agents"][0];
    assert_eq!(a["liveness"], "dead", "a fresh measurement serves its word");
    assert_eq!(a["liveness_basis"], "fresh");
}

#[test]
fn stale_stamps_serve_unknown_and_say_so() {
    // The republished-word trap (served_liveness.rs): an old `alive`
    // must never read as current - and a null made a payload whose own
    // basis read `stale` count a full fleet as zero alive.
    let out = registry_json_logic(&[row(json!({
        "harness_session_id": "s-1",
        "liveness": "alive", "liveness_measured_at": z_stamp(121),
    }))]);
    let a = &out["agents"][0];
    assert_eq!(a["liveness"], "unknown");
    assert_eq!(a["liveness_basis"], "stale");
}

#[test]
fn the_projection_keeps_the_stored_keys_and_the_claude_session_rule() {
    let out = registry_json_logic(&[
        row(json!({ "harness": "claude", "short_id": "abc12345", "harness_session_id": "uuid-1" })),
        row(json!({ "harness": "claude", "harness_session_id": "uuid-2" })),
        row(json!({})),
    ]);
    let agents = out["agents"].as_array().unwrap();
    for a in agents {
        for key in [
            "name",
            "session_id",
            "harness_session_id",
            "status",
            "role_level",
            "role_scope",
            "cwd",
            "spawned_by_session",
            "origin",
            "liveness",
            "liveness_basis",
        ] {
            assert!(a.get(key).is_some(), "projection lost key {key}");
        }
    }
    assert_eq!(
        agents[0]["session_id"], "abc12345",
        "claude transport key wins"
    );
    assert_eq!(
        agents[1]["session_id"], "uuid-2",
        "pane row falls back to the canonical id"
    );
    assert_eq!(agents[2]["session_id"], Value::Null);
    assert_eq!(
        agents[2]["status"], "live",
        "absent status reads live, the dataclass default"
    );
}
