use super::{down_gate, render_upgrade, restart_gate, verdict};
use crate::drift::{classify, DriftState, ExeFingerprint};
use std::path::PathBuf;

#[test]
fn every_unhealed_leg_fails_the_verdict() {
    assert_eq!(verdict(0, false, false, false), (true, "ok"));
    assert_eq!(
        verdict(1, false, false, false),
        (false, "FAILED"),
        "a failed daemon leg"
    );
    assert_eq!(
        verdict(0, true, false, false),
        (false, "FAILED"),
        "a failed mux leg"
    );
    assert_eq!(
        verdict(0, false, true, false),
        (false, "FAILED"),
        "a spared store keeper"
    );
    assert_eq!(
        verdict(0, false, false, true),
        (false, "FAILED"),
        "a failed codex upgrade leg"
    );
}

/// The failure receipt reports incompleteness plus the daemon's own
/// cause. It never claims which build the daemon runs: a serving daemon
/// can fail the swap's status read (2026-11-06: "not running build
/// 80081dd" printed while the daemon served that exact build).
#[test]
fn failed_summary_names_incompleteness_and_cause_never_the_build_verdict() {
    let line = super::failed_summary_line(
        "80081dd4f79f",
        "daemon answered agent.status with an error: handlers warming up",
    );
    assert!(line.contains("restart did not complete"), "{line}");
    assert!(line.contains("build on disk 80081dd4f79f"), "{line}");
    assert!(line.contains("handlers warming up"), "{line}");
    assert!(
        !line.contains("is not running build"),
        "the old verdict lied about the running build: {line}"
    );
    let mux = super::skipped_legs_line(true);
    let stale = super::skipped_legs_line(false);
    assert!(mux.contains("the mux kill,"), "{mux}");
    assert!(stale.contains("the stale-idle mux heal,"), "{stale}");
    for line in [&mux, &stale] {
        assert!(line.contains("the daemon leg failed first"), "{line}");
        assert!(line.ends_with("did not run."), "{line}");
    }
}

#[test]
fn render_restart_names_both_pids_and_the_forced_path() {
    use super::render_restart;
    use crate::client::{RestartError, RestartOutcome};
    let ok = Ok(RestartOutcome {
        old_pid: Some(100),
        new_pid: 200,
        forced: false,
        note: None,
    });
    let (out, err, code) = render_restart(&ok);
    assert_eq!(out.as_deref(), Some("restarted: pid 100 -> 200"));
    assert!(err.is_none());
    assert_eq!(code, 0);

    let was_down = Ok(RestartOutcome {
        old_pid: None,
        new_pid: 200,
        forced: false,
        note: None,
    });
    let (out, err, code) = render_restart(&was_down);
    assert!(out
        .unwrap()
        .starts_with("daemon was not running; started fresh"));
    assert!(err.is_none());
    assert_eq!(code, 0);

    let failed: Result<RestartOutcome, RestartError> = Err(RestartError::SigkillFailed {
        pid: 5,
        reason: "EPERM".into(),
    });
    let (out, err, code) = render_restart(&failed);
    assert!(out.is_none());
    assert!(err.unwrap().contains("fno-agent:"));
    assert_eq!(
        code, 1,
        "a failed restart is loud, never a silent restarted"
    );
}

#[test]
fn render_upgrade_failed_claims_no_success() {
    use crate::codex_daemon_upgrade::UpgradeOutcome;
    let failed = UpgradeOutcome::Failed {
        reason: "threads missing after the restart".into(),
        threads: vec![],
        missing_ids: vec!["thr-9".into()],
    };
    let (out, err, failed) = render_upgrade(&failed);
    assert!(out.is_empty());
    let first = err.first().map(String::as_str).unwrap_or("");
    assert!(first.contains("FAILED"));
    assert!(first.contains("thr-9"));
    assert!(failed, "only a failed upgrade fails the command");
}

#[test]
fn gate_swaps_only_on_measured_drift() {
    let fp = ExeFingerprint {
        path: PathBuf::from("/x"),
        mtime_nanos: 1,
        size: 1,
    };
    let drifted = classify(
        Some(&fp),
        Some(&ExeFingerprint {
            size: 2,
            ..fp.clone()
        }),
    );
    assert!(restart_gate(&drifted));
    assert!(!restart_gate(&classify(Some(&fp), Some(&fp))));
    assert!(!restart_gate(&classify(None, Some(&fp))));
}

/// The ensure contract: `--if-down` swaps only a measured-down daemon. A
/// serving daemon (fresh or drifted) is never bounced, and `Unknown` never
/// swaps on a guess - a wedged daemon belongs to the plain restart.
#[test]
fn down_gate_swaps_only_a_measured_down_daemon() {
    let fp = ExeFingerprint {
        path: PathBuf::from("/x"),
        mtime_nanos: 1,
        size: 1,
    };
    assert!(down_gate(&DriftState::DaemonDown));
    assert!(!down_gate(&DriftState::Fresh));
    assert!(!down_gate(&DriftState::Unknown));
    assert!(!down_gate(&DriftState::Drifted {
        running: fp.clone(),
        on_disk: fp,
    }));
}

/// AC4: the post-mux keeper pass launches only on a PROVEN kill - the
/// selector's summary naming a killed session. Report-only rows, a lost
/// summary, and a failed leg read as not-proven.
#[test]
fn post_mux_pass_needs_a_proven_kill() {
    let parse = |v: serde_json::Value| Some(serde_json::from_value::<super::MuxKill>(v).unwrap());
    let killed =
        parse(serde_json::json!({ "sessions": [ { "session": "main", "killed": true } ] }));
    let spared =
        parse(serde_json::json!({ "sessions": [ { "session": "main", "killed": false } ] }));
    assert!(super::post_mux_kill(&killed));
    assert!(!super::post_mux_kill(&spared));
    assert!(!super::post_mux_kill(&None));
    assert!(!super::post_mux_kill(&parse(serde_json::json!({}))));
}

/// One server refusing on unkept panes is named and skipped; the others
/// still read as restarted, and a lost summary keeps the generic line.
#[test]
fn mux_server_lines_per_server() {
    let kill: super::MuxKill = serde_json::from_value(serde_json::json!({ "sessions": [
        { "session": "main", "killed": true, "preserved": [{}, {}], "ended": [] },
        { "session": "x-ae7d-spike", "killed": false, "unkept": 6, "refusal": "..." },
        { "session": "wedge", "killed": false, "failed": true },
    ] }))
    .unwrap();
    assert_eq!(
        super::mux_server_lines(&kill),
        vec![
            "fno restart: mux server main: restarted (2 kept pane(s) preserved).".to_string(),
            "fno restart: mux server x-ae7d-spike: skipped, 6 unkept pane(s).".to_string(),
            "fno restart: mux server wedge: the kill failed; it still runs the old build."
                .to_string(),
        ]
    );
    let failed = super::mux_failed_line(Some(&kill));
    assert!(
        failed.contains("x-ae7d-spike") && !failed.contains("main"),
        "{failed}"
    );
    assert_eq!(
        super::mux_failed_line(None),
        "fno restart: the mux leg failed; its refusal is above."
    );
}
