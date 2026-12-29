use super::*;
use serde_json::json;

fn env_guard() -> std::sync::MutexGuard<'static, ()> {
    crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn seed(tmp: &std::path::Path, rows: &[Value]) {
    crate::graph_store::seed_rows(&tmp.join("graph.json"), rows).expect("seed graph");
}

fn payload(sid: &str, prompt: &str) -> String {
    json!({"session_id": sid, "prompt": prompt, "cwd": "/work/proj"}).to_string()
}

#[test]
fn one_open_node_binds_once_and_respects_a_held_node() {
    let _g = env_guard();
    let tmp = tempfile::TempDir::new().expect("tmp");
    std::env::set_var("FNO_STATE_DIR", tmp.path());
    std::env::set_var(crate::paths::HOME_ENV, tmp.path().join("home"));
    seed(
        tmp.path(),
        &[
            json!({"id": "x-aaaa", "title": "a", "status": "ready"}),
            json!({"id": "x-bbbb", "title": "b", "status": "in_progress"}),
        ],
    );

    // AC12: prose naming exactly one open node mints the row keyed by
    // session id, stamps node + node_basis, and prints the confirm line.
    let out = bind_first_turn(&payload(
        "11111111-2222-4333-8444-555566667777",
        "start on x-aaaa please",
    ));
    let BindOutcome::Bound(line) = &out else {
        panic!("expected a bind, got {out:?}");
    };
    assert!(
        line.contains("x-aaaa") && line.contains("--steps"),
        "{line}"
    );
    let reg =
        crate::state::load_registry(&crate::paths::AgentsHome::from_env().registry_json()).unwrap();
    assert_eq!(reg.entries.len(), 1);
    assert_eq!(reg.entries[0].node.as_deref(), Some("x-aaaa"));
    assert_eq!(reg.entries[0].node_basis.as_deref(), Some("first-turn"));

    // A later door run on the now-bound row changes nothing and prints
    // nothing (the shim's marker is the per-prompt guard; this is the
    // door's own).
    let again = bind_first_turn(&payload(
        "11111111-2222-4333-8444-555566667777",
        "x-aaaa again",
    ));
    assert!(matches!(again, BindOutcome::Silent));

    // AC14: a row that already holds a spawn node is never rebound.
    let sid = "99998888-7777-4666-8555-444433332222";
    let held = crate::client_commands::mint_synthesized_entry(
        &crate::manifest_lookup::ManifestIdentity {
            harness: "claude".into(),
            harness_session_id: sid.into(),
            claude_session_id: sid.into(),
            owner_cwd: "/work/proj".into(),
            ..Default::default()
        },
        "t0",
    );
    let mut held = held;
    held.node = Some("x-bbbb".into());
    crate::client_commands::upsert_synthesized_row(
        &crate::paths::AgentsHome::from_env().registry_json(),
        held,
    )
    .unwrap();
    let out = bind_first_turn(&payload(sid, "actually x-aaaa"));
    assert!(matches!(out, BindOutcome::Silent));
    let reg =
        crate::state::load_registry(&crate::paths::AgentsHome::from_env().registry_json()).unwrap();
    let row = reg
        .entries
        .iter()
        .find(|e| e.harness_session_id == Some(sid.to_string()))
        .unwrap();
    assert_eq!(row.node.as_deref(), Some("x-bbbb"));
    assert_eq!(row.node_basis, None);

    // A print run's mint reads headless, a plain session's none. The arm
    // drives the mint's parameter: the door's own read is macOS-only. The
    // two ids differ in their first eight chars: the mint names the row
    // after them, and the registry refuses a repeated row name.
    let registry_path = crate::paths::AgentsHome::from_env().registry_json();
    let minted = |sid: &str, print_run: bool| {
        mint_and_upsert(&registry_path, sid, "/work/proj", "x-aaaa", print_run)
    };
    minted("55554444-3333-4222-8111-000000000001", true).unwrap();
    minted("66664444-3333-4222-8111-000000000002", false).unwrap();
    let judge_sid = "55554444-3333-4222-8111-000000000001";
    let out = bind_first_turn(&payload(judge_sid, "SESSION EVIDENCE: x-aaaa"));
    assert!(matches!(out, BindOutcome::Silent));
    let after = crate::state::load_registry(&registry_path).unwrap();
    let judge = after
        .entries
        .iter()
        .find(|e| e.harness_session_id.as_deref() == Some(judge_sid))
        .unwrap();
    assert_eq!(judge.node, None);
    assert_eq!(judge.node_basis, None);
    let substrate = |sid: &str| {
        after
            .entries
            .iter()
            .find(|e| e.harness_session_id.as_deref() == Some(sid))
            .and_then(|e| e.substrate.clone())
    };
    let print_run = substrate("55554444-3333-4222-8111-000000000001");
    let plain_run = substrate("66664444-3333-4222-8111-000000000002");
    assert_eq!(print_run.as_deref(), Some("headless"));
    assert_eq!(plain_run, None);
    std::env::remove_var("FNO_STATE_DIR");
    std::env::remove_var(crate::paths::HOME_ENV);
}

#[test]
fn two_open_nodes_list_done_and_absent_stay_silent() {
    let _g = env_guard();
    let tmp = tempfile::TempDir::new().expect("tmp");
    std::env::set_var("FNO_STATE_DIR", tmp.path());
    std::env::set_var(crate::paths::HOME_ENV, tmp.path().join("home"));
    seed(
        tmp.path(),
        &[
            json!({"id": "x-aaaa", "title": "a", "status": "ready"}),
            json!({"id": "x-bbbb", "title": "b", "status": "ready"}),
            json!({"id": "x-cccc", "title": "c", "status": "done"}),
        ],
    );

    // AC13, two open nodes: no write, one line listing both and the door.
    let out = bind_first_turn(&payload(
        "11111111-2222-4333-8444-555566667777",
        "compare x-aaaa with x-bbbb",
    ));
    let BindOutcome::Ambiguous(line) = &out else {
        panic!("expected the listing line, got {out:?}");
    };
    assert!(line.contains("x-aaaa") && line.contains("x-bbbb") && line.contains("--steps"));
    assert!(
        crate::state::load_registry(&crate::paths::AgentsHome::from_env().registry_json())
            .unwrap()
            .entries
            .is_empty()
    );

    // One done node: nothing changes, nothing prints.
    let out = bind_first_turn(&payload(
        "11111111-2222-4333-8444-555566667777",
        "see x-cccc",
    ));
    assert!(matches!(out, BindOutcome::Silent));
    // A well-formed token the graph does not hold: silent.
    let out = bind_first_turn(&payload(
        "11111111-2222-4333-8444-555566667777",
        "read x-dddd",
    ));
    assert!(matches!(out, BindOutcome::Silent));
    // No node id at all: silent.
    let out = bind_first_turn(&payload(
        "11111111-2222-4333-8444-555566667777",
        "hello there",
    ));
    assert!(matches!(out, BindOutcome::Silent));
    assert!(
        crate::state::load_registry(&crate::paths::AgentsHome::from_env().registry_json())
            .unwrap()
            .entries
            .is_empty()
    );
    std::env::remove_var("FNO_STATE_DIR");
    std::env::remove_var(crate::paths::HOME_ENV);
}
