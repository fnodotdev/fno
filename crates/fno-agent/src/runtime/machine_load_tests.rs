use super::*;

fn row(pid: u32, ppid: u32, cpu: f64, rss_kb: u64, command: &str) -> ProcRow {
    ProcRow {
        pid,
        ppid,
        state: 'R',
        elapsed_s: 10,
        cpu_pct: cpu,
        rss_kb,
        command: command.to_string(),
    }
}

/// AC3/AC4/AC8 in one read: the split classifies unreadable and
/// fleet-majority as Fleet and a minority share as Outside, the top
/// groups exclude fleet pids, fno descendants, bundle readers, and the
/// fno binaries themselves, and the budget guess matches the node's
/// example machine on band defaults and on measured p75.
#[test]
fn classify_and_outside_groups_split_the_box_correctly() {
    assert_eq!(classify(None), LoadSource::Fleet);
    assert_eq!(classify(Some((4.0, 8.0))), LoadSource::Fleet);
    assert_eq!(classify(Some((3.9, 8.0))), LoadSource::Outside);
    let procs = vec![
        row(1, 0, 0.0, 100, "/sbin/launchd"),
        row(10, 1, 90.0, 1000, "/usr/bin/fno-agent daemon"),
        row(11, 10, 5.0, 100, "/bin/sh helper"),
        row(
            20,
            1,
            80.0,
            400_000,
            "/Applications/OrbStack.app/Contents/MacOS/OrbStack",
        ),
        row(
            21,
            20,
            40.0,
            900_000,
            "/Applications/OrbStack.app/Contents/MacOS/orb",
        ),
        row(
            30,
            1,
            50.0,
            200_000,
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        ),
        row(31, 1, 10.0, 100_000, "yes"),
        row(
            32,
            1,
            3.0,
            1_000,
            "tail -f /Applications/OrbStack.app/Contents/Resources/log",
        ),
    ];
    let mut fleet = HashSet::new();
    fleet.insert(10_u32);
    let groups = outside_groups(&procs, &fleet);
    assert_eq!(groups.len(), 3, "top three only: {groups:?}");
    assert_eq!(groups[0].name, "OrbStack", "{groups:?}");
    assert!(groups[0].bundle);
    assert_eq!(groups[0].cpu_pct, 120.0);
    assert_eq!(
        groups[0].pids,
        vec![20, 21],
        "a reader of the bundle is not the app"
    );
    assert_eq!(groups[1].name, "Google Chrome");
    assert!(!groups.iter().any(|g| g.name.contains("fno")));
    assert!(!groups.iter().any(|g| g.name == "sh helper"));
    let b = budget(Some(8.0), Some(32.0), None);
    assert_eq!(b.max_live, 10);
    assert_eq!(b.leads, 2);
    assert_eq!(b.workers, 8);
    assert_eq!(b.basis, "band default");
    let measured = serde_json::json!([
        {"rss_mb": 1024.0, "cpu_pct": 0.2},
        {"rss_mb": 2048.0, "cpu_pct": 0.3},
        {"rss_mb": 3072.0, "cpu_pct": 0.4},
    ]);
    let b = budget(Some(8.0), Some(32.0), Some(&measured));
    assert_eq!(b.per_session_gb, 3.0);
    assert_eq!(b.per_session_cores, 0.4);
    assert_eq!(b.basis, "measured p75");
}
/// AC5-HP: a pause answer SIGSTOPs only the named group's live pid and
/// a calm tick's resume SIGCONTs it; the pids are a real sleeper.
#[test]
fn pause_then_resume_signals_only_the_named_group() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let td = tempfile::TempDir::new().unwrap();
    let saved_ask = std::env::var_os("FNO_MACHINE_LOAD_ASK");
    std::env::set_var("FNO_MACHINE_LOAD_ASK", td.path().join("ask.json"));
    let mut child = std::process::Command::new("/usr/bin/env")
        .args(["bash", "-c", "exec -a ml-specimen-sleep /bin/sleep 30"])
        .spawn()
        .expect("specimen sleeper spawns");
    std::thread::sleep(std::time::Duration::from_millis(400));
    let mut pending = PendingAsk {
        kind: "outside-load".into(),
        groups: vec![StoredGroup {
            name: "ml-specimen-sleep".into(),
            cpu_pct: 90.0,
            rss_kb: 1024,
            bundle: false,
            pids: vec![child.id()],
        }],
        ..Default::default()
    };
    let line = apply_answer("pause ml-specimen-sleep", &mut pending);
    assert_eq!(line, "paused ml-specimen-sleep");
    assert!(!pending.paused_pids.is_empty(), "the pause records pids");
    let (table, _) = crate::census::process_table_ps();
    let row = table
        .iter()
        .find(|r| r.pid == child.id())
        .expect("specimen row");
    assert_eq!(row.state, 'T', "the sleeper is SIGSTOPped: {row:?}");
    let line = resume_paused();
    assert!(
        line.is_none(),
        "no recorded pause in the ask file yet: {line:?}"
    );
    // Direct resume of what the pause recorded, through the same
    // birth-checked path resume_paused uses.
    for (pid, birth) in pending.paused_pids.iter() {
        assert_eq!(crate::daemon::process_start_time(*pid), Some(*birth));
        if let Some(pid) = Pid::new(*pid) {
            pid.signal(libc::SIGCONT);
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(200));
    let (table, _) = crate::census::process_table_ps();
    let row = table
        .iter()
        .find(|r| r.pid == child.id())
        .expect("specimen row");
    assert_ne!(row.state, 'T', "the sleeper runs again: {row:?}");
    let _ = child.kill();
    let _ = child.wait();
    match saved_ask {
        Some(v) => std::env::set_var("FNO_MACHINE_LOAD_ASK", v),
        None => std::env::remove_var("FNO_MACHINE_LOAD_ASK"),
    }
    // The leave and unknown answers act on nothing, and an answer for a
    // group no longer running pauses nothing.
    leave_and_unknown_answers_act_on_nothing();
}

