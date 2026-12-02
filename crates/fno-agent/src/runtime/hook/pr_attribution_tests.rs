use super::attribution;

#[test]
fn only_a_lone_create_is_bare() {
    assert_eq!(attribution("gh pr create --title 'a; b' --body x"), "bare");
    assert_eq!(attribution("gh pr create \\\n  --fill"), "bare");
    assert_eq!(attribution("git push && gh pr create --fill"), "compound");
    assert_eq!(attribution("echo $(gh pr create --fill)"), "compound");
    assert_eq!(attribution("gh pr view 3"), "other");
    assert_eq!(attribution("gh pr create --title 'open"), "invalid");
}
