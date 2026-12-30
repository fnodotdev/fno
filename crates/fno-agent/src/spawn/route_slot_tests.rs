use super::*;

pub(super) fn payload(overrides: Value) -> Value {
    let mut base = json!({
        "rung_base": "agents.profiles.target",
        "lanes_raw": ["flash-x", "sonnet-x"],
        "declared_rows": {
            "flash-x": {"name": "flash-x", "harness": "claude", "model": "glm",
                        "band": "low", "account": "zai-main", "route": "zai/glm"},
            "sonnet-x": {"name": "sonnet-x", "harness": "claude", "model": "sonnet"},
        },
        "profile": {"on_exhausted": "refuse", "on_low": "prefer_healthy",
                    "on_unknown": "allow", "by_difficulty": {}},
        "node": null,
        "capacity": {"claude": {"state": "ok", "window": "w",
                                "accounts": {"zai-main": "ok"},
                                "evidence": {}, "resets": {}}},
        "vendor_counts": {}, "vendor_caps": {}, "vendor_count_errors": {},
        "thread_seatable": {}, "substrate": null, "permission_mode": null,
        "constrain_harness": null,
        "explicit_lane": false, "gate_bypassed": false,
    });
    if let (Some(base_obj), Some(ovr)) = (base.as_object_mut(), overrides.as_object()) {
        for (k, v) in ovr {
            base_obj.insert(k.clone(), v.clone());
        }
    }
    base
}

pub(super) fn chain_of(out: &Value) -> Vec<String> {
    out["chain"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect()
}

fn capture_file(dir: &std::path::Path, payload: &Value) -> (i32, String, String) {
    let path = dir.join("payload.json");
    std::fs::write(&path, serde_json::to_string(payload).unwrap()).unwrap();
    run_route_slot_capture(&[path.display().to_string()])
}

fn journal_rows(journal: &std::path::Path) -> Vec<Value> {
    crate::events::committed_journal_text(journal)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("committed row parses"))
        .collect()
}

/// Pins `FNO_CONFIG` to an empty file and restores the prior value on
/// drop. A worktree under `~/.fno` walks into the operator's real config
/// otherwise, and the walk then reads its lanes instead of the fixture's.
struct ConfigPin(Option<std::ffi::OsString>);

impl ConfigPin {
    fn empty(dir: &std::path::Path) -> Self {
        std::fs::write(dir.join("config.toml"), "").unwrap();
        let prior = std::env::var_os("FNO_CONFIG");
        std::env::set_var("FNO_CONFIG", dir.join("config.toml"));
        ConfigPin(prior)
    }
}

impl Drop for ConfigPin {
    fn drop(&mut self) {
        match &self.0 {
            Some(v) => std::env::set_var("FNO_CONFIG", v),
            None => std::env::remove_var("FNO_CONFIG"),
        }
    }
}

/// Pins `FNO_EVENTS_PATH` for one test and restores the prior value on
/// drop; the claims lock serializes env access across the suite.
struct EventsPin(Option<std::ffi::OsString>);

impl EventsPin {
    fn at(p: &std::path::Path) -> Self {
        let prior = std::env::var_os("FNO_EVENTS_PATH");
        std::env::set_var("FNO_EVENTS_PATH", p);
        Self(prior)
    }
}

impl Drop for EventsPin {
    fn drop(&mut self) {
        match &self.0 {
            Some(v) => std::env::set_var("FNO_EVENTS_PATH", v),
            None => std::env::remove_var("FNO_EVENTS_PATH"),
        }
    }
}

fn exhausted_capacity() -> Value {
    json!({
        "capacity": {"claude": {"state": "exhausted", "window": "lock",
                                "accounts": {"zai-main": "exhausted"},
                                "sources": {"zai-main": "lock"},
                                "observed_at": {"zai-main": now_epoch() - 47.0 * 60.0},
                                "evidence": {}, "resets": {}}},
    })
}

/// A lane held by its provider cap and a lane held on account identity are not
/// exhausted, and a usage refresh frees neither: the refusal names each lane
/// with its own reason instead.
#[test]
fn a_refusal_with_no_spent_quota_names_each_lane_and_its_reason() {
    let out = resolve_slot_payload(&payload(json!({
        "declared_rows": {
            "flash-x": {"name": "flash-x", "harness": "claude", "model": "glm",
                        "band": "low", "route": "zai/glm"},
            "sonnet-x": {"name": "sonnet-x", "harness": "claude", "model": "sonnet",
                         "account": "work"},
        },
        "profile": {"on_exhausted": "refuse", "on_unknown": "skip"},
        "vendor_counts": {"zai": 2}, "vendor_caps": {"zai": 2},
    })));
    let refusal = out.get("refusal_terminal").expect("a refusal terminal");
    assert_eq!(
        refusal.get("class").and_then(Value::as_str),
        Some("exhausted-refuse")
    );
    let text = refusal.get("text").and_then(Value::as_str).unwrap_or("");
    assert!(text.starts_with("no configured lane can launch"), "{text}");
    assert!(
        text.contains("\n  flash-x: provider zai at 2 of 2"),
        "{text}"
    );
    assert!(
        text.contains("\n  sonnet-x: account_identity_unknown (on_unknown=skip)"),
        "{text}"
    );
    assert!(!text.contains("exhausted"), "{text}");
    assert!(!text.contains("--refresh"), "{text}");
}

/// The node's acceptance, pinned at the walk: under the unknown-identity
/// input (no slot stamp behind it) the codex lane seats on a fresh reading
/// instead of skipping with account_identity_unknown.
#[test]
fn an_unstamped_single_account_codex_lane_seats_on_a_fresh_reading() {
    let out = resolve_slot_payload(&payload(json!({
        "rung_base": "agents.profiles.target",
        "lanes_raw": ["codex-x"],
        "declared_rows": {
            "codex-x": {"name": "codex-x", "harness": "codex", "model": "gpt-6-luna",
                        "band": "low", "account": "codex-main"},
        },
        "profile": {"on_exhausted": "refuse", "on_unknown": "skip"},
        "capacity": {"codex": {"state": "ok", "window": "identity:codex-main",
                               "accounts": {"codex-main": "ok"},
                               "sources": {"codex-main": "session-events"},
                               "observed_at": {}, "evidence": {"codex-main": "proven"},
                               "resets": {}}},
        "vendor_counts": {}, "vendor_caps": {},
    })));
    assert!(out.get("refusal_terminal").is_none(), "{out}");
    assert_eq!(out.pointer("/status").and_then(Value::as_str), Some("pick"));
    assert_eq!(
        out.pointer("/candidate/lane").and_then(Value::as_str),
        Some("codex-x")
    );
    assert_eq!(
        out.pointer("/candidate/harness").and_then(Value::as_str),
        Some("codex")
    );
    assert_eq!(
        out.pointer("/candidate/model").and_then(Value::as_str),
        Some("gpt-6-luna")
    );
    assert_eq!(
        out.pointer("/candidate/lane_fields/account")
            .and_then(Value::as_str),
        Some("codex-main")
    );
    assert!(
        chain_of(&out).iter().any(|l| {
            l.contains("agents.profiles.target.lanes[0] codex-x capacity=ok window=session-events")
        }),
        "{out}"
    );
}

