use super::*;

fn row(name: &str, sid: Option<&str>, short: &str) -> state::RegistryEntry {
    let mut e = state::RegistryEntry::default();
    e.name = name.into();
    e.harness_session_id = sid.map(str::to_string);
    e.short_id = short.into();
    e
}

#[test]
fn the_fold_appends_the_alias_the_row_was_missing() {
    let mut r = state::Registry::default();
    r.entries.push(row("t-1ab9-w1", Some("sid-1"), "abc12345"));
    let merged = fold_into(
        &mut r,
        &[("sid-1".to_string(), "legible-alias".to_string())],
    );
    assert_eq!(merged, 1);
    assert_eq!(r.entries[0].aliases, vec!["legible-alias"]);
    // A second fold of the same overlay is a no-op: idempotent.
    assert_eq!(
        fold_into(
            &mut r,
            &[("sid-1".to_string(), "legible-alias".to_string())]
        ),
        0
    );
}

#[test]
fn an_alias_another_row_answers_to_is_refused() {
    let mut r = state::Registry::default();
    r.entries.push(row("t-1ab9-w1", Some("sid-1"), "abc12345"));
    let mut taken = row("legible-alias", Some("sid-2"), "def23456");
    taken.aliases.push("legible-alias".to_string());
    r.entries.push(taken);
    assert_eq!(
        fold_into(
            &mut r,
            &[("sid-1".to_string(), "legible-alias".to_string())]
        ),
        0,
        "an ambiguous alias is no address at all"
    );
}
