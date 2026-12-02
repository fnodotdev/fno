use super::*;

#[test]
fn the_config_rank_and_the_default_rank_resolve() {
    let no_config = |_keys: &[&str]| -> Option<Value> { None };
    let no_env = |_name: &str| -> Option<String> { None };
    let (armed, rank) = think_spawn_resolve_with(&no_env, &no_config);
    assert!(!armed);
    assert_eq!(rank, "default");
    let enabled = |keys: &[&str]| -> Option<Value> {
        if keys == ["think_spawn", "enabled"] {
            Some(Value::Bool(true))
        } else {
            None
        }
    };
    let (armed, rank) = think_spawn_resolve_with(&no_env, &enabled);
    assert!(armed);
    assert_eq!(rank, "config");
    // The autonomy panic switch outranks the env override.
    let autonomy_off = |keys: &[&str]| -> Option<Value> {
        if keys == ["autonomy", "enabled"] {
            Some(Value::Bool(false))
        } else {
            None
        }
    };
    let get = |name: &str| -> Option<String> {
        if name == ENV_OVERRIDE {
            Some("1".into())
        } else {
            None
        }
    };
    let (armed, rank) = think_spawn_resolve_with(&get, &autonomy_off);
    assert!(!armed);
    assert_eq!(rank, "autonomy");
}

#[test]
fn the_birth_hook_door_refuses_a_malformed_argv() {
    let argv = |parts: &[&str]| -> Vec<String> { parts.iter().map(|s| s.to_string()).collect() };
    assert_eq!(run_birth_hook(&argv(&["--node-id", "ab-1"])), 2);
    assert_eq!(run_birth_hook(&argv(&["--graph", "/tmp/g.db"])), 2);
    assert_eq!(
        run_birth_hook(&argv(&["--graph", "/tmp/g.db", "--bogus"])),
        2
    );
    assert_eq!(
        run_birth_hook(&argv(&["--graph", "/tmp/g.db", "--node-id", "ab-1"])),
        0
    );
    assert_eq!(
        run_birth_hook(&argv(&[
            "--graph",
            "/tmp/g.db",
            "--node-id",
            "ab-1",
            "--events-path",
            "/tmp/ev.jsonl",
        ])),
        0
    );
}
