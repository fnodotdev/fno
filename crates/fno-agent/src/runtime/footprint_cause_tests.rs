use super::*;

fn row(pid: u32, ppid: u32, elapsed_s: u64, cpu: f64, command: &str) -> ProcRow {
    ProcRow {
        pid,
        ppid,
        state: 'S',
        elapsed_s,
        cpu_pct: cpu,
        rss_kb: 1024,
        command: command.to_string(),
    }
}

/// ppid-1 fleet rows are named; zombies and non-fleet argv0 are not.
#[test]
fn ppid1_fleet_listing_names_fleet_binaries_at_parent_pid_1() {
    let table = vec![
        row(300, 1, 7200, 91.0, "/tmp/fn-47ea-rig/bin/footnote"),
        row(
            301,
            1,
            700,
            91.0,
            "fno agent internal runtime daemon --serve",
        ),
        row(302, 1, 700, 0.0, "claude --bg"),
        row(303, 1, 700, 0.0, "/bin/sh -c yes"),
    ];
    let listed = ppid1_fleet_processes(&table);
    let pids: Vec<u32> = listed
        .iter()
        .map(|r| r["pid"].as_u64().unwrap() as u32)
        .collect();
    assert_eq!(
        pids,
        vec![301, 302],
        "fleet rows only; non-fleet argv0 excluded"
    );
    assert_eq!(
        ppid1_fleet_processes(&[row(310, 1, 700, 0.0, "/bin/ls")]).len(),
        0
    );
    assert_eq!(
        ppid1_fleet_processes(&[row(311, 4321, 700, 0.0, "claude --bg")]).len(),
        0
    );
}

/// The fseventsd row parses out of ps text by command-path basename, through
/// the right-aligned padding ps prints; other daemons, spaced paths and
/// malformed rows never match, and the alarm floor sits between the healthy
/// reading and the flood.
#[test]
fn fseventsd_row_parses_ps_text_and_alarms_above_one_gb() {
    let text = concat!(
        "  58022 28832 /System/Library/Frameworks/CoreServices.framework",
        "/Versions/A/Frameworks/FSEvents.framework/Versions/A/Support/fseventsd\n",
        "  917 47520 /Users/u/wt/fnh/target/debug/footnote serve /tmp/x\n",
        "   30 1200 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome\n",
        "   40 96 /usr/sbin/syslogd\n",
    );
    let fs = fseventsd_row_from_ps(text).expect("the daemon row is named");
    assert_eq!(fs.pid, 58022);
    assert_eq!(fs.rss_kb, 28832);
    assert!(
        fs.rss_kb < FSEVENTSD_RSS_ALARM_KB,
        "the healthy reading sits under the alarm"
    );
    let flood = fseventsd_row_from_ps("  121    1300000 /System/Support/fseventsd")
        .expect("the flood row is named");
    assert!(
        flood.rss_kb > FSEVENTSD_RSS_ALARM_KB,
        "the flood reading sits over the alarm"
    );
    assert_eq!(fseventsd_row_from_ps("no columns"), None);
    assert_eq!(fseventsd_row_from_ps(""), None);
}

