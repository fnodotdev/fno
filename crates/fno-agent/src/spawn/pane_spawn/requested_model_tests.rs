use super::*;

#[test]
fn the_pair_form_names_its_model_whole() {
    assert_eq!(
        requested_model("zai/glm-5.3-flash[1m]", Path::new("/tmp")),
        Some("glm-5.3-flash[1m]".to_string()),
        "the pair form keeps a namespaced model id whole"
    );
}

#[test]
fn a_declared_lane_names_its_declared_model() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".fno")).unwrap();
    std::fs::write(
        dir.path().join(".fno/config.toml"),
        "[[routing.models]]\nname = \"lane-opus\"\nharness = \"claude\"\nmodel = \"opus\"\n",
    )
    .unwrap();
    crate::agents_config::read_as_machine_file(&dir.path().join(".fno/config.toml"));
    assert_eq!(
        requested_model("lane-opus", dir.path()),
        Some("opus".to_string()),
        "a declared lane name resolves through the config's own row"
    );
}

#[test]
fn an_unknown_name_resolves_no_model() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        requested_model("no-such-lane", dir.path()),
        None,
        "an unknown lane name stays model-less"
    );
}
