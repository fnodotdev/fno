use super::*;

/// A child past its budget is killed and named: the error carries the
/// timeout and the call returns inside the budget, not at the child's own
/// exit. Parameterized budget so the test does not wait out 120s.
#[test]
fn run_capture_bounds_a_slow_child() {
    let started = std::time::Instant::now();
    let argv = [
        std::ffi::OsString::from("sleep"),
        std::ffi::OsString::from("10"),
    ];
    let err = run_capture_within(&argv, std::time::Duration::from_secs(1)).unwrap_err();
    assert!(
        err.contains("timed out after"),
        "the timeout must be named: {err}"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "the bound fired, not the child's own exit: {:?}",
        started.elapsed()
    );
}
