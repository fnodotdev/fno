use super::hop_cut_tests::{MissingBin, SandboxClaimRoot};
use super::*;

/// Points `FNO_MERGE_FLOW_CEILING_SECS` at a zero ceiling for one test: the
/// wall is already spent, so the first stage boundary must trip. The prior
/// value is restored on every exit path, mirroring the env guards in
/// hop_cut_tests.
struct ZeroCeiling(Option<std::ffi::OsString>);

impl ZeroCeiling {
    fn set() -> Self {
        let prior = std::env::var_os("FNO_MERGE_FLOW_CEILING_SECS");
        std::env::set_var("FNO_MERGE_FLOW_CEILING_SECS", "0");
        ZeroCeiling(prior)
    }
}

impl Drop for ZeroCeiling {
    fn drop(&mut self) {
        match self.0.take() {
            Some(v) => std::env::set_var("FNO_MERGE_FLOW_CEILING_SECS", v),
            None => std::env::remove_var("FNO_MERGE_FLOW_CEILING_SECS"),
        }
    }
}

/// Two contracts over one fixture (the G3 scope caps this file's net test
/// declarations): a spent ceiling refuses at the first pre-effect stage
/// boundary with a held receipt naming the ceiling, the live stage and the
/// elapsed wall, and the flow exits nonzero; and every line the flow emits
/// reaches the caller's sink live, in order, so a run killed mid-flow keeps
/// the lines it already produced. The tempdir carries no origin and the
/// durable-grant arm has no row for PR 7, so without the ceiling the flow
/// still answers through today's early held exits - none of whose reasons
/// name the ceiling - which is exactly the gap the trip half owns.
#[test]
fn a_spent_ceiling_trips_and_its_lines_stream_live_to_the_sink() {
    let _zero = ZeroCeiling::set();
    let _poison = MissingBin::poison();
    let dir = tempfile::tempdir().expect("tempdir");
    let _claims = SandboxClaimRoot::at(dir.path());
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::<(bool, String)>::new()));
    let captured = std::rc::Rc::clone(&seen);
    let flow = run_flow(
        &["7".to_string()],
        dir.path(),
        "durable_grant",
        300,
        Some(Box::new(move |err, line: &str| {
            captured.borrow_mut().push((err, line.to_string()));
        })),
    );
    assert_eq!(flow.exit_code, 2, "a ceiling trip exits 2");
    let receipt = flow
        .receipt
        .as_ref()
        .expect("a ceiling trip carries a receipt row");
    assert_eq!(
        receipt.get("outcome").and_then(Value::as_str),
        Some("held"),
        "the trip receipt reads held: {receipt}"
    );
    assert_eq!(receipt.pointer("/stage_seconds"), Some(&json!({})));
    let reason = receipt.get("reason").and_then(Value::as_str).unwrap_or("");
    assert!(
        reason.contains("ceiling"),
        "the trip reason must name the ceiling: {reason}"
    );
    assert!(
        reason.contains("pr-worktree resolve"),
        "the trip reason must name the live stage: {reason}"
    );
    assert!(
        reason.contains("after "),
        "the trip reason must carry the elapsed wall: {reason}"
    );
    assert!(
        !seen.borrow().is_empty(),
        "the sink received the lines live"
    );
    assert_eq!(
        &*seen.borrow(),
        &flow.lines,
        "the sink stream matches the drained lines in write order"
    );
}

#[test]
fn ceiling_message_names_finished_stage_times() {
    let mut ceiling = FlowCeiling::start(0);
    ceiling.record("worktree resolve", Duration::from_millis(250));
    ceiling.record("merge lock wait", Duration::from_millis(500));
    let reason = ceiling.tripped("decide").expect("ceiling spent");
    assert!(reason.contains("worktree resolve: 0.250s"), "{reason}");
    assert!(reason.contains("merge lock wait: 0.500s"), "{reason}");
    let mut flow = FlowResult::new();
    record_stage_times(&mut flow, &ceiling);
    assert_eq!(emit_ceiling_trip(&mut flow, 7, &reason), 2);
    let receipt = flow.receipt.unwrap();
    assert_eq!(
        receipt.pointer("/stage_seconds/worktree resolve"),
        Some(&json!(0.25))
    );
    assert_eq!(
        receipt.pointer("/stage_seconds/merge lock wait"),
        Some(&json!(0.5))
    );
    {
        let mut ceiling = FlowCeiling::start(120);
        ceiling.record("decide", Duration::from_millis(2500));
        let mut flow = FlowResult::new();
        record_stage_times(&mut flow, &ceiling);
        let decision =
            json!({"outcome":"authorized", "step_seconds":[{"name":"coverage", "seconds":1.5}]});
        emit_authorized_outcome(&mut flow, 7, &decision, "squash");
        let receipt = flow.receipt.unwrap();
        assert_eq!(receipt.pointer("/stage_seconds/decide"), Some(&json!(2.5)));
        assert_eq!(
            receipt.pointer("/step_seconds/0/seconds"),
            Some(&json!(1.5))
        );
        let printed: Value = serde_json::from_str(flow.lines.last().unwrap().1.trim()).unwrap();
        assert_eq!(printed, receipt);
    }
    {
        let mut ceiling = FlowCeiling::start(120);
        ceiling.start = Instant::now() - Duration::from_secs(75);
        ceiling.excluded = Duration::from_secs(70);
        assert!(!ceiling.spent());
        let budget = ceiling.clamp(Duration::from_secs(120));
        assert!(budget >= Duration::from_secs(114));
        assert!(budget <= Duration::from_secs(115));
    }
    {
        let mut ceiling = FlowCeiling::start(120);
        let earlier_wait = Duration::from_secs(70);
        ceiling.excluded = earlier_wait + Duration::from_secs(12);
        ceiling.record_work("decide", Duration::from_secs(20), earlier_wait);
        let mut flow = FlowResult::new();
        record_stage_times(&mut flow, &ceiling);
        emit(&mut flow, 7, "held", "fixture", "none", false, None);
        assert_eq!(
            flow.receipt.unwrap().pointer("/stage_seconds/decide"),
            Some(&json!(8.0))
        );
    }
}

// The ceiling read ladder (flag > env > config > default, env 0 genuine) is
// owned by the agents_config tests beside merge_gh_read_secs's own ladder.
