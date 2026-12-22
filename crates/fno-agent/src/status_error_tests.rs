use super::*;
use crate::protocol::{write_response, ErrorCode, Response};
use tokio::net::UnixListener;

fn temp_home(tag: &str) -> (AgentsHome, PathBuf) {
    let root =
        std::env::temp_dir().join(format!("fno-agent-status-err-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    (AgentsHome::at(root.clone()), root)
}

/// Answer every probe with one error response carrying `message`.
async fn serve_status_error(sock: PathBuf, message: &'static str) -> tokio::task::JoinHandle<()> {
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock).unwrap();
    tokio::spawn(async move {
        for _ in 0..8 {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let resp = Response::err(1, ErrorCode::InvalidParams, message);
            let _ = write_response(&mut stream, &resp).await;
        }
    })
}

/// `read_daemon_pid` surfaces the daemon's error text; only a SUCCESS
/// payload without a pid stays `StatusMissingPid`.
#[tokio::test]
async fn error_reply_to_agent_status_surfaces_its_text() {
    let (home, root) = temp_home("read");
    let server =
        serve_status_error(home.supervisor_sock(), "handlers warming up; retry shortly").await;
    let err = read_daemon_pid(&home).await.unwrap_err();
    server.abort();
    match err {
        RestartError::DaemonStatusError { message } => {
            assert_eq!(message, "handlers warming up; retry shortly");
        }
        other => panic!("expected DaemonStatusError, got {other:?}"),
    }
    std::fs::remove_dir_all(&root).ok();
}

/// `stop_daemon` must not read an error reply as `WasDown`: the daemon is
/// provably alive (it answered), so a stop that "found nothing" would be
/// a false stop receipt.
#[tokio::test]
async fn stop_daemon_refuses_to_call_an_erroring_daemon_down() {
    let (home, root) = temp_home("stop");
    let server = serve_status_error(home.supervisor_sock(), "status handler wedged").await;
    let err = stop_daemon(&home).await.unwrap_err();
    server.abort();
    match err {
        RestartError::DaemonStatusError { message } => {
            assert_eq!(message, "status handler wedged");
        }
        other => panic!("expected DaemonStatusError, got {other:?}"),
    }
    std::fs::remove_dir_all(&root).ok();
}

/// The boot race heals: a daemon that errors its first status read and
/// then answers is retried inside `start_fresh`'s budget, so the
/// update-then-restart sequence survives the race.
#[test]
fn a_status_error_is_a_transition_error_the_budget_can_retry() {
    assert!(restart_transition_error(&RestartError::DaemonStatusError {
        message: "warming up".into(),
    }));
    assert!(restart_transition_error(&RestartError::Client(
        ClientError::DaemonUnresponsive {
            method: "status".into(),
            timeout: std::time::Duration::from_secs(1),
        }
    )));
    assert!(!restart_transition_error(&RestartError::StatusMissingPid));
    assert!(!restart_transition_error(&RestartError::DidNotDie {
        pid: 1
    }));
}
