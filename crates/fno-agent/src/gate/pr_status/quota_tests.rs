use super::*;

#[test]
fn shim_detection_matches_every_anchor_line_by_content() {
    let dir = tempfile::tempdir().unwrap();
    let shim = dir.path().join("gh");
    std::fs::write(&shim, format!("#!/bin/sh\n{PROXY_EXEC_LINE}\n")).unwrap();
    assert!(is_proxy_shim(&shim));
    // The shape setup writes now, the path bare or quoted by shlex.
    for line in [
        "exec /opt/fno/bin/fno-agent gh \"$@\"",
        "exec '/Users/a b/fno-agent' gh \"$@\"",
    ] {
        let current = dir.path().join("gh-current");
        std::fs::write(&current, format!("#!/bin/sh\n{line}\n")).unwrap();
        assert!(is_proxy_shim(&current), "{line}");
    }
    let other = dir.path().join("gh-other");
    std::fs::write(&other, "#!/bin/sh\nexec /usr/bin/hub gh \"$@\"\n").unwrap();
    assert!(!is_proxy_shim(&other));
    let console = dir.path().join("gh2");
    std::fs::write(&console, format!("#!/bin/sh\n{PROXY_IMPORT_LINE}\n")).unwrap();
    assert!(is_proxy_shim(&console));
    let real = dir.path().join("gh3");
    std::fs::write(
        &real,
        "#!/bin/sh\n# not the fno-gh-proxy wrapper, just mentions it\necho real\n",
    )
    .unwrap();
    assert!(!is_proxy_shim(&real));
}

#[test]
fn coverage_read_needs_the_required_field_per_shape() {
    let mk = |csv: &str| -> Vec<String> {
        ["pr", "view", "7", "--json", csv]
            .iter()
            .map(|s| s.to_string())
            .collect()
    };
    assert!(coverage_read(&mk("reviews")));
    assert!(coverage_read(&mk("reviews,comments")));
    // reviews alone is funded; comments alone is not.
    assert!(!coverage_read(&mk("comments")));
    assert!(!coverage_read(&mk("reviews,labels")));
    assert!(!coverage_read(&mk("")));
    // api graphql is not a coverage read regardless of fields.
    assert!(!coverage_read(&["api".to_string(), "graphql".to_string()]));
}

/// One env var set for a test, restored on drop, so a failing assert
/// cannot poison the process env for sibling tests.
struct EnvGuard(Vec<(&'static str, Option<std::ffi::OsString>)>);
impl EnvGuard {
    fn set(key: &'static str, value: &std::ffi::OsStr) -> Self {
        let guard = EnvGuard(vec![(key, std::env::var_os(key))]);
        std::env::set_var(key, value);
        guard
    }
}
impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, value) in &self.0 {
            match value {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
    }
}

#[test]
fn record_refusal_downgrades_core_only_on_a_fresh_positive_reading() {
    // The downgrade consults the ledger's core reading; a STALE
    // positive is a memory of a bucket the other machine has since
    // drained, so a real core refusal against it must record as core
    // (2026-10-25: the stale positive held every refusal open as
    // secondary for hours and no core gate engaged). Only a FRESH
    // positive downgrades.
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let _state = EnvGuard::set("FNO_STATE_DIR", tmp.path().as_os_str());
    let ledger = crate::gh_budget::ledger_path();
    let stderr = "gh: API rate limit exceeded for user ID 4994564. (HTTP 403)";
    let now = crate::gh_budget::now_ms();
    let stage = |core_remaining: i64, core_seen_ms: i64| {
        std::fs::create_dir_all(ledger.parent().unwrap()).unwrap();
        // core_reset_ms is stored in MILLIS (the ledger field the core
        // gate compares against now_ms()); an epoch-seconds value here
        // reads as a passed window and the fresh leg never downgrades.
        std::fs::write(
                &ledger,
                format!(
                    r#"{{"stamps":[],"backoff_until_ms":0,"backoff_step":0,"refusal_kind":"unknown","last_refusal_ms":0,"last_half_open_ms":0,"core_remaining":{core_remaining},"core_reset_ms":{core_reset_ms},"core_seen_ms":{core_seen_ms}}}"#,
                    core_reset_ms = now + 3_000,
                ),
            )
            .unwrap();
    };
    let kind = || -> String {
        let row: Value = serde_json::from_str(&std::fs::read_to_string(&ledger).unwrap()).unwrap();
        row.get("refusal_kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };

    stage(4706, now - crate::gh_budget::CORE_READING_FRESH_MS - 60_000);
    record_refusal_as(stderr, false);
    assert_eq!(kind(), "core", "a stale positive never downgrades");

    stage(4706, now - 1_000);
    record_refusal_as(stderr, false);
    assert_eq!(kind(), "secondary", "a fresh positive downgrades");
}

/// A machine with no token reads GitHub's anonymous 60-request bucket.
/// Its refusal is a local auth fault: it must never open the shared
/// fleet hold that stands every other machine down.
#[test]
fn an_anonymous_refusal_writes_no_shared_hold() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let _state = EnvGuard::set("FNO_STATE_DIR", tmp.path().as_os_str());
    let stderr = "gh: API rate limit exceeded for 203.0.113.7. (HTTP 403)";
    let now = crate::gh_budget::now_ms();

    record_refusal_as(stderr, true);
    let held = crate::gh_budget::snapshot(&crate::gh_budget::ledger_path(), now);
    assert_eq!(held.backoff_remaining_s, 0, "anonymous writes no hold");

    // Positive control: the same refusal from a token-holding machine
    // does open the hold, so the test fails if the gate is removed.
    record_refusal_as(stderr, false);
    let held = crate::gh_budget::snapshot(&crate::gh_budget::ledger_path(), now);
    assert!(
        held.backoff_remaining_s > 0,
        "authed refusal opens the hold"
    );
}

#[test]
fn resolve_real_gh_falls_back_to_the_moved_aside_pre_fno_copy() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let write_exec = |name: &str, body: &str| {
        use std::os::unix::fs::PermissionsExt;
        let path = bin.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    write_exec("gh", &format!("#!/bin/sh\n{PROXY_EXEC_LINE}\n"));
    write_exec("gh.pre-fno", "#!/bin/sh\necho real\n");
    let _state = EnvGuard::set("FNO_STATE_DIR", tmp.path().join("state").as_os_str());
    let _path = EnvGuard::set("PATH", bin.as_os_str());
    let _real = EnvGuard::set("FNO_REAL_GH", std::ffi::OsStr::new(""));
    let found = resolve_real_gh().unwrap().expect("pre-fno copy resolves");
    assert!(found.ends_with("gh.pre-fno"), "{found}");
    // A shim stored as the backup is never offered back.
    write_exec("gh.pre-fno", &format!("#!/bin/sh\n{PROXY_EXEC_LINE}\n"));
    assert_eq!(resolve_real_gh().unwrap(), None);
}
