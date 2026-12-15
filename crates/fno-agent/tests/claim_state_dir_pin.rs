//! A fixture that pins `FNO_STATE_DIR` must also pin `FNO_CLAIMS_ROOT`.
//!
//! The claims store resolves `FNO_CLAIMS_ROOT`, then `HOME`. It never reads
//! `FNO_STATE_DIR`, and a fork of that rule would split every live claim
//! guard. A fixture that pins only the state dir lists the host's claims.

// Test harness: the child is the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use std::process::Command;

fn run(root: &std::path::Path, home: &std::path::Path, args: &[&str]) -> std::process::Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_fno-agent"));
    cmd.envs(fno_agent::test_run::self_owner_env());
    cmd.arg("claim")
        .args(args)
        .env("FNO_STATE_DIR", root.join("state"))
        .env("FNO_CLAIMS_ROOT", root)
        .env("HOME", home);
    cmd.output().expect("run claim")
}

#[test]
fn a_pinned_fixture_reads_back_its_own_claim_and_none_from_home() {
    let base = std::env::temp_dir().join(format!("x84e7-{}", std::process::id()));
    let root = base.join("root");
    let home = base.join("home");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&home).unwrap();

    let decoy = run(
        &home,
        &home,
        &["acquire", "node:x-decoy", "--holder", "decoy:h"],
    );
    assert!(decoy.status.success(), "{decoy:?}");
    let wrote = run(
        &root,
        &home,
        &["acquire", "node:x-84e7", "--holder", "fixture:h"],
    );
    assert!(wrote.status.success(), "{wrote:?}");

    let listed = run(
        &root,
        &home,
        &["list", "--json", "--include-stale", "--prefix", "node:"],
    );
    assert!(listed.status.success(), "{listed:?}");
    let out = String::from_utf8_lossy(&listed.stdout);
    assert!(
        out.contains("node:x-84e7"),
        "the fixture reads back its claim: {out}"
    );
    assert!(
        !out.contains("node:x-decoy"),
        "HOME's store stays out of a pinned fixture: {out}"
    );
    let _ = std::fs::remove_dir_all(&base);
}