#[test]
fn a_refused_spawn_leaves_one_routing_refusal_row() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let _config = ConfigPin::empty(dir.path());
    let journal = dir.path().join("events.jsonl");
    let _pin = EventsPin::at(&journal);

    let (code, _, _) = capture_file(dir.path(), &payload(exhausted_capacity()));
    assert_eq!(
        code, 0,
        "the command still exits 0; the transport owns the refusal exit"
    );

    let rows = journal_rows(&journal);
    assert_eq!(rows.len(), 1, "exactly one row per refusal: {rows:?}");
    let row = &rows[0];
    assert_eq!(row["type"], "spawn_gate_refused");
    assert_eq!(row["data"]["gate"], "routing");
    assert_eq!(row["data"]["reason"], "exhausted-refuse");
    assert_eq!(row["data"]["verb"], "target");
    assert_eq!(row["data"]["exit_code"], 2);
    let detail = row["data"]["detail"].as_str().unwrap_or("");
    assert!(
        detail.contains("every configured lane is exhausted"),
        "detail: {detail}"
    );
    let lanes = row["data"]["lanes"].as_array().expect("lanes array");
    assert_eq!(lanes.len(), 2, "one entry per slot-skip line: {lanes:?}");
    assert!(
        lanes.iter().all(|l| l["reason"]
            .as_str()
            .unwrap_or("")
            .contains("capacity=exhausted")),
        "lanes: {lanes:?}"
    );
}

#[test]
fn the_lanes_line_names_the_file_that_supplied_the_lane_list() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("config.toml");
    std::fs::write(&config, "[agents.profiles.target]\nlanes = [\"flash-x\"]\n").unwrap();
    let prior = std::env::var_os("FNO_CONFIG");
    std::env::set_var("FNO_CONFIG", &config);
    let out = resolve_slot_payload(&payload(json!({})));
    match &prior {
        Some(v) => std::env::set_var("FNO_CONFIG", v),
        None => std::env::remove_var("FNO_CONFIG"),
    }
    let line = chain_of(&out)
        .into_iter()
        .find(|l| l.contains("lanes walked in declared order"))
        .expect("the lanes-walked chain line");
    assert!(
        line.ends_with(&format!("(lanes from {})", config.display())),
        "line: {line}"
    );
}

#[test]
fn a_config_carrying_no_lanes_leaves_the_lanes_line_bare() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let _config = ConfigPin::empty(dir.path());
    let out = resolve_slot_payload(&payload(json!({})));
    let line = chain_of(&out)
        .into_iter()
        .find(|l| l.contains("lanes walked in declared order"))
        .expect("the lanes-walked chain line");
    assert!(
        !line.contains("(lanes from"),
        "no attribution when no layer declares lanes: {line}"
    );
}

#[test]
fn grid_rows() {
    let out = resolve_slot_payload(&payload(json!({
        "lanes_raw": [], "node": {"difficulty": "high", "priority": "p2"},
        "model_occupied": false,
        "inventory": {"declared": true, "objective": "cheapest-that-clears",
                      "prefer_harness": "", "rows": [
            {"name": "flash", "harness": "claude", "model": "glm", "band": "low"},
            {"name": "sonnet", "harness": "claude", "model": "sonnet", "band": "high"},
        ]},
    })));
    assert_eq!(out["status"], "pick");
    assert_eq!(out["candidate"]["model"], "sonnet");
    let chain = chain_of(&out);
    assert_eq!(chain[1], "grid difficulty(high) priority(p2)");
    assert!(chain
        .iter()
        .any(|l| l == "grid candidate claude/sonnet capacity=ok window=w"));

    // AC2-HP: a routed row's candidate carries route and account, the
    // fields the lane leg always emitted and the grid leg dropped.
    let out = resolve_slot_payload(&payload(json!({
        "lanes_raw": [], "node": {"difficulty": "high", "priority": "p2"},
        "inventory": {"declared": true, "objective": "cheapest-that-clears",
                      "rows": [
            {"name": "flash", "harness": "claude", "model": "glm", "band": "high",
             "route": "zai/glm-5.3-flash[1m]", "account": "zai-main"},
            {"name": "bare", "harness": "claude", "model": "sonnet", "band": "low"},
        ]},
    })));
    assert_eq!(out["status"], "pick");
    assert_eq!(out["candidate"]["harness"], "claude");
    assert_eq!(out["candidate"]["model"], "glm");
    assert_eq!(out["candidate"]["route"], "zai/glm-5.3-flash[1m]");
    assert_eq!(out["candidate"]["account"], "zai-main");
    // AC2/AC4-EDGE: a routeless winner emits neither key, byte-identical
    // to the pre-port shape for every anthropic row. Difficulty-less p3
    // keeps the cheap band.
    let out = resolve_slot_payload(&payload(json!({
        "lanes_raw": [], "node": {"priority": "p3"},
        "inventory": {"declared": true, "objective": "cheapest-that-clears",
                      "rows": [
            {"name": "flash", "harness": "claude", "model": "glm", "band": "high",
             "route": "zai/glm-5.3-flash[1m]", "account": "zai-main"},
            {"name": "bare", "harness": "claude", "model": "sonnet", "band": "low"},
        ]},
    })));
    assert_eq!(out["candidate"]["model"], "sonnet");
    assert!(out["candidate"].get("route").is_none());
    assert!(out["candidate"].get("account").is_none());

    // A medium node with a routed and a bare row in the same band takes
    // the routed one, whatever the names sort to.
    let out = resolve_slot_payload(&payload(json!({
        "lanes_raw": [], "node": {"difficulty": "medium", "priority": "p2"},
        "inventory": {"declared": true, "objective": "cheapest-that-clears",
                      "rows": [
            {"name": "claude-sonnet", "harness": "claude", "model": "sonnet", "band": "medium"},
            {"name": "zai-flash", "harness": "claude", "model": "glm", "band": "medium",
             "route": "zai/glm-5.3-flash[1m]"},
        ]},
    })));
    assert_eq!(out["candidate"]["route"], "zai/glm-5.3-flash[1m]");

    let out = resolve_slot_payload(&payload(json!({
        "lanes_raw": [], "node": {"difficulty": "high", "priority": "p2"},
        "inventory": {"declared": false, "rows": []},
    })));
    assert!(chain_of(&out).contains(&"grid=no-inventory-declared".to_string()));
    let out = resolve_slot_payload(&payload(json!({
        "lanes_raw": [],
        "node": {"difficulty": "high", "priority": "p9"},
        "inventory": {"declared": true, "rows": [
            {"name": "r", "harness": "claude", "model": "m", "band": "high"}]},
    })));
    assert!(chain_of(&out).contains(&"grid=invalid-input".to_string()));

    let out = resolve_slot_payload(&payload(json!({
        "lanes_raw": [], "node": {"priority": "p3"},
        "inventory": {"declared": true, "objective": "cheapest-that-clears",
                      "rows": [
            {"name": "unb", "harness": "claude", "model": "m-unb"},
            {"name": "lowrow", "harness": "claude", "model": "m-low", "band": "low"},
        ]},
    })));
    assert_eq!(out["candidate"]["model"], "m-low");
    // The unbanded row was walked first in declared order and skipped on
    // the band, so its receipt never prints; the picked low row prints.
    let chain = chain_of(&out);
    assert!(chain
        .iter()
        .any(|l| l.contains("grid candidate claude/lowrow capacity=ok window=w")));

    // An explicit difficulty is the band floor: high + p3 bills the high
    // band (the 2026-11-24 spawn-door defect dispatched such a node to
    // the cheap lane), and medium + p3 holds its own rung. p0 still
    // raises, and a difficulty-less p3 lands low (the fixture above).
    let out = resolve_slot_payload(&payload(json!({
        "lanes_raw": [], "node": {"difficulty": "high", "priority": "p3"},
        "inventory": {"declared": true, "objective": "cheapest-that-clears",
                      "rows": [
            {"name": "flash", "harness": "claude", "model": "glm", "band": "high",
             "route": "zai/glm-5.3-flash[1m]", "account": "zai-main"},
            {"name": "bare", "harness": "claude", "model": "sonnet", "band": "low"},
        ]},
    })));
    assert_eq!(
        out.pointer("/candidate/model").and_then(Value::as_str),
        Some("glm")
    );
    let out = resolve_slot_payload(&payload(json!({
        "lanes_raw": [], "node": {"difficulty": "medium", "priority": "p3"},
        "inventory": {"declared": true, "objective": "cheapest-that-clears",
                      "rows": [
            {"name": "mid", "harness": "claude", "model": "m-mid", "band": "medium"},
            {"name": "lowrow", "harness": "claude", "model": "m-low", "band": "low"},
        ]},
    })));
    assert_eq!(
        out.pointer("/candidate/model").and_then(Value::as_str),
        Some("m-mid")
    );
    let out = resolve_slot_payload(&payload(json!({
        "lanes_raw": [], "node": {"difficulty": "low", "priority": "p0"},
        "inventory": {"declared": true, "objective": "cheapest-that-clears",
                      "rows": [
            {"name": "lowrow", "harness": "claude", "model": "m-low", "band": "low"},
            {"name": "top", "harness": "claude", "model": "m-top", "band": "high"},
        ]},
    })));
    assert_eq!(
        out.pointer("/candidate/model").and_then(Value::as_str),
        Some("m-top")
    );

    let out = resolve_slot_payload(&payload(json!({
        "lanes_raw": [], "node": {"difficulty": "low", "priority": "p2"},
        "capacity": {"claude": {"state": "exhausted", "window": "lock",
                                "accounts": {}, "evidence": {}, "resets": {}}},
        "inventory": {"declared": true, "rows": [
            {"name": "r", "harness": "claude", "model": "m", "band": "low"}]},
    })));
    assert_eq!(out["status"], "none");
    assert_eq!(
        chain_of(&out).last().unwrap(),
        "grid=no-available-candidate"
    );
}

