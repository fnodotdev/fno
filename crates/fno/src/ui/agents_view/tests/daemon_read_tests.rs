use super::*;
use std::{cell::Cell, future::pending, time::Duration};

async fn answer_once(listener: tokio::net::UnixListener, response: serde_json::Value) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut stream, _) = listener.accept().await.unwrap();
    let mut header = [0; 4];
    stream.read_exact(&mut header).await.unwrap();
    let mut request = vec![0; u32::from_le_bytes(header) as usize];
    stream.read_exact(&mut request).await.unwrap();
    let body = serde_json::to_vec(&response).unwrap();
    stream
        .write_all(&(body.len() as u32).to_le_bytes())
        .await
        .unwrap();
    stream.write_all(&body).await.unwrap();
}

#[test]
fn daemon_read_timeout_leaves_budget_for_fallback() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("hung.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        tokio::spawn(async move {
            let (_stream, _) = listener.accept().await.unwrap();
            pending::<()>().await;
        });
        let budget = Duration::from_secs(2);
        let started = tokio::time::Instant::now();
        let read = daemon_first(
            budget,
            needs_rpc(&socket, dir.path(), "items", None),
            |remaining| async move {
                assert!(remaining >= Duration::from_millis(500));
                Ok::<_, DaemonReadError>(NeedsRead {
                    answer: serde_json::json!({"items": []}),
                    error: None,
                })
            },
        )
        .await
        .unwrap();
        assert_eq!(read.error, None);
        assert!(started.elapsed() < budget);
    });
}

#[test]
fn unreadable_source_result_does_not_run_fallback() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("answer.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        tokio::spawn(async move {
            answer_once(
                listener,
                serde_json::json!({
                    "result": {"answer": {"items": []}, "error": "questions store unreadable"}
                }),
            )
            .await;
        });
        let fallback_called = Cell::new(false);
        let result = daemon_first(
            Duration::from_secs(1),
            needs_rpc(&socket, dir.path(), "items", None),
            |_| async {
                fallback_called.set(true);
                Err("fallback must not run".to_string())
            },
        )
        .await
        .unwrap();
        assert_eq!(result.error.as_deref(), Some("questions store unreadable"));
        assert!(!fallback_called.get());
    });
}

#[test]
fn internal_daemon_error_runs_fallback() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("internal.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        tokio::spawn(async move {
            answer_once(
                listener,
                serde_json::json!({
                    "error": {"code": "internal", "message": "a compute is in flight"}
                }),
            )
            .await;
        });
        let fallback_called = Cell::new(false);
        let result = daemon_first(
            Duration::from_secs(2),
            needs_rpc(&socket, dir.path(), "items", None),
            |_| async {
                fallback_called.set(true);
                Ok::<_, DaemonReadError>(NeedsRead {
                    answer: serde_json::json!({"items": []}),
                    error: None,
                })
            },
        )
        .await
        .unwrap();
        assert_eq!(result.error, None);
        assert!(fallback_called.get());
    });
}
