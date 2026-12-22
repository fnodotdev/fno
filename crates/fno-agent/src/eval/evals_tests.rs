#[test]
fn the_verdict_mapping_keeps_the_refusal_texts_and_refuses_only_a_picked_cohort() {
    use super::CohortVerdict;
    let void = super::cohort_verdict(
        &serde_json::json!({"ok": true, "bank_unchanged": false}),
        Some(0),
    );
    let invalid = super::cohort_verdict(
        &serde_json::json!({"error": "unknown cohort id: nope"}),
        Some(0),
    );
    assert!(!super::gate_refuses(&void, false));
    assert!(!super::gate_refuses(&invalid, false));
    assert!(super::gate_refuses(&void, true));
    assert!(super::gate_refuses(&invalid, true));
    assert!(!super::gate_refuses(
        &CohortVerdict::Fresh("validated".into()),
        true
    ));
    let CohortVerdict::Void(text) = void else {
        panic!("expected Void")
    };
    assert!(text.contains("the bank has changed since"));
    let fresh = |unchanged: serde_json::Value| {
        super::cohort_verdict(
            &serde_json::json!({"ok": true, "bank_unchanged": unchanged}),
            Some(0),
        )
    };
    assert!(matches!(
        fresh(serde_json::json!(true)),
        CohortVerdict::Fresh(_)
    ));
    assert!(matches!(
        fresh(serde_json::json!(null)),
        CohortVerdict::Fresh(_)
    ));
    let CohortVerdict::Invalid(text) = invalid else {
        panic!("expected Invalid")
    };
    assert!(text.contains("cohort split refused: unknown cohort id"));
    let door_down = super::cohort_verdict(&serde_json::json!({}), Some(3));
    let CohortVerdict::Invalid(text) = door_down else {
        panic!("expected Invalid")
    };
    assert!(text.contains("native cohort door failed (3)"));
}

#[test]
fn daemon_repo_root_ignores_a_cwd_outside_every_repo() {
    use std::path::PathBuf;
    let outside = tempfile::tempdir().unwrap();
    assert!(!outside.path().join(".git").exists());
    let pinned = PathBuf::from("/pinned");
    let workspace = outside.path().to_path_buf();
    assert_eq!(
        super::daemon_repo_root_from(Some(pinned.clone()), Some(workspace.clone())),
        Ok(pinned)
    );
    assert_eq!(
        super::daemon_repo_root_from(None, Some(workspace.clone())),
        Ok(workspace)
    );
    assert_eq!(
        super::daemon_repo_root_from(None, None),
        Err("no registered workspace contains evals/bank")
    );
}
