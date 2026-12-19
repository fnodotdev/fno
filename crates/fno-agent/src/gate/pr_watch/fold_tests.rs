use super::*;

#[test]
fn fold_catchup_roots_leads_with_the_registered_checkout() {
    // Real dirs: the fold keeps only roots that exist on disk.
    let tmp = tempfile::tempdir().unwrap();
    let reg = tmp.path().join("reg");
    let stale = tmp.path().join("stale");
    let other = tmp.path().join("other");
    for dir in [&reg, &stale, &other] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let cwds = vec![
        reg.display().to_string(),
        stale.display().to_string(),
        other.display().to_string(),
    ];
    let origins = |p: &Path| {
        if p == reg || p == stale {
            Some("u1".to_string())
        } else {
            Some("u2".to_string())
        }
    };
    let roots = fold_catchup_roots(cwds, Some(reg.clone()), &origins);
    assert_eq!(roots, vec![reg.clone(), other.clone()]);
}

#[test]
fn registered_checkout_from_pin_walks_to_git_and_refuses_non_allow() {
    let tmp = tempfile::tempdir().unwrap();
    let checkout = tmp.path().join("checkout");
    std::fs::create_dir_all(checkout.join("cli/deep")).unwrap();
    std::fs::write(checkout.join(".git"), b"worktree").unwrap();
    let pin = serde_json::json!({
        "decision": "allow",
        "path": checkout.join("cli/deep").display().to_string(),
    });
    let got = registered_checkout_from_pin(&pin.to_string());
    assert_eq!(got, Some(checkout.clone()));
    let denied = serde_json::json!({"decision": "refuse", "path": checkout.join("cli").display().to_string()});
    assert_eq!(registered_checkout_from_pin(&denied.to_string()), None);
    let absent = serde_json::json!({"decision": "allow", "path": tmp.path().join("nope")});
    assert_eq!(registered_checkout_from_pin(&absent.to_string()), None);
}
