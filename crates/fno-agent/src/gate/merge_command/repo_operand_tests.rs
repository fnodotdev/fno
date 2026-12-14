use super::{qualified_operand, repo_mismatch, same_repo_name};

#[test]
fn a_url_or_slug_operand_names_its_repo_and_a_foreign_repo_is_refused() {
    assert_eq!(
        qualified_operand("https://github.com/footnote-sh/fno-web/pull/287/files"),
        Some(("footnote-sh/fno-web".into(), "287".into()))
    );
    assert_eq!(
        qualified_operand("o/r#12"),
        Some(("o/r".into(), "12".into()))
    );
    assert_eq!(qualified_operand("https://github.com/o/r/issues/3"), None);
    assert_eq!(qualified_operand("541"), None);
    assert!(repo_mismatch(Some("Owner/Repo"), Some("owner/repo"), 5).is_none());
    assert!(repo_mismatch(None, Some("owner/repo"), 5).is_none());
    let why = repo_mismatch(Some("o/other"), Some("o/here"), 7).expect("refused");
    assert!(why.contains("o/other") && why.contains("o/here#7"));
    assert_eq!(
        same_repo_name("old-owner/fno", Some("new-owner/fno")).as_deref(),
        Some("new-owner/fno")
    );
    assert_eq!(
        same_repo_name("o/fno-web", Some("o/fno")).as_deref(),
        Some("o/fno-web")
    );
}
