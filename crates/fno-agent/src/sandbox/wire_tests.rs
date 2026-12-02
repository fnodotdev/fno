use super::*;

/// Every frame round-trips in its own direction; the other direction's
/// kinds, an oversized prefix and a short body refuse without panicking.
#[test]
fn frames_round_trip_and_refuse_the_wrong_direction() {
    let guest = [
        GuestFrame::Status { req: 1 },
        GuestFrame::Report {
            req: 2,
            state: ReportState::Blocked,
        },
        GuestFrame::SessionReport {
            req: 3,
            source: "startup".into(),
        },
        GuestFrame::Transcript {
            offset: 9,
            bytes: b"{}\n".to_vec(),
        },
        GuestFrame::Connect {
            stream: 4,
            host: "example.com".into(),
            port: 443,
        },
        GuestFrame::Data {
            stream: 4,
            bytes: vec![0, 1, 2],
        },
        GuestFrame::Close { stream: 4 },
        GuestFrame::Flushed,
        GuestFrame::Op {
            req: 5,
            seq: 6,
            op: crate::sandbox::ops::Op::PlanSettle {
                item: "U1".into(),
                text: "measured".into(),
            },
        },
    ];
    let host = [
        HostFrame::Hello {
            env: vec![("K".into(), Some("v'1".into())), ("GONE".into(), None)],
            settings: Some(b"{}".to_vec()),
            transcript_dir: None,
        },
        HostFrame::Reply {
            req: 1,
            ok: false,
            body: "refused".into(),
        },
        HostFrame::Connected {
            stream: 4,
            ok: true,
            reason: String::new(),
        },
        HostFrame::Data {
            stream: 4,
            bytes: vec![9],
        },
        HostFrame::Close { stream: 4 },
        HostFrame::Shutdown,
    ];
    for f in &guest {
        let mut buf = Vec::new();
        f.write(&mut buf).unwrap();
        assert_eq!(
            GuestFrame::read(&mut buf.as_slice()).unwrap().as_ref(),
            Some(f)
        );
    }
    for f in &host {
        let mut buf = Vec::new();
        f.write(&mut buf).unwrap();
        assert_eq!(
            HostFrame::read(&mut buf.as_slice()).unwrap().as_ref(),
            Some(f)
        );
    }
    let mut forged = Vec::new();
    host[0].write(&mut forged).unwrap();
    assert!(matches!(
        GuestFrame::read(&mut forged.as_slice()),
        Err(WireError::Refused(kind::HELLO))
    ));
    let huge = [kind::DATA, 0xff, 0xff, 0xff, 0xff];
    assert!(matches!(
        GuestFrame::read(&mut huge.as_slice()),
        Err(WireError::TooLarge(_))
    ));
    let short = [kind::CONNECT, 0, 0, 0, 2, 0, 0];
    assert!(matches!(
        GuestFrame::read(&mut short.as_slice()),
        Err(WireError::Malformed(kind::CONNECT))
    ));
    let untyped = [
        kind::OP,
        0,
        0,
        0,
        14,
        0,
        0,
        0,
        1,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        1,
        b'{',
        b'}',
    ];
    assert!(matches!(
        GuestFrame::read(&mut untyped.as_slice()),
        Err(WireError::Malformed(kind::OP))
    ));
    let empty: &[u8] = &[];
    assert!(GuestFrame::read(&mut &empty[..]).unwrap().is_none());
}
