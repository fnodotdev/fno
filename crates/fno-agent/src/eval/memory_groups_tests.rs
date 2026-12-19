use super::*;

fn row(pid: u32, command: &str) -> ProcRow {
    ProcRow {
        pid,
        ppid: 1,
        state: 'S',
        elapsed_s: 60,
        cpu_pct: 0.0,
        rss_kb: 0,
        command: command.into(),
    }
}

#[test]
fn classify_reads_argv_zero_and_one_only() {
    let cases = [
        (
            "/Users/u/.cargo/bin/fno --server /Users/u/.fno/mux/main.sock",
            Some(Group::Server),
        ),
        ("fno", Some(Group::Client)),
        ("fno --session main", Some(Group::Client)),
        ("fno mux attach main", Some(Group::Client)),
        ("fno backlog get x-1", None),
        (
            "/x/fno agent internal runtime worker --pane --sock s --pane-key 1",
            Some(Group::Keeper),
        ),
        ("/x/fno agent internal runtime worker --graph", None),
        (
            "/x/fno agent internal runtime daemon --home /h",
            Some(Group::Daemon),
        ),
        ("/x/claude bg-spare --x", Some(Group::SparePool)),
        ("/x/claude --bg-pty-host", Some(Group::SparePool)),
        (
            "/x/claude --resume s -p 'start --server and bg-spare'",
            None,
        ),
    ];
    for (command, want) in cases {
        assert_eq!(classify(command), want, "{command}");
    }
    // A spare whose claim socket is gone is a claimed session, on its
    // pty host too; a socket still on disk is the idle pool.
    let dir = std::env::temp_dir().join(format!("fno-spare-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let idle = dir.join("a.claim.sock");
    std::fs::write(&idle, "").unwrap();
    let gone = dir.join("b.claim.sock");
    let spare = |sock: &std::path::Path| format!("claude bg-spare --bg-spare {}", sock.display());
    let host = |sock: &std::path::Path| {
        format!(
            "claude bg-pty-host --bg-pty-host /d/b.pty.sock 200 50 -- /v/2.1 --bg-spare {}",
            sock.display()
        )
    };
    assert_eq!(classify(&spare(idle.as_path())), Some(Group::SparePool));
    assert_eq!(classify(&host(idle.as_path())), Some(Group::SparePool));
    assert_eq!(classify(&spare(gone.as_path())), None);
    assert_eq!(classify(&host(gone.as_path())), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn groups_sum_physical_bytes_and_split_the_pane_stack_per_pane() {
    const MB: u64 = 1024 * 1024;
    let rows = vec![
        row(10, "fno --server /s"),
        row(11, "fno"),
        row(20, "fno agent internal runtime worker --pane --sock a"),
        row(21, "fno agent internal runtime worker --pane --sock b"),
        row(30, "fno agent internal runtime daemon --home /h"),
        row(40, "claude bg-spare"),
        row(41, "claude bg-spare"),
        row(50, "claude --resume s"),
        row(51, "node mcp-server"),
        row(60, "unrelated"),
    ];
    let fleet: HashSet<u32> = [41, 50, 51].into_iter().collect();
    let read = |pid: u32| match pid {
        10 => Some((100 * MB, 100 * MB)),
        11 => Some((40 * MB, 40 * MB)),
        20 | 21 => Some((10 * MB, 10 * MB)),
        30 => Some((140 * MB, 1000 * MB)),
        40 => Some((300 * MB, 300 * MB)),
        41 => Some((200 * MB, 200 * MB)),
        50 => Some((500 * MB, 500 * MB)),
        51 => None,
        _ => Some((999 * MB, 999 * MB)),
    };
    let out = group_reading(&rows, &fleet, read);
    assert_eq!(out["pane_stack"]["mb"], 160.0);
    assert_eq!(out["pane_stack"]["panes"], 2);
    assert_eq!(out["pane_stack"]["per_pane_mb"], 80.0);
    assert_eq!(out["daemon"]["pid"], 30);
    assert_eq!(out["daemon"]["peak_mb"], 1000.0);
    assert_eq!(out["fleet"]["mb"], 700.0);
    assert_eq!(out["fleet"]["procs"], 3);
    assert_eq!(out["spare_pool"]["mb"], 300.0);
    assert_eq!(out["unread"], 1);
    let line = out["line"].as_str().unwrap();
    assert!(
        line.contains("pane stack 160 MB for 2 panes, 80 MB a pane"),
        "{line}"
    );
    assert!(line.contains("daemon 140 MB, peak 1000 MB"), "{line}");
    assert!(line.contains("1 processes unreadable"), "{line}");
}