// --- the capacity verdict carries its age ------------------------------ //

pub(super) fn now_epoch() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

#[test]
fn lane_config_rows() {
    let out = resolve_slot_payload(&payload(json!({})));
    assert_eq!(out["status"], "pick");
    assert_eq!(out["candidate"]["model"], "glm");
    assert!(chain_of(&out)
        .iter()
        .any(|l| l == "slot agents.profiles.target.lanes[0] flash-x capacity=ok window=w"));

    // A named routing row's args ride the lane, the way an inline table's
    // do (the advisor carriage).
    let out = resolve_slot_payload(&payload(json!({
        "declared_rows": {
            "opus-x": {"name": "opus-x", "harness": "claude", "model": "opus-5",
                        "band": "high", "operator_view": "claude-native",
                        "args": ["--advisor", "claude-opus-5-5"]},
        },
        "lanes_raw": ["opus-x"],
    })));
    assert_eq!(out["status"], "pick");
    assert_eq!(
        out["candidate"]["lane_fields"]["args"],
        json!(["--advisor", "claude-opus-5-5"])
    );

    // A named row whose args are not a string list faults the walk with
    // the message the inline-table fold raises.
    let out = resolve_slot_payload(&payload(json!({
        "declared_rows": {
            "bad-x": {"name": "bad-x", "harness": "claude", "model": "m",
                       "args": "opus"},
        },
        "lanes_raw": ["bad-x"],
    })));
    assert_eq!(out["status"], "none");
    assert!(chain_of(&out)
        .iter()
        .any(|l| l.contains(".args must be a non-empty list of strings")));

    // The same malformed row left unreferenced faults no walk: the
    // validation reaches only the rows a profile's lanes name.
    let out = resolve_slot_payload(&payload(json!({
        "declared_rows": {
            "bad-x": {"name": "bad-x", "harness": "claude", "model": "m",
                       "args": "opus"},
            "flash-x": {"name": "flash-x", "harness": "claude", "model": "glm",
                         "band": "low", "account": "zai-main", "route": "zai/glm"},
        },
        "lanes_raw": ["flash-x"],
    })));
    assert_eq!(out["status"], "pick");

    let out = resolve_slot_payload(&payload(json!({
        "profile": {"on_exhausted": "refuse", "on_low": "maybe",
                    "on_unknown": "allow", "by_difficulty": {}},
    })));
    assert_eq!(out["status"], "none");
    let chain = chain_of(&out);
    assert!(chain
        .last()
        .unwrap()
        .starts_with("slot=config agents.profiles.target.on_low"));
    assert!(chain.last().unwrap().contains("fno config unset"));

    let out = resolve_slot_payload(&payload(json!({
        "lanes_raw": [{"provider": "claude", "model": "m-2"}],
    })));
    assert_eq!(out["status"], "pick");
    let chain = chain_of(&out);
    assert!(chain
        .iter()
        .any(|l| l.starts_with("slot agents.profiles.target.lanes[0] ")));
    assert!(!chain.iter().any(|l| l.contains("lanes[0] agents.profiles")));

    let out = resolve_slot_payload(&payload(json!({
        "constrain_harness": "codex",
    })));
    assert_eq!(out["status"], "none");
    let chain = chain_of(&out);
    assert!(chain
        .iter()
        .any(|l| l.contains("is not the pinned \"codex\"")));

    let out = resolve_slot_payload(&payload(json!({
        "profile": {"on_exhausted": "refuse", "on_low": "prefer_healthy",
                    "on_unknown": "allow",
                    "by_difficulty": {"urgent": {"lanes": ["flash-x"]}}},
    })));
    assert_eq!(out["status"], "none");
    assert!(chain_of(&out)[0].contains("is not low|medium|high"));

    let out = resolve_slot_payload(&payload(json!({
        "profile": {"on_exhausted": "refuse", "on_low": "prefer_healthy",
                    "on_unknown": "allow",
                    "by_difficulty": {"high": {"lanes": [], "bogus": "x"}}},
    })));
    assert_eq!(out["status"], "none");
    assert!(chain_of(&out)[0].contains("has unknown field"));

    let out = resolve_slot_payload(&payload(json!({
        "lanes_raw": "flash-x",
    })));
    assert_eq!(out["status"], "none");
    assert!(chain_of(&out)[0].contains("must be a list"));

    let out = resolve_slot_payload(&payload(json!({
        "mode": "states",
        "lanes_raw": "flash-x",
    })));
    assert_eq!(out["status"], "states");
    assert!(chain_of(&out)[0].contains("must be a list"));
}

// -------------------------------------------------------------------
// The strict inventory policy leg
// -------------------------------------------------------------------

fn strict_payload(overrides: Value) -> Value {
    let mut base = payload(json!({
        "policy": {"enforce_inventory": true, "operator_access": "unknown"},
        "work_command": "target",
        "node": {"difficulty": "high", "priority": "p1", "plan_path": ""},
        "slot_by_command": {
            "blueprint": {
                "rung_base": "agents.profiles.blueprint",
                "profile": {"on_exhausted": "refuse", "on_low": "prefer_healthy", "on_unknown": "allow"},
                "lanes_raw": ["opus-x"],
            },
            "target": {
                "rung_base": "agents.profiles.target",
                "profile": {"on_exhausted": "refuse", "on_low": "prefer_healthy", "on_unknown": "allow"},
                "lanes_raw": ["flash-x"],
            },
        },
    }));
    if let (Some(base_obj), Some(ovr)) = (base.as_object_mut(), overrides.as_object()) {
        for (k, v) in ovr {
            base_obj.insert(k.clone(), v.clone());
        }
    }
    base
}

