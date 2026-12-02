use super::*;

#[test]
fn a_path_shaped_session_id_is_refused_before_any_write() {
    let origin = SessionOrigin {
        machine: "aaaaaaaaaaaaaaaa".into(),
        host: "mac-a".into(),
        harness: "claude".into(),
        session_id: "../x".into(),
        transcript_path: "/t/w.jsonl".into(),
        recorded_at: "2026-10-07T00:00:00+00:00".into(),
    };
    assert!(!write_if_absent(&origin).unwrap());
}
