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
    // The argv's first word is the program: the hop is never `ssh ssh ...`.
    let hop = plan.command();
    assert_eq!(hop.get_program(), "ssh");
    assert_eq!(hop.get_args().next(), Some(std::ffi::OsStr::new("-o")));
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
    // The remote grant has no terminal. Only an ssh server above it, over a
    // fully read ancestry, stands in for one.
    let over_ssh = |parent: &str| {
        let row = |pid, ppid, command: &str| {
            (
                pid,
                crate::proc_table::ProcRow {
                    pid,
                    ppid,
                    state: 'S',
                    elapsed_s: 0,
                    cpu_pct: 0.0,
                    rss_kb: 0,
                    command: command.into(),
                },
            )
        };
        let table: std::collections::BTreeMap<_, _> =
            [row(9, 1, parent), row(1, 0, "/sbin/launchd")].into();
        crate::spawn_context::ancestry_names_sshd_from_table(&table, &|_| None, 9)
    };
    assert!(over_ssh("sshd-session: u@notty"));
    assert!(over_ssh("/usr/sbin/sshd -D"));
    assert!(!over_ssh("-zsh"));
}
