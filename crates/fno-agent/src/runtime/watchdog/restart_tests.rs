use super::*;
use std::cell::{Cell, RefCell};

fn want(session: &str) -> Want {
    Want {
        kind: Kind::Reroute,
        session: session.into(),
        name: format!("t-{session}"),
        cwd: "/w".into(),
        route: Some("anthropic/claude-sonnet-5-5".into()),
        home: None,
        last_turn: Some(100.0),
        host: Some(7),
    }
}

/// A pass can be cut right after its start. The next one must prove that start
/// before it makes another, and a session that did not come back is told once
/// and not tried again.
#[test]
fn a_start_is_proved_by_a_later_pass_and_no_session_is_started_twice() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("watchdog-restart.json");
    let (back, running, held) = (Cell::new(Some(false)), Cell::new(false), Cell::new(false));
    let started = RefCell::new(Vec::new());
    let told = RefCell::new(Vec::new());
    let seams = Seams {
        back: &|_| back.get(),
        running: &|_| running.get(),
        hold: &|_| held.get().then(|| "parked on lead".to_string()),
        start: &|want| {
            let open = load(&path)?.open.expect("journalled before the start");
            assert_eq!(
                (open.want.session.as_str(), open.pid),
                (want.session.as_str(), None)
            );
            started.borrow_mut().push(want.session.clone());
            Ok((42, Some(1)))
        },
        tell: &|want, back| told.borrow_mut().push((want.session.clone(), back)),
    };
    let wants = [want("a"), want("b")];
    let run = |now: f64| {
        pass(&path, &wants, now, &seams)
            .expect("journal")
            .unwrap_or_default()
    };

    held.set(true);
    assert_eq!(run(900.0), "", "a parked session is left alone");
    held.set(false);
    assert_eq!(run(1000.0), "a", "one start in a pass");
    running.set(true);
    assert_eq!(run(1300.0), "", "the open start blocks the next one");
    running.set(false);
    back.set(None);
    assert_eq!(run(1400.0), "", "unread is not a failure");
    assert!(told.borrow().is_empty(), "neither is an answer");
    back.set(Some(true));
    assert_eq!(run(1600.0), "a", "proved, so the lane is free again");
    back.set(Some(false));
    assert_eq!(
        run(1900.0),
        "b",
        "a did not come back and gets no second try"
    );
    back.set(None);
    let late = 1900.0 + GIVE_UP_AFTER_S;
    assert_eq!(run(late), "", "b stayed unread too long");
    let answers = [("a", Some(true)), ("a", Some(false)), ("b", None)];
    let answers = answers.map(|(session, back)| (session.to_string(), back));
    assert_eq!(*told.borrow(), answers);
    assert_eq!(*started.borrow(), ["a", "a", "b"]);

    // A signed-out session is proved by a process other than the one it had.
    let mut c = want("c");
    c.kind = Kind::SignedOut;
    let open = Open {
        want: c.clone(),
        started_epoch: late,
        pid: None,
        pid_start: None,
    };
    let answers = [
        (vec![7], true),
        (vec![7], false),
        (vec![], false),
        (vec![7, 8], false),
    ];
    let answers = answers.map(|listing| is_back(&open, &|_| listing.clone()));
    assert_eq!(answers, [Some(false), None, None, Some(true)]);

    // One that came back still ends in its signed-out reply.
    let only_c = |now: f64| pass(&path, std::slice::from_ref(&c), now, &seams).expect("journal");
    assert_eq!(only_c(late + 100.0).as_deref(), Some("c"));
    assert!(!revived_in(&path, "c", Some(100.0)), "not proved yet");
    back.set(Some(true));
    held.set(true);
    assert_eq!(only_c(late + 400.0), None);
    assert!(revived_in(&path, "c", Some(100.0)));
    assert!(
        !revived_in(&path, "c", Some(late + 500.0)),
        "a new turn asks again"
    );

    held.set(false);
    std::fs::write(&path, "{torn").expect("write");
    assert!(pass(&path, &wants, late + 900.0, &seams).is_err());
    assert_eq!(
        started.borrow().len(),
        4,
        "an unreadable journal starts nothing"
    );
}

/// A parked session, a held node or an unreadable park list keeps a session
/// asleep; only a clear read lets the restart go.
#[test]
fn a_parked_or_held_session_stays_asleep() {
    type Parks = dyn Fn(&str) -> Result<Option<String>, crate::park_sweep::SweepError>;
    let w = want("s1");
    let row = RegistryEntry {
        node: Some("n-1".into()),
        ..RegistryEntry::new(
            Some("s1".into()),
            crate::state::Lineage::captured((None, None, None)),
        )
    };
    let hold = |park: &Parks, node: Option<&str>| {
        hold_with(
            &w,
            &HoldReads {
                last_turn: &|w| Some(w.last_turn),
                row: &|_| Some(row.clone()),
                typed: &|_| None,
                park,
                halt: &|_, _| None,
                node: &|_| node.map(str::to_string),
            },
        )
    };
    let clear: &Parks = &|_| Ok(None);
    let parked: &Parks = &|_| Ok(Some("lead".into()));
    let unreadable: &Parks = &|_| Err(crate::park_sweep::SweepError::Read("bad json".into()));
    assert_eq!(hold(parked, None).as_deref(), Some("parked on lead"));
    assert_eq!(
        hold(unreadable, None).as_deref(),
        Some("parks unreadable: the park records could not be read: bad json")
    );
    assert_eq!(
        hold(clear, Some("the node is blocked")).as_deref(),
        Some("the node is blocked")
    );
    assert_eq!(hold(clear, None), None);
}
