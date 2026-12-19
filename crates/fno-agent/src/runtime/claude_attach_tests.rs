use super::*;
use std::collections::VecDeque;
use std::io::{Cursor, Read};

/// A scripted in-memory transport: replays queued reply lines, records sends.
struct FakeTransport {
    replies: VecDeque<Option<String>>,
    sent: Vec<String>,
    recv_err: bool,
}
impl FakeTransport {
    fn new(replies: Vec<Option<&str>>) -> Self {
        FakeTransport {
            replies: replies.into_iter().map(|r| r.map(str::to_string)).collect(),
            sent: Vec::new(),
            recv_err: false,
        }
    }
}
impl ControlTransport for FakeTransport {
    fn send_line(&mut self, line: &str) -> io::Result<()> {
        self.sent.push(line.to_string());
        Ok(())
    }
    fn recv_line(&mut self) -> io::Result<Option<String>> {
        if self.recv_err {
            return Err(io::Error::other("boom"));
        }
        Ok(self.replies.pop_front().flatten())
    }
}

#[test]
fn attach_request_serializes_to_pinned_schema() {
    let req = AttachRequest::for_frame_stream("a1b2c3d4", Some("deadbeef".into()));
    let line = req.to_json_line();
    assert!(line.ends_with('\n'));
    let v: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
    assert_eq!(v["proto"], 1);
    assert_eq!(v["op"], "attach");
    assert_eq!(v["short"], "a1b2c3d4");
    assert_eq!(v["auth"], "deadbeef");
    assert_eq!(v["cols"], 80);
    assert_eq!(v["rows"], 24);
    assert!(v["caps"]["terminal"].is_null());
    assert!(v["caps"]["mux"].is_null());
    assert_eq!(v["caps"]["ssh"], false);
    assert!(v["caps"].get("colorLevel").is_none());
}

#[test]
fn perform_attach_eof_is_refused() {
    let mut t = FakeTransport::new(vec![None]);
    let req = AttachRequest::for_frame_stream("a1b2c3d4", None);
    let err = perform_attach(&mut t, &req).unwrap_err();
    assert!(matches!(err, AttachError::Refused { .. }));
}

// Build the server-side bytes a daemon would write back: one attach-OK line
// then the raw PTY tail.
fn server_bytes(reply: &str, raw_tail: &[u8]) -> Cursor<Vec<u8>> {
    let mut v = format!("{reply}\n").into_bytes();
    v.extend_from_slice(raw_tail);
    Cursor::new(v)
}

#[test]
fn attach_for_frames_returns_ok_then_raw_tail() {
    let raw = b"\x1b[2J\x1b[Hhello world";
    let reader = server_bytes(r#"{"ok":true,"op":"attach","state":"running"}"#, raw);
    let mut writer: Vec<u8> = Vec::new();
    let req = AttachRequest::for_frame_stream("a1b2c3d4", Some("k".into()));
    let (ok, mut stream) = attach_for_frames(&mut writer, reader, &req).unwrap();
    assert_eq!(ok.state.as_deref(), Some("running"));
    // The attach request went out on the writer.
    assert!(String::from_utf8_lossy(&writer).contains("\"op\":\"attach\""));
    // Everything after the handshake line is the raw frame stream, intact.
    let mut got = Vec::new();
    stream.read_to_end(&mut got).unwrap();
    assert_eq!(got, raw);
}

#[test]
fn attach_for_frames_refused_propagates() {
    let reader = server_bytes(
        r#"{"ok":false,"code":"EPROTO","error":"restart claude"}"#,
        b"",
    );
    let req = AttachRequest::for_frame_stream("a1b2c3d4", None);
    let err = attach_for_frames(Vec::new(), reader, &req).unwrap_err();
    assert_eq!(
        err,
        AttachError::Refused {
            code: Some("EPROTO".into()),
            detail: "restart claude".into()
        }
    );
}

#[test]
fn attach_for_frames_truncated_reply_without_newline_is_refused() {
    // Valid JSON but the daemon closed before the protocol newline: the
    // handshake is incomplete and the frame stream would be empty, so this
    // must refuse rather than report a successful attach.
    let reader = Cursor::new(br#"{"ok":true,"op":"attach","state":"running"}"#.to_vec());
    let req = AttachRequest::for_frame_stream("a1b2c3d4", None);
    let err = attach_for_frames(Vec::new(), reader, &req).unwrap_err();
    assert!(matches!(err, AttachError::Refused { .. }));
}
