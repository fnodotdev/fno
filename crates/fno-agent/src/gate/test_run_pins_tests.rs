use super::*;

fn env_of(pairs: &[(&str, &Path)]) -> impl Fn(&str) -> Option<OsString> {
    let pairs: Vec<(String, OsString)> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.as_os_str().to_owned()))
        .collect();
    move |key| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
}

/// A bare `cargo test` sets no root: every root lands in the sandbox, in
/// the live layout, and none of them under the home.
#[test]
fn an_unpinned_test_binary_gets_every_root_in_the_sandbox() {
    let home = tempfile::TempDir::new().unwrap();
    let pins = decide(None, Some(home.path()), env_of(&[]));
    assert_eq!(
        pins,
        Pins::Set(vec![
            ("FNO_CLAIMS_ROOT", ""),
            ("FNO_STATE_DIR", ".fno"),
            ("FNO_AGENT_HOME", ".fno/agents"),
            ("FNO_SPACES_DIR", ".fno/spaces"),
        ])
    );
}

/// A root pinned into the live tree is refused, named, and the escape
/// is in the line. A root pinned elsewhere is kept, not overwritten.
#[test]
fn a_root_pinned_into_the_live_home_is_refused_and_one_elsewhere_is_kept() {
    let home = tempfile::TempDir::new().unwrap();
    let live = home.path().join(".fno").join("agents");
    std::fs::create_dir_all(&live).unwrap();
    let elsewhere = tempfile::TempDir::new().unwrap();

    let refused = decide(
        None,
        Some(home.path()),
        env_of(&[("FNO_AGENT_HOME", &live)]),
    );
    let Pins::Refused(line) = refused else {
        panic!("a live agents home must be refused, got {refused:?}");
    };
    assert!(line.contains("FNO_AGENT_HOME"), "{line}");
    assert!(line.contains("FNO_TEST_HERMETIC=0"), "{line}");

    let claims_at_home = decide(
        None,
        Some(home.path()),
        env_of(&[("FNO_CLAIMS_ROOT", home.path())]),
    );
    assert!(
        matches!(claims_at_home, Pins::Refused(_)),
        "{claims_at_home:?}"
    );

    let kept = decide(
        None,
        Some(home.path()),
        env_of(&[("FNO_STATE_DIR", elsewhere.path())]),
    );
    let Pins::Set(pins) = kept else {
        panic!("a root outside the live tree is kept");
    };
    assert!(pins.iter().all(|(k, _)| *k != "FNO_STATE_DIR"), "{pins:?}");
}

/// `0` gets no pins and no refusal, even with a live root set. `1` gets
/// none only inside a real temp-dir `HOME`: a bare `FNO_TEST_HERMETIC=1`
/// run on the operator's `HOME` is pinned like any other.
#[test]
fn only_an_ambient_or_proven_sandbox_run_skips_the_pins() {
    let home = tempfile::TempDir::new().unwrap();
    let live = home.path().join(".fno");
    let ambient = decide(
        Some("0"),
        Some(home.path()),
        env_of(&[("FNO_STATE_DIR", &live)]),
    );
    assert_eq!(ambient, Pins::Set(Vec::new()));

    let sandboxed = decide(Some("1"), Some(home.path()), env_of(&[]));
    assert_eq!(sandboxed, Pins::Set(Vec::new()));

    let real_home = Path::new("/nonexistent-operator-home");
    let Pins::Set(pins) = decide(Some("1"), Some(real_home), env_of(&[])) else {
        panic!("an unproven sandbox claim with no live root set must pin, not refuse");
    };
    assert_eq!(pins.len(), ROOTS.len(), "{pins:?}");
}
