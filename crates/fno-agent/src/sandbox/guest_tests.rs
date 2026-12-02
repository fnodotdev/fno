use super::*;

/// The client door refuses every op outside the allowlist by name, before
/// any frame crosses; the launch env hands out once, to a named pid.
#[test]
fn client_door_refuses_unlisted_ops_and_hands_the_launch_once() {
    let (out, rx) = mpsc::channel();
    let shared = Shared {
        out,
        replies: Mutex::default(),
        streams: Mutex::default(),
        connects: Mutex::default(),
        next: AtomicU32::new(1),
        seq: AtomicU64::new(1),
        launch: Mutex::new(Launch {
            env: vec![("ROUTE_KEY".into(), Some("k".into()))],
            ..Launch::default()
        }),
    };
    for method in [
        "agent.spawn",
        "agent.ask",
        "agent.stop",
        "agent.rm",
        "agent.list",
        "agent.deliver",
        "channel.push_to_channel",
    ] {
        let (mut client, server) = UnixStream::pair().unwrap();
        let body =
            serde_json::to_vec(&json!({"id": 3, "method": method, "params": {"argv": ["sh"]}}))
                .unwrap();
        client
            .write_all(&(body.len() as u32).to_le_bytes())
            .unwrap();
        client.write_all(&body).unwrap();
        serve_client(&shared, server);
        let mut len = [0u8; 4];
        client.read_exact(&mut len).unwrap();
        let mut reply = vec![0u8; u32::from_le_bytes(len) as usize];
        client.read_exact(&mut reply).unwrap();
        let reply: Value = serde_json::from_slice(&reply).unwrap();
        let msg = reply
            .pointer("/error/message")
            .and_then(Value::as_str)
            .unwrap();
        assert!(msg.contains(method), "{method}: {msg}");
    }
    for op in [
        json!({"op": "merge"}),
        json!({"op": "attest"}),
        json!({"op": "spawn", "argv": ["sh"]}),
    ] {
        let (mut client, server) = UnixStream::pair().unwrap();
        let body = serde_json::to_vec(
            &json!({"id": 4, "method": super::super::ops::OP_METHOD, "params": op}),
        )
        .unwrap();
        client
            .write_all(&(body.len() as u32).to_le_bytes())
            .unwrap();
        client.write_all(&body).unwrap();
        serve_client(&shared, server);
        let mut len = [0u8; 4];
        client.read_exact(&mut len).unwrap();
        let mut reply = vec![0u8; u32::from_le_bytes(len) as usize];
        client.read_exact(&mut reply).unwrap();
        let reply: Value = serde_json::from_slice(&reply).unwrap();
        let msg = reply.pointer("/error/message").and_then(Value::as_str);
        assert!(
            msg.is_some_and(|m| m.contains("lead does")),
            "{op}: {reply}"
        );
    }
    assert!(rx.try_recv().is_err(), "no refused op crosses the stream");
    assert!(launch(&shared, &json!({})).is_err());
    let env = launch(&shared, &json!({"pid": 42})).unwrap();
    assert_eq!(env, json!({"env": [["ROUTE_KEY", "k"]]}));
    assert!(launch(&shared, &json!({"pid": 43})).is_err(), "once only");
    assert_eq!(split_host_port("[::1]:8443", 443), ("::1".into(), 8443));
    assert_eq!(
        split_host_port("example.com", 80),
        ("example.com".into(), 80)
    );
}
