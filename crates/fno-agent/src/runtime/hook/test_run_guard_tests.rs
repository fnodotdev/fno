use super::*;

use tempfile::TempDir;

/// A repo shaped like this one: crates/fno-agent plus hooks/hooks.json.
fn footnote_root() -> TempDir {
    let dir = TempDir::new().expect("tempdir");
    let crate_dir = dir.path().join("crates").join("fno-agent");
    std::fs::create_dir_all(&crate_dir).expect("mkdir");
    std::fs::write(crate_dir.join("Cargo.toml"), "").expect("write");
    std::fs::create_dir_all(dir.path().join("hooks")).expect("mkdir");
    std::fs::write(dir.path().join("hooks").join("hooks.json"), "{}").expect("write");
    dir
}

fn decide(cmd: &str, root: &Path) -> Option<String> {
    decide_at_bg(cmd, Some(root), true)
}

#[test]
fn a_foreground_default_suite_refuses_and_names_both_remedies() {
    let root = footnote_root();
    let refusal = decide("fno doctor test", root.path()).expect("bare default suite refuses");
    assert!(refusal.contains("background task"), "{refusal}");
    assert!(refusal.contains("FNO_TEST_FULL=1"), "{refusal}");
    let refusal = decide("fno doctor test --stream", root.path())
        .expect("transport flags alone still select the whole suite");
    assert!(refusal.contains("background task"), "{refusal}");
}

#[test]
fn a_background_default_suite_allows() {
    let root = footnote_root();
    assert_eq!(
        decide_at_bg("fno doctor test", Some(root.path()), false),
        None
    );
    assert_eq!(
        decide_at_bg("fno doctor test --stream", Some(root.path()), false),
        None
    );
}

#[test]
fn unbalanced_quotes_fail_open() {
    let root = footnote_root();
    assert!(decide("pytest -q 'unclosed", root.path()).is_none());
}

/// AC11-EDGE: the commands the refusal teaches are never themselves
/// refused, at either door.
#[test]
fn targeted_rust_runs_allow_at_both_doors() {
    let root = footnote_root();
    assert!(decide(
        "fno doctor test rust --manifest-path crates/fno-agent/Cargo.toml --lib test_run::",
        root.path()
    )
    .is_none());
    assert!(decide(
            "fno doctor test rust --manifest-path crates/fno-agent/Cargo.toml --test test_run_lifecycle",
            root.path()
        ).is_none());
    assert!(decide(
        "fno doctor test crates/fno-agent --lib test_run::",
        root.path()
    )
    .is_none());
    let absolute = format!("{}/crates/fno-agent", root.path().display());
    let targeted = format!("fno doctor test {absolute} --lib test_run::");
    assert!(decide(&targeted, root.path()).is_none());
    for whole in [
        absolute.as_str(),
        "crates/fno-agent",
        "./crates/fno-agent/",
        "crates//fno-agent",
    ] {
        assert!(decide(&format!("fno doctor test {whole}"), root.path()).is_some());
    }
    assert!(decide(
            "fno-agent test-run -- cargo test --manifest-path crates/fno-agent/Cargo.toml --lib -- session_activity",
            root.path()
        ).is_none());
}
