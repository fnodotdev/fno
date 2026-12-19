use super::canonical_handle;

/// The address table, frozen from Python \`canonical_handle\` the day its
/// module deleted: first eight chars, lowercased unless the id is
/// \`ses_\`-prefixed. One row per id family the proptest used to draw.
const FROZEN_HANDLES: &[(&str, &str)] = &[
    ("d23c3d68-7d5c-4c1e-9a51-2f8e0a9b1c3d", "d23c3d68"),
    ("D23C3D68-7D5C-4C1E-9A51-2F8E0A9B1C3D", "d23c3d68"),
    (
        "20261102T101112-abcdef01234567890123456789abcdef",
        "20261102",
    ),
    ("ses_AbCdEfGhIjKlMnOpQrStUv", "ses_AbCd"),
    ("ses_lowercase-nope", "ses_lowe"),
    ("abcd", "abcd"),
    ("", ""),
    ("ABCDEF", "abcdef"),
    ("fno-0aa3a68f-9f5d-4c11-9d3e-3f1be2f5f1f2", "fno-0aa3"),
];

#[test]
fn canonical_handle_answers_the_frozen_table() {
    for (input, expected) in FROZEN_HANDLES {
        assert_eq!(&canonical_handle(input), expected, "input {input:?}");
    }
}

#[test]
fn person_reads_fleet_owner_then_the_login_name() {
    use crate::claims::EnvVarGuard;
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let _global = EnvVarGuard::set(
        "FNO_GLOBAL_SETTINGS_PATH",
        dir.path().join("settings.json").to_str().unwrap(),
    );
    let _user = EnvVarGuard::set("USER", "u");
    let config = dir.path().join("config.toml");
    std::fs::write(&config, "[fleet]\nowner = \"jason\"\n").unwrap();
    assert_eq!(super::person(), "jason");
    std::fs::write(&config, "[fleet]\nowner = \"  \"\n").unwrap();
    assert_eq!(super::person(), "u", "a blank owner falls to USER");
    // A display name stays the person, but the mail token keeps the login.
    std::fs::write(&config, "[fleet]\nowner = \"Jason Smith\"\n").unwrap();
    assert_eq!(super::person(), "Jason Smith");
    assert_eq!(super::person_token(), "u");
}
