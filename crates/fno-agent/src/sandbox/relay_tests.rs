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
