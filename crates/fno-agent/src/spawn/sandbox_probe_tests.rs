use super::*;

/// AC7-HP: the argv carries the worker's OWN posture - a read-only
/// request probes read-only, never a hardcoded workspace-write.
#[test]
fn argv_names_the_requested_posture() {
    let argv = sandbox_argv("read-only", "on-request", Vec::new());
    assert_eq!(argv[0], "codex");
    assert_eq!(argv[1], "sandbox");
    assert!(argv.iter().any(|t| t == "sandbox_mode=\"read-only\""));
    assert!(
        !argv.iter().any(|t| t.contains("writable_roots")),
        "read-only grants no roots: {argv:?}"
    );
    let bounded = sandbox_argv("workspace-write", "never", vec!["/root".into()]);
    assert!(bounded
        .iter()
        .any(|t| t.contains("sandbox_workspace_write.writable_roots")));
    assert!(
        bounded
            .iter()
            .any(|t| t == crate::codex_posture::BOUNDED_NETWORK_OVERRIDE),
        "the probe sandbox must grant the network the worker gets: {bounded:?}"
    );
}

/// AC3-HP: whatever the wrapped child did, the probe's own process removes
/// the file. The child here writes and never runs its own rm.
#[test]
fn probe_write_removes_the_file_when_the_child_does_not() {
    let dir = std::env::temp_dir().join(format!("fno-probe-write-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("canary-left");
    let sandbox = [
        "/bin/sh".to_string(),
        "-c".to_string(),
        "printf x > \"$1\"; exit 0".to_string(),
        "sh".to_string(),
        path.display().to_string(),
    ];
    let (code, _out, _err) = probe_write(&sandbox, &path, true, &dir);
    assert_eq!(code, 0);
    assert!(
        !path.exists(),
        "the probe's own process removes what the child left behind"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
