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
}
