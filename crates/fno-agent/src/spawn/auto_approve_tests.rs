use super::*;

#[test]
fn the_command_rules_carry_the_attestation_script_beside_the_table() {
    let rules = command_rules(None);
    for rule in EXTRA_ALLOW_RULES {
        assert!(rules.iter().any(|r| r == rule), "missing {rule}");
    }
    assert!(
        rules.len() > EXTRA_ALLOW_RULES.len(),
        "the table rows still ride"
    );
}

#[test]
fn the_rules_gate_on_the_switch_and_a_real_worktree_and_name_the_real_folder() {
    assert!(switch_on(Some(&toml::Value::Boolean(true))));
    for off in [
        Some(toml::Value::Boolean(false)),
        None,
        Some(toml::Value::String("true".into())),
        Some(toml::Value::Integer(1)),
    ] {
        assert!(!switch_on(off.as_ref()), "{off:?}");
    }
    // The command-rule override, both arms: only an explicit role
    // `false` turns the rules off; a missing or mistyped value reads as
    // on (D3653's law is the default).
    assert!(override_on(None, None));
    assert!(override_on(None, Some(true)));
    assert!(override_on(Some(true), Some(true)));
    assert!(!override_on(Some(false), None));
    assert!(!override_on(Some(true), Some(false)));
    assert!(
        override_on(Some(false), Some(true)),
        "an explicit role true overrides even a default off"
    );
    let tmp = tempfile::tempdir().unwrap();
    let real = tmp.path().canonicalize().unwrap().join("wt");
    std::fs::create_dir_all(&real).unwrap();
    assert!(rules_when(false, Some(real.clone()), None).is_empty());
    // The plan folder rides with the switch off, and the worktree does not.
    let plans = tmp.path().canonicalize().unwrap().join("plans");
    std::fs::create_dir_all(&plans).unwrap();
    let plan_anchor = format!("//{}", plans.to_string_lossy().trim_start_matches('/'));
    let off = rules_when(false, Some(real.clone()), Some(plans.clone()));
    assert_eq!(off.allow.len(), 2);
    assert!(off.allow.iter().all(|r| r.contains(&plan_anchor)));
    assert!(
        rules_when(false, None, Some(plans)).is_empty(),
        "a cwd that is no worker worktree gets no plan rule"
    );
    assert!(
        rules_when(true, None, None).is_empty(),
        "no worktree, no rules"
    );
    let rules = rules_when(true, Some(real.clone()), Some(tmp.path().join("gone")));
    let anchor = format!("//{}", real.to_string_lossy().trim_start_matches('/'));
    assert_eq!(rules.allow.len(), 2, "a missing folder adds nothing");
    assert!(rules.allow.iter().all(|r| r.contains(&anchor)));
    // In a worktree `.git` is a file, so the file name itself keeps its ask.
    for want in [
        format!("Edit({anchor}/.git)"),
        format!("Edit({anchor}/**/.git)"),
        format!("Edit({anchor}/**/.git/**)"),
        format!("Edit({anchor}/**/.cargo/config)"),
        format!("Edit({anchor}/**/.github/workflows/**)"),
        format!("Read({anchor}/**/.env*)"),
    ] {
        assert!(rules.ask.contains(&want), "{want}");
    }
    // A glob character in the path would change the rule's meaning.
    let odd = tmp.path().canonicalize().unwrap().join("a[b]*c");
    std::fs::create_dir_all(&odd).unwrap();
    assert!(rules_when(true, Some(odd), None).is_empty());
    let slash = tmp.path().canonicalize().unwrap().join("a\\b");
    std::fs::create_dir_all(&slash).unwrap();
    assert!(
        rules_when(true, Some(slash), None).is_empty(),
        "a backslash escapes"
    );
    #[cfg(unix)]
    {
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let via = rules_when(true, Some(link), None);
        assert!(via.allow.iter().all(|r| r.contains(&anchor)), "real path");
    }
}

#[test]
fn a_templated_plans_dir_resolves_and_must_sit_outside_the_state_folders() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let vault = home.join("vault");
    let plans = vault.join("internal/proj/plans");
    std::fs::create_dir_all(&plans).unwrap();
    let in_state = home.join(".fno/internal/proj/plans");
    std::fs::create_dir_all(&in_state).unwrap();
    let state = [home.join(".fno")];
    let raw = "{vault}/internal/{project}/plans/";
    assert_eq!(
        plan_root_from(raw, "proj", Some(&vault), &home, &state),
        Some(plans.clone())
    );
    assert_eq!(plan_root_from(raw, "proj", None, &home, &state), None);
    assert_eq!(
        plan_root_from(raw, "gone", Some(&vault), &home, &state),
        None
    );
    assert_eq!(
        plan_root_from("{team}/plans", "proj", None, &home, &state),
        None
    );
    assert_eq!(
        plan_root_from(".fno/plans/", "proj", None, &home, &state),
        None
    );
    let raw_state = "~/.fno/internal/{project}/plans";
    assert_eq!(plan_root_from(raw_state, "proj", None, &home, &state), None);
}
