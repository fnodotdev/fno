use super::*;

fn row(id: char, extra: Value) -> String {
    let mut base = json!({
        "ts": "2026-11-02T11:00:00.5Z",
        "attempt_id": id.to_string().repeat(32),
        "task_id": "golden-x",
        "tier": "capability",
        "pass": false,
        "status": "graded",
        "reason": "secret reason words",
        "obs": {"worker": "secret-worker", "kept_transcript": "/Users/me/secret"},
        "experiment_id": "gate-main-1",
        "failure_type": "comment-noise",
        "seat": "worker",
        "bank_rev": "abc123",
    });
    for (k, v) in extra.as_object().unwrap() {
        base[k] = v.clone();
    }
    base.to_string()
}

/// Only the allowlist leaves. Free text, paths and a worded cohort stay
/// here, and a plumbing failure never reads as a failed task.
#[test]
fn event_carries_only_the_allowlist() {
    let (uuid, _, doc) = event(&serde_json::from_str(&row('a', json!({}))).unwrap()).unwrap();
    assert_eq!(uuid, "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa");
    let text = doc.to_string();
    assert!(!text.contains("secret"), "free text leaked: {text}");
    let props = &doc["properties"];
    assert_eq!(props["task"], "golden-x");
    assert_eq!(props["cohort"], "gate-main-1");
    assert_eq!(props["grade"], "fail");
    assert_eq!(props["failure_type"], "comment-noise");
    assert_eq!(props["seat"], "worker");
    assert_eq!(props["sha"], "abc123");

    let worded = row(
        'b',
        json!({"experiment_id": "my private words", "status": "infrastructure"}),
    );
    let (_, _, doc) = event(&serde_json::from_str(&worded).unwrap()).unwrap();
    assert!(doc["properties"].get("cohort").is_none());
    assert_eq!(doc["properties"]["grade"], "infrastructure");
}

/// The token env is separate from the OTLP headers, so an armed feed
/// export never carries eval rows. The kill switches are the shared
/// `forced_off`, proved in otlp_export's `resolve_gates`.
#[test]
fn resolve_stays_off_until_each_gate_opens() {
    static ENV_LOCK: std::sync::LazyLock<&'static std::sync::Mutex<()>> =
        std::sync::LazyLock::new(crate::claims::test_env_lock);
    let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let keys = [
        "FNO_CONFIG",
        "FNO_NO_CANONICAL_CONFIG",
        "FNO_GLOBAL_SETTINGS_PATH",
        "FNO_POSTHOG_PROJECT_TOKEN",
        "OTEL_SDK_DISABLED",
        "DO_NOT_TRACK",
    ];
    let saved: Vec<_> = keys.iter().map(|k| (*k, std::env::var_os(k))).collect();
    for key in keys {
        std::env::remove_var(key);
    }
    std::env::set_var("FNO_NO_CANONICAL_CONFIG", "1");
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    std::env::set_var("FNO_CONFIG", &cfg);

    std::fs::write(
        &cfg,
        "[telemetry.otlp]\nenabled = true\nendpoint = \"https://c.example\"\n",
    )
    .unwrap();
    assert!(matches!(
        resolve(dir.path()),
        Resolved::Off {
            forced_off_by: None
        }
    ));

    std::fs::write(&cfg, "[telemetry.eval_events]\nenabled = true\n").unwrap();
    // The token file default resolves against the real HOME, so the gate
    // pins token_file at an absent temp path: no run reads a live secret.
    let token_path = dir.path().join("absent-token");
    std::fs::write(
        &cfg,
        format!(
            "[telemetry.eval_events]\nenabled = true\ntoken_file = \"{}\"\n",
            token_path.display()
        ),
    )
    .unwrap();
    assert!(
        matches!(resolve(dir.path()), Resolved::Refused(ref m) if m.contains("FNO_POSTHOG_PROJECT_TOKEN"))
    );

    std::env::set_var("FNO_POSTHOG_PROJECT_TOKEN", "tok");
    match resolve(dir.path()) {
        Resolved::On(c) => assert_eq!(c.url, "https://us.i.posthog.com/batch/"),
        _ => panic!("every gate open resolves on"),
    }

    for (key, value) in saved {
        match value {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
    }
}

/// The token file arm: a 0600 file feeds the token while the env var is
/// unset, a loose mode refuses with the chmod, a rotation is picked up on
/// the next read, and the env var still wins when both hold a token.
#[test]
fn token_file_feeds_the_token_and_env_still_wins() {
    static ENV_LOCK: std::sync::LazyLock<&'static std::sync::Mutex<()>> =
        std::sync::LazyLock::new(crate::claims::test_env_lock);
    let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved = std::env::var_os("FNO_POSTHOG_PROJECT_TOKEN");
    std::env::remove_var("FNO_POSTHOG_PROJECT_TOKEN");
    let saved_cfg = std::env::var_os("FNO_CONFIG");
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let file = dir.path().join("ph-token");
    std::env::set_var("FNO_CONFIG", &cfg);

    std::fs::write(&file, "  ph-tok \n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::write(
        &cfg,
        format!(
            "[telemetry.eval_events]\nenabled = true\ntoken_file = \"{}\"\n",
            file.display()
        ),
    )
    .unwrap();
    match resolve(dir.path()) {
        Resolved::On(c) => assert_eq!(c.token, "ph-tok", "surrounding space trims"),
        _ => panic!("a 0600 token file resolves on"),
    }

    // A loose mode gates the read and names the fix.
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(
        matches!(resolve(dir.path()), Resolved::Refused(ref m) if m.contains("chmod 600")),
        "a loose token file refuses"
    );

    // The read is fresh, so a rotated token lands on the next beat.
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::write(&file, "ph-rotated\n").unwrap();
    match resolve(dir.path()) {
        Resolved::On(c) => assert_eq!(c.token, "ph-rotated"),
        _ => panic!("a rotated token file is read fresh"),
    }

    // The env var wins when both channels hold a token.
    std::env::set_var("FNO_POSTHOG_PROJECT_TOKEN", "tok");
    match resolve(dir.path()) {
        Resolved::On(c) => assert_eq!(c.token, "tok"),
        _ => panic!("the env var outranks the token file"),
    }

    if let Some(v) = saved {
        std::env::set_var("FNO_POSTHOG_PROJECT_TOKEN", v);
    }
    match saved_cfg {
        Some(v) => std::env::set_var("FNO_CONFIG", v),
        None => std::env::remove_var("FNO_CONFIG"),
    }
}
