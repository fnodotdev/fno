use super::*;

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_removed_name_teaches_its_replacement_and_an_unknown_name_does_not() {
    let release = refusal_text(&argv(&["release", "x-1"]));
    assert!(
        release.contains("`fno backlog release` was removed. Use `fno backlog unclaim`"),
        "{release}"
    );
    let gone = refusal_text(&argv(&["schedule"]));
    assert!(gone.contains("was removed. nothing - "), "{gone}");
    let search = refusal_text(&argv(&["search", "rename"]));
    assert!(
        search.contains("No such command 'search'") && search.contains("`fno backlog find <text>`"),
        "{search}"
    );
    let unknown = refusal_text(&argv(&["frobnicate", "x-1"]));
    assert!(
        unknown.contains("No such command 'frobnicate'"),
        "{unknown}"
    );
}
