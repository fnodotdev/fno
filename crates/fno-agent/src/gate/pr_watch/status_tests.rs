use super::*;
use serde_json::json;

fn end(cut: &[&str], ran: &[&str]) -> EndRec {
    let phase_s: serde_json::Map<String, Value> = ran
        .iter()
        .map(|arm| (arm.to_string(), json!(4.0)))
        .collect();
    EndRec::from_value(None, &json!({ "cut": cut, "phase_s": phase_s }))
}

#[test]
fn a_fleet_tail_streak_counts_runs_and_a_lane_cut_stays_named_beside_it() {
    let ends = vec![
        end(&["watchdog"], &[]),
        end(&[], &[]),
        end(&["watchdog"], &[]),
        end(&["watchdog"], &[]),
    ];
    assert_eq!(
        cut_streak(&ends, "watchdog"),
        3,
        "the off-cadence tick is no run, so it neither counts nor breaks the streak"
    );
    let ends = vec![
        end(&["watchdog"], &[]),
        end(&[], &["watchdog"]),
        end(&["watchdog"], &[]),
    ];
    assert_eq!(
        cut_streak(&ends, "watchdog"),
        1,
        "a run that finished resets the count"
    );
    assert_eq!(cut_streak(&ends, "stranded"), 0);

    let lane = vec!["pr_watch_merge cut: slice spent".to_string()];
    let streak = vec![("watchdog cut: 30s".to_string(), FLEET_TAIL_CUT_STREAK)];
    let CutReport::Unhealthy { detail, pr_lane } = cut_report(lane, streak) else {
        panic!("a lane cut reads unhealthy");
    };
    assert!(pr_lane, "the lane cut keeps the late-settle claim");
    assert!(detail.contains("pr_watch_merge cut"), "{detail}");
    assert!(
        detail.contains("watchdog cut: 30s (3 runs in a row)"),
        "{detail}"
    );
    let one_tail_cut = vec![("stranded cut: x".to_string(), 1)];
    assert_eq!(
        cut_report(Vec::new(), one_tail_cut),
        CutReport::Tail(Some("stranded cut: x".to_string()))
    );
}

#[test]
fn a_failing_arm_under_a_clean_streak_is_named_and_never_reads_as_zero_broken_ticks() {
    let failing = Some("pr_watch_sweep (sweep_failed)");
    assert_eq!(
        wedged_cause(0, 3, failing).as_deref(),
        Some("the newest run of pr_watch_sweep (sweep_failed) failed")
    );
    let streak = wedged_cause(3, 3, failing).expect("a full streak reads wedged");
    assert!(streak.contains("each of the last 3 ticks"), "{streak}");
    assert_eq!(wedged_cause(2, 3, None), None);
}
fn platform_inputs() -> Inputs {
    Inputs {
        cfg: Cfg {
            enabled: true,
            ..Default::default()
        },
        loaded: true,
        launch_agents_dir: PathBuf::new(),
        plist_mtime: None,
        now: 0.0,
        events: PathBuf::new(),
        watcher_state: PathBuf::new(),
        cwd: PathBuf::new(),
    }
}

fn empty_marks() -> Marks {
    Marks {
        last_tick: None,
        last_attempt: None,
        last_end: None,
        completed_tick: None,
        recent_ends: Vec::new(),
        merge_scan: None,
        arm_rows: Vec::new(),
    }
}

#[test]
fn verdict_on_reads_the_platform_verdict_off_macos_and_keeps_the_macos_arms() {
    let leg = LegFacts {
        stale: false,
        failing: None,
    };
    let v = verdict_on(&platform_inputs(), &empty_marks(), &leg, false);
    assert_eq!(v.word, "dead");
    assert_eq!(v.detail, "The PR watcher's schedule exists on macOS only.");
    assert_eq!(v.fix, None);
    let mut disabled = platform_inputs();
    disabled.cfg.enabled = false;
    let v = verdict_on(&disabled, &empty_marks(), &leg, false);
    assert_eq!(
        v.word, "dead",
        "the platform gate sits before the enabled check, so a disabled config reads the platform verdict too"
    );
    assert_eq!(v.detail, "The PR watcher's schedule exists on macOS only.");
    let v = verdict_on(&platform_inputs(), &empty_marks(), &leg, true);
    assert_eq!(v.word, "dead");
    assert_eq!(v.detail, "enabled but no LaunchAgent plist installed");
    assert_eq!(v.fix, Some("fno do pr watch install".to_string()));
}
