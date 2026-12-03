use super::*;

#[test]
fn a_worker_starts_with_the_plugin_and_no_user_sources() {
    let root = std::path::Path::new("/p/fno");
    assert_eq!(
        blank_slate_tokens(&[], Some(root)),
        [
            "--setting-sources",
            "project,local",
            "--strict-mcp-config",
            "--plugin-dir",
            "/p/fno"
        ]
    );
    assert_eq!(
        blank_slate_tokens(&[], None),
        ["--setting-sources", "project,local", "--strict-mcp-config"]
    );
}

#[test]
fn a_passthrough_flag_keeps_its_own_value() {
    let pass: Vec<String> = ["--setting-sources", "user", "--plugin-dir", "/mine"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(
        blank_slate_tokens(&pass, Some(std::path::Path::new("/p/fno"))),
        ["--strict-mcp-config"]
    );
}
