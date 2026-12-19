use super::*;

fn row(session: &str, scope: Option<&str>, root: &Path) -> RegistryEntry {
    serde_json::from_value(serde_json::json!({
        "name": "lead",
        "harness_session_id": session,
        "role_scope": scope,
        "project_root": root.display().to_string(),
        "cwd": root.display().to_string(),
    }))
    .unwrap()
}

#[test]
fn titled_lead_outside_its_space_moves_untitled_stays_missing_root_refuses() {
    let base = tempfile::tempdir().unwrap();
    let project = base.path().join("project");
    let elsewhere = base.path().join("jobs-tmp");
    std::fs::create_dir_all(project.join(".git")).unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();

    let titled = [row("sess-lead", Some("fnh,fno"), &project)];
    assert_eq!(
        decide("checkin", "sess-lead", &titled, &elsewhere),
        Decision::Move(project.clone())
    );
    assert_eq!(
        decide("checkin", "sess-lead", &titled, &project),
        Decision::Stay
    );

    let untitled = [row("sess-lead", None, &project)];
    assert_eq!(
        decide("checkin", "sess-lead", &untitled, &elsewhere),
        Decision::Stay
    );

    let gone = [row("sess-lead", Some("fnh,fno"), &base.path().join("gone"))];
    match decide("checkin", "sess-lead", &gone, &elsewhere) {
        Decision::Refuse(message) => {
            assert!(
                message.contains("jobs-tmp") && message.contains("gone"),
                "{message}"
            )
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_eq!(
        decide("checkin", "sess-lead", &gone, &project),
        Decision::Stay
    );
}
