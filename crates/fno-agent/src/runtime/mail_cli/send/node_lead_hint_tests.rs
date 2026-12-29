use super::parse_args;
use super::resolve::node_lead_hint_line;

#[test]
fn hint_names_the_lead_and_the_retry() {
    let line = node_lead_hint_line("8e0f05fb", "fb-4908", "sess-lead", "fno-books");
    assert!(line.contains("fb-4908"), "{line}");
    assert!(line.contains("'8e0f05fb'"), "{line}");
    assert!(line.contains("lead of fno-books is sess-lead"), "{line}");
    assert!(line.ends_with("fno mail send sess-lead"), "{line}");
}

/// The front door carries `--ack-command-risk <command>` to the raw leaf
/// unchanged, and a bare flag is a usage error, not a swallowed positional.
#[test]
fn the_front_door_accepts_and_carries_the_command_risk_ack() {
    let argv = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
    let parsed = parse_args(&argv(&[
        "--raw",
        "--ack-command-risk",
        "/clear",
        "sess",
        "/clear",
    ]))
    .ok()
    .unwrap();
    assert_eq!(parsed.ack_command_risk.as_deref(), Some("/clear"));
    assert_eq!(parsed.message.as_deref(), Some("/clear"));
    assert!(parse_args(&argv(&["--raw", "sess", "/clear", "--ack-command-risk"])).is_err());
}
