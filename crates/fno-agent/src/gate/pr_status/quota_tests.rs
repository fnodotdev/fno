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
fn only_authenticated_refusals_open_a_hold_and_only_fresh_core_downgrades() {
    use crate::gh_budget::{
        ledger_path, now_ms, record_core_real, snapshot, CORE_READING_FRESH_MS,
    };

    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let stderr = "gh: API rate limit exceeded for 203.0.113.7. (HTTP 403)";
    for (age_ms, expected_kind) in [
        (None, "core"),
        (Some(CORE_READING_FRESH_MS + 60_000), "core"),
        (Some(1_000), "secondary"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let _state = EnvGuard::set("FNO_STATE_DIR", tmp.path().as_os_str());
        let ledger = ledger_path();
        let now = now_ms();
        if let Some(age) = age_ms {
            record_core_real(4706, now / 1000 + 3600, now - age);
            let seeded = snapshot(&ledger, now);
            assert_eq!(seeded.core_remaining, 4706);
            assert_eq!(seeded.core_reading_fresh, expected_kind == "secondary");
        }

        record_refusal_as(stderr, true);
        let local = snapshot(&ledger, now);
        assert_eq!(local.backoff_remaining_s, 0, "anonymous, age {age_ms:?}");
        assert_eq!(local.refusal_kind, "unknown", "anonymous, age {age_ms:?}");

        record_refusal_as(stderr, false);
        let shared = snapshot(&ledger, now);
        assert!(
            shared.backoff_remaining_s > 0,
            "authenticated, age {age_ms:?}"
        );
        assert_eq!(shared.refusal_kind, expected_kind, "age {age_ms:?}");
    }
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
        crate::write_exec_stub(&bin, name, body);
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