/// The naming rows the leak investigation asked for: MCP-server children
/// group by parent, and a parentless fno binary under /tmp names as an
/// orphan rig binary. Neither row ever gates; both ride the payload.
#[test]
fn mcp_servers_group_by_parent_and_rig_binaries_name() {
    let rows = vec![
        row(
            300,
            1,
            10800,
            78.0,
            "/codex/packages/app-server-daemon/bin/codex app-server --remote",
        ),
        row(400, 300, 7200, 0.0, "npm exec rea-agents@6.4.0 mcp"),
        row(401, 300, 7200, 0.0, "npm exec rea-agents@6.4.0 mcp"),
        row(402, 300, 3600, 0.0, "npx -y rea-agents@6.4.0 mcp"),
        row(500, 299, 7200, 0.0, "npm exec rea-agents@6.4.0 mcp"),
        row(
            600,
            1,
            43600,
            91.0,
            "/tmp/fn-47ea-rig/b2/footnote doctor test",
        ),
        row(
            601,
            1,
            43600,
            0.0,
            "/Applications/Claude.app/Contents/MacOS/Claude",
        ),
        row(602, 1, 60, 0.0, "cargo build"),
    ];
    let fp = parse_footprint(
        &rows,
        &Default::default(),
        &Default::default(),
        &Default::default(),
        30,
    );
    let groups = &fp.mcp_servers;
    assert_eq!(groups.len(), 2, "two parents hold mcp children: {groups:?}");
    assert_eq!(groups[0].parent_pid, 300);
    assert_eq!(groups[0].servers, 3);
    assert_eq!(groups[0].parent, "codex");
    assert_eq!(groups[1].parent_pid, 299);
    assert_eq!(groups[1].servers, 1);
    assert_eq!(groups[1].parent, "gone");
    let rigs = &fp.orphan_rig_binaries;
    assert_eq!(rigs.len(), 1, "one parentless /tmp fno binary: {rigs:?}");
    assert_eq!(rigs[0].pid, 600);
    assert_eq!(rigs[0].elapsed_seconds, 43600);
    // A hyphenated argv0 or a flag never reads as an mcp server.
    assert!(!is_mcp_server("node mcp-server-rea.js --port 9"));
    assert!(!is_mcp_server("fno doctor --mcp list"));
    assert!(is_mcp_server("npx -y rea-agents@6.4.0 mcp"));
    // A path-shape name match outside /tmp is not a rig binary.
    assert!(!is_orphan_rig_binary(&row(
        700,
        1,
        10,
        0.0,
        "/home/u/code/footnote/footnote/target/debug/footnote serve"
    )));
}

#[test]

fn ac1_attributes_transitive_build_descendants() {
    let rows = vec![
        row(
            100,
            1,
            3600,
            20.0,
            "fno agent internal runtime worker --run",
        ),
        row(101, 100, 3600, 0.0, "/bin/sh -c cargo test"),
        row(102, 101, 5, 80.0, "cargo test -p fno"),
        row(103, 101, 5, 60.0, "rustc --crate-name fno"),
        row(200, 1, 3600, 0.0, "/bin/sh -c cargo test elsewhere"),
        row(201, 200, 3600, 90.0, "cargo test -p unrelated"),
        row(202, 200, 3600, 70.0, "rustc --crate-name unrelated"),
    ];
    let out = parse_footprint(
        &rows,
        &BTreeSet::new(),
        &BTreeSet::new(),
        &BTreeSet::new(),
        30,
    );
    assert!((out.descendant_cpu_cores - 1.4).abs() < 1e-9);
    assert!((out.fleet_cpu_cores - 1.6).abs() < 1e-9);
    assert_eq!(out.descendant_process_count, 3);
    assert_eq!(out.direct_process_count, 1);
    assert_eq!(out.process_count, 4);
    let named: Vec<u32> = out.non_roster_direct.iter().map(|r| r.pid).collect();
    assert_eq!(named, vec![100], "the one direct row no roster root owns");
    let owned = parse_footprint(
        &rows,
        &BTreeSet::new(),
        &BTreeSet::from([100]),
        &BTreeSet::new(),
        30,
    );
    assert!(
        owned.non_roster_direct.is_empty(),
        "a roster root is explained"
    );
    let tops: Vec<&str> = out.top.iter().map(|(_, c)| c.as_str()).collect();
    assert_eq!(
        tops,
        vec![
            "cargo test -p fno",
            "rustc --crate-name fno",
            "fno agent internal runtime worker --run"
        ]
    );
}

#[test]
fn ac3_the_classifier_counts_only_the_real_runners() {
    let rows = vec![
        row(100, 1, 3600, 10.0, "cargo test -p fno"),
        row(101, 1, 3600, 10.0, "/usr/bin/python3 -m pytest cli/tests"),
        row(102, 1, 3600, 10.0, "/bin/zsh /x/pytest-of-user/junk.sh"),
        row(103, 1, 3600, 10.0, "zsh -c echo pytest-of-user"),
    ];
    let out = parse_footprint(
        &rows,
        &BTreeSet::new(),
        &BTreeSet::new(),
        &BTreeSet::new(),
        30,
    );
    assert_eq!(out.test_process_count, 2);
}

