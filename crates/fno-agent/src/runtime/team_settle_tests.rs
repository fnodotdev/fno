use super::*;
use serde_json::json;
use std::collections::HashMap;

fn row(name: &str, scope: &str, status: &str) -> Value {
    json!({"name": name, "role_scope": scope, "status": status})
}

fn settle(payload: Value, projects: Result<HashMap<String, String>, String>) -> Value {
    resolve_with_projects(&payload, &projects).unwrap()
}

#[test]
fn plan_rows() {
    // resolve() writes the name store of whatever agents home the env
    // names; holding the env lock keeps a sibling's home out of reach.
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let caller = json!({"kind": "human"});
    let mut holder = row("lead-a", "epic-a", "busy");
    holder["harness_session_id"] = json!("sess-a");
    let out = resolve(&json!({
            "kind": "role-settle", "scope": "epic-a", "successor": "Taylor", "succession": true, "proposed_name": "Taylor",
            "caller": caller, "rows": [holder],
        }))
        .unwrap();
    assert_eq!(out["holders"], json!(["lead-a"]));
    assert_eq!(
        out["holder_ids"],
        json!([{
            "name": "lead-a", "harness_session_id": "sess-a",
        }])
    );
    assert_eq!(out["caller"], json!({"kind": "human"}));

    // Succession re-homes the org. A live child whose CURRENT
    // owner (the provenance owner) names a vacated holder's session
    // follows the team; a child already owned by another session stays
    // put; a provenance-less child (birth edge only) is never selected,
    // and a terminal row never moves.
    let out = resolve(&json!({
        "kind": "role-settle", "scope": "epic-a", "successor": "Taylor",
        "successor_identity": {"harness": "codex", "session_id": "sess-successor", "cwd": "/w"},
        "plan": {
            "caller": {"kind": "human"},
            "holder_ids": [{"name": "lead-a", "harness_session_id": "sess-a"}],
            "outcome": "succeeded", "vacate": ["lead-a"],
        },
        "rows": [
            {"name": "lead-a", "role_scope": "epic-a", "status": "busy",
             "harness_session_id": "sess-a"},
            {"name": "w5", "status": "busy",
             "spawned_by_session": "sess-a",
             "spawn_provenance": {"owner": {"kind": "session",
                                            "session_id": "sess-a"}}},
            {"name": "elsewhere", "status": "busy",
             "spawned_by_session": "sess-a",
             "spawn_provenance": {"owner": {"kind": "session",
                                            "session_id": "sess-other"}}},
            {"name": "legacy", "status": "busy",
             "spawned_by_session": "sess-a"},
            {"name": "corpse", "status": "exited",
             "spawned_by_session": "sess-a"}
        ],
    }))
    .unwrap();
    assert_eq!(out["outcome"], "succeeded");
    assert_eq!(out["vacate_rows"], json!([0]));
    assert_eq!(out["reown_rows"], json!([1]));
    assert_eq!(out["reown_owner"]["session_id"], "sess-successor");
    assert_eq!(out["reown_owner"]["kind"], "session");

    let out = resolve(&json!({
        "kind": "role-settle", "scope": "epic-a", "successor": "Taylor",
        "plan": {
            "caller": {"kind": "human"},
            "holder_ids": [{"name": "lead-a", "harness_session_id": "sess-a"}],
            "outcome": "succeeded", "vacate": ["lead-a"],
        },
        "rows": [{"name": "lead-a", "role_scope": "epic-a", "status": "busy",
                  "harness_session_id": "sess-b"}],
    }))
    .unwrap();
    assert_eq!(out["outcome"], "declined");
    assert_eq!(out["vacate_rows"], json!([]));

    let out = resolve(&json!({
        "kind": "role-settle", "scope": "epic-a", "successor": "Taylor",
        "plan": {
            "caller": {"kind": "human"},
            "holder_ids": [{"name": "lead-a", "harness_session_id": "sess-a"}],
            "outcome": "succeeded", "vacate": ["lead-a"],
        },
        "rows": [
            {"name": "other", "role_scope": null, "status": "busy"},
            {"name": "dead-lead", "role_scope": "epic-a", "status": "exited"},
        ],
    }))
    .unwrap();
    assert_eq!(out["clear_terminal_rows"], json!([1]));
    assert_eq!(out["outcome"], "granted");
    assert_eq!(out["vacate_rows"], json!([]));

    let out = resolve_with_projects(
        &json!({
            "kind": "role-settle", "scope": "epic-a", "successor": "Taylor",
            "plan": {
                "caller": {"kind": "human"}, "holder_ids": [],
                "outcome": "granted", "vacate": [],
            },
            "rows": [{"name": "lead-b", "role_scope": "epic-a,epic-b",
                      "status": "busy", "harness_session_id": "sess-b"}],
        }),
        &Ok(HashMap::new()),
    )
    .unwrap();
    assert_eq!(out["outcome"], "declined");
    assert_eq!(out["vacate_rows"], json!([]));

    let rows = json!([{
        "name": "lead-a", "role_scope": "epic-a", "status": "busy",
        "harness_session_id": "sess-a",
    }]);
    for (plan, key) in [
        (json!({"holder_ids": [], "outcome": "granted"}), "caller"),
        (
            json!({"caller": {"kind": "unknown"}, "holder_ids": [], "outcome": "granted"}),
            "caller",
        ),
        (
            json!({"caller": {"kind": "human"}, "outcome": "granted"}),
            "holder_ids",
        ),
        (
            json!({"caller": {"kind": "human"}, "holder_ids": "bad", "outcome": "granted"}),
            "holder_ids",
        ),
        (
            json!({"caller": {"kind": "human"}, "holder_ids": []}),
            "outcome",
        ),
        (
            json!({"caller": {"kind": "human"}, "holder_ids": [], "outcome": "unknown"}),
            "outcome",
        ),
        (
            json!({
                "caller": {"kind": "human"},
                "holder_ids": [{"name": "lead-a", "harness_session_id": "sess-a"}],
                "outcome": "succeeded",
            }),
            "vacate",
        ),
        (
            json!({"caller": {"kind": "human"}, "holder_ids": [],
                       "outcome": "granted", "vacate": "bad"}),
            "vacate",
        ),
        (
            json!({
                "caller": {"kind": "human"},
                "holder_ids": [{"name": "lead-a", "harness_session_id": "sess-a"}],
                "outcome": "succeeded", "vacate": [],
            }),
            "vacate",
        ),
    ] {
        let error = resolve(&json!({
            "kind": "role-settle", "scope": "epic-a", "successor": "Taylor", "rows": rows,
            "plan": plan,
        }))
        .unwrap_err();
        assert!(error.contains(key), "{error}");
    }
}

