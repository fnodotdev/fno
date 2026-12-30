use super::*;
use crate::state::RegistryEntry;
use std::cell::RefCell;

/// The footnote reader: a fresh heartbeat names an unproven holder, a
/// stale one with its pid gone proves the end, and a stale one whose pid
/// still answers (or no heartbeat at all) proves nothing.
#[test]
fn the_footnote_reader_answers_from_its_heartbeat() {
    let gone = |_: u32| true;
    let alive = |_: u32| false;
    let now = 10_000;
    assert!(matches!(
        footnote_holder("s", Some((now - 10, Some(7))), now, &gone),
        SessionHolder::Held {
            pid: Some(7),
            proven: false,
            ..
        }
    ));
    assert!(matches!(
        footnote_holder("s", Some((now - 3600, Some(7))), now, &gone),
        SessionHolder::NotHeld(_)
    ));
    assert!(matches!(
        footnote_holder("s", Some((now - 3600, Some(7))), now, &alive),
        SessionHolder::Unmeasured(_)
    ));
    assert!(matches!(
        footnote_holder("s", None, now, &gone),
        SessionHolder::Unmeasured(_)
    ));
}

/// A harness with no process reader: a quiet transcript proves no
/// holder, a fresh one names a holder no signal reaches, and no age
/// proves nothing.
#[test]
fn a_harness_without_a_reader_answers_from_transcript_age() {
    let past = crate::session_truth::TRANSCRIPT_EVIDENCE_S + 1;
    assert!(matches!(
        quiet_session_holder("opencode", Some((past, Some("opencode-db".into())))),
        SessionHolder::NotHeld(_)
    ));
    assert!(matches!(
        quiet_session_holder("pi", Some((60, None))),
        SessionHolder::Held { pid: None, .. }
    ));
    assert!(matches!(
        quiet_session_holder("agy", None),
        SessionHolder::Unmeasured(_)
    ));
}

/// A pane row with no live identity beyond what the test sets.
fn pane_row(pid: Option<u32>, session: Option<(&str, u64)>) -> RegistryEntry {
    let mut e = RegistryEntry::default();
    e.name = "pane-worker".into();
    e.substrate = Some("pane".into());
    e.pid = pid;
    e.pid_start_time = Some(42);
    e.mux = session.map(|(s, p)| crate::state::MuxRef {
        session: s.into(),
        pane_id: p,
    });
    e
}

/// A headless one-shot never rides the pane-stop arm: not with a stale
/// mux ref, not with a dead pid, not at Spawning. rm retires the row
/// without --force; the daemon's live-row gate already excludes
/// headless through stop_precedes_removal.
#[test]
fn a_headless_row_never_rides_the_pane_stop_arm() {
    let mut e = RegistryEntry::default();
    e.name = "t-once".into();
    e.substrate = Some("headless".into());
    e.mux = Some(crate::state::MuxRef {
        session: "main".into(),
        pane_id: 500,
    });
    e.pid = Some(7);
    e.pid_start_time = Some(42);
    assert!(!requires_pane_stop(&e));
    e.pid = None;
    e.status = crate::AgentStatus::Exited;
    e.exited_at = Some("2026-11-12T00:20:00Z".into());
    assert!(!requires_pane_stop(&e));
}

/// Counting harness shared by the escalation tests.
#[derive(Default)]
struct Log {
    kills: Vec<(String, u64)>,
    signals: Vec<(u32, i32)>,
}

/// Death phase: 0 nothing ran, 1 pane killed, 2 SIGTERM sent, 3 SIGKILL
/// sent. `pid_gone` answers each phase's configured outcome.
type Shared<T> = std::rc::Rc<std::cell::RefCell<T>>;

