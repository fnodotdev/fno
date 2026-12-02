use super::*;

static ENV_LOCK: std::sync::LazyLock<&'static std::sync::Mutex<()>> =
    std::sync::LazyLock::new(crate::claims::test_env_lock);

/// Snapshot the vars the gate chain reads, so a test can set and restore
/// them without leaking state to a parallel test.
fn hermetic_env() -> Vec<(&'static str, Option<std::ffi::OsString>)> {
    [
        "FNO_CONFIG",
        "FNO_NO_CANONICAL_CONFIG",
        "FNO_GLOBAL_SETTINGS_PATH",
        "FNO_OTLP_HEADERS",
        "FNO_TEST_OTLP_HEADERS",
        "OTEL_SDK_DISABLED",
        "DO_NOT_TRACK",
    ]
    .iter()
    .map(|k| (*k, std::env::var_os(k)))
    .collect()
}

fn restore_env(saved: &[(&'static str, Option<std::ffi::OsString>)]) {
    for (k, v) in saved {
        match v {
            Some(v) => std::env::set_var(k, v),
            None => std::env::remove_var(k),
        }
    }
}

/// Write a config file and point $FNO_CONFIG at it: the sole candidate
/// when set, read as-is.
fn write_cfg(dir: &Path, toml: &str) {
    std::fs::write(dir.join("config.toml"), toml).unwrap();
    std::env::set_var("FNO_CONFIG", dir.join("config.toml"));
}

/// The gate chain decides in a fixed order: kill switches first, then
/// the enabled flag, then endpoint shape, then headers. Every refusal
/// names what it read; every kill switch outranks the config file.
#[test]
fn resolve_gates() {
    let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved = hermetic_env();
    std::env::set_var("FNO_NO_CANONICAL_CONFIG", "1");
    std::env::remove_var("FNO_CONFIG");
    std::env::remove_var("FNO_GLOBAL_SETTINGS_PATH");
    std::env::remove_var("OTEL_SDK_DISABLED");
    std::env::remove_var("DO_NOT_TRACK");
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();

    // No config: off, with no switch to blame.
    assert!(
        matches!(
            resolve(cwd),
            Resolved::Off {
                forced_off_by: None
            }
        ),
        "no config reads off with no switch named"
    );

    // enabled = true: past the enabled gate; headers unset refuses
    // rather than shipping an unauthenticated export.
    write_cfg(
        cwd,
        "[telemetry.otlp]\nenabled = true\nendpoint = \"https://collector.example/v1/logs\"\n",
    );
    assert!(
        matches!(resolve(cwd), Resolved::Refused(ref msg) if msg.contains("FNO_OTLP_HEADERS")),
        "unset headers refuse the unauthenticated export"
    );

    // A kill switch outranks the enabled config and names itself.
    std::env::set_var("DO_NOT_TRACK", "1");
    assert!(
        matches!(
            resolve(cwd),
            Resolved::Off {
                forced_off_by: Some("DO_NOT_TRACK")
            }
        ),
        "DO_NOT_TRACK outranks the enabled config"
    );
    std::env::set_var("OTEL_SDK_DISABLED", "true");
    std::env::remove_var("DO_NOT_TRACK");
    assert!(
        matches!(
            resolve(cwd),
            Resolved::Off {
                forced_off_by: Some("OTEL_SDK_DISABLED")
            }
        ),
        "OTEL_SDK_DISABLED outranks the enabled config"
    );

    // The full chain passes: endpoint, host, headers, content gate.
    std::env::remove_var("OTEL_SDK_DISABLED");
    std::env::set_var("FNO_OTLP_HEADERS", "Authorization=Bearer t, X-One=1");
    match resolve(cwd) {
        Resolved::On(cfg) => {
            assert_eq!(cfg.endpoint, "https://collector.example/v1/logs");
            assert_eq!(cfg.host, "collector.example");
            assert!(!cfg.log_content);
            assert_eq!(
                cfg.headers,
                vec![
                    ("Authorization".to_string(), "Bearer t".to_string()),
                    ("X-One".to_string(), "1".to_string())
                ]
            );
        }
        Resolved::Off { .. } | Resolved::Refused(_) => {
            panic!("enabled with headers resolves on")
        }
    }

    // A non-http endpoint refuses.
    write_cfg(
        cwd,
        "[telemetry.otlp]\nenabled = true\nendpoint = \"ftp://collector.example\"\n",
    );
    assert!(
        matches!(resolve(cwd), Resolved::Refused(_)),
        "a non-http endpoint refuses"
    );

    // A header entry with no '=' refuses.
    write_cfg(
        cwd,
        "[telemetry.otlp]\nenabled = true\nendpoint = \"https://collector.example/v1/logs\"\n",
    );
    std::env::set_var("FNO_OTLP_HEADERS", "novalue");
    assert!(
        matches!(resolve(cwd), Resolved::Refused(ref msg) if msg.contains("novalue")),
        "a header entry without '=' refuses"
    );

    // A headers_env override reroutes where headers come from.
    write_cfg(
            cwd,
            "[telemetry.otlp]\nenabled = true\nendpoint = \"https://collector.example/v1/logs\"\nheaders_env = \"FNO_TEST_OTLP_HEADERS\"\n",
        );
    std::env::remove_var("FNO_OTLP_HEADERS");
    assert!(
        matches!(resolve(cwd), Resolved::Refused(ref msg) if msg.contains("FNO_TEST_OTLP_HEADERS")),
        "the override env is the one that gets read"
    );
    std::env::set_var("FNO_TEST_OTLP_HEADERS", "a=b");
    assert!(matches!(resolve(cwd), Resolved::On(_)));

    restore_env(&saved);
}
