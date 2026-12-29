use super::*;
use tempfile::TempDir;

fn tmp(status: &str) -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(format!("{status}.hooks.json"));
    (dir, path)
}

/// AC1-ERR: a malformed file is refused with the parse position, and the
/// bytes on disk are untouched afterward.
#[test]
fn ac1_err_malformed_refused_and_preserved() {
    let (_dir, path) = tmp("ac1");
    let broken = "{\"other-plugin\":BROKEN USER CONFIG";
    std::fs::write(&path, broken).unwrap();
    let adapter = Path::new("/tmp/fake/adapter.sh");
    let err = install(&path, adapter, None, None).expect_err("malformed must refuse");
    assert!(err.contains("line 1"), "refusal names position: {err}");
    assert_eq!(std::fs::read(&path).unwrap(), broken.as_bytes());
}

/// AC3-ERR: no resolvable adapter reads stop=unverifiable and never
/// installed.
#[test]
fn ac3_err_stop_unverifiable_without_adapter() {
    let (_dir, path) = tmp("ac3");
    std::fs::write(
        &path,
        r#"{"footnote": {"Stop": [{"type": "command", "command": "/any.sh", "timeout": 60}]}}"#,
    )
    .unwrap();
    let s = status(&path, None, None, None);
    assert_eq!(s.stop, "unverifiable");
    assert!(!s.installed);
}

/// A footnote handler whose script is gone (an archived worktree) blocks
/// `installed`, and the next install drops it and replaces a live copy of
/// the same script from an older checkout. Live handlers on a path with a
/// space survive, and so does a dead foreign one.
#[test]
fn dead_footnote_handlers_block_installed_and_are_pruned() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hooks.json");
    let hooks = dir.path().join("Jane Doe/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let adapter = hooks.join("footnote-agy-target-stop-hook.sh");
    let team = hooks.join("agy-team-inject.sh");
    let pretool = hooks.join("agy-pretool.sh");
    let old_guard = hooks.join("agy-lead-guard.sh");
    let older = dir.path().join("older-tree/hooks/agy-team-inject.sh");
    std::fs::create_dir_all(older.parent().unwrap()).unwrap();
    for p in [&adapter, &team, &older] {
        std::fs::write(p, "#!/usr/bin/env bash\n").unwrap();
    }
    for p in [&pretool, &old_guard] {
        std::fs::write(p, "#!/usr/bin/env bash\n").unwrap();
    }
    let gone = dir.path().join("archived-worktree/hooks/agy-old-inject.sh");
    let data = json!({
        "other": {"Stop": [{"type": "command", "command": gone.display().to_string()}]},
        "footnote": {
            "Stop": [{"type": "command", "command": adapter.display().to_string()}],
            "PreInvocation": [
                {"type": "command", "command": gone.display().to_string()},
                {"type": "command", "command": older.display().to_string()},
                {"type": "command", "command": team.display().to_string()}
            ],
            "PreToolUse": [{"matcher": "*", "hooks": [{"type": "command", "command": gone.display().to_string()}, {"type": "command", "command": old_guard.display().to_string()}]}]
        }
    });
    std::fs::write(&path, data.to_string()).unwrap();
    let before = status(&path, Some(&adapter), Some(&team), None);
    assert_eq!(before.dead, 2);
    assert_eq!(
        before.superseded, 1,
        "the older live copy runs beside the new one"
    );
    assert!(!before.installed, "a dead handler is not installed");
    let receipt = install(&path, &adapter, Some(&team), Some(&pretool)).expect("install");
    assert!(receipt.note.contains("pruned 4"), "{}", receipt.note);
    let after = status(&path, Some(&adapter), Some(&team), Some(&pretool));
    assert_eq!((after.dead, after.superseded), (0, 0));
    assert!(after.installed);
    assert_eq!(after.guard, "matches", "the pretool shim registers");
    let data: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let pre = data["footnote"]["PreInvocation"].as_array().unwrap();
    assert_eq!(pre.len(), 1);
    assert_eq!(pre[0]["command"], team.display().to_string());
    let groups = data
        .get("footnote")
        .and_then(|f| f.get("PreToolUse"))
        .and_then(Value::as_array)
        .unwrap();
    assert_eq!(
        groups.len(),
        1,
        "exactly one PreToolUse group after the install"
    );
    let hook_command = groups
        .first()
        .and_then(|g| g.get("hooks"))
        .and_then(Value::as_array)
        .and_then(|h| h.first())
        .and_then(|c| c.get("command"))
        .and_then(Value::as_str)
        .unwrap();
    assert_eq!(
        hook_command,
        pretool.display().to_string(),
        "the one group points at the pretool shim"
    );
    assert!(
        !serde_json::to_string(data.get("footnote").unwrap())
            .unwrap()
            .contains("agy-lead-guard.sh"),
        "the old guard registration is gone"
    );
    assert_eq!(
        data["other"]["Stop"][0]["command"],
        gone.display().to_string(),
        "foreign namespace untouched"
    );
    // Uninstall drops footnote's namespace and leaves the foreign one.
    assert!(uninstall(&path).unwrap());
    assert!(!uninstall(&path).unwrap());
    let left: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(left.get("footnote").is_none() && left.get("other").is_some());
}

