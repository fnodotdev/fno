use super::*;

#[test]
fn last_flag_finds_sep_eq_and_short_forms() {
    let args: Vec<String> = ["-j", "8", "--test-threads=5", "-j4"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let hit = last_flag_value(&args, "-j", "-j", None).unwrap();
    assert_eq!(hit, (3, "short", 4));
    let hit = last_flag_value(&args, "--test-threads", "", None).unwrap();
    // The index is the token's own position: clamp_flag rewrites
    // args[index] for the eq form, and the eq token here sits at 2.
    assert_eq!(hit, (2, "eq", 5));
}

#[test]
fn malformed_values_are_skipped_not_recorded() {
    let args: Vec<String> = ["--jobs", "x", "--jobs", "4"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let hit = last_flag_value(&args, "--jobs", "", None).unwrap();
    assert_eq!(hit, (2, "sep", 4));
}

#[test]
fn command_flags_parse_anywhere_but_stop_at_the_separator() {
    let args: Vec<String> = ["-k", "expr", "--stream", "--log=/tmp/x.log", "--", "--log"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let f = parse_command_flags(&args);
    assert!(f.stream);
    assert_eq!(f.log.as_deref(), Some("/tmp/x.log"));
    assert_eq!(f.rest, vec!["-k", "expr", "--", "--log"]);
}

#[test]
fn the_shell_separator_never_reaches_pytest() {
    let s = |xs: &[&str]| -> Vec<String> { xs.iter().map(|x| x.to_string()).collect() };
    // The slow pane lane's shape: target file, separator, marker.
    assert_eq!(
        drop_first_separator(&s(&["t.py", "--", "-m", "slow_e2e"])),
        s(&["t.py", "-m", "slow_e2e"])
    );
    // Separator leading the passthrough.
    assert_eq!(
        drop_first_separator(&s(&["--", "-k", "x"])),
        s(&["-k", "x"])
    );
    // No separator, and pytest's own later separator stays.
    assert_eq!(drop_first_separator(&s(&["t.py"])), s(&["t.py"]));
    assert_eq!(
        drop_first_separator(&s(&["t.py", "--", "-m", "m", "--", "d"])),
        s(&["t.py", "-m", "m", "--", "d"])
    );
}

#[test]
fn repo_root_walks_up_to_the_checkout_marker() {
    // A user's project is told its own test command; this checkout runs ours.
    let user = tempfile::tempdir().unwrap();
    std::fs::write(user.path().join("package.json"), "{}").unwrap();
    assert!(user_project_answer(user.path())
        .unwrap()
        .contains("npm test"));
    assert!(user_project_answer(Path::new(env!("CARGO_MANIFEST_DIR"))).is_none());
    let tmp = tempfile::tempdir().unwrap();
    let deep = tmp.path().join("crates/fno-agent");
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::write(deep.join("Cargo.toml"), "").unwrap();
    let start = tmp.path().join("crates/fno-agent/src");
    std::fs::create_dir_all(&start).unwrap();
    let root = repo_root(&start).unwrap();
    assert_eq!(root, tmp.path());
}

#[test]
fn shell_quote_leaves_safe_args_and_wraps_the_rest() {
    assert_eq!(shell_quote("plain"), "plain");
    assert_eq!(shell_quote("has space"), "'has space'");
    assert_eq!(shell_quote(""), "''");
}
