use super::*;

#[test]
fn run_records_prior_event_and_backfills_global() {
    let tmp = tempfile::TempDir::new().unwrap();
    let project = tmp.path().join("project-events.jsonl");
    fs::write(
            &project,
            concat!(
                r#"{"ts":"t","type":"verifier_verdict","source":"target","data":{"graph_node_id":null,"pr_number":null,"verdict":"pass","source":"ship-gate","session_id":"S1"}}"#,
                "\n"
            ),
        )
        .unwrap();
    let global = tmp.path().join("global-events.jsonl");
    let cwd = tmp.path().join("cwd");
    fs::create_dir_all(&cwd).unwrap();
    let never_spawn =
        |_prompt: &str, _cwd: &Path, _sid: &str| -> Result<(i32, String, String), String> {
            panic!("no verifier spawn when a prior verdict is recorded");
        };
    let args = AdviseArgs {
        node_id: Some(String::new()),
        plan_path: None,
        session_id: "S1".to_string(),
        reason: "DonePRGreen".to_string(),
        cwd: cwd.clone(),
        project_events: project.clone(),
        global_events: global.clone(),
    };
    let verdict = run(&args, &never_spawn);
    assert_eq!(verdict, "pass");
    let q = crate::event_store::EventQuery::of_types(&["verifier_verdict"]);
    let rows = crate::event_store::query_events(&global, &q).unwrap();
    assert_eq!(rows.len(), 1, "backfill commits exactly one store row");
    let backfilled = rows[0].line.clone();
    assert!(backfilled.contains(r#""type":"verifier_verdict""#));
    assert!(backfilled.contains(r#""session_id":"S1""#));
    assert!(backfilled.contains(r#""verdict":"pass""#));
    assert!(backfilled.contains(r#""source":"ship-gate""#));
    assert_eq!(fs::read_to_string(&project).unwrap().lines().count(), 1);
    let _ = run(&args, &never_spawn);
    let after = crate::event_store::query_events(&global, &q).unwrap();
    assert_eq!(after.len(), rows.len(), "second run must not re-backfill");
    assert_eq!(after[0].line, backfilled);
    assert_eq!(fs::read_to_string(&project).unwrap().lines().count(), 1);
}

#[test]
fn decide_verdict_unparseable_reply_is_error() {
    let tmp = tempfile::TempDir::new().unwrap();
    let d = tmp.path();
    fs::write(
        d.join("plan.md"),
        "## Acceptance Criteria\n\nAC1-HP: it works\n",
    )
    .unwrap();
    let timeout_spawn =
        |_prompt: &str, _cwd: &Path, _sid: &str| -> Result<(i32, String, String), String> {
            Ok((
                124,
                String::new(),
                "reader timed out after 120s: model lane slow or provider wait".to_string(),
            ))
        };
    assert_eq!(
        decide_verdict("DonePRGreen", Some("plan.md"), d, "S9", &timeout_spawn),
        "error"
    );
    let err_spawn =
        |_prompt: &str, _cwd: &Path, _sid: &str| -> Result<(i32, String, String), String> {
            Err("spawn broke".to_string())
        };
    assert_eq!(
        decide_verdict("DonePRGreen", Some("plan.md"), d, "S9", &err_spawn),
        "error"
    );
}
