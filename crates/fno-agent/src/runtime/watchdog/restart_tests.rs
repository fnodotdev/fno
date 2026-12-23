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
    let (back, running, held) = (Cell::new(false), Cell::new(false), Cell::new(false));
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
    assert!(told.borrow().is_empty(), "still running is not an answer");
    running.set(false);
    back.set(true);
    assert_eq!(run(1600.0), "a", "proved, so the lane is free again");
    back.set(false);
    assert_eq!(
        run(1900.0),
        "b",
        "a did not come back and gets no second try"
    );
    running.set(true);
    assert_eq!(run(1900.0 + GIVE_UP_AFTER_S), "", "b ran too long");
    let answers = [("a", true), ("a", false), ("b", false)].map(|(s, b)| (s.to_string(), b));
    assert_eq!(*told.borrow(), answers);
    assert_eq!(*started.borrow(), ["a", "a", "b"]);

    // A signed-out session that came back still ends in its signed-out reply.
    let mut c = want("c");
    c.kind = Kind::SignedOut;
    let only_c = |now: f64| pass(&path, std::slice::from_ref(&c), now, &seams).expect("journal");
    running.set(false);
    assert_eq!(only_c(3000.0).as_deref(), Some("c"));
    assert!(!revived_in(&path, "c", Some(100.0)), "not proved yet");
    back.set(true);
    held.set(true);
    assert_eq!(only_c(3300.0), None);
    assert!(revived_in(&path, "c", Some(100.0)));
    assert!(
        !revived_in(&path, "c", Some(3400.0)),
        "a new turn asks again"
    );

    held.set(false);
    std::fs::write(&path, "{torn").expect("write");
    assert!(pass(&path, &wants, 9000.0, &seams).is_err());
    assert_eq!(
        started.borrow().len(),
        4,
        "an unreadable journal starts nothing"
    );
}
