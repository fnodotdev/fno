use super::*;

#[test]
fn alias_map_and_comparison_treat_old_and_new_as_one_repo() {
    let mut aliases = BTreeMap::new();
    aliases.insert("bllshttng/fno".to_string(), "fnodotdev/fno".to_string());
    assert!(same_repo_slug("bllshttng/fno", "fnodotdev/fno", &aliases));
    assert!(same_repo_slug("Bllshttng/FNO", "fnodotdev/fno", &aliases));
    assert!(!same_repo_slug(
        "fnodotdev/fno",
        "bllshttng/other",
        &aliases
    ));
}
