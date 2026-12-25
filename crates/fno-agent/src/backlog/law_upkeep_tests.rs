use super::*;

fn row(fields: Value) -> Value {
    let mut base = json!({"decision_id": "d-test0001", "subject": "s"});
    if let (Some(base), Some(over)) = (base.as_object_mut(), fields.as_object()) {
        for (k, v) in over {
            base.insert(k.clone(), v.clone());
        }
    }
    base
}

#[test]
fn a_quote_free_stale_law_retracts_and_a_quoted_one_only_asks() {
    let bare = row(json!({}));
    let quoted = row(json!({"quote": "merge main, never rebase"}));
    assert_eq!(stale_action(&bare, true), StaleAction::Retract);
    assert_eq!(stale_action(&quoted, true), StaleAction::Question);
    // Without apply the pass reports and touches nothing.
    assert_eq!(stale_action(&bare, false), StaleAction::Report);
    assert_eq!(stale_action(&quoted, false), StaleAction::Report);
    // A blank quote is no quote: the user's own words must be real.
    let blank = row(json!({"quote": "   "}));
    assert_eq!(stale_action(&blank, true), StaleAction::Retract);
}

#[test]
fn same_subject_in_two_laws_reads_as_one_duplicate_group() {
    // Rows must be law-shaped: is_law reads authority_source and ts.
    let law = |id: &str, subject: &str| {
        json!({
            "decision_id": id,
            "subject": subject,
            "authority_source": "operator",
            "ts": "2026-11-13T00:00:00Z",
        })
    };
    let groups = duplicate_groups(&[
        law("d-aaa", "Merge Main"),
        law("d-bbb", "merge main"),
        law("d-ccc", "other law"),
    ]);
    assert_eq!(groups.len(), 1, "{groups:?}");
    let group = groups.first().expect("one duplicate group");
    assert_eq!(group["subject"], "merge main");
    assert_eq!(group["decision_ids"].as_array().unwrap().len(), 2);
}

#[test]
fn plist_renders_the_nightly_apply_command() {
    let rendered = render_plist("/usr/local/bin/fno", "/usr/local/bin", 3, Some("/repo"));
    assert!(
        rendered.contains("<key>StartCalendarInterval</key>"),
        "{rendered}"
    );
    assert!(rendered.contains("<integer>3</integer>"), "{rendered}");
    assert!(rendered.contains("<string>--apply</string>"), "{rendered}");
    assert!(rendered.contains("/repo"), "{rendered}");
    // An update re-renders an agent an older build installed: the new command,
    // on the hour and in the directory the old plist holds. It installs none.
    let dir = tempfile::tempdir().unwrap();
    let plist = dir.path().join("law-upkeep.plist");
    assert_eq!(installed(&plist), None);
    let old = rendered.replace("<string>decisions</string>", "<string>law</string>");
    assert_ne!(old, rendered);
    std::fs::write(&plist, old).unwrap();
    let (hour, workdir) = installed(&plist).unwrap();
    assert_eq!(
        render_plist(
            "/usr/local/bin/fno",
            "/usr/local/bin",
            hour,
            workdir.as_deref()
        ),
        rendered
    );
    // launchd reads the user's own LaunchAgents folder at login, no other.
    let user_home = PathBuf::from(std::env::var_os("HOME").unwrap());
    assert_eq!(launch_agents_dir(), user_home.join("Library/LaunchAgents"));
}

#[test]
fn the_door_refuses_an_unknown_subcommand_with_usage() {
    let code = run_upkeep(&["nope".to_string()]);
    assert_eq!(code, 2);
    assert_eq!(run_upkeep(&[]), 2);
}
