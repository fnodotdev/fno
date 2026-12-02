use super::*;

fn status(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

#[test]
fn f2p_is_new_passing_tests_in_the_files_and_an_unchanged_pass_is_p2p() {
    let prefixes = vec![module_prefix("crates/x/src/evals/eval_attempt/tests.rs").unwrap()];
    assert_eq!(prefixes, ["evals::eval_attempt::tests"]);
    let before = status(&[
        ("evals::eval_attempt::tests::kept", "ok"),
        ("evals::eval_attempt::tests::broken", "FAILED"),
        ("other::tests::unrelated", "ok"),
    ]);
    let after = status(&[
        ("evals::eval_attempt::tests::kept", "ok"),
        ("evals::eval_attempt::tests::broken", "ok"),
        ("evals::eval_attempt::tests::added", "ok"),
        ("evals::eval_attempt::tests::flaky", "FAILED"),
        ("other::tests::unrelated", "ok"),
    ]);
    let (f2p, p2p) = split_ids(&before, &after, &prefixes);
    assert_eq!(
        f2p,
        [
            "evals::eval_attempt::tests::added",
            "evals::eval_attempt::tests::broken"
        ]
    );
    assert_eq!(p2p, ["evals::eval_attempt::tests::kept"]);
    let same = split_ids(&after, &after, &prefixes);
    assert!(
        same.0.is_empty(),
        "a test that passes before too is no f2p: {same:?}"
    );
    let text = strip_paths("Fix crates/fno-agent/src/eval/evals/bank.rs so tests.rs reads ok");
    assert!(!text.contains(".rs") && !text.contains("crates/"), "{text}");
    assert_eq!(
        fixes_id("subject\n\nFixes ab-12cd\n").as_deref(),
        Some("ab-12cd")
    );
}
