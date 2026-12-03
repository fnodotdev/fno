use super::*;

/// The layer rule: a project can raise `none`, never lower or switch a
/// global provider, and never set the image; an unparsable layer or an
/// unknown value refuses. A claude argv gains a session id before the
/// prompt fence, and the QoS prefix drops.
#[test]
fn policy_layers_raise_only_and_claude_binds_a_session() {
    let root = tempfile::tempdir().unwrap();
    let global = root.path().join("global.toml");
    let project = root.path().join("project.toml");
    let read = |g: &str, p: &str| {
        std::fs::write(&global, g).unwrap();
        std::fs::write(&project, p).unwrap();
        let mut out = Vec::new();
        for path in [&project, &global] {
            out.push(layer(path));
        }
        out
    };
    let layers = read(
        "[sandbox]\nprovider = \"docker\"\nimage = \"img\"\n",
        "[sandbox]\nprovider = \"none\"\n",
    );
    assert_eq!(
        layers.get(1).cloned().unwrap().unwrap(),
        Some((Some("docker".into()), Some("img".into()), None))
    );
    let layers = read("[sandbox]\nhost = \"ssh://-oProxyCommand=x\"\n", "");
    assert!(layers.get(1).cloned().unwrap().is_err());
    let layers = read("", "[sandbox]\nprovider = \"nope\"\n");
    assert!(layers
        .first()
        .cloned()
        .unwrap()
        .unwrap_err()
        .0
        .contains("not one of"));
    let layers = read("", "not = [toml");
    assert!(layers
        .first()
        .cloned()
        .unwrap()
        .unwrap_err()
        .0
        .contains("does not parse"));

    let (argv, sid) = bind_session(
        "claude",
        strip_qos(
            ["/usr/bin/nice", "-n", "10", "claude", "-p", "--", "hi"]
                .map(String::from)
                .to_vec(),
        ),
    );
    let sid = sid.unwrap();
    assert_eq!(
        argv,
        ["claude", "-p", "--session-id", sid.as_str(), "--", "hi"]
    );
    assert_eq!(sid.len(), 36);
    assert_eq!(bind_session("codex", vec!["codex".into()]).1, None);
}
