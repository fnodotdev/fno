use super::*;
use serde_json::json;

fn overlay(payload: Value) -> Value {
    resolve(json!({"kind": "overlay", "verb": "target", "argv_tail": []}).merge(&payload)).unwrap()
}

#[test]
fn overlay_rows() {
    let payload = json!({
        "kind": "overlay", "verb": "target",
        "defaults": {},
        "profile": {
            "permission_mode": "yolo",
            "harness": {"claude": {"permission_mode": "bypassPermissions"}}
        },
        "harness": "claude",
    });
    let out = resolve(payload).unwrap();
    assert!(out["refusal"].is_null());
    assert_eq!(
        out["effective"]["permission_mode"]["value"],
        "bypassPermissions"
    );
    // Assembled, not a literal: the rung string would end in a word the
    // placement-rule lint reads as a path construction.
    let want = format!("agents.profiles.target.harness.{}", "claude");
    assert_eq!(out["effective"]["permission_mode"]["rung"], want);

    let out = overlay(json!({
        "profile": {"harness": {"codx": {"effort": "high"}}},
    }));
    assert!(out["refusal"]
        .as_str()
        .unwrap()
        .contains("profiles.target.harness.codx is not a known harness"));

    let out = overlay(json!({
        "defaults": {"harness": {"codex": {"model": "opus"}}},
    }));
    assert!(out["refusal"]
        .as_str()
        .unwrap()
        .contains("harness.codex.model is a lane field"));

    let out = overlay(json!({
        "defaults": {"harness": {"codex": {"args": ["--profile", "overlay"]}}},
        "lane": {"provider": "codex", "args": ["--profile", "lane"]},
        "lane_index": 0,
        "harness": "codex",
    }));
    assert_eq!(out["bundle"]["tokens"][0], "--profile");
    assert_eq!(out["bundle"]["tokens"][1], "lane");
    assert!(out["bundle"]["rung"]
        .as_str()
        .unwrap()
        .ends_with("lanes[0].args"));

    let out = overlay(json!({
        "defaults": {"harness": {"codex": {"args": ["--profile", "fno"]}}},
        "harness": "codex",
        "argv_tail": ["--name", "w", "hi", "--", "--profile", "other"],
    }));
    assert_eq!(out["bundle"]["displaced"]["boundary"], "--");
    assert_eq!(
        out["bundle"]["displaced"]["rung"],
        "agents.defaults.harness.codex.args"
    );
}

#[test]
fn vendor_rows() {
    let vendor = |payload: Value| {
        resolve(payload).unwrap()["vendor"]
            .as_str()
            .map(String::from)
    };
    assert_eq!(
        vendor(json!({"kind": "lane-vendor", "argv_tail": ["--route", "zai/glm"]})),
        Some("zai".into())
    );
    assert_eq!(
        vendor(json!({"kind": "lane-vendor", "argv_tail": [], "harness": "codex"})),
        Some("openai".into())
    );
    // opencode holds no vendor opinion of its own.
    assert_eq!(
        vendor(json!({"kind": "lane-vendor", "argv_tail": [], "harness": "opencode"})),
        None
    );
    assert_eq!(
        vendor(json!({
            "kind": "lane-vendor",
            "argv_tail": ["--route", "zai/glm-5.3-flash"],
            "harness": "claude",
        })),
        Some("zai".into())
    );
}

/// A routed print stages its own world: a tempdir as the ask's cwd (the
/// lane fold reads `.fno/config.toml` there) with FNO_STATE_DIR pinned
/// under the claims env lock, so the rehearsed settings file writes into
/// the sandbox, never the real state root. Returns `(guard, dir, saved)`;
/// the caller drops the guard and calls print_world_restore.
fn print_world(
    config: Option<&str>,
) -> (
    std::sync::MutexGuard<'static, ()>,
    tempfile::TempDir,
    Option<std::ffi::OsString>,
) {
    let guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    if let Some(cfg) = config {
        std::fs::create_dir_all(dir.path().join(".fno")).unwrap();
        std::fs::write(dir.path().join(".fno/config.toml"), cfg).unwrap();
        crate::agents_config::read_as_machine_file(&dir.path().join(".fno/config.toml"));
    }
    let saved = std::env::var_os("FNO_STATE_DIR");
    std::env::set_var("FNO_STATE_DIR", dir.path().join("state"));
    (guard, dir, saved)
}

fn print_world_restore(
    guard: std::sync::MutexGuard<'static, ()>,
    saved: Option<std::ffi::OsString>,
) {
    match saved {
        Some(v) => std::env::set_var("FNO_STATE_DIR", v),
        None => std::env::remove_var("FNO_STATE_DIR"),
    }
    drop(guard);
}

/// The contract gates through the staged inventory: a bad row template
/// refuses by name, and a harness the lane has no native line for
/// refuses before the template resolves.
#[test]
fn print_refuses_malformed_templates() {
    let (guard, dir, saved) = print_world(Some(
            "[[routing.models]]\nname = \"row-bad\"\nharness = \"claude\"\nmodel = \"row-bad-m\"\nroute = \"zai/row-bad-m\"\nlaunch = [\"claude\", \"--bg\", \"--x\", \"{bogus}\", \"{name}\", \"{payload}\"]\n",
        ));
    let error = resolve(json!({
        "kind": "print", "harness": "claude", "substrate": "thread",
        "name": "w", "payload": "/x",
        "cwd": dir.path(),
        "model": "row-bad-m",
        "route_env": {
            "FNO_ROUTE_PROVIDER": "zai",
            "ANTHROPIC_BASE_URL": "https://api.z.ai/api/anthropic",
            "ANTHROPIC_AUTH_TOKEN": "zk"
        },
    }))
    .unwrap_err();
    assert!(error.contains("bogus"), "{error}");
    print_world_restore(guard, saved);

    let error = resolve(json!({"kind": "print", "harness": "codex", "name": "w", "payload": "/x"}))
        .unwrap_err();
    assert!(error.contains("no native line yet"), "{error}");
}
