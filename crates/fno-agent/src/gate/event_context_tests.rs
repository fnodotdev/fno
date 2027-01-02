use super::*;

/// A worker reowned by lead succession reports to its owner session, and
/// a birth-edge row with no provenance and no harness keeps returning no
/// parent at all.
#[test]
fn parent_for_routes_a_reowned_worker_to_its_owner_session() {
    let session_ref = |sid: &str| crate::spawn_contract::SessionRef {
        harness: "claude".into(),
        session_id: sid.into(),
        cwd: "/tmp".into(),
    };
    let reowned = crate::state::RegistryEntry {
        name: "w-reowned".into(),
        harness: Some("claude".into()),
        short_id: "03401fb3".into(),
        spawned_by_session: Some("vacatedlead1".into()),
        spawned_by_harness: Some("claude".into()),
        spawn_provenance: Some(crate::spawn_contract::SpawnProvenance {
            origin: crate::spawn_contract::SpawnOrigin::Session {
                parent: session_ref("vacatedlead1"),
                invocation: None,
            },
            owner: crate::spawn_contract::SpawnOwner::Session(session_ref("succsess1")),
        }),
        ..Default::default()
    };
    assert_eq!(
        parent_for(&[reowned], "03401fb3-92b2-cafe", "claude").as_deref(),
        Some("succsess"),
        "the reowned worker's reports route to its owner session"
    );

    let bare = crate::state::RegistryEntry {
        name: "w-bare".into(),
        harness: Some("claude".into()),
        short_id: "03401fb3".into(),
        spawned_by_session: Some("parentsess1".into()),
        ..Default::default()
    };
    assert_eq!(
        parent_for(&[bare], "03401fb3-92b2-cafe", "claude"),
        None,
        "no provenance and no birth harness still names no parent"
    );
}

#[test]
fn observed_model_distinguishes_valid_torn_and_unobserved_transcripts() {
    observed_agent_prefers_env_markers_then_the_resolved_harness();
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("session.jsonl");
    std::fs::write(
        &path,
        concat!(
            "{\"type\":\"assistant\",\"message\":{\"model\":\"model-a\"}}\n",
            "{\"type\":\"assistant\",\"message\":{\"model\":\"<synthetic>\"}}\n"
        ),
    )
    .unwrap();
    assert_eq!(
        observed_model("claude", Some(&path)),
        json!({"kind":"observed", "model":"model-a", "samples":1})
    );
    let old_model = "{\"type\":\"turn_context\",\"payload\":{\"model\":\"old-model\"}}\n";
    let long_tail = "{\"type\":\"other\"}\n".repeat(20_000);
    std::fs::write(&path, format!("{old_model}{long_tail}")).unwrap();
    assert_eq!(
        observed_model("codex", Some(&path)),
        json!({"kind":"observed", "model":"old-model", "samples":1})
    );
    std::fs::write(&path, "{\"type\":\"turn_context\"").unwrap();
    assert_eq!(
        observed_model("codex", Some(&path)),
        json!({"kind":"unreadable", "reason":"torn final line (mid-write)"})
    );
    assert_eq!(
        observed_model("codex", None),
        json!({"kind":"no-transcript"})
    );
    assert_eq!(
        observed_model("opencode", None),
        json!({"kind":"not-file-backed"})
    );
}

fn observed_agent_prefers_env_markers_then_the_resolved_harness() {
    let some = |v: &str| Some(v.to_string());
    assert_eq!(
        super::observed_agent(some("codex"), some("x"), Some("claude")),
        some("codex")
    );
    assert_eq!(
        super::observed_agent(None, some("codex"), Some("claude")),
        some("codex")
    );
    assert_eq!(
        super::observed_agent(None, None, Some("claude")),
        some("claude")
    );
    assert_eq!(
        super::observed_agent(some(""), some(""), Some("claude")),
        some("claude")
    );
    assert_eq!(super::observed_agent(None, None, None), None);
}
