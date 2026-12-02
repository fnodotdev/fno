use super::pr_operand;

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

#[test]
fn a_bare_flag_value_never_reads_as_the_pr_operand() {
    // The bare wait's common shape: the interval value is all digits and
    // used to be read as PR 60, silently answering another PR.
    let tail = argv(&["--until", "review", "--timeout", "5s", "--interval", "60"]);
    assert_eq!(pr_operand(&tail), None);
}
