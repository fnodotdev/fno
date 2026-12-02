use super::*;

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

#[test]
fn the_parse_takes_every_option_spelling_and_refuses_the_rest() {
    let Ok(Parsed::Args(a)) = parse_args(&argv(&[
        "x-1",
        "--session-id=s",
        "-mglm",
        "-p",
        "claude",
        "-J",
        "--cwd",
        "/c",
    ])) else {
        panic!("expected args");
    };
    assert_eq!(a.node, "x-1");
    assert_eq!(a.session_id.as_deref(), Some("s"));
    assert_eq!(a.model.as_deref(), Some("glm"));
    assert_eq!(a.provider.as_deref(), Some("claude"));
    assert_eq!(a.cwd.as_deref(), Some("/c"));
    assert!(a.json);
    assert!(parse_args(&argv(&[])).is_err());
    assert!(parse_args(&argv(&["a", "b"])).is_err());
    assert!(parse_args(&argv(&["a", "--bogus", "v"])).is_err());
    assert!(parse_args(&argv(&["a", "--model"])).is_err());
    assert!(matches!(
        parse_args(&argv(&["--", "-dash"])),
        Ok(Parsed::Args(DispatchArgs { ref node, .. })) if node == "-dash"
    ));
}
