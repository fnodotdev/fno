use super::*;

fn holder() -> (String, Option<String>) {
    ("Ellery".into(), Some("sess-123".into()))
}

#[test]
fn org_remote_units_guard_their_contracts() {
    // The plan refuses what it declares: no target, no @ split, no
    // scope, an unexpected argument, and a holder with no session id
    // (the retro's join key).
    assert!(plan_handoff(&[], "fno", holder(), "t0").is_err());
    // No @ split in the target.
    assert!(plan_handoff(&["Quinlan".into()], "fno", holder(), "t").is_err());
    assert!(plan_handoff(&["Q@h".into()], "fno", ("E".into(), None), "t").is_err());
    // The happy plan: the pending record carries the join keys, and the
    // ssh argv names the remote leg with every argument spelled.
    let plan = plan_handoff(&["Quinlan@mac2".into()], "fno", holder(), "t9").expect("plans");
    assert_eq!(plan.host, "mac2");
    assert_eq!(plan.pending.successor_name, "Quinlan");
    assert_eq!(plan.pending.predecessor_name, "Ellery");
    assert_eq!(
        plan.pending.predecessor_session.as_deref(),
        Some("sess-123")
    );
    let line = plan.ssh_argv.join(" ");
    assert!(line.contains("record-succession"));
    assert!(line.contains("'--scope'"));
    assert!(line.contains("'fno'"));
    assert!(line.contains("'--successor'"));
    assert!(line.contains("'Quinlan'"));
    assert!(line.contains("'sess-123'"));
    // scope_of reads the flag the relay leg resolves the holder with.
    assert_eq!(
        scope_of(&["x".into(), "--scope".into(), "fno.org".into()]),
        Some("fno.org")
    );
    assert_eq!(scope_of(&["x".into()]), None);
}
