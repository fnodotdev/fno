use super::*;

/// The lane's argv parses back unchanged; a worktree path moves inside,
/// a host settings file points at the guest copy, a host grant drops, and
/// any other host path refuses by name.
#[test]
fn args_round_trip_and_host_paths_rewrite_or_refuse() {
    let wt = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let settings = other.path().join("route.json");
    std::fs::write(&settings, "{}").unwrap();
    let a = Args {
        id: "w-0000abcd".into(),
        name: "w".into(),
        harness: "codex".into(),
        provider: "docker".into(),
        cwd: wt.path().to_path_buf(),
        node: Some("x-aaaa".into()),
        from: Some("lead".into()),
        engine_host: Some("ssh://runner@localhost".into()),
        set: vec!["ROUTE_KEY".into()],
        argv: vec![
            "/opt/bin/codex".into(),
            "-C".into(),
            wt.path().display().to_string(),
        ],
        ..Args::default()
    };
    let argv = a.to_argv("fno-agent");
    assert_eq!(Args::parse(argv.get(3..).unwrap()).unwrap(), a);
    let sub = wt.path().join("src");
    std::fs::create_dir_all(&sub).unwrap();
    let (out, file) = rewrite_argv(
        &[
            "/opt/bin/claude".into(),
            "--settings".into(),
            settings.display().to_string(),
            "--add-dir".into(),
            other.path().display().to_string(),
            "--add-dir".into(),
            sub.display().to_string(),
            "-p".into(),
            "hi".into(),
        ],
        wt.path(),
    )
    .unwrap();
    assert_eq!(
        out,
        [
            "claude",
            "--settings",
            CONTAINER_SETTINGS,
            "--add-dir",
            "/work/src",
            "-p",
            "hi"
        ]
    );
    assert_eq!(file.as_deref(), Some(settings.as_path()));
    let err =
        rewrite_argv(&["codex".into(), settings.display().to_string()], wt.path()).unwrap_err();
    assert!(err.0.contains("host path"), "{err}");
    let codex = ["/x/codex", "exec", "--sandbox", "workspace-write", "-C"]
        .map(String::from)
        .into_iter()
        .chain([wt.path().display().to_string()])
        .collect::<Vec<_>>();
    assert_eq!(
        rewrite_argv(&codex, wt.path()).unwrap().0,
        [
            "codex",
            "exec",
            "--sandbox",
            "danger-full-access",
            "-C",
            "/work"
        ]
    );
    assert!(Args::parse(&["--id".into(), "../x".into(), "--".into(), "c".into()]).is_err());
    let bad_node = ["--id", "w-1", "--node", "x-1 --force", "--", "c"].map(String::from);
    assert!(Args::parse(&bad_node).is_err());
}

/// A plain API key never reaches the guest env: the guest gets a token and a
/// base URL at the key proxy. A lane with its own endpoint is left as it was.
#[test]
fn the_guest_env_holds_a_token_never_the_api_key() {
    let a = Args::default();
    let key = "sk-real-provider-key".to_string();
    let mut env = vec![("ANTHROPIC_API_KEY".to_string(), Some(key.clone()))];
    let proxy = swap_api_key(&a, &mut env).expect("a plain key is swapped");
    assert!(env.iter().all(|(_, v)| v.as_deref() != Some(key.as_str())));
    let token = env
        .iter()
        .find(|(k, _)| k == "ANTHROPIC_API_KEY")
        .and_then(|(_, v)| v.clone())
        .unwrap();
    assert_ne!(token, key);
    assert!(env.contains(&(
        "ANTHROPIC_BASE_URL".to_string(),
        Some(format!("http://{KEYPROXY_HOST}"))
    )));
    assert!(proxy.dial().is_ok());

    let mut routed = vec![
        ("ANTHROPIC_API_KEY".to_string(), Some(key)),
        (
            "ANTHROPIC_BASE_URL".to_string(),
            Some("https://x.test".into()),
        ),
    ];
    assert!(swap_api_key(&a, &mut routed).is_none());
    assert_eq!(routed.len(), 2);
}
