//! The verify command's user-visible surface: exit codes and the exact message
//! text the retired Python verify_cmd printed, pinned against the worker
//! lane body so the strings cannot drift silently.

// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use std::path::PathBuf;

mod common;

/// The lane bodies this file spawns now ride a re-exec of the test binary
/// itself (the bins are gone); the dispatch gate keeps it a no-op in a
/// normal run. See tests/common/mod.rs.
#[test]
fn lane_child_entry() {
    let Some((which, argv)) = common::lane_child_entry_dispatch() else {
        return;
    };
    match which.as_str() {
        "daemon" => fno_agent::entry::daemon_main(argv),
        "worker" => fno_agent::entry::worker_main(argv),
        other => panic!("unknown lane child role: {other}"),
    }
}

fn repo_paths_sh() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts/lib/paths.sh")
        .canonicalize()
        .expect("scripts/lib/paths.sh exists in the checkout")
}

fn run_verify(args: &[&str]) -> (i32, String, String) {
    // The dispatch reads the lane argv from the gate env, so the verify
    // path must ride inside it; args appended to the harness command line
    // never reach the worker body, which then falls back to the repo's own
    // paths.sh and reports a false in-sync.
    let mut child_argv: Vec<&str> = vec!["--paths-exec", "verify"];
    child_argv.extend_from_slice(args);
    let out = common::lane_child_command("worker", &child_argv)
        .output()
        .expect("worker lane runs");
    (
        out.status.code().unwrap_or(1),
        String::from_utf8_lossy(&common::lane_child_stdout(&out.stdout)).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn verify_surface_messages() {
    // Sync: stdout names the schema hash and exits 0.
    let path = repo_paths_sh();
    let (code, stdout, stderr) = run_verify(&[path.to_str().unwrap()]);
    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(
        stdout.starts_with("paths.sh is in sync with schema (hash: ") && stdout.ends_with("...)\n"),
        "unexpected sync line: {stdout:?}"
    );

    // Mismatch: the exact Python-shaped block on stderr, exit 1.
    let mutated =
        std::env::temp_dir().join(format!("fno-verify-surface-{}.sh", std::process::id()));
    std::fs::copy(&path, &mutated).unwrap();
    let mut content = std::fs::read_to_string(&mutated).unwrap();
    content.push_str("\n# INJECTED_MUTATION\n");
    std::fs::write(&mutated, &content).unwrap();
    let (code, stdout, stderr) = run_verify(&[mutated.to_str().unwrap()]);
    assert_eq!(code, 1, "stdout: {stdout}");
    assert!(stdout.is_empty());
    assert!(stderr.starts_with("--- expected (from schema)\n+++ checked-in\nschema hash:  "));
    assert!(stderr.contains("\nfile hash:    "));
    assert!(stderr.ends_with(
        "\n\nHashes differ. Regenerate with:\n  fno config doctor --paths emit-shell\n"
    ));

    // Missing file: the regen hint on stderr, exit 1.
    let missing = std::env::temp_dir().join("fno-verify-surface-does-not-exist.sh");
    let (code, _, stderr) = run_verify(&[missing.to_str().unwrap()]);
    assert_eq!(code, 1);
    assert!(
        stderr
            .ends_with(" does not exist. Generate it with: fno config doctor --paths emit-shell\n"),
        "unexpected missing-file text: {stderr:?}"
    );
}
