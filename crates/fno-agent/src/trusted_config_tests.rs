use super::*;

/// The one pin table both crates and the writer share. Every shape whose
/// reader and writer would differ, or that a served folder could steer,
/// names no file.
#[test]
fn trusted_file_pin_table() {
    let resolve = |env: &[(&str, &str)]| {
        TrustedFile::resolve(&|key| {
            env.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| OsString::from(value))
        })
    };
    let pin = "FNO_CONFIG";
    let global = "FNO_GLOBAL_SETTINGS_PATH";
    let home = ("HOME", "/h");
    let at_home = TrustedFile::Global("/h/.fno/config.toml".into());
    let beside = TrustedFile::Global("/g/config.toml".into());
    for (env, want) in [
        (vec![home], at_home.clone()),
        (vec![(pin, ""), (global, ""), home], at_home.clone()),
        (vec![("FNO_STATE_DIR", "/s"), home], at_home.clone()),
        (
            vec![(pin, "/p/pin.toml"), home],
            TrustedFile::Pin("/p/pin.toml".into()),
        ),
        (
            vec![(pin, "/p/pin.toml"), (global, "/g/settings.yaml")],
            TrustedFile::Pin("/p/pin.toml".into()),
        ),
        (vec![(global, "/g/settings.yaml"), home], beside.clone()),
        (vec![(global, "/g/config.toml"), home], beside.clone()),
        (vec![(global, "/g/settings.json"), home], beside.clone()),
    ] {
        assert_eq!(resolve(&env), want, "{env:?}");
    }
    for env in [
        vec![],
        vec![("HOME", "")],
        vec![("HOME", "relative")],
        vec![(pin, ".fno/config.toml"), home],
        vec![(pin, "/p/settings.yaml"), home],
        vec![(global, ".fno/settings.yaml"), home],
        vec![(global, "/g/custom.toml"), home],
        vec![(global, "/g/other.yaml"), home],
    ] {
        assert!(
            matches!(resolve(&env), TrustedFile::Untrusted(_)),
            "{env:?}"
        );
    }

    // A writer never rewrites over rows it did not read.
    let dir = tempfile::tempdir().unwrap();
    let file = TrustedFile::Global(dir.path().join("config.toml"));
    std::fs::write(dir.path().join("settings.yaml"), "web: {}\n").unwrap();
    assert!(matches!(
        file.rows_to_rewrite(TrustedKey::WebInvites),
        Err(Fault::Unmigrated(_))
    ));
    assert_eq!(file.rows(TrustedKey::WebInvites), Rows::Absent);
}
