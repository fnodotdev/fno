use super::*;

#[test]
fn the_happy_lane_drops_a_rules_only_settings_file_and_keeps_a_route() {
    let dir = tempfile::tempdir().unwrap();
    let rules = dir.path().join("rules.json");
    let route = dir.path().join("route.json");
    // Both files come from the writer's own bytes, so the fixture holds
    // the empty `env` object the writer always emits.
    let allow = crate::spawn::auto_approve::Rules {
        allow: vec!["Read(//w/**)".into()],
        ask: Vec::new(),
    };
    let mut model = serde_json::Map::new();
    model.insert("ANTHROPIC_MODEL".into(), "glm-5.2".into());
    std::fs::write(
        &rules,
        crate::route_settings::payload_bytes(&serde_json::Map::new(), None, &allow),
    )
    .unwrap();
    std::fs::write(
        &route,
        crate::route_settings::payload_bytes(&model, None, &allow),
    )
    .unwrap();
    let argv = |path: &std::path::Path| {
        vec![
            "claude".to_string(),
            "--settings".to_string(),
            path.to_string_lossy().into_owned(),
            "--print".to_string(),
        ]
    };
    assert_eq!(
        drop_rules_only_settings(argv(&rules)),
        ["claude", "--print"]
    );
    assert_eq!(drop_rules_only_settings(argv(&route)), argv(&route));
    assert_eq!(drop_rules_only_settings(vec!["claude".into()]), ["claude"]);
}
