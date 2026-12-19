use super::*;

/// The fabricated host: the same seam set the Python suite drove through
/// monkeypatched module functions. `probe_pids` hands out the planted
/// control pids in order, so a test's table can carry rows for them and
/// every test runs through the SAME control gate the live command runs
/// through rather than around it.
struct Fake {
    rows: Vec<Row>,
    census: Option<HashSet<u32>>,
    roots: Vec<String>,
    probe_pids: Vec<Option<u32>>,
    reaper: Option<u32>,
    kill_ok: bool,
    alive: bool,
    now: f64,
    uid: u32,
    /// Kills `kill` was asked for, recorded instead of sent: a test suite
    /// that signals a real process is a worse bug than anything it tests.
    kill_log: std::cell::RefCell<Vec<u32>>,
    /// The queue `spawn_probe` hands out, re-armed from `probe_pids` per
    /// scan so the name probe answers first, then the cwd probe.
    scan_queue: std::cell::RefCell<Vec<Option<u32>>>,
}

/// (9001, 9002): ordinary live pids on a developer machine, stepped aside
/// when the test process itself runs there.
fn probe_pids() -> (u32, u32) {
    if std::process::id() == 9001 {
        (9101, 9102)
    } else {
        (9001, 9002)
    }
}

impl Default for Fake {
    fn default() -> Self {
        let (name_pid, cwd_pid) = probe_pids();
        Fake {
            rows: Vec::new(),
            census: Some(HashSet::new()),
            roots: vec!["/repo".into()],
            probe_pids: vec![Some(name_pid), Some(cwd_pid)],
            reaper: Some(1),
            kill_ok: true,
            alive: false,
            now: 1_800_000_000.0,
            uid: unsafe { libc::getuid() },
            kill_log: std::cell::RefCell::new(Vec::new()),
            scan_queue: std::cell::RefCell::new(vec![Some(name_pid), Some(cwd_pid)]),
        }
    }
}

/// One fabricated row with the test suite's defaults: the RUNNING uid
/// (a hardcoded 501 passes on a mac and matches nothing on a CI runner,
/// so every finding vanishes and the file goes green-on-nothing), an
/// explicit start time pinning the process identity across scans, and an
/// age of 60s.
fn proc_row(
    pid: u32,
    argv0: &str,
    exe: &str,
    cwd: Option<&str>,
    uid: u32,
    start: f64,
    cpu: f64,
) -> Row {
    Row {
        pid,
        ppid: 1,
        uid: Some(uid),
        start_time: start,
        cpu_seconds: cpu,
        exe_name: exe.into(),
        argv: vec![argv0.into(), "30".into()],
        cwd: cwd.map(str::to_string),
    }
}

impl Fake {
    /// Insert the two control rows the declared probe pids name, so the
    /// control gate runs for real over the fabricated table.
    fn plant_controls(&mut self) {
        let (name_pid, cwd_pid) = probe_pids();
        self.rows.insert(
            0,
            proc_row(
                name_pid,
                "fno-orphan-probe-test",
                "sleep",
                Some("/tmp/x"),
                self.uid,
                self.now - 1.0,
                0.0,
            ),
        );
        self.rows.insert(
            1,
            proc_row(
                cwd_pid,
                "orphan-probe-cwd-test",
                "sleep",
                Some("/repo"),
                self.uid,
                self.now - 1.0,
                0.0,
            ),
        );
    }

    fn reaped_kills(&self) -> Vec<u32> {
        let (name_pid, cwd_pid) = probe_pids();
        self.kill_log
            .borrow()
            .iter()
            .copied()
            .filter(|p| *p != name_pid && *p != cwd_pid)
            .collect()
    }
}

