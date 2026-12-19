use super::*;

#[test]
fn a_missing_failed_or_ignored_id_fails_and_is_named() {
    let spec = TestsSpec {
        tests_ref: "abc1234".into(),
        test_files: vec!["a/tests.rs".into()],
        package: "p".into(),
        f2p: vec!["m::new_one".into(), "m::lost".into()],
        p2p: vec!["m::kept".into(), "m::skipped".into()],
    };
    let out = "running 3 tests\ntest m::new_one ... FAILED\ntest m::kept ... ok\ntest m::skipped ... ignored\n";
    let r = verdict(&spec, out);
    assert!(!r.passed);
    for want in [
        "m::new_one (FAILED)",
        "m::lost (missing",
        "m::skipped (ignored)",
    ] {
        assert!(r.detail.contains(want), "{}", r.detail);
    }
    assert!(!r.detail.contains("m::kept"), "{}", r.detail);
    let all_ok = "test m::new_one ... ok\ntest m::lost ... ok\ntest m::kept ... ok\ntest m::skipped ... ok\n";
    assert!(verdict(&spec, all_ok).passed);
}
