use super::*;

fn team(scope: &str, level: u8, holder: &str, sid: &str) -> Team {
    Team {
        scope: scope.to_string(),
        level,
        holder: holder.to_string(),
        holder_session: Some(sid.to_string()),
    }
}

#[test]
fn the_wake_ladder_and_the_parked_gate_walk_together() {
    let teams = vec![team("x-aaa", 2, "candor", "s-l2a")];
    let beat = 3300;
    let now = 1_000_000_000;
    let last = now - 4000;
    let second_line = last + 2 * beat + 60;
    let beats = BTreeMap::from([("x-aaa".to_string(), Some(last))]);
    let no_parks: BTreeMap<String, ParkState> = BTreeMap::new();
    let mut unplanned =
        |_scope: &str, _park: &ParkState| -> ParkVerdict { panic!("no park to recheck") };
    // First lapse: no receipt yet, the lead is woken alone.
    let plans = plan_wakes(
        &teams,
        &beats,
        &BTreeMap::new(),
        &no_parks,
        beat,
        now,
        &mut unplanned,
    );
    assert_eq!(plans.len(), 1);
    assert!(
        !plans.first().expect("the first lapse plans").operator,
        "a first lapse never rides the operator lane"
    );
    // Woken once, still inside the second beat's grace: suppressed.
    let wakes = BTreeMap::from([("x-aaa".to_string(), last + 400)]);
    let plans = plan_wakes(
        &teams,
        &beats,
        &wakes,
        &no_parks,
        beat,
        last + 4000,
        &mut unplanned,
    );
    assert!(
        plans.is_empty(),
        "the second beat is not missed before its own grace passes"
    );
    // A full further beat with no fresh check-in: the second missed
    // beat in a row. The plan re-arms once and carries the operator.
    let later = second_line + 300;
    let plans = plan_wakes(
        &teams,
        &beats,
        &wakes,
        &no_parks,
        beat,
        later,
        &mut unplanned,
    );
    assert_eq!(
        plans.len(),
        1,
        "the second missed beat in a row re-arms the plan"
    );
    assert!(
        plans.first().expect("the second lapse plans").operator,
        "the operator lane rides the second lapse"
    );
    // The escalation's own receipt holds every later pass.
    let wakes = BTreeMap::from([("x-aaa".to_string(), later)]);
    let plans = plan_wakes(
        &teams,
        &beats,
        &wakes,
        &no_parks,
        beat,
        later + 9000,
        &mut unplanned,
    );
    assert!(
        plans.is_empty(),
        "one operator notice per lapse; a fresh check-in re-arms"
    );
    // The parked gate walks the same map: a held park sleeps inside the
    // heartbeat window, an unreadable recheck also sleeps (fail-closed),
    // a moved set lifts in either direction, the lift's receipt holds
    // the next pass, and the daily heartbeat plans with the marker.
    let parks = BTreeMap::from([(
        "x-aaa".to_string(),
        ParkState {
            ids: vec!["q-1".to_string(), "q-2".to_string()],
        },
    )]);
    let mut held = |_scope: &str, park: &ParkState| -> ParkVerdict {
        assert!(park.ids.contains(&"q-1".to_string()));
        ParkVerdict::Held
    };
    let plans = plan_wakes(
        &teams,
        &beats,
        &BTreeMap::new(),
        &parks,
        beat,
        now,
        &mut held,
    );
    assert!(
        plans.is_empty(),
        "a held park takes no cadence wake while the set stands"
    );
    let mut unreadable =
        |_scope: &str, _park: &ParkState| -> ParkVerdict { ParkVerdict::Unreadable };
    let plans = plan_wakes(
        &teams,
        &beats,
        &BTreeMap::new(),
        &parks,
        beat,
        now,
        &mut unreadable,
    );
    assert!(
        plans.is_empty(),
        "a stale attention read must not page a parked lead every tick"
    );
    let mut lifted = |scope: &str, park: &ParkState| -> ParkVerdict {
        assert_eq!(scope, "x-aaa");
        assert!(park.ids.contains(&"q-2".to_string()));
        ParkVerdict::Lifted
    };
    let plans = plan_wakes(
        &teams,
        &beats,
        &BTreeMap::new(),
        &parks,
        beat,
        now,
        &mut lifted,
    );
    assert_eq!(plans.len(), 1, "the lift wake plans in the same pass");
    assert!(
        !plans.first().expect("the lift plans").park_beat,
        "a lift wake carries the normal wake text, not the heartbeat"
    );
    let last = beats.get("x-aaa").copied().flatten().expect("beat ts");
    let wakes = BTreeMap::from([("x-aaa".to_string(), last + 400)]);
    let plans = plan_wakes(&teams, &beats, &wakes, &parks, beat, now + 900, &mut lifted);
    assert!(
        plans.is_empty(),
        "one lift wake per lapse; the receipt holds the next pass"
    );
    // A set that grew lifts too: the parked premise "nothing changed"
    // no longer holds in either direction.
    let mut grew = |_scope: &str, park: &ParkState| -> ParkVerdict {
        assert_eq!(park.ids.len(), 2);
        ParkVerdict::Lifted
    };
    let plans = plan_wakes(
        &teams,
        &beats,
        &BTreeMap::new(),
        &parks,
        beat,
        now,
        &mut grew,
    );
    assert_eq!(plans.len(), 1, "a moved set lifts the park");
    // Past the heartbeat window the parked lead plans again, and the
    // wake carries the held-park marker the wake meter excludes.
    let later = now + PARK_HEARTBEAT_SECS + 600;
    let plans = plan_wakes(
        &teams,
        &beats,
        &BTreeMap::new(),
        &parks,
        beat,
        later,
        &mut held,
    );
    assert_eq!(plans.len(), 1, "the daily heartbeat wakes a parked lead");
    assert!(
        plans.first().expect("the heartbeat plans").park_beat,
        "the heartbeat wake carries the held-park marker"
    );
    assert!(
        !plans.first().expect("the heartbeat plans").operator,
        "a heartbeat is a first lapse; the operator lane never rides it"
    );
    assert!(park_beat_text(PARK_HEARTBEAT_SECS).contains("held-park heartbeat"));
}

