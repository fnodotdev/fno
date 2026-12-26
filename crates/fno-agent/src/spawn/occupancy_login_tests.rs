use super::*;

#[test]
fn login_shell_shapes_match() {
    assert!(is_login_shell(&["-/bin/zsh", "-l"]));
    assert!(is_login_shell(&["/bin/zsh", "--login"]));
    assert!(is_login_shell(&["-/bin/bash"]));
    assert!(!is_login_shell(&["/bin/zsh"]));
    assert!(!is_login_shell(&[
        "/bin/bash",
        "-c",
        "source ~/snapshots/x"
    ]));
    assert!(!is_login_shell(&[]));
    assert!(!is_login_shell(&[
        "/usr/libexec/fno",
        "agent",
        "internal",
        "runtime",
        "worker",
        "--pane"
    ]));
}

#[test]
fn quiet_active_and_unreadable_ttys_decide() {
    let (verdict, reason) = decide(false, Some(145_000), "ttys045").unwrap();
    assert_eq!(verdict, "inert");
    assert!(reason.contains("quiet 40h"), "{reason}");
    assert!(reason.contains("ttys045"));

    let (verdict, reason) = decide(false, Some(3_600), "ttys046").unwrap();
    assert_eq!(verdict, "holds");
    assert!(reason.contains("active 1h ago"), "{reason}");

    let (verdict, reason) = decide(false, None, "").unwrap();
    assert_eq!(verdict, "holds");
    assert_eq!(reason, "login shell: tty unreadable");
}
