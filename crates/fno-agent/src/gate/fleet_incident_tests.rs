use super::*;

fn tmp_path(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fno-fleet-incident-{}-{tag}", std::process::id()));
    // Fresh state here, ONCE: a start-of-test cleanup after this create
    // would delete the directory the test is about to write into.
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("fleet-stop.json")
}

fn cleanup(path: &Path) {
    let _ = std::fs::remove_file(path);
    if let Some(dir) = path.parent() {
        let _ = std::fs::remove_dir(dir);
    }
}

#[test]
fn the_announcement_names_the_loops_level_and_now_refuses_what_strands_a_turn() {
    let mut record = default_clear();
    record.state = "stopped".into();
    record.holds = vec!["loops".into()];
    assert!(record.hold_sentence().contains("loops (turn-end:"));
    record.now = true;
    assert!(record.hold_sentence().contains("loops (now:"));
    assert!(crate::test_hold::hold_body(&record).contains("until the all-clear"));

    let loops = ["loops".to_string()];
    let spawns = ["spawns".to_string()];
    assert_eq!(
        now_refusal(true, "stop", false, false, Some(&loops[..])),
        None
    );
    assert_eq!(now_refusal(true, "stop", false, false, None), None);
    assert!(now_refusal(true, "clear", false, false, None).is_some());
    assert!(now_refusal(true, "stop", true, false, None).is_some());
    assert!(now_refusal(true, "stop", false, true, None).is_some());
    assert!(now_refusal(true, "stop", false, false, Some(&spawns[..])).is_some());
}

#[test]
fn stop_increments_generation_and_a_fresh_read_sees_it() {
    let path = tmp_path("roundtrip");
    let stopped = write_transition(&path, "stopped", Some("wedged lock"), Some("op"), vec![])
        .expect("stop writes");
    assert_eq!(stopped.generation, 1);
    assert_eq!(stopped.state, "stopped");
    assert_eq!(stopped.changed_by, "op");
    // A FRESH read (the process-boundary proof): the record on disk, not
    // the value in hand, carries the verdict.
    match read_at(&path) {
        Verdict::Stopped(r) => {
            assert_eq!(r.generation, 1);
            assert_eq!(r.reason, "wedged lock");
            assert_eq!(r.version, STATE_VERSION);
            assert!(!r.changed_at.is_empty());
        }
        other => panic!("expected stopped after fresh read, got {other:?}"),
    }
    cleanup(&path);
}

#[test]
fn the_grade_side_hold_line_mirrors_the_cargo_door_predicate() {
    let mut held = default_clear();
    held.state = "stopped".into();
    held.holds = vec!["tests".into()];
    held.generation = 7;
    held.reason = "Machine overloaded".into();
    let line = tests_hold_line_for(&scope_verdict(Verdict::Stopped(held), "tests"))
        .expect("a held tests stop names a line");
    assert!(line.contains("generation 7"), "{line}");
    assert!(line.contains("no grade"), "{line}");

    // A stop that holds another scope never blocks a grade.
    let mut loops_only = default_clear();
    loops_only.state = "stopped".into();
    loops_only.holds = vec!["loops".into()];
    assert!(tests_hold_line_for(&scope_verdict(Verdict::Stopped(loops_only), "tests")).is_none());

    assert!(tests_hold_line_for(&Verdict::Clear(default_clear())).is_none());

    // Unreadable state parks the cargo door fail-closed, so the grade
    // gate holds too.
    let line = tests_hold_line_for(&Verdict::Unavailable("disk full".into()))
        .expect("unreadable state holds the grade gate");
    assert!(line.contains("disk full"), "{line}");
    assert!(line.contains("fail-closed"), "{line}");
}

#[test]
fn corrupt_state_is_unavailable_never_clear() {
    let path = tmp_path("corrupt");
    std::fs::write(&path, b"{not json").unwrap();
    match read_at(&path) {
        Verdict::Unavailable(detail) => assert!(!detail.is_empty()),
        other => panic!("expected unavailable, got {other:?}"),
    }
    cleanup(&path);
}

#[test]
fn unreadable_state_refuses_the_write_instead_of_overwriting() {
    let path = tmp_path("refuse-overwrite");
    std::fs::write(&path, b"garbage").unwrap();
    let err = write_transition(&path, "stopped", Some("reason"), None, vec![])
        .expect_err("write over unreadable state must refuse");
    assert!(err.contains("unreadable"));
    cleanup(&path);
}

