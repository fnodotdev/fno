use super::*;
use serde_json::json;

#[test]
fn an_explicit_name_must_match_the_pending_draw_and_a_redraw_never_repeats() {
    let tmp = tempfile::tempdir().unwrap();
    let store = tmp.path().join("team_names.json");
    let registry = tmp.path().join("registry.json");
    crate::registry_store::seed_raw(
        &registry,
        json!({"schema_version": crate::state::REGISTRY_SCHEMA_VERSION, "agents": []}).to_string(),
    );
    // No pending draw: a hand-typed name refuses with the teaching text.
    let err = draw_successor_name(
        &store,
        &registry,
        "x-aaaa",
        Some("imogen"),
        false,
        Some(tmp.path()),
        &[],
    )
    .unwrap_err();
    assert!(
        err.contains("no successor name is drawn over x-aaaa"),
        "{err}"
    );
    assert!(err.contains("--name redraw"), "{err}");
    // The drawn name is accepted; anything else refuses.
    let drawn = draw_successor_name(
        &store,
        &registry,
        "x-aaaa",
        None,
        false,
        Some(tmp.path()),
        &[],
    )
    .unwrap();
    let ok = draw_successor_name(
        &store,
        &registry,
        "x-aaaa",
        Some(drawn.trim()),
        false,
        Some(tmp.path()),
        &[],
    )
    .unwrap();
    assert_eq!(ok, drawn);
    // A promote spawn's pick skips the drawn name and records nothing.
    let before = crate::team_names::history_names(&store).unwrap();
    let picked = pick_free_name(&store, &registry).unwrap();
    assert!(!picked.eq_ignore_ascii_case(drawn.trim()));
    assert!(NAME_POOL.iter().any(|n| n.eq_ignore_ascii_case(&picked)));
    assert_eq!(crate::team_names::history_names(&store).unwrap(), before);
    let err = draw_successor_name(
        &store,
        &registry,
        "x-aaaa",
        Some("someone-else"),
        false,
        Some(tmp.path()),
        &[],
    )
    .unwrap_err();
    assert!(err.contains("Accept it"), "{err}");
    // A redraw never returns the consumed draw.
    let second = draw_successor_name(
        &store,
        &registry,
        "x-aaaa",
        None,
        true,
        Some(tmp.path()),
        &[],
    )
    .unwrap();
    assert_ne!(drawn, second);
    // The successor binds its draw and later hands off: its own name is
    // no longer the pending draw, whether a bound row or the outgoing
    // holder list says so.
    let accept_thea = |outgoing: &[String]| {
        draw_successor_name(
            &store,
            &registry,
            "x-aaaa",
            Some("Thea"),
            false,
            Some(tmp.path()),
            outgoing,
        )
        .unwrap_err()
    };
    crate::team_names::history_append(
        &store,
        crate::team_names::NameHistoryEntry::here(&second, "x-aaaa", None, "bound"),
    )
    .unwrap();
    let err = accept_thea(&[]);
    assert!(err.contains("no successor name is drawn"), "{err}");
    let third = draw_successor_name(
        &store,
        &registry,
        "x-aaaa",
        None,
        true,
        Some(tmp.path()),
        &[],
    )
    .unwrap();
    let err = accept_thea(&[third]);
    assert!(err.contains("no successor name is drawn"), "{err}");
}

/// The successor never draws an outgoing holder's name, even when that
/// holder's row lives on a peer machine this registry never saw: every
/// pool name but one is outgoing, so the draw has one answer.
#[test]
fn the_draw_never_returns_an_outgoing_holder() {
    let tmp = tempfile::tempdir().unwrap();
    let store = tmp.path().join("team_names.json");
    crate::registry_store::seed_raw(
        &tmp.path().join("registry.json"),
        json!({"schema_version": crate::state::REGISTRY_SCHEMA_VERSION, "agents": []}).to_string(),
    );
    let holders: Vec<&str> = NAME_POOL
        .iter()
        .copied()
        .filter(|n| *n != "zelda")
        .collect();
    let mut answer = json!({"outcome": "succeeded", "holders": holders});
    let payload = json!({"succession": true, "scope": "x-aaaa", "claims_root": tmp.path()});
    settle_draw(&payload, &mut answer, &store);
    assert_eq!(answer["draw"]["name"], "Zelda", "{answer}");
}

#[test]
fn settle_draw_declines_a_spawn_that_refuses_the_draw_contract() {
    let tmp = tempfile::tempdir().unwrap();
    let store = tmp.path().join("team_names.json");
    let registry = tmp.path().join("registry.json");
    crate::registry_store::seed_raw(
        &registry,
        json!({"schema_version": crate::state::REGISTRY_SCHEMA_VERSION, "agents": []}).to_string(),
    );
    // A pending draw exists, so the hand-typed mismatch names the
    // machine-draw contract; with no pending draw the same input gets
    // the no-draw arm instead.
    let drawn = draw_successor_name(
        &store,
        &registry,
        "x-aaaa",
        None,
        false,
        Some(tmp.path()),
        &[],
    )
    .unwrap();
    let mut answer = json!({"outcome": "succeeded"});
    let payload = json!({
        "succession": true, "scope": "x-aaaa",
        "proposed_name": "hand-typed",
    });
    settle_draw(&payload, &mut answer, &store);
    assert_eq!(answer["outcome"], "declined");
    assert!(answer["refusal"]
        .as_str()
        .unwrap()
        .contains("the machine draws successor names"));
    assert!(answer["refusal"].as_str().unwrap().contains(&drawn));
    // The apply pass (a plan in the payload) never redraws.
    let mut answer = json!({"outcome": "succeeded"});
    let payload = json!({
        "succession": true, "scope": "x-aaaa", "plan": {"holder_ids": []},
    });
    settle_draw(&payload, &mut answer, &store);
    assert_eq!(answer["outcome"], "succeeded");
    assert!(answer.get("draw").is_none());
}