#[test]
fn a_spare_with_a_live_socket_is_still_the_pool() {
    let dir = std::env::temp_dir().join(format!("fno-spare-{}-{}", std::process::id(), line!()));
    std::fs::create_dir_all(&dir).unwrap();
    let sock = dir.join("claim.claim.sock");
    std::fs::write(&sock, b"").unwrap();
    let cmd = format!("claude bg-spare {}", sock.display());
    let rows = vec![row(60, 1, 3600, 5.0, &cmd)];
    let out = parse_footprint(
        &rows,
        &BTreeSet::new(),
        &BTreeSet::new(),
        &BTreeSet::new(),
        30,
    );
    // The claim socket on disk is the idle pool's mark: Claude Code
    // removes it when a session takes the spare (the 2026-10-22
    // measurement behind memory_groups::spare_claimed), so a present
    // socket keeps the pool reading.
    assert_eq!(out.spare_pool_process_count, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn admission_answer_admit_hold_undecidable_by_the_interval() {
    // 1.2 fleet cores of 4 capacity = 30% share; ceiling 50% admits.
    let mut fp = Footprint::default();
    fp.fleet_cpu_cores = 1.2;
    fp.measured_cpu_cores = 3.0;
    let a = cpu_admission(&fp, 4.0, 0.5);
    assert_eq!(a.verdict, "admit");
    assert_eq!(a.bound, "exact");
    // Attributed 30% but measured 75%: the ceiling falls inside the band.
    fp.attribution_gap =
        Some("2 pidless row(s) with no identity route (claude; rows: a (node=unknown))".into());
    let a = cpu_admission(&fp, 4.0, 0.5);
    assert_eq!(a.verdict, "undecidable");
    assert_eq!(a.bound, "upper");
    assert!(a.reason.contains("cannot be decided"));
    // Attributed share alone over the ceiling holds.
    fp.attribution_gap = None;
    fp.fleet_cpu_cores = 3.0;
    let a = cpu_admission(&fp, 4.0, 0.5);
    assert_eq!(a.verdict, "hold");
    assert!(a.reason.contains("spawn held"));
}

#[test]
fn pid_alive_guard_rejects_the_broadcast_range() {
    assert_eq!(pid_alive(0, None), Some(false));
    assert_eq!(pid_alive(1, None), Some(false));
    assert_eq!(pid_alive(0x8000_0000, None), Some(false));
}

#[test]
fn is_test_runner_matches_own_program_only() {
    assert!(is_test_runner("cargo test -p fno"));
    assert!(is_test_runner("cargo nextest run"));
    assert!(is_test_runner("fno doctor test cli"));
    assert!(is_test_runner("/usr/bin/python3 -m pytest x"));
    assert!(!is_test_runner("tail -f /tmp/pytest-of-user/out"));
    assert!(!is_test_runner("git log --grep pytest"));
}

#[test]
fn spawn_rate_attributes_new_pids_to_their_parent_rows() {
    let before = vec![
        row(100, 1, 60, 0.0, "claude --bg"),
        row(200, 1, 60, 0.0, "bash"),
    ];
    let after = vec![
        row(100, 1, 63, 0.0, "claude --bg"),
        row(101, 100, 0, 0.0, "(bash)"),
        row(102, 100, 0, 0.0, "ps -A -o pid= -o ppid="),
        row(200, 1, 63, 0.0, "bash"),
        row(201, 200, 0, 0.0, "(Python)"),
        row(202, 999, 0, 0.0, "(bash)"),
    ];
    let (reading, code) = spawn_rate_reading(&before, &after, Duration::from_secs(3), 20.0);
    assert_eq!(code, 0);
    assert_eq!(reading.new_processes, 4);
    assert_eq!(reading.unattributed_gone, 1);
    assert!((reading.machine_per_second - 4.0 / 3.0).abs() < 1e-9);
    let tops: Vec<(u32, u64)> = reading
        .parents
        .iter()
        .map(|p| (p.parent_pid, p.new_children))
        .collect();
    assert_eq!(tops, vec![(100, 2), (200, 1)]);
    let families: Vec<&str> = reading.parents.iter().map(|p| p.family.as_str()).collect();
    assert_eq!(families, vec!["claude_session", "other"]);
}

#[test]
fn spawn_rate_family_splits_the_spare_pool_on_the_claim() {
    let pool = "claude bg-spare --bg-spare /tmp/cc-daemon-501/x/spare/deadbeef.claim.sock";
    assert_eq!(spawn_rate_family(pool, false), "claude_spare_pool");
    assert_eq!(spawn_rate_family(pool, true), "claude_session");
    assert_eq!(spawn_rate_family("claude --bg", true), "claude_session");
    assert_eq!(
        spawn_rate_family("fno agent internal runtime daemon --serve", true),
        "fno_binary"
    );
    assert_eq!(spawn_rate_family("bash /tmp/x.sh", false), "other");
}

#[test]
fn spawn_rate_alarm_fires_only_over_the_threshold() {
    let before: Vec<ProcRow> = (0..30).map(|i| row(i, 1, 60, 0.0, "init")).collect();
    let mut after: Vec<ProcRow> = (0..30).map(|i| row(i, 1, 63, 0.0, "init")).collect();
    for i in 0..30u32 {
        after.push(row(1000 + i, 7, 0, 0.0, "(bash)"));
    }
    let (_, code1) = spawn_rate_reading(&before, &after, Duration::from_secs(3), 20.0);
    assert_eq!(code1, 0);
    let (_, code2) = spawn_rate_reading(&before, &after, Duration::from_secs(1), 20.0);
    assert_eq!(code2, EXIT_SPAWN_RATE_ALARM);
}

#[test]
fn spawn_rate_drops_the_table_readers_own_children() {
    let me = std::process::id();
    let after = vec![row(900_000, me, 0, 0.0, "ps -A -o pid=,ppid=")];
    let (reading, code) = spawn_rate_reading(&[], &after, Duration::from_secs(3), 20.0);
    assert_eq!(code, 0);
    assert_eq!(reading.new_processes, 0);
}

/// A row nobody can judge is neither a root nor dropped, and it does not
/// cost the reading the rows beside it.
#[test]
fn an_unjudged_row_is_named_and_the_judged_rows_still_root() {
    let me = std::process::id();
    let my_start = crate::process_probe::process_start_time(me).expect("own start time");
    let parent = std::os::unix::process::parent_id();
    let row_of = |name: &str, status: &str, pid: u32, start: Option<u64>| {
        Row::from_value(&json!({
            "name": name, "harness": "claude", "status": status,
            "pid": pid, "pid_start_time": start,
        }))
        .expect("a row with a status")
    };
    let rows = vec![
        row_of("leftover", "exited", parent, None),
        row_of("judged-live", "live", me, Some(my_start)),
        row_of("judged-reused", "exited", me, Some(my_start + 1)),
    ];
    let snapshot = BTreeSet::from([me, parent]);
    let got = live_root_pids(&rows, None, &snapshot, 0.0, &BTreeMap::new());
    assert_eq!(got.pids, BTreeSet::from([me]));
    assert_eq!(got.gap, None);
    let named: Vec<(&str, u32)> = got
        .unjudged
        .iter()
        .map(|r| (r.name.as_str(), r.pid))
        .collect();
    assert_eq!(named, vec![("leftover", parent)]);
}

/// The unjudged pid's own tree bounds what the row can hide, so a busy
/// machine never turns one leftover row into an undecidable share.
#[test]
fn an_unjudged_row_widens_the_share_by_its_own_tree_only() {
    let table = vec![
        row(
            100,
            1,
            3600,
            20.0,
            "fno agent internal runtime worker --run",
        ),
        row(200, 1, 3600, 30.0, "claude --bg"),
        row(201, 200, 3600, 10.0, "node tool.js"),
        row(300, 1, 3600, 900.0, "/Applications/Editor"),
    ];
    let none = BTreeSet::new();
    let mut fp = parse_footprint(&table, &none, &none, &none, 30);
    let unjudged = vec![UnjudgedRow {
        name: "leftover".into(),
        pid: 200,
        reason: "no pid start token",
    }];
    fp.unjudged_cpu_cores = unjudged_cores(&table, &none, &none, &unjudged, fp.fleet_cpu_cores);
    fp.unjudged_rows = unjudged;
    assert!((fp.fleet_cpu_cores - 0.2).abs() < 1e-9, "never counted in");
    assert!((fp.unjudged_cpu_cores - 0.4).abs() < 1e-9);
    let a = cpu_admission(&fp, 10.0, 0.5);
    assert_eq!(a.verdict, "admit", "{}", a.reason);
    assert_eq!(a.bound, "upper");
    assert!((a.share_low - 0.02).abs() < 1e-9);
    assert!((a.share_high - 0.06).abs() < 1e-9);
    let gap = a.gap.expect("the row is named");
    assert!(
        gap.contains("leftover (pid=200, no pid start token)"),
        "{gap}"
    );
    // A gap with no pid to bound it still opens to the whole machine.
    fp.attribution_gap = Some("1 pidless row(s) with no identity route".into());
    assert_eq!(cpu_admission(&fp, 10.0, 0.5).verdict, "undecidable");
}

/// A person pastes this output into an issue: no argument of any row kind, and
/// no folder of a spaced path, reaches the text or the JSON.
#[test]
fn no_output_carries_an_argument_of_any_row_kind() {
    let args = "sk-planted-key planted@example.invalid planted prompt /x/worktrees/planted-tree";
    let rows = vec![
        // Direct and outside the roster: the leak list and the top list.
        row(100, 4321, 3600, 90.0, &format!("/opt/bin/fno agent {args}")),
        // A descendant: the top list.
        row(101, 100, 3600, 80.0, &format!("bash -c {args}")),
        // A fleet binary at parent pid 1.
        row(200, 1, 3600, 10.0, &format!("claude -p {args}")),
        // An orphaned rig binary.
        row(300, 1, 3600, 10.0, &format!("/tmp/rig/footnote {args}")),
        // An MCP parent under a spaced folder that names no file.
        row(
            400,
            1,
            3600,
            10.0,
            &format!("/home/PlantedFolder/My Apps/codex {args}"),
        ),
        row(401, 400, 3600, 5.0, &format!("npm exec {args} mcp")),
    ];
    let none = BTreeSet::new();
    let reading = CauseReading {
        footprint: parse_footprint(&rows, &none, &none, &none, 30),
        ..Default::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let mut payload = cause_payload(&reading, false, Some(0), None, dir.path());
    payload.as_object_mut().unwrap().insert(
        "ppid1_fleet_processes".to_string(),
        Value::Array(ppid1_fleet_processes(&rows)),
    );
    let text = human_text(&HumanInputs {
        reading: &reading,
        payload: &payload,
        fseventsd: None,
        launch_lines: Vec::new(),
        degraded: None,
        cause_only: false,
    })
    .join("\n");
    let bounded = cause_payload(&reading, true, None, None, dir.path());
    let (spawns, _) = spawn_rate_reading(&[], &rows, Duration::from_secs(3), 20.0);
    let all = [
        text.clone(),
        sorted_json(&payload),
        sorted_json(&bounded),
        sorted_json(&spawns.payload()),
    ]
    .join("\n");
    for planted in [
        "sk-planted-key",
        "planted@example.invalid",
        "planted prompt",
        "planted-tree",
        "PlantedFolder",
    ] {
        assert!(!all.contains(planted), "{planted} leaked: {all}");
    }
    for kept in [
        "pid 100 ppid 4321",
        "parent-pid-1 fleet processes: 1",
        "orphan rig binary: pid 300",
        "top fleet consumers:",
        COMMAND_NOTE,
    ] {
        assert!(text.contains(kept), "{kept} missing: {text}");
    }

    // A real program under a spaced folder is named; a second word comes
    // only from the fixed lists.
    let bin = dir.path().join("My Folder").join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("codex"), b"").unwrap();
    let spaced = format!("{}/codex app-server --remote", bin.display());
    assert_eq!(program_label(&spaced), "codex app-server");
    assert_eq!(program_label("fno doctor footprint"), "fno doctor");
    assert_eq!(program_label("claude hello there"), "claude");
    assert_eq!(program_label("cargo test -p fno"), "cargo");
}

#[test]
fn an_unrouted_pane_row_costs_the_fleet_unless_its_pane_is_proven_gone() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let _mux = crate::claims::EnvVarGuard::set("FNO_MUX_DIR", dir.path().to_str().unwrap());
    let pane_row = |pane: u64| {
        Row::from_value(&json!({"status": "live", "mux": {"session": "main", "pane_id": pane}}))
            .unwrap()
    };
    // No server yet: the question is unanswered, so the row still costs.
    assert!(unrouted_row_costs_fleet(&pane_row(7), None));
    crate::fake_mux(dir.path(), |_| {
        Some(fno_proto::ServerMsg::PaneList {
            panes: vec![crate::fake_pane(7, 1, None)],
        })
    });
    assert!(unrouted_row_costs_fleet(&pane_row(7), None));
    assert!(!unrouted_row_costs_fleet(&pane_row(8), None));
}