// -- take-over: a superior caller moves a contained sub-team --

/// The AC1 world: an L1 row over the `fno` project, a live L2 `alder`
/// over two fno epics, and the project map marking `fno` a project so
/// the rung half of the containment floor can pass.
fn take_over_rows() -> Value {
    json!([
        {"name": "vellum", "status": "live", "role_scope": "fno",
         "role_level": 1, "cwd": "/repo", "harness": "claude",
         "harness_session_id": "sess-vellum",
         "created_at": "2026-10-16T00:00:00Z"},
        {"name": "alder", "status": "busy", "role_scope": "x-aaaa,x-bbbb",
         "role_level": 2, "cwd": "/repo", "harness": "codex",
         "harness_session_id": "sess-alder",
         "created_at": "2026-10-06T10:00:00Z"},
    ])
}

fn take_over_projects() -> Result<HashMap<String, String>, String> {
    Ok(HashMap::from([("fno".to_string(), "fno".to_string())]))
}

/// AC1-HP + AC4-HP (door side): a superior L1 with `take_over.reason`
/// and a person-name colleague succeeds the plan, vacating the old lead
/// and carrying `take_over.by`, the reason and one predecessor row; with
/// no `take_over` key the same L1 now gets the door-naming refusal.
#[test]
fn a_superior_lead_takes_over_a_contained_sub_team_and_the_refusal_names_the_door() {
    // The plan reads the name history through the agents home: pin a
    // fresh home so the test never reads the machine's real store.
    let home = tempfile::TempDir::new().unwrap();
    let _env = crate::AgentsHomeEnvGuard::set(&home.path().join("home"));
    let payload = json!({
        "kind": "role-settle", "scope": "x-aaaa,x-bbbb",
        "take_over": {"reason": "Alder paused since 10:00 on the intake bug"},
        "proposed_name": "Maya",
        "caller": {"kind": "agent", "name": "vellum"},
        "rows": take_over_rows(),
    });
    let out = settle(payload, take_over_projects());
    assert_eq!(out["outcome"], "succeeded");
    assert_eq!(out["vacate"], json!(["alder"]));
    assert_eq!(out["take_over"]["by"], json!("vellum"));
    assert_eq!(
        out["take_over"]["reason"],
        json!("Alder paused since 10:00 on the intake bug")
    );
    assert_eq!(
        out["take_over"]["predecessors"].as_array().unwrap().len(),
        1
    );
    let pred = &out["take_over"]["predecessors"][0];
    assert_eq!(pred["name"], json!("alder"));
    assert_eq!(pred["status"], json!("busy"));
    assert_eq!(pred["harness"], json!("codex"));
    assert_eq!(pred["harness_session_id"], json!("sess-alder"));

    // AC4-HP: no take_over key, same superior caller: the refusal names
    // the take-over door.
    let out = settle(
        json!({
            "kind": "role-settle", "scope": "x-aaaa,x-bbbb",
            "caller": {"kind": "agent", "name": "vellum"},
            "rows": take_over_rows(),
        }),
        take_over_projects(),
    );
    assert_eq!(out["outcome"], "declined");
    let refusal = out["refusal"].as_str().unwrap();
    assert!(refusal.contains("--take-over \"<why>\""), "{refusal}");

    // A human caller gets the same succeeded answer, journaled as `the
    // user` (the take-over request carries no agent name).
    let out = settle(
        json!({
            "kind": "role-settle", "scope": "x-aaaa,x-bbbb",
            "take_over": {"reason": "r"},
            "proposed_name": "Maya",
            "caller": {"kind": "human"},
            "rows": take_over_rows(),
        }),
        take_over_projects(),
    );
    assert_eq!(out["outcome"], "succeeded");
    assert_eq!(out["take_over"]["by"], json!("the user"));

    // A contained superior with no --name declines before launch instead
    // of launching a minted name; `--name redraw` passes to the draw.
    let ask = |redraw: bool| {
        settle(
            json!({
                "kind": "role-settle", "scope": "x-aaaa,x-bbbb",
                "take_over": {"reason": "r"}, "redraw": redraw,
                "caller": {"kind": "agent", "name": "vellum"},
                "rows": take_over_rows(),
            }),
            take_over_projects(),
        )
    };
    let out = ask(false);
    assert_eq!(out["outcome"], "declined");
    let refusal = out["refusal"].as_str().unwrap();
    assert!(refusal.contains("requires --name"), "{refusal}");
    assert!(refusal.contains("--name redraw"), "{refusal}");
    assert_eq!(ask(true)["outcome"], "succeeded");

    // AC2-ERR + AC3-ERR + AC4-HP (incumbent side): an unrelated L2's
    // take-over declines with the not-contained text (and the no-key
    // refusal keeps the incumbent text), a blank reason declines, and
    // the own-team ask declines.
    let rows = json!([
        {"name": "ivy", "status": "busy", "role_scope": "x-bbbb",
         "role_level": 2, "cwd": "/repo", "harness": "claude",
         "harness_session_id": "sess-ivy",
         "created_at": "2026-10-16T00:00:00Z"},
        {"name": "alder", "status": "busy", "role_scope": "x-aaaa",
         "role_level": 2, "cwd": "/repo", "harness": "codex",
         "harness_session_id": "sess-alder",
         "created_at": "2026-10-06T10:00:00Z"},
    ]);
    // AC2-ERR: an unrelated L2 is refused with the not-contained text,
    // which never suggests the take-over door.
    let out = settle(
        json!({
            "kind": "role-settle", "scope": "x-aaaa",
            "take_over": {"reason": "r"},
            "caller": {"kind": "agent", "name": "ivy"},
            "rows": rows,
        }),
        Ok(HashMap::new()),
    );
    assert_eq!(out["outcome"], "declined");
    let refusal = out["refusal"].as_str().unwrap();
    assert!(refusal.contains("does not contain"), "{refusal}");
    assert!(!refusal.contains("you can move it"), "{refusal}");

    // AC4 incumbent side: the same unrelated caller with no take_over
    // key keeps the incumbent text byte for byte.
    let out = settle(
        json!({
            "kind": "role-settle", "scope": "x-aaaa",
            "caller": {"kind": "agent", "name": "ivy"},
            "rows": rows,
        }),
        Ok(HashMap::new()),
    );
    assert_eq!(out["outcome"], "declined");
    let refusal = out["refusal"].as_str().unwrap();
    assert!(refusal.contains("not by this session"), "{refusal}");

    // AC3-ERR: a blank or whitespace reason declines.
    for reason in ["", "   "] {
        let out = settle(
            json!({
                "kind": "role-settle", "scope": "x-aaaa,x-bbbb",
                "take_over": {"reason": reason},
                "caller": {"kind": "agent", "name": "vellum"},
                "rows": take_over_rows(),
            }),
            take_over_projects(),
        );
        assert_eq!(out["outcome"], "declined");
        let refusal = out["refusal"].as_str().unwrap();
        assert!(refusal.contains("needs a reason"), "{refusal}");
    }

    // Own team: the caller's territory EQUALS the target's; the
    // take-over declines naming --hand-off instead.
    let out = settle(
        json!({
            "kind": "role-settle", "scope": "x-aaaa,x-bbbb",
            "take_over": {"reason": "r"},
            "caller": {"kind": "agent", "name": "alder"},
            "rows": take_over_rows(),
            "exclude_name": null,
        }),
        take_over_projects(),
    );
    assert_eq!(out["outcome"], "declined");
    let refusal = out["refusal"].as_str().unwrap();
    assert!(refusal.contains("is your own team"), "{refusal}");
}

