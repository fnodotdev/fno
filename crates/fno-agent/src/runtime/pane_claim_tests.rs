use super::*;

fn tbl(rows: &[(u32, u32, &str)]) -> BTreeMap<u32, ProcRow> {
    rows.iter()
        .map(|&(pid, ppid, command)| {
            (
                pid,
                ProcRow {
                    pid,
                    ppid,
                    state: 'S',
                    elapsed_s: 0,
                    cpu_pct: 0.0,
                    rss_kb: 0,
                    command: command.to_string(),
                },
            )
        })
        .collect()
}

fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
    move |k: &str| {
        pairs
            .iter()
            .find(|(key, _)| *key == k)
            .map(|(_, v)| v.to_string())
    }
}

const PLAIN: &[(u32, u32, &str)] = &[
    (1, 0, "/sbin/launchd"),
    (10, 1, "/bin/zsh -il"),
    (20, 10, "codex"),
    (30, 20, "bash /some/hook.sh"),
    (40, 30, "fno-agent report --kind session"),
];

/// AC2-HP: FNO_PANE=7, FNO_SERVER=main, zsh -> codex -> bash -> fno-agent
/// -> session main, pane 7.
#[test]
fn happy_path_binds_to_pane() {
    let table = tbl(PLAIN);
    let claim = from_parts(
        env(&[("FNO_PANE", "7"), ("FNO_SERVER", "main")]),
        &table,
        40,
    )
    .expect("must bind");
    assert_eq!(
        claim,
        PaneClaim {
            session: "main".into(),
            pane_id: 7,
            pid: Some(20),
            entered: false,
        }
    );

    // A report on a row whose recorded process is gone writes the live pid
    // with its start time, and clears both when it knows no pid.
    let mut row = crate::state::RegistryEntry::default();
    row.mux = Some(crate::state::MuxRef {
        session: "main".into(),
        pane_id: 7,
    });
    row.pid = Some(crate::row_verdict::reaped_pid());
    let live = PaneClaim {
        pid: Some(std::process::id()),
        ..claim
    };
    super::record_pid(&mut row, Some(&live), false);
    assert_eq!(row.pid, Some(std::process::id()));
    assert!(row.pid_start_time.is_some());
    row.pid = Some(crate::row_verdict::reaped_pid());
    super::record_pid(&mut row, None, false);
    assert_eq!((row.pid, row.pid_start_time), (None, None));
}

/// AC2-ERR: nested under another claude (claude -> zsh -> claude -> bash
/// -> fno-agent) -> None.
#[test]
fn nested_harness_refuses() {
    let table = tbl(&[
        (1, 0, "/sbin/launchd"),
        (5, 1, "/Users/x/.local/bin/claude"),
        (10, 5, "/bin/zsh -il"),
        (20, 10, "/Users/x/.local/bin/claude"),
        (30, 20, "bash /some/hook.sh"),
        (40, 30, "fno-agent report --kind session"),
    ]);
    let get = env(&[("FNO_PANE", "7"), ("FNO_SERVER", "main")]);
    assert_eq!(from_parts(get, &table, 40), None);

    // A shared codex app-server keeps its first tab's env and a real parent,
    // and it serves later tabs too, so it claims no pane.
    let table = tbl(&[
        (1, 0, "/sbin/launchd"),
        (10, 1, "/usr/lib/systemd/systemd --user"),
        (
            20,
            10,
            "/h/.codex/bin/codex app-server --listen unix:// --managed-daemon",
        ),
        (30, 20, "bash /some/hook.sh"),
        (40, 30, "fno-agent report --kind session"),
    ]);
    let get = env(&[("FNO_PANE", "7"), ("FNO_SERVER", "main")]);
    assert_eq!(from_parts(get, &table, 40), None);
}

