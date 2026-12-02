use super::*;
use crate::daemon::tests::{short_home, test_ctx};

fn seed_posture_row(home: &AgentsHome, uuid: &str, prev: Option<state::ObservedPosture>) {
    state::update_registry(&home.registry_json(), |r| {
        r.entries.push(RegistryEntry {
            harness: Some("claude".into()),
            name: "posture-row".into(),
            short_id: "ps1".into(),
            legacy_provider: "claude".into(),
            claude_session_uuid: Some(uuid.into()),
            status: AgentStatus::Live,
            origin: None,
            substrate: None,
            created_at: "2026-10-01T00:00:00Z".into(),
            cwd: "/tmp".into(),
            project_root: "/tmp".into(),
            inside_leg: Some(state::InsideLegReport {
                state: state::InsideLegState::Working,
                seq: 1,
                reason: None,
                received_at: "2026-10-01T00:00:00Z".into(),
                ttl_ms: None,
                posture: prev,
            }),
            ..Default::default()
        });
    })
    .unwrap();
}

/// AC5: the second, different posture stores with kind "observed" and
/// emits exactly one agent_posture_changed naming from -> to.
#[test]
fn posture_rides_the_report_and_emits_one_change() {
    let home = short_home("posture");
    seed_posture_row(
        &home,
        "uuid-post",
        Some(state::ObservedPosture::observed(
            "workspace-write",
            "on-request",
        )),
    );
    let ctx = test_ctx(home.clone(), PathBuf::from("fno-agent-worker"));
    let resp = handle_report(
        &ctx,
        &Request::new(
            1,
            "agent.report",
            json!({
                "session_id": "uuid-post", "seq": 2, "state": "done",
                "posture": "danger-full-access:never"
            }),
        ),
    );
    assert_eq!(resp.result().unwrap()["stored"], true);
    let reg = state::load_registry(&home.registry_json()).unwrap();
    let rep = reg.entries[0].inside_leg.as_ref().unwrap();
    let p = rep.posture.as_ref().unwrap();
    assert_eq!(p.kind, "observed");
    assert_eq!(p.sandbox, "danger-full-access");
    assert_eq!(p.approval, "never");
    // The store cutover: emitted events live behind the store, not raw
    // journal bytes (the same read read_events does).
    let journal = home.events_jsonl();
    let _ = crate::event_store::import_all(&journal);
    let rows =
        crate::event_store::query_events(&journal, &crate::event_store::EventQuery::default())
            .unwrap_or_default();
    let changed = rows
        .iter()
        .filter_map(|r| serde_json::from_str::<serde_json::Value>(&r.line).ok())
        .filter(|e| e["type"] == "agent_posture_changed")
        .collect::<Vec<_>>();
    assert_eq!(changed.len(), 1, "one posture change event: {rows:?}");
    assert_eq!(changed[0]["data"]["from"], "workspace-write:on-request");
    assert_eq!(changed[0]["data"]["to"], "danger-full-access:never");

    // A posture the daemon cannot parse (no colon, an empty half) is an
    // InvalidParams refusal, never a stored guess.
    for shape in ["workspace-write", "danger-full-access:", ":never"] {
        let bad = handle_report(
            &ctx,
            &Request::new(
                1,
                "agent.report",
                json!({
                    "session_id": "uuid-post", "seq": 3,
                    "state": "working", "posture": shape
                }),
            ),
        );
        assert!(bad.is_err(), "posture {shape:?} must be refused");
    }
    std::fs::remove_dir_all(home.root()).ok();
}