impl SweepHost for Fake {
    fn repo_roots(&self) -> Vec<String> {
        self.roots.clone()
    }
    fn spawn_probe(&self, _rename: Option<&str>, _cwd: &Path) -> Option<u32> {
        let mut queue = self.scan_queue.borrow_mut();
        if queue.is_empty() {
            None
        } else {
            queue.remove(0)
        }
    }
    fn await_orphaned(&self, _pid: Option<u32>) -> Option<u32> {
        self.reaper
    }
    fn census_pids(&self) -> Option<HashSet<u32>> {
        self.census.clone()
    }
    fn read_rows(&self, _reapers: &HashSet<u32>) -> Vec<Row> {
        self.rows.clone()
    }
    fn pid_alive(&self, _pid: u32) -> bool {
        self.alive
    }
    fn kill(&self, pid: u32) -> bool {
        self.kill_log.borrow_mut().push(pid);
        self.kill_ok
    }
    fn now(&self) -> f64 {
        self.now
    }
    fn uid(&self) -> u32 {
        self.uid
    }
    fn scratch(&self) -> PathBuf {
        std::env::temp_dir()
    }
}

impl Fake {
    /// Re-arm the probe queue each scan so the name probe answers first,
    /// then the cwd probe, exactly as the live host plants them.
    fn scan(&self, reap: bool, skip: Option<&str>) -> ScanResult {
        *self.scan_queue.borrow_mut() = self.probe_pids.clone();
        scan(self, reap, skip)
    }
}

const START: f64 = 1_800_000_000.0 - 3600.0;

#[test]
fn the_daemon_lane_at_ppid_1_is_not_a_finding() {
    // The daemon lane runs detached at PPID 1 by design. A bare fno-argv0
    // match would claim every fno process, and `--reap` would kill the
    // fleet. Requiring the nested lane argv is what stops that.
    let daemon = Row {
        pid: 2,
        ppid: 1,
        uid: Some(501),
        start_time: START,
        cpu_seconds: 0.0,
        exe_name: "fno".into(),
        argv: [
            "/Users/x/.cargo/bin/fno",
            "agent",
            "internal",
            "runtime",
            "daemon",
            "--serve",
        ]
        .iter()
        .map(|a| a.to_string())
        .collect(),
        cwd: Some("/elsewhere".into()),
    };
    assert!(!daemon.was_renamed());
    assert_eq!(attribute(&daemon, &["/repo".to_string()]), None);
}

#[test]
fn census_worker_is_skipped() {
    // A `claude --bg` worker is detached to PPID 1 with a worktree cwd.
    // Without this exclusion the first --reap takes down the fleet.
    let mut fake = Fake::default();
    fake.rows.push(proc_row(
        54,
        "claude",
        "claude",
        Some("/repo/.claude/worktrees/x-1"),
        fake.uid,
        START,
        0.0,
    ));
    let mut census = HashSet::new();
    census.insert(54);
    fake.census = Some(census);
    fake.plant_controls();
    let result = fake.scan(false, None);
    assert!(result.findings.is_empty());
    assert_eq!(result.census_excluded, 1);
}

#[test]
fn reap_kills_an_old_renamed_fno_process() {
    let mut fake = Fake::default();
    fake.rows.push(proc_row(
        70,
        "fno-load-x1",
        "sleep",
        None,
        fake.uid,
        START,
        0.0,
    ));
    fake.plant_controls();
    let result = fake.scan(true, None);
    assert_eq!(fake.reaped_kills(), vec![70]);
    assert_eq!(
        result.reaped.iter().map(|f| f.pid).collect::<Vec<_>>(),
        vec![70]
    );
}

