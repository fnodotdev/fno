use super::*;
#[test]
fn identity_normalizes_remote_forms() {
    assert_eq!(
        repo_identity_from_remote_url("git@github.com:Org/Repo.git").as_deref(),
        Some("github.com/org/repo")
    );
    assert_eq!(
        repo_identity_from_remote_url("ssh://host:22/org/repo.git").as_deref(),
        Some("host/org/repo")
    );
    assert_eq!(repo_identity_from_remote_url("local"), None);
}
