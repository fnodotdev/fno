use super::*;
use std::cell::RefCell;

fn keeper_row(pid: u32, sock: &str, start_time: f64) -> Row {
    Row {
        pid,
        ppid: 1,
        uid: None,
        start_time,
        cpu_seconds: 0.0,
        exe_name: "fno".to_string(),
        argv: [
            "/x/fno",
            "agent",
            "internal",
            "runtime",
            "worker",
            "--pane",
            "--session",
            "s",
            "--sock",
            sock,
        ]
        .iter()
        .map(|arg| arg.to_string())
        .collect(),
        cwd: None,
    }
}

fn whole_census(claimed: &[(u32, &str)]) -> ClaimCensus {
    ClaimCensus {
        claimed: claimed.iter().map(|(p, n)| (*p, n.to_string())).collect(),
        registry_ok: true,
        registry_error: None,
    }
}

fn discovered(rows: &[Row], census: &ClaimCensus) -> KeeperLaneResult {
    discover_rows(
        10_000.0,
        rows,
        census,
        None,
        &mut |_: Option<&Path>| NO_LISTENER.to_string(),
        &|_: u32| None,
        &|_: u32| None,
    )
}

#[test]
fn the_sweep_joins_argv_to_claims_and_a_damaged_registry_reaps_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("k.sock");
    std::fs::write(&sock, "").unwrap();
    let sock = sock.to_string_lossy().into_owned();
    let mut hosted_child = keeper_row(30, &sock, 1.0);
    hosted_child.ppid = 20;
    hosted_child.argv = vec!["claude".to_string()];
    let rows = vec![
        keeper_row(10, &sock, 1.0),
        keeper_row(20, &sock, 1.0),
        hosted_child,
    ];

    let whole = discovered(&rows, &whole_census(&[(30, "row-b")]));
    assert_eq!(whole.verdicts[&10].0, REAP);
    assert_eq!(
        whole.verdicts[&20].1,
        "registry row row-b claims this keeper"
    );
    assert_eq!(whole.reapable().len(), 1);

    let damaged = ClaimCensus {
        claimed: HashMap::new(),
        registry_ok: false,
        registry_error: Some("bad".to_string()),
    };
    let broken = discovered(&rows, &damaged);
    assert_eq!(
        broken.broken_reason.as_deref(),
        Some("registry unreadable: bad")
    );
    assert!(broken.reapable().is_empty());
    let touched = RefCell::new(Vec::new());
    let receipt = broken.reap_with(
        &|pid: u32| touched.borrow_mut().push(pid),
        &|_: u32| true,
        &|_: u32| true,
    );
    assert_eq!(receipt, (vec![], vec![]));
    assert!(touched.borrow().is_empty());
}

#[test]
fn a_probe_reads_only_a_refused_or_vanished_socket_as_dead() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(sock_state_of(None), UNREADABLE);
    let gone = dir.path().join("gone.sock");
    assert_eq!(sock_state_of(Some(gone.as_path())), ABSENT);

    let refused = dir.path().join("refused.sock");
    drop(std::os::unix::net::UnixListener::bind(&refused).unwrap());
    assert_eq!(sock_state_of(Some(refused.as_path())), NO_LISTENER);

    let quiet = dir.path().join("quiet.sock");
    let _listener = std::os::unix::net::UnixListener::bind(&quiet).unwrap();
    assert_eq!(sock_state_of(Some(quiet.as_path())), SILENT);
}
