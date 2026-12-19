use super::*;

fn resolve(explicit: Option<&str>, env: Value) -> Value {
    let mut payload = json!({});
    if let Some(e) = explicit {
        payload["explicit"] = json!(e);
    } else {
        payload["explicit"] = Value::Null;
    }
    payload["env"] = env;
    resolve_mode(&payload)
}

#[test]
fn explicit_wins_and_empty_refuses() {
    assert_eq!(resolve(Some("codex"), json!({}))["source"], "explicit");
    let refused = resolve(Some("   "), json!({}));
    assert_eq!(
        refused["refusal"],
        "--harness must not be empty".to_string()
    );
}

#[test]
fn inference_folds_markers_and_never_guesses() {
    let one = resolve(None, json!({"CODEX_THREAD_ID": "th_golden"}));
    assert_eq!(one["harness"], "codex");
    assert_eq!(one["source"], "harness-inferred");
    // CLAUDECODE alone is not a competing family; the thread id leads.
    let mixed = resolve(
        None,
        json!({"CODEX_THREAD_ID": "th_golden", "CLAUDECODE": "1"}),
    );
    assert_eq!(mixed["harness"], "codex");
    // Two families carrying ids ARE a contradiction: nothing answers.
    let bad = resolve(
        None,
        json!({
            "CODEX_THREAD_ID": "th_golden",
            "CLAUDE_CODE_SESSION_ID": "ses_golden"
        }),
    );
    assert_eq!(bad["harness"], "claude");
    assert_eq!(bad["source"], "builtin-default");
    assert_eq!(resolve(None, json!({}))["source"], "builtin-default");
}

#[test]
fn configured_reads_the_stage_table_over_the_legacy_key() {
    let tmp = std::env::temp_dir().join(format!("dispatch-harness-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::write(
            tmp.join("config.toml"),
            "[dispatch]\nharness = \"codex\"\n\n[agents.profiles.target]\nprovider = \"opencode\"\nroute = \"zai/glm-5.3\"\n",
        )
        .unwrap();
    let payload = json!({"mode": "configured", "command": "target", "cwd": tmp.to_str().unwrap()});
    let _guard = crate::claims::test_env_lock();
    std::env::set_var("FNO_CONFIG", tmp.join("config.toml"));
    let answer = configured_mode(&payload);
    std::env::remove_var("FNO_CONFIG");
    assert_eq!(answer["harness"], "opencode");
    assert_eq!(answer["route"], "zai/glm-5.3");
    let note = answer["note"].as_str().unwrap();
    assert!(note.contains("dispatch.harness='codex' ignored"), "{note}");
    assert!(
        note.contains("agents.profiles.target.provider='opencode' is the home"),
        "{note}"
    );
    let _ = std::fs::remove_dir_all(&tmp);
}