#[test]
fn strict_pin_rows() {
    // the derived command is the phase authority; a planless target
    // no longer rewrites to the blueprint slot - the walk reads the target
    // slot's own lane and picks it.
    let out = resolve_slot_payload(&strict_payload(json!({
        "slot_by_command": {
            "blueprint": {
                "rung_base": "agents.profiles.blueprint",
                "profile": {"on_exhausted": "refuse", "on_low": "prefer_healthy", "on_unknown": "allow"},
                "lanes_raw": ["sol-x"],
            },
            "target": {
                "rung_base": "agents.profiles.target",
                "profile": {"on_exhausted": "refuse", "on_low": "prefer_healthy", "on_unknown": "allow"},
                "lanes_raw": ["opus-x"],
            },
        },
        "declared_rows": {
            "opus-x": {"name": "opus-x", "harness": "claude", "model": "claude-opus-5",
                       "operator_view": "claude-native"},
            "sol-x": {"name": "sol-x", "harness": "codex", "model": "gpt-strong",
                      "operator_view": "codex-native"},
        },
        "capacity": {"claude": {"state": "ok", "window": "w",
                                "accounts": {}, "evidence": {}, "resets": {}}},
    })));
    assert_eq!(out["status"], "pick");
    assert_eq!(out["candidate"]["model"], "claude-opus-5");
    assert_eq!(out["candidate"]["policy"]["work_kind"], "target");
    assert_eq!(out["candidate"]["policy"]["operator_access"], "unknown");
    assert!(!chain_of(&out)
        .iter()
        .any(|l| l.contains("blueprint eligibility")));

    // Acceptance specimen: a lawful planless low target used to refuse
    // twice - rewritten to the blueprint slot, then refused because the
    // blueprint lanes carried no zai route. The derived command is the slot
    // command now, so the zai lane on the TARGET slot is simply picked.
    let out = resolve_slot_payload(&strict_payload(json!({
        "policy": {"enforce_inventory": true, "operator_access": "local"},
        "node": {"difficulty": "low", "priority": "p1", "plan_path": ""},
        "slot_by_command": {
            "blueprint": {
                "rung_base": "agents.profiles.blueprint",
                "profile": {"on_exhausted": "refuse", "on_low": "prefer_healthy", "on_unknown": "allow"},
                "lanes_raw": ["opus-x"],
            },
            "target": {
                "rung_base": "agents.profiles.target",
                "profile": {"on_exhausted": "refuse", "on_low": "prefer_healthy", "on_unknown": "allow"},
                "lanes_raw": ["flash-x"],
            },
        },
        "declared_rows": {
            "opus-x": {"name": "opus-x", "harness": "claude", "model": "claude-opus-5",
                       "operator_view": "claude-native"},
            "flash-x": {"name": "flash-x", "harness": "claude", "model": "glm",
                        "route": "zai/glm-5.3-flash[1m]", "account": "zai-main"},
        },
        "capacity": {"claude": {"state": "ok", "window": "w",
                                "accounts": {"zai-main": "ok"}, "evidence": {}, "resets": {}}},
    })));
    assert_eq!(out["status"], "pick");
    assert_eq!(out["candidate"]["model"], "glm");
    assert_eq!(out["candidate"]["policy"]["work_kind"], "target");
    let chain = chain_of(&out);
    assert!(!chain.iter().any(|l| l.contains("blueprint eligibility")));
    assert!(!chain.iter().any(|l| l.contains("blueprint lanes")));

    // A typed --model is an operator pin: under strict routing it
    // outranks lane membership entirely, even when no declared lane
    // names it. This used to be a named refusal; the law (d-dd8e2743)
    // says a typed flag is the operator's own statement of intent, and
    // strict exists to bound the MACHINE's autonomous choice, not this.
    let out = resolve_slot_payload(&strict_payload(json!({
        "work_command": "blueprint",
        "declared_rows": {
            "opus-x": {"name": "opus-x", "harness": "claude", "model": "claude-opus-5",
                       "operator_view": "claude-native"},
        },
        "explicit_model_value": "glm",
    })));
    assert_eq!(out["status"], "none");
    assert_eq!(out["verdict"], "unarmed");
    assert!(out["refusal"].is_null());
    assert!(chain_of(&out)
        .iter()
        .any(|l| l.contains("slot=operator-pin-override")));

    // The row IS the model's own declaration, so the pin takes
    // the row's harness instead of a config-scalar default.
    let out = resolve_slot_payload(&strict_payload(json!({
        "work_command": "blueprint",
        "declared_rows": {
            "codex-astra": {"name": "codex-astra", "harness": "codex",
                            "model": "gpt-6-astra"},
        },
        "explicit_model_value": "gpt-6-astra",
    })));
    assert_eq!(out["status"], "pick");
    assert_eq!(out["candidate"]["harness"], "codex");
    assert_eq!(out["candidate"]["model"], "gpt-6-astra");
    assert_eq!(out["candidate"]["pin_row"], "codex-astra");
    assert!(chain_of(&out)
        .iter()
        .any(|l| l.contains("slot=operator-pin-override row=codex-astra harness=codex")));

    let out = resolve_slot_payload(&strict_payload(json!({
        "work_command": "blueprint",
        "declared_rows": {
            "zai-flash": {"name": "zai-flash", "harness": "claude",
                          "model": "glm-5.3-flash[1m]",
                          "route": "zai/glm-5.3-flash[1m]", "account": "zai",
                          "effort": "high"},
        },
        "capacity": {"claude": {"state": "ok", "window": "w", "accounts": {"zai": "ok"},
                                "evidence": {}, "resets": {}}},
        "effort_ok": {"claude": {"high": true}},
        "explicit_model_value": "glm-5.3-flash[1m]",
    })));
    assert_eq!(out["status"], "pick");
    assert_eq!(out["candidate"]["harness"], "claude");
    assert_eq!(out["candidate"]["route"], "zai/glm-5.3-flash[1m]");
    assert_eq!(out["candidate"]["account"], "zai");
    assert_eq!(out["candidate"]["effort"], "high");

    // AC6: two rows declare the same model under different harnesses;
    // the slot refuses instead of guessing. The text names both rows
    // and both -H values.
    let out = resolve_slot_payload(&strict_payload(json!({
        "work_command": "blueprint",
        "declared_rows": {
            "row-a": {"name": "row-a", "harness": "claude", "model": "m"},
            "row-b": {"name": "row-b", "harness": "codex", "model": "m"},
        },
        "explicit_model_value": "m",
    })));
    assert_eq!(out["status"], "none");
    assert_eq!(out["refusal"], "pin-model-ambiguous-harness");
    let chain = chain_of(&out);
    assert!(chain
        .iter()
        .any(|l| l.contains("rows row-a (harness claude) and row-b (harness codex)")));
    assert!(chain
        .iter()
        .any(|l| l.contains("pass -H claude or -H codex")));

    // AC10: a typed -P keeps the plain pin override - no row lookup,
    // no candidate. A typed -H (explicit_lane) with a model pin: same.
    let rows = r#"{"zai-flash": {"name": "zai-flash", "harness": "claude", "model": "glm"}}"#;
    let row_val: serde_json::Value = serde_json::from_str(rows).unwrap();
    let mut p1 = strict_payload(json!({
        "work_command": "blueprint",
    }));
    p1["declared_rows"] = row_val.clone();
    p1["explicit_vendor_value"] = json!("zai");
    p1["explicit_model_value"] = json!("glm");
    let out = resolve_slot_payload(&p1);
    assert_eq!(out["status"], "none");
    assert!(out["candidate"].is_null());
    let c1 = chain_of(&out);
    assert!(c1.iter().any(|l| l
        .contains("slot=operator-pin-override (a typed model/vendor/route outranks the lanes)")));
    assert!(!c1.iter().any(|l| l.contains("row=")));
    let mut p2 = strict_payload(json!({
        "work_command": "blueprint",
    }));
    p2["declared_rows"] = row_val;
    p2["explicit_lane"] = json!(true);
    p2["explicit_model_value"] = json!("glm");
    let out = resolve_slot_payload(&p2);
    let c2 = chain_of(&out);
    assert_eq!(out["status"], "none");
    assert!(c2.iter().any(|l| l.contains("outranks the lanes)")));
    assert!(!c2.iter().any(|l| l.contains("row=")));

    // The pin branch returns before the lane walk runs at all, so it
    // never borrows a lane's route or account - not even a lane the pin
    // happens to match. Two pins here: one that could have matched a
    // declared lane, one that names a vendor no lane declares. Both take
    // the same operator-pin-override exit with no candidate.
    let out = resolve_slot_payload(&strict_payload(json!({
        "policy": {"enforce_inventory": true, "operator_access": "local"},
        "node": {"difficulty": "medium", "priority": "p1", "plan_path": "/plans/p.md"},
        "declared_rows": {
            "opus-x": {"name": "opus-x", "harness": "claude", "model": "glm",
                       "operator_view": "claude-native"},
            "flash-x": {"name": "flash-x", "harness": "claude", "model": "glm",
                        "route": "zai/glm-5.3-flash[1m]", "account": "zai-main"},
        },
        "capacity": {"claude": {"state": "ok", "window": "w",
                                "accounts": {"zai-main": "ok"}, "evidence": {}, "resets": {}}},
        "explicit_model_value": "glm",
        "explicit_vendor_value": "zai",
    })));
    assert_eq!(out["status"], "none");
    assert!(out["candidate"].is_null());
    assert!(out["refusal"].is_null());
    assert!(chain_of(&out)
        .iter()
        .any(|l| l.contains("slot=operator-pin-override")));

    let out = resolve_slot_payload(&strict_payload(json!({
        "declared_rows": {
            "opus-x": {"name": "opus-x", "harness": "claude", "model": "claude-opus-5",
                       "operator_view": "claude-native"},
        },
        "explicit_vendor_value": "zai",
    })));
    assert_eq!(out["status"], "none");
    assert!(out["refusal"].is_null());
    assert!(chain_of(&out)
        .iter()
        .any(|l| l.contains("slot=operator-pin-override")));

    // A bare --route (no -m, no -P) is still an operator pin: the third
    // coordinate follows the same rule as model and vendor.
    let out = resolve_slot_payload(&strict_payload(json!({
        "declared_rows": {
            "opus-x": {"name": "opus-x", "harness": "claude", "model": "claude-opus-5",
                       "operator_view": "claude-native"},
        },
        "explicit_route_value": "zai/glm-5.3-flash[1m]",
    })));
    assert_eq!(out["status"], "none");
    assert!(out["candidate"].is_null());
    assert!(out["refusal"].is_null());
    assert!(chain_of(&out)
        .iter()
        .any(|l| l.contains("slot=operator-pin-override")));

    // Same pin under grid (non-strict) routing: unconditional, same as
    // model and vendor.
    let out = resolve_slot_payload(&payload(json!({
        "lanes_raw": ["opus-x"],
        "declared_rows": {
            "opus-x": {"name": "opus-x", "harness": "claude", "model": "claude-opus-5"},
        },
        "explicit_route_value": "zai/glm-5.3-flash[1m]",
    })));
    assert_eq!(out["status"], "none");
    assert!(chain_of(&out)
        .iter()
        .any(|l| l.contains("slot=operator-pin-override")));
}

