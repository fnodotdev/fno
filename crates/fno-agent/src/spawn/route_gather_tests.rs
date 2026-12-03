use super::*;
use std::path::PathBuf;

fn sandbox(name: &str) -> PathBuf {
    let tmp = std::env::temp_dir().join(format!("route-gather-{}-{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(tmp.join(".fno")).unwrap();
    tmp
}

/// The gather modes run hermetic only under an env pin; these tests take
/// the claims env lock (one env-mutating suite at a time).
fn lock() -> std::sync::MutexGuard<'static, ()> {
    crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

type Saved = Vec<(&'static str, Option<std::ffi::OsString>)>;

fn pinned_sandbox(
    name: &str,
    config: &str,
) -> (std::sync::MutexGuard<'static, ()>, PathBuf, Saved) {
    let guard = lock();
    let tmp = sandbox(name);
    std::fs::write(tmp.join(".fno/config.toml"), config).unwrap();
    // Config-path pins only, snapshot-then-restore: the state roots are
    // the world every sibling test resolves through, and a test that
    // moves them (set, removal or restore) sends that sibling down a
    // branch its assertions refuse.
    let saved: Saved = vec![
        (
            "FNO_GLOBAL_SETTINGS_PATH",
            std::env::var_os("FNO_GLOBAL_SETTINGS_PATH"),
        ),
        ("CODEX_HOME", std::env::var_os("CODEX_HOME")),
    ];
    std::env::set_var("FNO_GLOBAL_SETTINGS_PATH", tmp.join("absent-global.json"));
    (guard, tmp, saved)
}

/// Restore the pins pinned_sandbox (and the CODEX_HOME seed) snapshot.
fn clear_sandbox_env(saved: Saved) {
    for (key, value) in saved {
        match value {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
    }
}

#[test]
fn dispatch_model_precedence_chain_ac8_hp() {
    let payload = json!({
        "mode": "dispatch_model",
        "task_difficulty": "HIGH",
        "plan_model": "fallback-m",
    });
    let (guard, tmp, saved) = pinned_sandbox("dispatch-precedence", "");
    // The tier leg consults the codex catalog when it resolves a codex
    // model; a seeded empty catalog keeps the chain free of the
    // catalog-unreadable notice this sandbox cannot fetch.
    let codex_home = tmp.join("codex-home");
    std::fs::create_dir_all(&codex_home).unwrap();
    std::fs::write(codex_home.join("models_cache.json"), r#"{"models": []}"#).unwrap();
    std::env::set_var("CODEX_HOME", &codex_home);
    let out = run_mode(&payload, &tmp);
    assert_eq!(out["source"], "task-difficulty(high)");
    // The chain carries the tier leg's own head vocabulary.
    assert_eq!(out["chain"][0], "tier(high)");
    // A plan pin outranks a plan difficulty but not the task rungs.
    let out = run_mode(
        &json!({"mode": "dispatch_model", "plan_model": "pm", "plan_difficulty": "low"}),
        &tmp,
    );
    assert_eq!(out["source"], "plan-default");
    let out = run_mode(&json!({"mode": "dispatch_model"}), &tmp);
    assert_eq!(out["source"], "provider-default(no-difficulty)");
    drop(guard);
    clear_sandbox_env(saved);
}

#[test]
fn lane_axes_admit_exactly_one_declared_row() {
    let (guard, tmp, saved) = pinned_sandbox(
            "lane-axes",
            "[[routing.models]]\nname = \"t-lane\"\nharness = \"claude\"\nmodel = \"tm-1\"\nroute = \"tp/tm-1\"\n",
        );
    let row = lane_for_axes("tp", "tm-1", &tmp).expect("the one row matches");
    assert_eq!(row["name"], json!("t-lane"));
    assert_eq!(row["vendor"], json!("tp"));
    assert!(
        lane_for_axes("tp", "absent-model", &tmp).is_none(),
        "no exactly-one match answers None"
    );
    drop(guard);
    clear_sandbox_env(saved);
}

#[test]
fn unparseable_config_answers_empty_ac8_err() {
    let (guard, tmp, saved) = pinned_sandbox("unparseable", "not [ valid {{{{");
    let inv = run_mode(&json!({"mode": "inventory"}), &tmp);
    let pol = run_mode(&json!({"mode": "policy"}), &tmp);
    drop(guard);
    clear_sandbox_env(saved);
    assert_eq!(inv["declared"], json!(false));
    assert_eq!(inv["objective"], "cheapest-that-clears");
    // An unparseable config degrades to the BUILT-IN rows (a tier
    // request stays answerable); declared stays false.
    assert!(
        inv["rows"].as_array().is_some_and(|rows| !rows.is_empty()),
        "the built-in rows answer an unreadable config"
    );
    assert_eq!(pol["enforce_inventory"], json!(false));
    assert_eq!(pol["operator_access"], "unknown");
}

#[test]
fn lanes_source_names_the_project_layer_and_the_overridden_global() {
    let (guard, tmp, saved) = pinned_sandbox(
        "lanes-source-two-layer",
        "[agents.profiles.target]\nlanes = [\"claude-opus-5-5\"]\n",
    );
    std::fs::write(
        tmp.join("config.toml"),
        "[agents.profiles.target]\nlanes = [\"zai-flash\"]\n",
    )
    .unwrap();
    let out = lanes_source_for(&tmp, "agents.profiles.target");
    assert_eq!(
        out["from"],
        json!(tmp.join(".fno/config.toml").display().to_string())
    );
    assert_eq!(
        out["overrides"],
        json!([tmp.join("config.toml").display().to_string()])
    );
    drop(guard);
    clear_sandbox_env(saved);
}

#[test]
fn lanes_source_names_a_single_layer_with_no_override_clause() {
    let (guard, tmp, saved) = pinned_sandbox("lanes-source-single-layer", "not [ valid {{{{");
    std::fs::write(
        tmp.join("config.toml"),
        "[agents.profiles.target]\nlanes = [\"zai-flash\"]\n",
    )
    .unwrap();
    let out = lanes_source_for(&tmp, "agents.profiles.target");
    assert_eq!(
        out["from"],
        json!(tmp.join("config.toml").display().to_string())
    );
    assert_eq!(out["overrides"], json!([]));
    drop(guard);
    clear_sandbox_env(saved);
}

#[test]
fn lanes_source_answers_empty_when_no_lane_carrier_exists() {
    // No lanes anywhere: the profile carries only scalars. A bare rung
    // names no command at all and answers the same empty shape.
    let (guard, tmp, saved) = pinned_sandbox(
        "lanes-source-no-lanes",
        "[agents.profiles.target]\neffort = \"high\"\n",
    );
    let out = lanes_source_for(&tmp, "agents.profiles.target");
    assert_eq!(out, json!({}));
    let out = lanes_source_for(&tmp, "agents.profiles");
    assert_eq!(out, json!({}));
    drop(guard);
    clear_sandbox_env(saved);
}
