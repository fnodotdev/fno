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

/// The flow's wall ceiling: a spent ceiling refuses at the first pre-effect
/// stage boundary with a held receipt naming the ceiling, the live stage and
/// the elapsed wall, and the flow exits nonzero. The tempdir carries no
/// origin and the durable-grant arm has no row for PR 7, so without the
/// ceiling the flow still answers through today's early held exits - none of
/// whose reasons name the ceiling - which is exactly the gap this test owns.
#[test]
fn a_spent_ceiling_trips_at_the_first_stage_boundary() {
    let _zero = ZeroCeiling::set();
    let _poison = MissingBin::poison();
    let dir = tempfile::tempdir().expect("tempdir");
    let _claims = SandboxClaimRoot::at(dir.path());
    let flow = run_flow(&["7".to_string()], dir.path(), "durable_grant", 300);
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
}

// The ceiling read ladder (flag > env > config > default, env 0 genuine) is
// owned by the agents_config tests beside merge_gh_read_secs's own ladder.
