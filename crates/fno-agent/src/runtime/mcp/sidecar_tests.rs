use super::*;

async fn rpc(sock: &Path, payload: &Value) -> Value {
    let mut stream = tokio::net::UnixStream::connect(sock).await.unwrap();
    {
        use tokio::io::AsyncWriteExt;
        let mut line = serde_json::to_vec(payload).unwrap();
        line.push(b'\n');
        stream.write_all(&line).await.unwrap();
    }
    let mut buf = Vec::new();
    let mut reader = BufReader::new(&mut stream);
    reader.read_until(b'\n', &mut buf).await.unwrap();
    serde_json::from_slice(&buf).unwrap()
}

/// AC3-MIDBIND: a stale socket file with no listener behind it is
/// unlinked and rebound by a fresh sidecar.
#[tokio::test]
async fn a_stale_socket_file_is_unlinked_and_rebound() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("s.sock");
    std::fs::write(&sock, b"").unwrap();
    assert!(sock.exists());
    assert!(matches!(prepare_socket_path(&sock), PrepareOutcome::Ready));
    assert!(!sock.exists(), "the stale artifact was removed");
}

/// One sidecar per user: a second invocation against a live sidecar detects it and exits 0 with the "already running" note.
///
/// Two workers model the two processes production has: the probe blocks its thread, and on one worker the server it probes could never answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_sidecar_detects_a_live_first() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("s.sock");
    let state = Arc::new(SidecarState::new(1800));
    let server_sock = sock.clone();
    let server = tokio::spawn(async move {
        let _ = bind_and_serve(state, &server_sock).await;
    });
    // The spawned server binds asynchronously; wait for the socket file instead of guessing a sleep length that races under runner load.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !sock.exists() && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(matches!(
        prepare_socket_path(&sock),
        PrepareOutcome::AlreadyRunning
    ));
    server.abort();
}

/// The miss case: send_to_channel against an unregistered session answers `channel_not_registered` (AC1-ERR of the lifecycle file).
///
/// Two workers for the same reason as the already-running test above.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_send_to_an_unregistered_channel_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("s.sock");
    let state = Arc::new(SidecarState::new(1800));
    let server_sock = sock.clone();
    let server = tokio::spawn(async move {
        let _ = bind_and_serve(state, &server_sock).await;
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !sock.exists() && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let resp = rpc(
        &sock,
        &json!({
            "op": "send_to_channel",
            "session_id": "ghost-id",
            "envelope": {
                "jsonrpc": "2.0",
                "method": "notifications/claude/channel",
                "params": {"content": "hi", "meta": {}},
            },
        }),
    )
    .await;
    assert_eq!(
        resp,
        json!({"ok": false, "reason": "channel_not_registered"})
    );
    server.abort();
}
