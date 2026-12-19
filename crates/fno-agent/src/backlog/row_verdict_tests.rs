use super::*;

fn entry() -> RegistryEntry {
    RegistryEntry::new(
        Some("sid-verdict".into()),
        crate::state::Lineage::unproven("row_verdict test"),
    )
}

fn working_leg(ttl_ms: Option<u64>, received_at: &str) -> Option<crate::state::InsideLegReport> {
    Some(crate::state::InsideLegReport {
        state: InsideLegState::Working,
        seq: 1,
        reason: None,
        received_at: received_at.to_string(),
        ttl_ms,
        posture: None,
    })
}

#[test]
fn ac1_ac2_the_door_walks_evidence_order_and_the_vendor_fold() {
    // AC1: a working inside-leg report inside its TTL is Live, and an
    // unread vendor listing resolves to nothing and flips nothing.
    let mut e = entry();
    e.inside_leg = working_leg(Some(90_000), &crate::daemon::now_rfc3339_like());
    assert_eq!(fno_verdict(&e), RowVerdict::Live("inside_leg"));
    assert_eq!(
        reconcile(&fno_verdict(&e), None),
        RowVerdict::Live("inside_leg")
    );

    // AC2: no pid, no report and no outcome is Unknown, never Finished,
    // and the door never branches on the harness name.
    let mut a = entry();
    a.harness = Some("claude".into());
    let mut b = entry();
    b.harness = Some("codex".into());
    for e in [&a, &b] {
        assert_eq!(
            fno_verdict(e),
            RowVerdict::Unknown(
                "no terminal status, no live inside-leg report, no recorded pid".into()
            )
        );
    }

    // The ladder below the TTL rung: terminal status finishes, an
    // expired report decides nothing, a pid proven gone finishes, a
    // live pid holds the row live.
    let mut e = entry();
    e.status = crate::AgentStatus::Exited;
    assert!(matches!(fno_verdict(&e), RowVerdict::Finished(_)));

    let mut e = entry();
    e.inside_leg = working_leg(Some(90_000), "2020-01-01T00:00:00Z");
    assert!(matches!(fno_verdict(&e), RowVerdict::Unknown(_)));

    let mut gone = entry();
    gone.pid = Some(reaped_pid());
    assert!(matches!(fno_verdict(&gone), RowVerdict::Finished(_)));

    let mut live = entry();
    live.pid = Some(std::process::id());
    assert_eq!(fno_verdict(&live), RowVerdict::Live("pid"));

    // The vendor fold: a recognized word resolves only an Unknown, a
    // decided fno verdict wins, and drift names the disagreement while
    // staying silent on agreement, silence, and undecided rows.
    let unknown = fno_verdict(&entry());
    assert_eq!(
        reconcile(&unknown, Some("done")),
        RowVerdict::Finished("vendor word 'done'".into())
    );
    assert_eq!(
        reconcile(&unknown, Some("working")),
        RowVerdict::Live("vendor")
    );
    // The other live spellings the lanes emit stay live words.
    for word in [
        "busy",
        "blocked",
        "needs input",
        "ready",
        "live",
        "spawning",
    ] {
        assert_eq!(reconcile(&unknown, Some(word)), RowVerdict::Live("vendor"));
    }
    assert!(matches!(
        reconcile(&unknown, Some("mystery")),
        RowVerdict::Unknown(_)
    ));

    let decided = RowVerdict::Live("pid");
    assert_eq!(reconcile(&decided, Some("done")), decided);
    assert!(drift(&decided, Some("done")).is_some());
    assert!(drift(&decided, Some("working")).is_none());
    assert!(drift(&decided, None).is_none());
    assert!(drift(&unknown, Some("done")).is_none());

    // The role-vacancy read: the reversible word never vacates on the
    // word alone. Orphaned with a live pid holds, Orphaned with a
    // reaped pid vacates, and Orphaned with no evidence at all holds -
    // an undecided reader never hands a role away. The decided words
    // keep the legacy list.
    let mut quiet_live = entry();
    quiet_live.status = crate::AgentStatus::Orphaned;
    quiet_live.pid = Some(std::process::id());
    assert!(!finished(&quiet_live));
    assert!(!finished_json(
        &serde_json::json!({"name": "lead", "status": "orphaned", "pid": std::process::id()})
    ));

    let mut quiet_dead = entry();
    quiet_dead.status = crate::AgentStatus::Orphaned;
    quiet_dead.pid = Some(reaped_pid());
    assert!(finished(&quiet_dead));

    let mut undecidable = entry();
    undecidable.status = crate::AgentStatus::Orphaned;
    assert!(!finished(&undecidable));
    assert!(!finished_json(&serde_json::json!({
        "name": "lead", "status": "orphaned",
    })));

    for word in ["exited", "failed", "permanent_dead"] {
        assert!(finished_json(&serde_json::json!({
            "name": "lead", "status": word,
        })));
    }
    assert!(!finished_json(&serde_json::json!({
        "name": "lead", "status": "busy",
    })));
}