fn seams(
    log: Shared<Log>,
    sightings: Vec<PaneSighting>,
    kill_result: Result<bool, String>,
    gone_after_kill: bool,
    gone_after_term: bool,
    gone_after_kill9: bool,
) -> PaneStopSeams {
    let phase: Shared<u8> = Shared::new(RefCell::new(0));
    let kill_log = Shared::clone(&log);
    let kill_phase = Shared::clone(&phase);
    let sig_log = Shared::clone(&log);
    let sig_phase = Shared::clone(&phase);
    PaneStopSeams {
        pane_lookup: Box::new(move |_| Ok(sightings.clone())),
        pane_kill: Box::new(move |s, p, _| {
            kill_log.borrow_mut().kills.push((s.to_string(), p));
            *kill_phase.borrow_mut() = 1;
            kill_result.clone()
        }),
        pid_ours: Box::new(|_, _| true),
        pid_gone: {
            let phase = Shared::clone(&phase);
            Box::new(move |_| match *phase.borrow() {
                1 => gone_after_kill,
                2 => gone_after_term,
                3 => gone_after_kill9,
                _ => false,
            })
        },
        pid_start: Box::new(|_| None),
        session_holder: Box::new(|_| SessionHolder::Unmeasured("staged: unmeasured".into())),
        signal: Box::new(move |pid, sig| {
            sig_log.borrow_mut().signals.push((pid, sig));
            *sig_phase.borrow_mut() = if sig == libc::SIGTERM { 2 } else { 3 };
            true
        }),
        sleep: Box::new(|_| {}),
    }
}

/// Poll budget for tests: the injected pid_gone answers immediately, so
/// the real 100 ms tick never sleeps more than the first poll.
fn test_row() -> RegistryEntry {
    pane_row(Some(22287), Some(("main", 1991)))
}

/// AC1-HP: the pane found by child pid is killed and the stop confirms
/// only after the pid reads gone, with a detail naming pane and pid.
#[test]
fn ac1_hp_kills_pane_found_by_child_pid_and_confirms_on_esrch() {
    let log = Shared::new(RefCell::new(Log::default()));
    let seams = seams(
        log.clone(),
        vec![PaneSighting {
            session: "main".into(),
            pane_id: 2034,
            child_pid: Some(22287),
        }],
        Ok(true),
        true,
        true,
        true,
    );
    let stop = stop_pane_process_confirmed_with(&test_row(), &seams);
    assert!(stop.confirmed);
    assert_eq!(log.borrow().kills, vec![("main".into(), 2034)]);
    assert_eq!(log.borrow().signals, vec![]);
    assert!(
        stop.detail.contains("pane main:2034 (child 22287) killed")
            && stop.detail.ends_with("pid 22287 gone"),
        "detail: {}",
        stop.detail
    );
}

/// AC1-ERR: a pid that survives every window never confirms; the
/// caller's refusal carries what ran.
#[test]
fn ac1_err_surviving_everything_reads_not_confirmed() {
    let log = Shared::new(RefCell::new(Log::default()));
    let seams = seams(
        log.clone(),
        vec![PaneSighting {
            session: "main".into(),
            pane_id: 2034,
            child_pid: Some(22287),
        }],
        Ok(true),
        false,
        false,
        false,
    );
    let stop = stop_pane_process_confirmed_with(&test_row(), &seams);
    assert!(!stop.confirmed);
    assert_eq!(
        log.borrow().signals,
        vec![(22287, libc::SIGTERM), (22287, libc::SIGKILL)]
    );
    assert!(
        stop.detail.ends_with("pid 22287 still alive"),
        "{}",
        stop.detail
    );

    let sx = self::seams(
        Shared::new(RefCell::new(Log::default())),
        vec![PaneSighting {
            session: "main".into(),
            pane_id: 2034,
            child_pid: Some(22287),
        }],
        Err("pane server unreachable".into()),
        false,
        true,
        true,
    );
    let stop = stop_pane_process_confirmed_with(&test_row(), &sx);
    assert!(
        !stop.confirmed,
        "a dead child must not hide a pane removal failure: {}",
        stop.detail
    );
}

/// AC1-EDGE: no verified pid, or a pid whose start time does not match,
/// kills nothing and signals nothing.
#[test]
fn ac1_edge_unverified_pid_never_kills_or_signals() {
    let log = Shared::new(RefCell::new(Log::default()));
    let no_pid = pane_row(None, Some(("main", 1991)));
    let sx = seams(
        log.clone(),
        vec![PaneSighting {
            session: "main".into(),
            pane_id: 2034,
            child_pid: Some(22287),
        }],
        Ok(true),
        true,
        true,
        true,
    );
    let stop = stop_pane_process_confirmed_with(&no_pid, &sx);
    assert!(!stop.confirmed);
    // The pid fact leads; the staged holder's Unmeasured rides behind it.
    assert!(
        stop.detail.starts_with("pane row carries no verified pid"),
        "{}",
        stop.detail
    );
    assert!(log.borrow().kills.is_empty() && log.borrow().signals.is_empty());

    // Recycled pid: the ownership probe refuses, nothing runs.
    let log2 = Shared::new(RefCell::new(Log::default()));
    let mut sx2 = seams(
        log2.clone(),
        vec![PaneSighting {
            session: "main".into(),
            pane_id: 2034,
            child_pid: Some(22287),
        }],
        Ok(true),
        true,
        true,
        true,
    );
    sx2.pid_ours = Box::new(|_, _| false);
    let stop2 = stop_pane_process_confirmed_with(&test_row(), &sx2);
    assert!(!stop2.confirmed);
    assert!(log2.borrow().kills.is_empty() && log2.borrow().signals.is_empty());
}

