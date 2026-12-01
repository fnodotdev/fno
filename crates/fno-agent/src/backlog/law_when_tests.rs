use super::*;

fn t(h: u32, m: u32) -> NaiveTime {
    NaiveTime::from_hms_opt(h, m, 0).unwrap()
}

fn cached(started: Option<bool>, on: Option<bool>) -> Cache {
    Cache(BTreeMap::from([(
        "d-1".into(),
        Entry {
            started,
            on,
            at: None,
        },
    )]))
}

#[test]
fn the_flags_parse_and_bad_ones_are_refused() {
    assert_eq!(build_when(None, &[], None).unwrap(), None);
    let w = build_when(Some("event:x-1"), &["true".into()], Some("22:00-08:00")).unwrap();
    let w = w.unwrap();
    assert_eq!(w["from"]["node_id"], "x-1");
    assert_eq!(w["while"][0]["cmd"], "true");
    assert!(parse_from("date:2026-11-04").unwrap()["at"].is_string());
    for bad in ["0.4.5", "event:", "date:soon"] {
        assert!(parse_from(bad).is_err(), "{bad}");
    }
    for bad in ["08:00-08:00", "8am-5pm"] {
        assert!(parse_window(bad).is_err(), "{bad}");
    }
}

#[test]
fn every_part_must_pass_and_an_unread_part_fails_open() {
    let now = Utc::now();
    let dated = json!({"decision_id": "d-1", "when": {"from": {"kind": "date", "at": "2999-01-01T00:00:00+00:00"}}});
    assert!(off_reason(&dated, now, t(1, 0), &Cache::default())
        .unwrap()
        .starts_with("starts "));
    let event =
        json!({"decision_id": "d-1", "when": {"from": {"kind": "event", "node_id": "x-1"}}});
    assert_eq!(off_reason(&event, now, t(1, 0), &Cache::default()), None);
    assert!(off_reason(&event, now, t(1, 0), &cached(Some(false), None)).is_some());
    assert_eq!(
        off_reason(&event, now, t(1, 0), &cached(Some(true), None)),
        None
    );
    let both = json!({"decision_id": "d-1", "when": {"while": [{"cmd": "true"}], "window": {"start": "22:00", "end": "08:00"}}});
    assert_eq!(
        off_reason(&both, now, t(23, 0), &cached(None, Some(true))),
        None
    );
    assert!(off_reason(&both, now, t(23, 0), &cached(None, Some(false))).is_some());
    assert!(off_reason(&both, now, t(12, 0), &cached(None, Some(true))).is_some());
    assert!(row_active(&json!({"decision_id": "d-9"}), false));
}
