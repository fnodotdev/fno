use super::*;

fn sample(busy: Option<f64>, load: Option<f64>) -> MachineSample {
    MachineSample {
        busy_fraction: busy,
        cores: Some(12.0),
        load_15m: load,
        runnable: Some(1),
        processes: Some(2),
        busy_band: Some(0.9),
        load_band_per_core: Some(10.0),
        throttle_minutes: 30,
        ..Default::default()
    }
}

#[test]
fn low_free_disk_reads_runaway() {
    let mut s = sample(Some(0.1), Some(1.0));
    s.disk_free_gb = Some(3.4);
    let (verdict, reason) = decide(&s, 0.9, 10.0, None);
    assert_eq!(verdict, "runaway");
    assert!(reason.contains("out of disk: 3.4 GB free"), "{reason}");
    s.disk_free_gb = Some(40.0);
    assert_ne!(decide(&s, 0.9, 10.0, None).0, "runaway");
    s.disk_free_gb = None;
    assert_ne!(decide(&s, 0.9, 10.0, None).0, "runaway");
}

#[test]
fn load_can_make_machine_hot_only_when_cpu_confirms() {
    let (verdict, reason) = decide(&sample(Some(0.95), Some(363.0)), 0.9, 10.0, None);
    assert_eq!(verdict, "hot");
    assert!(
        reason.contains("11 of 12 cores busy"),
        "the reason names the busy cores: {reason}"
    );
    assert!(
        reason.contains("top groups unmeasured"),
        "a sample with no census says so instead of inventing groups: {reason}"
    );
    assert!(
        reason.contains("about 30.2 jobs per core waiting (fine is under 10)"),
        "{reason}"
    );
    // Churn-inflated load with idle cores reads calm, never hot.
    let (verdict, reason) = decide(&sample(Some(0.4), Some(363.0)), 0.9, 10.0, None);
    assert_eq!(verdict, "calm");
    assert!(
        reason.contains("about 30.2 jobs per core waiting"),
        "{reason}"
    );
    // An unreadable reading never reads as calm, and load alone with
    // unreadable busy cannot read hot.
    let (verdict, _) = decide(&sample(None, Some(2.0)), 0.9, 10.0, None);
    assert_eq!(verdict, "unreadable");
    let (verdict, _) = decide(&sample(None, Some(363.0)), 0.9, 10.0, None);
    assert_eq!(verdict, "unreadable");

    // A mux finding is its own verdict: it pages through the notice
    // throttle, never brakes, and never feeds the hot streak the brake
    // escalates from.
    let mut muxed = sample(Some(0.4), Some(150.0));
    muxed.load_1m = Some(96.0);
    muxed.mux_issues = Some(serde_json::json!([{ "kind": "duplicate-server" }]));
    let (verdict, reason) = decide(&muxed, 0.9, 10.0, None);
    assert_eq!(verdict, "mux");
    assert!(reason.contains("mux owner/socket issue"), "{reason}");
    let mut mux_state = MachineWatchState::default();
    let mux_start = Instant::now();
    let mut mux_notices = 0;
    let mut mux_brakes = 0;
    for elapsed in [0, 1803] {
        let outcome = tick_machine_watch_with_thresholds(
            &mut mux_state,
            Ok(&muxed),
            |_, _| {
                mux_notices += 1;
                true
            },
            mux_start + Duration::from_secs(elapsed),
            |_, _| mux_brakes += 1,
            Thresholds::default(),
        );
        assert_eq!(outcome.verdict, "mux", "tick at {elapsed}s");
    }
    assert_eq!(mux_notices, 2, "mux pages through the notice throttle");
    assert_eq!(mux_brakes, 0, "a mux finding never arms the brake");

    // Saturation outranks the mux page: a hot reading with a mux
    // finding stays hot, so the brake clock keeps running.
    let mut hot_and_muxed = sample(Some(0.95), Some(150.0));
    hot_and_muxed.mux_issues = Some(serde_json::json!([{ "kind": "duplicate-server" }]));
    let (verdict, _) = decide(&hot_and_muxed, 0.9, 10.0, None);
    assert_eq!(verdict, "hot");

    // hot -> mux -> hot: the mux tick resets the streak, so the
    // isolated hot sample debounces instead of notifying on one reading.
    let mut seq_state = MachineWatchState::default();
    let seq_start = Instant::now();
    let mut seq_notifies = 0;
    let mut last_skip = String::new();
    let mux_sample = || {
        let mut s = sample(Some(0.4), Some(150.0));
        s.load_1m = Some(96.0);
        s.mux_issues = Some(serde_json::json!([{ "kind": "duplicate-server" }]));
        s
    };
    for elapsed in [0, 300, 600] {
        let sample_at = if elapsed == 300 {
            mux_sample()
        } else {
            sample(Some(0.95), Some(1.0))
        };
        let outcome = tick_machine_watch_with_thresholds(
            &mut seq_state,
            Ok(&sample_at),
            |_, _| {
                seq_notifies += 1;
                true
            },
            seq_start + Duration::from_secs(elapsed),
            |_, _| {},
            Thresholds::default(),
        );
        last_skip = outcome.skip_reason.unwrap_or_default();
    }
    assert_eq!(seq_notifies, 1, "only the mux tick pages");
    assert_eq!(last_skip, "debouncing", "the isolated hot sample debounces");

    // Churn walk: sustained load with idle busy never brakes. The
    // 2026-10-03 shape: 8 jobs per core waiting, about 5 of 12 cores
    // busy, all of it short-lived process churn.
    let mut state = MachineWatchState::default();
    let churn = || {
        let mut s = sample(Some(0.4), Some(150.0));
        s.load_1m = Some(96.0);
        s
    };
    let start = Instant::now();
    let mut brakes = 0;
    for elapsed in [0, 300, 603, 903, 1803] {
        let outcome = tick_machine_watch_with_thresholds(
            &mut state,
            Ok(&churn()),
            |_, _| true,
            start + Duration::from_secs(elapsed),
            |_, _| brakes += 1,
            Thresholds::default(),
        );
        assert_eq!(outcome.verdict, "calm", "tick at {elapsed}s");
        assert_eq!(outcome.acted, 0, "tick at {elapsed}s");
    }
    // A busy tick reopens the window; the next churn tick closes it, so
    // the hold never accumulates across mixed samples.
    let confirmed = || {
        let mut s = sample(Some(0.95), Some(150.0));
        s.load_1m = Some(96.0);
        s
    };
    for (elapsed, busy_now) in [(2103, true), (2403, false), (2703, true), (3003, false)] {
        let sample_at = if busy_now { confirmed() } else { churn() };
        let outcome = tick_machine_watch_with_thresholds(
            &mut state,
            Ok(&sample_at),
            |_, _| true,
            start + Duration::from_secs(elapsed),
            |_, _| brakes += 1,
            Thresholds::default(),
        );
        assert_ne!(outcome.verdict, "runaway", "tick at {elapsed}s");
    }
    assert_eq!(brakes, 0, "no brake without confirmed busy");

    // Confirmed escalation walk: the same load with busy confirmed still
    // escalates after the hold, and the page names both numbers.
    let mut state = MachineWatchState::default();
    let mut absolute = sample(Some(0.95), Some(1.0));
    absolute.load_1m = Some(96.0); // 8 per core, above the absolute 4 band.
    let start = Instant::now();
    let mut notices = 0;
    let mut brakes = 0;
    let mut last = (String::new(), String::new());
    for elapsed in [0, 300, 603] {
        let outcome = tick_machine_watch_with_thresholds(
            &mut state,
            Ok(&absolute),
            |title, body| {
                notices += 1;
                last = (title.to_string(), body.to_string());
                true
            },
            start + Duration::from_secs(elapsed),
            |_, _| brakes += 1,
            Thresholds::default(),
        );
        if elapsed == 603 {
            assert_eq!(outcome.verdict, "runaway");
        }
    }
    // The page a person reads: plain words, busy cores first, both
    // numbers, the scale built in.
    assert_eq!(last.0, RUNAWAY_TITLE);
    assert!(
            last.1.starts_with(
                "Machine overloaded: 11 of 12 cores busy (CPU 95.0%, brake needs over 90%), about 8 jobs per core waiting (fine is under 4) for 10 minutes"
            ),
            "{}",
            last.1
        );
    assert_eq!(brakes, 1);
    assert_eq!(
        notices, 2,
        "runaway escalation pages despite the hot notice throttle"
    );
}