/// A daemon-hosted codex reports from no pane, so its TUI names one: the
/// pane no other session holds, and never an app-server typed into a pane.
#[test]
fn a_daemon_hosted_codex_binds_the_one_free_tui_pane() {
    let table: Vec<ProcRow> = tbl(&[
        (10, 1, "-bash"),
        (11, 10, "codex"),
        (20, 1, "-bash"),
        (21, 20, "node /usr/bin/codex.js"),
        (30, 1, "-bash"),
        (31, 30, "node /usr/bin/codex.js --verbose app-server"),
        (40, 1, "-bash"),
        (
            41,
            40,
            "codex exec the plan, then serve the app-server docs",
        ),
    ])
    .into_values()
    .collect();
    let panes: Vec<PaneRow> = [(1, 10), (2, 20), (3, 30)]
        .into_iter()
        .map(|(pane_id, child_pid)| PaneRow {
            session: "main".into(),
            pane_id,
            child_pid,
            cwd: "/w/shop".into(),
            alt_cwd: String::new(),
            submit_age: None,
        })
        .collect();
    let held = |id: u64| ("main".to_string(), id);
    let bound = |claimed: &[(String, u64)]| {
        from_pane_side(&panes, &table, "/w/shop", "codex", claimed).map(|c| (c.pane_id, c.pid))
    };
    assert_eq!(
        from_pane_side(
            &[PaneRow {
                session: "main".into(),
                pane_id: 4,
                child_pid: 40,
                cwd: "/w/shop".into(),
                alt_cwd: String::new(),
                submit_age: None,
            }],
            &table,
            "/w/shop",
            "codex",
            &[]
        )
        .map(|c| c.pane_id),
        Some(4),
        "a prompt's words never make a TUI a daemon"
    );
    assert_eq!(bound(&[]), None, "two free TUIs are a guess");
    // Two hand tabs: the pane just submitted to wins, unless another Enter is
    // too close to tell apart or the newest one is old.
    let by_submit = |first: u64, second: u64| {
        let aged: Vec<PaneRow> = [(1, 10, first), (2, 20, second)]
            .into_iter()
            .map(|(pane_id, child_pid, ms)| PaneRow {
                session: "main".into(),
                pane_id,
                child_pid,
                cwd: "/w/shop".into(),
                alt_cwd: String::new(),
                submit_age: Some(std::time::Duration::from_millis(ms)),
            })
            .collect();
        from_pane_side(&aged, &table, "/w/shop", "codex", &[]).map(|c| c.pane_id)
    };
    assert_eq!(by_submit(8_000, 200), Some(2));
    assert_eq!(by_submit(700, 200), None);
    assert_eq!(by_submit(40_000, 20_000), None);
    assert_eq!(bound(&[held(1)]), Some((2, Some(21))));
    assert_eq!(bound(&[held(1), held(2)]), None);
    assert_eq!(
        from_pane_side(
            panes.get(..1).unwrap_or_default(),
            &table,
            "/w/shop",
            "codex",
            &[held(1)]
        )
        .map(|c| c.pane_id),
        Some(1),
        "the one TUI pane takes the next session in it"
    );

    // /new in tab 1 leaves its old row holding the pane: the Enter still
    // names tab 1, not the free tab 2.
    let entered: Vec<PaneRow> = [(1, 10, Some(200)), (2, 20, None)]
        .into_iter()
        .map(
            |(pane_id, child_pid, ms): (u64, u32, Option<u64>)| PaneRow {
                session: "main".into(),
                pane_id,
                child_pid,
                cwd: "/w/shop".into(),
                alt_cwd: String::new(),
                submit_age: ms.map(std::time::Duration::from_millis),
            },
        )
        .collect();
    assert_eq!(
        from_pane_side(&entered, &table, "/w/shop", "codex", &[held(1)])
            .map(|c| (c.pane_id, c.entered)),
        Some((1, true))
    );

    let session_id = format!("turn-{}", std::process::id());
    let claim = |pane_id: u64, entered: bool| PaneClaim {
        session: "main".into(),
        pane_id,
        pid: Some(std::process::id()),
        entered,
    };
    let turn = |by_mail: bool, found: Option<PaneClaim>| {
        super::turn_claim(&session_id, by_mail, || found).map(|c| c.pane_id)
    };
    assert_eq!(
        turn(true, Some(claim(13, true))),
        None,
        "mail, nothing kept"
    );
    assert_eq!(turn(false, Some(claim(11, false))), Some(11), "pane rules");
    assert_eq!(turn(true, Some(claim(13, true))), Some(11), "mail keeps it");
    assert_eq!(turn(false, Some(claim(13, false))), Some(11), "no Enter");
    assert_eq!(turn(false, Some(claim(13, true))), Some(13), "Enter wins");
    std::fs::remove_file(super::claim_path(&session_id).expect("claim path")).ok();
    assert!(super::mail_started("`@harper \u{b7} fmail-1`\nhello"));
    assert!(super::mail_started(
        "3 held messages \u{b7} sent 17:24 \u{b7} held 9m\nbody"
    ));
    assert!(super::mail_started(
        "Mail: 2 held messages \u{b7} sent 17:24 \u{b7} held 9m"
    ));
    assert!(!super::mail_started("fix the build"));
}
