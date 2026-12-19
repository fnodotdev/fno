use super::*;

#[test]
fn frames_roundtrip_through_encode_decode() {
    for frame in [
        Frame::Input(b"keystroke".to_vec()),
        Frame::Resize(40, 120),
        Frame::Kill,
        Frame::Identify,
        Frame::IdentifyReply(br#"{"v":1}"#.to_vec()),
        Frame::Output(vec![0u8, 1, 2, 255]),
        Frame::Exited(-1),
        Frame::ResizeAck(40, 120),
    ] {
        let encoded = encode(&frame);
        match decode(&encoded) {
            Decode::Frame(decoded, used) => {
                assert_eq!(used, encoded.len(), "one frame consumes exactly its bytes");
                let matches = match (&frame, &decoded) {
                    (Frame::Input(a), Frame::Input(b)) => a == b,
                    (Frame::Resize(ar, ac), Frame::Resize(br, bc)) => ar == br && ac == bc,
                    (Frame::Kill, Frame::Kill) => true,
                    (Frame::Identify, Frame::Identify) => true,
                    (Frame::IdentifyReply(a), Frame::IdentifyReply(b)) => a == b,
                    (Frame::Output(a), Frame::Output(b)) => a == b,
                    (Frame::Exited(a), Frame::Exited(b)) => a == b,
                    (Frame::ResizeAck(ar, ac), Frame::ResizeAck(br, bc)) => ar == br && ac == bc,
                    _ => false,
                };
                assert!(matches, "{frame:?} must round-trip, got {decoded:?}");
            }
            other => panic!("a whole frame must decode, got {other:?}"),
        }
    }
}

#[test]
fn unknown_tags_are_violations_not_silent_drops() {
    let mut garbage = encode(&Frame::Kill);
    garbage[0] = 99;
    match decode(&garbage) {
        Decode::Violation(_) => {}
        other => panic!("tag 99 must read as a violation, got {other:?}"),
    }
}

#[test]
fn the_pane_child_never_carries_the_terminal_host_keys() {
    // portable-pty seeds the builder from the process env, and
    // env_remove deletes from that same map, so this is a real unset:
    // the pane child execs without the key even when the keeper
    // inherited it.
    let mut cmd = CommandBuilder::new("sh");
    for key in crate::claims::TERMINAL_HOST_ENV_KEYS {
        cmd.env(key, "user-session");
    }
    apply_pane_child_env(&mut cmd, "session-a", "pane-1");
    for key in crate::claims::TERMINAL_HOST_ENV_KEYS {
        assert!(
            cmd.get_env(key).is_none(),
            "{key} must not reach a pane child"
        );
    }
}

#[test]
fn the_pane_child_never_carries_an_owner_lease() {
    // The keeper itself may run in a shell carrying a stale lease; the
    // builder seeds from that env, so apply_pane_child_env must clear
    // it. A pane child with a lease names the keeper as kill authority,
    // and its children inherit the lease: the daemon-kill incident.
    let mut cmd = CommandBuilder::new("sh");
    for key in crate::process_owner::OWNER_LEASE_KEYS {
        cmd.env(key, "dead-keeper");
    }
    apply_pane_child_env(&mut cmd, "session-a", "pane-1");
    for key in crate::process_owner::OWNER_LEASE_KEYS {
        assert!(
            cmd.get_env(key).is_none(),
            "{key} must not reach a pane child"
        );
    }
    assert_eq!(
        cmd.get_env("FNO_SESSION").map(|v| v.to_str()),
        Some(Some("session-a"))
    );
}

#[test]
fn ring_keeps_only_the_cap_and_counts_the_rest() {
    let mut ring = Ring::new(10);
    ring.push(b"0123456789");
    assert_eq!(ring.snapshot(), b"0123456789");
    assert_eq!(ring.dropped, 0, "nothing fell off yet");
    ring.push(b"abc");
    assert_eq!(ring.snapshot(), b"3456789abc");
    assert_eq!(ring.dropped, 3, "three bytes stated as dropped, not silent");
    // One chunk bigger than the whole ring keeps its tail.
    ring.push(b"WXYZ0123456789");
    assert_eq!(ring.snapshot(), b"0123456789");
    assert_eq!(
        ring.dropped, 17,
        "3 old + 4 overflow + 10 displaced, all counted"
    );
}