// ──: the precheck separates gone, recycled, foreign ──────────

// ──: the stop resolves its target by session ─────────────────

/// Every `holder_from_lsof` branch: a Held path wins, a Failed path
/// answers Unmeasured, all-Empty answers NotHeld. One holder pid names
/// the pid; two name none.
#[test]
fn x58a5_holder_from_lsof_covers_every_branch() {
    let held = std::path::PathBuf::from("/tmp/rollout-hold.jsonl");
    let failed = std::path::PathBuf::from("/tmp/rollout-fail.jsonl");
    let empty = std::path::PathBuf::from("/tmp/rollout-empty.jsonl");
    assert_eq!(
        super::holder_from_lsof(&[(held.clone(), LsofRead::Held(vec![41862]))]),
        SessionHolder::Held {
            pid: Some(41862),
            proven: false,
            why: "pid 41862 holds codex rollout rollout-hold.jsonl".into()
        }
    );
    assert_eq!(
        super::holder_from_lsof(&[(held, LsofRead::Held(vec![7, 9]))]),
        SessionHolder::Held {
            pid: None,
            proven: false,
            why: "pids 7, 9 hold codex rollout rollout-hold.jsonl".into()
        }
    );
    assert!(matches!(
        super::holder_from_lsof(&[(failed, LsofRead::Failed("boom".into()))]),
        SessionHolder::Unmeasured(_)
    ));
    assert_eq!(
        super::holder_from_lsof(&[(empty, LsofRead::Empty)]),
        SessionHolder::NotHeld("no live process holds codex rollout rollout-empty.jsonl".into())
    );
    // A Held path outranks an Unmeasured sibling: the positive marker
    // is the stronger answer, and it holds the row.
    assert!(matches!(
        super::holder_from_lsof(&[
            (
                std::path::PathBuf::from("/tmp/rollout-hold2.jsonl"),
                LsofRead::Held(vec![7])
            ),
            (
                std::path::PathBuf::from("/tmp/x"),
                LsofRead::Failed("boom".into())
            )
        ]),
        SessionHolder::Held { .. }
    ));
}

#[test]
fn only_a_silent_exit_one_reads_as_no_holder() {
    assert_eq!(super::lsof_read(Some(1), b"", b""), LsofRead::Empty);
    let denied = b"lsof: status error on /x: Permission denied\n";
    for code in [Some(1), Some(2), None] {
        let read = super::lsof_read(code, b"", denied);
        assert!(matches!(read, LsofRead::Failed(_)), "{code:?}: {read:?}");
    }
}

#[test]
fn rows_lsof_could_not_read_still_count_as_listed() {
    let unreadable = b"p12\nfcwd\nn/proc/12/cwd (readlink: Permission denied)\n";
    assert!(super::names_a_path(unreadable));
    assert!(!super::names_a_path(b"p12\n"));
}

/// Positive control, macOS: the test process holds a tempfile open, and
/// a real `lsof -F p` read names this test's own pid as the holder.
/// Proves the lsof seam reads the real tool, not just the parser.
#[cfg(target_os = "macos")]
#[test]
fn x58a5_real_lsof_finds_the_test_process_holding_an_open_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("held-open.jsonl");
    let file = std::fs::File::create(&path).unwrap();
    let me = std::process::id();
    let read = super::lsof_holders(&path);
    // The control proves lsof names THIS pid; it must not claim exclusive
    // hold, because a parallel test's spawned child can still carry the
    // inherited fd and appear beside us.
    assert!(
        matches!(&read, LsofRead::Held(pids) if pids.contains(&me)),
        "the open tempfile must name this test's pid {me}, got {read:?}"
    );
    drop(file);
}