#[test]
fn filter_new_records_and_answers_loud_twice() {
    let dir = std::env::temp_dir().join(format!("fno-orphans-test-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let seen = dir.join(".orphan-sweep-seen");
    let mut fake = Fake::default();
    fake.rows.push(proc_row(
        90,
        "node",
        "node",
        Some("/repo"),
        fake.uid,
        START,
        0.0,
    ));
    fake.plant_controls();
    let result = fake.scan(false, None);
    assert!(filter_new(&result, &seen), "the first scan is news");
    assert!(!filter_new(&result, &seen), "the second scan is not");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unreadable_census_breaks_the_scan() {
    // An empty exclusion set reads as "no live workers" and hands every
    // `claude --bg` process to a reap that SessionStart runs unattended.
    let mut fake = Fake::default();
    fake.census = None;
    fake.rows.push(proc_row(
        92,
        "claude",
        "claude",
        Some("/repo"),
        fake.uid,
        START,
        0.0,
    ));
    fake.plant_controls();
    let result = fake.scan(true, None);
    assert!(result.broken());
    assert!(result
        .broken_reason
        .as_deref()
        .unwrap_or_default()
        .contains("census"));
    assert!(result.reaped.is_empty());
    assert!(!render(&result).contains("orphans:"));
}

#[test]
fn render_carries_the_count_and_the_reap_lines() {
    let mut result = ScanResult {
        total: 400,
        orphaned: 3,
        same_uid: 2,
        census_excluded: 1,
        daemons_excluded: 1,
        ..Default::default()
    };
    result.control.insert("NAME", true);
    result.control.insert("CWD", true);
    result.control.insert("kill", true);
    result.findings.push(Finding {
        pid: 70,
        name: "fno-load-x1".into(),
        exe_name: "sleep".into(),
        renamed: true,
        cmdline: "fno-load-x1 30".into(),
        cwd: None,
        cpu_seconds: 60.0,
        age_seconds: 1800.0,
        start_time: START,
        arm: "NAME",
    });
    let text = render(&result);
    assert!(text.contains(
        "scan: 400 processes, 3 reparented, 2 same-uid, 1 census-excluded, 1 own-daemon"
    ));
    assert!(text.contains("orphans: 1"));
    assert!(
        !text.contains("reaped:"),
        "a plain report prints no reaped line"
    );
    result.reap_requested = true;
    assert!(render(&result).contains("reaped: 0  (nothing both fno-named and older than 10m)"));
    result.reaped.push(result.findings[0].clone());
    assert!(render(&result).contains("reaped: 1  (fno-named, age > 10m: 70)"));
    let payload = to_json(&result);
    assert_eq!(payload["orphans"][0]["pid"], 70);
    assert_eq!(payload["reaped"][0], 70);
    assert_eq!(payload["scan"]["orphaned"], 3);
}

#[test]
fn the_reap_gate_needs_all_three_arms() {
    let born = START;
    let mk = |renamed: bool, fno_named: bool, age: f64| Finding {
        pid: 1,
        name: if fno_named {
            "fno-load-x1".into()
        } else {
            "yes".into()
        },
        exe_name: if renamed {
            "sleep".into()
        } else {
            "fno-load-x1".into()
        },
        renamed,
        cmdline: String::new(),
        cwd: None,
        cpu_seconds: 0.0,
        age_seconds: age,
        start_time: born,
        arm: "NAME",
    };
    assert!(mk(true, true, REAP_MIN_AGE_S + 1.0).reapable());
    assert!(
        !mk(true, true, REAP_MIN_AGE_S).reapable(),
        "the gate is strictly older than"
    );
    assert!(!mk(false, true, 3600.0).reapable());
    assert!(!mk(true, false, 3600.0).reapable());
}

#[test]
fn attribution_splits_its_two_arms() {
    let mut renamed = proc_row(1, "fno-load-x1", "sleep", None, 501, START, 0.0);
    assert_eq!(attribute(&renamed, &["/repo".to_string()]), Some("NAME"));
    renamed.cwd = Some("/tmp/elsewhere".into());
    // Still NAME: the rename decides, the cwd is read only for the CWD
    // arm.
    assert_eq!(attribute(&renamed, &["/repo".to_string()]), Some("NAME"));
    let plain = proc_row(2, "grep", "grep", Some("/repo/sub/dir"), 501, START, 0.0);
    assert_eq!(attribute(&plain, &["/repo".to_string()]), Some("CWD"));
    let worktree = proc_row(
        3,
        "grep",
        "grep",
        Some("/x/.claude/worktrees/w-1"),
        501,
        START,
        0.0,
    );
    assert_eq!(attribute(&worktree, &[]), Some("CWD"));
    let outside = proc_row(4, "grep", "grep", Some("/opt/thing"), 501, START, 0.0);
    assert_eq!(attribute(&outside, &["/repo".to_string()]), None);
}
