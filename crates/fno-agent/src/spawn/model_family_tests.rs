use super::*;
use serde_json::json;

// ---- integration: resolve_slot_payload (AC1-AC3) ----

fn slot_payload(overrides: Value) -> Value {
    let mut base = json!({
        "rung_base": "agents.profiles.target",
        "lanes_raw": ["codex-luna"],
        "declared_rows": {
            "codex-luna": {"name": "codex-luna", "harness": "codex", "model": "luna"},
        },
        "profile": {"on_exhausted": "refuse", "on_low": "prefer_healthy",
                    "on_unknown": "allow", "by_difficulty": {}},
        "node": null,
        "capacity": {"codex": {"state": "ok", "window": "w",
                               "accounts": {}, "evidence": {}, "resets": {}}},
        "vendor_counts": {}, "vendor_caps": {}, "vendor_count_errors": {},
        "thread_seatable": {}, "substrate": null, "permission_mode": null,
        "constrain_harness": null,
        "explicit_lane": false, "gate_bypassed": false,
        "codex_catalog": {
            "fetched_at": "2026-09-23T00:00:00Z",
            "slugs": ["gpt-5.6-luna", "gpt-6-luna"],
        },
    });
    if let (Some(base_obj), Some(ovr)) = (base.as_object_mut(), overrides.as_object()) {
        for (k, v) in ovr {
            base_obj.insert(k.clone(), v.clone());
        }
    }
    base
}

fn chain_of(out: &Value) -> Vec<String> {
    out["chain"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn slot_resolves_family_words_in_declared_rows_ac1() {
    let out = crate::route_slot::resolve_slot_payload(&slot_payload(json!({})));
    assert_eq!(out["status"], "pick", "{}", out);
    assert_eq!(out["candidate"]["model"], "gpt-6-luna");
    assert_eq!(out["candidate"]["lane_fields"]["model"], "gpt-6-luna");
    let chain = chain_of(&out);
    assert!(
        chain
            .iter()
            .any(|l| l.starts_with("slot family codex-luna luna -> gpt-6-luna")),
        "{chain:?}"
    );
    // The terminal chain entry is preserved, not displaced.
    assert_eq!(
        chain.last().unwrap(),
        "slot agents.profiles.target.lanes[0] codex-luna capacity=ok window=w"
    );
}

#[test]
fn slot_pin_claude_and_explicit_survive_ac2() {
    let payload = slot_payload(json!({
        "lanes_raw": ["pin-x", "word-x", "claude-x"],
        "declared_rows": {
            "pin-x": {"name": "pin-x", "harness": "codex", "model": "gpt-5.6-luna"},
            "word-x": {"name": "word-x", "harness": "codex", "model": "ghostfam"},
            "claude-x": {"name": "claude-x", "harness": "claude", "model": "opus"},
        },
        "capacity": {"codex": {"state": "ok", "window": "w",
                               "accounts": {}, "evidence": {}, "resets": {}},
                     "claude": {"state": "ok", "window": "w",
                                "accounts": {}, "evidence": {}, "resets": {}}},
    }));
    let resolved = resolve_payload(&payload).0;
    assert_eq!(resolved["declared_rows"]["pin-x"]["model"], "gpt-5.6-luna");
    assert_eq!(resolved["declared_rows"]["word-x"]["model"], "ghostfam");
    assert_eq!(resolved["declared_rows"]["claude-x"]["model"], "opus");
}

#[test]
fn slot_malformed_catalog_passes_through_with_one_line_ac3() {
    let payload = slot_payload(json!({
        "codex_catalog": "junk",
    }));
    let out = crate::route_slot::resolve_slot_payload(&payload);
    assert_eq!(out["status"], "pick", "{}", out);
    assert_eq!(out["candidate"]["model"], "luna");
    let unreadable = chain_of(&out)
        .iter()
        .filter(|l| l.contains("slot family catalog unreadable"))
        .count();
    assert_eq!(unreadable, 1);
}
