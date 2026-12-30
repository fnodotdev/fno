use super::*;
fn adopt_tmpdir() -> tempfile::TempDir {
    let td = tempfile::TempDir::new().unwrap();
    crate::paths::pin_test_claims_root(td.path().join("claims-root").as_path());
    td
}

#[test]
fn adopt_restores_the_identity_a_reap_receipt_kept() {
    let dir = adopt_tmpdir();
    let home = AgentsHome::at(dir.path());
    let sid = "979e1acc-e240-4af5-9998-0a74ec6c0683";
    let receipt = crate::receipt::ReapReceipt {
        row_name: "t-old-name".into(),
        short_id: "979e1acc".into(),
        harness: "claude".into(),
        harness_session_id: sid.into(),
        cwd: "/w".into(),
        log_path: None,
        created_at: "t0".into(),
        reaped_at: "t1".into(),
        resume: "claude --resume <id>".into(),
        removed_by: "gc-sweep".into(),
        removal_trigger: "unattended".into(),
        retire_rule: None,
        schema_version: Some(2),
        identity: None,
        native_locator: None,
        model_provenance: None,
        resume_argv: vec![],
        effects: vec![],
        assignment: None,
        details_expired_at: None,
        writer_build: None,
        retirement_contract: None,
        ledger: Some(serde_json::json!({ "node": "x-old" })),
    };
    crate::receipt::write_reap_receipt(&home, &receipt).unwrap();

    let id = crate::manifest_lookup::ManifestIdentity {
        harness: "claude".into(),
        harness_session_id: sid.into(),
        ..Default::default()
    };
    let value = crate::adopt_identity::persist_manifest_identity(&id, &home).unwrap();
    // The receipt is the only record that survived the reap: the minted
    // row takes its birth name and node back, and names itself revived.
    assert_eq!(value["name"], "t-old-name");
    assert_eq!(value["node"], "x-old");
    assert_eq!(value["origin"], "revived");

    let rows = crate::event_store::query_events(
        &home.events_jsonl(),
        &crate::event_store::EventQuery::of_types(&["agent_revived"]),
    )
    .unwrap();
    assert_eq!(rows.len(), 1, "the revive journals one event");
    assert!(rows[0].line.contains("t-old-name"), "{}", rows[0].line);

    // A session never reaped mints under the synthesized name, keeps the
    // adopted origin, and journals nothing.
    let fresh = crate::manifest_lookup::ManifestIdentity {
        harness: "claude".into(),
        harness_session_id: "aaaa1111-2222-4333-8444-555566667777".into(),
        ..Default::default()
    };
    let fresh_value = crate::adopt_identity::persist_manifest_identity(&fresh, &home).unwrap();
    assert_eq!(fresh_value["origin"], "adopted");
    let rows = crate::event_store::query_events(
        &home.events_jsonl(),
        &crate::event_store::EventQuery::of_types(&["agent_revived"]),
    )
    .unwrap();
    assert_eq!(rows.len(), 1, "only the revived session journals");
}

#[test]
fn adopt_of_an_existing_claude_row_refreshes_substrate_and_pid() {
    let _guard = crate::path_test_guard();
    let dir = adopt_tmpdir();
    let home = AgentsHome::at(dir.path());
    std::fs::create_dir_all(home.root()).unwrap();
    let sid = "3228ccad-c078-4f2e-9a51-6d1f0a2b3c4d";
    let reg = serde_json::json!({
        "schema_version": 1,
        "agents": [{
            "name": "w1",
            "cwd": "/repo",
            "status": "live",
            "created_at": "2026-09-26T00:00:00Z",
            "harness": "claude",
            "harness_session_id": sid,
            "short_id": "3228ccad",
            "substrate": "pane",
            "log_path": null
        }]
    });
    std::fs::write(
        home.registry_json(),
        serde_json::to_vec_pretty(&reg).unwrap(),
    )
    .unwrap();

    let bin_dir = tempfile::tempdir().unwrap();
    crate::write_exec_stub(
            bin_dir.path(),
            "claude",
            "#!/bin/sh\nprintf '%s\\n' '[{\"kind\":\"background\",\"short_id\":\"3228ccad\",\"state\":\"working\",\"pid\":9999}]'\n",
        );
    let old_path = std::env::var_os("PATH");
    std::env::set_var("PATH", crate::path_with(bin_dir.path()));

    let result = crate::adopt_identity::synthesize_and_adopt(sid, &home);

    match old_path {
        Some(value) => std::env::set_var("PATH", value),
        None => std::env::remove_var("PATH"),
    }

    let (row, _fno_id, source) = result.expect("registry row resolves");
    assert_eq!(source, AdoptSource::Registry);
    assert_eq!(row["substrate"], "thread");
    assert_eq!(row["pid"], 9999);

    let persisted = crate::state::load_registry(&home.registry_json()).unwrap();
    assert_eq!(persisted.entries[0].substrate.as_deref(), Some("thread"));
    assert_eq!(persisted.entries[0].pid, Some(9999));
}
