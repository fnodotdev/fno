use super::*;

#[test]
fn version_json_carries_crates_rev_and_git_rev() {
    // build.rs always sets both env vars (falling back to "unknown"), so the
    // keys are present for `fno doctor` to read the rust-staleness signal
    // off the resolved binary without an external marker.
    let v = version_json();
    assert!(v.get("crates_rev").and_then(|x| x.as_str()).is_some());
    assert!(v.get("git_rev").and_then(|x| x.as_str()).is_some());
}
