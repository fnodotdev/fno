use super::*;

/// The run argv carries every isolation flag and no bind or socket; a
/// devcontainer with a host key refuses by key name; JSONC comments and
/// an image source read through.
#[test]
fn run_argv_isolates_and_devcontainer_refuses_host_keys() {
    let argv = run_argv("w-1", "img", "l", "p").join(" ");
    for flag in [
        "--network none",
        "--cap-drop ALL",
        "no-new-privileges",
        "--user 1000:1000",
    ] {
        assert!(argv.contains(flag), "{flag}: {argv}");
    }
    for bad in ["-v ", "--volume", "--mount", "docker.sock", "--privileged"] {
        assert!(!argv.contains(bad), "{bad}: {argv}");
    }
    assert!(Provider::Apple
        .engine()
        .unwrap_err()
        .0
        .contains("apple/container"));
    assert_eq!(
        Provider::parse("podman").map(Provider::as_str),
        Some("podman")
    );
    assert_eq!(Provider::parse("nope"), None);
    // AC9-EDGE: an unsafe host value refuses; a forwarding config names
    // the line; a remote engine carries the host on every call.
    for bad in [
        "host",
        "ssh://-oProxyCommand=x",
        "ssh://a b",
        "ssh://u@h:0",
        "ssh://u@h:99999",
        "ssh://h;rm",
        "ssh://$(x)",
    ] {
        assert!(SshHost::parse(bad).is_err(), "{bad}");
    }
    let h = SshHost::parse("ssh://runner@localhost:2222").unwrap();
    assert_eq!((h.dest(), h.port), ("runner@localhost".into(), Some(2222)));
    assert_eq!(
        forwarding("user x\nforwardagent yes\n").as_deref(),
        Some("forwardagent yes")
    );
    assert_eq!(forwarding("forwardagent no\nport 22\n"), None);
    let remote = Engine {
        bin: "podman",
        host: Some("ssh://u@h"),
    };
    let argv: Vec<String> = remote
        .cmd(&["ps"])
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(argv, ["--url", "ssh://u@h", "ps"]);
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("devcontainer.json");
    std::fs::write(&f, "{ // c\n \"image\": \"debian:12\" /* x */ }").unwrap();
    assert_eq!(
        devcontainer_image(&f, dir.path()).unwrap(),
        DevcontainerImage::Pull("debian:12".into())
    );
    for key in REFUSED_KEYS {
        std::fs::write(&f, format!("{{\"image\": \"a\", \"{key}\": \"touch /x\"}}")).unwrap();
        assert!(devcontainer_image(&f, dir.path())
            .unwrap_err()
            .0
            .contains(key));
    }
}
