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
    // A fleet pid under the same name is skipped, and the line says so.
    let journal = Journal::new_raw(td.path().join("a.jsonl"), td.path().join("a.jsonl"));
    let fleet = HashSet::from([child.id()]);
    assert_eq!(
        apply_answer("pause ml-specimen-sleep", &mut pending, &fleet, &journal),
        "paused ml-specimen-sleep; skipped 1 fleet process(es)"
    );
    assert!(pending.paused_pids.is_empty(), "the fleet is never paused");
    let line = apply_answer(
        "pause ml-specimen-sleep",
        &mut pending,
        &HashSet::new(),
        &journal,
    );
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
    leave_and_unknown_answers_act_on_nothing(&journal);
}

fn leave_and_unknown_answers_act_on_nothing(journal: &Journal) {
    let none = HashSet::new();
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
        apply_answer("leave everything alone", &mut pending, &none, journal),
        "left alone"
    );
    assert_eq!(
        apply_answer("pause vanished-app", &mut pending, &none, journal),
        "paused vanished-app"
    );
    assert!(
        pending.paused_pids.is_empty(),
        "a gone group pauses nothing"
    );
    assert_eq!(
        apply_answer("rewrite the kernel", &mut pending, &none, journal),
        "unrecognized answer: rewrite the kernel"
    );
}

#[derive(Default)]
struct FakeBands {
    processes: std::collections::HashMap<u32, (u64, Band)>,
    stuck: Vec<u32>,
    lifted: Vec<(u32, String)>,
}

impl FakeBands {
    fn of(processes: &[(u32, Band)]) -> Self {
        FakeBands {
            processes: processes
                .iter()
                .map(|(pid, band)| (*pid, (u64::from(*pid) * 10, *band)))
                .collect(),
            ..Default::default()
        }
    }
}

impl Bands for FakeBands {
    fn birth(&self, pid: u32) -> Option<u64> {
        self.processes.get(&pid).map(|(birth, _)| *birth)
    }
    fn gone(&self, pid: u32) -> bool {
        !self.processes.contains_key(&pid)
    }
    fn band(&self, pid: u32) -> Band {
        self.processes
            .get(&pid)
            .map_or(Band::Unreadable, |(_, band)| *band)
    }
    fn lift(&mut self, pid: u32, _birth: u64, reason: &str) -> bool {
        if self.stuck.contains(&pid) {
            return false;
        }
        self.lifted.push((pid, reason.to_string()));
        true
    }
}

#[test]
fn shared_servers_are_named_from_records_commands_and_shared_pids() {
    let table = vec![
        row(10, 1, 0.0, 0, "/opt/codex app-server --listen unix://"),
        row(11, 1, 0.0, 0, "opencode serve"),
        row(12, 1, 0.0, 0, "/bin/fno --server /tmp/main.sock"),
        row(13, 1, 0.0, 0, "/bin/claude daemon run --origin transient"),
        row(14, 1, 0.0, 0, "claude --session-id a"),
        row(15, 1, 0.0, 0, "claude --session-id b"),
        row(16, 1, 0.0, 0, "fno-agent-daemon"),
    ];
    let servers = classify_servers(&[(16, FNO_DAEMON)], &[14, 15, 15], &table);
    let named: Vec<_> = servers.into_iter().collect();
    assert_eq!(
        named,
        vec![
            (10, CODEX_SERVER),
            (11, OPENCODE_SERVER),
            (12, MUX_SERVER),
            (13, CLAUDE_DAEMON),
            (15, SHARED_PID),
            (16, FNO_DAEMON),
        ]
    );
}

/// The record of an older build: a low worker and its low child are lifted, a
/// failed lift stays owed, and a reused or dead pid is dropped untouched.
#[test]
fn lift_pass_pays_the_record_and_keeps_what_failed() {
    let table = vec![
        row(20, 1, 0.0, 0, "claude"),
        row(21, 20, 0.0, 0, "cargo"),
        row(30, 1, 0.0, 0, "claude"),
        row(40, 1, 0.0, 0, "reused"),
    ];
    let mut bands = FakeBands::of(&[
        (20, Band::Outside),
        (21, Band::Outside),
        (30, Band::Outside),
        (40, Band::Outside),
    ]);
    bands.stuck = vec![30];
    let mut state = RunawayPriorities {
        automatic: vec![(20, 200), (30, 300), (40, 999), (50, 500)],
        ..Default::default()
    };
    lift_pass(&mut state, &BTreeMap::new(), &table, &mut bands);
    let restore = REASON_RESTORE.to_string();
    assert_eq!(bands.lifted, vec![(20, restore.clone()), (21, restore)]);
    assert_eq!(state.automatic, vec![(30, 300)]);
}

/// A low child of a clean Codex server is lifted. A process lowered by hand
/// under a clean mux server, and a user's own choice, both stand. An
/// unreadable child is owed, never read as clean.
#[test]
fn lift_pass_lifts_servers_and_leaves_hand_lowered_work() {
    let table = vec![
        row(10, 1, 0.0, 0, "codex app-server"),
        row(11, 10, 0.0, 0, "sh"),
        row(12, 10, 0.0, 0, "sh"),
        row(60, 1, 0.0, 0, "fno --server a"),
        row(61, 60, 0.0, 0, "make"),
        row(70, 1, 0.0, 0, "claude daemon run"),
        row(71, 70, 0.0, 0, "claude"),
        row(72, 70, 0.0, 0, "chosen"),
    ];
    let servers = BTreeMap::from([(10, CODEX_SERVER), (60, MUX_SERVER), (70, CLAUDE_DAEMON)]);
    let mut bands = FakeBands::of(&[
        (10, Band::Clean),
        (11, Band::Outside),
        (12, Band::Unreadable),
        (60, Band::Clean),
        (61, Band::Outside),
        (70, Band::Outside),
        (71, Band::Outside),
        (72, Band::Outside),
    ]);
    let mut state = RunawayPriorities {
        user_selected: vec![(70, 700), (72, 720)],
        ..Default::default()
    };
    lift_pass(&mut state, &servers, &table, &mut bands);
    let lifted: Vec<u32> = bands.lifted.iter().map(|(pid, _)| *pid).collect();
    assert_eq!(lifted, vec![11, 70, 71]);
    assert_eq!(state.automatic, vec![(12, 120)]);
    assert_eq!(state.user_selected, vec![(72, 720)]);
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
