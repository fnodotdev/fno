use super::*;

#[test]
fn a_typed_old_spelling_is_refused_and_a_program_is_spared() {
    // Each marker spares its caller alone, and a shell is never spared.
    assert!(spared(true, Some("bash")), "a hook");
    for program in ["fno", "fno-agent", "fno-app", "sshd", "sshd-session"] {
        assert!(spared(false, Some(program)), "{program}");
    }
    for typed in [Some("zsh"), Some("fnord"), Some("launchd"), None] {
        assert!(!spared(false, typed), "{typed:?}");
    }
    // The parent read answers for this process, whose parent is a runner.
    assert!(parent_name().is_some_and(|name| !name.is_empty()));

    // Two rewrites of one command line name what was typed.
    let plural = Moved::new("fno agents", "fno agent");
    let flat = Moved::new("fno agent list", "fno agent session list");
    assert_eq!(
        plural.then(flat).line(),
        "fno agents list is now fno agent session list. Nothing ran. If a script typed this, run fno update."
    );

    let mut child = std::process::Command::new("fno-agent");
    hand_over(&mut child);
    assert!(child.get_envs().any(|(key, _)| key == FRONT_DOOR_ENV));

    let words = |args: &[&str]| -> Vec<String> { args.iter().map(|a| a.to_string()).collect() };
    assert_eq!(
        direct(&words(&["pr", "status", "1"])),
        Some(Moved::new("fno-agent pr", "fno do pr"))
    );
    assert_eq!(direct(&words(&["claim", "queue", "front"])), None);
    assert_eq!(direct(&words(&["hook", "pretool"])), None);
}
