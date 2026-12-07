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

/// A stall exports as WARN, a failed update as ERROR, and the rest as INFO.
/// The body is the kind as a sentence until titles are on, and the resource
/// names the host so two machines stay apart.
#[test]
fn records_carry_severity_body_and_host() {
    let row = |kind: &str, reason: Option<&str>| FeedRow {
        ts: "2026-10-16T19:00:00Z".into(),
        kind: kind.into(),
        title: format!("{kind} title"),
        reason: reason.map(String::from),
        ..FeedRow::default()
    };
    let stalled = row("worker_stalled", None);
    let failed = row("update_finished", Some("disk full"));
    let installed = row("update_finished", None);
    let reaped = row("session_reaped", None);

    let doc: Value = serde_json::from_str(&body(&[&stalled, &failed, &installed, &reaped], false))
        .expect("the export body is JSON");
    let records = doc
        .pointer("/resourceLogs/0/scopeLogs/0/logRecords")
        .and_then(Value::as_array)
        .unwrap();
    let seen: Vec<(&str, i64, &str)> = records
        .iter()
        .map(|r| {
            (
                r.pointer("/severityText").and_then(Value::as_str).unwrap(),
                r.pointer("/severityNumber")
                    .and_then(Value::as_i64)
                    .unwrap(),
                r.pointer("/body/stringValue")
                    .and_then(Value::as_str)
                    .unwrap(),
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            ("WARN", 13, "Worker stalled"),
            ("ERROR", 17, "Update finished"),
            ("INFO", 9, "Update finished"),
            ("INFO", 9, "Session reaped"),
        ]
    );

    let attrs = doc
        .pointer("/resourceLogs/0/resource/attributes")
        .and_then(Value::as_array)
        .unwrap();
    assert_eq!(
        attrs
            .iter()
            .any(|a| a.pointer("/key").and_then(Value::as_str) == Some("host.name")),
        !crate::claims::hostname().is_empty(),
        "host.name rides the resource whenever the machine has a name"
    );

    let titled: Value = serde_json::from_str(&body(&[&stalled], true)).unwrap();
    assert_eq!(
        titled
            .pointer("/resourceLogs/0/scopeLogs/0/logRecords/0/body/stringValue")
            .and_then(Value::as_str),
        Some("worker_stalled title")
    );
}
