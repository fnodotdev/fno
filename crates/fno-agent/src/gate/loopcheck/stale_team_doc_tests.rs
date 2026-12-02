use super::*;
use std::time::Duration;

#[test]
fn lead_decide_holds_the_drain_reserve_on_entry() {
    // The Team route enters the lead path under a fire stamped reserve 0
    // (the entry stamp is driver-blind now). The hold on the first line
    // is what arms the drain slice on BOTH lead routes; a missing
    // manifest lets the call return at its first read with the hold
    // already landed.
    let dir = tempfile::tempdir().unwrap();
    let parsed = LoopCheckArgs {
        state_path: dir.path().join("no-such-lead.md"),
        transcript_path: dir.path().join("t.jsonl"),
        cwd: dir.path().to_path_buf(),
        global_settings_path: None,
        events_path: Some(dir.path().join("events.jsonl")),
        global_events_path: Some(dir.path().join("global-events.jsonl")),
        settings_path: None,
        ledger_path: None,
        gh_budget_ledger: None,
        now_override: None,
        gh_bin: "/nonexistent-gh".into(),
        git_bin: "/nonexistent-git".into(),
        author_harness_override: Some("none".into()),
        hook_input_stdin: false,
        driver: "target".into(),
        fno_bin: "/nonexistent-fno".into(),
        read_timeout_ms: None,
        harness: None,
        harness_session: None,
        continuation_owner: "loop_check".into(),
    };
    super::stopgate_stamp_fire(0, std::time::Instant::now() + Duration::from_secs(50), 0);
    let (code, out) = lead_decide(&parsed, None);
    assert_eq!(code, 0);
    assert!(out.contains("no lead manifest"), "{out}");
    // The reserve is armed despite the driver-blind stamp: pre-drain
    // reads clamp to remaining-minus-reserve (34s) under the 30s read
    // ceiling, so 30s stands; the drain reads the full remaining.
    let pre_drain = super::stopgate_read_timeout();
    assert!(
        pre_drain <= Duration::from_secs(30) && pre_drain >= Duration::from_secs(29),
        "{pre_drain:?}"
    );
    let drain = super::stopgate_drain_timeout();
    assert!(
        drain <= Duration::from_secs(50) && drain >= Duration::from_secs(49),
        "{drain:?}"
    );
}