#[test]
fn a_stopped_lead_escalates_to_the_user_board_and_a_fresh_beat_clears_it() {
    let beat = 3300;
    let last = 1_000_000_000;
    // First lapse: no receipt pins the beat, so any standing row clears.
    assert!(matches!(
        escalation_action(None, last, beat),
        EscalationAction::Clear
    ));
    // Woken once, waiting inside the second beat's grace: no row is owed,
    // and a lingering one clears (no row can exist here anyway).
    assert!(matches!(
        escalation_action(Some(last + 400), last, beat),
        EscalationAction::Clear
    ));
    // The second missed beat in a row is past its grace: the board row is
    // owed, and every later pass owes the same one (the dedupe lives in
    // the store scan, not in the verdict).
    let second_line = last + 2 * beat + WAKE_AFTER_SECS;
    assert!(matches!(
        escalation_action(Some(second_line + 300), last, beat),
        EscalationAction::File
    ));
    assert!(
        matches!(
            escalation_action(Some(second_line + 90_000), last, beat),
            EscalationAction::File
        ),
        "a lead silent for days is still the terminal state; the row stays owed"
    );
    // The lead checks in: the receipt predates the new beat, so the
    // episode is over and the row clears even though the arm missed the
    // fresh window.
    assert!(matches!(
        escalation_action(Some(last - 500), last, beat),
        EscalationAction::Clear
    ));
    // The marker the store keys on is stable per scope.
    assert_eq!(stale_marker("x-aaa"), "lead-wake-stale:x-aaa");
}

fn write_beat_manifest(path: &Path, scope: &str, harness: &str, session: &str) {
    // fno_id is non-empty: the manifest parser refuses a frontmatter
    // block without one, so the fixture must carry a real-shaped id.
    std::fs::write(
            path,
            format!(
                "---\nfno_id: {scope}-fixture\nscope: {scope}\nharness: {harness}\nharness_session_id: {session}\n---\n"
            ),
        )
        .unwrap();
}

// The gate reads the manifest path its caller resolved, so the tests
// need no env pin: the space-dir resolution contract is paths.rs's, and
// an env pin here raced the suite's unlocked env mutators in CI.
#[test]
fn the_beat_resume_gate_admits_only_this_codex_sessions_manifest() {
    let repo = tempfile::tempdir().unwrap();
    let manifest_path = repo.path().join("x-aaa.md");
    // No manifest, a claude manifest, or another session's manifest:
    // all no signal.
    assert!(beat_resume_target("s-l2a", &manifest_path).is_none());
    write_beat_manifest(&manifest_path, "x-aaa", "claude", "s-l2a");
    assert!(beat_resume_target("s-l2a", &manifest_path).is_none());
    write_beat_manifest(&manifest_path, "x-aaa", "codex", "s-other");
    assert!(beat_resume_target("s-l2a", &manifest_path).is_none());
    // The woken codex session's own manifest: admitted.
    write_beat_manifest(&manifest_path, "x-aaa", "codex", "s-l2a");
    let manifest =
        beat_resume_target("s-l2a", &manifest_path).expect("admits the woken codex lead");
    assert_eq!(manifest.scope, "x-aaa");
}
