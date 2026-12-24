use super::*;
use crate::state::MuxRef;
use crate::AgentStatus;

fn contract(strategy: &str, preserves_id: bool, refusal: &str) -> ResolvedConversion {
    ResolvedConversion {
        strategy: strategy.to_string(),
        preserves_id,
        refusal: refusal.to_string(),
    }
}

fn pane_row(harness: &str, session_id: &str, pid: u32) -> RegistryEntry {
    let mut entry = RegistryEntry {
        name: "lead-delivery".to_string(),
        cwd: "/repo".to_string(),
        status: AgentStatus::Live,
        created_at: "2026-09-20T00:00:00Z".to_string(),
        ..Default::default()
    };
    entry.harness = Some(harness.to_string());
    entry.harness_session_id = Some(session_id.to_string());
    entry.substrate = Some("pane".to_string());
    entry.pid = Some(pid);
    entry.mux = Some(MuxRef {
        session: "fno".to_string(),
        pane_id: 2313,
    });
    entry
}

fn pane(pid: u32) -> PaneRead {
    PaneRead {
        session: "fno".to_string(),
        pane_id: 2313,
        child_pid: Some(pid),
    }
}

fn keeper(pid: u32, session_id: &str, cwd: &str) -> KeeperSighting {
    KeeperSighting {
        socket: "/state/mux/panes/fno-2313.sock".to_string(),
        keeper_pid: 900,
        child_pid: pid,
        cwd: cwd.to_string(),
        argv: vec![
            "pi".to_string(),
            "--session-id".to_string(),
            session_id.to_string(),
        ],
        stale: None,
        lane: "pane".to_string(),
    }
}

fn refusal_text(result: Result<ConvertPlan, ConvertRefusal>) -> String {
    match result {
        Ok(plan) => panic!("expected a refusal, got a plan: {plan:?}"),
        Err(refusal) => refusal.message(),
    }
}

#[test]
fn a_keeper_hosted_pane_plans_a_rebind_that_keeps_the_child() {
    let entry = pane_row("pi", "11111111-2222-3333-4444-555555555555", 4242);
    let plan = classify(
        &entry,
        &contract("keeper-rebind", true, ""),
        &[pane(4242)],
        &[keeper(
            4242,
            "11111111-2222-3333-4444-555555555555",
            "/repo",
        )],
    )
    .expect("a keeper-hosted pane converts");
    assert_eq!(plan.strategy, "keeper-rebind");
    assert!(plan.preserves_id);
    assert_eq!(plan.host.child_pid(), 4242);
    assert!(matches!(plan.host, ConvertHost::KeeperPane { .. }));
    // The rebind never stops anything: no step may claim a stop.
    assert!(
        !plan.steps.iter().any(|step| step.contains("stop")),
        "rebind steps must not stop the child: {:?}",
        plan.steps
    );
    assert!(plan.receipt().contains("keeper-rebind"));
}

#[test]
fn a_landed_handoff_with_an_unflipped_row_resumes_instead_of_refusing() {
    // The hand-off releases the pane, so the pane listing stops naming
    // the child. The keeper is still live on the thread lane. Refusing
    // here points the operator at `fno agent session resume`, which starts a
    // SECOND writer over a child that never stopped.
    let entry = pane_row("pi", "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee", 77);
    let mut moved = keeper(77, entry.harness_session_id.as_deref().unwrap(), &entry.cwd);
    moved.lane = "thread".to_string();
    moved.socket = "/state/mux/threads/worker.sock".to_string();

    let plan = classify(
        &entry,
        &contract("keeper-rebind", true, ""),
        // No pane hosts the child any more.
        &[],
        &[moved.clone()],
    )
    .expect("a landed hand-off is recoverable, not a refusal");
    assert!(plan.host.hand_off_landed());
    assert_eq!(plan.host.child_pid(), 77);
    assert_eq!(plan.host.pane(), None, "it seats no pane");
    assert!(
        plan.receipt().contains("/state/mux/threads/worker.sock"),
        "the receipt names where the keeper already is: {}",
        plan.receipt()
    );

    // The control: the same keeper on the PANE lane with no pane is a
    // genuine "nothing to convert", because no hand-off ever landed.
    let mut unmoved = moved.clone();
    unmoved.lane = "pane".to_string();
    let Err(refusal) = classify(
        &entry,
        &contract("keeper-rebind", true, ""),
        &[],
        &[unmoved],
    ) else {
        panic!("a pane-lane keeper with no pane is not a landed hand-off");
    };
    assert!(matches!(refusal, ConvertRefusal::Refused(_)));

    // The second control: only the keeper lane hands a socket off. A
    // handoff strategy that finds no pane has no session to convert,
    // and must never be handed a host that seats no pane.
    for strategy in ["server-resume", "client-resume"] {
        let Err(refusal) = classify(&entry, &contract(strategy, true, ""), &[], &[moved.clone()])
        else {
            panic!("{strategy} cannot resume a hand-off it never performs");
        };
        assert!(matches!(refusal, ConvertRefusal::Refused(_)));
    }
}

#[test]
fn a_handoff_strategy_stops_the_child_before_it_resumes() {
    for (harness, strategy) in [("codex", "server-resume"), ("claude", "client-resume")] {
        let entry = pane_row(harness, "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee", 77);
        let plan = classify(&entry, &contract(strategy, true, ""), &[pane(77)], &[])
            .expect("a bare pane converts on a handoff strategy");
        assert_eq!(plan.strategy, strategy);
        assert!(matches!(plan.host, ConvertHost::BarePane { .. }));
        let stop = plan
            .steps
            .iter()
            .position(|step| step.contains("stop pane child"))
            .expect("a handoff stops the child");
        let resume = plan
            .steps
            .iter()
            .position(|step| step.contains("resume") || step.contains("relaunch"))
            .expect("a handoff resumes the session");
        assert!(
            stop < resume,
            "the stop must precede the resume: {:?}",
            plan.steps
        );
    }
}

#[test]
fn an_unsupported_harness_refuses_with_its_declared_reason() {
    let entry = pane_row("opencode", "id-1", 5);
    let text = refusal_text(classify(
        &entry,
        &contract(
            "unsupported",
            false,
            "its thread-lane honesty is an open question",
        ),
        &[pane(5)],
        &[],
    ));
    assert!(text.contains("opencode"), "{text}");
    assert!(text.contains("open question"), "{text}");
}

#[test]
fn a_keeper_lane_pane_with_no_keeper_refuses_and_names_the_remedy() {
    let entry = pane_row("pi", "id-1", 4242);
    let text = refusal_text(classify(
        &entry,
        &contract("keeper-rebind", true, ""),
        &[pane(4242)],
        &[],
    ));
    assert!(text.contains("no live keeper"), "{text}");
    assert!(text.contains("fno agent session resume"), "{text}");
}

#[test]
fn a_keeper_answering_another_session_or_cwd_refuses() {
    let entry = pane_row("pi", "row-session", 4242);
    let text = refusal_text(classify(
        &entry,
        &contract("keeper-rebind", true, ""),
        &[pane(4242)],
        &[keeper(4242, "other-session", "/repo")],
    ));
    assert!(text.contains("other-session"), "{text}");
    assert!(text.contains("row-session"), "{text}");

    let text = refusal_text(classify(
        &entry,
        &contract("keeper-rebind", true, ""),
        &[pane(4242)],
        &[keeper(4242, "row-session", "/elsewhere")],
    ));
    assert!(text.contains("/elsewhere"), "{text}");
}
