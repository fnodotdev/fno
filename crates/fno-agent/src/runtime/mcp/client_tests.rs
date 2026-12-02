use super::super::channel::build_channel_notification;
use super::*;

#[test]
fn a_malformed_envelope_exits_2_before_any_sidecar_contact() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("absent.sock");
    let code = send_at("s", b"not json", Some(&sock));
    assert_eq!(code, 2);
    assert!(!sock.exists(), "no sidecar may be lazy-started");
}

/// The end-to-end delivery contract the deleted
/// `TestMcpSendCli::test_send_command_delivers_to_registered_channel`
/// pinned: a stdin envelope crosses the sidecar to a registered channel,
/// byte-equal including meta keys, exit 0.
/// Two workers model the two processes production has: `send_at` probes
/// the live sidecar with a blocking ping, and on one worker the spawned
/// server it probes could never answer, so the probe read it as stale,
/// unlinked it, and lazy-started an empty replacement.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_send_door_delivers_to_a_registered_channel() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("s.sock");
    let state = std::sync::Arc::new(super::super::sidecar::SidecarState::new(1800));
    let server_sock = sock.clone();
    let server = tokio::spawn(async move {
        let _ = super::super::sidecar::bind_and_serve(state, &server_sock).await;
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !sock.exists() && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let mut conn_a = tokio::net::UnixStream::connect(&sock).await.unwrap();
    let register = json!({
        "op": "register_channel",
        "session_id": "sess-hit",
        "channel_name": "test-channel",
        "pid": std::process::id(),
    });
    {
        use tokio::io::AsyncWriteExt;
        let mut line = serde_json::to_vec(&register).unwrap();
        line.push(b'\n');
        conn_a.write_all(&line).await.unwrap();
    }
    let ack = read_frame(&mut conn_a).await;
    assert_eq!(ack, json!({"ok": true}));
    let envelope = build_channel_notification(
        "hi",
        Some(&serde_json::from_value::<serde_json::Map<String, Value>>(json!({"k": "v"})).unwrap()),
        None,
    )
    .unwrap();
    let code = send_at(
        "sess-hit",
        serde_json::to_vec(&envelope).unwrap().as_slice(),
        Some(&sock),
    );
    assert_eq!(code, 0);
    let frame = read_frame(&mut conn_a).await;
    assert_eq!(frame["op"], json!("deliver"));
    assert_eq!(frame["envelope"]["params"]["meta"], json!({"k": "v"}));
    server.abort();
}

async fn read_frame(stream: &mut tokio::net::UnixStream) -> Value {
    use tokio::io::AsyncReadExt;
    let mut buf = vec![0u8; 65536];
    let n = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buf))
        .await
        .unwrap()
        .unwrap();
    let line = &buf[..n];
    let end = line.iter().position(|b| *b == b'\n').unwrap_or(n);
    serde_json::from_slice(&line[..end]).unwrap()
}
