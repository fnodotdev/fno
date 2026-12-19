use super::*;
use crate::claims::test_env_lock;

#[test]
fn toast_script_escapes_and_names_the_app() {
    assert_eq!(
            toast_script(&["iTerm"], "a\"b", "c\\d"),
            "set fired to false\ntry\nif application \"iTerm\" is running then\ntell application \"iTerm\" to display notification \"c\\\\d\" with title \"a\\\"b\"\nset fired to true\nend if\nend try\nif not fired then\ndisplay notification \"c\\\\d\" with title \"a\\\"b\"\nend if"
        );
    assert!(toast_script(&[], "t", "m").starts_with("display notification"));
}

// AC4-EDGE: with the operator's last terminal stamped, the daemon toast
// names that app first, walks the dictionary-capable fallbacks behind
// it, and still ends at the plain toast when none of them runs.
#[test]
fn a_stamped_ghostty_daemon_toast_tells_ghostty_first() {
    let script = toast_script(
        &toast_candidates(Some("Ghostty")),
        "done badge",
        "PR 123 green",
    );
    let ghostty = script
        .find("tell application \"Ghostty\"")
        .expect("Ghostty named");
    let terminal = script
        .find("tell application \"Terminal\"")
        .expect("Terminal walks");
    let iterm = script
        .find("tell application \"iTerm\"")
        .expect("iTerm walks");
    assert!(ghostty < terminal && terminal < iterm, "{}", script);
    assert_eq!(
        script.matches("if application").count(),
        3,
        "every candidate tell carries its own running guard: {script}"
    );
    assert!(
        script.contains("if not fired then\ndisplay notification"),
        "the plain toast follows the walk: {script}"
    );
}

#[test]
fn candidates_dedupe_and_cap_at_four() {
    let list = toast_candidates(Some("Terminal"));
    assert_eq!(list, vec!["Terminal", "iTerm", "Ghostty"]);
    let list = toast_candidates(Some("Warp"));
    assert_eq!(list, vec!["Warp", "Terminal", "iTerm", "Ghostty"]);
}

#[test]
fn micros_stamp_matches_the_python_shape() {
    let ts = now_rfc3339_micros();
    // 2026-10-26T05:12:34.123456Z
    assert_eq!(ts.len(), 27, "{ts}");
    assert!(ts.ends_with('Z'));
    assert_eq!(&ts[4..5], "-");
    assert_eq!(&ts[10..11], "T");
    assert_eq!(&ts[19..20], ".");
}

#[test]
fn classify_claims_the_two_spellings_only() {
    let os = |a: &[&str]| -> Vec<OsString> { a.iter().map(OsString::from).collect() };
    assert!(classify_inbox_notify(&os(&["inbox", "notify", "T"])).is_some());
    assert!(classify_inbox_notify(&os(&["inbox", "mail"])).is_none());
    assert!(classify_root_notify(&os(&["notify", "T", "B"])).is_some());
    assert!(classify_root_notify(&os(&["notifyx"])).is_none());
}

/// A stub `fno` whose argv lands in a file, so a seam spawn's shape is
/// asserted from the child's own record. The argv file path rides an env
/// var the stub reads.
fn stub_fno(dir: &std::path::Path, name: &str, script: &str) -> PathBuf {
    crate::write_exec_stub(dir, name, &format!("#!/bin/bash\n{script}\n"))
}

fn env_guard(var: &str, value: Option<&std::ffi::OsStr>) -> Option<std::ffi::OsString> {
    let prev = std::env::var_os(var);
    match value {
        Some(v) => std::env::set_var(var, v),
        None => std::env::remove_var(var),
    }
    prev
}

fn restore_env(var: &str, prev: Option<std::ffi::OsString>) {
    match prev {
        Some(v) => std::env::set_var(var, v),
        None => std::env::remove_var(var),
    }
}

#[test]
fn mux_seam_failure_and_zero_clients_fall_through_honestly() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    // A one-shot that answers zero clients: the count passes through so
    // the table falls to the toast, never reading zero as failure.
    let zero = stub_fno(dir.path(), "fno-zero", "echo '{\"clients\": 0}'");
    let bin_prev = env_guard("FNO_BIN", Some(zero.as_os_str()));
    let hermetic_prev = env_guard("FNO_TEST_HERMETIC", None);
    let seen = mux_clients("T", "B");
    restore_env("FNO_TEST_HERMETIC", hermetic_prev);
    restore_env("FNO_BIN", bin_prev);
    assert_eq!(seen, Some(0));
    // A failing or non-JSON one-shot reads as no clients: the seam's
    // None sends the table to the toast, exactly the Python posture.
    let dead = stub_fno(dir.path(), "fno-dead", "exit 7");
    let bin_prev = env_guard("FNO_BIN", Some(dead.as_os_str()));
    let hermetic_prev = env_guard("FNO_TEST_HERMETIC", None);
    let seen = mux_clients("T", "B");
    restore_env("FNO_TEST_HERMETIC", hermetic_prev);
    restore_env("FNO_BIN", bin_prev);
    assert_eq!(seen, None);
}

#[test]
fn hermetic_stamp_skips_the_mux_spawn() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let argv = dir.path().join("mux.argv");
    std::env::set_var("FNO_TEST_ARGV_FILE", &argv);
    let stub = stub_fno(dir.path(), "fno-hermetic", "exit 0");
    let bin_prev = env_guard("FNO_BIN", Some(stub.as_os_str()));
    let hermetic_prev = env_guard("FNO_TEST_HERMETIC", Some(std::ffi::OsStr::new("1")));
    let seen = mux_clients("T", "B");
    restore_env("FNO_TEST_HERMETIC", hermetic_prev);
    restore_env("FNO_BIN", bin_prev);
    assert_eq!(seen, None);
    assert!(
        !argv.exists(),
        "the hermetic stamp must suppress the mux spawn entirely"
    );
}
