use super::{pr_number, pr_operand, pr_repo, spelling_help};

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

#[test]
fn a_url_or_slug_operand_carries_its_own_repo() {
    let url = argv(&[
        "https://github.com/footnote-sh/fno-web/pull/287/files",
        "--refresh",
    ]);
    assert_eq!(pr_number(&url), Some(287));
    assert_eq!(pr_operand(&url), None);
    assert_eq!(pr_repo(&url).as_deref(), Some("footnote-sh/fno-web"));
    let slug = argv(&["owner/repo#12"]);
    assert_eq!(pr_number(&slug), Some(12));
    assert_eq!(pr_repo(&slug).as_deref(), Some("owner/repo"));
    let bare = argv(&["541"]);
    assert_eq!((pr_number(&bare), pr_repo(&bare)), (Some(541), None));
    assert_eq!(pr_number(&argv(&["https://github.com/o/r/issues/3"])), None);
}

#[test]
fn merge_help_keeps_its_pr_number_and_names_the_architect_wait() {
    let (usage, wording) = spelling_help("merge").expect("merge row");
    assert!(usage.contains("<pr_number>"), "{usage}");
    assert!(wording.contains("architect judgment"), "{wording}");
}
