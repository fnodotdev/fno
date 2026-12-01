use super::*;

const KEY: &str = "FNO_TEST_PROVIDER_KEY";

/// Serializes tests that touch the process env (key precedence reads the
/// real env vars) and hands each test a fresh temp dir.
fn env_guard() -> (PathBuf, std::sync::MutexGuard<'static, ()>) {
    static LOCK: std::sync::LazyLock<&'static std::sync::Mutex<()>> =
        std::sync::LazyLock::new(crate::claims::test_env_lock);
    let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!(
        "fno-provider-key-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    (dir, guard)
}

#[test]
fn key_precedence_env_beats_file() {
    let (dir, _guard) = env_guard();
    let file = dir.join("keys.env");
    std::fs::write(&file, format!("{KEY}=from-file\n")).unwrap();
    let path = file.to_str().unwrap();
    std::env::remove_var(KEY);
    assert_eq!(resolve_key(KEY, Some(path)), Some("from-file".to_string()));
    std::env::set_var(KEY, "from-env");
    assert_eq!(resolve_key(KEY, Some(path)), Some("from-env".to_string()));
    // An empty env value falls through to the file, like Python's read.
    std::env::set_var(KEY, "");
    assert_eq!(resolve_key(KEY, Some(path)), Some("from-file".to_string()));
    std::env::remove_var(KEY);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn key_present_never_leaks_and_handles_the_empty_env_name() {
    let (dir, _guard) = env_guard();
    std::env::set_var(KEY, "present");
    assert!(key_present(KEY, None));
    std::env::remove_var(KEY);
    assert!(!key_present(KEY, None));
    let file = dir.join("keys.env");
    std::fs::write(&file, format!("{KEY}=from-file\n")).unwrap();
    assert!(key_present(KEY, Some(file.to_str().unwrap())));
    assert!(!key_present("", Some(file.to_str().unwrap())));
    let _ = std::fs::remove_dir_all(&dir);
}
