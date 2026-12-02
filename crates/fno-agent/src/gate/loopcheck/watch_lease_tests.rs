use super::*;

/// A holder-side fixture acquired under an explicit claims root.
fn live_claim_opts(root: &std::path::Path) -> crate::claims::AcquireOpts {
    crate::claims::AcquireOpts {
        root: Some(root.to_path_buf()),
        ..Default::default()
    }
}

#[test]
fn held_by_other_refusal_names_the_holder_and_the_remedy_without_the_arm_hint() {
    // AC3-HP: manifest names holder `a`, lockfile held by `b`.
    let td = tempfile::TempDir::new().unwrap();
    let _ = crate::claims::acquire(
        "node:x-b445t",
        "target-session:b",
        live_claim_opts(td.path()),
    );
    let cause = renew_cause("node:x-b445t", "target-session:a", None, Some(td.path()));
    let refusal = renewal_refusal(&cause).expect("held-by-other is permanent");
    assert!(refusal.contains("target-session:b"), "{refusal}");
    assert!(refusal.contains("fno do target start <node>"), "{refusal}");
}

/// A pid-anchored claim with no TTL, acquired the spawn-handover way.
fn pid_liveness_opts(root: &std::path::Path) -> crate::claims::AcquireOpts {
    crate::claims::AcquireOpts {
        root: Some(root.to_path_buf()),
        pid: Some(std::process::id()),
        ..Default::default()
    }
}

#[test]
fn pid_liveness_unchanged_renewal_holds_the_lease_for_a_live_pid() {
    //: a spawn-handover worker (claim acquire --pid, no TTL) arms the
    // sanctioned watcher and stops. Its claim carries a NULL expires_at,
    // so renew has no deadline to extend and answers unchanged
    // (refreshed: false) on every stop; the old classification read that
    // as Contended and refused every watching idle, 5+ consecutive. The
    // anchored pid IS the lease: unchanged plus a LIVE verdict is a held
    // lease, and the tag idles. The store answer itself must stay
    // unchanged - the interpretation changes, never the wire answer.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let td = tempfile::TempDir::new().unwrap();
    let home = td.path().join("agents-home");
    std::fs::create_dir_all(&home).unwrap();
    let saved_home = std::env::var_os("FNO_AGENT_HOME");
    std::env::set_var("FNO_AGENT_HOME", &home);

    let _ = crate::claims::acquire(
        "node:x-p1dl",
        "target-session:me",
        pid_liveness_opts(td.path()),
    );
    let outcome = crate::claims::renew("node:x-p1dl", "target-session:me", 60_000, Some(td.path()));
    assert!(
        matches!(outcome, Ok(false)),
        "a ttl-less claim has no deadline to extend: {outcome:?}"
    );
    let holds = renewal_holds(
        "node:x-p1dl",
        "target-session:me",
        &outcome,
        Some(td.path()),
    );
    match saved_home {
        Some(v) => std::env::set_var("FNO_AGENT_HOME", v),
        None => std::env::remove_var("FNO_AGENT_HOME"),
    }
    assert!(holds, "live pid + unchanged must read as a held lease");
}

#[test]
fn watch_target_never_reads_pr_zero_or_non_numbers() {
    // AC1-ERR: pr="0" is no PR, never PR zero.
    assert_eq!(watch_target("ci", Some("0")), ("ci", None));
    // AC1-EDGE: non-numbers and non-positives all read absent.
    assert_eq!(watch_target("review", Some("pending")), ("review", None));
    assert_eq!(watch_target("ci", Some("")), ("ci", None));
    assert_eq!(watch_target("ci", Some("-3")), ("ci", None));
    assert_eq!(watch_target("local", Some("0")), ("local", None));
}