#[test]
fn pause_all_alias_cannot_race_over_or_clear_an_incident() {
    let path = tmp_path("pause-all-incident-race");
    write_transition(&path, "stopped", Some("incident"), Some("op"), vec![]).unwrap();
    let before = std::fs::read_to_string(&path).unwrap();
    let metadata = || RecordMetadata {
        origin: Some("pause-all".into()),
        mail: Some("kept".into()),
        ..RecordMetadata::default()
    };

    let stopped = write_transition_with_metadata(
        &path,
        "stopped",
        Some("pause-all"),
        Some("op"),
        vec!["spawns".into(), "loops".into()],
        metadata(),
    );
    let cleared = write_transition_with_metadata(
        &path,
        "clear",
        Some("resume-all"),
        Some("op"),
        Vec::new(),
        metadata(),
    );

    assert!(stopped.unwrap_err().contains("incident owns the breaker"));
    assert!(cleared.unwrap_err().contains("incident owns the breaker"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    cleanup(&path);
}

#[test]
fn an_incident_park_records_once_and_a_targeted_clear_wakes_only_its_own_rows() {
    let path = tmp_path("park");
    let dir = path.parent().unwrap().to_path_buf();
    let home = crate::paths::AgentsHome::at(dir);
    record_parked(&home, "uuuu-1111", "/repo/a", None, 7);
    record_parked(&home, "uuuu-2222", "/repo/b", Some("session:uuuu-2222"), 8);
    // The same park fires at every turn end while the hold stands: one
    // row per session, not one per boundary.
    record_parked(&home, "uuuu-1111", "/repo/a", None, 7);
    let rows = read_parked(&parked_path(&home));
    assert_eq!(rows.len(), 2, "dedupe keeps one row per session: {rows:?}");

    let (to_wake, left) = plan_wakes(&rows, Some("session:uuuu-2222"));
    assert_eq!(to_wake.len(), 1);
    let [scoped] = to_wake.as_slice() else {
        panic!("the targeted plan holds one row, not: {to_wake:?}");
    };
    assert_eq!(scoped.session, "uuuu-2222");
    assert_eq!(left.len(), 1);
    // The machine-wide clear wakes both.
    let (all, none) = plan_wakes(&rows, None);
    assert_eq!(all.len(), 2);
    assert!(none.is_empty());
    drop_parked_files(&home);
    cleanup(&path);
}

#[test]
fn the_parked_wake_names_its_misses_and_keeps_foreign_rows_for_the_wider_clear() {
    let path = tmp_path("wake");
    let dir = path.parent().unwrap().to_path_buf();
    let home = crate::paths::AgentsHome::at(dir);
    record_parked(&home, "uuuu-3333", "/repo/c", Some("session:uuuu-3333"), 9);
    record_parked(&home, "uuuu-4444", "/repo/d", None, 9);

    // The targeted clear attempts its own row, fails it, names the
    // miss, and leaves the machine-held row for the wider clear.
    let (woken, missed) = wake_parked_with(&home, Some("session:uuuu-3333"), &mut |_| {
        Err("resume-failed")
    });
    assert!(woken.is_empty());
    assert_eq!(missed, vec![("uuuu-3333".to_string(), "resume-failed")]);
    let rows = read_parked(&parked_path(&home));
    assert_eq!(
        rows.len(),
        1,
        "the machine-held row stays for the wider clear: {rows:?}"
    );
    let [machine_row] = rows.as_slice() else {
        unreachable!("len 1 asserted above: {rows:?}");
    };
    assert_eq!(machine_row.session, "uuuu-4444");

    // The machine-wide clear wakes the rest and drops the sidecar.
    let (woken, missed) = wake_parked_with(&home, None, &mut |row| {
        assert_eq!(row.session, "uuuu-4444");
        Ok(())
    });
    assert_eq!(woken, vec!["uuuu-4444".to_string()]);
    assert!(missed.is_empty());
    assert!(!parked_path(&home).exists());
    drop_parked_files(&home);
    cleanup(&path);
}

/// The parked sidecar and its lock live beside the breaker file
/// `cleanup` removes; drop them so the temp directory empties.
fn drop_parked_files(home: &crate::paths::AgentsHome) {
    let parked = parked_path(home);
    let _ = std::fs::remove_file(&parked);
    let _ = std::fs::remove_file(parked.with_extension("json.lock"));
}
