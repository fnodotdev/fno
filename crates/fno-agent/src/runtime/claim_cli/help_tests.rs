use super::*;

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn every_leaf_answers_help_and_a_removed_leaf_names_its_replacement() {
    for op in [
        "acquire",
        "release",
        "refresh",
        "status",
        "list",
        "reap",
        "main-red",
        "session-pid",
        "adopt-flags",
    ] {
        assert_eq!(answer(op, &argv(&["--help"])), Some(0), "{op}");
        assert_eq!(answer(op, &argv(&["node:x"])), None, "{op}");
    }
    assert_eq!(answer("status", &argv(&["--", "--help"])), None);
    assert_eq!(answer("force-release", &argv(&["node:x"])), Some(2));
    assert_eq!(answer("lane-acquire", &argv(&[])), None);
    assert_eq!(answer("sweep", &argv(&[])), None);
}
