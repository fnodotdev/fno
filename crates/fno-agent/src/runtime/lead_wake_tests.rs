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
    // An active lead with nothing due is counted from its activity: no wake.
    // Silent past the line it gets the one-line wake, once. Work due, or a
    // check-in row near two beats old, asks for the full check-in.
    let sig = |quiet_idle, work_due, last_quiet_wake| {
        BTreeMap::from([(
            "x-aaa".to_string(),
            ActivitySignal {
                quiet_idle,
                work_due,
                last_quiet_wake,
            },
        )])
    };
    let mut plan_with = |signals: &BTreeMap<String, ActivitySignal>, last: i64| {
        let beats = BTreeMap::from([("x-aaa".to_string(), Some(last))]);
        plan_wakes_with(
            &teams,
            &beats,
            &BTreeMap::new(),
            &no_parks,
            signals,
            beat,
            now,
            &mut unplanned,
        )
        .into_iter()
        .map(|p| (p.quiet, p.operator))
        .collect::<Vec<_>>()
    };
    let fifty = now - 3000;
    assert!(plan_with(&sig(600, false, None), fifty).is_empty());
    assert_eq!(plan_with(&sig(3100, false, None), fifty), [(true, false)]);
    assert!(plan_with(&sig(3100, false, Some(now - 60)), fifty).is_empty());
    assert_eq!(plan_with(&sig(600, true, None), fifty), [(false, false)]);
    assert_eq!(
        plan_with(&sig(600, false, None), now - 5000),
        [(false, false)],
        "a check-in row near two beats old is asked for in full"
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

/// A daemon whose spaces dir points at an empty temp tree cannot read any
/// beat. The pass names each lead it cannot read, never "none overdue".
#[test]
fn a_lead_with_no_readable_beat_is_named_not_none_overdue() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let base = tempfile::tempdir().unwrap();
    let keys = ["FNO_AGENT_HOME", "FNO_SPACES_DIR", "FNO_CONFIG"];
    let saved: Vec<_> = keys.iter().map(|k| (*k, std::env::var_os(k))).collect();
    std::env::set_var("FNO_AGENT_HOME", base.path().join("agents"));
    std::env::set_var("FNO_SPACES_DIR", base.path().join("empty-spaces"));
    std::env::set_var("FNO_CONFIG", base.path().join("config.toml"));
    std::fs::create_dir_all(base.path().join("agents")).unwrap();
    std::fs::write(base.path().join("config.toml"), "").unwrap();
    let home = AgentsHome::from_env();
    let repo = base.path().join("proj");
    std::fs::create_dir_all(&repo).unwrap();
    crate::state::update_registry(&home.registry_json(), |reg| {
        reg.entries.push(crate::state::RegistryEntry {
            name: "lead-one".into(),
            cwd: repo.display().to_string(),
            harness: Some("claude".into()),
            harness_session_id: Some("1234567a-9bcd-4eef-8a12-3456789abcde".into()),
            role_scope: Some("alpha".into()),
            role_level: Some(1),
            status: crate::AgentStatus::Live,
            ..Default::default()
        });
    })
    .unwrap();
    let outcome = run_pass(&home, base.path());
    for (key, value) in saved {
        match value {
            Some(old) => std::env::set_var(key, old),
            None => std::env::remove_var(key),
        }
    }
    let outcome = outcome.unwrap();
    assert_eq!(outcome.skip_reason.as_deref(), Some("beat_unread"));
    assert!(outcome.detail.contains("alpha"), "{}", outcome.detail);
    // work due reads the id lists a real beat row stamps
    {
        let view = |data: &serde_json::Map<String, Value>| {
            crate::runtime::lead_checkin::de::BeatData::snapshot(data)
        };
        let quiet = serde_json::json!({
            "open_prs": 0, "free_claim_no_driver": 0, "blocked": 0,
            "blueprint_starts": [], "blueprint_target_ready": [], "blueprint_plan_ready": null,
        });
        let quiet = quiet.as_object().unwrap();
        assert!(!beat_work_due(quiet, &view(quiet)));
        for key in [
            "blueprint_starts",
            "blueprint_target_ready",
            "blueprint_plan_ready",
        ] {
            let mut busy = quiet.clone();
            busy.insert(key.to_string(), serde_json::json!(["x-aaaa"]));
            assert!(beat_work_due(&busy, &view(&busy)), "{key}");
        }
    }
}
