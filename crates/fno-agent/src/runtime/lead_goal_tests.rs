use super::*;

#[test]
fn an_unresponsive_provider_action_times_out_at_its_bound() {
    // The bounded join: an action that never completes must return Err
    // at the fire's bound instead of holding the stop open on a wedged
    // runtime. The injected bound is an instruction the floor keeps.
    crate::loopcheck::stopgate_stamp_fire(
        100,
        std::time::Instant::now() + std::time::Duration::from_secs(30),
        0,
    );
    let started = std::time::Instant::now();
    let out: Result<String, String> = run_on_provider_thread(|| loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
    });
    let elapsed = started.elapsed();
    let error = out.expect_err("an unresponsive action must time out");
    assert!(error.contains("timed out"), "{error}");
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "the join waited {elapsed:?}, far past its bound"
    );
}

#[test]
fn goal_receipt_refuses_a_different_continuation_owner() {
    let goal = NativeGoal {
        thread_id: "thread-1".to_string(),
        objective: "$fno:lead x-aaaa".to_string(),
        status: GoalStatus::Active,
        usage: GoalUsage::default(),
    };
    assert!(goal_receipt("thread-1", "x-aaaa", "lead:x-bbbb", &goal).is_err());
}

#[test]
fn goal_set_contract_does_not_offer_clear_and_keeps_lead_scope_pinned() {
    assert!(goal_set_contract("/goal clear", "x-aaaa", "thread-1").is_err());
    assert!(goal_set_contract("/goal $fno:lead x-bbbb", "x-aaaa", "thread-1").is_err());
    assert!(goal_set_contract("/goal $fno:lead x-aaaa", "", "thread-1").is_err());
    assert_eq!(
        goal_set_contract("/goal resume", "scope-a", "thread-1").unwrap(),
        ("$fno:lead scope-a".to_string(), "lead:scope-a".to_string())
    );
    assert!(goal_set_contract("/goal resume", "", "thread-1").is_err());
    assert_eq!(
        goal_set_contract("/goal keep working", "", "thread-1").unwrap(),
        ("keep working".to_string(), "target:thread-1".to_string())
    );
}
