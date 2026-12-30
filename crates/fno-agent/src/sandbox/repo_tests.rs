use super::*;
use std::process::Command;

/// A worker's commits fetch into `refs/sandbox/<id>/head` only: no host
/// branch moves, and a planted hook in the bundle's repo never runs.
#[test]
fn intake_writes_only_the_sandbox_ref_with_hooks_off() {
    let host = tempfile::tempdir().unwrap();
    let guest = tempfile::tempdir().unwrap();
    let sh = |dir: &Path, s: &str| {
        let ok = Command::new("sh")
            .arg("-c")
            .arg(s)
            .current_dir(dir)
            .status()
            .unwrap();
        assert!(ok.success(), "{s}");
    };
    sh(host.path(), "git init -q -b main && git config user.name t && git config user.email t@t && git commit -q --allow-empty -m base");
    let base = git(host.path(), &["rev-parse", "HEAD"]).unwrap();
    let main_before = git(host.path(), &["rev-parse", "refs/heads/main"]).unwrap();
    sh(guest.path(), &format!("git clone -q {} w && cd w && echo x > f && git add f && git config user.name t && git config user.email t@t && git commit -q -m work && git bundle create -q ../out.bundle {base}..HEAD", host.path().display()));
    let marker = host.path().join("hook-ran");
    sh(host.path(), &format!("mkdir -p .git/hooks && printf '#!/bin/sh\\ntouch {}\\n' > .git/hooks/reference-transaction && chmod +x .git/hooks/reference-transaction", marker.display()));
    let b = guest.path().join("out.bundle").display().to_string();
    git(
        host.path(),
        &[
            "-c",
            "core.hooksPath=/dev/null",
            "fetch",
            "-q",
            "--no-tags",
            "--no-write-fetch-head",
            &b,
            "+HEAD:refs/sandbox/w-1/head",
        ],
    )
    .unwrap();
    assert_ne!(
        git(host.path(), &["rev-parse", "refs/sandbox/w-1/head"]).unwrap(),
        base
    );
    assert_eq!(
        git(host.path(), &["rev-parse", "refs/heads/main"]).unwrap(),
        main_before
    );
    assert!(!marker.exists(), "no host hook runs on intake");
    assert!(export(
        &Engine {
            bin: "docker",
            host: None
        },
        "w",
        "w-1",
        "not-hex",
        host.path(),
        host.path()
    )
    .is_err());
}