/// The per-turn session-state shims register beside the handlers that
/// own their events: PreInvocation is agy's turn start, and the Stop
/// shim joins the stop adapter in the Stop list (the decision contract
/// stays with the adapter; the shim only reports). Append-once across
/// installs, and an older copy of a shim counts superseded.
#[test]
fn session_state_shims_register_once_on_both_events() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hooks.json");
    let stage = dir.path().join("stage").join("hooks");
    std::fs::create_dir_all(&stage).unwrap();
    let adapter = stage.join("footnote-agy-target-stop-hook.sh");
    let pre_state = stage.join("agy-session-state-pre-invocation.sh");
    let stop_state = stage.join("agy-session-state-stop.sh");
    let pre_using_fno = stage.join("agy-using-fno-pre-invocation.sh");
    for p in [&adapter, &pre_state, &stop_state, &pre_using_fno] {
        std::fs::write(p, "#!/usr/bin/env bash\n").unwrap();
    }
    install(&path, &adapter, None, None).expect("install");
    install(&path, &adapter, None, None).expect("second install");
    let data: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let stop = data["footnote"]["Stop"].as_array().unwrap();
    let stop_cmds: Vec<&str> = stop
        .iter()
        .map(|h| h["command"].as_str().unwrap())
        .collect();
    assert_eq!(
        stop_cmds,
        vec![
            adapter.display().to_string(),
            stop_state.display().to_string()
        ],
        "the stop shim joins the adapter, once"
    );
    let pre = data["footnote"]["PreInvocation"].as_array().unwrap();
    let pre_cmds: Vec<&str> = pre.iter().map(|h| h["command"].as_str().unwrap()).collect();
    assert_eq!(
        pre_cmds,
        vec![
            pre_state.display().to_string(),
            pre_using_fno.display().to_string()
        ]
    );
    // An older stage's copy of a shim runs beside the new one and reads
    // superseded, the same contract the reporter and team scripts carry.
    let older_pre = dir
        .path()
        .join("older/hooks/agy-session-state-pre-invocation.sh");
    std::fs::create_dir_all(older_pre.parent().unwrap()).unwrap();
    std::fs::write(&older_pre, "#!/usr/bin/env bash\n").unwrap();
    let data = json!({
        "footnote": {"PreInvocation": [
            {"type": "command", "command": older_pre.display().to_string()}
        ]}
    });
    std::fs::write(&path, data.to_string()).unwrap();
    let s = status(&path, Some(&adapter), None, None);
    assert_eq!(s.superseded, 1, "the older shim copy reads superseded");
}