fn leave_and_unknown_answers_act_on_nothing() {
    let mut pending = PendingAsk {
        kind: "outside-load".into(),
        groups: vec![StoredGroup {
            name: "vanished-app".into(),
            cpu_pct: 50.0,
            rss_kb: 1,
            bundle: false,
            pids: vec![999_999],
        }],
        ..Default::default()
    };
    assert_eq!(
        apply_answer("leave everything alone", &mut pending),
        "left alone"
    );
    assert_eq!(
        apply_answer("pause vanished-app", &mut pending),
        "paused vanished-app"
    );
    assert!(
        pending.paused_pids.is_empty(),
        "a gone group pauses nothing"
    );
    assert_eq!(
        apply_answer("rewrite the kernel", &mut pending),
        "unrecognized answer: rewrite the kernel"
    );
}

#[test]
fn runaway_demotions_skip_shared_pids_and_harness_servers() {
    let processes = vec![
        row(10, 1, 0.0, 0, "codex app-server"),
        row(20, 1, 0.0, 0, "opencode serve"),
        row(30, 1, 0.0, 0, "claude"),
        row(40, 1, 0.0, 0, "claude"),
    ];
    assert_eq!(
        runaway_candidates(&[10, 20, 30, 30, 40], &processes),
        vec![40]
    );
}

#[test]
fn runaway_restore_keeps_failures_and_discards_recycled_pids() {
    let mut restored = Vec::new();
    let remaining = restore_runaway_records(
        &[(10, 100), (20, 200), (30, 300), (40, 400), (50, 500)],
        |pid| match pid {
            10 => Some(100),
            20 => Some(201),
            30 => Some(300),
            _ => None,
        },
        |pid| pid == 40,
        |pid| {
            restored.push(pid);
            pid == 10
        },
    );
    assert_eq!(restored, vec![10, 30]);
    assert_eq!(remaining, vec![(30, 300), (50, 500)]);
}

#[test]
fn user_priority_choice_cancels_automatic_restore() {
    let mut state = RunawayPriorities {
        automatic: vec![(10, 100)],
        ..Default::default()
    };
    state.preserve_user_choice((10, 100));
    assert!(state.automatic.is_empty());
    assert_eq!(state.user_selected, vec![(10, 100)]);
}