#[test]
fn a_runaway_ticks_page_immediately_and_the_brake_names_its_group() {
    let mut state = MachineWatchState::default();
    let mut s = sample(None, None);
    s.memory_pressure_level = Some(4);
    s.processes = Some(9000);
    s.top_names = Some(serde_json::json!([
        {"name": "git", "count": 8000, "ppid": 42}
    ]));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("brake.json");
    std::env::set_var("FNO_MACHINE_BRAKE", &path);
    let mut notify_calls = 0;
    let mut brake_calls = 0;
    let actions = std::cell::RefCell::new(Vec::new());
    let outcome = tick_machine_watch(
        &mut state,
        Ok(&s),
        |_, _| {
            notify_calls += 1;
            actions.borrow_mut().push("notify");
            true
        },
        Instant::now(),
        |s, r| {
            brake_calls += 1;
            actions.borrow_mut().push("brake");
            write_brake_file(s, r, Some((6.0, 8.0))).unwrap();
        },
    );
    assert_eq!(outcome.acted, 1, "no debounce on a runaway");
    assert_eq!(notify_calls, 1);
    assert_eq!(brake_calls, 1, "the brake writes on the first tick");
    assert_eq!(*actions.borrow(), vec!["brake", "notify"]);
    assert!(
        outcome.detail.contains("out of memory"),
        "{}",
        outcome.detail
    );
    let stored: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(stored["group"]["name"], "git");
    assert_eq!(stored["processes"], 9000);
    assert!(
        stored["until_epoch"].as_u64().unwrap()
            > std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
    );
    assert!(stored["reason"].as_str().unwrap().contains("out of memory"));
    // A throttled second tick still refreshes the brake: the hold must
    // outlive the notice throttle on a sustained runaway.
    let outcome = tick_machine_watch(
        &mut state,
        Ok(&s),
        |_, _| {
            notify_calls += 1;
            true
        },
        Instant::now(),
        |_, _| brake_calls += 1,
    );
    std::env::remove_var("FNO_MACHINE_BRAKE");
    assert_eq!(outcome.acted, 0, "second notice is throttled");
    assert_eq!(notify_calls, 1);
    assert_eq!(brake_calls, 2);
}
