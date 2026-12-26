use super::*;
use crate::claims::EnvVarGuard;

/// Without a record the sandbox and folder of the last turn count, and nothing
/// of what the row says. A store or a file that does not answer changes nothing:
/// the thread is refused.
#[test]
fn a_session_without_a_record_has_the_access_of_its_last_turn() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let root = tempfile::tempdir().unwrap();
    let at = |name: &str| root.path().join(name);
    let _state = EnvVarGuard::set("FNO_STATE_DIR", root.path().to_str().unwrap());
    let _codex = EnvVarGuard::set("CODEX_HOME", at("codex").to_str().unwrap());
    let sessions = at("codex/sessions/2026/12/26");
    std::fs::create_dir_all(&sessions).unwrap();
    let save = |line: serde_json::Value| {
        let file = sessions.join("rollout-2026-12-26T01-00-00-thread-a.jsonl");
        std::fs::write(file, format!("{line}\n")).unwrap();
    };
    let folder = at("w").to_string_lossy().into_owned();
    let turn = |policy: &str| {
        json!({"type": "turn_context", "payload": {
            "cwd": folder, "sandbox_policy": {"type": policy}}})
    };
    let row = |mode: &str| RegistryEntry {
        cwd: "/another".to_string(),
        requested_permission_mode: Some(mode.to_string()),
        granted_writable_roots: vec!["/more".to_string()],
        harness_args: vec!["--add-dir".to_string(), "/more".to_string()],
        ..Default::default()
    };
    let (full, bounded) = ("danger-full-access:never", "workspace-write:never");

    for (policy, says) in [
        ("danger-full-access", bounded),
        ("workspace-write", full),
        ("read-only", full),
    ] {
        save(turn(policy));
        let settled = settle(&row(says), "thread-a").unwrap();
        assert_eq!(settled.basis, Basis::CodexFile);
        assert_eq!(settled.row.sandbox_posture.as_deref(), Some(policy));
        assert_eq!(settled.row.requested_permission_mode, None);
        assert_eq!(settled.row.cwd, folder);
        assert_eq!(super::folder("thread-a", "/another"), Ok(folder.clone()));
        assert!(settled.row.harness_args.is_empty());
        let roots = &settled.row.granted_writable_roots;
        assert!(!roots.contains(&"/more".to_string()), "{roots:?}");
    }
    save(turn("a-later-word"));
    let refused = settle(&row(full), "thread-a");
    assert_eq!(refused.err(), Some(ACCESS_UNREAD));
    save(json!({"type": "session_meta", "payload": {"cwd": folder}}));
    let settled = settle(&row(full), "thread-a").unwrap();
    assert_eq!(settled.basis, Basis::NoTurnYet);
    assert_eq!(settled.row.cwd, folder);
    assert!(!entry_posture_is_full_access(&settled.row));

    std::fs::create_dir_all(at("trust")).unwrap();
    std::fs::write(at("trust/trust.db"), "not a store").unwrap();
    let refused = settle(&row(full), "thread-a");
    assert_eq!(refused.err(), Some(RECORD_UNREAD));
}
