use super::{mesh_identity_assignments, mux_pane_run_argv};

#[test]
fn mux_pane_run_argv_fences_the_resumed_command() {
    // D3 + W1: the one-command form of the manual recovery now
    // carries the row's identity past the fence, in the same `env(1)`
    // assignment-run shape `_mesh_env_wrapper` writes at spawn and
    // `agent_self_from_argv` reads for the pane title. The `--` fence
    // keeps the inner `--resume <uuid>` (and any flag-shaped arg) out of
    // the mux parser, so the resumed command is transported verbatim.
    // AC5: only a path appears, never a value from inside the file.
    let claude = vec![
        "claude".to_string(),
        "--settings".into(),
        "/route/path.json".into(),
        "--resume".into(),
        "0a1b2c3d-4e5f-6071-8293-a4b5c6d7e8f9".into(),
    ];
    let identity =
        mesh_identity_assignments("x-bbbb-mux-chrome", "claude", Some("x-bbbb")).unwrap();
    assert!(identity.iter().all(|t| t.starts_with("FNO_")));
    let pane = mux_pane_run_argv("main", "/wt", &claude, &identity, Some("x-bbbb-mux-chrome"));
    assert_eq!(
        pane,
        vec![
            "mux".to_string(),
            "pane".into(),
            "run".into(),
            "--server".into(),
            "main".into(),
            "--cwd".into(),
            "/wt".into(),
            "--worker".into(),
            "x-bbbb-mux-chrome".into(),
            "--".into(),
            "env".into(),
            "FNO_AGENT_SELF=x-bbbb-mux-chrome".into(),
            "FNO_AGENT_HARNESS=claude".into(),
            "FNO_NODE=x-bbbb".into(),
            "claude".into(),
            "--settings".into(),
            "/route/path.json".into(),
            "--resume".into(),
            "0a1b2c3d-4e5f-6071-8293-a4b5c6d7e8f9".into(),
        ]
    );
    // The fence sits exactly between the mux transport and the command,
    // and the wrapper follows it: `agent_self_from_argv` answers only an
    // argv that STARTS with `env` (env_assignments_start), so assert the
    // token itself, never the absence of a basename.
    assert_eq!(pane.iter().position(|a| a == "--"), Some(9));
    assert_eq!(pane[10], "env");
    assert_eq!(pane[11], "FNO_AGENT_SELF=x-bbbb-mux-chrome");
    assert_eq!(pane[12], "FNO_AGENT_HARNESS=claude");
    // Route values never enter the wrapper; the path rides `--settings`
    // (re-pins #830 AC5 against the identity wrap).
    let joined = pane.join(" ");
    assert!(!joined.contains("FNO_ROUTE=") && !joined.contains("token"));
}

#[test]
fn mesh_identity_assignments_refuse_tokens_that_cannot_ride_env() {
    // A token carrying '=' or a newline cannot ride an env(1) assignment;
    // `agent_self_from_argv` would mis-parse or miss it. Registry names
    // are validated at mint; resume re-validates at the wrap and refuses.
    assert!(mesh_identity_assignments("bad=name", "claude", None).is_err());
    assert!(mesh_identity_assignments("bad\nname", "claude", None).is_err());
    assert!(mesh_identity_assignments("", "claude", None).is_err());
    assert!(mesh_identity_assignments("ok", "c=l", None).is_err());
    // An empty harness or fno_id is optional provenance, not an error:
    // it is omitted (a degenerate row must still print/launch carrying
    // its name), never written as an empty assignment.
    let a = mesh_identity_assignments("ok", "claude", Some("")).unwrap();
    assert_eq!(a, vec!["FNO_AGENT_SELF=ok", "FNO_AGENT_HARNESS=claude"]);
    let b = mesh_identity_assignments("ok", "", None).unwrap();
    assert_eq!(b, vec!["FNO_AGENT_SELF=ok"]);
}