/// AC5-HP: the apply pass re-homes the team like succession: alder's row
/// vacates, only the worker whose provenance owner names alder's session
/// re-owns to the successor.
#[test]
fn a_take_over_apply_vacates_the_old_lead_and_reowns_his_workers() {
    let store = tempfile::TempDir::new().unwrap();
    let _home = crate::AgentsHomeEnvGuard::set(store.path());
    let payload = json!({
        "kind": "role-settle", "scope": "x-aaaa,x-bbbb",
        "successor": "Maya", "successor_identity": {"harness": "claude", "session_id": "sess-maya", "cwd": "/w"},
        "take_over": {"reason": "r"},
        "plan": {
            "caller": {"kind": "agent", "name": "vellum"},
            "holder_ids": [{"name": "alder", "harness_session_id": "sess-alder"}],
            "outcome": "succeeded", "vacate": ["alder"],
            "take_over": {"by": "vellum", "reason": "r", "predecessors": [{"name": "alder", "status": "busy", "harness": "codex", "harness_session_id": "sess-alder"}]},
        },
        "rows": [
            {"name": "alder", "role_scope": "x-aaaa,x-bbbb", "status": "busy",
             "harness_session_id": "sess-alder"},
            {"name": "w1", "status": "busy",
             "spawned_by_session": "sess-alder",
             "spawn_provenance": {"owner": {"kind": "session", "session_id": "sess-alder"}}},
            {"name": "w2", "status": "busy",
             "spawned_by_session": "sess-alder"},
        ],
    });
    let answer = resolve_at(&payload, &store.path().join("team_names.json")).unwrap();
    assert_eq!(answer["outcome"], "succeeded");
    assert_eq!(answer["vacate_rows"], json!([0]));
    assert_eq!(answer["reown_rows"], json!([1]));
}
