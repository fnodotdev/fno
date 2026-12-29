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
    // enabled=false is true on every OS: the enabled gate reads before the
    // platform gate, so a disabled watcher stays disabled and quiet.
    let mut disabled = platform_inputs();
    disabled.cfg.enabled = false;
    for macos in [false, true] {
        let v = verdict_on(&disabled, &empty_marks(), &leg, macos);
        assert_eq!(v.word, "disabled");
        assert_eq!(v.detail, "pr_watch.enabled=false");
        assert_eq!(v.fix, None);
    }
    let v = verdict_on(&platform_inputs(), &empty_marks(), &leg, true);
    assert_eq!(v.word, "dead");
    assert_eq!(v.detail, "enabled but no LaunchAgent plist installed");
    assert_eq!(v.fix, Some("fno do pr watch install".to_string()));
    // quiet_skip is the heal's first gate after the disabled skip: off a
    // launchd host there is no launchd schedule to bounce, so an enabled
    // watcher reads the platform refusal and a launchd host proceeds. The
    // parity fixtures ride the LaunchAgents pin, so their macOS receipts
    // hold on Linux CI; these asserts run the pinless product path.
    // config_candidates reads <cwd>/.fno/config.toml, so the enabled fixture
    // lives there, under the env lock parallel tests take before touching
    // FNO_CONFIG.
    let _env = crate::claims::test_env_lock().lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".fno")).unwrap();
    std::fs::write(
        dir.path().join(".fno/config.toml"),
        "[pr_watch]\nenabled = true\n",
    )
    .unwrap();
    assert_eq!(
        crate::gate::pr_watch::heal::quiet_skip(dir.path(), false),
        Some((
            "pr-watch heal: the PR watcher's schedule exists on macOS only; nothing to heal\n"
                .to_string(),
            0
        ))
    );
    assert_eq!(
        crate::gate::pr_watch::heal::quiet_skip(dir.path(), true),
        None
    );
}

const GOLDEN_NOW: f64 = 1_800_000_000.0;

fn iso_before(secs: f64) -> String {
    chrono::DateTime::from_timestamp(GOLDEN_NOW as i64 - secs as i64, 0)
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

fn end_at(secs: f64, outcome: &str) -> EndRec {
    EndRec::from_value(
        Some(&iso_before(secs)),
        &json!({"outcome": outcome, "phase": "sweep", "duration_s": 12.3}),
    )
}

/// The five fixture states the retired macOS-only parity run froze under
/// `tests/golden/pr-watch-status/`, moved in-crate so they hold on every OS
/// CI builds: the rule tree runs here over `verdict_on` with `macos` true,
/// the fact the binary path used to inherit from the host.
#[test]
fn the_retired_status_golden_states_hold_in_crate_on_every_os() {
    let leg = LegFacts {
        stale: false,
        failing: None,
    };

    // No plist reads dead; install is the fix.
    let inp = Inputs {
        now: GOLDEN_NOW,
        plist_mtime: None,
        ..platform_inputs()
    };
    let v = verdict_on(&inp, &empty_marks(), &leg, true);
    assert_eq!(v.word, "dead");
    assert_eq!(v.detail, "enabled but no LaunchAgent plist installed");
    assert_eq!(v.fix.as_deref(), Some("fno do pr watch install"));

    // A fresh tick reads healthy, and the JSON the hook and the doctor read
    // keeps the Python byte shape: key order included, fix null when absent.
    let fresh_end = end_at(62.0, "ok");
    let marks = Marks {
        last_tick: Some(iso_before(60.0)),
        last_attempt: Some(iso_before(61.0)),
        last_end: Some(fresh_end.clone()),
        completed_tick: Some((iso_before(60.0), 1)),
        recent_ends: vec![fresh_end],
        merge_scan: Some(MergeScan {
            completed: true,
            completed_at: iso_before(60.0),
            scanned: json!(3),
        }),
        ..empty_marks()
    };
    let inp = Inputs {
        now: GOLDEN_NOW,
        plist_mtime: Some(GOLDEN_NOW - 120.0),
        ..platform_inputs()
    };
    let v = verdict_on(&inp, &marks, &leg, true);
    assert_eq!(v.word, "healthy");
    assert_eq!(v.detail, "last tick 60s ago");
    assert_eq!(
        build_json(&v, &marks, &inp),
        format!(
            r#"{{"enabled": true, "verdict": "healthy", "detail": "last tick 60s ago", "fix": null, "loaded": true, "last_tick": "{}", "interval_seconds": 600, "bounce_pending": false, "merge_scan": {{"completed": true, "completed_at": "{}", "scanned": 3}}}}"#,
            iso_before(60.0),
            iso_before(60.0)
        )
    );

    // A bounce over three broken ticks reads wedged: a bounce is not a cure.
    let marks = Marks {
        last_tick: Some(iso_before(800.0)),
        last_attempt: Some(iso_before(801.0)),
        last_end: Some(end_at(698.0, "timeout")),
        recent_ends: vec![
            end_at(700.0, "timeout"),
            end_at(699.0, "timeout"),
            end_at(698.0, "timeout"),
        ],
        ..empty_marks()
    };
    let inp = Inputs {
        now: GOLDEN_NOW,
        plist_mtime: Some(GOLDEN_NOW),
        ..platform_inputs()
    };
    let v = verdict_on(&inp, &marks, &leg, true);
    assert_eq!(v.word, "wedged");
    assert_eq!(
        v.detail,
        "bounced 0s ago over 3 consecutive broken ticks; last completed tick 800s ago; \
         no tick has ended since the bounce, so it is not yet a cure"
    );
    assert_eq!(v.fix.as_deref(), Some("fno agent session status"));

    // A stale last tick reads dead.
    let marks = Marks {
        last_tick: Some(iso_before(7200.0)),
        last_end: Some(end_at(7202.0, "ok")),
        ..empty_marks()
    };
    let inp = Inputs {
        now: GOLDEN_NOW,
        plist_mtime: Some(GOLDEN_NOW - 7300.0),
        ..platform_inputs()
    };
    let v = verdict_on(&inp, &marks, &leg, true);
    assert_eq!(v.word, "dead");
    assert_eq!(v.detail, "last tick 7200s ago (> 2x interval 1200s)");
    assert_eq!(v.fix.as_deref(), Some("fno do pr watch install"));

    // The human readout renders the verdict the JSON carries.
    let (text, _err) = render_text(&inp, &marks, &v);
    assert!(
        text.contains("Verdict:      dead (last tick 7200s ago (> 2x interval 1200s))\n"),
        "{text}"
    );
    assert!(text.contains("Last tick outcome: ok (12.3s)\n"), "{text}");
}
