use super::*;
use crate::protocol::{write_response, Response};
use tokio::net::UnixListener;

fn temp_home(tag: &str) -> (AgentsHome, PathBuf) {
    let root = std::env::temp_dir().join(format!("fno-agent-rebound-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    (AgentsHome::at(root.clone()), root)
}

/// Hold the supervisor lock the way a booting daemon would, so
/// `daemon_lock_is_free` reads false for the helper's whole bound.
fn hold_lock(home: &AgentsHome) -> std::fs::File {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.supervisor_lock())
        .unwrap();
    file.try_lock().expect("exclusive hold");
    file
}

/// Serve `agent.status` naming `pid` for the helper's probes; accepts up
/// to 8 connects (one per 100ms tick of a 2s bound, plus slop).
async fn serve_status(sock: PathBuf, pid: u64) -> tokio::task::JoinHandle<()> {
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock).unwrap();
    tokio::spawn(async move {
        for _ in 0..8 {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let resp = Response::ok(1, json!({"daemon": {"pid": pid}}));
            let _ = write_response(&mut stream, &resp).await;
        }
    })
}

/// The three arms in one contract test (the suite is shrink-only):
/// adopt a rebound daemon, fail loud on a held lock with nothing
/// answering, and return the start-fresh arm the moment the lock frees.
#[tokio::test]
async fn rebound_waits_on_the_new_daemon_not_the_lock() {
    // Adopt: the lock is held and a fresh daemon answers on the socket.
    let (home, root) = temp_home("adopt");
    let _lock = hold_lock(&home);
    let old_pid: u32 = 424242;
    let new_pid: u32 = 424243;
    let server = serve_status(home.supervisor_sock(), u64::from(new_pid)).await;
    let out = super::await_lock_free_or_rebound(&home, old_pid, None, Duration::from_secs(2)).await;
    server.abort();
    match out {
        Ok(Some(pid)) => assert_eq!(pid, new_pid, "the rebound daemon is adopted"),
        other => panic!("expected adoption of pid {new_pid}, got {other:?}"),
    }
    std::fs::remove_dir_all(&root).ok();
    // Wedge: the lock is held and nothing ever answers; the bound spent
    // is the loud failure, naming the pid.
    let (home, root) = temp_home("wedge");
    let _lock = hold_lock(&home);
    let out =
        super::await_lock_free_or_rebound(&home, 424242, None, Duration::from_millis(400)).await;
    match out {
        Err(RestartError::ForceDidNotFree {
            pid,
            secs,
            observed,
        }) => {
            assert_eq!(pid, 424242);
            assert_eq!(secs, 0, "the bound names itself in the error");
            assert!(
                observed.contains("old pid 424242 gone"),
                "the receipt names the old pid's fate: {observed}"
            );
        }
        other => panic!("expected ForceDidNotFree, got {other:?}"),
    }
    std::fs::remove_dir_all(&root).ok();
    // Free: the start-fresh arm answers on its first tick, no probe penalty.
    let (home, root) = temp_home("free");
    let started = std::time::Instant::now();
    let out = super::await_lock_free_or_rebound(&home, 424242, None, Duration::from_secs(2)).await;
    assert!(
        matches!(out, Ok(None)),
        "a free lock is the start-fresh arm, got {out:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "the free arm returns on its first tick"
    );
    std::fs::remove_dir_all(&root).ok();
}
