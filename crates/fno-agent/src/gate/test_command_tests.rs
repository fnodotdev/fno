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

#[test]
fn crates_paths_route_to_cargo_and_the_rest_to_pytest() {
    let s = |xs: &[&str]| -> Vec<String> { xs.iter().map(|x| x.to_string()).collect() };
    assert_eq!(
        route_paths(&s(&["tests/py/unit/test_x.py", "-k", "a"])),
        PathRoute::Pytest
    );
    assert_eq!(
        route_paths(&s(&["-m", "slow", "--", "crates/fno"])),
        PathRoute::Pytest
    );
    match route_paths(&s(&["./crates/fno-agent", "--lib", "gate::", "--", "case"])) {
        PathRoute::Rust(a) => {
            let [flag, manifest, tail @ ..] = a.as_slice() else {
                panic!("short argv {a:?}");
            };
            assert_eq!(flag, "--manifest-path");
            assert!(manifest.ends_with("crates/fno-agent/Cargo.toml"));
            assert_eq!(tail, &s(&["--lib", "gate::", "--", "case"])[..]);
        }
        other => panic!("{other:?}"),
    }
    let krate = env!("CARGO_MANIFEST_DIR");
    let manifest = format!("{krate}/Cargo.toml");
    assert_eq!(
        route_paths(&s(&[krate, "--lib"])),
        PathRoute::Rust(s(&["--manifest-path", &manifest, "--lib"]))
    );
    assert_eq!(
        route_paths(&s(&["/no-checkout/crates/app/tests/test_x.py"])),
        PathRoute::Pytest
    );
    for bad in [
        s(&[&format!("{krate}/src/lib.rs")]),
        s(&["crates/fno", "tests/py/unit/test_x.py"]),
        s(&["crates/fno", "crates/fno-agent"]),
        s(&["crates/fno-agent/src/gate/test_command.rs"]),
    ] {
        assert!(matches!(route_paths(&bad), PathRoute::Refuse(_)), "{bad:?}");
    }
}