#[test]
fn audit_names_each_missing_evidence_boundary() {
    let session = |extra: Value| {
        let mut s = json!({
            "session_id": "s1", "name": "w1", "harness": "claude",
            "model": "glm", "model_basis": "verified",
            "account": "zai-main",
            "receipt_fingerprint": "fp1",
            "view_records": [{
                "subject": "routing-view:s1", "lifecycle": "live",
                "decision": "{\"view\": \"claude-native\", \"fingerprint\": \"fp1\", \"session_id\": \"s1\"}",
            }],
        });
        if let (Some(obj), Some(e)) = (s.as_object_mut(), extra.as_object()) {
            for (k, v) in e {
                obj.insert(k.clone(), v.clone());
            }
        }
        s
    };
    let snap = |sessions: Value| {
        json!({
            "fingerprint": "fp1",
            "policy": {"enforce_inventory": true, "operator_access": "local"},
            "sessions": sessions,
        })
    };
    let boundaries = |report: &Value| -> Vec<String> {
        report["boundaries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["boundary"].as_str().unwrap().to_string())
            .collect()
    };

    let mut s = session(json!({}));
    s["account"] = json!("");
    let (report, code) = audit_verify(&snap(json!([s])));
    assert_eq!(code, 1);
    assert!(boundaries(&report).contains(&"missing-account-identity".to_string()));

    let mut s = session(json!({}));
    s["receipt_fingerprint"] = json!("old");
    let (report, code) = audit_verify(&snap(json!([s])));
    assert_eq!(code, 1);
    assert!(boundaries(&report).contains(&"stale-receipt".to_string()));

    let mut s = session(json!({}));
    s["model_basis"] = json!("requested");
    let (report, code) = audit_verify(&snap(json!([s])));
    assert_eq!(code, 1);
    assert!(boundaries(&report).contains(&"unobserved-requested-model".to_string()));

    let mut s = session(json!({}));
    s["view_records"] = json!([]);
    let (report, code) = audit_verify(&snap(json!([s])));
    assert_eq!(code, 1);
    assert!(boundaries(&report).contains(&"missing-operator-view".to_string()));

    let mut s = session(json!({}));
    s["view_records"][0]["decision"] =
        json!("{\"view\": \"claude-native\", \"fingerprint\": \"old\", \"session_id\": \"s1\"}");
    let (report, code) = audit_verify(&snap(json!([s])));
    assert_eq!(code, 1);
    assert!(boundaries(&report).contains(&"view-fingerprint-mismatch".to_string()));

    let mut s = session(json!({}));
    s["requested_model"] = json!("glm");
    s["model"] = json!("sonnet");
    let (report, code) = audit_verify(&snap(json!([s])));
    assert_eq!(code, 1);
    assert!(boundaries(&report).contains(&"misrouted-model".to_string()));

    let mut s = session(json!({}));
    s["harness"] = json!("codex");
    let (report, code) = audit_verify(&snap(json!([s])));
    assert_eq!(code, 1);
    assert!(boundaries(&report).contains(&"view-harness-mismatch".to_string()));
}

#[test]
fn audit_reads_a_snapshot_file_and_prints_the_marker() {
    let snapshot = concat!(
        r#"{"fingerprint": "fp1","#,
        r#" "policy": {"enforce_inventory": true, "operator_access": "local"},"#,
        r#" "sessions": [{"session_id": "s1", "name": "w1", "harness": "claude","#,
        r#" "model": "glm", "model_basis": "verified", "account": "zai-main","#,
        r#" "receipt_fingerprint": "fp1", "view_records": [{"subject": "routing-view:s1","#,
        r#" "lifecycle": "live", "decision": "{\"view\": \"claude-native\", \"fingerprint\": \"fp1\", \"session_id\": \"s1\"}"}]}]}"#,
    );
    let dir = std::env::temp_dir().join(format!("fno-audit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("snapshot.json");
    std::fs::write(&path, snapshot).unwrap();
    let args: Vec<String> = vec![
        "audit".into(),
        "--project".into(),
        "/tmp/proj".into(),
        "--node".into(),
        "x-test".into(),
        "--json".into(),
        "--snapshot".into(),
        path.to_string_lossy().into_owned(),
    ];
    let (code, stdout, stderr) = run_route_slot_capture(&args);
    assert_eq!(stderr, "");
    assert_eq!(code, 0);
    assert!(stdout.contains("ROUTING_POLICY_VERIFIED"));
    let report: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["verdict"], "ROUTING_POLICY_VERIFIED");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn loader_builds_sessions_from_the_machine_stores() {
    use crate::state::{Lineage, RegistryEntry};

    let dir = std::env::temp_dir().join(format!("fno-auditld-{}", std::process::id()));
    let agents_root = dir.join("agents");
    std::fs::create_dir_all(&agents_root).unwrap();
    let state_root = dir.clone();

    let fresh = chrono::Utc::now().to_rfc3339();
    let fresh2 = (chrono::Utc::now() + chrono::Duration::seconds(1)).to_rfc3339();
    let stale = (chrono::Utc::now() - chrono::Duration::hours(2)).to_rfc3339();
    let entry = |sid: &str, created: String, node_v: &str, name: &str| RegistryEntry {
        node: Some(node_v.to_string()),
        name: name.to_string(),
        harness: Some("claude".into()),
        cwd: "/tmp/proj".into(),
        project_root: "/tmp/proj".into(),
        created_at: created,
        model: Some("glm".into()),
        model_basis: Some("verified".into()),
        requested_model: Some("glm".into()),
        account_record_id: Some("zai-main".into()),
        harness_session_id: Some(sid.to_string()),
        fno_id: Some(sid.to_string()),
        ..RegistryEntry::new(Some(sid.to_string()), Lineage::captured((None, None, None)))
    };
    let registry = crate::state::Registry {
        entries: vec![
            entry("sid-1", fresh.clone(), "x-aaaa", "worker-1"),
            entry("sid-2", fresh2.clone(), "x-aaaa", "worker-2"),
            entry("sid-old", stale, "x-aaaa", "worker-1"),
        ],
        ..crate::state::Registry::default()
    };
    std::fs::write(
        &agents_root.join("registry.json"),
        serde_json::to_vec(&registry).unwrap(),
    )
    .unwrap();

    // One typed row through the store beside the journal address and one
    // flat legacy row imported from the raw file, so the audit window must
    // fold both shapes.
    let envelope = json!({
        "ts": fresh2,
        "type": "spawn_defaults_applied",
        "source": "agents",
        "data": {"name": "worker-2", "fingerprint": "fp2"},
    });
    crate::event_store::append_envelope(
        &state_root.join("events.jsonl"),
        &envelope.to_string(),
        None,
    )
    .expect("the spawn receipt store accepted the typed row");
    std::fs::write(
            state_root.join("events.jsonl"),
            format!(
                "{{\"kind\":\"spawn_defaults_applied\",\"name\":\"worker-1\",\"fingerprint\":\"fp1\",\"ts\":\"{fresh}\"}}\n"
            ),
        )
        .unwrap();
    crate::event_store::import_all(&state_root.join("events.jsonl")).expect("legacy import");
    // The store owns the decision index: seed the db
    // the audit reads, not a file.
    {
        let connection = crate::backlog::open(&state_root.join("graph.json")).unwrap();
        let view = format!(
            "{{\"view\": \"claude-native\", \"fingerprint\": \"fp1\", \"session_id\": \"sid-1\"}}"
        );
        for (kind, id, subject) in [
            ("operator_decision", "d-view1", "routing-view:sid-1"),
            ("operator_decision", "d-view2", "routing-view:sid-other"),
            ("operator_decision", "d-view3", "routing-view:sid-1"),
        ] {
            crate::backlog::decisions::record(
                    &connection,
                    &json!({
                        "type": kind,
                        "ts": fresh,
                        "data": {
                            "decision_id": id,
                            "subject": subject,
                            "decision": if id == "d-view1" { view.clone() } else { "older record".into() },
                            "supersedes": if id == "d-view3" { "d-view1" } else { "" },
                        },
                    }),
                )
                .unwrap();
        }
        crate::backlog::decisions::retract(
            &connection,
            &json!({
                "type": "decision_retracted",
                "ts": fresh,
                "data": {
                    "retraction_id": "r-view2",
                    "target_decision_id": "d-view2"
                },
            }),
        )
        .unwrap();
    }

    let facts = json!({
        "fingerprint": "fp1",
        "policy": {"enforce_inventory": true, "operator_access": "local"},
    });
    let snap = audit_load_snapshot(
        &facts,
        &state_root,
        &agents_root.join("registry.json"),
        "/tmp/proj",
        "x-aaaa",
        1800,
    )
    .unwrap();
    assert_eq!(snap["fingerprint"], "fp1");
    let sessions = snap["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2, "{sessions:?}");
    let prints: Vec<(&str, &str)> = sessions
        .iter()
        .map(|s| {
            (
                s["session_id"].as_str().unwrap_or(""),
                s["receipt_fingerprint"].as_str().unwrap_or(""),
            )
        })
        .collect();
    assert!(
        prints.contains(&("sid-1", "fp1")),
        "flat legacy row folds in: {prints:?}"
    );
    assert!(
        prints.contains(&("sid-2", "fp2")),
        "typed store row folds in: {prints:?}"
    );
    let sid1 = sessions
        .iter()
        .find(|s| s["session_id"] == "sid-1")
        .expect("sid-1 session");
    assert_eq!(sid1["account"], "zai-main");
    assert_eq!(sid1["view_records"].as_array().unwrap().len(), 1);
}

// --- computed capacity + the refresh gate --------------------------------

use crate::claims;

/// A hermetic config + runtime-state env: FNO_CONFIG pins the sole config
/// candidate (no canonical/global tier), FNO_RUNTIME_STATE_PATH pins the
/// state file. Drop clears both.
type Saved = Vec<(&'static str, Option<std::ffi::OsString>)>;

/// The per-process fake world the CLAIMS root pins to, for the whole
/// run. The pin is SET-FOREVER and the dir never deleted: restoring it
/// reopens live-$HOME claims reads, and a deleted dir starves later
/// readers of a readable-empty world. Both shipped CI failures before
/// this shape landed.
fn fake_root() -> &'static std::path::Path {
    static ROOT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    let root = ROOT.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("fno-fake-world-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        dir
    });
    root.as_path()
}

pub(super) struct CapacityEnv {
    _guard: std::sync::MutexGuard<'static, ()>,
    pub(super) dir: tempfile::TempDir,
    saved: Saved,
}

impl CapacityEnv {
    /// No FNO_BIN: the usage refresh answers from `RefreshStub`.
    pub(super) fn new(state_json: &str) -> Self {
        let guard = claims::test_env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // The claude fallback lane names the AMBIENT harness, so a
        // session marker an earlier test in this process leaked would
        // read as codex or gemini and decline the lane. Scrub the same
        // ambient identity set a spawned child scrubs; identity vars
        // are not state roots, so the snapshot restores them on drop.
        let mut saved: Saved = claims::AMBIENT_IDENTITY_NAMES
            .iter()
            .map(|n| (*n, std::env::var_os(n)))
            .collect();
        for name in claims::AMBIENT_IDENTITY_NAMES {
            std::env::remove_var(name);
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = dir.path().join("config.toml");
        std::fs::write(&cfg, format!("state_dir = '{}'\n", dir.path().display())).unwrap();
        let state = dir.path().join("state.json");
        std::fs::write(&state, state_json).unwrap();
        std::env::set_var("FNO_CONFIG", &cfg);
        std::env::set_var("FNO_RUNTIME_STATE_PATH", &state);
        // Pin the state world to the capacity tempdir for the window
        // (snapshot-restored on drop: a persisting empty state world
        // shadows the tests that pin their own), and the claims root
        // to the shared fake root SET-FOREVER (restoring it reopens
        // live-$HOME claims reads).
        saved.push(("FNO_STATE_DIR", std::env::var_os("FNO_STATE_DIR")));
        std::env::set_var("FNO_STATE_DIR", dir.path());
        saved.push(("FNO_AGENT_HOME", std::env::var_os("FNO_AGENT_HOME")));
        std::env::set_var("FNO_AGENT_HOME", dir.path().join("agents-home"));
        std::env::set_var("FNO_CLAIMS_ROOT", fake_root());
        std::env::remove_var("FNO_GLOBAL_SETTINGS_PATH");
        std::env::remove_var("FNO_BIN");
        // The claude fallback lane names its account, so the identity
        // check reads the slot stamp: makers is materialized, no taint.
        let providers = dir.path().join("providers");
        std::fs::create_dir_all(&providers).unwrap();
        std::fs::write(providers.join(".active-claude"), "makers").unwrap();
        Self {
            _guard: guard,
            dir,
            saved,
        }
    }
}

impl Drop for CapacityEnv {
    fn drop(&mut self) {
        std::env::remove_var("FNO_CONFIG");
        std::env::remove_var("FNO_RUNTIME_STATE_PATH");
        for (key, value) in self.saved.drain(..) {
            match value {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
    }
}

pub(super) fn slot_env_payload(overrides: Value) -> Value {
    let mut base = json!({
        "rung_base": "agents.profiles.target",
        "lanes_raw": ["codex-luna", "sonnet-x"],
        "declared_rows": {
            "codex-luna": {"name": "codex-luna", "harness": "codex",
                           "model": "gpt-5.6-luna", "band": "high",
                           "account": "codex", "route": "codex/gpt-5.6-luna"},
            "sonnet-x": {"name": "sonnet-x", "harness": "claude",
                         "model": "claude-sonnet-5", "account": "makers"},
        },
        "profile": {"on_exhausted": "refuse", "on_low": "prefer_healthy",
                    "on_unknown": "skip", "by_difficulty": {}},
        "node": null,
        "vendor_counts": {}, "vendor_caps": {}, "vendor_count_errors": {},
        "thread_seatable": {}, "substrate": null, "permission_mode": null,
        "constrain_harness": null,
        "explicit_lane": false, "gate_bypassed": false,
        "inventory": {"declared": false, "rows": [
            {"name": "codex-luna", "harness": "codex", "model": "gpt-5.6-luna",
             "account": "codex"},
            {"name": "sonnet-x", "harness": "claude", "model": "claude-sonnet-5",
             "account": "makers"},
        ]},
    });
    if let (Some(base_obj), Some(ovr)) = (base.as_object_mut(), overrides.as_object()) {
        for (k, v) in ovr {
            base_obj.insert(k.clone(), v.clone());
        }
    }
    base
}

pub(super) fn now_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

pub(super) fn fresh_codex_row() -> String {
    format!(
        r#"{{"codex": {{"source": "probe", "probed_at": {:.0}, "partial": false, "windows": [{{"label": "weekly", "used_pct": 70.0, "resets_at": null}}]}}}}"#,
        now_secs()
    )
}

/// Answer the usage refresh with `body`, writing `marker` when it runs.
pub(super) fn write_refresh_stub(
    body: &str,
    marker: &std::path::Path,
) -> crate::route_capacity::RefreshStub {
    let body = body.to_string();
    let marker = marker.to_path_buf();
    crate::route_capacity::RefreshStub::install(move || {
        std::fs::write(&marker, &body).ok()?;
        match serde_json::from_str::<Value>(&body) {
            Ok(Value::Object(m)) => Some(m),
            _ => None,
        }
    })
}

pub(super) fn makers_row() -> String {
    format!(
        r#"{{"probed_at": {:.0}, "partial": false, "windows": [{{"label": "daily", "used_pct": 10.0, "resets_at": null}}]}}"#,
        now_secs()
    )
}

pub(super) fn stale_codex_row() -> String {
    format!(
        r#"{{"probed_at": {:.0}, "partial": false, "windows": [{{"label": "weekly", "used_pct": 5.0, "resets_at": null}}]}}"#,
        now_secs() - 600.0
    )
}

/// State file: the claude fallback account fresh, codex stale or absent.
pub(super) fn state_json(codex_row: Option<&str>) -> String {
    match codex_row {
        Some(r) => format!(
            r#"{{"usage": {{"codex": {}, "makers": {}}}}}"#,
            r,
            makers_row()
        ),
        None => format!(r#"{{"usage": {{"makers": {}}}}}"#, makers_row()),
    }
}

/// AC5-HP: a stale codex reading is refreshed once and the fresh reading
/// decides the pick: lanes[0] codex-luna instead of the sonnet fallthrough.
#[test]
fn refresh_gate_probes_a_stale_lane_and_the_pick_uses_the_fresh_reading() {
    let env = CapacityEnv::new(&state_json(Some(&stale_codex_row())));
    let marker = env.dir.path().join("marker");
    let _stub = write_refresh_stub(&fresh_codex_row(), &marker);
    let out = resolve_slot_payload(&slot_env_payload(json!({
        "capacity_refresh": true,
    })));
    assert_eq!(out["status"], "pick", "chain: {:?}", out["chain"]);
    assert_eq!(out["candidate"]["lane"], "codex-luna");
    let chain = chain_of(&out);
    assert!(
        chain
            .iter()
            .any(|l| l.starts_with("slot refresh accounts usage (")),
        "chain: {chain:?}"
    );
    assert_eq!(out["candidate"]["evidence"]["window"], "window");
}

/// AC1/AC2: a route lane with no account is judged on its vendor's own
/// reading, never the claude slot account's. zai reads fresh while the proven
/// slot account is stale: the lane picks and nothing refreshes. When zai is
/// really exhausted the lane reads exhausted, and a vendor with no entry at
/// all reads unknown on window `absent` so the refresh arms.
#[test]
fn vendor_route_lane_reads_its_vendor_not_the_slot() {
    let zai_row = |used: f64| {
        format!(
            r#"{{"probed_at": {:.0}, "partial": false, "windows": [{{"label": "5h", "used_pct": {used}, "resets_at": null}}]}}"#,
            now_secs()
        )
    };
    let state = |zai: Option<String>| {
        let zai = zai.map(|z| format!(r#""zai": {z}, "#)).unwrap_or_default();
        format!(r#"{{"usage": {{{zai}"makers": {}}}}}"#, stale_codex_row())
    };
    let env = CapacityEnv::new(&state(Some(zai_row(16.0))));
    let cfg = env.dir.path().join("config.toml");
    std::fs::write(
        &cfg,
        format!(
            "state_dir = '{}'\n[[accounts.records]]\nid = \"zai\"\nharness = \"claude\"\n",
            env.dir.path().display()
        ),
    )
    .unwrap();
    let marker = env.dir.path().join("marker");
    let _stub = write_refresh_stub(&makers_row(), &marker);
    let flash = json!({"name": "zai-flash", "harness": "claude", "model": "glm",
                       "route": "zai/glm-5.3-flash[1m]"});
    let walk = || {
        resolve_slot_payload(&slot_env_payload(json!({
            "lanes_raw": ["zai-flash"],
            "declared_rows": {"zai-flash": flash},
            "inventory": {"declared": false, "rows": [
                {"name": "slot-makers", "harness": "claude", "model": "sonnet", "account": "makers"},
                flash,
            ]},
            "capacity_refresh": true,
        })))
    };

    let out = walk();
    assert_eq!(out["status"], "pick", "chain: {:?}", out["chain"]);
    assert_eq!(out.pointer("/candidate/lane"), Some(&json!("zai-flash")));
    assert!(!marker.exists(), "a fresh vendor reading refreshed anyway");

    // zai really exhausted: the lane reads exhausted, not the slot's unknown.
    std::fs::write(
        env.dir.path().join("state.json"),
        state(Some(zai_row(100.0))),
    )
    .unwrap();
    let out = walk();
    assert_eq!(
        out.pointer("/status"),
        Some(&json!("none")),
        "chain: {:?}",
        chain_of(&out)
    );
    assert!(
        chain_of(&out)
            .iter()
            .any(|l| l.contains("zai-flash capacity=exhausted")),
        "chain: {:?}",
        chain_of(&out)
    );
    assert!(!marker.exists(), "an exhausted vendor reading refreshed");

    // A vendor with no account record still reads its own probe reading.
    std::fs::write(
        &cfg,
        format!("state_dir = '{}'\n", env.dir.path().display()),
    )
    .unwrap();
    std::fs::write(
        env.dir.path().join("state.json"),
        state(Some(zai_row(16.0))),
    )
    .unwrap();
    let out = walk();
    assert_eq!(out["status"], "pick", "chain: {:?}", out["chain"]);
    assert!(!marker.exists(), "a record-less vendor reading was ignored");

    // The vendor reading rides every harness's detail: a zai route on codex
    // reads zai, and a bare-state-string detail keeps today's answer. A plain
    // claude lane with no account sees none of the vendor keys.
    let codex_flash = json!({"name": "flash-codex", "harness": "codex", "model": "glm",
                             "route": "zai/glm-5.3-flash[1m]"});
    let detail = json!({"state": "unknown", "window": "identity:codex",
                        "accounts": {"zai": "ok", "codex": "unknown"},
                        "sources": {"zai": "fresh"}, "resets": {"zai": 1.0}});
    let (got, win, _) = row_capacity(&codex_flash, Some(&detail));
    assert_eq!((got.as_str(), win.as_str()), ("ok", "fresh"));
    let bare = json!("ok");
    let (got, _, _) = row_capacity(&codex_flash, Some(&bare));
    assert_eq!(got, "ok", "a bare state string reads as it did before");
    let plain = json!({"name": "plain", "harness": "claude", "model": "sonnet"});
    let (slot_reset, zai_reset) = (now_secs() + 1000.0, now_secs() + 10.0);
    let exhausted_slot = json!({"state": "exhausted", "window": "identity:makers",
                                "accounts": {"makers": "exhausted", "zai": "ok"},
                                "resets": {"makers": slot_reset, "zai": zai_reset}});
    let out = resolve_slot_payload(&slot_env_payload(json!({
        "lanes_raw": ["plain"],
        "declared_rows": {"plain": plain},
        "profile": {"on_exhausted": "queue", "on_unknown": "skip"},
        "capacity": {"claude": exhausted_slot},
    })));
    let retry = format!("slot=exhausted queue retry_at={}", slot_reset as i64);
    assert!(
        chain_of(&out).contains(&retry),
        "a plain lane printed the vendor's reset: {:?}",
        chain_of(&out)
    );

    // No vendor reading at all: unknown on `absent`, and the refresh arms.
    std::fs::write(env.dir.path().join("state.json"), state(None)).unwrap();
    let out = walk();
    assert!(marker.exists(), "an absent vendor reading never refreshed");
    assert!(
        chain_of(&out).iter().any(|l| l.contains("zai-flash")
            && l.contains("capacity=unknown")
            && l.contains("source=absent")),
        "chain: {:?}",
        chain_of(&out)
    );
}

/// AC3: every walking lane unknown on a window that is neither stale nor
/// absent (the slot's `identity:<acct>`) still arms the one refresh.
#[test]
fn every_unknown_lane_arms_the_refresh_in_any_window() {
    let env = CapacityEnv::new(&format!(
        r#"{{"usage": {{"makers": {}}}}}"#,
        stale_codex_row()
    ));
    let marker = env.dir.path().join("marker");
    let fresh = format!(
        r#"{{"makers": {{"source": "probe", "probed_at": {:.0}, "partial": false, "windows": [{{"label": "daily", "used_pct": 10.0, "resets_at": null}}]}}}}"#,
        now_secs()
    );
    let _stub = write_refresh_stub(&fresh, &marker);
    let lane = |name: &str| json!({"name": name, "harness": "claude", "model": "claude-sonnet-5"});
    let inv_row = |name: &str| json!({"name": name, "harness": "claude", "model": "claude-sonnet-5", "account": "makers"});
    let out = resolve_slot_payload(&slot_env_payload(json!({
        "lanes_raw": ["sonnet-a", "sonnet-b"],
        "declared_rows": {"sonnet-a": lane("sonnet-a"), "sonnet-b": lane("sonnet-b")},
        "inventory": {"declared": false, "rows": [inv_row("sonnet-a"), inv_row("sonnet-b")]},
        "capacity_refresh": true,
    })));
    assert!(marker.exists(), "chain: {:?}", chain_of(&out));
    assert_eq!(out["status"], "pick", "chain: {:?}", out["chain"]);
    assert_eq!(out.pointer("/candidate/lane"), Some(&json!("sonnet-a")));
    assert!(
        chain_of(&out)
            .iter()
            .any(|l| l == "slot refresh accounts usage (2 lanes unknown)"),
        "chain: {:?}",
        chain_of(&out)
    );
}

/// AC7-HP: without capacity_refresh the refresh stub never runs; the
/// positive-control run with the flag proves the marker would be written.
#[test]
fn no_refresh_flag_means_no_probe() {
    let env = CapacityEnv::new(&state_json(Some(&stale_codex_row())));
    let marker = env.dir.path().join("marker");
    let _stub = write_refresh_stub(
        r#"{"codex": {"source": "probe", "probed_at": 0, "partial": false, "windows": []}}"#,
        &marker,
    );
    // Negative control: no capacity_refresh -> the stub never runs.
    let out = resolve_slot_payload(&slot_env_payload(json!({})));
    assert_eq!(out["status"], "pick", "the fresh claude fallback answers");
    assert_eq!(out["candidate"]["lane"], "sonnet-x");
    assert!(!marker.exists(), "the refresh ran without the flag");
    // Positive control: the same payload with the flag writes the marker.
    let out = resolve_slot_payload(&slot_env_payload(json!({
        "capacity_refresh": true,
    })));
    assert_eq!(out["status"], "pick");
    assert!(marker.exists(), "the stub never ran under the flag");
}

/// A full server is skipped with a notice and the walk takes the next lane; a
/// server whose load read failed keeps its lane and the notice names why.
#[test]
fn walk_skips_a_full_server_and_keeps_one_whose_load_is_unread() {
    let full = resolve_slot_payload(&payload(json!({
        "server_states": {"zai": {"state": "full", "waiting": 2.0}},
    })));
    assert_eq!(
        full.pointer("/status").and_then(Value::as_str),
        Some("pick")
    );
    assert_eq!(
        full.pointer("/candidate/lane").and_then(Value::as_str),
        Some("sonnet-x")
    );
    assert!(
        chain_of(&full)
            .iter()
            .any(|l| l.starts_with("slot skip") && l.contains("server zai is full")),
        "chain: {:?}",
        chain_of(&full)
    );

    let unread = resolve_slot_payload(&payload(json!({
        "server_states": {"zai": {"state": "load_unread", "reason": "metrics endpoint timed out after 1s"}},
    })));
    assert_eq!(
        unread.pointer("/candidate/lane").and_then(Value::as_str),
        Some("flash-x")
    );
    assert!(
        chain_of(&unread)
            .iter()
            .any(|l| l.contains("timed out after 1s") && l.contains("lane cap alone")),
        "chain: {:?}",
        chain_of(&unread)
    );
}
